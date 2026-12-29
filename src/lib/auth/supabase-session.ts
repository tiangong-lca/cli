import { rmSync } from 'node:fs';
import { createClient } from '@supabase/supabase-js';
import { CliError } from '../../shared/errors.js';
import type { FetchLike } from '../transport/http.js';
import {
  openSystemBrowser,
  receiveOAuthLoopbackCallback,
  SYSTEM_BROWSER_OPTIONS,
  type BrowserSpawn,
} from './oauth-loopback.js';
import {
  buildOAuthAuthorizationUrl,
  createOAuthPkceValues,
  DEFAULT_OAUTH_SCOPES,
  exchangeOAuthAuthorizationCode,
  fetchOAuthUserInfo,
  refreshOAuthTokens,
  type OAuthPkceValues,
  type OAuthTokenSet,
} from './oauth-pkce.js';
import { withStateFileLock } from '../locks/state-lock.js';
import {
  createSupabaseFetch,
  type SupabaseDataRuntime,
  type SupabaseRestRuntime,
} from '../transport/supabase-client.js';
import { redactEmail } from './credential-safety.js';
import {
  buildCachedSessionRecord,
  buildRuntimeIdentity,
  computeExpiresAt,
  isRecord,
  isSessionFresh,
  parseCachedSessionRecord,
  readCachedSessionRecord,
  recordMatchesRuntime,
  resolveDefaultSessionFilePath,
  resolveSessionFilePath,
  sameSessionRecord,
  toResolvedSession,
  trimToken,
  writeCachedSessionRecord,
  type CachedSupabaseSessionRecord,
  type ResolvedSupabaseUserSession,
  type RuntimeIdentity,
} from './session-store.js';

export type { CachedSupabaseSessionRecord, ResolvedSupabaseUserSession } from './session-store.js';

const DEFAULT_TIMEOUT_MS = 10_000;
const EXPECTED_EMAIL_PATTERN = /^[^@\s]+@[^@\s]+\.[^@\s]+$/u;
const EXPECTED_UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/iu;

const SESSION_MEMORY_CACHE = new Map<string, CachedSupabaseSessionRecord>();
const ACCESS_TOKEN_MEMORY_CACHE = new Map<string, ResolvedSupabaseUserSession>();
const SESSION_OPERATION_CHAINS = new Map<string, Promise<void>>();
const IN_FLIGHT_REFRESHES = new Map<string, Promise<ResolvedSupabaseUserSession>>();

function normalizeExpectedEmail(value: string | null | undefined): string | null {
  if (value === undefined || value === null) return null;
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 320 || !EXPECTED_EMAIL_PATTERN.test(trimmed)) {
    throw new CliError('Expected email must be a valid email address.', {
      code: 'AUTH_EXPECTATION_INVALID',
      exitCode: 2,
    });
  }
  return trimmed;
}

function normalizeExpectedUserId(value: string | null | undefined): string | null {
  if (value === undefined || value === null) return null;
  const trimmed = value.trim().toLowerCase();
  if (!EXPECTED_UUID_PATTERN.test(trimmed)) {
    throw new CliError('Expected user ID must be a canonical UUID.', {
      code: 'AUTH_EXPECTATION_INVALID',
      exitCode: 2,
    });
  }
  return trimmed;
}

function getMemoizedRecord(runtime: RuntimeIdentity): CachedSupabaseSessionRecord | null {
  return SESSION_MEMORY_CACHE.get(runtime.memoKey) ?? null;
}

function memoizeRecord(runtime: RuntimeIdentity, record: CachedSupabaseSessionRecord): void {
  SESSION_MEMORY_CACHE.set(runtime.memoKey, record);
}

function dropMemoizedRecord(runtime: RuntimeIdentity): void {
  SESSION_MEMORY_CACHE.delete(runtime.memoKey);
}

// Called while holding the existing session/state locks. Re-read before each write so an
// out-of-band login/logout cannot be overwritten by a response for an older session.
function replaceRefreshRecord(
  runtime: RuntimeIdentity,
  expected: CachedSupabaseSessionRecord,
  replacement: CachedSupabaseSessionRecord,
): void {
  const current = runtime.sessionFilePath
    ? readCachedSessionRecord(runtime.sessionFilePath)
    : getMemoizedRecord(runtime);
  if (!current || !sameSessionRecord(current, expected)) {
    throw new CliError('The local OAuth session changed during refresh. Retry the command.', {
      code: 'SUPABASE_OAUTH_SESSION_CHANGED',
      exitCode: 1,
    });
  }
  if (runtime.sessionFilePath) {
    writeCachedSessionRecord(runtime.sessionFilePath, replacement);
  }
  memoizeRecord(runtime, replacement);
}

