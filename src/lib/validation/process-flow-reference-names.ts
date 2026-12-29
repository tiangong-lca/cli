// data-api-relations: flows
import { analyzeProcessFlowReferences, type ExactFlowNameEvidence } from '@tiangong-lca/tidas-sdk';
import { CliError } from '../../shared/errors.js';
import { isRecord } from '../dataset/json.js';
import { sha256Json } from '../platform/canonical-json-hash.js';
import type { FetchLike, ResponseLike } from '../transport/http.js';
import {
  createSupabaseDataClient,
  requireSupabaseRestRuntime,
  type SupabaseDataRuntime,
} from '../transport/supabase-client.js';
import { createSupabaseDataRuntime } from '../auth/supabase-session.js';
import { normalizeIssuePath } from './tidas-sdk-validation.js';

type Json = Record<string, unknown>;

export const DEFAULT_FLOW_NAME_LOOKUP_CONCURRENCY = 6;
export const MAX_FLOW_NAME_LOOKUP_CONCURRENCY = 20;
export const DEFAULT_FLOW_NAME_LOOKUP_MAX_RETRIES = 2;
const MAX_FLOW_NAME_LOOKUP_RETRIES = 5;
const DEFAULT_FLOW_NAME_LOOKUP_BASE_DELAY_MS = 200;
const MAX_FLOW_NAME_LOOKUP_DELAY_MS = 30_000;
const SAFE_SERVICE_CODE = /^(?:[0-9A-Z]{2}[0-9]{3}|PGRST[0-9]{3})$/u;
const PERMANENT_TLS_ERROR_CODE =
  /^(?:ERR_TLS_|DEPTH_ZERO_SELF_SIGNED_CERT|SELF_SIGNED_CERT_IN_CHAIN|UNABLE_TO_VERIFY_LEAF_SIGNATURE|CERT_)/u;
const TRANSIENT_NETWORK_ERROR_CODE =
  /^(?:ECONNRESET|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|ENOTFOUND|EPIPE|EHOSTUNREACH|UND_ERR_)/u;
const TRANSIENT_NETWORK_MESSAGE =
  /(?:timed out|timeout|reset|socket|network|hang up|disconnect|fetch failed)/iu;

export type FlowNameReadContext = {
  runtime: SupabaseDataRuntime;
  fetchImpl: FetchLike;
  timeoutMs: number;
  concurrency?: number;
  maxRetries?: number;
  baseDelayMs?: number;
  sleep?: (ms: number) => Promise<void>;
  jitter?: () => number;
};

function resolveLookupConcurrency(value: unknown): number {
  if (value === undefined) return DEFAULT_FLOW_NAME_LOOKUP_CONCURRENCY;
  const parsed = typeof value === 'string' ? Number(value.trim()) : value;
  if (
    typeof parsed !== 'number' ||
    !Number.isInteger(parsed) ||
    parsed < 1 ||
    parsed > MAX_FLOW_NAME_LOOKUP_CONCURRENCY
  ) {
    throw new CliError(
      `Flow lookup concurrency must be an integer between 1 and ${MAX_FLOW_NAME_LOOKUP_CONCURRENCY}.`,
      { code: 'FLOW_NAME_LOOKUP_CONCURRENCY_INVALID', exitCode: 2 },
    );
  }
  return parsed;
}

export function resolveConfiguredFlowLookupConcurrency(env: NodeJS.ProcessEnv): number | undefined {
  const configured = env.TIANGONG_LCA_FLOW_LOOKUP_CONCURRENCY?.trim();
  return configured ? resolveLookupConcurrency(configured) : undefined;
}

function resolveLookupMaxRetries(value: number | undefined): number {
  if (value === undefined) return DEFAULT_FLOW_NAME_LOOKUP_MAX_RETRIES;
  if (!Number.isInteger(value) || value < 0 || value > MAX_FLOW_NAME_LOOKUP_RETRIES) {
    throw new CliError(
      `Flow lookup maxRetries must be an integer between 0 and ${MAX_FLOW_NAME_LOOKUP_RETRIES}.`,
      { code: 'FLOW_NAME_LOOKUP_RETRIES_INVALID', exitCode: 2 },
    );
  }
  return value;
}

function resolveLookupBaseDelayMs(value: number | undefined): number {
  if (value === undefined) return DEFAULT_FLOW_NAME_LOOKUP_BASE_DELAY_MS;
  if (!Number.isFinite(value) || value < 0 || value > MAX_FLOW_NAME_LOOKUP_DELAY_MS) {
    throw new CliError(
      `Flow lookup baseDelayMs must be a finite number between 0 and ${MAX_FLOW_NAME_LOOKUP_DELAY_MS}.`,
      { code: 'FLOW_NAME_LOOKUP_DELAY_INVALID', exitCode: 2 },
    );
  }
  return value;
}

