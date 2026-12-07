import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createConnection, createServer, type Socket } from 'node:net';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { CliError } from '../src/shared/errors.js';
import {
  __testInternals,
  OAUTH_CALLBACK_LOCALES,
  OAUTH_LOGIN_TIMEOUT_MAX_MS,
  openSystemBrowser,
  receiveOAuthLoopbackCallback,
  requireOAuthLoopbackRedirectUri,
  type BrowserSpawn,
  type OAuthCallbackPageKind,
} from '../src/lib/auth/oauth-loopback.js';
import { loadDistModule } from './helpers/load-dist-module.js';

const STATE = 's'.repeat(43);

function expectCliCode(code: string): (error: unknown) => boolean {
  return (error) => error instanceof CliError && error.code === code;
}

async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  assert.ok(address && typeof address === 'object');
  const port = address.port;
  await new Promise<void>((resolve, reject) =>
    server.close((error) => (error ? reject(error) : resolve())),
  );
  return port;
}

function redirectUri(port: number): string {
  return `http://127.0.0.1:${port}/oauth/callback`;
}

function browserSpawnPlan(plan: { error?: Error; throw?: unknown; emitBoth?: boolean }) {
  const calls: Array<{ command: string; args: string[]; options: unknown }> = [];
  let unrefCalls = 0;
  const spawnImpl: BrowserSpawn = (command, args, options) => {
    calls.push({ command, args, options });
    if (plan.throw !== undefined) throw plan.throw;
    const listeners: Partial<Record<'error' | 'spawn', (...args: never[]) => void>> = {};
    const child = {
      once(event: 'error' | 'spawn', listener: (...args: never[]) => void) {
        listeners[event] = listener;
        if (event === 'spawn') {
          queueMicrotask(() => {
            if (plan.error) listeners.error?.(plan.error as never);
            else listeners.spawn?.();
            if (plan.emitBoth) {
              if (plan.error) listeners.spawn?.();
              else listeners.error?.(new Error('late error') as never);
            }
          });
        }
        return child;
      },
      unref() {
        unrefCalls += 1;
      },
    };
    return child;
  };
  return {
    calls,
    get unrefCalls() {
      return unrefCalls;
    },
    spawnImpl,
  };
}

test('loopback redirect contract accepts one exact fixed-port URI', () => {
  assert.deepEqual(requireOAuthLoopbackRedirectUri('http://127.0.0.1:49191/oauth/callback'), {
    redirectUri: 'http://127.0.0.1:49191/oauth/callback',
    hostname: '127.0.0.1',
    port: 49191,
    pathname: '/oauth/callback',
  });
  for (const value of [
    'not-a-url',
    'https://127.0.0.1:49191/oauth/callback',
    'http://localhost:49191/oauth/callback',
    'http://user:pass@127.0.0.1:49191/oauth/callback',
    'http://127.0.0.1:49191/other',
    'http://127.0.0.1:49191/oauth/callback?x=1',
    'http://127.0.0.1:49191/oauth/callback#x',
    'http://127.0.0.1/oauth/callback',
    'http://127.0.0.1:80/oauth/callback',
  ]) {
    assert.throws(
      () => requireOAuthLoopbackRedirectUri(value),
      expectCliCode('OAUTH_REDIRECT_URI_INVALID'),
    );
  }
});

test('browser opener uses shell-free platform commands', async () => {
  const cases: Array<{ platform: NodeJS.Platform; command: string; args: string[] }> = [
    { platform: 'darwin', command: 'open', args: ['https://example.com/authorize'] },
    {
      platform: 'win32',
      command: 'rundll32.exe',
      args: ['url.dll,FileProtocolHandler', 'https://example.com/authorize'],
    },
    { platform: 'linux', command: 'xdg-open', args: ['https://example.com/authorize'] },
  ];
  for (const expected of cases) {
    const plan = browserSpawnPlan({ emitBoth: true });
    await openSystemBrowser('https://example.com/authorize', {
      platform: expected.platform,
      spawnImpl: plan.spawnImpl,
    });
    assert.deepEqual(plan.calls, [
      {
        command: expected.command,
        args: expected.args,
        options: { detached: true, shell: false, stdio: 'ignore' },
      },
    ]);
    assert.equal(plan.unrefCalls, 1);
  }
});

