import type { TestContext } from 'node:test';
import { mkdtempSync, rmSync, readdirSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { reviewWriter } from '../../src/adapters/review-write.js';
import type { JsonObject } from '../../src/application/dataset-types.js';
import {
  buildSupabaseTestEnv,
  makeSupabaseAuthResponse,
  isSupabaseAuthTokenUrl,
} from './supabase-auth.js';

export const actor = '00000000-0000-4000-8000-000000000001';
export const id = '00000000-0000-4000-8000-000000000002';
export const reviewId = '00000000-0000-4000-8000-000000000003';
export const version = '00.00.001';
export const defaultScopeDigest = 'a'.repeat(64);
export const defaultScopeTargets = [
  {
    table: 'contacts',
    id,
    version,
    is_root: true,
    previous_state_code: 0,
    proposed_state_code: 20,
    owner_match: true,
  },
];
export const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
export const content = { contactDataSet: {} };
export const base = {
  requestId: 'r1',
  expectedActor: actor,
  expectedEnvironment: 'https://example.supabase.co',
};
export const submit = { ...base, targets: [{ type: 'contact', id, version }] };
export function setup(
  t: TestContext,
  options: {
    payload?: unknown;
    rawBody?: string;
    httpStatus?: number;
    transportFailure?: boolean;
    breakJournal?: boolean;
    state?: number;
    noTarget?: boolean;
    targetType?: string;
    checksum?: string;
    readResponse?: () => Response;
    targetVersion?: string;
    reviewMissing?: boolean;
    recoveryResponse?: () => Response;
    scopeResponse?: () => Response;
  } = {},
) {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'review-write-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const calls: Array<{ url: string; body: JsonObject; operationKey: string | null }> = [];
  const lookups: Array<{ url: URL; method: string | undefined }> = [];
  const fetchImpl = async (url: string, init?: RequestInit) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
    if (url.includes('/rpc/qry_review_submit_receipt')) {
      lookups.push({ url: new URL(url), method: init?.method });
      return options.recoveryResponse?.() ?? Response.json(null);
    }
    if (url.includes('/rpc/qry_review_submit_scope')) {
      return (
        options.scopeResponse?.() ??
        Response.json({
          ok: true,
          data: {
            submissionMode: 'root',
            scopeDigest: defaultScopeDigest,
            targets: defaultScopeTargets,
          },
        })
      );
    }
    if (url.includes('/functions/v1/')) {
      calls.push({
        url,
        body: JSON.parse(String(init?.body)),
        operationKey: new Headers(init?.headers).get('X-Review-Operation-Key'),
      });
      if (options.transportFailure) throw new Error('Bearer hidden-secret');
      if (options.breakJournal) {
        const journal = path.join(
          directory,
          readdirSync(directory).find((file) => file.endsWith('.json'))!,
        );
        rmSync(journal);
        mkdirSync(journal);
      }
      return new Response(
        options.rawBody ??
          JSON.stringify(
            options.payload === undefined
              ? url.endsWith('/app_review_batch_decision')
                ? { ok: true, results: [{ reviewId, ok: true }] }
                : { ok: true, data: { reviewId } }
              : options.payload,
          ),
        { status: options.httpStatus ?? 200, headers: { 'content-type': 'application/json' } },
      );
    }
    if (options.readResponse) return options.readResponse();
    const rows = url.includes('/rpc/')
      ? options.reviewMissing
        ? []
        : [
            {
              id: reviewId,
              submitted_revision_checksum: options.checksum,
              state_code: options.state ?? 1,
              json: {
                data: {
                  table: options.targetType ?? 'contacts',
                  id,
                  version: options.targetVersion ?? version,
                },
              },
            },
          ]
      : options.noTarget
        ? []
        : [{ id, version, state_code: 0, user_id: actor, json: content }];
    return new Response(JSON.stringify(rows), {
      headers: { 'content-type': 'application/json', 'content-range': `0-0/${rows.length}` },
    });
  };
  return { directory, calls, lookups, fetchImpl, writer: reviewWriter(env, fetchImpl, directory) };
}
