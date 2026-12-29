import {
  assertProcessFlowNameWriteAdmission,
  resolveConfiguredFlowLookupConcurrency,
} from '../validation/process-flow-reference-names.js';
// data-api-relations: contacts, flowproperties, flows, lciamethods, lifecyclemodels, processes, sources, unitgroups
import { CliError } from '../../shared/errors.js';
import { assertFlowReferencePropertyWriteAdmission } from '../validation/flow-reference-properties.js';
import { assertMaintenanceLocalizedTextAdmission } from './desired-payload.js';
import type { FetchLike, ResponseLike } from '../transport/http.js';
import {
  buildSnapshotCompleteness,
  fetchCompletePostgrestPages,
  type DatasetMaintenanceTableCompleteness,
  type DatasetMaintenanceSnapshotCompleteness,
} from './pagination.js';
import {
  buildSupabaseAuthHeaders,
  deriveSupabaseProjectBaseUrl,
  deriveSupabaseRestBaseUrl,
  requireSupabaseRestRuntime,
} from '../transport/supabase-client.js';
import {
  applyDataApiProfileHeaders,
  buildDataApiUrl,
  isDataApiUrl,
  resolveDataApiCapabilityFromUrl,
  type DataApiRpc,
} from '../transport/supabase-data-api-contract.js';
import { resolveSupabaseUserSession } from '../auth/supabase-session.js';
import { isJsonObject } from './contract/values.js';
import {
  MAINTENANCE_SCAN_TABLES,
  type DatasetMaintenanceMutableTable,
  type DatasetMaintenanceRemoteRow,
  type DatasetMaintenanceScanTable,
  type JsonObject,
} from './contract/types.js';

const DEFAULT_PAGE_SIZE = 1_000;
const DEFAULT_TIMEOUT_MS = 10_000;

export type DatasetMaintenanceRemoteContext = {
  project_ref: string;
  rest_base_url: string;
  publishable_key: string;
  access_token: string;
  account: {
    user_id: string;
    email: string;
    session_source: string;
  };
  fetch_impl: FetchLike;
  timeout_ms: number;
  flow_lookup_concurrency?: number;
  refresh_access_token?: (failedAccessToken?: string) => Promise<string>;
  token_expires_at?: number | null;
  now?: () => Date;
};

function trimToken(value: unknown): string | null {
  if (typeof value !== 'string') {
    return null;
  }
  const trimmed = value.trim();
  return trimmed || null;
}

function normalizeStateCode(value: unknown): number | null {
  if (typeof value === 'number' && Number.isInteger(value)) {
    return value;
  }
  return typeof value === 'string' && /^-?\d+$/u.test(value.trim())
    ? Number.parseInt(value.trim(), 10)
    : null;
}

export function normalizeMaintenancePageSize(value?: number): number {
  const normalized = value ?? DEFAULT_PAGE_SIZE;
  if (!Number.isInteger(normalized) || normalized < 1 || normalized > 5_000) {
    throw new CliError('Maintenance page size must be an integer between 1 and 5000.', {
      code: 'DATASET_MAINTENANCE_PAGE_SIZE_INVALID',
      exitCode: 2,
      details: value,
    });
  }
  return normalized;
}

export function normalizeMaintenanceTimeout(value?: number): number {
  const normalized = value ?? DEFAULT_TIMEOUT_MS;
  if (!Number.isInteger(normalized) || normalized < 1) {
    throw new CliError('Maintenance timeout must be a positive integer.', {
      code: 'DATASET_MAINTENANCE_TIMEOUT_INVALID',
      exitCode: 2,
      details: value,
    });
  }
  return normalized;
}