test('browser opener reports unsupported, thrown, and emitted failures', async () => {
  await assert.rejects(
    () =>
      openSystemBrowser('https://example.com', {
        platform: 'aix',
        spawnImpl: browserSpawnPlan({}).spawnImpl,
      }),
    expectCliCode('OAUTH_BROWSER_UNSUPPORTED'),
  );
  await assert.rejects(
    () =>
      openSystemBrowser('https://example.com', {
        platform: 'linux',
        spawnImpl: browserSpawnPlan({ throw: 'spawn failed' }).spawnImpl,
      }),
    expectCliCode('OAUTH_BROWSER_OPEN_FAILED'),
  );
  await assert.rejects(
    () =>
      openSystemBrowser('https://example.com', {
        platform: 'linux',
        spawnImpl: browserSpawnPlan({ throw: new Error('spawn failed') }).spawnImpl,
      }),
    expectCliCode('OAUTH_BROWSER_OPEN_FAILED'),
  );
  await assert.rejects(
    () =>
      openSystemBrowser('https://example.com', {
        platform: 'linux',
        spawnImpl: browserSpawnPlan({ error: new Error('not installed'), emitBoth: true })
          .spawnImpl,
      }),
    expectCliCode('OAUTH_BROWSER_OPEN_FAILED'),
  );
});

test('loopback callback ignores unrelated paths and accepts one state-bound code', async () => {
  const port = await freePort();
  const uri = redirectUri(port);
  const authorizationCode = await receiveOAuthLoopbackCallback({
    redirectUri: uri,
    expectedState: STATE,
    timeoutMs: 1000,
    onListening: async () => {
      const unrelated = await fetch(`http://127.0.0.1:${port}/favicon.ico?probe=secret-probe`);
      assert.equal(unrelated.status, 404);
      assert.equal(unrelated.headers.get('cache-control'), 'no-store');
      assert.equal(unrelated.headers.get('content-language'), 'en-US');
      assert.equal(unrelated.headers.get('vary'), 'Accept-Language');
      const unrelatedHtml = await unrelated.text();
      assert.match(unrelatedHtml, /<html lang="en-US">/u);
      assert.doesNotMatch(unrelatedHtml, /secret-probe|favicon\.ico/u);

      const accepted = await fetch(`${uri}?state=${STATE}&code=authorization-code`);
      assert.equal(accepted.status, 200);
      assert.equal(accepted.headers.get('content-language'), 'en-US');
      assert.equal(accepted.headers.get('vary'), 'Accept-Language');
      const acceptedHtml = await accepted.text();
      assert.match(acceptedHtml, /<html lang="en-US">/u);
      assert.match(acceptedHtml, /Authorization complete/u);
      assert.match(acceptedHtml, /id="locale-en-US" checked/u);
      assert.doesNotMatch(acceptedHtml, /authorization-code/u);
      assert.equal(
        accepted.headers.get('content-security-policy'),
        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'",
      );
      throw new Error('late authorization callback error must be ignored after success');
    },
  });
  assert.equal(authorizationCode, 'authorization-code');
});

test('loopback callback flushes the response and closes a speculative browser connection', async () => {
  const port = await freePort();
  const uri = redirectUri(port);
  let preconnect: Socket | undefined;
  let preconnectClosed: Promise<unknown> | undefined;
  let browserReply: Promise<Response> | undefined;
  try {
    const code = await Promise.race([
      receiveOAuthLoopbackCallback({
        redirectUri: uri,
        expectedState: STATE,
        timeoutMs: 1000,
        onListening: async () => {
          preconnect = createConnection({ host: '127.0.0.1', port });
          preconnectClosed = once(preconnect, 'close');
          await once(preconnect, 'connect');
          browserReply = fetch(`${uri}?state=${STATE}&code=authorization-code`);
          await browserReply;
        },
      }),
      delay(1500, undefined, { ref: false }).then(() => assert.fail('The callback did not finish')),
    ]);
    assert.equal(code, 'authorization-code');
    const reply = await browserReply;
    assert.equal(reply?.status, 200);
    assert.match((await reply?.text()) ?? '', /Authorization complete/u);
    await preconnectClosed;
  } finally {
    preconnect?.destroy();
  }
});

test('loopback callback negotiates Accept-Language and renders localized pages without reflecting untrusted parameters', async () => {
  const port = await freePort();
  const uri = redirectUri(port);
  const authorizationCode = await receiveOAuthLoopbackCallback({
    redirectUri: uri,
    expectedState: STATE,
    timeoutMs: 1000,
    onListening: async () => {
      const accepted = await fetch(`${uri}?state=${STATE}&code=secret-code-123`, {
        headers: { 'Accept-Language': 'zh-CN,zh;q=0.9,en-US;q=0.8' },
      });
      assert.equal(accepted.status, 200);
      assert.equal(accepted.headers.get('content-language'), 'zh-CN');
      assert.equal(accepted.headers.get('vary'), 'Accept-Language');
      const html = await accepted.text();
      assert.match(html, /<html lang="zh-CN">/u);
      assert.match(html, /<title>授权已完成 - 天工 LCA CLI<\/title>/u);
      assert.match(html, /id="locale-zh-CN" checked/u);
      assert.doesNotMatch(html, /secret-code-123/u);
      assert.doesNotMatch(html, /<script/iu);
    },
  });
  assert.equal(authorizationCode, 'secret-code-123');
});

