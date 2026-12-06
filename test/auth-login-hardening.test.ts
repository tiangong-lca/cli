import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli, type CliDeps } from '../src/cli.js';
import { buildOAuthAuthorizationUrl } from '../src/lib/auth/oauth-pkce.js';
import { __testInternals, loginWithSupabaseOAuth } from '../src/lib/auth/supabase-session.js';
import type { SupabaseRestRuntime } from '../src/lib/transport/supabase-client.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { CliError } from '../src/shared/errors.js';
import { buildSupabaseTestEnv } from './helpers/supabase-auth.js';
import { loadDistModule } from './helpers/load-dist-module.js';

const CLIENT_ID = '123e4567-e89b-42d3-a456-426614174000';
const USER_ID = '223e4567-e89b-42d3-a456-426614174000';
const OTHER_USER_ID = '333e4567-e89b-42d3-a456-426614174000';
const PROJECT_URL = 'https://example.supabase.co';
const REDIRECT_URI = 'http://127.0.0.1:49191/oauth/callback';

function oauthRuntime(sessionFile: string): SupabaseRestRuntime {
  return {
    apiBaseUrl: `${PROJECT_URL}/functions/v1`,
    publishableKey: 'fixture-publishable-key',
    authMode: 'oauth',
    accessToken: null,
    oauthClientId: CLIENT_ID,
    oauthRedirectUri: REDIRECT_URI,
    sessionFile,
    disableSessionCache: false,
    forceReauth: false,
  };
}

function makeDeps(overrides: Partial<CliDeps> = {}): CliDeps {
  return {
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_API_BASE_URL: `${PROJECT_URL}/functions/v1`,
      TIANGONG_LCA_AUTH_MODE: 'oauth',
      TIANGONG_LCA_OAUTH_CLIENT_ID: CLIENT_ID,
    }),
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl: (async () => {
      throw new Error('unexpected network');
    }) as FetchLike,
    ...overrides,
  };
}

test('buildOAuthAuthorizationUrl includes prompt=login and login_hint only when requested', () => {
  const withPromptAndHint = new URL(
    buildOAuthAuthorizationUrl({
      projectBaseUrl: PROJECT_URL,
      clientId: CLIENT_ID,
      redirectUri: REDIRECT_URI,
      codeChallenge: 'c'.repeat(43),
      state: 's'.repeat(43),
      promptLogin: true,
      loginHint: '  Operator@Example.COM  ',
    }),
  );
  assert.equal(withPromptAndHint.searchParams.get('prompt'), 'login');
  assert.equal(withPromptAndHint.searchParams.get('login_hint'), 'Operator@Example.COM');

  const withoutExtras = new URL(
    buildOAuthAuthorizationUrl({
      projectBaseUrl: PROJECT_URL,
      clientId: CLIENT_ID,
      redirectUri: REDIRECT_URI,
      codeChallenge: 'c'.repeat(43),
      state: 's'.repeat(43),
      promptLogin: false,
      loginHint: '   ',
    }),
  );
  assert.equal(withoutExtras.searchParams.get('prompt'), null);
  assert.equal(withoutExtras.searchParams.get('login_hint'), null);
});

