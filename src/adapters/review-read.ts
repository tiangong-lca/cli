import {
  createSupabaseDataClient,
  requireSupabaseRestRuntime,
} from '../lib/transport/supabase-client.js';
import { createSupabaseDataRuntime } from '../lib/auth/supabase-session.js';
import { fetchCurrentUser } from '../lib/auth/auth-identity-receipt.js';
import type { FetchLike } from '../lib/transport/http.js';
import { opinionReview } from '../application/review-opinions.js';
import { sha256Json } from '../lib/platform/canonical-json-hash.js';
import {
  datasetTables,
  isObject,
  type JsonObject,
  type ReviewRead,
} from '../application/dataset-types.js';
import {
  reviewFailureKind,
  invalidResponse,
  ReviewReadServiceError,
  reviewServiceDiagnostic,
} from '../application/review-service-diagnostic.js';
import { reviewWindow } from '../application/review-workload.js';
import { CliError } from '../shared/errors.js';

export function checkService(response: { error: unknown; status: number }) {
  if (response.error || response.status < 200 || response.status >= 300) {
    const diagnostic = reviewServiceDiagnostic(response.error, response.status);
    const kind = reviewFailureKind(diagnostic);
    throw new ReviewReadServiceError({
      ...diagnostic,
      ...(kind ?? {
        code: 'REVIEW_READ_FAILED',
        category: response.status === 401 ? 'authentication' : 'service',
      }),
      message:
        diagnostic.message ??
        (response.status === 0
          ? 'Review read failed before receiving an HTTP response.'
          : 'Review read failed at the service.'),
    });
  }
}

export function reviewFetch(fetchImpl: FetchLike): FetchLike {
  return async (url, init) => {
    const response = await fetchImpl(url, init);
    if (response.status !== 404) return response;
    // PostgREST JS treats 404 with an array body as a successful empty query.
    // A missing RPC must remain a service failure, including behind a proxy.
    const body = await response.text();
    const objectBody = body.trimStart().startsWith('{');
    const headers =
      objectBody && response.headers instanceof Headers
        ? new Headers(response.headers)
        : new Headers({
            'content-type': objectBody
              ? (response.headers.get('content-type') ?? 'application/json')
              : 'application/json',
          });
    return new Response(objectBody ? body : '{}', {
      status: 404,
      statusText: response instanceof Response ? response.statusText : undefined,
      headers,
    });
  };
}

export async function reviewSession(env: NodeJS.ProcessEnv, fetchImpl: FetchLike) {
  const runtime = createSupabaseDataRuntime({
    runtime: requireSupabaseRestRuntime(env),
    fetchImpl,
    timeoutMs: 10_000,
  });
  const { client, restBaseUrl } = createSupabaseDataClient(runtime, reviewFetch(fetchImpl), 10_000);
  const environment = new URL(restBaseUrl).origin;
  const actor = await fetchCurrentUser({
    projectBaseUrl: environment,
    accessToken: await runtime.getAccessToken(),
    publishableKey: runtime.publishableKey,
    timeoutMs: 10_000,
    fetchImpl,
  }).catch((error: unknown) => {
    if (error instanceof CliError && isObject(error.details) && error.details.status === 401)
      throw new ReviewReadServiceError({
        code: 'AUTH_REQUIRED',
        category: 'authentication',
        httpStatus: 401,
        message: 'Authentication required',
      });
    throw error;
  });
  return { client, environment, actor: actor.userId };
}