async function fetchJsonResponse(options: {
  context: Pick<
    DatasetMaintenanceRemoteContext,
    | 'publishable_key'
    | 'access_token'
    | 'fetch_impl'
    | 'timeout_ms'
    | 'refresh_access_token'
    | 'token_expires_at'
    | 'now'
  >;
  url: string;
  init?: RequestInit;
  label: string;
}): Promise<{ body: unknown; headers: ResponseLike['headers'] }> {
  const method = (options.init?.method ?? 'GET').toUpperCase();
  const isReadOnly = method === 'GET' || method === 'HEAD';
  const nowDate = options.context.now ? options.context.now() : new Date();
  const nowEpoch = Math.floor(nowDate.getTime() / 1000);
  if (
    isReadOnly &&
    options.context.refresh_access_token &&
    typeof options.context.token_expires_at === 'number' &&
    options.context.token_expires_at <= nowEpoch + 60
  ) {
    options.context.access_token = await options.context.refresh_access_token();
  }

  const send = async (accessToken: string) => {
    const authHeaders = new Headers(
      buildSupabaseAuthHeaders(options.context.publishable_key, accessToken),
    );
    new Headers(options.init?.headers).forEach((value, name) => {
      authHeaders.set(name, value);
    });
    const requestHeaders = Object.fromEntries(authHeaders.entries());
    const isDataApiRequest = isDataApiUrl(options.url);
    return options.context.fetch_impl(options.url, {
      ...options.init,
      headers: isDataApiRequest
        ? applyDataApiProfileHeaders(
            requestHeaders,
            resolveDataApiCapabilityFromUrl({ url: options.url, method }),
            method,
          )
        : requestHeaders,
      signal: AbortSignal.timeout(options.context.timeout_ms),
    });
  };

  const usedAccessToken = options.context.access_token;
  let response = await send(usedAccessToken);
  if (isReadOnly && response.status === 401 && options.context.refresh_access_token) {
    await response.body?.cancel();
    options.context.access_token = await options.context.refresh_access_token(usedAccessToken);
    response = await send(options.context.access_token);
  }
  const text = await response.text();
  if (!response.ok) {
    throw new CliError(`HTTP ${response.status} returned from ${options.label}`, {
      code: 'DATASET_MAINTENANCE_REMOTE_REQUEST_FAILED',
      exitCode: 1,
      details: { url: options.url, status: response.status, response: text },
    });
  }
  if (!text.trim()) {
    return { body: null, headers: response.headers };
  }
  try {
    return { body: JSON.parse(text), headers: response.headers };
  } catch (error) {
    throw new CliError(`Remote response was not valid JSON for ${options.label}`, {
      code: 'DATASET_MAINTENANCE_REMOTE_INVALID_JSON',
      exitCode: 1,
      details: {
        url: options.url,
        error: String(error),
      },
    });
  }
}

async function fetchJson(options: {
  context: Pick<
    DatasetMaintenanceRemoteContext,
    | 'publishable_key'
    | 'access_token'
    | 'fetch_impl'
    | 'timeout_ms'
    | 'refresh_access_token'
    | 'token_expires_at'
    | 'now'
  >;
  url: string;
  init?: RequestInit;
  label: string;
}): Promise<unknown> {
  return (await fetchJsonResponse(options)).body;
}

function selectForTable(table: DatasetMaintenanceScanTable, includeJson = false): string {
  const common = `id,version,user_id,state_code,modified_at,${includeJson ? 'json,' : ''}json_ordered,rule_verification`;
  return table === 'processes' ? `${common},model_id` : common;
}

function normalizeRemoteRow(
  table: DatasetMaintenanceScanTable,
  value: unknown,
  includeJson = false,
): DatasetMaintenanceRemoteRow | null {
  if (!isJsonObject(value)) {
    return null;
  }
  const id = trimToken(value.id);
  const version = trimToken(value.version);
  if (!id || !version) {
    return null;
  }
  return {
    table,
    id,
    version,
    user_id: trimToken(value.user_id),
    state_code: normalizeStateCode(value.state_code),
    modified_at: trimToken(value.modified_at),
    ...(includeJson ? { json: isJsonObject(value.json) ? value.json : null } : {}),
    json_ordered: isJsonObject(value.json_ordered) ? value.json_ordered : null,
    model_id: trimToken(value.model_id),
    rule_verification:
      typeof value.rule_verification === 'boolean' ? value.rule_verification : null,
  };
}

function normalizeRemoteRows(
  table: DatasetMaintenanceScanTable,
  value: unknown,
  label: string,
  includeJson = false,
): DatasetMaintenanceRemoteRow[] {
  if (!Array.isArray(value)) {
    throw new CliError(`Remote response was not an array for ${label}.`, {
      code: 'DATASET_MAINTENANCE_REMOTE_ROWS_INVALID',
      exitCode: 1,
      details: value,
    });
  }
  const rows = value.map((entry) => normalizeRemoteRow(table, entry, includeJson));
  if (rows.some((row) => row === null)) {
    throw new CliError(`Remote response contained an invalid row for ${label}.`, {
      code: 'DATASET_MAINTENANCE_REMOTE_ROW_INVALID',
      exitCode: 1,
    });
  }
  return rows as DatasetMaintenanceRemoteRow[];
}

