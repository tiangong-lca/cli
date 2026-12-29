import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { DatasetReadError, datasetReader } from '../src/adapters/dataset-read.js';
import type {
  DatasetPage,
  DatasetQuery,
  DatasetRead,
  DatasetRecord,
  DatasetSummaryRecord,
} from '../src/application/dataset-types.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { __testInternals as oauthInternals } from '../src/lib/auth/supabase-session.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  createSupabaseFetch,
  requireSupabaseRestRuntime,
  type SupabaseDataRuntime,
} from '../src/lib/transport/supabase-client.js';
import { shellArgument } from '../src/shared/command-continuation.js';
import { CliError } from '../src/shared/errors.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const FIXTURE_CLIENT_ID = '123e4567-e89b-42d3-a456-426614174000';
const DATASET_ID = '11111111-1111-4111-8111-111111111111';
const DATASET_ID_2 = '22222222-2222-4222-8222-222222222222';
const DATASET_ID_3 = '33333333-3333-4333-8333-333333333333';

// Compile-time contract verification for DatasetRead overloads.
function verifyDatasetReadOverloads(read: DatasetRead, dynamicQuery: DatasetQuery) {
  const fullDefault: Promise<DatasetPage<DatasetRecord>> = read('flow', { limit: 1, offset: 0 });
  const fullExplicit: Promise<DatasetPage<DatasetRecord>> = read('flow', {
    limit: 1,
    offset: 0,
    includeContent: true,
  });
  const summary: Promise<DatasetPage<DatasetSummaryRecord>> = read('flow', {
    limit: 1,
    offset: 0,
    includeContent: false,
  });
  const dynamic: Promise<DatasetPage<DatasetSummaryRecord>> = read('flow', dynamicQuery);
  return [fullDefault, fullExplicit, summary, dynamic] as const;
}

function makeTempSessionFile(t: TestContext): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-dataset-read-auth-'));
  t.after(() => {
    oauthInternals.SESSION_MEMORY_CACHE.clear();
    oauthInternals.ACCESS_TOKEN_MEMORY_CACHE.clear();
    rmSync(dir, { recursive: true, force: true });
  });
  return path.join(dir, 'session.json');
}

function createFixtureEnv(sessionFile: string): NodeJS.ProcessEnv {
  return {
    TIANGONG_LCA_API_BASE_URL: 'https://example.supabase.co/functions/v1',
    TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-pub-key',
    TIANGONG_LCA_AUTH_MODE: 'oauth',
    TIANGONG_LCA_OAUTH_CLIENT_ID: FIXTURE_CLIENT_ID,
    TIANGONG_LCA_SESSION_FILE: sessionFile,
  };
}

function writeCachedSession(
  env: NodeJS.ProcessEnv,
  options: { expiresInSeconds: number; accessToken?: string; refreshToken?: string },
) {
  const restRuntime = requireSupabaseRestRuntime(env, { allowProductionDefaults: false });
  const identity = oauthInternals.buildRuntimeIdentity(restRuntime);
  const now = new Date();
  const record = oauthInternals.buildCachedSessionRecord({
    runtime: identity,
    session: {
      access_token: options.accessToken ?? 'oauth-access-token',
      refresh_token: options.refreshToken ?? 'oauth-refresh-token',
      expires_at: Math.floor(now.getTime() / 1_000) + options.expiresInSeconds,
      expires_in: Math.max(1, options.expiresInSeconds),
    },
    userEmail: 'tester@example.com',
    grantedScopes: ['openid', 'email'],
    now,
  });
  oauthInternals.writeCachedSessionRecord(identity.sessionFilePath!, record);
  oauthInternals.SESSION_MEMORY_CACHE.clear();
  return record;
}

function jsonResponse(
  body: unknown,
  status = 200,
  extraHeaders: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json', ...extraHeaders },
  });
}

function runWithFetch(args: string[], env: NodeJS.ProcessEnv, fetchImpl: FetchLike) {
  return runDatasetCommand([...args, '--json'], createDatasetPorts(env, fetchImpl));
}

