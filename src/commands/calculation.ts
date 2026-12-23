import { existsSync, mkdirSync, rmSync } from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { result, CommandInputError, type CommandIO } from '../shared/command-result.js';
import { commandFailure } from '../shared/command-errors.js';
import { attachReplyTemplate, renderResult } from '../shared/command-presentation.js';
import { writeCommandOutput } from '../shared/command-files.js';
import { object, text, type JsonObject } from '../application/dataset-types.js';
import { shellArgument } from '../shared/command-continuation.js';
import { compareLocalCalculations } from '../application/local-calculation-analysis.js';

const resultKinds = {
  lcia: 'LCIA results',
  lci: 'life cycle inventory',
  activities: 'process quantities',
  contributions: 'process contributions',
};
const allResultKinds = ['activities', 'lci', 'lcia', 'contributions'] as const;

function parseResultKinds(raw: string): string[] {
  if (raw === 'all') return [...allResultKinds];
  const kinds = raw.split(',');
  if (
    kinds.some((item) => !Object.hasOwn(resultKinds, item)) ||
    new Set(kinds).size !== kinds.length
  )
    throw new CommandInputError(
      'CALCULATION_KIND_INVALID',
      '--kind must be all or unique comma-separated values from lcia, lci, activities, contributions.',
    );
  return kinds;
}