export function reviewReader(
  env: NodeJS.ProcessEnv,
  fetchImpl: FetchLike,
  session?: Awaited<ReturnType<typeof reviewSession>>,
): ReviewRead {
  return async (input) => {
    const { client, environment, actor } = session ?? (await reviewSession(env, fetchImpl));
    if (input.queue) {
      const params = {
        p_status: input.queue,
        p_page: Math.floor(input.offset / input.limit) + 1,
        p_page_size: input.limit,
      };
      const api = client.schema('api');
      const response =
        input.role === 'review-admin'
          ? await api.rpc('qry_review_get_admin_queue_items_strict_v1', params)
          : await api.rpc('qry_review_get_member_queue_items_strict_v1', params);
      checkService(response);
      const page = reviewWindow(response.data, response.status, input.offset, input.limit);
      if (page.records.some((row) => typeof row.id !== 'string')) invalidResponse(response.status);
      return { ...page, environment, actor };
    }
    let query = client.schema('api').rpc(
      'qry_review_get_items',
      {
        p_review_ids: input.id ? [input.id] : null,
        p_data_id: input.target?.id ?? null,
        p_data_version: input.target?.version ?? null,
        p_state_codes: input.state === undefined ? null : [input.state],
      },
      { count: 'exact' },
    );
    if (input.role === 'submitter') query = query.eq('json->user->>id', actor);
    if (input.role === 'reviewer') query = query.contains('reviewer_id', JSON.stringify([actor]));
    if (input.role === 'review-admin') query = query.eq('opinion_scope', 'admin');
    if (input.target) query = query.eq('target_table', datasetTables[input.target.type]);
    const response = await query.order('id').range(input.offset, input.offset + input.limit - 1);
    checkService(response);
    if (
      !Array.isArray(response.data) ||
      response.data.some(
        (row) => !isObject(row) || typeof row.id !== 'string' || (input.id && row.id !== input.id),
      )
    )
      invalidResponse(response.status);
    const records: JsonObject[] = [];
    for (const row of response.data) {
      if (input.opinions && !Object.hasOwn(row, 'opinion_scope')) {
        throw new ReviewReadServiceError({
          code: 'REVIEW_OPINIONS_UNAVAILABLE',
          category: 'service',
          message:
            'This service does not provide the role-scoped review opinion contract. Update the database before using review opinions.',
          httpStatus: response.status,
        });
      }
      const facts = input.target || input.opinions ? opinionReview(row) : null;
      if (
        input.target &&
        (facts?.target.type !== input.target.type ||
          facts.target.data_id !== input.target.id ||
          facts.target.data_version !== input.target.version)
      )
        invalidResponse(response.status);
      if (!input.opinions) {
        records.push(row);
        continue;
      }
      if (!facts) invalidResponse(response.status);
      const comments: JsonObject[] = [];
      let total: number;
      do {
        const page = await client
          .schema('api')
          .rpc(
            'qry_review_get_comment_items',
            {
              p_review_id: facts.review_id,
              p_scope: facts.opinion_scope === 'returned' ? 'returned' : 'opinions',
            },
            { get: true, count: 'exact' },
          )
          .range(comments.length, comments.length + 99);
        checkService(page);
        if (
          !Array.isArray(page.data) ||
          typeof page.count !== 'number' ||
          !Number.isSafeInteger(page.count) ||
          comments.length + page.data.length > page.count ||
          (!page.data.length && comments.length < page.count)
        )
          invalidResponse(page.status);
        for (const opinion of page.data) {
          if (
            !isObject(opinion) ||
            opinion.review_id !== facts.review_id ||
            !Number.isInteger(opinion.state_code) ||
            !isObject(opinion.json) ||
            (facts.opinion_scope === 'returned'
              ? opinion.reviewer_id !== null ||
                opinion.state_code !== -1 ||
                facts.state_code !== -1 ||
                facts.target.type !== 'process'
              : typeof opinion.reviewer_id !== 'string' ||
                (facts.opinion_scope === 'reviewer' && opinion.reviewer_id !== actor))
          )
            invalidResponse(page.status);
          comments.push({
            review_id: facts.review_id,
            reviewer_id: opinion.reviewer_id,
            state_code: opinion.state_code,
            json: opinion.json,
            json_digest: sha256Json(opinion.json),
            created_at: opinion.created_at,
            modified_at: opinion.modified_at,
          });
        }
        total = page.count;
      } while (comments.length < total);
      records.push({ ...facts, comments });
    }
    return { records, total: response.count, environment, actor };
  };
}