test('createSupabaseFetch notifies onAuthError and handles abortOnTimeout cleanly', async () => {
  assert.equal(typeof verifyDatasetReadOverloads, 'function');
  const getTokenError = new CliError('login required', {
    code: 'SUPABASE_OAUTH_LOGIN_REQUIRED',
    exitCode: 1,
  });
  const refreshError = new CliError('refresh unavailable', {
    code: 'SUPABASE_OAUTH_REFRESH_UNAVAILABLE',
    exitCode: 1,
  });
  const failingGetRuntime: SupabaseDataRuntime = {
    apiBaseUrl: 'https://example.supabase.co',
    publishableKey: 'pk-test',
    getAccessToken: async () => {
      throw getTokenError;
    },
  };
  let capturedGet: unknown = null;
  const fetchGetWithHook = createSupabaseFetch(
    async () => jsonResponse([]),
    5_000,
    failingGetRuntime,
    {
      onAuthError: (error) => {
        capturedGet = error;
      },
    },
  );
  await assert.rejects(
    () => fetchGetWithHook('https://example.supabase.co/rest/v1/flows'),
    (err: unknown) => err instanceof Error && err.name === 'AbortError',
  );
  assert.equal(capturedGet, getTokenError);

  const fetchGetNoHook = createSupabaseFetch(
    async () => jsonResponse([]),
    5_000,
    failingGetRuntime,
  );
  await assert.rejects(
    () => fetchGetNoHook('https://example.supabase.co/rest/v1/flows'),
    (err) => err === getTokenError,
  );

  const failingRefreshRuntime: SupabaseDataRuntime = {
    apiBaseUrl: 'https://example.supabase.co',
    publishableKey: 'pk-test',
    getAccessToken: async () => 'stale-token',
    refreshAccessToken: async () => {
      throw refreshError;
    },
  };
  let capturedRefresh: unknown = null;
  const unauthorizedFetch: FetchLike = async () => jsonResponse({ message: 'unauthorized' }, 401);
  const fetchRefreshWithHook = createSupabaseFetch(
    unauthorizedFetch,
    5_000,
    failingRefreshRuntime,
    {
      onAuthError: (error) => {
        capturedRefresh = error;
      },
    },
  );
  await assert.rejects(
    () => fetchRefreshWithHook('https://example.supabase.co/rest/v1/flows'),
    (err: unknown) => err instanceof Error && err.name === 'AbortError',
  );
  assert.equal(capturedRefresh, refreshError);

  const fetchRefreshNoHook = createSupabaseFetch(unauthorizedFetch, 5_000, failingRefreshRuntime);
  await assert.rejects(
    () => fetchRefreshNoHook('https://example.supabase.co/rest/v1/flows'),
    (err) => err === refreshError,
  );

  // abortOnTimeout converts TimeoutError to AbortError so PostgREST does not retry timed-out reads
  const timeoutFetch = createSupabaseFetch(
    async () => {
      const err = new Error('timed out');
      err.name = 'TimeoutError';
      throw err;
    },
    5_000,
    undefined,
    { abortOnTimeout: true },
  );
  await assert.rejects(
    () => timeoutFetch('https://example.supabase.co/rest/v1/flows'),
    (err: unknown) => err instanceof Error && err.name === 'AbortError',
  );
});

test('dataset get, list, and versions preserve OAuth authentication errors without remote queries (#641)', async (t) => {
  const sessionFile = makeTempSessionFile(t);
  const env = createFixtureEnv(sessionFile);
  let restRequests = 0;
  const fetchImpl: FetchLike = async (url) => {
    restRequests++;
    throw new Error(`Unexpected request: ${url}`);
  };

  for (const args of [
    ['flow', 'get', '--id', DATASET_ID, '--version', '01.00.000'],
    ['flow', 'list', '--limit', '1'],
    ['process', 'versions', '--id', DATASET_ID],
  ]) {
    const reply = await runWithFetch(args, env, fetchImpl);
    assert.equal(reply.exitCode, 1, args.join(' '));
    const payload = JSON.parse(reply.stdout);
    assert.equal(payload.status, 'failed');
    assert.equal(payload.outcome, 'authentication');
    assert.equal(payload.error.category, 'authentication');
    assert.equal(payload.error.code, 'SUPABASE_OAUTH_LOGIN_REQUIRED');
  }
  assert.equal(restRequests, 0);
});

test('expiring OAuth session refreshes only once per dataset read even when expires_in equals freshness window (#641)', async (t) => {
  const sessionFile = makeTempSessionFile(t);
  const env = createFixtureEnv(sessionFile);
  writeCachedSession(env, { expiresInSeconds: -60, accessToken: 'expired-token' });

  let tokenCalls = 0;
  let userInfoCalls = 0;
  let restCalls = 0;
  const reply = await runWithFetch(['flow', 'list', '--limit', '1'], env, async (url) => {
    if (url.includes('/auth/v1/oauth/token')) {
      tokenCalls++;
      return jsonResponse({
        access_token: 'refreshed-access-token',
        refresh_token: 'refreshed-refresh-token',
        token_type: 'bearer',
        // Exactly 300s (matches the freshness buffer window) would trigger a 2nd refresh if getAccessToken ran twice.
        expires_in: 300,
      });
    }
    if (url.includes('/auth/v1/oauth/userinfo')) {
      userInfoCalls++;
      return jsonResponse({
        sub: '223e4567-e89b-42d3-a456-426614174000',
        email: 'tester@example.com',
      });
    }
    if (url.includes('/rest/v1/flows')) {
      restCalls++;
      return jsonResponse([]);
    }
    throw new Error(`Unexpected URL: ${url}`);
  });
  assert.equal(reply.exitCode, 0);
  assert.equal(tokenCalls, 1);
  assert.equal(userInfoCalls, 1);
  assert.equal(restCalls, 1);
});