test('loginWithSupabaseOAuth prints authorization URL immediately and verifies expect-email and expect-user-id', async (t) => {
  __testInternals.SESSION_MEMORY_CACHE.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-auth-login-hardening-'));
  t.after(() => {
    __testInternals.SESSION_MEMORY_CACHE.clear();
    rmSync(dir, { recursive: true, force: true });
  });
  const sessionFile = path.join(dir, 'session.json');
  const events: string[] = [];
  let emittedUrl = '';

  const receipt = await loginWithSupabaseOAuth({
    runtime: oauthRuntime(sessionFile),
    fetchImpl: (async () => {
      throw new Error('unused');
    }) as FetchLike,
    expectEmail: 'Operator@Example.com',
    expectUserId: USER_ID.toUpperCase(),
    onAuthorizationUrl: (url) => {
      events.push('url');
      emittedUrl = url;
    },
    receiveCallbackImpl: async (options) => {
      await options.onListening();
      return 'auth-code';
    },
    openBrowserImpl: async (url) => {
      events.push('browser');
      assert.equal(url, emittedUrl);
      const parsed = new URL(url);
      assert.equal(parsed.searchParams.get('prompt'), 'login');
      assert.equal(parsed.searchParams.get('login_hint'), 'Operator@Example.com');
    },
    exchangeCodeImpl: async () => ({
      accessToken: 'access-1',
      refreshToken: 'refresh-1',
      expiresIn: 3600,
      scope: ['email', 'openid'],
    }),
    fetchUserInfoImpl: async () => ({
      userId: USER_ID,
      email: 'operator@example.com',
    }),
  });

  assert.deepEqual(events, ['url', 'browser']);
  assert.deepEqual(receipt.identity, {
    userId: USER_ID,
    emailRedacted: 'op****@example.com',
  });
  assert.equal(JSON.stringify(receipt).includes('operator@example.com'), false);
  assert.equal(existsSync(sessionFile), true);
});

test('loginWithSupabaseOAuth fails closed on account mismatch without overwriting existing session', async (t) => {
  __testInternals.SESSION_MEMORY_CACHE.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-auth-login-mismatch-'));
  t.after(() => {
    __testInternals.SESSION_MEMORY_CACHE.clear();
    rmSync(dir, { recursive: true, force: true });
  });
  const sessionFile = path.join(dir, 'session.json');
  const originalSession = JSON.stringify({ sentinel: 'original-session-preserved' });
  writeFileSync(sessionFile, originalSession, { mode: 0o600 });

  for (const mismatchCase of [
    {
      name: 'email mismatch',
      expectEmail: 'expected@example.com',
      expectUserId: undefined,
      actual: { userId: USER_ID, email: 'wrong-user@example.com' },
    },
    {
      name: 'userId mismatch',
      expectEmail: undefined,
      expectUserId: USER_ID,
      actual: { userId: OTHER_USER_ID, email: 'expected@example.com' },
    },
  ]) {
    await assert.rejects(
      () =>
        loginWithSupabaseOAuth({
          runtime: oauthRuntime(sessionFile),
          fetchImpl: (async () => {
            throw new Error('unused');
          }) as FetchLike,
          expectEmail: mismatchCase.expectEmail,
          expectUserId: mismatchCase.expectUserId,
          onAuthorizationUrl: () => undefined,
          receiveCallbackImpl: async (options) => {
            await options.onListening();
            return 'auth-code';
          },
          openBrowserImpl: async () => undefined,
          exchangeCodeImpl: async () => ({
            accessToken: 'access-wrong',
            refreshToken: 'refresh-wrong',
            expiresIn: 3600,
            scope: ['email'],
          }),
          fetchUserInfoImpl: async () => mismatchCase.actual,
        }),
      (error: unknown) => {
        assert.ok(error instanceof CliError, mismatchCase.name);
        assert.equal(error.code, 'AUTH_ACCOUNT_MISMATCH');
        assert.equal(error.exitCode, 1);
        const serialized = JSON.stringify(error.details);
        assert.equal(serialized.includes('wrong-user@example.com'), false);
        assert.equal(serialized.includes('expected@example.com'), false);
        return true;
      },
    );
    assert.equal(readFileSync(sessionFile, 'utf8'), originalSession);
  }
});