function retireRejectedRefresh(
  runtime: RuntimeIdentity,
  rejected: CachedSupabaseSessionRecord,
): void {
  if (runtime.sessionFilePath) {
    const current = readCachedSessionRecord(runtime.sessionFilePath);
    if (current && sameSessionRecord(current, rejected)) {
      rmSync(runtime.sessionFilePath, { force: true });
    }
  }
  const memoized = getMemoizedRecord(runtime);
  if (memoized && sameSessionRecord(memoized, rejected)) {
    dropMemoizedRecord(runtime);
  }
}

function requireOAuthLogin(): never {
  throw new CliError(
    'No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.',
    { code: 'SUPABASE_OAUTH_LOGIN_REQUIRED', exitCode: 1 },
  );
}

async function withSessionOperationLock<T>(memoKey: string, task: () => Promise<T>): Promise<T> {
  const previous = SESSION_OPERATION_CHAINS.get(memoKey) ?? Promise.resolve();
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const chain = previous.catch(() => undefined).then(() => gate);
  SESSION_OPERATION_CHAINS.set(memoKey, chain);

  await previous.catch(() => undefined);
  try {
    return await task();
  } finally {
    release();
    if (SESSION_OPERATION_CHAINS.get(memoKey) === chain) {
      SESSION_OPERATION_CHAINS.delete(memoKey);
    }
  }
}

function createSupabaseAuthClient(
  runtime: RuntimeIdentity,
  publishableKey: string,
  fetchImpl: FetchLike,
  timeoutMs: number,
) {
  return createClient(runtime.projectBaseUrl, publishableKey, {
    auth: {
      autoRefreshToken: false,
      persistSession: false,
      detectSessionInUrl: false,
    },
    global: {
      fetch: createSupabaseFetch(fetchImpl, timeoutMs),
    },
  });
}

async function refreshWithRefreshToken(options: {
  runtime: SupabaseRestRuntime;
  runtimeIdentity: RuntimeIdentity;
  refreshToken: string;
  fetchImpl: FetchLike;
  timeoutMs: number;
  now: Date;
  onRotation?: (tokens: OAuthTokenSet) => void;
}): Promise<CachedSupabaseSessionRecord | null> {
  const normalizedRefreshToken = trimToken(options.refreshToken);
  if (options.runtime.authMode !== 'oauth' || !normalizedRefreshToken) {
    return null;
  }

  let stage: 'token' | 'userinfo' = 'token';
  try {
    const tokens = await refreshOAuthTokens({
      projectBaseUrl: options.runtimeIdentity.projectBaseUrl,
      clientId: options.runtime.oauthClientId as string,
      refreshToken: normalizedRefreshToken,
      fetchImpl: options.fetchImpl,
      timeoutMs: options.timeoutMs,
    });
    options.onRotation?.(tokens);
    stage = 'userinfo';
    const userInfo = await fetchOAuthUserInfo({
      projectBaseUrl: options.runtimeIdentity.projectBaseUrl,
      accessToken: tokens.accessToken,
      fetchImpl: options.fetchImpl,
      timeoutMs: options.timeoutMs,
    });
    return buildCachedSessionRecord({
      runtime: options.runtimeIdentity,
      session: {
        access_token: tokens.accessToken,
        refresh_token: tokens.refreshToken,
        expires_at: undefined,
        expires_in: tokens.expiresIn,
      },
      userEmail: userInfo.email,
      grantedScopes: tokens.scope,
      now: options.now,
    });
  } catch (error) {
    if (error instanceof CliError && error.code === 'SUPABASE_OAUTH_SESSION_CHANGED') {
      throw error;
    }
    const details =
      error instanceof CliError && error.code === 'OAUTH_REQUEST_FAILED' && isRecord(error.details)
        ? error.details
        : null;
    const status = details && typeof details.status === 'number' ? details.status : null;
    if (
      stage === 'token' &&
      status === 400 &&
      (details?.error === 'invalid_grant' || details?.error === 'refresh_token_not_found')
    ) {
      return null;
    }
    // Provider text, thrown network errors, and credentials never enter the error payload.
    const category =
      status === 429
        ? 'rate_limit'
        : status !== null && status >= 500
          ? 'upstream'
          : status !== null
            ? 'rejected'
            : error instanceof CliError
              ? 'protocol'
              : 'network';
    throw new CliError('OAuth refresh could not complete. Retry the command later.', {
      code: 'SUPABASE_OAUTH_REFRESH_UNAVAILABLE',
      exitCode: 1,
      details: { stage, category, status },
    });
  }
}

