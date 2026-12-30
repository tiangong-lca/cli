import { text, type DatasetPorts, type JsonObject } from '../../application/dataset-types.js';
import { shellArgument } from '../../shared/command-continuation.js';
import { attachReplyTemplate, renderResult } from '../../shared/command-presentation.js';
import {
  CommandInputError,
  type CommandIO,
  type CommandResult,
} from '../../shared/command-result.js';

export type ModelActionResult =
  { early: CommandIO } | { early?: undefined; value: CommandResult; artifact: unknown };

export async function runDatasetModelAction(options: {
  action: 'prepare' | 'calculate' | 'preflight';
  values: Record<string, string | boolean | undefined>;
  local: CommandResult;
  json: boolean;
  ports: DatasetPorts;
  readInput: (file: string) => JsonObject | Promise<JsonObject>;
  offline: boolean;
}): Promise<ModelActionResult> {
  const { action, values, local, json, ports, readInput, offline } = options;
  const string = (name: string) =>
    values[name] === undefined ? undefined : text(values[name], `--${name}`);

  if (action === 'preflight') {
    const inputPath = text(values.input, '--input');
    const engine = string('engine');
    const staticCache = string('static-cache');
    const timeoutMs = string('timeout-ms');
    const requestPayload: JsonObject = {
      inputPath,
      engine,
      staticCache,
      ...(timeoutMs === undefined ? {} : { timeoutMs: Number(timeoutMs) }),
      ...(values['max-input-bytes'] === undefined
        ? {}
        : { maxInputBytes: Number(values['max-input-bytes']) }),
    };
    local.data = await ports.operations({
      type: 'model',
      action: 'preflight',
      inputPath,
      request: requestPayload,
    });
    const blocked = local.data.status === 'blocked';
    local.status = blocked ? 'failed' : 'completed';
    local.outcome = blocked ? 'preflight_blocked' : 'preflight_ready';
    local.summary = blocked
      ? 'Local Model preflight blocked; resolve reported blockers before calculation.'
      : 'Local Model preflight passed; no Run directory was created.';
    local.completeness = {
      scope: 'local_model_preflight',
      remoteMutation: false,
      runDirectoryCreated: false,
    };
    local.context.effectiveInput = {
      execution: 'local',
      inputPath,
      engine: local.data.engine,
      engineVersion: local.data.engineVersion,
    };
    if (blocked) {
      local.error = {
        code: 'CALCULATION_PREFLIGHT_BLOCKED',
        category: 'precondition',
        message: local.summary,
      };
      local.nextActions = [
        {
          description: 'Resolve the reported blockers and rerun preflight before calculation.',
        },
      ];
      attachReplyTemplate(local, 'command-failed');
      return { early: renderResult(local, json, 1) };
    }
    const nextCommandParts = [
      'tiangong-lca',
      ...(offline ? ['--offline'] : []),
      'dataset model calculate',
      `--file ${shellArgument(inputPath)}`,
      ...(engine === undefined ? [] : [`--engine ${shellArgument(engine)}`]),
      ...(staticCache === undefined ? [] : [`--static-cache ${shellArgument(staticCache)}`]),
      ...(timeoutMs === undefined ? [] : [`--timeout-ms ${shellArgument(timeoutMs)}`]),
      '--output-dir run-1',
      '--json',
    ];
    local.nextActions = [
      {
        description: 'Run local calculation when ready.',
        command: nextCommandParts.join(' '),
      },
    ];
    return { value: local, artifact: local.data };
  }

  let inputPath: string;
  let requestPayload: JsonObject;
  let isBatch = false;
  if (action === 'prepare') {
    inputPath = text(values.input, '--input');
    if (!values.output)
      throw new CommandInputError(
        'OUTPUT_REQUIRED',
        'prepare requires --output for the complete calculation input.',
      );
    requestPayload = await readInput(inputPath);
  } else {
    const hasFile = values.file !== undefined;
    const hasBatch = values.batch !== undefined;
    if (hasFile === hasBatch)
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        'Specify exactly one of --file or --batch for calculate.',
      );
    isBatch = hasBatch;
    if (isBatch) {
      if (values['output-dir'] !== undefined)
        throw new CommandInputError(
          'ARGUMENTS_INVALID',
          '--output-dir cannot be combined with --batch; declare outputDir on each batch item.',
        );
      inputPath = text(values.batch, '--batch');
      requestPayload = {
        batch: await readInput(inputPath),
        batchPath: inputPath,
        engine: string('engine'),
        staticCache: string('static-cache'),
        ...(values['timeout-ms'] === undefined ? {} : { timeoutMs: Number(values['timeout-ms']) }),
        ...(values.jobs === undefined ? {} : { jobs: Number(values.jobs) }),
        ...(values.threads === undefined ? {} : { threads: Number(values.threads) }),
      };
    } else {
      if (values.jobs !== undefined)
        throw new CommandInputError(
          'ARGUMENTS_INVALID',
          '--jobs applies only to --batch calculations.',
        );
      inputPath = text(values.file, '--file');
      requestPayload = {
        content: await readInput(inputPath),
        engine: string('engine'),
        staticCache: string('static-cache'),
        outputDir: text(values['output-dir'], '--output-dir'),
        ...(values['timeout-ms'] === undefined ? {} : { timeoutMs: Number(values['timeout-ms']) }),
        ...(values.threads === undefined ? {} : { threads: Number(values.threads) }),
      };
    }
  }
  local.data = await ports.operations({
    type: 'model',
    action,
    inputPath,
    request: requestPayload,
  });
  const artifact = local.data;
  const partialBatch = isBatch && local.data.partialFailure === true;
  local.status = partialBatch ? 'failed' : 'completed';
  local.outcome =
    action === 'prepare'
      ? 'calculation_input_prepared'
      : partialBatch
        ? 'calculation_partial_failure'
        : 'calculation_completed';
  local.summary =
    action === 'prepare'
      ? 'Calculation input assembled; numerical validation and calculation have not run.'
      : isBatch
        ? `Local batch calculation ${partialBatch ? 'partially failed' : 'completed'} (${String(local.data.completedCount)}/${String(local.data.totalCount)} scenarios).`
        : 'Local calculation completed; input, results and diagnostics saved in the new Run directory.';
  local.completeness = {
    scope: action === 'prepare' ? 'numerical_dependencies' : 'local_calculation',
    remoteMutation: false,
  };
  if (action === 'calculate') {
    local.context.effectiveInput = {
      execution: 'local',
      engine: local.data.engine,
      engineVersion: local.data.engineVersion,
      ...(isBatch ? { mode: 'batch' } : { outputDirectory: local.data.outputDirectory }),
    };
    local.artifacts.push(...(local.data.artifacts as CommandResult['artifacts']));
    delete local.data.artifacts;
    local.nextActions = isBatch
      ? [
          {
            description:
              'Read the saved results for each completed scenario directory with calculation result --kind all.',
          },
        ]
      : [
          {
            description:
              'Read the saved inventory and method results. Compare independent runs without changing the input snapshot.',
            command: `tiangong-lca calculation get --dir ${shellArgument(String(local.data.outputDirectory))} --json`,
          },
        ];
    if (partialBatch) {
      local.error = {
        code: 'CALCULATION_EXECUTION_FAILED',
        category: 'precondition',
        message: local.summary,
      };
      attachReplyTemplate(local, 'command-failed');
      return { early: renderResult(local, json, 1) };
    }
  } else
    local.nextActions = [
      {
        description:
          'Configure the local engine and LCIA factor cache, then calculate the prepared input.',
      },
    ];
  return { value: local, artifact };
}
