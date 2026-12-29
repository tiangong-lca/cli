import path from 'node:path';
import { parseArgs } from 'node:util';
import {
  executeDatasetBatchApply,
  type BatchApplyReport,
  type DatasetBatchApplyPorts,
  type ExecuteDatasetBatchApplyOptions,
} from '../application/dataset-batch-apply.js';
import { text } from '../application/dataset-types.js';
import { commandFailure } from '../shared/command-errors.js';
import { assertSeparateCommandFiles, writeCommandOutput } from '../shared/command-files.js';
import { attachReplyTemplate, renderResult } from '../shared/command-presentation.js';
import { CommandInputError, result, type CommandIO } from '../shared/command-result.js';
import { renderCommandHelp } from './help-text.js';

export type DatasetBatchApplyRunner = (input: {
  manifestPath: string;
  concurrency?: number;
  checkpointPath: string | null;
  dryRun: boolean;
  readback: boolean;
}) => Promise<BatchApplyReport>;

const helpManifest = {
  schemaVersion: 1,
  command: 'dataset batch-apply',
  options: [
    'help',
    'json',
    'manifest',
    'concurrency',
    'checkpoint',
    'dry-run',
    'readback',
    'output',
    'force',
  ],
  defaults: { concurrency: 4, dryRun: false, readback: false },
  request: {
    manifest:
      'JSON object {operations: [...]}, JSON array, or JSONL of {type, operation: create|save|delete, input|content, id?, version?, expectedJsonOrdered|expectedJsonOrderedPath?, verifyReadback?}',
  },
  effects:
    'Executes create/save/delete operations in a single keep-alive Node process with resumable checkpointing, mandatory server CAS (expectedJsonOrdered) for save, and optional exact readback. --dry-run performs zero writes.',
  limitations: [
    'Concurrency is bounded to 1..8 and operations sharing the same (type, id, version) serialize automatically.',
    'Already-succeeded checkpoint entries are skipped on resume; unknown/dispatched checkpoint entries are blocked rather than blindly replayed.',
    'Content-bound identity verdict admission (identityPreflight, identityVerdict, --require-identity-verdict) is not supported in dataset batch-apply; use dataset flow|process create for verdict-governed new drafts.',
    'Model delete is unsupported.',
  ],
  errors: {
    0: 'all operations completed or previewed',
    1: 'one or more operations failed, were rejected, or have unknown outcome',
    2: 'invalid options, manifest, or checkpoint conflict',
  },
  examples: [
    'tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json',
    'tiangong-lca dataset batch-apply --manifest ./manifest.jsonl --concurrency 4 --checkpoint ./checkpoint.jsonl --readback --json',
  ],
};

export function createBatchApplyRunner(
  loadManifest: (manifestPath: string) => {
    manifestDir: string;
    operations: ExecuteDatasetBatchApplyOptions['rawOperations'];
    concurrency?: number;
    verifyReadback?: boolean;
  },
  createPorts: (manifestDir: string, checkpointPath: string | null) => DatasetBatchApplyPorts,
): DatasetBatchApplyRunner {
  return async (input) => {
    const manifest = loadManifest(input.manifestPath);
    const concurrency = input.concurrency ?? manifest.concurrency ?? 4;
    const readback = input.readback || manifest.verifyReadback === true;
    const ports = createPorts(manifest.manifestDir, input.checkpointPath);
    return executeDatasetBatchApply(
      {
        rawOperations: manifest.operations,
        concurrency,
        dryRun: input.dryRun,
        readback,
        checkpointPath: input.checkpointPath,
      },
      ports,
    );
  };
}

