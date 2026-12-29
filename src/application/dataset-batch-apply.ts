import { isDeepStrictEqual } from 'node:util';
import { contentDigest } from './dataset-content.js';
import { isObject, requireContent, type DatasetRecord, type JsonObject } from './dataset-types.js';
import { writableDatasetTypes, type WritableDatasetType } from './dataset-write.js';
import { ServiceRejectedError } from './service-rejection.js';
import { CommandInputError } from '../shared/command-result.js';

export const DATASET_BATCH_APPLY_SCHEMA = 'tiangong.cli.dataset-batch-apply.v1' as const;
export const DATASET_BATCH_CHECKPOINT_SCHEMA = 'tiangong.cli.dataset-batch-checkpoint.v1' as const;

const OPERATIONS = ['create', 'save', 'delete'] as const;
const UUID_PATTERN = /^[0-9a-f-]{36}$/iu;
const VERSION_PATTERN = /^\d{2}\.\d{2}\.\d{3}$/u;

export type BatchOperationKind = (typeof OPERATIONS)[number];

export type BatchManifestRawOperation = {
  operationId?: unknown;
  type?: unknown;
  operation?: unknown;
  input?: unknown;
  content?: unknown;
  id?: unknown;
  version?: unknown;
  expectedJsonOrdered?: unknown;
  expectedJsonOrderedPath?: unknown;
  extraData?: unknown;
  verifyReadback?: unknown;
};

export type NormalizedBatchOperation = {
  index: number;
  operationId: string;
  type: WritableDatasetType;
  operation: BatchOperationKind;
  id: string;
  version: string;
  content: JsonObject | null;
  expectedJsonOrdered: JsonObject | null;
  extraData?: JsonObject;
  verifyReadback: boolean;
  operationSha256: string;
  resourceKey: string;
};

export type BatchCheckpointStatus = 'dispatched' | 'succeeded' | 'rejected' | 'failed' | 'unknown';

export type BatchCheckpointEntry = {
  operationId: string;
  operationSha256: string;
  type: WritableDatasetType;
  operation: BatchOperationKind;
  id: string;
  version: string;
  status: BatchCheckpointStatus;
  readbackVerified?: boolean;
  errorCode?: string;
  updatedAt: string;
};

export type BatchItemResult = {
  index: number;
  operationId: string;
  type: WritableDatasetType;
  operation: BatchOperationKind;
  id: string;
  version: string;
  status:
    | 'succeeded'
    | 'skipped_from_checkpoint'
    | 'rejected'
    | 'failed'
    | 'unknown'
    | 'would_execute'
    | 'blocked_checkpoint_unknown';
  casEnforced: boolean;
  readbackRequested: boolean;
  readbackVerified: boolean | null;
  errorCode?: string;
  errorCategory?: string;
};

export type BatchApplyReport = {
  schemaVersion: typeof DATASET_BATCH_APPLY_SCHEMA;
  transportMode: 'single-process-keep-alive';
  dryRun: boolean;
  concurrency: number;
  manifestSha256: string;
  checkpointPath: string | null;
  status: 'completed' | 'partial' | 'failed' | 'unknown';
  counts: {
    total: number;
    succeeded: number;
    skippedFromCheckpoint: number;
    rejected: number;
    failed: number;
    unknown: number;
    wouldExecute: number;
    readbackVerified: number;
  };
  results: BatchItemResult[];
};

export type DatasetBatchApplyPorts = {
  loadContentFile(filePath: string): JsonObject;
  contentIdentity(
    content: JsonObject,
    type: WritableDatasetType,
  ): { id: string | null; version: string | null };
  withCheckpointLock?<T>(task: () => Promise<T>): Promise<T>;
  loadCheckpoint(): Map<string, BatchCheckpointEntry>;
  recordCheckpoint(entry: BatchCheckpointEntry): void;
  flushCheckpoint?(): void;
  prepareTransport(): Promise<void>;
  dispatch(
    op: NormalizedBatchOperation,
    beforeDispatch: () => void,
    previousGraph?: JsonObject,
  ): Promise<void>;
  readExact(type: WritableDatasetType, id: string, version: string): Promise<DatasetRecord | null>;
  now(): string;
};