async function resolveExplicitAccessToken(options: {
  runtime: SupabaseRestRuntime;
  runtimeIdentity: RuntimeIdentity;
  fetchImpl: FetchLike;
  timeoutMs: number;
}): Promise<ResolvedSupabaseUserSession> {
  const cached = ACCESS_TOKEN_MEMORY_CACHE.get(options.runtimeIdentity.memoKey);
  if (cached) {
    return cached;
  }
  const accessToken = trimToken(options.runtime.accessToken);
  const authClient = createSupabaseAuthClient(
    options.runtimeIdentity,
    options.runtime.publishableKey,
    options.fetchImpl,
    options.timeoutMs,
  );
  const { data, error } = await authClient.auth.getUser(accessToken);
  if (error) {
    const status = error.status;
    if (!status || status === 429 || status >= 500) {
      throw new CliError('Access-token verification could not complete. Retry the command later.', {
        code: 'SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE',
        exitCode: 1,
        details: { status: status || null },
      });
    }
    throw new CliError('TIANGONG_LCA_ACCESS_TOKEN did not resolve to an authenticated user.', {
      code: 'SUPABASE_ACCESS_TOKEN_INVALID',
      exitCode: 1,
      details: { status },
    });
  }
  const userEmail = trimToken(data.user?.email);
  if (!data.user?.id || data.user.role !== 'authenticated' || !userEmail) {
    throw new CliError('TIANGONG_LCA_ACCESS_TOKEN did not resolve to an authenticated user.', {
      code: 'SUPABASE_ACCESS_TOKEN_INVALID',
      exitCode: 1,
      details: 'Authenticated user identity missing from access token.',
    });
  }

  const resolved: ResolvedSupabaseUserSession = {
    accessToken,
    refreshToken: '',
    expiresAt: null,
    userEmail,
    projectBaseUrl: options.runtimeIdentity.projectBaseUrl,
    sessionFile: null,
    authMethod: 'access_token',
    source: 'access_token',
  };
  ACCESS_TOKEN_MEMORY_CACHE.set(options.runtimeIdentity.memoKey, resolved);
  return resolved;
}

