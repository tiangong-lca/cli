import { randomUUID } from 'node:crypto';
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';
import {
  DATASET_BATCH_CHECKPOINT_SCHEMA,
  type BatchCheckpointEntry,
  type BatchManifestRawOperation,
  type DatasetBatchApplyPorts,
} from '../application/dataset-batch-apply.js';
import { datasetKinds, datasetTables, isObject } from '../application/dataset-types.js';
import { ServiceRejectedError, serviceRejection } from '../application/service-rejection.js';
import {
  createDatasetRecord,
  deleteDatasetRecord,
  resolveDatasetCommandTransport,
  saveDraftDatasetRecord,
  type DatasetCommandTransport,
} from '../lib/dataset/command.js';
import { datasetIdentity } from '../lib/dataset/local.js';
import { HttpResponseError, type FetchLike } from '../lib/transport/http.js';
import { CommandInputError } from '../shared/command-result.js';
import { CliError } from '../shared/errors.js';
import { datasetReader } from './dataset-read.js';
import { writeModelDraft } from './model-write.js';

export type LoadedBatchManifest = {
  manifestPath: string;
  manifestDir: string;
  operations: BatchManifestRawOperation[];
  concurrency?: number;
  verifyReadback?: boolean;
};

export function loadBatchManifest(manifestPath: string): LoadedBatchManifest {
  const resolved = path.resolve(manifestPath);
  if (!existsSync(resolved)) {
    throw new CommandInputError('INPUT_NOT_FOUND', `Batch manifest not found: ${resolved}`);
  }
  const rawText = readFileSync(resolved, 'utf8');
  const manifestDir = path.dirname(resolved);
  if (resolved.toLowerCase().endsWith('.jsonl')) {
    const operations = rawText
      .split(/\r?\n/u)
      .map((line) => line.trim())
      .filter(Boolean)
      .map((line, index) => {
        let parsed: unknown;
        try {
          parsed = JSON.parse(line);
        } catch {
          throw new CommandInputError(
            'BATCH_MANIFEST_INVALID',
            `Invalid JSONL at line ${index + 1} in manifest.`,
          );
        }
        return parsed as BatchManifestRawOperation;
      });
    return { manifestPath: resolved, manifestDir, operations };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    throw new CommandInputError('BATCH_MANIFEST_INVALID', 'Batch manifest is not valid JSON.');
  }
  if (Array.isArray(parsed)) {
    return {
      manifestPath: resolved,
      manifestDir,
      operations: parsed as BatchManifestRawOperation[],
    };
  }
  if (isObject(parsed)) {
    const list = Array.isArray(parsed.operations)
      ? parsed.operations
      : Array.isArray(parsed.items)
        ? parsed.items
        : null;
    if (!list) {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        'Batch manifest object must contain an operations (or items) array.',
      );
    }
    if (parsed.concurrency !== undefined && !Number.isInteger(parsed.concurrency)) {
      throw new CommandInputError(
        'BATCH_CONCURRENCY_INVALID',
        'Manifest concurrency must be an integer between 1 and 8.',
      );
    }
    if (parsed.verifyReadback !== undefined && typeof parsed.verifyReadback !== 'boolean') {
      throw new CommandInputError(
        'BATCH_MANIFEST_INVALID',
        'Manifest verifyReadback must be boolean.',
      );
    }
    return {
      manifestPath: resolved,
      manifestDir,
      operations: list as BatchManifestRawOperation[],
      ...(typeof parsed.concurrency === 'number' ? { concurrency: parsed.concurrency } : {}),
      ...(typeof parsed.verifyReadback === 'boolean'
        ? { verifyReadback: parsed.verifyReadback }
        : {}),
    };
  }
  throw new CommandInputError(
    'BATCH_MANIFEST_INVALID',
    'Batch manifest must be a JSON object, JSON array, or JSONL file.',
  );
}

function isCheckpointEntry(value: unknown): value is BatchCheckpointEntry {
  return (
    isObject(value) &&
    typeof value.operationId === 'string' &&
    typeof value.operationSha256 === 'string' &&
    typeof value.type === 'string' &&
    typeof value.operation === 'string' &&
    typeof value.id === 'string' &&
    typeof value.version === 'string' &&
    typeof value.status === 'string' &&
    typeof value.updatedAt === 'string'
  );
}

function readCheckpointFile(checkpointPath: string): Map<string, BatchCheckpointEntry> {
  const entries = new Map<string, BatchCheckpointEntry>();
  if (!existsSync(checkpointPath)) return entries;
  const raw = readFileSync(checkpointPath, 'utf8').trim();
  if (!raw) return entries;

  if (checkpointPath.toLowerCase().endsWith('.jsonl')) {
    for (const [index, line] of raw.split(/\r?\n/u).entries()) {
      let parsed: unknown;
      try {
        parsed = JSON.parse(line);
      } catch {
        throw new CommandInputError(
          'BATCH_CHECKPOINT_INVALID',
          `Invalid JSONL checkpoint at line ${index + 1}.`,
        );
      }
      if (!isCheckpointEntry(parsed)) {
        throw new CommandInputError(
          'BATCH_CHECKPOINT_INVALID',
          `Malformed checkpoint entry at line ${index + 1}.`,
        );
      }
      entries.set(parsed.operationId, parsed);
    }
    return entries;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new CommandInputError('BATCH_CHECKPOINT_INVALID', 'Checkpoint file is not valid JSON.');
  }
  if (!isObject(parsed) || !isObject(parsed.entries)) {
    throw new CommandInputError(
      'BATCH_CHECKPOINT_INVALID',
      'JSON checkpoint file must contain an entries object.',
    );
  }
  for (const entry of Object.values(parsed.entries)) {
    if (!isCheckpointEntry(entry)) {
      throw new CommandInputError(
        'BATCH_CHECKPOINT_INVALID',
        'JSON checkpoint file contains a malformed entry.',
      );
    }
    entries.set(entry.operationId, entry);
  }
  return entries;
}

