import {
  assertProcessFlowNameWriteAdmission,
  resolveConfiguredFlowLookupConcurrency,
  suppliedFlowNameEvidence,
} from '../validation/process-flow-reference-names.js';
import { assertProcessAllocationWriteAdmission } from '../validation/process-allocation-write-admission.js';
import { semanticContextFromInput } from '../validation/process-semantic-validation.js';
import { CliError } from '../../shared/errors.js';
import { assertFlowReferencePropertyWriteAdmission } from '../validation/flow-reference-properties.js';
import type { FetchLike } from '../transport/http.js';
import { postJson, requireRemoteOkPayload } from '../transport/http.js';
import {
  buildSupabaseAuthHeaders,
  deriveSupabaseProjectBaseUrl,
  requireSupabaseRestRuntime,
  type SupabaseDataRuntime,
} from '../transport/supabase-client.js';
import { createSupabaseDataRuntime } from '../auth/supabase-session.js';

type JsonObject = Record<string, unknown>;

export type DatasetCommandTable =
  | 'contacts'
  | 'sources'
  | 'unitgroups'
  | 'flowproperties'
  | 'flows'
  | 'processes'
  | 'lifecyclemodels';

export type DatasetCommandTransport = {
  functionsBaseUrl: string;
  publishableKey: string;
  accessToken: string;
  getAccessToken?: () => Promise<string>;
  fetchImpl: FetchLike;
  timeoutMs: number;
  flowLookupConcurrency?: number;
};

export async function resolveTransportAccessToken(
  transport: DatasetCommandTransport,
): Promise<string> {
  const accessToken = transport.getAccessToken
    ? await transport.getAccessToken()
    : transport.accessToken;
  transport.accessToken = accessToken;
  return accessToken;
}