test('loopback callback rejects state mismatches and sanitized authorization errors', async () => {
  for (const scenario of [
    {
      query: `state=${'x'.repeat(43)}&code=code`,
      code: 'OAUTH_STATE_MISMATCH',
    },
    {
      query: `state=${STATE}&state=${STATE}&code=code`,
      code: 'OAUTH_STATE_MISMATCH',
    },
    {
      query: `state=${STATE}&error=access_denied&error_description=do-not-log`,
      code: 'OAUTH_AUTHORIZATION_DENIED',
      details: { error: 'access_denied' },
    },
    {
      query: `state=${STATE}&error=BAD%20ERROR`,
      code: 'OAUTH_AUTHORIZATION_DENIED',
      details: { error: 'authorization_failed' },
    },
  ]) {
    const port = await freePort();
    const uri = redirectUri(port);
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: uri,
          expectedState: STATE,
          timeoutMs: 1000,
          onListening: async () => {
            const rejected = await fetch(`${uri}?${scenario.query}`, {
              headers: { 'Accept-Language': 'de-DE,de;q=0.9' },
            });
            assert.equal(rejected.status, 400);
            assert.equal(rejected.headers.get('content-language'), 'de-DE');
            const html = await rejected.text();
            assert.match(html, /<html lang="de-DE">/u);
            assert.match(html, /role="alert"/u);
            assert.doesNotMatch(html, /do-not-log|BAD ERROR|access_denied/u);
          },
        }),
      (error) =>
        error instanceof CliError &&
        error.code === scenario.code &&
        (scenario.details === undefined ||
          JSON.stringify(error.details) === JSON.stringify(scenario.details)),
    );
  }
});

test('loopback callback requires one bounded authorization code', async () => {
  for (const query of [
    `state=${STATE}`,
    `state=${STATE}&code=`,
    `state=${STATE}&code=one&code=two`,
    `state=${STATE}&code=${'x'.repeat(4097)}`,
  ]) {
    const port = await freePort();
    const uri = redirectUri(port);
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: uri,
          expectedState: STATE,
          timeoutMs: 1000,
          onListening: async () => {
            const rejected = await fetch(`${uri}?${query}`);
            assert.equal(rejected.status, 400);
          },
        }),
      expectCliCode('OAUTH_AUTHORIZATION_CODE_INVALID'),
    );
  }
});

test('loopback callback validates state and timeout before binding', async () => {
  for (const expectedState of ['', 'short', 'x'.repeat(129)]) {
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: 'http://127.0.0.1:49191/oauth/callback',
          expectedState,
          timeoutMs: 100,
          onListening: () => undefined,
        }),
      expectCliCode('OAUTH_STATE_INVALID'),
    );
  }
  for (const timeoutMs of [0, 1.5, OAUTH_LOGIN_TIMEOUT_MAX_MS + 1]) {
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: 'http://127.0.0.1:49191/oauth/callback',
          expectedState: STATE,
          timeoutMs,
          onListening: () => undefined,
        }),
      expectCliCode('OAUTH_LOGIN_TIMEOUT_INVALID'),
    );
  }
});

test('loopback callback handles timeout and authorization-start errors', async () => {
  const timeoutPort = await freePort();
  let preconnect: Socket | undefined;
  try {
    await assert.rejects(
      () =>
        Promise.race([
          receiveOAuthLoopbackCallback({
            redirectUri: redirectUri(timeoutPort),
            expectedState: STATE,
            timeoutMs: 150,
            onListening: async () => {
              preconnect = createConnection({ host: '127.0.0.1', port: timeoutPort });
              await once(preconnect, 'connect');
            },
          }),
          delay(1500, undefined, { ref: false }).then(() =>
            assert.fail('The timeout did not finish'),
          ),
        ]),
      expectCliCode('OAUTH_LOGIN_TIMEOUT'),
    );
  } finally {
    preconnect?.destroy();
  }

  for (const error of [
    new CliError('browser failed', { code: 'CUSTOM_BROWSER_ERROR', exitCode: 1 }),
    new Error('ordinary failure'),
    'non-error failure',
  ]) {
    const port = await freePort();
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: redirectUri(port),
          expectedState: STATE,
          timeoutMs: 100,
          onListening: () => {
            throw error;
          },
        }),
      expectCliCode(
        error instanceof CliError ? 'CUSTOM_BROWSER_ERROR' : 'OAUTH_AUTHORIZATION_START_FAILED',
      ),
    );
  }
});