export async function resolveMaintenanceRemoteContext(options: {
  env: NodeJS.ProcessEnv;
  fetchImpl: FetchLike;
  timeoutMs?: number;
  now?: Date;
}): Promise<DatasetMaintenanceRemoteContext> {
  const timeoutMs = normalizeMaintenanceTimeout(options.timeoutMs);
  const runtime = requireSupabaseRestRuntime(options.env);
  const session = await resolveSupabaseUserSession({
    runtime,
    fetchImpl: options.fetchImpl,
    timeoutMs,
    now: options.now,
  });
  const projectBaseUrl = deriveSupabaseProjectBaseUrl(runtime.apiBaseUrl);
  const projectHost = new URL(projectBaseUrl).hostname;
  const projectRef = projectHost.endsWith('.supabase.co')
    ? projectHost.slice(0, -'.supabase.co'.length)
    : projectHost;
  const partialContext: Pick<
    DatasetMaintenanceRemoteContext,
    | 'publishable_key'
    | 'access_token'
    | 'fetch_impl'
    | 'timeout_ms'
    | 'refresh_access_token'
    | 'token_expires_at'
    | 'now'
  > = {
    publishable_key: runtime.publishableKey,
    access_token: session.accessToken,
    fetch_impl: options.fetchImpl,
    timeout_ms: timeoutMs,
    token_expires_at: session.expiresAt,
    ...(options.now ? { now: () => options.now! } : {}),
  };
  const refreshAccessToken =
    runtime.authMode === 'oauth'
      ? async (failedAccessToken?: string) => {
          const refreshed = await resolveSupabaseUserSession({
            runtime,
            fetchImpl: options.fetchImpl,
            timeoutMs,
            now: options.now,
            forceRefresh: true,
            ...(failedAccessToken ? { failedAccessToken } : {}),
          });
          partialContext.access_token = refreshed.accessToken;
          partialContext.token_expires_at = refreshed.expiresAt;
          return refreshed.accessToken;
        }
      : undefined;
  if (refreshAccessToken) {
    partialContext.refresh_access_token = refreshAccessToken;
  }
  const currentUser = await fetchJson({
    context: partialContext,
    url: `${projectBaseUrl}/auth/v1/user`,
    label: 'supabase current-user lookup',
  });
  const userId = isJsonObject(currentUser) ? trimToken(currentUser.id) : null;
  const email = isJsonObject(currentUser)
    ? (trimToken(currentUser.email) ?? trimToken(session.userEmail))
    : trimToken(session.userEmail);
  if (!userId || !email) {
    throw new CliError('Supabase current-user lookup did not return id and email.', {
      code: 'DATASET_MAINTENANCE_CURRENT_USER_INVALID',
      exitCode: 1,
    });
  }
  const context: DatasetMaintenanceRemoteContext = {
    project_ref: projectRef,
    rest_base_url: deriveSupabaseRestBaseUrl(projectBaseUrl),
    publishable_key: runtime.publishableKey,
    access_token: partialContext.access_token,
    account: {
      user_id: userId,
      email,
      session_source: session.source,
    },
    fetch_impl: options.fetchImpl,
    timeout_ms: timeoutMs,
    flow_lookup_concurrency: resolveConfiguredFlowLookupConcurrency(options.env),
    token_expires_at: partialContext.token_expires_at,
    ...(options.now ? { now: () => options.now! } : {}),
    ...(refreshAccessToken
      ? {
          refresh_access_token: async (failedAccessToken?: string) => {
            const nextToken = await refreshAccessToken(failedAccessToken);
            context.access_token = nextToken;
            context.token_expires_at = partialContext.token_expires_at;
            return nextToken;
          },
        }
      : {}),
  };
  return context;
}

export async function fetchMaintenanceExactRows(options: {
  context: DatasetMaintenanceRemoteContext;
  table: DatasetMaintenanceScanTable;
  id: string;
  version: string;
  includeJson?: boolean;
}): Promise<{ rows: DatasetMaintenanceRemoteRow[]; source_url: string }> {
  const url = new URL(`${options.context.rest_base_url}/${options.table}`);
  url.searchParams.set('select', selectForTable(options.table, options.includeJson));
  url.searchParams.set('id', `eq.${options.id}`);
  url.searchParams.set('version', `eq.${options.version}`);
  url.searchParams.set('limit', '2');
  const sourceUrl = url.toString();
  const body = await fetchJson({
    context: options.context,
    url: sourceUrl,
    label: `${options.table} exact maintenance lookup`,
  });
  return {
    rows: normalizeRemoteRows(options.table, body, sourceUrl, options.includeJson),
    source_url: sourceUrl,
  };
}