test('dataset reads propagate 401-triggered OAuth refresh failures and distinguish access-token outages (#641)', async (t) => {
  const sessionFile = makeTempSessionFile(t);
  const env = createFixtureEnv(sessionFile);

  // 1) invalid_grant on 401-triggered refresh -> SUPABASE_OAUTH_LOGIN_REQUIRED (single attempt)
  writeCachedSession(env, { expiresInSeconds: 3600 });
  let invalidGrantTokenCalls = 0;
  const invalidGrantReply = await runWithFetch(
    ['flow', 'list', '--limit', '1'],
    env,
    async (url) => {
      if (url.includes('/rest/v1/'))
        return jsonResponse({ code: 'PGRST301', message: 'JWT expired' }, 401);
      if (url.includes('/auth/v1/oauth/token')) {
        invalidGrantTokenCalls++;
        return jsonResponse({ error: 'invalid_grant', error_description: 'revoked' }, 400);
      }
      throw new Error(`Unexpected URL: ${url}`);
    },
  );
  const invalidGrant = JSON.parse(invalidGrantReply.stdout);
  assert.equal(invalidGrantReply.exitCode, 1);
  assert.equal(invalidGrant.error.category, 'authentication');
  assert.equal(invalidGrant.error.code, 'SUPABASE_OAUTH_LOGIN_REQUIRED');
  assert.equal(invalidGrantTokenCalls, 1);

  // 2) transient 503 on 401-triggered refresh -> SUPABASE_OAUTH_REFRESH_UNAVAILABLE (single attempt)
  writeCachedSession(env, { expiresInSeconds: 3600 });
  let unavailableTokenCalls = 0;
  const unavailableReply = await runWithFetch(
    ['process', 'versions', '--id', DATASET_ID],
    env,
    async (url) => {
      if (url.includes('/rest/v1/')) return jsonResponse({ message: 'unauthorized' }, 401);
      if (url.includes('/auth/v1/oauth/token')) {
        unavailableTokenCalls++;
        return jsonResponse({ error: 'temporarily_unavailable' }, 503);
      }
      throw new Error(`Unexpected URL: ${url}`);
    },
  );
  const unavailable = JSON.parse(unavailableReply.stdout);
  assert.equal(unavailableReply.exitCode, 1);
  assert.equal(unavailable.error.category, 'authentication');
  assert.equal(unavailable.error.code, 'SUPABASE_OAUTH_REFRESH_UNAVAILABLE');
  assert.equal(unavailableTokenCalls, 1);

  // 3) concurrent session file mutation during 401-triggered refresh -> SUPABASE_OAUTH_SESSION_CHANGED
  writeCachedSession(env, {
    expiresInSeconds: 3600,
    accessToken: 'token-v1',
    refreshToken: 'refresh-v1',
  });
  const changedReply = await runWithFetch(
    ['flow', 'get', '--id', DATASET_ID, '--version', '01.00.000'],
    env,
    async (url) => {
      if (url.includes('/rest/v1/')) return jsonResponse({ message: 'unauthorized' }, 401);
      if (url.includes('/auth/v1/oauth/token')) {
        writeCachedSession(env, {
          expiresInSeconds: 3600,
          accessToken: 'token-v2',
          refreshToken: 'refresh-v2',
        });
        return jsonResponse({
          access_token: 'rotated-access',
          refresh_token: 'rotated-refresh',
          token_type: 'bearer',
          expires_in: 3600,
        });
      }
      throw new Error(`Unexpected URL: ${url}`);
    },
  );
  const changed = JSON.parse(changedReply.stdout);
  assert.equal(changedReply.exitCode, 1);
  assert.equal(changed.error.category, 'authentication');
  assert.equal(changed.error.code, 'SUPABASE_OAUTH_SESSION_CHANGED');

  // 4) invalid explicit access token (401) -> SUPABASE_ACCESS_TOKEN_INVALID (authentication)
  oauthInternals.ACCESS_TOKEN_MEMORY_CACHE.clear();
  const tokenEnv = buildSupabaseTestEnv({
    TIANGONG_LCA_AUTH_MODE: 'access-token',
    TIANGONG_LCA_ACCESS_TOKEN: 'bad-explicit-token',
  });
  const invalidTokenReply = await runWithFetch(
    ['flow', 'list', '--limit', '1'],
    tokenEnv,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return jsonResponse({ message: 'invalid jwt' }, 401);
      throw new Error(`Unexpected URL: ${url}`);
    },
  );
  const invalidToken = JSON.parse(invalidTokenReply.stdout);
  assert.equal(invalidTokenReply.exitCode, 1);
  assert.equal(invalidToken.error.category, 'authentication');
  assert.equal(invalidToken.error.code, 'SUPABASE_ACCESS_TOKEN_INVALID');

  // 5) access-token verification outages (429, 503, 504, network error) -> service, NOT authentication
  for (const mode of [429, 503, 504, 'network'] as const) {
    oauthInternals.ACCESS_TOKEN_MEMORY_CACHE.clear();
    const outageReply = await runWithFetch(
      ['flow', 'list', '--limit', '1'],
      tokenEnv,
      async (url) => {
        if (isSupabaseAuthTokenUrl(url)) {
          if (mode === 'network') throw new TypeError('network down');
          return jsonResponse({ message: 'service unavailable' }, mode);
        }
        throw new Error(`Unexpected URL: ${url}`);
      },
    );
    const outage = JSON.parse(outageReply.stdout);
    assert.equal(outageReply.exitCode, 1, String(mode));
    assert.equal(outage.error.category, 'service', String(mode));
    assert.equal(outage.error.code, 'SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE', String(mode));
  }
});