async function resolveAndPersistSession(options: {
  runtime: SupabaseRestRuntime;
  runtimeIdentity: RuntimeIdentity;
  fetchImpl: FetchLike;
  timeoutMs: number;
  now: Date;
  forceRefresh: boolean;
  failedAccessToken?: string;
}): Promise<ResolvedSupabaseUserSession> {
  const { runtime, runtimeIdentity } = options;
  if (runtime.authMode === 'access_token') {
    return resolveExplicitAccessToken({
      runtime,
      runtimeIdentity,
      fetchImpl: options.fetchImpl,
      timeoutMs: options.timeoutMs,
    });
  }
  const cachedFromDisk =
    runtimeIdentity.sessionFilePath !== null
      ? readCachedSessionRecord(runtimeIdentity.sessionFilePath)
      : null;
  const memoized = getMemoizedRecord(runtimeIdentity);
  // A private file is authoritative when enabled. A deleted, unreadable or foreign record
  // must never be replaced by an older in-process session, including on forced refresh.
  const current = runtimeIdentity.sessionFilePath !== null ? cachedFromDisk : memoized;
  const alreadyRefreshed = Boolean(
    options.failedAccessToken && current && current.access_token !== options.failedAccessToken,
  );
  if (
    (!options.forceRefresh || alreadyRefreshed) &&
    !runtime.forceReauth &&
    current &&
    recordMatchesRuntime(current, runtimeIdentity) &&
    isSessionFresh(current, options.now)
  ) {
    const source = memoized && sameSessionRecord(current, memoized) ? 'memory' : 'cache';
    memoizeRecord(runtimeIdentity, current);
    return toResolvedSession(current, runtimeIdentity, source);
  }

  if (!runtime.forceReauth) {
    const refreshCandidate =
      current && recordMatchesRuntime(current, runtimeIdentity) && trimToken(current.refresh_token)
        ? current
        : null;

    if (refreshCandidate) {
      let checkpoint = refreshCandidate;
      const refreshed = await refreshWithRefreshToken({
        runtime,
        runtimeIdentity,
        refreshToken: refreshCandidate.refresh_token,
        fetchImpl: options.fetchImpl,
        timeoutMs: options.timeoutMs,
        now: options.now,
        onRotation: (tokens) => {
          const rotated = {
            ...refreshCandidate,
            refresh_token: tokens.refreshToken,
            // A rotation checkpoint is recovery state, not verified profile evidence. Keep it
            // expired so neither this invocation nor a later process can use it as a session.
            expires_at: 0,
            updated_at_utc: options.now.toISOString(),
          };
          replaceRefreshRecord(runtimeIdentity, refreshCandidate, rotated);
          checkpoint = rotated;
        },
      });

      if (refreshed) {
        replaceRefreshRecord(runtimeIdentity, checkpoint, refreshed);
        return toResolvedSession(refreshed, runtimeIdentity, 'refresh');
      }
      retireRejectedRefresh(runtimeIdentity, refreshCandidate);
      requireOAuthLogin();
    }
  }

  dropMemoizedRecord(runtimeIdentity);
  requireOAuthLogin();
}

export async function resolveSupabaseUserSession(options: {
  runtime: SupabaseRestRuntime;
  fetchImpl: FetchLike;
  timeoutMs?: number;
  now?: Date;
  forceRefresh?: boolean;
  failedAccessToken?: string;
}): Promise<ResolvedSupabaseUserSession> {
  const runtimeIdentity = buildRuntimeIdentity(options.runtime);
  const now = options.now ?? new Date();
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const forceRefresh = Boolean(options.forceRefresh);
  const failedAccessToken = trimToken(options.failedAccessToken);

  if (options.runtime.authMode === 'access_token') {
    return resolveExplicitAccessToken({
      runtime: options.runtime,
      runtimeIdentity,
      fetchImpl: options.fetchImpl,
      timeoutMs,
    });
  }

  if (!forceRefresh && !options.runtime.forceReauth) {
    const memoized = getMemoizedRecord(runtimeIdentity);
    if (
      runtimeIdentity.sessionFilePath === null &&
      memoized &&
      recordMatchesRuntime(memoized, runtimeIdentity) &&
      isSessionFresh(memoized, now)
    ) {
      return toResolvedSession(memoized, runtimeIdentity, 'memory');
    }

    if (runtimeIdentity.sessionFilePath) {
      const cached = readCachedSessionRecord(runtimeIdentity.sessionFilePath);
      if (cached && recordMatchesRuntime(cached, runtimeIdentity) && isSessionFresh(cached, now)) {
        const source = memoized && sameSessionRecord(cached, memoized) ? 'memory' : 'cache';
        memoizeRecord(runtimeIdentity, cached);
        return toResolvedSession(cached, runtimeIdentity, source);
      }
    }
  }

  const runLocked = () =>
    withSessionOperationLock(runtimeIdentity.memoKey, async () => {
      const resolveOptions = {
        runtime: options.runtime,
        runtimeIdentity,
        fetchImpl: options.fetchImpl,
        timeoutMs,
        now,
        forceRefresh,
        ...(failedAccessToken ? { failedAccessToken } : {}),
      };
      if (runtimeIdentity.sessionFilePath) {
        return withStateFileLock(
          runtimeIdentity.sessionFilePath,
          {
            reason: forceRefresh
              ? 'refresh_supabase_user_session'
              : 'resolve_supabase_user_session',
          },
          () => resolveAndPersistSession(resolveOptions),
        );
      }

      return resolveAndPersistSession(resolveOptions);
    });

  if (forceRefresh && failedAccessToken) {
    const refreshKey = `${runtimeIdentity.memoKey}|${failedAccessToken}`;
    const existing = IN_FLIGHT_REFRESHES.get(refreshKey);
    if (existing) {
      return existing;
    }
    const pending = runLocked().finally(() => {
      IN_FLIGHT_REFRESHES.delete(refreshKey);
    });
    IN_FLIGHT_REFRESHES.set(refreshKey, pending);
    return pending;
  }

  return runLocked();
}