export function flowNameReadContext(
  env: NodeJS.ProcessEnv,
  fetchImpl: FetchLike,
): FlowNameReadContext {
  const timeoutMs = 10_000;
  return {
    runtime: createSupabaseDataRuntime({
      runtime: requireSupabaseRestRuntime(env),
      fetchImpl,
      timeoutMs,
    }),
    fetchImpl,
    timeoutMs,
    concurrency: resolveConfiguredFlowLookupConcurrency(env),
  };
}

const object = (value: unknown): Json => (isRecord(value) ? value : {});
const key = (uuid: string, version: string) => JSON.stringify([uuid, version]);

export function suppliedFlowNameEvidence(documents: readonly Json[]): ExactFlowNameEvidence[] {
  return documents.flatMap((document) => {
    const root = object(document.flowDataSet);
    const uuid = object(object(root.flowInformation).dataSetInformation)['common:UUID'];
    const version = object(object(root.administrativeInformation).publicationAndOwnership)[
      'common:dataSetVersion'
    ];
    return typeof uuid === 'string' && typeof version === 'string'
      ? [{ uuid, version, document }]
      : [];
  });
}

/** Merge reference documents by content, retaining conflicts for the validator. */
export function distinctReferenceDocuments(documents: readonly Json[]): Json[] {
  return [...new Map(documents.map((document) => [sha256Json(document), document])).values()];
}

/** Bind the report to the exact candidate bytes and the evidence used for comparison. */
export function processFlowNameReport(payload: Json, flows: readonly ExactFlowNameEvidence[]) {
  const result = analyzeProcessFlowReferences(payload, { flows });
  const keys = new Set(result.coverage.map(({ uuid, version }) => key(uuid, version)));
  return {
    profile: result.profile,
    complete: result.complete,
    status: result.coverage.some(({ status }) => status === 'invalid')
      ? ('failed' as const)
      : result.complete
        ? ('passed' as const)
        : ('unresolved' as const),
    coverage_count: result.coverage.length,
    issue_count: result.validationIssues.length,
    coverage: result.coverage,
    issues: result.validationIssues.map((issue) => ({
      ...issue,
      path: normalizeIssuePath(issue.path),
    })),
    candidate_sha256: sha256Json(payload),
    dependencies: flows
      .filter(({ uuid, version }) => keys.has(key(uuid, version)))
      .map(({ uuid, version, document }) => ({
        uuid,
        version,
        content_sha256: sha256Json(document),
      })),
  };
}

export class ProcessFlowNameAdmissionError extends CliError {
  constructor(
    readonly report: ReturnType<typeof processFlowNameReport>,
    candidateIndex: number,
  ) {
    super(
      `Process exchange Flow name check ${report.status} at ${report.issues[0].path}. Supply a readable exact Flow version or correct the description.`,
      { code: 'PROCESS_FLOW_NAME_ADMISSION_BLOCKED', details: { candidateIndex, ...report } },
    );
  }
}

type FlowNameLookupFailure = {
  uuid: string;
  version: string;
  stage: 'exact_flow_name_read';
  attempts: number;
  occurrences: Array<{ candidateIndex: number; path: string }>;
  httpStatus?: number;
  serviceCode?: string;
};

export class ProcessFlowNameLookupError extends CliError {
  readonly validation: Json;

  constructor(
    failures: readonly FlowNameLookupFailure[],
    candidates: readonly Json[],
    evidence: readonly ExactFlowNameEvidence[],
    supplied: readonly ExactFlowNameEvidence[],
  ) {
    const first = failures[0]!;
    super(
      `Could not read the selected Flow ${first.uuid}@${first.version} for exchange name verification.`,
      {
        code: 'PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED',
        details: { uuid: first.uuid, version: first.version, lookup_failures: failures },
      },
    );
    const bound = bindCurrentFlowNameEvidence(evidence, supplied);
    const failed = new Set(failures.map(({ uuid, version }) => key(uuid, version)));
    const reports = candidates.map((candidate) => {
      const report = processFlowNameReport(candidate, bound);
      return {
        ...report,
        issues: report.issues.map((issue) =>
          failed.has(key(String(issue.params?.uuid), String(issue.params?.version)))
            ? {
                ...issue,
                code: 'flow_reference_evidence_lookup_failed',
                message: 'The exact Flow name evidence request failed.',
              }
            : issue,
        ),
      };
    });
    this.validation = {
      status: 'failed',
      lookup_failures: failures,
      flow_reference_names: reports[0],
      ...(reports.length > 1 ? { candidate_flow_reference_names: reports } : {}),
      ...(supplied.length
        ? {
            local_flow_reference_names: candidates.map((candidate) =>
              processFlowNameReport(candidate, supplied),
            ),
          }
        : {}),
    };
  }
}

