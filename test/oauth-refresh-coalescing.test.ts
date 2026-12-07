import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  __testInternals as sessionInternals,
  createSupabaseDataRuntime,
  resolveSupabaseUserSession,
} from '../src/lib/auth/supabase-session.js';
import {
  fetchMaintenanceExactRows,
  resolveMaintenanceRemoteContext,
} from '../src/lib/maintenance/remote.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  createSupabaseFetch,
  type SupabaseRestRuntime,
} from '../src/lib/transport/supabase-client.js';

const USER_ID = '11111111-1111-4111-8111-111111111111';
const CLIENT_ID = '22222222-2222-4222-8222-222222222222';
const PROJECT = 'https://example.supabase.co';
const NOW = new Date('2026-12-07T00:00:00.000Z');
const NOW_EPOCH = Math.floor(NOW.getTime() / 1000);

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function makeOAuthRuntime(sessionFile: string): SupabaseRestRuntime {
  return {
    apiBaseUrl: `${PROJECT}/functions/v1`,
    publishableKey: 'fixture-pub-key',
    authMode: 'oauth',
    accessToken: null,
    oauthClientId: CLIENT_ID,
    oauthRedirectUri: 'http://127.0.0.1:49191/oauth/callback',
    sessionFile,
    disableSessionCache: false,
    forceReauth: false,
  };
}

function seedSession(
  runtime: SupabaseRestRuntime,
  accessToken: string,
  refreshToken: string,
  expiresAt = NOW_EPOCH + 3600,
) {
  const identity = sessionInternals.buildRuntimeIdentity(runtime);
  sessionInternals.writeCachedSessionRecord(
    runtime.sessionFile!,
    sessionInternals.buildCachedSessionRecord({
      runtime: identity,
      session: {
        access_token: accessToken,
        refresh_token: refreshToken,
        expires_at: expiresAt,
        expires_in: 3600,
      },
      userEmail: 'owner@example.com',
      grantedScopes: ['openid', 'email'],
      now: NOW,
    }),
  );
}

test('20 concurrent 401/403 GET requests coalesce into one OAuth token refresh and cancel 401 response bodies', async (t) => {
  sessionInternals.SESSION_MEMORY_CACHE.clear();
  sessionInternals.IN_FLIGHT_REFRESHES.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-oauth-singleflight-'));
  t.after(() => {
    sessionInternals.SESSION_MEMORY_CACHE.clear();
    sessionInternals.IN_FLIGHT_REFRESHES.clear();
    rmSync(dir, { recursive: true, force: true });
  });

  const sessionFile = path.join(dir, 'session.json');
  const oauthRuntime = makeOAuthRuntime(sessionFile);
  seedSession(oauthRuntime, 'token-stale', 'refresh-initial');

  let oauthTokenCalls = 0;
  let oauthUserInfoCalls = 0;
  let cancelledBodies = 0;
  const fetchImpl: FetchLike = async (url, init) => {
    const auth = new Headers(init?.headers).get('authorization');
    if (url.endsWith('/auth/v1/oauth/token')) {
      oauthTokenCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 20));
      return jsonRes({
        access_token: `token-fresh-${oauthTokenCalls}`,
        refresh_token: `refresh-fresh-${oauthTokenCalls}`,
        token_type: 'bearer',
        expires_in: 3600,
        scope: 'openid email',
      });
    }
    if (url.endsWith('/auth/v1/oauth/userinfo')) {
      oauthUserInfoCalls += 1;
      return jsonRes({ sub: USER_ID, email: 'owner@example.com' });
    }
    if (auth === 'Bearer token-stale') {
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new TextEncoder().encode('{"message":"jwt expired"}'));
        },
        cancel() {
          cancelledBodies += 1;
        },
      });
      return new Response(stream, {
        status: 401,
        headers: { 'Content-Type': 'application/json' },
      });
    }
    assert.equal(auth, 'Bearer token-fresh-1');
    return jsonRes([{ ok: true }]);
  };

  const dataRuntime = createSupabaseDataRuntime({
    runtime: oauthRuntime,
    fetchImpl,
    timeoutMs: 5_000,
    now: NOW,
  });
  const supabaseFetch = createSupabaseFetch(fetchImpl, 5_000, dataRuntime);

  const responses = await Promise.all(
    Array.from({ length: 20 }, (_, i) =>
      supabaseFetch(`${PROJECT}/rest/v1/flows?select=id&offset=${i}`),
    ),
  );
  assert.equal(
    responses.every((res) => res.status === 200),
    true,
  );
  assert.equal(oauthTokenCalls, 1);
  assert.equal(oauthUserInfoCalls, 1);
  assert.equal(cancelledBodies, 20);

  // Staggered/cross-process follow-up 401 with old token reuses the already-refreshed disk token with ZERO extra refresh calls!
  const staggered = await resolveSupabaseUserSession({
    runtime: oauthRuntime,
    fetchImpl,
    now: NOW,
    forceRefresh: true,
    failedAccessToken: 'token-stale',
  });
  assert.equal(staggered.accessToken, 'token-fresh-1');
  assert.equal(oauthTokenCalls, 1);
});

