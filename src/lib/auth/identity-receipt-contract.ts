import { sha256Json } from '../platform/canonical-json-hash.js';
import { CliError } from '../../shared/errors.js';

export const AUTH_IDENTITY_RECEIPT_SCHEMA = 'tiangong-lca.auth-identity-receipt.v1' as const;
export const AUTH_IDENTITY_MAX_TIMEOUT_MS = 2_147_483_647;

export const CLI_PACKAGE_NAME = '@tiangong-lca/cli' as const;
export const CURRENT_USER_PATH = '/auth/v1/user' as const;
export const SHA256_PATTERN = /^[0-9a-f]{64}$/u;
export const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;
export const SESSION_SOURCES = [
  'memory',
  'cache',
  'refresh',
  'oauth_login',
  'access_token',
] as const;
export const CACHE_MODES = ['disabled', 'custom-file', 'platform-default'] as const;

export type SessionSource = (typeof SESSION_SOURCES)[number];
export type CacheMode = (typeof CACHE_MODES)[number];
export type JsonObject = Record<string, unknown>;

export type AuthIdentityReceiptScope = {
  schema: typeof AUTH_IDENTITY_RECEIPT_SCHEMA;
  status: 'passed';
  operation: 'current-user-read';
  remote_write_mode: 'read-only';
  captured_at_utc: string;
  cli: {
    package_name: typeof CLI_PACKAGE_NAME;
    package_version: string;
  };
  project: {
    project_ref: string;
    project_base_url: string;
  };
  identity: {
    user_id: string;
    display_email: string;
  };
  session: {
    source: SessionSource;
    cache_mode: CacheMode;
    force_reauth: boolean;
    expires_at_utc: string | null;
  };
  bindings: {
    request_sha256: string;
    response_sha256: string;
  };
  assertions: {
    mode: 'observed' | 'partial' | 'intent-bound';
    requested_count: 0 | 1 | 2;
    expected_project_ref: string | null;
    expected_user_id: string | null;
    project_ref_passed: true | null;
    user_id_passed: true | null;
    passed: true;
  };
};

export type AuthIdentityReceipt = AuthIdentityReceiptScope & {
  receipt_scope_sha256: string;
};

