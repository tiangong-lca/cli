import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  fetchCompletePostgrestPages,
  isDatasetMaintenanceSnapshotCompleteness,
  isTransientPaginationError,
  buildSnapshotCompleteness,
  type DatasetMaintenancePage,
} from '../src/lib/maintenance/pagination.js';
import {
  fetchMaintenanceAccountRows,
  fetchMaintenanceVisibleTableRows,
  resolveMaintenanceRemoteContext,
  saveDraftMaintenanceRow,
  deleteMaintenanceRow,
  type DatasetMaintenanceRemoteContext,
} from '../src/lib/maintenance/remote.js';
import { __testInternals as sessionInternals } from '../src/lib/auth/supabase-session.js';
import { CliError } from '../src/shared/errors.js';
import type { FetchLike } from '../src/lib/transport/http.js';

const USER_ID = '11111111-1111-4111-8111-111111111111';
const CLIENT_ID = '22222222-2222-4222-8222-222222222222';
const PROJECT = 'https://example.supabase.co';

function jsonRes(body: unknown, status = 200, headers: Record<string, string> = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json', ...headers },
  });
}

test('isTransientPaginationError distinguishes 521/502/503/504 and timeouts from permanent failures', () => {
  for (const status of [521, 502, 503, 504]) {
    assert.equal(
      isTransientPaginationError(
        new CliError(`HTTP ${status} returned from table`, {
          code: 'DATASET_MAINTENANCE_REMOTE_REQUEST_FAILED',
          details: { status },
        }),
      ),
      true,
    );
    assert.equal(
      isTransientPaginationError(new CliError(`HTTP ${status} returned from table`)),
      true,
    );
  }
  const timeoutErr = new Error('timed out');
  timeoutErr.name = 'TimeoutError';
  assert.equal(isTransientPaginationError(timeoutErr), true);
  const abortErr = new Error('aborted');
  abortErr.name = 'AbortError';
  assert.equal(isTransientPaginationError(abortErr), true);

  assert.equal(
    isTransientPaginationError(
      new CliError('HTTP 500 returned', {
        code: 'DATASET_MAINTENANCE_REMOTE_REQUEST_FAILED',
        details: { status: 500 },
      }),
    ),
    false,
  );
  assert.equal(
    isTransientPaginationError(
      new CliError('HTTP 521 incomplete', {
        code: 'DATASET_MAINTENANCE_SNAPSHOT_INCOMPLETE',
        details: { status: 521 },
      }),
    ),
    false,
  );
  assert.equal(isTransientPaginationError(new Error('generic failure')), false);
  assert.equal(isTransientPaginationError('string error'), false);
});

test('fetchCompletePostgrestPages adaptively halves page size on 521/502/503/504/timeout and preserves exact completeness', async () => {
  const rows = Array.from({ length: 180 }, (_, index) => ({
    id: `row-${String(index).padStart(4, '0')}`,
    version: '01.00.000',
  }));
  const requestedSizes: number[] = [];
  const transientErrors: unknown[] = [
    new CliError('HTTP 521 returned', { code: 'REMOTE', details: { status: 521 } }),
    new CliError('HTTP 502 returned', { code: 'REMOTE', details: { status: 502 } }),
    new CliError('HTTP 503 returned', { code: 'REMOTE', details: { status: 503 } }),
    new CliError('HTTP 504 returned', { code: 'REMOTE', details: { status: 504 } }),
    Object.assign(new Error('timeout'), { name: 'TimeoutError' }),
  ];

  const result = await fetchCompletePostgrestPages<(typeof rows)[number]>({
    table: 'processes',
    requestedPageSize: 1000,
    rowIdentity: (row) => `${row.id}\u0000${row.version}`,
    fetchPage: async (offset, pageSize): Promise<DatasetMaintenancePage<(typeof rows)[number]>> => {
      requestedSizes.push(pageSize);
      if (transientErrors.length > 0) {
        throw transientErrors.shift()!;
      }
      const slice = rows.slice(offset, offset + pageSize);
      return {
        rows: slice,
        source_url: `https://example.test/processes?limit=${pageSize}&offset=${offset}`,
        content_range: `${offset}-${offset + slice.length - 1}/${rows.length}`,
      };
    },
  });

  // 1000 -> 500 -> 250 -> 125 -> 62 -> 50, then stays at 50 for remaining pages (50, 50, 50, 30)
  assert.deepEqual(requestedSizes, [1000, 500, 250, 125, 62, 50, 50, 50, 50]);
  assert.equal(result.rows.length, 180);
  assert.equal(result.completeness.requested_page_size, 1000);
  assert.equal(result.completeness.effective_page_size, 50);
  assert.equal(result.completeness.pages_fetched, 4);

  const snapshot = buildSnapshotCompleteness({
    tables: ['processes'] as const,
    requestedPageSize: 1000,
    results: [{ table: 'processes', completeness: result.completeness }],
  });
  assert.equal(isDatasetMaintenanceSnapshotCompleteness(snapshot, ['processes']), true);
});