function writeJsonCheckpointAtomic(
  checkpointPath: string,
  entries: Map<string, BatchCheckpointEntry>,
): void {
  mkdirSync(path.dirname(checkpointPath), { recursive: true, mode: 0o700 });
  const tempPath = `${checkpointPath}.${process.pid}.${randomUUID()}.tmp`;
  const payload = {
    schemaVersion: DATASET_BATCH_CHECKPOINT_SCHEMA,
    entries: Object.fromEntries(entries.entries()),
  };
  try {
    writeFileSync(tempPath, `${JSON.stringify(payload, null, 2)}\n`, {
      encoding: 'utf8',
      flag: 'wx',
      mode: 0o600,
    });
    renameSync(tempPath, checkpointPath);
    if (process.platform !== 'win32') chmodSync(checkpointPath, 0o600);
  } catch (error) {
    rmSync(tempPath, { force: true });
    throw error;
  }
}

export function createDatasetBatchApplyPorts(options: {
  manifestDir: string;
  checkpointPath: string | null;
  env: NodeJS.ProcessEnv;
  fetchImpl: FetchLike;
}): DatasetBatchApplyPorts {
  const resolvedCheckpoint = options.checkpointPath ? path.resolve(options.checkpointPath) : null;
  const isJsonlCheckpoint = resolvedCheckpoint?.toLowerCase().endsWith('.jsonl') ?? false;
  const read = datasetReader(options.env, options.fetchImpl);
  let transport: DatasetCommandTransport | null = null;
  const checkpointState = new Map<string, BatchCheckpointEntry>();

  return {
    loadContentFile: (filePath) => {
      const resolved = path.isAbsolute(filePath)
        ? filePath
        : path.resolve(options.manifestDir, filePath);
      if (!existsSync(resolved)) {
        throw new CommandInputError('INPUT_NOT_FOUND', `Dataset input file not found: ${resolved}`);
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(readFileSync(resolved, 'utf8'));
      } catch {
        throw new CommandInputError(
          'INPUT_INVALID_JSON',
          `Dataset input file is not valid JSON: ${resolved}`,
        );
      }
      if (!isObject(parsed)) {
        throw new CommandInputError(
          'OBJECT_REQUIRED',
          `Dataset input file must contain a JSON object: ${resolved}`,
        );
      }
      return parsed;
    },
    contentIdentity: (content, type) => datasetIdentity({}, content, datasetKinds[type]),
    loadCheckpoint: () => {
      checkpointState.clear();
      if (!resolvedCheckpoint) return new Map();
      const loaded = readCheckpointFile(resolvedCheckpoint);
      for (const [key, value] of loaded.entries()) checkpointState.set(key, value);
      return new Map(loaded);
    },
    recordCheckpoint: (entry) => {
      if (!resolvedCheckpoint) return;
      checkpointState.set(entry.operationId, entry);
      if (isJsonlCheckpoint) {
        mkdirSync(path.dirname(resolvedCheckpoint), { recursive: true, mode: 0o700 });
        appendFileSync(resolvedCheckpoint, `${JSON.stringify(entry)}\n`, {
          encoding: 'utf8',
          mode: 0o600,
        });
        if (process.platform !== 'win32') chmodSync(resolvedCheckpoint, 0o600);
      } else {
        writeJsonCheckpointAtomic(resolvedCheckpoint, checkpointState);
      }
    },
    prepareTransport: async () => {
      transport = await resolveDatasetCommandTransport({
        env: options.env,
        fetchImpl: options.fetchImpl,
        timeoutMs: 10_000,
      });
    },
    dispatch: async (op, beforeDispatch) => {
      const activeTransport = transport!;
      try {
        if (op.operation === 'delete') {
          await deleteDatasetRecord({
            transport: activeTransport,
            table: datasetTables[op.type],
            id: op.id,
            version: op.version,
            beforeDispatch,
          });
          return;
        }
        if (op.type === 'model') {
          await writeModelDraft(
            activeTransport,
            op.id,
            op.version,
            op.content!,
            beforeDispatch,
            op.operation,
          );
          return;
        }
        if (op.operation === 'create') {
          await createDatasetRecord({
            transport: activeTransport,
            table: datasetTables[op.type],
            id: op.id,
            payload: op.content!,
            extraData: op.extraData,
            beforeDispatch,
          });
          return;
        }
        await saveDraftDatasetRecord({
          transport: activeTransport,
          table: datasetTables[op.type],
          id: op.id,
          version: op.version,
          payload: op.content!,
          expectedJsonOrdered: op.expectedJsonOrdered!,
          extraData: op.extraData,
          beforeDispatch,
        });
      } catch (error) {
        const receipt =
          error instanceof HttpResponseError
            ? serviceRejection(error.payload, error.status)
            : error instanceof CliError
              ? serviceRejection(error.details)
              : null;
        if (receipt) throw new ServiceRejectedError(receipt);
        throw error;
      }
    },
    readExact: async (type, id, version) =>
      (await read(type, { id, version, limit: 1, offset: 0 })).records[0] ?? null,
    now: () => new Date().toISOString(),
  };
}