type SingleFlowLookupOutcome =
  | { kind: 'found'; document: ExactFlowNameEvidence }
  | { kind: 'missing' }
  | { kind: 'failed'; httpStatus?: number; serviceCode?: string; retryable: boolean };

function extractSafeServiceCode(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  return SAFE_SERVICE_CODE.test(trimmed) ? trimmed : undefined;
}

function extractErrorCode(error: Error): string {
  const direct = (error as { code?: unknown }).code;
  if (typeof direct === 'string') return direct;
  const cause = error.cause;
  return isRecord(cause) && typeof cause.code === 'string' ? cause.code : '';
}

function isTransientTransportError(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  if (error.name === 'TimeoutError') return true;
  if (error.name === 'AbortError') return false;
  const code = extractErrorCode(error);
  if (PERMANENT_TLS_ERROR_CODE.test(code)) return false;
  if (TRANSIENT_NETWORK_ERROR_CODE.test(code)) return true;
  return error instanceof TypeError || TRANSIENT_NETWORK_MESSAGE.test(error.message);
}

async function readSingleExactFlow(
  uuid: string,
  version: string,
  context: FlowNameReadContext,
  signal: AbortSignal,
): Promise<SingleFlowLookupOutcome> {
  const state: {
    fatalError: unknown;
    observedStatus?: number;
    transientTransport: boolean;
  } = {
    fatalError: null,
    transientTransport: false,
  };
  const wrappedFetch: FetchLike = async (url, init) => {
    let response: ResponseLike;
    try {
      response = await context.fetchImpl(url, init);
    } catch (error) {
      if (error instanceof CliError) {
        state.fatalError = error;
      } else {
        state.transientTransport = isTransientTransportError(error);
      }
      throw error;
    }
    state.observedStatus = response.status;
    if (response.status === 404) {
      let body = '';
      try {
        body = await response.text();
      } catch {
        // A body-read reset on HTTP 404 still preserves HTTP 404 fail-closed status.
        body = '';
      }
      const objectBody = body.trimStart().startsWith('{');
      return new Response(objectBody ? body : '{}', {
        status: 404,
        headers: { 'content-type': 'application/json' },
      });
    }
    return response;
  };
  const { client } = createSupabaseDataClient(context.runtime, wrappedFetch, context.timeoutMs, {
    onAuthError: (error) => {
      state.fatalError = error;
    },
    abortOnTimeout: true,
    // Keep OAuth refresh for expired tokens (401) while failing closed immediately on 403 denials.
    refreshOnStatuses: [401],
  });
  const response = await client
    .from('flows')
    .select('id,version,json_ordered')
    .eq('id', uuid)
    .eq('version', version)
    .limit(2)
    .abortSignal(signal)
    .retry(false);
  if (state.fatalError) throw state.fatalError;
  const rows = response.data;
  if (response.error || !Array.isArray(rows)) {
    const httpStatus = response.status > 0 ? response.status : state.observedStatus;
    const serviceCode = extractSafeServiceCode(response.error?.code);
    const retryable =
      httpStatus === undefined
        ? state.transientTransport
        : httpStatus === 408 ||
          httpStatus === 429 ||
          httpStatus >= 500 ||
          (httpStatus === 400 && serviceCode === '57014');
    return {
      kind: 'failed',
      ...(httpStatus !== undefined ? { httpStatus } : {}),
      ...(serviceCode !== undefined ? { serviceCode } : {}),
      retryable,
    };
  }
  if (!rows.length) return { kind: 'missing' };
  const row = rows[0];
  return {
    kind: 'found',
    document: {
      uuid,
      version,
      document:
        rows.length === 1 && isRecord(row) && row.id === uuid && row.version === version
          ? (row.json_ordered ?? null)
          : null,
    },
  };
}