export async function runCalculationCommand(
  args: string[],
  read: (directory: string, kind: string) => JsonObject | Promise<JsonObject>,
): Promise<CommandIO> {
  const action = args[0] && !args[0].startsWith('-') ? args[0] : undefined;
  const value = result(`calculation${action ? ` ${action}` : ''}`);
  const json = args.includes('--json');
  try {
    if (action && !['get', 'result', 'compare'].includes(action))
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        'Select calculation get, result or compare.',
      );
    const parsed = parseArgs({
      args: args.slice(action ? 1 : 0),
      strict: true,
      allowPositionals: false,
      tokens: true,
      options: {
        help: { type: 'boolean', short: 'h' },
        json: { type: 'boolean' },
        dir: { type: 'string' },
        ...(action === 'result'
          ? { kind: { type: 'string' as const }, 'output-dir': { type: 'string' as const } }
          : {}),
        ...(action === 'compare' ? { scenario: { type: 'string' as const } } : {}),
        ...(action !== 'get' ? { output: { type: 'string' as const } } : {}),
      },
    });
    const names = parsed.tokens.filter((t) => t.kind === 'option').map((t) => t.name);
    if (new Set(names).size !== names.length)
      throw new CommandInputError('ARGUMENTS_INVALID', 'Repeated calculation option.');
    const flags = parsed.values;
    if (!action || flags.help) {
      const help = {
        command: value.operation,
        operations: ['get', 'result', 'compare'],
        options:
          action === 'get'
            ? ['--dir <run-directory>', '--json']
            : action === 'compare'
              ? [
                  '--dir <baseline-run>',
                  '--scenario <scenario-run>',
                  '--output <new-file>',
                  '--json',
                ]
              : [
                  '--dir <run-directory>',
                  '--kind lcia|lci|activities|contributions|all|<k1,k2,...>',
                  '--output <new-file>',
                  '--output-dir <new-directory>',
                  '--json',
                ],
        resultKinds,
        defaults: { kind: 'lcia', stdoutItemsPerKind: 20 },
        effects:
          'Read saved local Runs. Get reads the completion summary. Result reads one or multiple result kinds from a single verified load, or derives process contributions. Compare reads the actual impact results of two completed Runs with the same reference basis and methods. Use --output or --output-dir for complete large results. Multi-kind stdout caps each kind at 20 items.',
        examples: [
          'tiangong-lca calculation get --dir run-1 --json',
          'tiangong-lca calculation result --dir run-1 --kind contributions --output contributions.json --json',
          'tiangong-lca calculation result --dir run-1 --kind all --output-dir exports --json',
          'tiangong-lca calculation compare --dir run-1 --scenario run-2 --json',
        ],
      };
      return {
        exitCode: 0,
        stdout: json
          ? `${JSON.stringify(help)}\n`
          : `${help.examples.join('\n')}\n\n${help.effects}\n`,
        stderr: '',
      };
    }
    if (flags.output !== undefined && flags['output-dir'] !== undefined)
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        '--output and --output-dir are mutually exclusive.',
      );
    const outputFile = flags.output === undefined ? undefined : text(flags.output, '--output');
    const outputDirArg =
      flags['output-dir'] === undefined ? undefined : text(flags['output-dir'], '--output-dir');
    const dir = text(flags.dir, '--dir');
    const selectedKinds =
      action === 'result' ? parseResultKinds(text(flags.kind ?? 'lcia', '--kind')) : [];
    const multi = action === 'result' && selectedKinds.length > 1;
    let rawData: JsonObject;
    if (action === 'compare') {
      const scenario = text(flags.scenario, '--scenario');
      rawData = compareLocalCalculations(
        await read(dir, 'comparable-lcia'),
        await read(scenario, 'comparable-lcia'),
      );
      value.summary = 'Compared LCIA results from two saved calculations.';
    } else if (multi) {
      rawData = await read(dir, selectedKinds.join(','));
      value.summary = `Read ${selectedKinds.join(', ')} from the saved calculation.`;
    } else {
      const kind = action === 'get' ? 'summary' : selectedKinds[0]!;
      rawData = await read(dir, kind);
      const label =
        action === 'get' ? 'calculation status' : resultKinds[kind as keyof typeof resultKinds];
      value.summary = `Read ${label} from the saved calculation.`;
    }
    value.outcome = 'calculation_read';
    value.context = { execution: 'local', outputDirectory: rawData.outputDirectory };
    value.completeness = { scope: 'saved_run', truncated: false };
    if (outputDirArg !== undefined) {
      const outputDir = path.resolve(outputDirArg);
      if (existsSync(outputDir))
        throw new CommandInputError(
          'CALCULATION_OUTPUT_EXISTS',
          'Choose a new output directory for exported results. Existing files are never replaced.',
          'conflict',
        );
      mkdirSync(outputDir, { recursive: false, mode: 0o700 });
      try {
        if (multi) {
          const results = object(rawData.results, 'multi-kind results');
          const summarized: JsonObject = {};
          let total = 0;
          for (const kind of selectedKinds) {
            const entry = object(results[kind], kind);
            const items = entry.items as unknown[];
            total += items.length;
            value.artifacts.push(
              writeCommandOutput(path.join(outputDir, `${kind}.json`), entry, false),
            );
            summarized[kind] = { ...entry, items: undefined };
          }
          value.data = { ...rawData, results: summarized };
          value.completeness = {
            scope: 'saved_run',
            total,
            returned: 0,
            truncated: false,
            completeArtifact: true,
          };
        } else {
          const kind = selectedKinds[0]!;
          const items = rawData.items as unknown[];
          value.artifacts.push(
            writeCommandOutput(path.join(outputDir, `${kind}.json`), rawData, false),
          );
          value.data = { ...rawData, items: undefined };
          value.completeness = {
            scope: 'saved_run',
            total: items.length,
            returned: 0,
            truncated: false,
            completeArtifact: true,
          };
        }
      } catch (error) {
        rmSync(outputDir, { recursive: true, force: true });
        throw error;
      }
    } else if (multi) {
      const results = object(rawData.results, 'multi-kind results');
      if (outputFile !== undefined)
        value.artifacts.push(writeCommandOutput(outputFile, rawData, false));
      const summarized: JsonObject = {};
      let total = 0;
      let returned = 0;
      let truncated = false;
      for (const kind of selectedKinds) {
        const entry = object(results[kind], kind);
        const items = entry.items as unknown[];
        total += items.length;
        const entryTruncated = outputFile === undefined && items.length > 20;
        truncated ||= entryTruncated;
        returned += outputFile !== undefined ? 0 : Math.min(20, items.length);
        summarized[kind] = {
          ...entry,
          items: outputFile !== undefined ? undefined : items.slice(0, 20),
        };
      }
      value.data = { ...rawData, results: summarized };
      value.completeness = {
        scope: 'saved_run',
        total,
        returned,
        truncated,
        completeArtifact: outputFile !== undefined,
      };
    } else if (action !== 'get') {
      const items = rawData.items as unknown[];
      if (outputFile !== undefined)
        value.artifacts.push(writeCommandOutput(outputFile, rawData, false));
      if (outputFile !== undefined || items.length > 20) {
        value.data = {
          ...rawData,
          items: outputFile !== undefined ? undefined : items.slice(0, 20),
        };
        value.completeness = {
          scope: 'saved_run',
          total: items.length,
          returned: outputFile !== undefined ? 0 : Math.min(20, items.length),
          truncated: outputFile === undefined && items.length > 20,
          completeArtifact: outputFile !== undefined,
        };
      } else {
        value.data = rawData;
      }
    } else {
      value.data = rawData;
    }
    value.nextActions = [
      {
        description: 'Read the full inventory from this Run.',
        command: `tiangong-lca calculation result --dir ${shellArgument(dir)} --kind lci --output lci.json --json`,
      },
    ];
    attachReplyTemplate(value, 'query-result');
    return renderResult(value, json, 0);
  } catch (error) {
    value.artifacts = [];
    const f =
      error instanceof TypeError
        ? {
            code: 'ARGUMENTS_INVALID',
            category: 'input' as const,
            message: 'Invalid calculation arguments; inspect calculation --help.',
            exitCode: 2,
          }
        : commandFailure(error, 'CALCULATION_READ_FAILED');
    value.status = 'failed';
    value.summary = f.message;
    value.error = { code: f.code, category: f.category, message: f.message };
    attachReplyTemplate(value, 'command-failed');
    return renderResult(value, json, f.exitCode);
  }
}