export async function fetchMaintenanceAccountRows(options: {
  context: DatasetMaintenanceRemoteContext;
  userId: string;
  pageSize?: number;
}): Promise<{
  rows: DatasetMaintenanceRemoteRow[];
  source_urls: string[];
  completeness: DatasetMaintenanceSnapshotCompleteness<DatasetMaintenanceScanTable>;
}> {
  const pageSize = normalizeMaintenancePageSize(options.pageSize);
  const tableResults: Array<{
    table: DatasetMaintenanceScanTable;
    rows: DatasetMaintenanceRemoteRow[];
    source_urls: string[];
    completeness: Awaited<ReturnType<typeof fetchCompletePostgrestPages>>['completeness'];
  }> = [];
  for (const table of MAINTENANCE_SCAN_TABLES) {
    const result = await fetchCompletePostgrestPages({
      table,
      requestedPageSize: pageSize,
      rowIdentity: (row: DatasetMaintenanceRemoteRow) => `${row.id}\u0000${row.version}`,
      fetchPage: async (offset, currentPageSize) => {
        const url = new URL(`${options.context.rest_base_url}/${table}`);
        url.searchParams.set('select', selectForTable(table));
        url.searchParams.set('user_id', `eq.${options.userId}`);
        url.searchParams.set('order', 'id.asc,version.asc');
        url.searchParams.set('limit', String(currentPageSize));
        url.searchParams.set('offset', String(offset));
        const sourceUrl = url.toString();
        const response = await fetchJsonResponse({
          context: options.context,
          url: sourceUrl,
          init: { headers: { Prefer: 'count=exact' } },
          label: `${table} account maintenance snapshot`,
        });
        const rows = normalizeRemoteRows(table, response.body, sourceUrl);
        if (rows.some((row) => row.user_id !== options.userId)) {
          throw new CliError(`Remote ${table} snapshot contained a foreign account row.`, {
            code: 'DATASET_MAINTENANCE_REMOTE_ROW_INVALID',
            exitCode: 1,
          });
        }
        return {
          rows,
          source_url: sourceUrl,
          content_range: response.headers.get('content-range'),
        };
      },
    });
    tableResults.push({ table, ...result });
  }
  return {
    rows: tableResults.flatMap((result) => result.rows),
    source_urls: tableResults.flatMap((result) => result.source_urls),
    completeness: buildSnapshotCompleteness({
      tables: MAINTENANCE_SCAN_TABLES,
      requestedPageSize: pageSize,
      results: tableResults,
    }),
  };
}

/**
 * Read every row visible to the authenticated owner for one maintenance table.
 *
 * This deliberately omits a user_id predicate. It is a SELECT-only RLS view used
 * by destructive maintenance admission to prove that a draft flow has no inbound
 * reference from either an owner row or another row visible to the owner session.
 */
export async function fetchMaintenanceVisibleTableRows(options: {
  context: DatasetMaintenanceRemoteContext;
  table: DatasetMaintenanceScanTable;
  includeJson?: boolean;
  pageSize?: number;
}): Promise<{
  rows: DatasetMaintenanceRemoteRow[];
  source_urls: string[];
  completeness: DatasetMaintenanceTableCompleteness;
}> {
  const pageSize = normalizeMaintenancePageSize(options.pageSize);
  return fetchCompletePostgrestPages({
    table: options.table,
    requestedPageSize: pageSize,
    // Every maintenance table is keyed by the globally unique (id, version)
    // pair. Keep the visible scan on that strict primary-key order so Postgres
    // can paginate through the index without a redundant full-result sort.
    rowIdentity: (row: DatasetMaintenanceRemoteRow) => `${row.id}\u0000${row.version}`,
    fetchPage: async (offset, currentPageSize) => {
      const url = new URL(`${options.context.rest_base_url}/${options.table}`);
      url.searchParams.set('select', selectForTable(options.table, options.includeJson));
      url.searchParams.set('order', 'id.asc,version.asc');
      url.searchParams.set('limit', String(currentPageSize));
      url.searchParams.set('offset', String(offset));
      const sourceUrl = url.toString();
      const response = await fetchJsonResponse({
        context: options.context,
        url: sourceUrl,
        init: { headers: { Prefer: 'count=exact' } },
        label: `${options.table} visible maintenance snapshot`,
      });
      return {
        rows: normalizeRemoteRows(options.table, response.body, sourceUrl, options.includeJson),
        source_url: sourceUrl,
        content_range: response.headers.get('content-range'),
      };
    },
  });
}