test('loopback callback reports an occupied fixed port', async () => {
  const port = await freePort();
  const blocker = createServer();
  await new Promise<void>((resolve, reject) => {
    blocker.once('error', reject);
    blocker.listen(port, '127.0.0.1', resolve);
  });
  let listeningCalls = 0;
  try {
    await assert.rejects(
      () =>
        receiveOAuthLoopbackCallback({
          redirectUri: redirectUri(port),
          expectedState: STATE,
          timeoutMs: 100,
          onListening: () => {
            listeningCalls += 1;
          },
        }),
      expectCliCode('OAUTH_LOOPBACK_BIND_FAILED'),
    );
    assert.equal(listeningCalls, 0);
  } finally {
    await new Promise<void>((resolve) => blocker.close(() => resolve()));
  }
});

test('constant-time state helper covers equal, unequal, and length-mismatch inputs', () => {
  assert.equal(__testInternals.safeStateEqual(STATE, STATE), true);
  assert.equal(__testInternals.safeStateEqual('x'.repeat(43), STATE), false);
  assert.equal(__testInternals.safeStateEqual('short', STATE), false);
  assert.equal(__testInternals.trimString(null), '');
  assert.equal(__testInternals.trimString(' value '), 'value');
  const error = __testInternals.callbackError('message', 'CODE');
  assert.equal(error.code, 'CODE');
});

test('Accept-Language resolution maps supported locales with RFC quality weights and en-US fallback', () => {
  const { resolveOAuthCallbackLocale } = __testInternals;
  assert.equal(resolveOAuthCallbackLocale(undefined), 'en-US');
  assert.equal(resolveOAuthCallbackLocale(''), 'en-US');
  assert.equal(resolveOAuthCallbackLocale('zh-CN,zh;q=0.9,en-US;q=0.8'), 'zh-CN');
  assert.equal(resolveOAuthCallbackLocale('zh-Hant-TW'), 'zh-CN');
  assert.equal(resolveOAuthCallbackLocale('ja-JP,de-AT;q=0.7,en;q=0.5'), 'de-DE');
  assert.equal(resolveOAuthCallbackLocale('zh-CN;q=0,fr-CA;q=0.8'), 'fr-FR');
  assert.equal(resolveOAuthCallbackLocale('fr;level=1;q=0.9,de;q=0.8'), 'fr-FR');
  assert.equal(resolveOAuthCallbackLocale('fr;q=invalid,de;q=0.5'), 'de-DE');
  assert.equal(resolveOAuthCallbackLocale('fr-FR;q=0.8,de-DE;q=0.8'), 'fr-FR');
  assert.equal(resolveOAuthCallbackLocale('es-ES,ja-JP,*;q=0.5'), 'en-US');
});

test('loopback callback page renderer produces self-contained localized markup for every state', () => {
  const { renderOAuthCallbackPage } = __testInternals;
  const kinds: OAuthCallbackPageKind[] = [
    'complete',
    'denied',
    'state_mismatch',
    'code_missing',
    'not_found',
  ];
  for (const kind of kinds) {
    for (const locale of OAUTH_CALLBACK_LOCALES) {
      const html = renderOAuthCallbackPage(kind, locale);
      assert.match(html, new RegExp(`^<!doctype html><html lang="${locale}">`, 'u'));
      assert.match(html, new RegExp(`id="locale-${locale}" checked`, 'u'));
      assert.doesNotMatch(html, /<script/iu);
      assert.doesNotMatch(html, /\b(?:href|src)\s*=\s*["']https?:/iu);
      for (const pillLocale of OAUTH_CALLBACK_LOCALES) {
        assert.match(html, new RegExp(`for="locale-${pillLocale}"`, 'u'));
        assert.match(html, new RegExp(`data-locale="${pillLocale}"`, 'u'));
      }
      if (kind === 'complete') {
        assert.match(html, /class="status-box status-success" role="status"/u);
        assert.doesNotMatch(html, /class="note-command"/u);
      } else {
        assert.match(html, /class="status-box status-error" role="alert"/u);
        if (kind === 'not_found') {
          assert.doesNotMatch(html, /class="note-command"/u);
        } else {
          assert.match(html, /<code class="note-command">tiangong-lca auth login<\/code>/u);
        }
      }
    }
  }
});

test('OAuth loopback redirect validation behaves identically from the built runtime', async () => {
  const built = await loadDistModule<typeof import('../src/lib/auth/oauth-loopback.js')>(
    'src/lib/auth/oauth-loopback.js',
  );
  assert.equal(
    built.requireOAuthLoopbackRedirectUri('http://127.0.0.1:49191/oauth/callback').port,
    49191,
  );
});