test('dataset list and versions omit json/json_tg unless --fields content and preserve server-capped cursor pagination (#561)', async (t) => {
  const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
  const observed: Array<{ url: URL; headers: Headers }> = [];
  const fetchImpl: FetchLike = async (url, init) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    const parsedUrl = new URL(url);
    const headers = new Headers(init?.headers);
    observed.push({ url: parsedUrl, headers });
    const selectParam = parsedUrl.searchParams.get('select');
    const offsetParam = parsedUrl.searchParams.get('offset');
    const limitParam = parsedUrl.searchParams.get('limit');
    if (parsedUrl.pathname.endsWith('/processes') && !parsedUrl.searchParams.get('id')) {
      if (selectParam === 'id') {
        // Existence probe after the last short page
        return jsonResponse([]);
      }
      if (offsetParam === '0' && limitParam === '3') {
        return jsonResponse([
          {
            id: DATASET_ID,
            version: '01.00.000',
            user_id: 'owner-1',
            state_code: 0,
            modified_at: '2026-12-01T00:00:00Z',
            model_id: null,
            model_version: null,
          },
          {
            id: DATASET_ID_2,
            version: '01.00.000',
            user_id: 'owner-1',
            state_code: 0,
            modified_at: '2026-12-01T00:00:00Z',
            model_id: 'model-1',
            model_version: '01.00.000',
          },
          {
            id: DATASET_ID_3,
            version: '01.00.000',
            user_id: 'owner-1',
            state_code: 0,
            modified_at: '2026-12-01T00:00:00Z',
            model_id: null,
            model_version: null,
          },
        ]);
      }
      if (offsetParam === '2' && limitParam === '3') {
        return jsonResponse([
          {
            id: DATASET_ID_3,
            version: '01.00.000',
            user_id: 'owner-1',
            state_code: 0,
            modified_at: '2026-12-01T00:00:00Z',
            model_id: null,
            model_version: null,
          },
        ]);
      }
      return jsonResponse([
        {
          id: DATASET_ID,
          version: '01.00.000',
          user_id: 'owner-1',
          state_code: 0,
          modified_at: '2026-12-01T00:00:00Z',
          json: { processDataSet: { ok: true } },
          model_id: null,
          model_version: null,
        },
        {
          id: DATASET_ID_2,
          version: '01.00.000',
          user_id: 'owner-1',
          state_code: 0,
          modified_at: '2026-12-01T00:00:00Z',
          json: 'not-even-normalized-because-probe-row-is-sliced',
          model_id: null,
          model_version: null,
        },
      ]);
    }
    if (parsedUrl.pathname.endsWith('/lifecyclemodels')) {
      if (selectParam === 'id') return jsonResponse([]);
      return jsonResponse([
        {
          id: DATASET_ID,
          version: '01.00.000',
          user_id: 'owner-1',
          state_code: 100,
          modified_at: '2026-12-01T00:00:00Z',
        },
      ]);
    }
    // versions query for process
    return jsonResponse(
      [
        {
          id: DATASET_ID,
          version: '01.00.000',
          user_id: 'owner-1',
          state_code: 100,
          modified_at: '2026-12-01T00:00:00Z',
          model_id: null,
          model_version: null,
        },
      ],
      200,
      { 'content-range': '0-0/1' },
    );
  };

  // 1) process list without --fields content -> no json, no Prefer: count=exact, offset=0&limit=3, hasMore: true (1 query)
  const firstPage = await runWithFetch(
    ['process', 'list', '--state', '0', '--limit', '2'],
    env,
    fetchImpl,
  );
  assert.equal(firstPage.exitCode, 0);
  const firstJson = JSON.parse(firstPage.stdout);
  assert.equal(firstJson.data.items.length, 2);
  assert.equal(firstJson.data.items[1].model_id, 'model-1');
  assert.equal(firstJson.completeness.total, null);
  assert.equal(firstJson.completeness.hasMore, true);
  assert.equal(firstJson.completeness.truncated, false);
  assert.ok(typeof firstJson.completeness.nextCursor === 'string');
  assert.match(firstJson.nextActions[0].command, /--cursor/);
  assert.equal(observed.length, 1);
  assert.equal(
    observed[0]!.url.searchParams.get('select'),
    'id,version,user_id,state_code,modified_at,model_id,model_version',
  );
  assert.equal(observed[0]!.headers.get('prefer'), null);
  assert.equal(observed[0]!.url.searchParams.get('offset'), '0');
  assert.equal(observed[0]!.url.searchParams.get('limit'), '3');

  // 2) follow nextCursor -> offset=2, limit=3 + id-only existence probe at offset=3 -> hasMore: false
  const secondPage = await runWithFetch(
    [
      'process',
      'list',
      '--state',
      '0',
      '--limit',
      '2',
      '--cursor',
      firstJson.completeness.nextCursor,
    ],
    env,
    fetchImpl,
  );
  assert.equal(secondPage.exitCode, 0);
  const secondJson = JSON.parse(secondPage.stdout);
  assert.equal(secondJson.data.items.length, 1);
  assert.equal(secondJson.completeness.total, null);
  assert.equal(secondJson.completeness.hasMore, false);
  assert.equal(secondJson.completeness.nextCursor, null);
  assert.equal(secondJson.completeness.truncated, false);
  assert.equal(observed[1]!.url.searchParams.get('offset'), '2');
  assert.equal(observed[1]!.url.searchParams.get('limit'), '3');
  assert.equal(observed[2]!.url.searchParams.get('select'), 'id');
  assert.equal(observed[2]!.url.searchParams.get('offset'), '3');
  assert.equal(observed[2]!.url.searchParams.get('limit'), '1');

  // 3) model list without --fields content omits both json and json_tg
  const modelList = await runWithFetch(['model', 'list', '--limit', '2'], env, fetchImpl);
  assert.equal(modelList.exitCode, 0);
  assert.equal(
    observed[3]!.url.searchParams.get('select'),
    'id,version,user_id,state_code,modified_at',
  );
  assert.equal(observed[3]!.headers.get('prefer'), null);

  // 4) process list WITH --fields id,version,content selects json and slices probe row before normalization
  const withContent = await runWithFetch(
    ['process', 'list', '--fields', 'id,version,content', '--limit', '1'],
    env,
    fetchImpl,
  );
  assert.equal(withContent.exitCode, 0);
  const withContentJson = JSON.parse(withContent.stdout);
  assert.equal(withContentJson.data.items.length, 1);
  assert.deepEqual(withContentJson.data.items[0].content, { processDataSet: { ok: true } });
  assert.equal(withContentJson.completeness.hasMore, true);
  assert.equal(
    observed[5]!.url.searchParams.get('select'),
    'id,version,user_id,state_code,modified_at,json,model_id,model_version',
  );

  // 5) process versions without --fields content omits json while retaining exact count for single id
  const versions = await runWithFetch(['process', 'versions', '--id', DATASET_ID], env, fetchImpl);
  assert.equal(versions.exitCode, 0);
  const versionsJson = JSON.parse(versions.stdout);
  assert.equal(versionsJson.completeness.total, 1);
  assert.equal(versionsJson.completeness.hasMore, false);
  assert.equal(
    observed[6]!.url.searchParams.get('select'),
    'id,version,user_id,state_code,modified_at,model_id,model_version',
  );
  assert.match(String(observed[6]!.headers.get('prefer')), /count=exact/);

  // 6) server-capped page: 2 records exist, caller asks --limit 2, server caps every response to 1 row
  const allRows = [
    {
      id: DATASET_ID,
      version: '01.00.000',
      user_id: 'owner-1',
      state_code: 100,
      modified_at: '2026-12-01T00:00:00Z',
    },
    {
      id: DATASET_ID_2,
      version: '01.00.000',
      user_id: 'owner-1',
      state_code: 100,
      modified_at: '2026-12-01T00:00:00Z',
    },
  ];
  const cappedFetch: FetchLike = async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    const parsedUrl = new URL(url);
    const offset = Number(parsedUrl.searchParams.get('offset') ?? '0');
    const serverCap = 1;
    const sliced = allRows.slice(offset, offset + serverCap);
    return jsonResponse(
      parsedUrl.searchParams.get('select') === 'id' ? sliced.map(({ id }) => ({ id })) : sliced,
      200,
      { 'content-range': sliced.length ? `${offset}-${offset + sliced.length - 1}/*` : '*/0' },
    );
  };
  const cappedPage1 = await runWithFetch(['flow', 'list', '--limit', '2'], env, cappedFetch);
  assert.equal(cappedPage1.exitCode, 0);
  const cappedJson1 = JSON.parse(cappedPage1.stdout);
  assert.equal(cappedJson1.data.items.length, 1);
  assert.equal(cappedJson1.data.items[0].id, DATASET_ID);
  assert.equal(cappedJson1.completeness.hasMore, true);
  assert.equal(cappedJson1.completeness.truncated, false);
  assert.ok(typeof cappedJson1.completeness.nextCursor === 'string');

  const cappedPage2 = await runWithFetch(
    ['flow', 'list', '--limit', '2', '--cursor', cappedJson1.completeness.nextCursor],
    env,
    cappedFetch,
  );
  assert.equal(cappedPage2.exitCode, 0);
  const cappedJson2 = JSON.parse(cappedPage2.stdout);
  assert.equal(cappedJson2.data.items.length, 1);
  assert.equal(cappedJson2.data.items[0].id, DATASET_ID_2);
  assert.equal(cappedJson2.completeness.hasMore, false);
  assert.equal(cappedJson2.completeness.nextCursor, null);

  // 7) server-cap existence probe error paths (auth failure, remote error, malformed probe array)
  const sessionFile = makeTempSessionFile(t);
  const fixtureEnv = createFixtureEnv(sessionFile);
  writeCachedSession(fixtureEnv, { expiresInSeconds: 3600 });
  const probeAuthFail = await runWithFetch(
    ['flow', 'list', '--limit', '2'],
    fixtureEnv,
    async (url) => {
      if (url.includes('/auth/v1/oauth/token'))
        return jsonResponse({ error: 'invalid_grant' }, 400);
      const parsedUrl = new URL(url);
      if (parsedUrl.searchParams.get('select') === 'id')
        return jsonResponse({ message: 'expired' }, 401);
      return jsonResponse([allRows[0]]);
    },
  );
  assert.equal(JSON.parse(probeAuthFail.stdout).error.code, 'SUPABASE_OAUTH_LOGIN_REQUIRED');

  const probeRemoteFail = await runWithFetch(['flow', 'list', '--limit', '2'], env, async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    const parsedUrl = new URL(url);
    if (parsedUrl.searchParams.get('select') === 'id')
      return jsonResponse({ code: '57014', message: 'statement timeout' }, 500);
    return jsonResponse([allRows[0]]);
  });
  const probeRemoteJson = JSON.parse(probeRemoteFail.stdout);
  assert.equal(probeRemoteJson.error.code, 'DATASET_READ_FAILED');
  assert.equal(probeRemoteJson.error.serviceCode, '57014');
  assert.equal(probeRemoteJson.error.timedOut, true);

  await assert.rejects(
    () =>
      datasetReader(env, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        const parsedUrl = new URL(url);
        if (parsedUrl.searchParams.get('select') === 'id')
          return jsonResponse([{ id: DATASET_ID }, { id: DATASET_ID_2 }]);
        return jsonResponse([allRows[0]]);
      })('flow', { limit: 2, offset: 0, includeContent: false, omitExactCount: true }),
    (error: unknown) => error instanceof CliError && error.code === 'DATASET_RESPONSE_INVALID',
  );

  // 8) server returning more than limit + 1 rows on omitExactCount fails closed with DATASET_RESPONSE_INVALID
  const oversize = datasetReader(env, async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    return jsonResponse([
      { id: DATASET_ID, version: '01' },
      { id: DATASET_ID_2, version: '01' },
      { id: DATASET_ID_3, version: '01' },
    ]);
  });
  await assert.rejects(
    () => oversize('flow', { limit: 1, offset: 0, includeContent: false, omitExactCount: true }),
    (error: unknown) => error instanceof CliError && error.code === 'DATASET_RESPONSE_INVALID',
  );
});