export function isRecord(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function token(value: unknown): string | null {
  if (typeof value !== 'string') {
    return null;
  }
  const normalized = value.trim();
  return normalized || null;
}

export function isCanonicalUuid(value: unknown): value is string {
  return typeof value === 'string' && UUID_PATTERN.test(value);
}

export function identityError(
  message: string,
  code: string,
  options: { exitCode?: number; details?: unknown } = {},
): never {
  throw new CliError(message, {
    code,
    exitCode: options.exitCode ?? 1,
    ...(options.details === undefined ? {} : { details: options.details }),
  });
}

function receiptInvalid(message: string): never {
  return identityError(message, 'AUTH_IDENTITY_RECEIPT_INVALID');
}

export function canonicalTimestamp(value: unknown): value is string {
  if (typeof value !== 'string') {
    return false;
  }
  const timestamp = new Date(value);
  return !Number.isNaN(timestamp.getTime()) && timestamp.toISOString() === value;
}

export function canonicalProjectIdentity(
  projectBaseUrl: unknown,
): { projectBaseUrl: string; projectRef: string } | null {
  const normalized = token(projectBaseUrl);
  if (!normalized || normalized !== projectBaseUrl) {
    return null;
  }
  try {
    const url = new URL(normalized);
    const suffix = '.supabase.co';
    const hostname = url.hostname.toLowerCase();
    const projectRef = hostname.endsWith(suffix) ? hostname.slice(0, -suffix.length) : '';
    if (
      url.protocol !== 'https:' ||
      url.origin !== normalized ||
      url.username ||
      url.password ||
      url.port ||
      !projectRef ||
      projectRef.includes('.') ||
      !/^[a-z0-9-]+$/u.test(projectRef)
    ) {
      return null;
    }
    return { projectBaseUrl: url.origin, projectRef };
  } catch {
    return null;
  }
}

export function requestFingerprint(projectRef: string): string {
  return sha256Json({
    method: 'GET',
    path: CURRENT_USER_PATH,
    project_ref: projectRef,
    redirect: 'error',
    header_names: ['accept', 'apikey', 'authorization'],
  });
}

export function responseFingerprint(options: {
  projectRef: string;
  userId: string;
  displayEmail: string;
}): string {
  return sha256Json({
    project_ref: options.projectRef,
    user_id: options.userId,
    display_email: options.displayEmail,
  });
}

export function hasExactKeys(value: JsonObject, expected: readonly string[]): boolean {
  const actual = Object.keys(value).sort();
  const sortedExpected = [...expected].sort();
  return (
    actual.length === sortedExpected.length &&
    actual.every((key, index) => key === sortedExpected[index])
  );
}

export function isOneOf<T extends string>(value: unknown, values: readonly T[]): value is T {
  return typeof value === 'string' && values.includes(value as T);
}

export function isCanonicalToken(value: unknown): value is string {
  return typeof value === 'string' && token(value) === value;
}

export function isMaskedEmail(value: unknown): value is string {
  return isCanonicalToken(value) && /^(?:[^*@\s]{2})?\*{4}@[^@\s]+\.[^@\s]+$/u.test(value);
}

function receiptScope(receipt: AuthIdentityReceipt): AuthIdentityReceiptScope {
  const { receipt_scope_sha256: _receiptScopeSha256, ...scope } = receipt;
  return scope;
}

export function parseAuthIdentityReceipt(value: unknown): AuthIdentityReceipt {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      'assertions',
      'bindings',
      'captured_at_utc',
      'cli',
      'identity',
      'operation',
      'project',
      'receipt_scope_sha256',
      'remote_write_mode',
      'schema',
      'session',
      'status',
    ])
  ) {
    return receiptInvalid('Auth identity receipt must be an exact object.');
  }

  const cli = value.cli;
  const project = value.project;
  const identity = value.identity;
  const session = value.session;
  const bindings = value.bindings;
  const assertions = value.assertions;
  const parsedProject =
    isRecord(project) && typeof project.project_base_url === 'string'
      ? canonicalProjectIdentity(project.project_base_url)
      : null;
  if (
    value.schema !== AUTH_IDENTITY_RECEIPT_SCHEMA ||
    value.status !== 'passed' ||
    value.operation !== 'current-user-read' ||
    value.remote_write_mode !== 'read-only' ||
    !canonicalTimestamp(value.captured_at_utc) ||
    !isRecord(cli) ||
    !hasExactKeys(cli, ['package_name', 'package_version']) ||
    cli.package_name !== CLI_PACKAGE_NAME ||
    !isCanonicalToken(cli.package_version) ||
    !isRecord(project) ||
    !hasExactKeys(project, ['project_base_url', 'project_ref']) ||
    !isCanonicalToken(project.project_ref) ||
    !parsedProject ||
    parsedProject.projectRef !== project.project_ref ||
    !isRecord(identity) ||
    !hasExactKeys(identity, ['display_email', 'user_id']) ||
    !isCanonicalUuid(identity.user_id) ||
    !isMaskedEmail(identity.display_email) ||
    !isRecord(session) ||
    !hasExactKeys(session, ['cache_mode', 'expires_at_utc', 'force_reauth', 'source']) ||
    !isOneOf(session.source, SESSION_SOURCES) ||
    !isOneOf(session.cache_mode, CACHE_MODES) ||
    typeof session.force_reauth !== 'boolean' ||
    !(session.expires_at_utc === null || canonicalTimestamp(session.expires_at_utc)) ||
    !isRecord(bindings) ||
    !hasExactKeys(bindings, ['request_sha256', 'response_sha256']) ||
    typeof bindings.request_sha256 !== 'string' ||
    !SHA256_PATTERN.test(bindings.request_sha256) ||
    typeof bindings.response_sha256 !== 'string' ||
    !SHA256_PATTERN.test(bindings.response_sha256) ||
    bindings.request_sha256 !== requestFingerprint(project.project_ref as string) ||
    bindings.response_sha256 !==
      responseFingerprint({
        projectRef: project.project_ref as string,
        userId: identity.user_id as string,
        displayEmail: identity.display_email as string,
      }) ||
    !isRecord(assertions) ||
    !hasExactKeys(assertions, [
      'expected_project_ref',
      'expected_user_id',
      'mode',
      'passed',
      'project_ref_passed',
      'requested_count',
      'user_id_passed',
    ]) ||
    !isOneOf(assertions.mode, ['observed', 'partial', 'intent-bound'] as const) ||
    ![0, 1, 2].includes(assertions.requested_count as number) ||
    !(
      assertions.expected_project_ref === null || isCanonicalToken(assertions.expected_project_ref)
    ) ||
    !(assertions.expected_user_id === null || isCanonicalUuid(assertions.expected_user_id)) ||
    !(assertions.project_ref_passed === true || assertions.project_ref_passed === null) ||
    !(assertions.user_id_passed === true || assertions.user_id_passed === null) ||
    assertions.passed !== true ||
    (assertions.expected_project_ref === null) !== (assertions.project_ref_passed === null) ||
    (assertions.expected_user_id === null) !== (assertions.user_id_passed === null) ||
    assertions.requested_count !==
      Number(assertions.expected_project_ref !== null) +
        Number(assertions.expected_user_id !== null) ||
    assertions.mode !==
      (assertions.requested_count === 0
        ? 'observed'
        : assertions.requested_count === 2
          ? 'intent-bound'
          : 'partial') ||
    (assertions.expected_project_ref !== null &&
      assertions.expected_project_ref !== project.project_ref) ||
    (assertions.expected_user_id !== null && assertions.expected_user_id !== identity.user_id) ||
    typeof value.receipt_scope_sha256 !== 'string' ||
    !SHA256_PATTERN.test(value.receipt_scope_sha256)
  ) {
    return receiptInvalid('Auth identity receipt failed schema validation.');
  }

  const receipt = value as AuthIdentityReceipt;
  if (receipt.receipt_scope_sha256 !== sha256Json(receiptScope(receipt))) {
    return receiptInvalid('Auth identity receipt canonical scope hash does not match.');
  }
  return receipt;
}