export type OAuthLoginReceipt = {
  schemaVersion: 'tiangong.cli-oauth-login.v1';
  status: 'authenticated';
  authMethod: 'oauth';
  expiresAt: number;
  grantedScopes: string[];
  sessionCache: 'private-file';
  identity?: {
    userId: string;
    emailRedacted: string;
  };
};

export type OAuthLogoutReceipt = {
  schemaVersion: 'tiangong.cli-oauth-logout.v1';
  status: 'logged-out';
  removed: boolean;
};

export type AuthStatusReceipt = {
  schemaVersion: 'tiangong.cli-auth-status.v1';
  status: 'ready' | 'login-required';
  authMethod: ResolvedSupabaseUserSession['authMethod'];
  sessionState: 'fresh' | 'refresh-required' | 'memory-only' | 'missing';
  sessionCache: 'private-file' | 'disabled' | 'memory-only';
  expiresAt: number | null;
  grantedScopes: string[];
  onlineVerified: false;
};

export function inspectSupabaseAuthStatus(options: {
  runtime: SupabaseRestRuntime;
  now?: Date;
}): AuthStatusReceipt {
  const runtimeIdentity = buildRuntimeIdentity(options.runtime);
  const now = options.now ?? new Date();

  if (options.runtime.authMode === 'access_token') {
    return {
      schemaVersion: 'tiangong.cli-auth-status.v1',
      status: 'ready',
      authMethod: 'access_token',
      sessionState: 'memory-only',
      sessionCache: 'memory-only',
      expiresAt: null,
      grantedScopes: [],
      onlineVerified: false,
    };
  }

  const cached = runtimeIdentity.sessionFilePath
    ? readCachedSessionRecord(runtimeIdentity.sessionFilePath)
    : getMemoizedRecord(runtimeIdentity);
  const matching = cached && recordMatchesRuntime(cached, runtimeIdentity) ? cached : null;
  if (!matching || !trimToken(matching.refresh_token)) {
    return {
      schemaVersion: 'tiangong.cli-auth-status.v1',
      status: 'login-required',
      authMethod: 'oauth',
      sessionState: 'missing',
      sessionCache: runtimeIdentity.sessionFilePath ? 'private-file' : 'disabled',
      expiresAt: null,
      grantedScopes: [],
      onlineVerified: false,
    };
  }

  return {
    schemaVersion: 'tiangong.cli-auth-status.v1',
    status: 'ready',
    authMethod: 'oauth',
    sessionState: isSessionFresh(matching, now) ? 'fresh' : 'refresh-required',
    sessionCache: 'private-file',
    expiresAt: matching.expires_at,
    grantedScopes: matching.granted_scopes,
    onlineVerified: false,
  };
}

