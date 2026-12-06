import {
  chmodSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { Session } from '@supabase/supabase-js';
import { CliError } from '../../shared/errors.js';
import {
  deriveSupabaseProjectBaseUrl,
  type SupabaseRestRuntime,
} from '../transport/supabase-client.js';
import { fingerprintSecret } from './credential-safety.js';

const SESSION_REFRESH_WINDOW_SECONDS = 300;

export type CachedSupabaseSessionRecord = {
  schema_version: 2;
  auth_method: 'oauth';
  supabase_url: string;
  publishable_key_fingerprint: string;
  auth_binding_fingerprint: string;
  user_email: string;
  access_token: string;
  refresh_token: string;
  expires_at: number | null;
  granted_scopes: string[];
  updated_at_utc: string;
};

export type ResolvedSupabaseUserSession = {
  accessToken: string;
  refreshToken: string;
  expiresAt: number | null;
  userEmail: string;
  projectBaseUrl: string;
  sessionFile: string | null;
  authMethod: 'oauth' | 'access_token';
  source: 'memory' | 'cache' | 'refresh' | 'oauth_login' | 'access_token';
};

export type RuntimeIdentity = {
  projectBaseUrl: string;
  publishableKeyFingerprint: string;
  authMethod: 'oauth' | 'access_token';
  authBindingFingerprint: string;
  sessionFilePath: string | null;
  memoKey: string;
};

export type SessionTokenFields = Pick<
  Session,
  'access_token' | 'refresh_token' | 'expires_at' | 'expires_in'
>;

export function trimToken(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}

function nowSeconds(now: Date): number {
  return Math.floor(now.getTime() / 1000);
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function computeExpiresAt(session: SessionTokenFields, now: Date): number | null {
  if (typeof session.expires_at === 'number' && Number.isFinite(session.expires_at)) {
    return Math.floor(session.expires_at);
  }

  if (typeof session.expires_in === 'number' && Number.isFinite(session.expires_in)) {
    return nowSeconds(now) + Math.max(Math.floor(session.expires_in), 0);
  }

  return null;
}

export function parseCachedSessionRecord(value: unknown): CachedSupabaseSessionRecord | null {
  if (!isRecord(value)) {
    return null;
  }

  if (value.schema_version !== 2) {
    return null;
  }

  const supabaseUrl = trimToken(value.supabase_url);
  const publishableKeyFingerprint = trimToken(value.publishable_key_fingerprint);
  const authMethod = value.auth_method === 'oauth' ? 'oauth' : null;
  const authBindingFingerprint = trimToken(value.auth_binding_fingerprint);
  const userEmail = trimToken(value.user_email);
  const accessToken = trimToken(value.access_token);
  const refreshToken = trimToken(value.refresh_token);
  const updatedAtUtc = trimToken(value.updated_at_utc);
  const expiresAt =
    typeof value.expires_at === 'number' && Number.isFinite(value.expires_at)
      ? Math.floor(value.expires_at)
      : value.expires_at === null
        ? null
        : NaN;
  const grantedScopes =
    Array.isArray(value.granted_scopes) &&
    value.granted_scopes.every((scope) => typeof scope === 'string' && scope.trim())
      ? [...new Set(value.granted_scopes.map((scope) => scope.trim()))].sort((left, right) =>
          left.localeCompare(right),
        )
      : null;

  if (
    !supabaseUrl ||
    !publishableKeyFingerprint ||
    !authMethod ||
    !authBindingFingerprint ||
    !userEmail ||
    !accessToken ||
    !refreshToken ||
    !updatedAtUtc ||
    Number.isNaN(expiresAt) ||
    grantedScopes === null
  ) {
    return null;
  }

  return {
    schema_version: 2,
    auth_method: authMethod,
    supabase_url: supabaseUrl,
    publishable_key_fingerprint: publishableKeyFingerprint,
    auth_binding_fingerprint: authBindingFingerprint,
    user_email: userEmail,
    access_token: accessToken,
    refresh_token: refreshToken,
    expires_at: expiresAt,
    granted_scopes: grantedScopes,
    updated_at_utc: updatedAtUtc,
  };
}

export function resolveDefaultSessionFilePath(options: {
  platform: NodeJS.Platform;
  homeDir: string;
  xdgStateHome: string | null;
  localAppData: string | null;
}): string {
  if (options.xdgStateHome) {
    return path.join(options.xdgStateHome, 'tiangong-lca-cli', 'session.json');
  }

  if (options.homeDir) {
    return path.join(options.homeDir, '.local', 'state', 'tiangong-lca-cli', 'session.json');
  }

  if (options.platform === 'darwin') {
    return path.join(
      os.homedir(),
      'Library',
      'Application Support',
      'tiangong-lca-cli',
      'session.json',
    );
  }

  if (options.platform === 'win32' && options.localAppData) {
    return path.join(options.localAppData, 'tiangong-lca-cli', 'session.json');
  }

  return path.resolve('.tiangong-lca-session.json');
}

export function resolveSessionFilePath(runtime: SupabaseRestRuntime): string | null {
  if (runtime.authMode === 'access_token' || runtime.disableSessionCache) {
    return null;
  }

  if (runtime.sessionFile) {
    return path.resolve(runtime.sessionFile);
  }

  return resolveDefaultSessionFilePath({
    platform: process.platform,
    homeDir: trimToken(os.homedir()),
    xdgStateHome: trimToken(process.env.XDG_STATE_HOME) || null,
    localAppData: trimToken(process.env.LOCALAPPDATA) || null,
  });
}

export function buildRuntimeIdentity(runtime: SupabaseRestRuntime): RuntimeIdentity {
  const projectBaseUrl = deriveSupabaseProjectBaseUrl(runtime.apiBaseUrl);
  const publishableKeyFingerprint = fingerprintSecret(runtime.publishableKey);
  const authBindingFingerprint =
    runtime.authMode === 'oauth'
      ? fingerprintSecret(`oauth-client:${runtime.oauthClientId as string}`)
      : fingerprintSecret(runtime.accessToken as string);
  const sessionFilePath = resolveSessionFilePath(runtime);

  return {
    projectBaseUrl,
    publishableKeyFingerprint,
    authMethod: runtime.authMode,
    authBindingFingerprint,
    sessionFilePath,
    memoKey: [
      projectBaseUrl,
      publishableKeyFingerprint,
      runtime.authMode,
      authBindingFingerprint,
      sessionFilePath ?? 'memory-only',
    ].join('|'),
  };
}

export function recordMatchesRuntime(
  record: CachedSupabaseSessionRecord,
  runtime: RuntimeIdentity,
): boolean {
  return (
    record.supabase_url === runtime.projectBaseUrl &&
    record.publishable_key_fingerprint === runtime.publishableKeyFingerprint &&
    record.auth_method === runtime.authMethod &&
    record.auth_binding_fingerprint === runtime.authBindingFingerprint
  );
}

export function isSessionFresh(record: CachedSupabaseSessionRecord, now: Date): boolean {
  return (
    typeof record.expires_at === 'number' &&
    Number.isFinite(record.expires_at) &&
    record.expires_at > nowSeconds(now) + SESSION_REFRESH_WINDOW_SECONDS
  );
}

export function buildCachedSessionRecord(options: {
  runtime: RuntimeIdentity;
  session: SessionTokenFields;
  userEmail: string;
  grantedScopes?: string[];
  now: Date;
}): CachedSupabaseSessionRecord {
  const accessToken = trimToken(options.session.access_token);
  const refreshToken = trimToken(options.session.refresh_token);
  if (!accessToken || !refreshToken) {
    throw new CliError('Supabase auth did not return a usable session.', {
      code: 'SUPABASE_AUTH_SESSION_INVALID',
      exitCode: 1,
    });
  }

  return {
    schema_version: 2,
    auth_method: 'oauth',
    supabase_url: options.runtime.projectBaseUrl,
    publishable_key_fingerprint: options.runtime.publishableKeyFingerprint,
    auth_binding_fingerprint: options.runtime.authBindingFingerprint,
    user_email: options.userEmail,
    access_token: accessToken,
    refresh_token: refreshToken,
    expires_at: computeExpiresAt(options.session, options.now),
    granted_scopes: [...new Set(options.grantedScopes ?? [])].sort(),
    updated_at_utc: options.now.toISOString(),
  };
}

export function toResolvedSession(
  record: CachedSupabaseSessionRecord,
  runtime: RuntimeIdentity,
  source: ResolvedSupabaseUserSession['source'],
): ResolvedSupabaseUserSession {
  return {
    accessToken: record.access_token,
    refreshToken: record.refresh_token,
    expiresAt: record.expires_at,
    userEmail: record.user_email,
    projectBaseUrl: runtime.projectBaseUrl,
    sessionFile: runtime.sessionFilePath,
    authMethod: runtime.authMethod,
    source,
  };
}

export function readCachedSessionRecord(
  sessionFilePath: string,
  platform: NodeJS.Platform = process.platform,
): CachedSupabaseSessionRecord | null {
  try {
    const stat = statSync(sessionFilePath);
    if (!stat.isFile() || (platform !== 'win32' && (stat.mode & 0o077) !== 0)) {
      return null;
    }
    const text = readFileSync(sessionFilePath, 'utf8').trim();
    if (!text) {
      return null;
    }

    return parseCachedSessionRecord(JSON.parse(text));
  } catch {
    return null;
  }
}

export function writeCachedSessionRecord(
  sessionFilePath: string,
  record: CachedSupabaseSessionRecord,
  platform: NodeJS.Platform = process.platform,
): void {
  mkdirSync(path.dirname(sessionFilePath), {
    recursive: true,
    mode: 0o700,
  });
  if (platform !== 'win32') {
    chmodSync(path.dirname(sessionFilePath), 0o700);
  }

  const tempPath = `${sessionFilePath}.${process.pid}.${Date.now()}.tmp`;
  try {
    writeFileSync(tempPath, `${JSON.stringify(record, null, 2)}\n`, {
      encoding: 'utf8',
      flag: 'wx',
      mode: 0o600,
    });
    renameSync(tempPath, sessionFilePath);
    chmodSync(sessionFilePath, 0o600);
  } catch (error) {
    rmSync(tempPath, { force: true });
    throw error;
  }
}

export function sameSessionRecord(
  current: CachedSupabaseSessionRecord,
  expected: CachedSupabaseSessionRecord,
): boolean {
  return (
    current.supabase_url === expected.supabase_url &&
    current.publishable_key_fingerprint === expected.publishable_key_fingerprint &&
    current.auth_binding_fingerprint === expected.auth_binding_fingerprint &&
    current.access_token === expected.access_token &&
    current.refresh_token === expected.refresh_token &&
    current.updated_at_utc === expected.updated_at_utc
  );
}