export type ExecuteDatasetBatchApplyOptions = {
  rawOperations: readonly BatchManifestRawOperation[];
  concurrency: number;
  dryRun: boolean;
  readback: boolean;
  checkpointPath: string | null;
};

function nonEmptyString(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value.trim() : null;
}

const UNSUPPORTED_BATCH_IDENTITY_FIELDS = [
  'identityPreflight',
  'identityVerdict',
  'allowPreauthorizedAgentProfile',
  'requireIdentityVerdict',
  'create_new',
  'skipIdentityCheck',
  'admission',
];

function scanUnsupportedBatchIdentityValue(value: unknown, label: string): void {
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      scanUnsupportedBatchIdentityValue(value[i], `${label}[${i}]`);
    }
    return;
  }
  if (!isObject(value)) return;
  for (const [key, entry] of Object.entries(value)) {
    if (UNSUPPORTED_BATCH_IDENTITY_FIELDS.includes(key) && entry !== undefined) {
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        `${label}: ${key} is not supported in dataset batch-apply; use single-dataset dataset flow|process create for content-bound identity admission.`,
        'capability_unsupported',
      );
    }
    scanUnsupportedBatchIdentityValue(entry, `${label}.${key}`);
  }
}

export function assertNoUnsupportedBatchIdentityFields(
  record: JsonObject,
  label: string,
  recursive = false,
): void {
  if (recursive) {
    scanUnsupportedBatchIdentityValue(record, label);
    return;
  }
  for (const [key, entry] of Object.entries(record)) {
    if (UNSUPPORTED_BATCH_IDENTITY_FIELDS.includes(key) && entry !== undefined) {
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        `${label}: ${key} is not supported in dataset batch-apply; use single-dataset dataset flow|process create for content-bound identity admission.`,
        'capability_unsupported',
      );
    }
  }
}