export async function loginWithSupabaseOAuth(options: {
  runtime: SupabaseRestRuntime;
  fetchImpl: FetchLike;
  requestTimeoutMs?: number;
  loginTimeoutMs?: number;
  now?: Date;
  expectEmail?: string | null;
  expectUserId?: string | null;
  promptLogin?: boolean;
  onAuthorizationUrl?: (authorizationUrl: string) => void;
  createPkceValuesImpl?: () => OAuthPkceValues;
  receiveCallbackImpl?: typeof receiveOAuthLoopbackCallback;
  openBrowserImpl?: (authorizationUrl: string) => Promise<void>;
  browserOptions?: { platform: NodeJS.Platform; spawnImpl: BrowserSpawn };
  exchangeCodeImpl?: typeof exchangeOAuthAuthorizationCode;
  fetchUserInfoImpl?: typeof fetchOAuthUserInfo;
}): Promise<OAuthLoginReceipt> {
  if (
    options.runtime.authMode !== 'oauth' ||
    !options.runtime.oauthClientId ||
    !options.runtime.oauthRedirectUri
  ) {
    throw new CliError('OAuth login requires TIANGONG_LCA_AUTH_MODE=oauth and a client ID.', {
      code: 'SUPABASE_OAUTH_RUNTIME_REQUIRED',
      exitCode: 2,
    });
  }

  const runtimeIdentity = buildRuntimeIdentity(options.runtime);
  if (!runtimeIdentity.sessionFilePath) {
    throw new CliError('OAuth login requires the private session cache to be enabled.', {
      code: 'SUPABASE_OAUTH_SESSION_CACHE_REQUIRED',
      exitCode: 2,
    });
  }

  const expectedEmail = normalizeExpectedEmail(options.expectEmail);
  const expectedUserId = normalizeExpectedUserId(options.expectUserId);
  const promptLogin = Boolean(options.promptLogin || expectedEmail || expectedUserId);
  const requestTimeoutMs = options.requestTimeoutMs ?? DEFAULT_TIMEOUT_MS;
  const loginTimeoutMs = options.loginTimeoutMs ?? 180_000;
  const now = options.now ?? new Date();
  const createPkceValuesImpl = options.createPkceValuesImpl ?? createOAuthPkceValues;
  const receiveCallbackImpl = options.receiveCallbackImpl ?? receiveOAuthLoopbackCallback;
  const browserOptions = options.browserOptions ?? SYSTEM_BROWSER_OPTIONS;
  const openBrowserImpl =
    options.openBrowserImpl ??
    ((authorizationUrl) => openSystemBrowser(authorizationUrl, browserOptions));
  const onAuthorizationUrl =
    options.onAuthorizationUrl ??
    ((authorizationUrl: string) => {
      process.stderr.write(`Open this URL to authorize TianGong LCA CLI:\n${authorizationUrl}\n`);
    });
  const exchangeCodeImpl = options.exchangeCodeImpl ?? exchangeOAuthAuthorizationCode;
  const fetchUserInfoImpl = options.fetchUserInfoImpl ?? fetchOAuthUserInfo;

  return withSessionOperationLock(runtimeIdentity.memoKey, () =>
    withStateFileLock(
      runtimeIdentity.sessionFilePath as string,
      { reason: 'supabase_oauth_pkce_login' },
      async () => {
        const pkce = createPkceValuesImpl();
        const authorizationUrl = buildOAuthAuthorizationUrl({
          projectBaseUrl: runtimeIdentity.projectBaseUrl,
          clientId: options.runtime.oauthClientId as string,
          redirectUri: options.runtime.oauthRedirectUri as string,
          codeChallenge: pkce.codeChallenge,
          state: pkce.state,
          promptLogin,
          loginHint: expectedEmail,
        });
        const authorizationCode = await receiveCallbackImpl({
          redirectUri: options.runtime.oauthRedirectUri as string,
          expectedState: pkce.state,
          timeoutMs: loginTimeoutMs,
          onListening: async () => {
            onAuthorizationUrl(authorizationUrl);
            await openBrowserImpl(authorizationUrl);
          },
        });
        const tokens = await exchangeCodeImpl({
          projectBaseUrl: runtimeIdentity.projectBaseUrl,
          clientId: options.runtime.oauthClientId as string,
          redirectUri: options.runtime.oauthRedirectUri as string,
          authorizationCode,
          codeVerifier: pkce.codeVerifier,
          fetchImpl: options.fetchImpl,
          timeoutMs: requestTimeoutMs,
        });
        const userInfo = await fetchUserInfoImpl({
          projectBaseUrl: runtimeIdentity.projectBaseUrl,
          accessToken: tokens.accessToken,
          fetchImpl: options.fetchImpl,
          timeoutMs: requestTimeoutMs,
        });
        const emailMatches =
          !expectedEmail || userInfo.email.trim().toLowerCase() === expectedEmail.toLowerCase();
        const userIdMatches = !expectedUserId || userInfo.userId.toLowerCase() === expectedUserId;
        if (!emailMatches || !userIdMatches) {
          throw new CliError(
            'Authenticated OAuth account did not match the expected account. Local session was not modified.',
            {
              code: 'AUTH_ACCOUNT_MISMATCH',
              exitCode: 1,
              details: {
                ...(expectedEmail ? { expectedEmailRedacted: redactEmail(expectedEmail) } : {}),
                ...(expectedUserId ? { expectedUserId } : {}),
                actualEmailRedacted: redactEmail(userInfo.email),
                actualUserId: userInfo.userId,
              },
            },
          );
        }
        const grantedScopes = tokens.scope.length > 0 ? tokens.scope : [...DEFAULT_OAUTH_SCOPES];
        const record = buildCachedSessionRecord({
          runtime: runtimeIdentity,
          session: {
            access_token: tokens.accessToken,
            refresh_token: tokens.refreshToken,
            expires_at: undefined,
            expires_in: tokens.expiresIn,
          },
          userEmail: userInfo.email,
          grantedScopes,
          now,
        });
        writeCachedSessionRecord(runtimeIdentity.sessionFilePath as string, record);
        memoizeRecord(runtimeIdentity, record);
        return {
          schemaVersion: 'tiangong.cli-oauth-login.v1',
          status: 'authenticated',
          authMethod: 'oauth',
          expiresAt: record.expires_at as number,
          grantedScopes: record.granted_scopes,
          sessionCache: 'private-file',
          identity: {
            userId: userInfo.userId,
            emailRedacted: redactEmail(userInfo.email),
          },
        };
      },
    ),
  );
}