test('loginWithSupabaseOAuth rejects malformed expectations before loopback or browser launch', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-auth-login-invalid-expect-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const sessionFile = path.join(dir, 'session.json');
  let callbackStarted = false;

  for (const bad of [
    { expectEmail: 'not-an-email' },
    { expectEmail: '   ' },
    { expectUserId: 'not-a-uuid' },
  ]) {
    await assert.rejects(
      () =>
        loginWithSupabaseOAuth({
          runtime: oauthRuntime(sessionFile),
          fetchImpl: (async () => {
            throw new Error('unused');
          }) as FetchLike,
          ...bad,
          receiveCallbackImpl: async () => {
            callbackStarted = true;
            return 'never';
          },
        }),
      (error: unknown) =>
        error instanceof CliError &&
        error.code === 'AUTH_EXPECTATION_INVALID' &&
        error.exitCode === 2,
    );
  }
  assert.equal(callbackStarted, false);
});

test('auth login CLI forwards expect-email, expect-user-id, prompt-login, force, and masks identity', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-auth-cli-hardening-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const calls: Array<Parameters<NonNullable<CliDeps['loginWithSupabaseOAuthImpl']>>[0]> = [];
  const deps = makeDeps({
    loginWithSupabaseOAuthImpl: async (options) => {
      calls.push(options);
      return {
        schemaVersion: 'tiangong.cli-oauth-login.v1',
        status: 'authenticated',
        authMethod: 'oauth',
        expiresAt: 4_102_444_800,
        grantedScopes: ['email', 'openid', 'profile'],
        sessionCache: 'private-file',
        identity: {
          userId: USER_ID,
          emailRedacted: 'op****@example.com',
        },
      };
    },
  });

  const help = await executeCli(['auth', 'login', '--help'], deps);
  assert.equal(help.exitCode, 0);
  assert.match(help.stdout, /--expect-email/u);
  assert.match(help.stdout, /--expect-user-id/u);
  assert.match(help.stdout, /--prompt-login/u);

  const res = await executeCli(
    [
      'auth',
      'login',
      '--expect-email',
      'operator@example.com',
      '--expect-user-id',
      USER_ID,
      '--prompt-login',
      '--json',
    ],
    deps,
  );
  assert.equal(res.exitCode, 0);
  assert.equal(res.stdout.includes('operator@example.com'), false);
  const parsed = JSON.parse(res.stdout);
  assert.equal(parsed.context.actor.id, USER_ID);
  assert.equal(parsed.context.effectiveInput.expectEmailRedacted, 'op****@example.com');
  assert.equal(parsed.context.effectiveInput.expectUserId, USER_ID);
  assert.equal(parsed.context.effectiveInput.promptLogin, true);
  assert.match(parsed.summary, /op\*\*\*\*@example\.com/u);
  assert.equal(calls[0]?.expectEmail, 'operator@example.com');
  assert.equal(calls[0]?.expectUserId, USER_ID);
  assert.equal(calls[0]?.promptLogin, true);

  const forced = await executeCli(['auth', 'login', '--force', '--json'], deps);
  assert.equal(forced.exitCode, 0);
  assert.equal(calls[1]?.promptLogin, true);

  const mismatch = await executeCli(
    ['auth', 'login', '--expect-email', 'operator@example.com', '--json'],
    makeDeps({
      loginWithSupabaseOAuthImpl: async () => {
        throw new CliError('mismatch', { code: 'AUTH_ACCOUNT_MISMATCH', exitCode: 1 });
      },
    }),
  );
  assert.equal(mismatch.exitCode, 1);
  const mismatchBody = JSON.parse(mismatch.stdout);
  assert.equal(mismatchBody.error.code, 'AUTH_ACCOUNT_MISMATCH');
  assert.equal(mismatchBody.error.category, 'conflict');
  assert.equal(mismatch.stdout.includes('operator@example.com'), false);

  const builtStore = await loadDistModule<typeof import('../src/lib/auth/session-store.js')>(
    'src/lib/auth/session-store.js',
  );
  assert.match(
    builtStore.resolveDefaultSessionFilePath({
      platform: 'linux',
      homeDir: '/home/operator',
      xdgStateHome: null,
      localAppData: null,
    }),
    /session\.json$/u,
  );
});