function normalizeOperations(
  rawOperations: readonly BatchManifestRawOperation[],
  defaultReadback: boolean,
  ports: Pick<DatasetBatchApplyPorts, 'loadContentFile' | 'contentIdentity'>,
): NormalizedBatchOperation[] {
  if (rawOperations.length === 0) {
    throw new CommandInputError(
      'BATCH_MANIFEST_INVALID',
      'Batch manifest must contain at least one operation.',
    );
  }
  const seenIds = new Set<string>();
  return rawOperations.map((raw, index) => {
    if (!isObject(raw)) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Manifest entry ${index} must be a JSON object.`,
      );
    }
    assertNoUnsupportedBatchIdentityFields(raw as JsonObject, `Manifest entry ${index}`);
    const type = raw.type;
    if (typeof type !== 'string' || !writableDatasetTypes.includes(type as WritableDatasetType)) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Manifest entry ${index} has unsupported dataset type.`,
      );
    }
    const writableType = type as WritableDatasetType;
    const operation = raw.operation;
    if (typeof operation !== 'string' || !OPERATIONS.includes(operation as BatchOperationKind)) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Manifest entry ${index} must specify operation create, save, or delete.`,
      );
    }
    const opKind = operation as BatchOperationKind;
    if (writableType === 'model' && opKind === 'delete') {
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        `Manifest entry ${index}: Model deletion is outside this interface.`,
        'capability_unsupported',
      );
    }
    if (raw.verifyReadback !== undefined && typeof raw.verifyReadback !== 'boolean') {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Manifest entry ${index}: verifyReadback must be boolean.`,
      );
    }
    if (raw.extraData !== undefined) {
      if (!isObject(raw.extraData)) {
        throw new CommandInputError(
          'BATCH_MANIFEST_INVALID',
          `Manifest entry ${index}: extraData must be a JSON object.`,
        );
      }
      assertNoUnsupportedBatchIdentityFields(
        raw.extraData,
        `Manifest entry ${index}.extraData`,
        true,
      );
    }

    let content: JsonObject | null = null;
    if (opKind !== 'delete') {
      if (raw.content !== undefined && raw.input !== undefined) {
        throw new CommandInputError(
          'BATCH_MANIFEST_INVALID',
          `Manifest entry ${index}: provide either inline content or input path, not both.`,
        );
      }
      const loaded =
        raw.content !== undefined
          ? raw.content
          : typeof raw.input === 'string' && raw.input.trim()
            ? ports.loadContentFile(raw.input.trim())
            : null;
      if (!loaded) {
        throw new CommandInputError(
          'BATCH_MANIFEST_INVALID',
          `Manifest entry ${index}: ${opKind} requires input or content.`,
        );
      }
      content = requireContent(writableType, loaded);
    }

    let expectedJsonOrdered: JsonObject | null = null;
    if (raw.expectedJsonOrdered !== undefined && raw.expectedJsonOrderedPath !== undefined) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Manifest entry ${index}: provide either expectedJsonOrdered or expectedJsonOrderedPath, not both.`,
      );
    }
    if (raw.expectedJsonOrdered !== undefined) {
      if (!isObject(raw.expectedJsonOrdered)) {
        throw new CommandInputError(
          'BATCH_MANIFEST_INVALID',
          `Manifest entry ${index}: expectedJsonOrdered must be a JSON object.`,
        );
      }
      expectedJsonOrdered = raw.expectedJsonOrdered;
    } else if (
      typeof raw.expectedJsonOrderedPath === 'string' &&
      raw.expectedJsonOrderedPath.trim()
    ) {
      expectedJsonOrdered = ports.loadContentFile(raw.expectedJsonOrderedPath.trim());
    }
    if (opKind === 'save' && !expectedJsonOrdered) {
      throw new CommandInputError(
        'CAS_EXPECTED_CONTENT_REQUIRED',
        `Manifest entry ${index}: save requires expectedJsonOrdered (or expectedJsonOrderedPath) for server CAS.`,
      );
    }

    const derived = content
      ? ports.contentIdentity(content, writableType)
      : { id: null, version: null };
    const explicitId = nonEmptyString(raw.id);
    const explicitVersion = nonEmptyString(raw.version);
    if (explicitId && derived.id && explicitId !== derived.id) {
      throw new CommandInputError(
        'IDENTITY_MISMATCH',
        `Manifest entry ${index}: explicit id does not match dataset content UUID.`,
        'conflict',
      );
    }
    if (explicitVersion && derived.version && explicitVersion !== derived.version) {
      throw new CommandInputError(
        'IDENTITY_MISMATCH',
        `Manifest entry ${index}: explicit version does not match dataset content version.`,
        'conflict',
      );
    }
    const id = explicitId ?? derived.id;
    const version = explicitVersion ?? derived.version;
    if (!id || !version || !UUID_PATTERN.test(id) || !VERSION_PATTERN.test(version)) {
      throw new CommandInputError(
        'IDENTITY_INVALID',
        `Manifest entry ${index} requires a canonical UUID and exact 00.00.000 version.`,
      );
    }

    const operationId =
      nonEmptyString(raw.operationId) ?? `${index}:${opKind}:${writableType}:${id}@${version}`;
    if (seenIds.has(operationId)) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        `Duplicate operationId '${operationId}' in batch manifest.`,
      );
    }
    seenIds.add(operationId);

    const extraData = raw.extraData as JsonObject | undefined;
    const operationSha256 = contentDigest({
      operationId,
      type: writableType,
      operation: opKind,
      id,
      version,
      content,
      expectedJsonOrdered,
      extraData: extraData ?? null,
    });

    return {
      index,
      operationId,
      type: writableType,
      operation: opKind,
      id,
      version,
      content,
      expectedJsonOrdered,
      ...(extraData ? { extraData } : {}),
      verifyReadback: raw.verifyReadback === true || defaultReadback,
      operationSha256,
      resourceKey: `${writableType}:${id}@${version}`,
    };
  });
}

function isServerCasEnforced(op: Pick<NormalizedBatchOperation, 'type' | 'operation'>): boolean {
  return op.operation === 'save' && op.type !== 'model';
}

async function runSerializedPool(
  items: NormalizedBatchOperation[],
  concurrency: number,
  execute: (item: NormalizedBatchOperation) => Promise<void>,
): Promise<void> {
  const remaining = [...items];
  const inFlightKeys = new Set<string>();
  const waiters: Array<() => void> = [];
  let hasFatalError = false;
  let fatalError: unknown;
  const wakeAll = () => {
    while (waiters.length > 0) waiters.shift()!();
  };

  const worker = async (): Promise<void> => {
    while (remaining.length > 0 && !hasFatalError) {
      const nextIndex = remaining.findIndex((item) => !inFlightKeys.has(item.resourceKey));
      if (nextIndex === -1) {
        await new Promise<void>((resolve) => {
          waiters.push(resolve);
        });
        continue;
      }
      const item = remaining.splice(nextIndex, 1)[0]!;
      inFlightKeys.add(item.resourceKey);
      try {
        await execute(item);
      } catch (error) {
        if (!hasFatalError) {
          hasFatalError = true;
          fatalError = error;
        }
        remaining.length = 0;
        wakeAll();
      } finally {
        inFlightKeys.delete(item.resourceKey);
        wakeAll();
      }
    }
  };

  const workerCount = Math.min(concurrency, remaining.length);
  await Promise.allSettled(Array.from({ length: workerCount }, () => worker()));
  if (hasFatalError) {
    throw fatalError;
  }
}

function resolveErrorMeta(error: unknown): { code: string; category: string } {
  if (error instanceof ServiceRejectedError) {
    return { code: error.receipt.code, category: error.receipt.category };
  }
  if (error instanceof CommandInputError) {
    return { code: error.code, category: error.category };
  }
  if (isObject(error) && typeof error.code === 'string' && /^[A-Z0-9_]{1,128}$/u.test(error.code)) {
    return { code: error.code, category: 'service' };
  }
  return { code: 'BATCH_OPERATION_FAILED', category: 'service' };
}

export async function executeDatasetBatchApply(
  options: ExecuteDatasetBatchApplyOptions,
  ports: DatasetBatchApplyPorts,
): Promise<BatchApplyReport> {
  if (
    !Number.isInteger(options.concurrency) ||
    options.concurrency < 1 ||
    options.concurrency > 8
  ) {
    throw new CommandInputError(
      'BATCH_CONCURRENCY_INVALID',
      '--concurrency must be an integer between 1 and 8.',
    );
  }
  const operations = normalizeOperations(options.rawOperations, options.readback, ports);
  const manifestSha256 = contentDigest(operations.map((op) => op.operationSha256));

  const executeLocked = async (): Promise<BatchApplyReport> => {
    const checkpoint = ports.loadCheckpoint();

    const results: Array<BatchItemResult | null> = Array.from(
      { length: operations.length },
      () => null,
    );
    const runnable: NormalizedBatchOperation[] = [];
    const blockedResources = new Map<string, string>();
    const manifestOpIds = new Set(operations.map((op) => op.operationId));
    for (const entry of checkpoint.values()) {
      if (
        !manifestOpIds.has(entry.operationId) &&
        (entry.status === 'dispatched' || entry.status === 'unknown')
      ) {
        blockedResources.set(
          `${entry.type}:${entry.id}@${entry.version}`,
          entry.errorCode ?? 'WRITE_OUTCOME_UNKNOWN',
        );
      }
    }

    for (const op of operations) {
      const prior = checkpoint.get(op.operationId);
      if (prior) {
        if (prior.operationSha256 !== op.operationSha256) {
          throw new CommandInputError(
            'BATCH_CHECKPOINT_CONFLICT',
            `Checkpoint entry for '${op.operationId}' does not match the manifest operation.`,
            'conflict',
          );
        }
        if (prior.status === 'succeeded') {
          results[op.index] = {
            index: op.index,
            operationId: op.operationId,
            type: op.type,
            operation: op.operation,
            id: op.id,
            version: op.version,
            status: 'skipped_from_checkpoint',
            casEnforced: isServerCasEnforced(op),
            readbackRequested: op.verifyReadback,
            readbackVerified: prior.readbackVerified ?? null,
          };
          continue;
        }
        if (prior.status === 'dispatched' || prior.status === 'unknown') {
          const errorCode = prior.errorCode ?? 'WRITE_OUTCOME_UNKNOWN';
          blockedResources.set(op.resourceKey, errorCode);
          results[op.index] = {
            index: op.index,
            operationId: op.operationId,
            type: op.type,
            operation: op.operation,
            id: op.id,
            version: op.version,
            status: 'blocked_checkpoint_unknown',
            casEnforced: isServerCasEnforced(op),
            readbackRequested: op.verifyReadback,
            readbackVerified: null,
            errorCode,
            errorCategory: 'conflict',
          };
          continue;
        }
      }

      const blockedCode = blockedResources.get(op.resourceKey);
      if (blockedCode !== undefined) {
        results[op.index] = {
          index: op.index,
          operationId: op.operationId,
          type: op.type,
          operation: op.operation,
          id: op.id,
          version: op.version,
          status: 'blocked_checkpoint_unknown',
          casEnforced: isServerCasEnforced(op),
          readbackRequested: op.verifyReadback,
          readbackVerified: null,
          errorCode: blockedCode,
          errorCategory: 'conflict',
        };
        continue;
      }

      if (options.dryRun) {
        results[op.index] = {
          index: op.index,
          operationId: op.operationId,
          type: op.type,
          operation: op.operation,
          id: op.id,
          version: op.version,
          status: 'would_execute',
          casEnforced: isServerCasEnforced(op),
          readbackRequested: op.verifyReadback,
          readbackVerified: null,
        };
      } else {
        runnable.push(op);
      }
    }

    if (!options.dryRun && runnable.length > 0) {
      await ports.prepareTransport();
      await runSerializedPool(runnable, options.concurrency, async (op) => {
        let dispatched = false;
        const casEnforced = isServerCasEnforced(op);
        const baseEntry = {
          operationId: op.operationId,
          operationSha256: op.operationSha256,
          type: op.type,
          operation: op.operation,
          id: op.id,
          version: op.version,
        };
        const beforeDispatch = () => {
          dispatched = true;
          ports.recordCheckpoint({
            ...baseEntry,
            status: 'dispatched',
            updatedAt: ports.now(),
          });
        };

        try {
          let previousGraph: JsonObject | undefined;
          if (op.type === 'model' && op.operation === 'save') {
            const current = await ports.readExact('model', op.id, op.version);
            if (
              !current ||
              current.stateCode !== 0 ||
              !isDeepStrictEqual(current.content, op.expectedJsonOrdered)
            ) {
              throw new CommandInputError(
                'SAVE_CONFLICT',
                'Existing draft model and expectedJsonOrdered must match current remote content before saving.',
                'conflict',
              );
            }
            previousGraph = current.modelGraph;
          }
          await ports.dispatch(op, beforeDispatch, previousGraph);
        } catch (error) {
          const meta = resolveErrorMeta(error);
          if (!dispatched) {
            ports.recordCheckpoint({
              ...baseEntry,
              status: 'failed',
              errorCode: meta.code,
              updatedAt: ports.now(),
            });
            results[op.index] = {
              index: op.index,
              operationId: op.operationId,
              type: op.type,
              operation: op.operation,
              id: op.id,
              version: op.version,
              status: 'failed',
              casEnforced,
              readbackRequested: op.verifyReadback,
              readbackVerified: null,
              errorCode: meta.code,
              errorCategory: meta.category,
            };
            return;
          }
          if (error instanceof ServiceRejectedError) {
            ports.recordCheckpoint({
              ...baseEntry,
              status: 'rejected',
              errorCode: meta.code,
              updatedAt: ports.now(),
            });
            results[op.index] = {
              index: op.index,
              operationId: op.operationId,
              type: op.type,
              operation: op.operation,
              id: op.id,
              version: op.version,
              status: 'rejected',
              casEnforced,
              readbackRequested: op.verifyReadback,
              readbackVerified: null,
              errorCode: meta.code,
              errorCategory: meta.category,
            };
            return;
          }
          ports.recordCheckpoint({
            ...baseEntry,
            status: 'unknown',
            errorCode: meta.code,
            updatedAt: ports.now(),
          });
          results[op.index] = {
            index: op.index,
            operationId: op.operationId,
            type: op.type,
            operation: op.operation,
            id: op.id,
            version: op.version,
            status: 'unknown',
            casEnforced,
            readbackRequested: op.verifyReadback,
            readbackVerified: null,
            errorCode: meta.code,
            errorCategory: meta.category,
          };
          return;
        }

        let readbackVerified: boolean | null = null;
        if (op.verifyReadback) {
          let matched = false;
          try {
            const current = await ports.readExact(op.type, op.id, op.version);
            matched =
              op.operation === 'delete'
                ? current === null
                : current !== null && isDeepStrictEqual(current.content, op.content);
          } catch {
            matched = false;
          }
          if (!matched) {
            ports.recordCheckpoint({
              ...baseEntry,
              status: 'unknown',
              readbackVerified: false,
              errorCode: 'WRITE_READBACK_MISMATCH',
              updatedAt: ports.now(),
            });
            results[op.index] = {
              index: op.index,
              operationId: op.operationId,
              type: op.type,
              operation: op.operation,
              id: op.id,
              version: op.version,
              status: 'unknown',
              casEnforced,
              readbackRequested: true,
              readbackVerified: false,
              errorCode: 'WRITE_READBACK_MISMATCH',
              errorCategory: 'conflict',
            };
            return;
          }
          readbackVerified = true;
        }

        ports.recordCheckpoint({
          ...baseEntry,
          status: 'succeeded',
          ...(readbackVerified !== null ? { readbackVerified } : {}),
          updatedAt: ports.now(),
        });
        results[op.index] = {
          index: op.index,
          operationId: op.operationId,
          type: op.type,
          operation: op.operation,
          id: op.id,
          version: op.version,
          status: 'succeeded',
          casEnforced,
          readbackRequested: op.verifyReadback,
          readbackVerified,
        };
      });
      ports.flushCheckpoint?.();
    }

    const ordered = results as BatchItemResult[];
    const counts = {
      total: ordered.length,
      succeeded: ordered.filter((item) => item.status === 'succeeded').length,
      skippedFromCheckpoint: ordered.filter((item) => item.status === 'skipped_from_checkpoint')
        .length,
      rejected: ordered.filter((item) => item.status === 'rejected').length,
      failed: ordered.filter((item) => item.status === 'failed').length,
      unknown: ordered.filter(
        (item) => item.status === 'unknown' || item.status === 'blocked_checkpoint_unknown',
      ).length,
      wouldExecute: ordered.filter((item) => item.status === 'would_execute').length,
      readbackVerified: ordered.filter((item) => item.readbackVerified === true).length,
    };

    const errors = counts.rejected + counts.failed + counts.unknown;
    const successes = counts.succeeded + counts.skippedFromCheckpoint + counts.wouldExecute;
    const status: BatchApplyReport['status'] =
      errors === 0
        ? 'completed'
        : successes > 0
          ? 'partial'
          : counts.unknown > 0 && counts.rejected === 0 && counts.failed === 0
            ? 'unknown'
            : 'failed';

    return {
      schemaVersion: DATASET_BATCH_APPLY_SCHEMA,
      transportMode: 'single-process-keep-alive',
      dryRun: options.dryRun,
      concurrency: options.concurrency,
      manifestSha256,
      checkpointPath: options.checkpointPath,
      status,
      counts,
      results: ordered,
    };
  };

  return ports.withCheckpointLock ? ports.withCheckpointLock(executeLocked) : executeLocked();
}