/** Each candidate occurrence is checked; the current actor reads each exact identity once. */
export async function readExactFlowNameEvidence(
  candidates: readonly Json[],
  context: FlowNameReadContext,
  supplied: readonly ExactFlowNameEvidence[] = [],
): Promise<ExactFlowNameEvidence[]> {
  const concurrency = resolveLookupConcurrency(context.concurrency);
  const maxRetries = resolveLookupMaxRetries(context.maxRetries);
  const baseDelayMs = resolveLookupBaseDelayMs(context.baseDelayMs);
  const sleep =
    context.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const jitter = context.jitter ?? Math.random;

  const exact = new Map<string, Pick<FlowNameLookupFailure, 'uuid' | 'version' | 'occurrences'>>();
  for (const [candidateIndex, candidate] of candidates.entries()) {
    const unchecked = analyzeProcessFlowReferences(candidate);
    for (const { status, uuid, version, path } of unchecked.coverage) {
      if (status !== 'unresolved') continue;
      const identity = key(uuid, version);
      const binding = exact.get(identity) ?? { uuid, version, occurrences: [] };
      binding.occurrences.push({ candidateIndex, path: normalizeIssuePath(path) });
      exact.set(identity, binding);
    }
  }
  if (exact.size === 0) return [];

  const requests = [...exact.values()];
  const results = new Array<{ failure?: FlowNameLookupFailure; document?: ExactFlowNameEvidence }>(
    requests.length,
  );
  const controller = new AbortController();
  let fatalError: unknown = null;
  let nextIndex = 0;
  const lookupWithRetry = async (
    binding: Pick<FlowNameLookupFailure, 'uuid' | 'version' | 'occurrences'>,
  ) => {
    let attempt = 0;
    while (!controller.signal.aborted) {
      attempt++;
      let outcome: SingleFlowLookupOutcome;
      try {
        outcome = await readSingleExactFlow(
          binding.uuid,
          binding.version,
          context,
          controller.signal,
        );
      } catch (error) {
        if (!controller.signal.aborted) {
          fatalError = error;
          controller.abort();
        }
        return {};
      }
      if (controller.signal.aborted) return {};
      if (outcome.kind === 'found') return { document: outcome.document };
      if (outcome.kind === 'missing') return {};
      if (!outcome.retryable || attempt > maxRetries) {
        return {
          failure: {
            ...binding,
            stage: 'exact_flow_name_read' as const,
            attempts: attempt,
            ...(outcome.httpStatus !== undefined ? { httpStatus: outcome.httpStatus } : {}),
            ...(outcome.serviceCode !== undefined ? { serviceCode: outcome.serviceCode } : {}),
          },
        };
      }
      const rawJitter = jitter();
      const boundedJitter = Number.isFinite(rawJitter) ? Math.min(1, Math.max(0, rawJitter)) : 0;
      const delayMs = Math.min(
        MAX_FLOW_NAME_LOOKUP_DELAY_MS,
        Math.round(baseDelayMs * 2 ** (attempt - 1) * (1 + boundedJitter * 0.25)),
      );
      await sleep(delayMs);
    }
    return {};
  };
  const worker = async () => {
    while (!controller.signal.aborted && nextIndex < requests.length) {
      const index = nextIndex++;
      results[index] = await lookupWithRetry(requests[index]!);
    }
  };
  await Promise.all(Array.from({ length: Math.min(concurrency, requests.length) }, () => worker()));
  if (fatalError) throw fatalError;

  const evidence: ExactFlowNameEvidence[] = [];
  const failures: FlowNameLookupFailure[] = [];
  for (const result of results) {
    if (result.failure) failures.push(result.failure);
    if (result.document) evidence.push(result.document);
  }
  if (failures.length)
    throw new ProcessFlowNameLookupError(failures, candidates, evidence, supplied);
  return evidence;
}

/** Supplied documents can demonstrate drift, but only readable exact documents grant coverage. */
export function bindCurrentFlowNameEvidence(
  remote: readonly ExactFlowNameEvidence[],
  supplied: readonly ExactFlowNameEvidence[],
): ExactFlowNameEvidence[] {
  const available = new Set(remote.map(({ uuid, version }) => key(uuid, version)));
  return [...remote, ...supplied.filter(({ uuid, version }) => available.has(key(uuid, version)))];
}

export async function assertProcessFlowNameWriteAdmission(
  candidates: readonly Json[],
  context: FlowNameReadContext,
  supplied: readonly ExactFlowNameEvidence[] = [],
): Promise<ExactFlowNameEvidence[]> {
  const remote = await readExactFlowNameEvidence(candidates, context, supplied);
  const flows = bindCurrentFlowNameEvidence(remote, supplied);
  for (const [candidateIndex, candidate] of candidates.entries()) {
    const report = processFlowNameReport(candidate, flows);
    if (report.status !== 'passed') throw new ProcessFlowNameAdmissionError(report, candidateIndex);
  }
  return remote;
}

/** For a newly generated Process, write only canonical descriptions with exact evidence. */
export function populateGeneratedProcessFlowNames(
  payload: Json,
  flows: readonly ExactFlowNameEvidence[],
) {
  const result = analyzeProcessFlowReferences(payload, { flows });
  for (const { path, expectedDescription } of result.coverage) {
    if (!expectedDescription) continue;
    // Paths are derived from this in-memory candidate by the SDK.
    const reference = path.reduce<unknown>(
      (record, segment) => (record as Record<string | number, unknown>)[segment],
      payload,
    );
    (reference as Json)['common:shortDescription'] = structuredClone(expectedDescription);
  }
}