test('fetchCompletePostgrestPages fails closed at minPageSize floor, maxAdaptiveRetries, or non-transient error', async () => {
  const sizesAtFloor: number[] = [];
  await assert.rejects(
    () =>
      fetchCompletePostgrestPages({
        table: 'flows',
        requestedPageSize: 100,
        minPageSize: 50,
        rowIdentity: () => 'id',
        fetchPage: async (_offset, pageSize) => {
          sizesAtFloor.push(pageSize);
          throw new CliError('HTTP 521 returned', { code: 'REMOTE', details: { status: 521 } });
        },
      }),
    /HTTP 521/u,
  );
  assert.deepEqual(sizesAtFloor, [100, 50]);

  const sizesAtMaxRetries: number[] = [];
  await assert.rejects(
    () =>
      fetchCompletePostgrestPages({
        table: 'flows',
        requestedPageSize: 1000,
        minPageSize: 10,
        maxAdaptiveRetries: 2,
        rowIdentity: () => 'id',
        fetchPage: async (_offset, pageSize) => {
          sizesAtMaxRetries.push(pageSize);
          throw new CliError('HTTP 503 returned', { code: 'REMOTE', details: { status: 503 } });
        },
      }),
    /HTTP 503/u,
  );
  assert.deepEqual(sizesAtMaxRetries, [1000, 500, 250]);

  let permanentCalls = 0;
  await assert.rejects(
    () =>
      fetchCompletePostgrestPages({
        table: 'flows',
        requestedPageSize: 1000,
        rowIdentity: () => 'id',
        fetchPage: async () => {
          permanentCalls += 1;
          throw new CliError('HTTP 403 returned', { code: 'REMOTE', details: { status: 403 } });
        },
      }),
    /HTTP 403/u,
  );
  assert.equal(permanentCalls, 1);
});