function isRecord(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function trimToken(value: unknown): string | null {
  if (typeof value !== 'string') {
    return null;
  }

  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

function readOptionalRuleVerification(extraData?: JsonObject): boolean | null | undefined {
  if (!extraData) {
    return undefined;
  }

  if ('ruleVerification' in extraData) {
    const value = extraData.ruleVerification;
    if (typeof value === 'boolean' || value === null) {
      return value;
    }
    return undefined;
  }

  if ('rule_verification' in extraData) {
    const value = extraData.rule_verification;
    if (typeof value === 'boolean' || value === null) {
      return value;
    }
  }

  return undefined;
}

function readOptionalModelId(
  extraData: JsonObject | undefined,
  allowNull: boolean,
): string | null | undefined {
  if (!extraData) {
    return undefined;
  }

  const value = extraData.modelId ?? extraData.model_id;
  const trimmed = trimToken(value);
  if (trimmed) {
    return trimmed;
  }

  if (allowNull && value === null) {
    return null;
  }

  return undefined;
}

function readOptionalModelVersion(extraData: JsonObject | undefined): string | null | undefined {
  if (!extraData) {
    return undefined;
  }

  const value = extraData.modelVersion ?? extraData.model_version;
  const trimmed = trimToken(value);
  if (trimmed) {
    return trimmed;
  }

  return value === null ? null : undefined;
}

function requireCommandSuccessPayload(payload: unknown, url: string): JsonObject {
  const normalized = requireRemoteOkPayload(payload, url);
  if (!isRecord(normalized) || normalized.ok !== true) {
    throw new CliError(`Dataset command returned an unexpected payload for ${url}`, {
      code: 'REMOTE_RESPONSE_INVALID',
      exitCode: 1,
      details: normalized,
    });
  }

  return normalized;
}

async function invokeDatasetCommand(options: {
  transport: DatasetCommandTransport;
  commandName: 'app_dataset_create' | 'app_dataset_save_draft' | 'app_dataset_delete';
  body: JsonObject;
  beforeDispatch?: () => void | Promise<void>;
}): Promise<JsonObject> {
  const url = `${options.transport.functionsBaseUrl}/${options.commandName}`;
  const accessToken = await resolveTransportAccessToken(options.transport);
  try {
    await options.beforeDispatch?.();
  } catch {
    throw new CliError('Dataset command was blocked before request dispatch.', {
      code: 'DATASET_COMMAND_BEFORE_DISPATCH_FAILED',
      exitCode: 1,
    });
  }
  return requireCommandSuccessPayload(
    await postJson({
      url,
      headers: {
        ...buildSupabaseAuthHeaders(options.transport.publishableKey, accessToken),
        'Content-Type': 'application/json',
      },
      body: options.body,
      timeoutMs: options.transport.timeoutMs,
      fetchImpl: options.transport.fetchImpl,
    }),
    url,
  );
}

export function deriveSupabaseFunctionsBaseUrl(apiBaseUrl: string): string {
  return `${deriveSupabaseProjectBaseUrl(apiBaseUrl)}/functions/v1`;
}

export async function buildDatasetCommandTransport(options: {
  runtime: SupabaseDataRuntime;
  fetchImpl: FetchLike;
  timeoutMs: number;
}): Promise<DatasetCommandTransport> {
  const accessToken = await options.runtime.getAccessToken();
  return {
    functionsBaseUrl: deriveSupabaseFunctionsBaseUrl(options.runtime.apiBaseUrl),
    publishableKey: options.runtime.publishableKey,
    accessToken,
    getAccessToken: options.runtime.getAccessToken,
    fetchImpl: options.fetchImpl,
    timeoutMs: options.timeoutMs,
  };
}

export async function resolveDatasetCommandTransport(options: {
  env: NodeJS.ProcessEnv;
  fetchImpl: FetchLike;
  timeoutMs: number;
}): Promise<DatasetCommandTransport> {
  const flowLookupConcurrency = resolveConfiguredFlowLookupConcurrency(options.env);
  const transport = await buildDatasetCommandTransport({
    runtime: createSupabaseDataRuntime({
      runtime: requireSupabaseRestRuntime(options.env),
      fetchImpl: options.fetchImpl,
      timeoutMs: options.timeoutMs,
    }),
    fetchImpl: options.fetchImpl,
    timeoutMs: options.timeoutMs,
  });
  return { ...transport, flowLookupConcurrency };
}

async function assertProcessWriteAdmission(options: {
  payload: JsonObject;
  transport: DatasetCommandTransport;
  extraData?: JsonObject;
}) {
  const context = semanticContextFromInput(options.extraData);
  const accessToken = await resolveTransportAccessToken(options.transport);
  const {
    functionsBaseUrl: apiBaseUrl,
    publishableKey,
    fetchImpl,
    timeoutMs,
    flowLookupConcurrency,
  } = options.transport;
  const currentFlowEvidence = await assertProcessFlowNameWriteAdmission(
    [options.payload],
    {
      runtime: { apiBaseUrl, publishableKey, getAccessToken: async () => accessToken },
      fetchImpl,
      timeoutMs,
      concurrency: flowLookupConcurrency,
    },
    suppliedFlowNameEvidence(context.flow_documents ?? []),
  );
  await assertProcessAllocationWriteAdmission(
    options.payload,
    context,
    {
      apiBaseUrl,
      publishableKey,
      accessToken,
      fetchImpl,
      timeoutMs,
    },
    currentFlowEvidence,
  );
}

export async function createDatasetRecord(options: {
  transport: DatasetCommandTransport;
  table: DatasetCommandTable;
  id: string;
  payload: JsonObject;
  extraData?: JsonObject;
  beforeDispatch?: () => void | Promise<void>;
}): Promise<JsonObject> {
  const payload =
    options.table === 'processes' ? structuredClone(options.payload) : options.payload;
  if (options.table === 'flows') assertFlowReferencePropertyWriteAdmission(options.payload);
  if (options.table === 'processes') await assertProcessWriteAdmission({ ...options, payload });
  const body: JsonObject = {
    table: options.table,
    id: options.id,
    jsonOrdered: payload,
  };
  const modelId = readOptionalModelId(options.extraData, true);
  if (modelId !== undefined) {
    body.modelId = modelId;
  }
  const modelVersion = readOptionalModelVersion(options.extraData);
  if (modelVersion !== undefined) {
    body.modelVersion = modelVersion;
  }
  const ruleVerification = readOptionalRuleVerification(options.extraData);
  if (ruleVerification !== undefined) {
    body.ruleVerification = ruleVerification;
  }

  return invokeDatasetCommand({
    transport: options.transport,
    commandName: 'app_dataset_create',
    body,
    beforeDispatch: options.beforeDispatch,
  });
}

export async function saveDraftDatasetRecord(options: {
  transport: DatasetCommandTransport;
  table: DatasetCommandTable;
  id: string;
  version: string;
  payload: JsonObject;
  /**
   * Complete before image read fresh in this run. When present, the platform routes the save
   * through its guarded draft-save path and rejects a stale or changed before content; when it is
   * absent the legacy save behaviour is unchanged. Never a hash: the stored JSON value itself.
   */
  expectedJsonOrdered?: JsonObject;
  extraData?: JsonObject;
  beforeDispatch?: () => void | Promise<void>;
}): Promise<JsonObject> {
  const payload =
    options.table === 'processes' ? structuredClone(options.payload) : options.payload;
  if (options.table === 'flows') assertFlowReferencePropertyWriteAdmission(options.payload);
  if (options.table === 'processes') await assertProcessWriteAdmission({ ...options, payload });
  const body: JsonObject = {
    table: options.table,
    id: options.id,
    version: options.version,
    jsonOrdered: payload,
  };
  if (options.expectedJsonOrdered !== undefined) {
    body.expectedJsonOrdered = options.expectedJsonOrdered;
  }
  const modelId = readOptionalModelId(options.extraData, false);
  if (modelId !== undefined) {
    body.modelId = modelId;
  }
  const modelVersion = readOptionalModelVersion(options.extraData);
  if (modelVersion !== undefined) {
    body.modelVersion = modelVersion;
  }
  const ruleVerification = readOptionalRuleVerification(options.extraData);
  if (ruleVerification !== undefined) {
    body.ruleVerification = ruleVerification;
  }

  return invokeDatasetCommand({
    transport: options.transport,
    commandName: 'app_dataset_save_draft',
    body,
    beforeDispatch: options.beforeDispatch,
  });
}

export async function deleteDatasetRecord(options: {
  transport: DatasetCommandTransport;
  table: DatasetCommandTable;
  id: string;
  version: string;
  beforeDispatch?: () => void | Promise<void>;
}): Promise<JsonObject> {
  return invokeDatasetCommand({
    transport: options.transport,
    commandName: 'app_dataset_delete',
    body: {
      table: options.table,
      id: options.id,
      version: options.version,
    },
    beforeDispatch: options.beforeDispatch,
  });
}

export const __testInternals = {
  deriveSupabaseFunctionsBaseUrl,
  readOptionalModelId,
  readOptionalModelVersion,
  readOptionalRuleVerification,
};