export async function logoutSupabaseUserSession(options: {
  runtime: SupabaseRestRuntime;
}): Promise<OAuthLogoutReceipt> {
  const runtimeIdentity = buildRuntimeIdentity(options.runtime);
  return withSessionOperationLock(runtimeIdentity.memoKey, async () => {
    let removed = false;
    const removeCurrent = () => {
      const cached = runtimeIdentity.sessionFilePath
        ? readCachedSessionRecord(runtimeIdentity.sessionFilePath)
        : null;
      if (
        runtimeIdentity.sessionFilePath &&
        cached &&
        recordMatchesRuntime(cached, runtimeIdentity)
      ) {
        rmSync(runtimeIdentity.sessionFilePath, { force: true });
        removed = true;
      }
      dropMemoizedRecord(runtimeIdentity);
      ACCESS_TOKEN_MEMORY_CACHE.delete(runtimeIdentity.memoKey);
    };

    if (runtimeIdentity.sessionFilePath) {
      await withStateFileLock(
        runtimeIdentity.sessionFilePath,
        { reason: 'supabase_oauth_local_logout' },
        removeCurrent,
      );
    } else {
      removeCurrent();
    }

    return {
      schemaVersion: 'tiangong.cli-oauth-logout.v1',
      status: 'logged-out',
      removed,
    };
  });
}

export function createSupabaseDataRuntime(options: {
  runtime: SupabaseRestRuntime;
  fetchImpl: FetchLike;
  timeoutMs?: number;
  now?: Date;
}): SupabaseDataRuntime {
  const runtime: SupabaseDataRuntime = {
    apiBaseUrl: options.runtime.apiBaseUrl,
    publishableKey: options.runtime.publishableKey,
    getAccessToken: async () =>
      (
        await resolveSupabaseUserSession({
          runtime: options.runtime,
          fetchImpl: options.fetchImpl,
          timeoutMs: options.timeoutMs,
          now: options.now,
        })
      ).accessToken,
  };
  if (options.runtime.authMode !== 'access_token') {
    runtime.refreshAccessToken = async (failedAccessToken?: string) =>
      (
        await resolveSupabaseUserSession({
          runtime: options.runtime,
          fetchImpl: options.fetchImpl,
          timeoutMs: options.timeoutMs,
          now: options.now,
          forceRefresh: true,
          ...(failedAccessToken ? { failedAccessToken } : {}),
        })
      ).accessToken;
  }
  return runtime;
}

export const __testInternals = {
  SESSION_MEMORY_CACHE,
  ACCESS_TOKEN_MEMORY_CACHE,
  SESSION_OPERATION_CHAINS,
  IN_FLIGHT_REFRESHES,
  buildCachedSessionRecord,
  buildRuntimeIdentity,
  computeExpiresAt,
  createSupabaseAuthClient,
  dropMemoizedRecord,
  getMemoizedRecord,
  isSessionFresh,
  memoizeRecord,
  parseCachedSessionRecord,
  readCachedSessionRecord,
  recordMatchesRuntime,
  refreshWithRefreshToken,
  resolveDefaultSessionFilePath,
  resolveAndPersistSession,
  resolveSessionFilePath,
  withSessionOperationLock,
  writeCachedSessionRecord,
};