test('concurrent 401 refresh failure coalesces into one attempt and cleans up in-flight state', async (t) => {
  sessionInternals.SESSION_MEMORY_CACHE.clear();
  sessionInternals.IN_FLIGHT_REFRESHES.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-oauth-singleflight-fail-'));
  t.after(() => {
    sessionInternals.SESSION_MEMORY_CACHE.clear();
    sessionInternals.IN_FLIGHT_REFRESHES.clear();
    rmSync(dir, { recursive: true, force: true });
  });

  const sessionFile = path.join(dir, 'session.json');
  const oauthRuntime = makeOAuthRuntime(sessionFile);
  seedSession(oauthRuntime, 'token-expired', 'refresh-initial');

  let oauthTokenCalls = 0;
  let shouldFail = true;
  const fetchImpl: FetchLike = async (url) => {
    if (url.endsWith('/auth/v1/oauth/token')) {
      oauthTokenCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 15));
      if (shouldFail) {
        return jsonRes({ error: 'too_many_requests' }, 429);
      }
      return jsonRes({
        access_token: 'token-recovered',
        refresh_token: 'refresh-recovered',
        token_type: 'bearer',
        expires_in: 3600,
        scope: 'openid email',
      });
    }
    if (url.endsWith('/auth/v1/oauth/userinfo')) {
      return jsonRes({ sub: USER_ID, email: 'owner@example.com' });
    }
    throw new Error(`unexpected URL: ${url}`);
  };

  const results = await Promise.allSettled(
    Array.from({ length: 10 }, () =>
      resolveSupabaseUserSession({
        runtime: oauthRuntime,
        fetchImpl,
        now: NOW,
        forceRefresh: true,
        failedAccessToken: 'token-expired',
      }),
    ),
  );
  assert.equal(
    results.every((entry) => entry.status === 'rejected'),
    true,
  );
  assert.equal(oauthTokenCalls, 1);
  assert.equal(sessionInternals.IN_FLIGHT_REFRESHES.size, 0);

  // Subsequent retry succeeds once transient error clears.
  shouldFail = false;
  const recovered = await resolveSupabaseUserSession({
    runtime: oauthRuntime,
    fetchImpl,
    now: NOW,
    forceRefresh: true,
    failedAccessToken: 'token-expired',
  });
  assert.equal(recovered.accessToken, 'token-recovered');
  assert.equal(oauthTokenCalls, 2);
});

test('maintenance remote concurrent read-only 401s coalesce into one OAuth refresh', async (t) => {
  sessionInternals.SESSION_MEMORY_CACHE.clear();
  sessionInternals.IN_FLIGHT_REFRESHES.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-maint-singleflight-'));
  t.after(() => {
    sessionInternals.SESSION_MEMORY_CACHE.clear();
    sessionInternals.IN_FLIGHT_REFRESHES.clear();
    rmSync(dir, { recursive: true, force: true });
  });

  const sessionFile = path.join(dir, 'session.json');
  const oauthRuntime = makeOAuthRuntime(sessionFile);
  seedSession(oauthRuntime, 'maint-stale', 'maint-refresh');

  let oauthTokenCalls = 0;
  const fetchImpl: FetchLike = async (url, init) => {
    const auth = new Headers(init?.headers).get('authorization');
    if (url.endsWith('/auth/v1/oauth/token')) {
      oauthTokenCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 15));
      return jsonRes({
        access_token: 'maint-fresh',
        refresh_token: 'maint-refresh-2',
        token_type: 'bearer',
        expires_in: 3600,
        scope: 'openid email',
      });
    }
    if (url.endsWith('/auth/v1/oauth/userinfo') || url.endsWith('/auth/v1/user')) {
      return jsonRes({ sub: USER_ID, id: USER_ID, email: 'owner@example.com' });
    }
    if (auth === 'Bearer maint-stale') {
      return jsonRes({ message: 'jwt expired' }, 401);
    }
    assert.equal(auth, 'Bearer maint-fresh');
    return jsonRes([]);
  };

  const context = await resolveMaintenanceRemoteContext({
    env: {
      TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-pub-key',
      TIANGONG_LCA_AUTH_MODE: 'oauth',
      TIANGONG_LCA_OAUTH_CLIENT_ID: CLIENT_ID,
      TIANGONG_LCA_SESSION_FILE: sessionFile,
    },
    fetchImpl,
    now: NOW,
  });

  const reads = await Promise.all(
    Array.from({ length: 5 }, (_, i) =>
      fetchMaintenanceExactRows({
        context,
        table: 'flows',
        id: `00000000-0000-4000-8000-00000000000${i}`,
        version: '01.00.000',
      }),
    ),
  );
  assert.equal(reads.length, 5);
  assert.equal(oauthTokenCalls, 1);
  assert.equal(context.access_token, 'maint-fresh');
});