export async function runDatasetBatchApplyCommand(
  args: string[],
  runner: DatasetBatchApplyRunner,
): Promise<CommandIO> {
  const json = args.includes('--json');
  const value = result('dataset batch-apply');
  try {
    let flags: Record<string, string | boolean | undefined>;
    try {
      const parsed = parseArgs({
        args,
        strict: true,
        allowPositionals: false,
        tokens: true,
        options: {
          help: { type: 'boolean', short: 'h' },
          json: { type: 'boolean' },
          manifest: { type: 'string' },
          concurrency: { type: 'string' },
          checkpoint: { type: 'string' },
          'dry-run': { type: 'boolean' },
          readback: { type: 'boolean' },
          output: { type: 'string' },
          force: { type: 'boolean' },
        },
      });
      const names = parsed.tokens
        .filter((token) => token.kind === 'option')
        .map((token) => token.name);
      if (new Set(names).size !== names.length) throw new Error('duplicate');
      flags = parsed.values;
    } catch {
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        'Unknown, duplicated or malformed batch-apply option. Inspect --help.',
      );
    }

    if (
      flags.help ||
      (!flags.manifest && args.every((arg) => ['--help', '-h', '--json'].includes(arg)))
    ) {
      return {
        exitCode: 0,
        stdout: json ? `${JSON.stringify(helpManifest)}\n` : renderCommandHelp(helpManifest),
        stderr: '',
      };
    }

    if (flags.force && !flags.output) {
      throw new CommandInputError('OUTPUT_REQUIRED', '--force requires --output.');
    }

    const manifestPath = text(flags.manifest, '--manifest');
    const checkpointPath =
      flags.checkpoint === undefined ? null : text(flags.checkpoint, '--checkpoint');
    let concurrency: number | undefined;
    if (flags.concurrency !== undefined) {
      const parsedConcurrency = Number(flags.concurrency);
      if (!Number.isInteger(parsedConcurrency) || parsedConcurrency < 1 || parsedConcurrency > 8) {
        throw new CommandInputError(
          'BATCH_CONCURRENCY_INVALID',
          '--concurrency must be an integer between 1 and 8.',
        );
      }
      concurrency = parsedConcurrency;
    }
    if (flags.output !== undefined) {
      const outputPath = text(flags.output, '--output');
      assertSeparateCommandFiles(outputPath, manifestPath);
      if (checkpointPath && path.resolve(outputPath) === path.resolve(checkpointPath)) {
        throw new CommandInputError(
          'OUTPUT_IS_INPUT',
          'Output must not replace the checkpoint file.',
        );
      }
    }

    const report = await runner({
      manifestPath,
      concurrency,
      checkpointPath,
      dryRun: flags['dry-run'] === true,
      readback: flags.readback === true,
    });

    value.status = report.status;
    value.outcome = report.dryRun ? 'batch_preview_completed' : `batch_apply_${report.status}`;
    value.summary = report.dryRun
      ? `Batch dry-run checked ${report.counts.total} operation(s): ${report.counts.wouldExecute} would execute, ${report.counts.skippedFromCheckpoint} skipped from checkpoint, ${report.counts.unknown} blocked.`
      : `Batch apply ${report.status}: ${report.counts.succeeded} succeeded, ${report.counts.skippedFromCheckpoint} skipped, ${report.counts.rejected} rejected, ${report.counts.failed} failed, ${report.counts.unknown} unknown.`;
    value.data = { batch: report };
    value.context = {
      effectiveInput: {
        manifestPath,
        concurrency: report.concurrency,
        dryRun: report.dryRun,
        readback: flags.readback === true,
        ...(checkpointPath ? { checkpointPath } : {}),
      },
      observation: { source: report.dryRun ? 'local' : 'remote', time: new Date().toISOString() },
    };
    value.completeness = {
      scope: 'dataset_batch_apply',
      transportMode: report.transportMode,
      dryRun: report.dryRun,
      truncated: false,
    };

    if (flags.output) {
      try {
        value.artifacts.push(
          writeCommandOutput(String(flags.output), report, flags.force === true, manifestPath),
        );
      } catch {
        if (value.status === 'completed') value.status = 'partial';
        value.warnings.push({
          code: 'OUTPUT_UNAVAILABLE',
          message:
            'Batch apply result preserved; output file could not be written. Do not replay committed mutations.',
        });
      }
    }

    attachReplyTemplate(
      value,
      value.status === 'unknown'
        ? 'outcome-unknown'
        : value.status === 'partial'
          ? 'partial-result'
          : value.status === 'failed'
            ? 'command-failed'
            : report.dryRun
              ? 'preview-result'
              : 'operation-completed',
    );
    return renderResult(value, json, value.status === 'completed' ? 0 : 1);
  } catch (error) {
    const failure = commandFailure(error, 'DATASET_BATCH_APPLY_FAILED');
    value.status = 'failed';
    value.outcome = failure.category === 'input' ? 'invalid_input' : failure.category;
    value.summary = failure.message;
    value.error = { category: failure.category, code: failure.code, message: failure.message };
    value.nextActions.push({
      description: 'Inspect the dataset batch-apply contract.',
      command: 'tiangong-lca dataset batch-apply --help --json',
    });
    attachReplyTemplate(value, 'command-failed');
    return renderResult(value, json, failure.exitCode);
  }
}