test('maintenance remote refreshes expiring and 401 tokens on read-only loops and never retries mutations', async (t) => {
  sessionInternals.SESSION_MEMORY_CACHE.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-maint-refresh-'));
  t.after(() => {
    sessionInternals.SESSION_MEMORY_CACHE.clear();
    rmSync(dir, { recursive: true, force: true });
  });
  const sessionFile = path.join(dir, 'session.json');
  const now = new Date('2026-12-06T00:00:00.000Z');
  const nowEpoch = Math.floor(now.getTime() / 1000);
  const env: NodeJS.ProcessEnv = {
    TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
    TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-pub-key',
    TIANGONG_LCA_AUTH_MODE: 'oauth',
    TIANGONG_LCA_OAUTH_CLIENT_ID: CLIENT_ID,
    TIANGONG_LCA_SESSION_FILE: sessionFile,
  };
  const identity = sessionInternals.buildRuntimeIdentity({
    apiBaseUrl: `${PROJECT}/functions/v1`,
    publishableKey: 'fixture-pub-key',
    authMode: 'oauth',
    accessToken: null,
    oauthClientId: CLIENT_ID,
    oauthRedirectUri: 'http://127.0.0.1:49191/oauth/callback',
    sessionFile,
    disableSessionCache: false,
    forceReauth: false,
  });
  sessionInternals.writeCachedSessionRecord(
    sessionFile,
    sessionInternals.buildCachedSessionRecord({
      runtime: identity,
      session: {
        access_token: 'token-initial',
        refresh_token: 'refresh-initial',
        expires_at: nowEpoch + 3600,
        expires_in: 3600,
      },
      userEmail: 'owner@example.com',
      grantedScopes: ['openid', 'email'],
      now,
    }),
  );

  let tokenRefreshCount = 0;
  let processReadCalls = 0;
  let mutationPostCalls = 0;
  const fetchImpl: FetchLike = async (url, init) => {
    const auth = new Headers(init?.headers).get('authorization');
    if (url.endsWith('/auth/v1/oauth/token')) {
      tokenRefreshCount += 1;
      return jsonRes({
        access_token: `token-refreshed-${tokenRefreshCount}`,
        refresh_token: `refresh-${tokenRefreshCount}`,
        token_type: 'bearer',
        expires_in: 3600,
        scope: 'openid email',
      });
    }
    if (url.endsWith('/auth/v1/oauth/userinfo')) {
      return jsonRes({ sub: USER_ID, email: 'owner@example.com' });
    }
    if (url.endsWith('/auth/v1/user')) {
      return jsonRes({ id: USER_ID, email: 'owner@example.com' });
    }
    if (url.includes('/rest/v1/rpc/cmd_dataset_delete')) {
      mutationPostCalls += 1;
      return jsonRes({ message: 'unauthorized' }, 401);
    }
    if (url.includes('/rest/v1/processes')) {
      processReadCalls += 1;
      if (processReadCalls === 1) {
        assert.equal(auth, 'Bearer token-initial');
        return jsonRes({ message: 'jwt expired' }, 401);
      }
      if (processReadCalls === 2) {
        assert.equal(auth, 'Bearer token-refreshed-1');
        return jsonRes({ message: 'cloudflare 521' }, 521);
      }
      if (processReadCalls === 3) {
        assert.equal(auth, 'Bearer token-refreshed-1');
        const parsedUrl = new URL(url);
        assert.equal(parsedUrl.searchParams.get('limit'), '500');
      } else {
        assert.equal(auth, 'Bearer token-refreshed-2');
      }
      return jsonRes(
        [
          {
            id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
            version: '01.00.000',
            user_id: USER_ID,
            state_code: 0,
            modified_at: '2026-12-06T00:00:00Z',
            json_ordered: { processDataSet: {} },
            model_id: null,
            rule_verification: true,
          },
        ],
        200,
        { 'content-range': '0-0/1' },
      );
    }
    return jsonRes([], 200, { 'content-range': '*/0' });
  };

  const context = await resolveMaintenanceRemoteContext({ env, fetchImpl, now });
  assert.equal(context.access_token, 'token-initial');

  // Read-only visible table scan handles 401 token refresh AND 521 page-size halving.
  const visible = await fetchMaintenanceVisibleTableRows({
    context,
    table: 'processes',
    pageSize: 1000,
  });
  assert.equal(visible.rows.length, 1);
  assert.equal(tokenRefreshCount, 1);
  assert.equal(context.access_token, 'token-refreshed-1');

  // Proactive refresh when token_expires_at is within the 60s window before read-only account scan.
  context.token_expires_at = nowEpoch + 30;
  const account = await fetchMaintenanceAccountRows({
    context,
    userId: USER_ID,
    pageSize: 100,
  });
  assert.equal(tokenRefreshCount, 2);
  assert.equal(context.access_token, 'token-refreshed-2');
  assert.equal(account.completeness.complete, true);

  // Mutation POST receiving 401 MUST NOT refresh or retry.
  await assert.rejects(
    () =>
      deleteMaintenanceRow({
        context,
        table: 'contacts',
        id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
        version: '01.00.000',
        audit: {},
      }),
    /HTTP 401/u,
  );
  assert.equal(mutationPostCalls, 1);
  assert.equal(tokenRefreshCount, 2);
});

test('saveDraftMaintenanceRow never retries POST on 401 even when refresh callback is configured', async () => {
  let postCalls = 0;
  let refreshCalls = 0;
  const context: DatasetMaintenanceRemoteContext = {
    project_ref: 'example',
    rest_base_url: `${PROJECT}/rest/v1`,
    publishable_key: 'pub',
    access_token: 'tok',
    account: { user_id: USER_ID, email: 'owner@example.com', session_source: 'cache' },
    fetch_impl: async () => {
      postCalls += 1;
      return jsonRes({ message: 'expired' }, 401);
    },
    timeout_ms: 5000,
    token_expires_at: 0,
    refresh_access_token: async () => {
      refreshCalls += 1;
      return 'new-tok';
    },
  };

  await assert.rejects(
    () =>
      saveDraftMaintenanceRow({
        context,
        table: 'contacts',
        id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
        version: '01.00.000',
        payload: { contactDataSet: {} },
        modelId: null,
        ruleVerification: null,
        audit: {},
      }),
    /HTTP 401/u,
  );
  assert.equal(postCalls, 1);
  assert.equal(refreshCalls, 0);

  // Headless access_token mode configures no refresh callback and keeps exact token.
  const headless = await resolveMaintenanceRemoteContext({
    env: {
      TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-pub-key',
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'headless-tok',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
    },
    fetchImpl: async () =>
      jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' }),
  });
  assert.equal(headless.refresh_access_token, undefined);
  assert.equal(headless.access_token, 'headless-tok');
});