async function invokeMaintenanceRpc(options: {
  context: DatasetMaintenanceRemoteContext;
  rpc: DataApiRpc;
  body: JsonObject;
  minimumTimeoutMs?: number;
}): Promise<JsonObject> {
  const url = buildDataApiUrl(options.context.rest_base_url, {
    kind: 'rpc',
    name: options.rpc,
  });
  const body = await fetchJson({
    context: {
      ...options.context,
      timeout_ms: Math.max(options.context.timeout_ms, options.minimumTimeoutMs ?? 0),
    },
    url,
    init: {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(options.body),
    },
    label: options.rpc,
  });

  if (!isJsonObject(body) || body.ok !== true) {
    throw new CliError(`${options.rpc} returned an unexpected response.`, {
      code: 'DATASET_MAINTENANCE_RPC_FAILED',
      exitCode: 1,
      details: body,
    });
  }
  return body;
}

export async function fetchMaintenanceDerivativeSnapshot(options: {
  context: DatasetMaintenanceRemoteContext;
  table?: 'flows' | 'processes';
  id: string;
  version: string;
}): Promise<JsonObject> {
  return invokeMaintenanceRpc({
    context: options.context,
    rpc: 'cmd_dataset_derivative_rebuild_snapshot',
    body: {
      p_table: options.table ?? 'processes',
      p_id: options.id,
      p_version: options.version,
    },
  });
}

export async function applyMaintenanceDerivativeRebuild(options: {
  context: DatasetMaintenanceRemoteContext;
  plan: JsonObject;
}): Promise<JsonObject> {
  return invokeMaintenanceRpc({
    context: options.context,
    rpc: 'cmd_dataset_derivative_rebuild_plan_guarded',
    body: { p_plan: options.plan },
  });
}

export async function readMaintenanceDerivativeRebuild(options: {
  context: DatasetMaintenanceRemoteContext;
  requestId: string;
}): Promise<JsonObject> {
  return invokeMaintenanceRpc({
    context: options.context,
    rpc: 'cmd_dataset_derivative_rebuild_read',
    body: { p_request_id: options.requestId },
  });
}

export async function saveDraftMaintenanceRow(options: {
  context: DatasetMaintenanceRemoteContext;
  table: DatasetMaintenanceMutableTable;
  id: string;
  version: string;
  payload: JsonObject;
  modelId: string | null;
  ruleVerification: boolean | null;
  audit: JsonObject;
}): Promise<JsonObject> {
  const payload =
    options.table === 'processes' ? structuredClone(options.payload) : options.payload;
  assertMaintenanceLocalizedTextAdmission(options.table, payload);
  if (options.table === 'flows') assertFlowReferencePropertyWriteAdmission(options.payload);
  if (options.table === 'processes') {
    const context = options.context;
    await assertProcessFlowNameWriteAdmission([payload], {
      runtime: {
        apiBaseUrl: context.rest_base_url,
        publishableKey: context.publishable_key,
        getAccessToken: async () => context.access_token,
      },
      fetchImpl: context.fetch_impl,
      timeoutMs: context.timeout_ms,
      concurrency: context.flow_lookup_concurrency,
    });
  }
  return invokeMaintenanceRpc({
    context: options.context,
    rpc: 'cmd_dataset_save_draft',
    body: {
      p_table: options.table,
      p_id: options.id,
      p_version: options.version,
      p_json_ordered: payload,
      p_model_id: options.modelId,
      p_rule_verification: options.ruleVerification,
      p_audit: options.audit,
    },
  });
}

export async function deleteMaintenanceRow(options: {
  context: DatasetMaintenanceRemoteContext;
  table: DatasetMaintenanceMutableTable;
  id: string;
  version: string;
  audit: JsonObject;
}): Promise<JsonObject> {
  return invokeMaintenanceRpc({
    context: options.context,
    rpc: 'cmd_dataset_delete',
    body: {
      p_table: options.table,
      p_id: options.id,
      p_version: options.version,
      p_audit: options.audit,
    },
  });
}

export const __testInternals = {
  fetchJson,
  fetchJsonResponse,
  normalizeRemoteRow,
  normalizeRemoteRows,
  selectForTable,
};
