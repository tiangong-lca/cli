import { resolveModelRuntime, modelRuntimeEnvironment, validateThreads } from './model-runtime.js';
import { spawnSync } from 'node:child_process';
import {
  closeSync,
  existsSync,
  fstatSync,
  mkdtempSync,
  openSync,
  readFileSync,
  readSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { prepareModel, type CalculationReference } from '../application/model-calculation.js';
import { isObject, object, text, type JsonObject } from '../application/dataset-types.js';
import { CommandInputError } from '../shared/command-result.js';
import { datasetReader } from './dataset-read.js';
import { resolveRequestFile } from './model-input.js';
import type { FetchLike } from '../lib/transport/http.js';

const KNOWN_ENGINE_CODES = new Set([
  'local_mode_conflict',
  'local_input_required',
  'local_output_required',
  'local_output_exists',
  'local_input_bytes_limit',
  'local_preflight_blocked',
  'local_static_cache_required',
  'local_jobs_invalid',
  'local_batch_manifest_invalid',
  'local_batch_schema_invalid',
  'local_batch_items_invalid',
  'local_batch_item_id_invalid',
  'local_batch_duplicate_id',
  'local_batch_duplicate_output',
  'local_batch_input_budget_exceeded',
  'local_batch_incomplete',
  'local_resource_setting_invalid',
  'local_timeout_invalid',
  'local_input_schema',
  'local_input_budget',
  'local_document_limit',
  'local_method_selection',
  'local_model_required',
  'local_duplicate_dataset',
  'local_duplicate_background',
  'local_unused_background',
  'local_background_incomplete',
  'local_background_result_mismatch',
  'local_background_reference',
  'local_background_duplicate_inventory',
  'local_nonfinite_inventory',
  'local_inventory_direction',
  'local_dataset_kind',
  'local_required_text',
  'study_unlinked_exchange',
  'study_exact_method_missing',
  'study_duplicate_method',
  'study_method_limit',
]);

export async function prepareModelInput(
  request: JsonObject,
  inputPath: string,
  env: NodeJS.ProcessEnv,
  fetchImpl: FetchLike,
) {
  const read = async (
    ref: CalculationReference | { type: 'model'; id: string; version: string },
  ) => {
    if (ref.version === 'latest')
      throw new CommandInputError(
        'EXACT_VERSION_REQUIRED',
        'Model preparation requires exact remote versions.',
      );
    const page = await datasetReader(env, fetchImpl)(ref.type, {
      id: ref.id,
      version: ref.version,
      limit: 1,
      offset: 0,
    });
    if (page.records.length !== 1)
      throw new CommandInputError(
        'CALCULATION_DEPENDENCY_MISSING',
        `Exact ${ref.type} ${ref.id}@${ref.version} not found or not visible.`,
        'not_found_or_not_visible',
      );
    return page.records[0]!.content;
  };
  return prepareModel(request, {
    read,
    async load(selection) {
      if (Object.keys(selection).length !== 1)
        throw new CommandInputError(
          'CALCULATION_SELECTION_INVALID',
          'Select exactly one content, file or explicit remote Model.',
        );
      if (selection.content !== undefined) return object(selection.content, 'content');
      if (selection.file !== undefined)
        return object(
          JSON.parse(readFileSync(resolveRequestFile(selection.file, inputPath), 'utf8')),
          'file content',
        );
      const remote = object(selection.remote, 'remote Model');
      return read({
        type: 'model',
        id: text(remote.id, 'remote.id'),
        version: text(remote.version, 'remote.version'),
      });
    },
  });
}

// Preserve only allowlisted codes and bounded port identities; never forward arbitrary stderr.
function calculationDiagnostic(stderr: string): { detail: string; inputError: boolean } {
  const code = /(?:^|\n)Error: ([a-z][a-z0-9_]{0,95})(?:\s|$)/u.exec(stderr)?.[1];
  const token = '[A-Za-z0-9_.-]{1,128}';
  const number = '-?[0-9](?:\\.[0-9]{1,17})?e[+-]?[0-9]{1,3}';
  const patterns = [
    `study_connection_direction_mismatch flow=${token} version=${token} supplier_instance=${token} supplier_exchange=${token} supplier_direction=(?:Input|Output) supplier_amount=${number} supplier_coefficient=${number} consumer_instance=${token} consumer_exchange=${token} consumer_direction=(?:Input|Output) consumer_amount=${number} consumer_coefficient=${number}`,
    `local_background_reference_missing instance=${token} reference=${token} matches=[0-9]{1,6}`,
    `local_background_reference_mismatch instance=${token} reference=${token} expected_flow=${token} expected_version=${token} expected_direction=(?:Input|Output) actual_flow=${token} actual_version=${token} actual_direction=(?:Input|Output)`,
    `study_ambiguous_or_missing_exchange_port instance=${token} flow=${token} version=${token} direction=(?:Input|Output) matches=[0-9]{1,6}`,
  ];
  const context = new RegExp(`(?:^|\\n)Error: (${patterns.join('|')})(?=\\r?\\n|$)`, 'u').exec(
    stderr,
  )?.[1];
  const safeCode = code && KNOWN_ENGINE_CODES.has(code) ? code : '';
  return { detail: context ?? safeCode, inputError: context !== undefined };
}

function validateRunLimits(
  timeout: unknown,
  maxBytes: unknown,
): { timeout: number; maxBytes: number } {
  if (
    !Number.isSafeInteger(timeout) ||
    Number(timeout) < 1 ||
    Number(timeout) > 2147483647 ||
    !Number.isSafeInteger(maxBytes) ||
    Number(maxBytes) < 1
  )
    throw new CommandInputError(
      'CALCULATION_RESOURCE_INVALID',
      'timeout-ms must be 1..2147483647; maxInputBytes must be a positive safe integer.',
    );
  return { timeout: Number(timeout), maxBytes: Number(maxBytes) };
}

export function canonicalOutputKey(
  outputDir: string,
  platform: NodeJS.Platform = process.platform,
): string {
  let cursor = path.resolve(outputDir);
  const tail: string[] = [];
  while (!existsSync(cursor)) {
    tail.push(path.basename(cursor));
    cursor = path.dirname(cursor);
  }
  const joined = path.join(realpathSync(cursor), ...tail.reverse());
  return ['darwin', 'win32'].includes(platform) ? joined.toLowerCase() : joined;
}

function pathsOverlap(a: string, b: string): boolean {
  const sep = path.sep;
  return a === b || a.startsWith(`${b}${sep}`) || b.startsWith(`${a}${sep}`);
}

function readBoundedScenarioFile(filePath: string, limit: number, id: string): string {
  let fd: number | undefined;
  try {
    fd = openSync(filePath, 'r');
    const stat = fstatSync(fd);
    if (!stat.isFile())
      throw new CommandInputError(
        'CALCULATION_INPUT_INVALID',
        `Batch item ${id} input must be a regular file.`,
      );
    const buf = Buffer.alloc(limit + 1);
    let offset = 0;
    while (offset < buf.length) {
      const read = readSync(fd, buf, offset, buf.length - offset, null);
      if (read === 0) break;
      offset += read;
    }
    if (offset > limit)
      throw new CommandInputError(
        'CALCULATION_INPUT_LIMIT',
        `Batch item ${id} exceeds maxInputBytes.`,
      );
    return buf.subarray(0, offset).toString('utf8');
  } catch (error) {
    if (error instanceof CommandInputError) throw error;
    throw new CommandInputError(
      'CALCULATION_INPUT_INVALID',
      `Batch item ${id} input file could not be read.`,
    );
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

function verifyRunArtifacts(output: string): {
  summary: JsonObject;
  artifacts: Array<{ purpose: string; path: string; bytes: number }>;
  files: Record<string, string>;
} {
  let summary: JsonObject;
  try {
    summary = object(
      JSON.parse(readFileSync(path.join(output, 'summary.json'), 'utf8')),
      'calculation summary',
    );
  } catch {
    throw new CommandInputError(
      'CALCULATION_OUTPUT_INCOMPLETE',
      `Engine did not deliver a complete run in ${output}. Inspect existing files before starting a new calculation.`,
      'precondition',
    );
  }
  const names = ['input', 'prepared', 'result', 'summary'] as const;
  if (
    summary.status !== 'completed' ||
    summary.profile !== 'lca.model-local.v1' ||
    !names.every((name) => {
      try {
        return statSync(path.join(output, `${name}.json`)).isFile();
      } catch {
        return false;
      }
    })
  )
    throw new CommandInputError(
      'CALCULATION_OUTPUT_INCOMPLETE',
      `Engine did not deliver a complete run in ${output}. Inspect existing files before starting a new calculation.`,
      'precondition',
    );
  return {
    summary,
    artifacts: names.map((name) => ({
      purpose: name,
      path: path.join(output, `${name}.json`),
      bytes: statSync(path.join(output, `${name}.json`)).size,
    })),
    files: Object.fromEntries(names.map((name) => [name, path.join(output, `${name}.json`)])),
  };
}

function calculateBatchLocalModels(
  request: JsonObject,
  env: NodeJS.ProcessEnv,
  execute: typeof spawnSync,
): JsonObject {
  const manifest = object(request.batch, 'batch manifest');
  if (
    manifest.schemaVersion !== 'lca.model-batch-input.v1' ||
    !Array.isArray(manifest.items) ||
    manifest.items.length === 0 ||
    manifest.items.length > 1024
  )
    throw new CommandInputError(
      'CALCULATION_INPUT_INVALID',
      'Batch manifest must use schemaVersion lca.model-batch-input.v1 with 1..1024 items.',
    );
  const { engine, staticCache: cache } = resolveModelRuntime(request, env);
  const jobs = validateThreads(request.jobs, '--jobs') ?? 1;
  const threads = validateThreads(request.threads) ?? 1;
  const { timeout } = validateRunLimits(request.timeoutMs ?? 120000, 1);
  const baseDir =
    typeof request.batchPath === 'string' && request.batchPath !== '-'
      ? path.dirname(path.resolve(request.batchPath))
      : process.cwd();
  const seenIds = new Set<string>();
  const outputKeys: string[] = [];
  const preparedItems: Array<{
    id: string;
    bytes: string;
    outputDir: string;
    maxInputBytes: number;
  }> = [];
  const maxBatchRead = 8 * 1024 * 1024;
  for (const rawItem of manifest.items) {
    const entry = object(rawItem, 'batch item');
    const id = text(entry.id, 'batch item id');
    if (id.length > 128 || seenIds.has(id))
      throw new CommandInputError(
        'CALCULATION_INPUT_INVALID',
        `Batch item id must be unique and at most 128 characters: ${id.slice(0, 64)}.`,
      );
    seenIds.add(id);
    const inputFile = path.resolve(baseDir, text(entry.file, `batch item ${id} file`));
    const outputDir = path.resolve(baseDir, text(entry.outputDir, `batch item ${id} outputDir`));
    const outputKey = canonicalOutputKey(outputDir);
    if (outputKeys.some((existing) => pathsOverlap(existing, outputKey)))
      throw new CommandInputError(
        'CALCULATION_OUTPUT_EXISTS',
        `Duplicate or nested output directory in batch manifest: ${outputDir}.`,
        'conflict',
      );
    if (existsSync(outputDir))
      throw new CommandInputError(
        'CALCULATION_OUTPUT_EXISTS',
        `Choose a new output directory for each calculation (${outputDir} already exists).`,
        'conflict',
      );
    outputKeys.push(outputKey);
    const itemLimit =
      entry.maxInputBytes === undefined
        ? maxBatchRead
        : validateRunLimits(timeout, entry.maxInputBytes).maxBytes;
    const rawContent = readBoundedScenarioFile(inputFile, Math.min(itemLimit, maxBatchRead), id);
    let parsed: JsonObject;
    try {
      parsed = object(JSON.parse(rawContent), `batch item ${id} input`);
    } catch {
      throw new CommandInputError(
        'CALCULATION_INPUT_INVALID',
        `Batch item ${id} input must contain valid JSON object.`,
      );
    }
    if (parsed.schemaVersion !== 'lca.model-input.v1')
      throw new CommandInputError(
        'CALCULATION_INPUT_INVALID',
        `Batch item ${id} must use schemaVersion lca.model-input.v1.`,
      );
    const limits = parsed.limits === undefined ? {} : object(parsed.limits, 'limits');
    const { maxBytes } = validateRunLimits(
      timeout,
      entry.maxInputBytes ?? limits.maxInputBytes ?? 4 * 1024 * 1024,
    );
    if (Buffer.byteLength(rawContent) > maxBytes)
      throw new CommandInputError(
        'CALCULATION_INPUT_LIMIT',
        `Batch item ${id} exceeds maxInputBytes.`,
      );
    preparedItems.push({ id, bytes: rawContent, outputDir, maxInputBytes: maxBytes });
  }
  const runtimeEnv = modelRuntimeEnvironment(env, threads);
  const probe = execute(engine, ['--describe'], {
    encoding: 'utf8',
    shell: false,
    timeout: Math.min(timeout, 15000),
    killSignal: 'SIGKILL',
    maxBuffer: 1024 * 1024,
    env: runtimeEnv,
  });
  if (probe.error || probe.status !== 0)
    throw new CommandInputError(
      'MODEL_RUNTIME_CHECK_FAILED',
      'Local engine capability probe failed. Check the executable and its native dependencies.',
      'environment',
    );
  let supportsBatch = false;
  try {
    const description = object(JSON.parse(probe.stdout), 'engine description');
    const caps = description.capabilities;
    supportsBatch =
      typeof caps === 'object' &&
      caps !== null &&
      !Array.isArray(caps) &&
      (caps as JsonObject).batch === true;
  } catch {
    throw new CommandInputError(
      'MODEL_RUNTIME_CHECK_FAILED',
      'Local engine returned an invalid capability description.',
      'environment',
    );
  }
  if (!supportsBatch)
    throw new CommandInputError(
      'MODEL_RUNTIME_BATCH_UNSUPPORTED',
      'Selected local engine does not support batch calculation. Upgrade the local Model runtime package.',
      'environment',
    );
  const staging = mkdtempSync(path.join(os.tmpdir(), 'tiangong-model-batch-'));
  try {
    const stagedItems = preparedItems.map((item, index) => {
      const snapshotPath = path.join(staging, `input-${index}.json`);
      writeFileSync(snapshotPath, item.bytes, { mode: 0o600 });
      return {
        id: item.id,
        input: snapshotPath,
        outputDir: item.outputDir,
        maxInputBytes: item.maxInputBytes,
      };
    });
    const manifestFile = path.join(staging, 'batch-manifest.json');
    writeFileSync(
      manifestFile,
      JSON.stringify({ schemaVersion: 'lca.model-batch-input.v1', items: stagedItems }),
      { mode: 0o600 },
    );
    const execution = execute(
      engine,
      ['--batch', manifestFile, '--static-cache', cache, '--jobs', String(jobs)],
      {
        encoding: 'utf8',
        shell: false,
        timeout,
        killSignal: 'SIGKILL',
        maxBuffer: 16 * 1024 * 1024,
        env: runtimeEnv,
      },
    );
    let report: JsonObject | undefined;
    try {
      report = object(JSON.parse(execution.stdout), 'batch report');
    } catch {
      report = undefined;
    }
    if (!report || !Array.isArray(report.items) || report.items.length !== stagedItems.length) {
      const diagnostic = calculationDiagnostic(execution.stderr);
      const suffix = diagnostic.detail ? ` (${diagnostic.detail})` : '';
      throw new CommandInputError(
        execution.error || execution.status !== 0
          ? 'CALCULATION_EXECUTION_FAILED'
          : 'CALCULATION_OUTPUT_INCOMPLETE',
        `Local batch calculation did not complete${suffix}. Inspect scenario outputs and engine diagnostics; no retry was attempted.`,
        'precondition',
      );
    }
    const expectedById = new Map(stagedItems.map((item) => [item.id, item.outputDir]));
    const seenResultIds = new Set<string>();
    const artifacts: Array<{ purpose: string; path: string; bytes: number }> = [];
    let completedCount = 0;
    let failedCount = 0;
    const sanitizedItems: JsonObject[] = [];
    for (const rawResult of report.items) {
      const item = object(rawResult, 'batch result item');
      const id = text(item.id, 'batch result id');
      const expectedOutput = expectedById.get(id);
      const output = path.resolve(text(item.outputDirectory, 'outputDirectory'));
      if (!expectedOutput || seenResultIds.has(id) || output !== expectedOutput)
        throw new CommandInputError(
          'CALCULATION_OUTPUT_INCOMPLETE',
          `Engine batch report contained an unexpected or duplicate item (${id.slice(0, 64)}).`,
          'precondition',
        );
      seenResultIds.add(id);
      if (item.status === 'completed') {
        const verified = verifyRunArtifacts(output);
        completedCount += 1;
        artifacts.push(...verified.artifacts);
        sanitizedItems.push({
          id,
          status: 'completed',
          outputDirectory: output,
          summary: verified.summary,
        });
      } else {
        failedCount += 1;
        const rawErr = typeof item.error === 'string' ? item.error : '';
        const errCode = KNOWN_ENGINE_CODES.has(rawErr.split(':')[0]!.trim())
          ? rawErr.split(':')[0]!.trim()
          : 'scenario_failed';
        sanitizedItems.push({
          id,
          status: 'failed',
          outputDirectory: output,
          error: errCode,
        });
      }
    }
    const countsMatch =
      report.totalCount === stagedItems.length &&
      report.completedCount === completedCount &&
      report.failedCount === failedCount &&
      report.profile === 'lca.model-local.v1';
    if (!countsMatch)
      throw new CommandInputError(
        'CALCULATION_OUTPUT_INCOMPLETE',
        'Engine batch report counters or profile did not match verified scenario results.',
        'precondition',
      );
    const partialFailure = execution.error || execution.status !== 0 || failedCount > 0;
    return {
      ...report,
      status: partialFailure ? 'failed' : 'completed',
      partialFailure,
      execution: 'local',
      mode: 'batch',
      timeoutMs: timeout,
      jobs,
      threads,
      items: sanitizedItems,
      artifacts,
    };
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

export function calculateLocalModel(
  request: JsonObject,
  env: NodeJS.ProcessEnv,
  execute: typeof spawnSync = spawnSync,
): JsonObject {
  if (request.batch !== undefined) return calculateBatchLocalModels(request, env, execute);
  const input = object(request.content, 'calculation input');
  if (input.schemaVersion !== 'lca.model-input.v1')
    throw new CommandInputError(
      'CALCULATION_INPUT_INVALID',
      'Use dataset model prepare to assemble a complete local input.',
    );
  const { engine, staticCache: cache } = resolveModelRuntime(request, env);
  const output = path.resolve(text(request.outputDir, '--output-dir'));
  if (existsSync(output))
    throw new CommandInputError(
      'CALCULATION_OUTPUT_EXISTS',
      'Choose a new output directory for each calculation. Existing results are never replaced.',
      'conflict',
    );
  const limits = input.limits === undefined ? {} : object(input.limits, 'limits');
  const threads = validateThreads(request.threads) ?? 1;
  const { timeout, maxBytes } = validateRunLimits(
    request.timeoutMs ?? 120000,
    limits.maxInputBytes ?? 4 * 1024 * 1024,
  );
  const bytes = JSON.stringify(input);
  if (Buffer.byteLength(bytes) > maxBytes)
    throw new CommandInputError(
      'CALCULATION_INPUT_LIMIT',
      'Input exceeds maxInputBytes. Increase the explicit resource budget if appropriate.',
    );
  const staging = mkdtempSync(path.join(os.tmpdir(), 'tiangong-model-'));
  try {
    const file = path.join(staging, 'input.json');
    writeFileSync(file, bytes, { mode: 0o600 });
    const execution = execute(
      engine,
      [
        '--input',
        file,
        '--static-cache',
        cache,
        '--output-dir',
        output,
        '--max-input-bytes',
        String(maxBytes),
      ],
      {
        encoding: 'utf8',
        shell: false,
        timeout,
        killSignal: 'SIGKILL',
        maxBuffer: 1024 * 1024,
        env: modelRuntimeEnvironment(env, threads),
      },
    );
    if (execution.error || execution.status !== 0) {
      const diagnostic = calculationDiagnostic(execution.stderr);
      throw new CommandInputError(
        'CALCULATION_EXECUTION_FAILED',
        `Local calculation did not complete${diagnostic.detail ? ` (${diagnostic.detail})` : ''}. ${diagnostic.inputError ? 'Inspect the named Process reference and connection ports: Flow/version, direction, signed amounts and units. Nonzero connected coefficients must be opposite (Input=-amount, Output=amount). Preserve original signs and the published background quantity; correct the input and use a new Run.' : 'Inspect the engine installation, input and resource limits.'} Retain any files in ${output}; no retry was attempted.`,
        'precondition',
      );
    }
    const verified = verifyRunArtifacts(output);
    return {
      ...verified.summary,
      execution: 'local',
      outputDirectory: output,
      timeoutMs: timeout,
      threads,
      artifacts: verified.artifacts,
      files: verified.files,
    };
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

export function preflightLocalModel(
  request: JsonObject,
  env: NodeJS.ProcessEnv,
  execute: typeof spawnSync = spawnSync,
): JsonObject {
  const inputPath = path.resolve(text(request.inputPath, '--input'));
  if (!existsSync(inputPath) || !statSync(inputPath).isFile())
    throw new CommandInputError(
      'CALCULATION_INPUT_INVALID',
      `Preflight input file not found or not a regular file: ${inputPath}.`,
    );
  const { engine, staticCache: cache } = resolveModelRuntime(request, env);
  const { timeout, maxBytes } = validateRunLimits(
    request.timeoutMs ?? 120000,
    request.maxInputBytes ?? 4 * 1024 * 1024,
  );
  const execution = execute(
    engine,
    [
      '--preflight',
      '--input',
      inputPath,
      '--static-cache',
      cache,
      '--max-input-bytes',
      String(maxBytes),
    ],
    {
      encoding: 'utf8',
      shell: false,
      timeout,
      killSignal: 'SIGKILL',
      maxBuffer: 4 * 1024 * 1024,
      env: modelRuntimeEnvironment(env),
    },
  );
  let payload: JsonObject | undefined;
  if (!execution.error) {
    try {
      payload = object(JSON.parse(execution.stdout), 'preflight report');
    } catch {
      payload = undefined;
    }
  }
  const isReady =
    payload !== undefined &&
    execution.status === 0 &&
    payload.status === 'ready' &&
    isObject(payload.report) &&
    Array.isArray(payload.blockers);
  const isBlocked =
    payload !== undefined && payload.status === 'blocked' && Array.isArray(payload.blockers);
  if (!isReady && !isBlocked) {
    const diagnostic = calculationDiagnostic(execution.stderr);
    const suffix = diagnostic.detail ? ` (${diagnostic.detail})` : '';
    throw new CommandInputError(
      'CALCULATION_PREFLIGHT_FAILED',
      `Local Model preflight did not complete${suffix}. Inspect the engine installation, input and resource limits.`,
      'precondition',
    );
  }
  return {
    ...payload,
    execution: 'local',
    inputPath,
    timeoutMs: timeout,
    maxInputBytes: maxBytes,
    runDirectoryCreated: false,
  };
}