test('dataset read surfaces sanitized httpStatus, serviceCode, timedOut, action-specific guidance, and fails closed on 404 array (#561)', async () => {
  const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });

  // 1) Postgres 57014 statement timeout on list with --owner preserves --owner in suggested command
  const pgTimeoutReply = await runWithFetch(
    ['process', 'list', '--owner', 'owner-1', '--limit', '20'],
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      return jsonResponse(
        {
          code: '57014',
          message: 'canceling statement due to statement timeout SECRET_SQL_TRACE',
          details: 'SECRET_DETAIL',
          hint: 'SECRET_HINT',
        },
        500,
      );
    },
  );
  assert.equal(pgTimeoutReply.exitCode, 1);
  assert.ok(!pgTimeoutReply.stdout.includes('SECRET_'));
  const pgTimeout = JSON.parse(pgTimeoutReply.stdout);
  assert.equal(pgTimeout.error.category, 'service');
  assert.equal(pgTimeout.error.code, 'DATASET_READ_FAILED');
  assert.equal(pgTimeout.error.httpStatus, 500);
  assert.equal(pgTimeout.error.serviceCode, '57014');
  assert.equal(pgTimeout.error.timedOut, true);
  assert.match(pgTimeout.summary, /timed out/i);
  assert.equal(
    pgTimeout.nextActions[0].command,
    `tiangong-lca dataset process list --owner ${shellArgument('owner-1')} --state 100 --limit 20 --json`,
  );

  // 2) Both TimeoutError and AbortError abort immediately on attempt 1 (zero PostgREST retries) and emit error.timedOut
  for (const errorName of ['TimeoutError', 'AbortError'] as const) {
    let attempts = 0;
    const reply = await runWithFetch(['process', 'list', '--limit', '20'], env, async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      attempts++;
      const err = new Error('The operation was aborted due to timeout SECRET_INTERNAL');
      err.name = errorName;
      throw err;
    });
    assert.equal(attempts, 1, errorName);
    assert.equal(reply.exitCode, 1, errorName);
    assert.ok(!reply.stdout.includes('SECRET_INTERNAL'));
    const body = JSON.parse(reply.stdout);
    assert.equal(body.error.category, 'service');
    assert.equal(body.error.code, 'DATASET_READ_FAILED');
    assert.equal(body.error.httpStatus, undefined);
    assert.equal(body.error.serviceCode, undefined);
    assert.equal(body.error.timedOut, true);
    assert.equal(
      body.nextActions[0].command,
      'tiangong-lca dataset process list --state 100 --limit 20 --json',
    );
  }

  // 3) Action-specific timeout guidance: versions vs get (no unsupported flags)
  const versionsTimeoutReply = await runWithFetch(
    ['process', 'versions', '--id', DATASET_ID],
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      return jsonResponse({ message: 'request timeout SECRET_VER' }, 408);
    },
  );
  assert.ok(!versionsTimeoutReply.stdout.includes('SECRET_VER'));
  const versionsTimeout = JSON.parse(versionsTimeoutReply.stdout);
  assert.equal(versionsTimeout.error.httpStatus, 408);
  assert.equal(versionsTimeout.error.timedOut, true);
  assert.ok(!versionsTimeout.summary.includes('--owner'));
  assert.match(versionsTimeout.nextActions[0].description, /--limit.*--fields content/);

  const getTimeoutReply = await runWithFetch(
    ['process', 'get', '--id', DATASET_ID, '--version', '01.00.000'],
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      return jsonResponse({ message: 'gateway timeout SECRET_GW' }, 504);
    },
  );
  assert.equal(getTimeoutReply.exitCode, 1);
  assert.ok(!getTimeoutReply.stdout.includes('SECRET_GW'));
  const getTimeout = JSON.parse(getTimeoutReply.stdout);
  assert.equal(getTimeout.error.httpStatus, 504);
  assert.equal(getTimeout.error.timedOut, true);
  assert.ok(!getTimeout.summary.includes('--owner'));
  assert.ok(!getTimeout.summary.includes('--limit'));
  assert.match(getTimeout.nextActions[0].description, /doctor/);

  // 4) Malformed backend error codes (numeric or object) keep DATASET_READ_FAILED + httpStatus without crashing
  for (const malformedBody of [
    { code: 57014, message: { nested: true }, details: 123 },
    { code: { raw: '57014' }, message: 'boom SECRET_BAD' },
  ]) {
    const reply = await runWithFetch(['flow', 'list', '--limit', '1'], env, async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      return jsonResponse(malformedBody, 500);
    });
    assert.ok(!reply.stdout.includes('SECRET_BAD'));
    const body = JSON.parse(reply.stdout);
    assert.equal(body.error.code, 'DATASET_READ_FAILED');
    assert.equal(body.error.httpStatus, 500);
    assert.equal(body.error.serviceCode, undefined);
    assert.equal(body.error.timedOut, undefined);
  }

  // 5) Genuine HTTP 403 / 42501 RLS error under valid session -> service category, allowlisted serviceCode, redacted message
  const rlsReply = await runWithFetch(['flow', 'list', '--limit', '1'], env, async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    return jsonResponse(
      {
        code: '42501',
        message: 'permission denied for table flows SECRET_RLS',
        hint: 'SECRET_HINT',
      },
      403,
    );
  });
  assert.equal(rlsReply.exitCode, 1);
  assert.ok(!rlsReply.stdout.includes('SECRET_'));
  const rls = JSON.parse(rlsReply.stdout);
  assert.equal(rls.error.category, 'service');
  assert.equal(rls.error.code, 'DATASET_READ_FAILED');
  assert.equal(rls.error.httpStatus, 403);
  assert.equal(rls.error.serviceCode, '42501');
  assert.equal(rls.error.timedOut, undefined);
  assert.equal(rls.nextActions.length, 1);

  // 6) Non-allowlisted upstream code is dropped, and non-timeout network failure stays service without timedOut
  const unknownCodeReply = await runWithFetch(
    ['flow', 'list', '--limit', '1'],
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      return jsonResponse({ code: 'UPSTREAM_SECRET_CODE', message: 'boom SECRET_MSG' }, 502);
    },
  );
  assert.ok(!unknownCodeReply.stdout.includes('SECRET_'));
  const unknownCode = JSON.parse(unknownCodeReply.stdout);
  assert.equal(unknownCode.error.httpStatus, 502);
  assert.equal(unknownCode.error.serviceCode, undefined);

  const networkErrorReply = await runWithFetch(
    ['flow', 'list', '--limit', '1'],
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      throw new TypeError('fetch failed SECRET_NET');
    },
  );
  assert.ok(!networkErrorReply.stdout.includes('SECRET_NET'));
  const networkError = JSON.parse(networkErrorReply.stdout);
  assert.equal(networkError.error.category, 'service');
  assert.equal(networkError.error.code, 'DATASET_READ_FAILED');
  assert.equal(networkError.error.httpStatus, undefined);
  assert.equal(networkError.error.serviceCode, undefined);
  assert.equal(networkError.error.timedOut, undefined);
  assert.equal(networkError.nextActions.length, 1);

  // 7) HTTP 404 with array body [] fails closed instead of pretending empty result; 404 JSON object preserves serviceCode
  const array404Reply = await runWithFetch(['flow', 'list', '--limit', '1'], env, async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    return jsonResponse([], 404);
  });
  const array404 = JSON.parse(array404Reply.stdout);
  assert.equal(array404Reply.exitCode, 1);
  assert.equal(array404.error.code, 'DATASET_READ_FAILED');
  assert.equal(array404.error.httpStatus, 404);

  const object404Reply = await runWithFetch(['flow', 'list', '--limit', '1'], env, async (url) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    return jsonResponse({ code: 'PGRST205', message: 'table missing SECRET_404' }, 404);
  });
  assert.ok(!object404Reply.stdout.includes('SECRET_404'));
  const object404 = JSON.parse(object404Reply.stdout);
  assert.equal(object404Reply.exitCode, 1);
  assert.equal(object404.error.code, 'DATASET_READ_FAILED');
  assert.equal(object404.error.httpStatus, 404);
  assert.equal(object404.error.serviceCode, 'PGRST205');

  // 8) Direct DatasetReadError check via reader for non-408/404 status
  await assert.rejects(
    () =>
      datasetReader(env, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        return jsonResponse({ message: 'request timeout' }, 408);
      })('flow', { limit: 1, offset: 0 }),
    (error: unknown) =>
      error instanceof DatasetReadError &&
      error.httpStatus === 408 &&
      error.serviceCode === undefined &&
      error.timedOut === true,
  );
});
