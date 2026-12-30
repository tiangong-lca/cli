import { parseArgs } from 'node:util';
import { text } from '../application/dataset-types.js';
import type { LibraryPorts } from '../adapters/library.js';
import { shellArgument } from '../shared/command-continuation.js';
import { commandFailure } from '../shared/command-errors.js';
import { attachReplyTemplate, renderResult } from '../shared/command-presentation.js';
import { CommandInputError, result, type CommandIO } from '../shared/command-result.js';
import { suggestionNextActions } from './command-suggestions.js';
import { renderCommandHelp } from './help-text.js';

export const libraryActions = [
  'import',
  'search',
  'inspect',
  'export-lci',
  'pull-tiangong',
] as const;

type LibraryAction = (typeof libraryActions)[number];

const ACTION_OPTIONS: Record<LibraryAction, string[]> = {
  import: ['input', 'library-dir', 'name', 'license', 'allow-export', 'from-format', 'tidas-bin'],
  search: ['library-dir', 'query', 'location', 'limit'],
  inspect: ['library-dir', 'process-id', 'version'],
  'export-lci': ['library-dir', 'process-id', 'version', 'output', 'force'],
  'pull-tiangong': ['output-dir', 'process-id', 'version', 'name'],
};

const BOOLEAN_OPTIONS = new Set(['help', 'json', 'allow-export', 'force']);

function helpManifest(action?: LibraryAction) {
  const examples: Record<LibraryAction, string> = {
    import:
      'tiangong-lca library import --input ./source.zip --library-dir ./lib --name my-lib --license CC-BY-4.0 --allow-export --json',
    search: 'tiangong-lca library search --library-dir ./lib --query electricity --limit 20 --json',
    inspect: 'tiangong-lca library inspect --library-dir ./lib --process-id <uuid> --json',
    'export-lci':
      'tiangong-lca library export-lci --library-dir ./lib --process-id <uuid> --output ./bg.json --json',
    'pull-tiangong':
      'tiangong-lca library pull-tiangong --output-dir ./lib --process-id <uuid> --json',
  };
  return {
    schemaVersion: 1,
    command: action ? `library ${action}` : 'library',
    implementedActions: [...libraryActions],
    options: action ? ['help', 'json', ...ACTION_OPTIONS[action]] : ['help', 'json'],
    effects:
      action === 'pull-tiangong'
        ? 'Reads explicit public TianGong Process snapshots (state 100) and indexes them into <output-dir>/library.sqlite. Fails closed under --offline.'
        : action === 'import'
          ? 'Converts external LCA sources via native tidas and indexes TIDAS processes into <library-dir>/library.sqlite and manifest.json.'
          : action === 'export-lci'
            ? 'Reads one indexed process from <library-dir>/library.sqlite and writes a complete schemaVersion: 1 LCI artifact for local model_calculate backgrounds; requires allowExport, LCI qualification (or no unexpanded technosphere exchanges), and complete resolved elementary flow types, finite amounts, and unit identities.'
            : 'Strictly offline local SQLite library query over <library-dir>/library.sqlite.',
    examples: action ? [examples[action]] : Object.values(examples),
  };
}

function parseLimit(raw: unknown): number {
  const limit = raw === undefined ? 20 : Number(raw);
  if (!Number.isInteger(limit) || limit < 1 || limit > 100) {
    throw new CommandInputError('LIMIT_INVALID', '--limit must be an integer from 1 to 100.');
  }
  return limit;
}

function parseProcessIds(raw: unknown): string[] {
  const entries = Array.isArray(raw) ? raw : [];
  const ids = entries
    .flatMap((entry) => String(entry).split(','))
    .map((entry) => entry.trim())
    .filter(Boolean);
  const unique = [...new Set(ids)];
  if (unique.length === 0) {
    throw new CommandInputError(
      'VALUE_REQUIRED',
      '--process-id must specify at least one non-empty process ID.',
    );
  }
  return unique;
}

export async function runLibraryCommand(args: string[], ports: LibraryPorts): Promise<CommandIO> {
  const rawAction = args[0];
  const group = !rawAction || rawAction.startsWith('-');
  const action = group ? undefined : rawAction;
  const json = args.includes('--json');
  const operation = `library${action ? ` ${action}` : ''}`;

  try {
    if (action && !libraryActions.includes(action as LibraryAction)) {
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        `Unknown library subcommand '${action}'. Inspect library --help --json.`,
      );
    }

    const typedAction = action as LibraryAction | undefined;
    const allowed = ['help', 'json', ...(typedAction ? ACTION_OPTIONS[typedAction] : [])];
    let values: Record<string, string | boolean | Array<string | boolean> | undefined>;
    try {
      const parsed = parseArgs({
        args: args.slice(group ? 0 : 1),
        strict: true,
        allowPositionals: false,
        tokens: true,
        options: Object.fromEntries(
          allowed.map((name) => [
            name,
            {
              type: BOOLEAN_OPTIONS.has(name) ? 'boolean' : 'string',
              ...(name === 'help' ? { short: 'h' } : {}),
              ...(typedAction === 'pull-tiangong' && name === 'process-id'
                ? { multiple: true }
                : {}),
            },
          ]),
        ),
      });
      const singleNames = parsed.tokens
        .filter((token) => token.kind === 'option')
        .map((token) => token.name)
        .filter((name) => !(typedAction === 'pull-tiangong' && name === 'process-id'));
      if (new Set(singleNames).size !== singleNames.length) throw new Error('duplicate');
      values = parsed.values;
    } catch {
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        'Unknown, repeated or malformed library option. Inspect library --help.',
      );
    }

    if (group || values.help) {
      const manifest = helpManifest(typedAction);
      return {
        exitCode: 0,
        stdout: json ? `${JSON.stringify(manifest)}\n` : renderCommandHelp(manifest),
        stderr: '',
      };
    }

    const optionalText = (name: string) =>
      values[name] === undefined ? undefined : text(values[name], `--${name}`);
    const value = result(operation);

    if (typedAction === 'import') {
      const inputPath = text(values.input, '--input');
      const libraryDir = text(values['library-dir'], '--library-dir');
      const imported = await ports.importLibrary({
        inputPath,
        libraryDir,
        name: optionalText('name'),
        license: optionalText('license'),
        allowExport: values['allow-export'] === true,
        fromFormat: optionalText('from-format'),
        tidasBin: optionalText('tidas-bin'),
      });
      value.outcome = 'library_imported';
      value.summary = `Indexed ${imported.library.processCount} process(es) and ${imported.library.exchangeCount} exchange(s) into local library '${imported.library.name}'.`;
      value.data = imported;
      value.context = { execution: 'local', libraryDir: imported.libraryDir };
      value.completeness = { scope: 'local_library_import', networkUsed: false };
      value.nextActions = [
        {
          description: 'Search indexed processes offline.',
          command: `tiangong-lca library search --library-dir ${shellArgument(imported.libraryDir)} --query electricity --json`,
        },
      ];
      attachReplyTemplate(value, 'operation-completed');
      return renderResult(value, json, 0);
    }

    if (typedAction === 'search') {
      const libraryDir = text(values['library-dir'], '--library-dir');
      const query = text(values.query, '--query');
      const location = optionalText('location');
      const limit = parseLimit(values.limit);
      const items = ports.searchLibrary({ libraryDir, query, location, limit });
      value.outcome = 'library_search_completed';
      value.summary = `Found ${items.length} local library process(es) matching '${query}'.`;
      value.data = { query, location: location ?? null, limit, count: items.length, items };
      value.context = { execution: 'local', libraryDir };
      value.completeness = {
        scope: 'local_library_sqlite',
        returned: items.length,
        networkUsed: false,
      };
      value.nextActions = [
        {
          description: 'Inspect one process and its full exchange list before linking.',
          command: `tiangong-lca library inspect --library-dir ${shellArgument(libraryDir)} --process-id <process-id> --json`,
        },
      ];
      attachReplyTemplate(value, 'query-result');
      return renderResult(value, json, 0);
    }

    if (typedAction === 'inspect') {
      const libraryDir = text(values['library-dir'], '--library-dir');
      const processId = text(values['process-id'], '--process-id');
      const version = optionalText('version');
      const inspected = ports.inspectLibrary({ libraryDir, processId, version });
      value.outcome = 'library_process_inspected';
      value.summary = `Inspected process ${inspected.process.processId}@${inspected.process.version} (${inspected.exchanges.length} exchange(s)).`;
      value.data = inspected;
      value.context = { execution: 'local', libraryDir };
      value.completeness = {
        scope: 'local_library_process',
        exchangeCount: inspected.exchanges.length,
        networkUsed: false,
      };
      value.nextActions = [
        {
          description: 'Export an LCI background artifact if library license allows export.',
          command: `tiangong-lca library export-lci --library-dir ${shellArgument(libraryDir)} --process-id ${shellArgument(inspected.process.processId)} --output background-lci.json --json`,
        },
      ];
      attachReplyTemplate(value, 'query-result');
      return renderResult(value, json, 0);
    }

    if (typedAction === 'export-lci') {
      const libraryDir = text(values['library-dir'], '--library-dir');
      const processId = text(values['process-id'], '--process-id');
      const version = optionalText('version');
      const outputPath = text(values.output, '--output');
      const exported = ports.exportLibraryLci({
        libraryDir,
        processId,
        version,
        outputPath,
        force: values.force === true,
      });
      value.outcome = 'library_lci_exported';
      value.summary = `Exported complete LCI artifact for ${exported.processId}@${exported.version} (${exported.nonzeroCount} nonzero inventory item(s)).`;
      value.data = {
        outputPath: exported.outputPath,
        processId: exported.processId,
        version: exported.version,
        libraryId: exported.libraryId,
        license: exported.license,
        referenceFlowId: exported.referenceFlowId,
        referenceAmount: exported.referenceAmount,
        referenceUnit: exported.referenceUnit,
        nonzeroCount: exported.nonzeroCount,
        skippedNonElementaryCount: exported.skippedNonElementaryCount,
      };
      value.artifacts.push(exported.artifact);
      value.context = { execution: 'local', libraryDir };
      value.completeness = {
        scope: 'local_library_lci_export',
        unitResolutionComplete: exported.unitResolutionComplete,
        networkUsed: false,
      };
      if (exported.skippedNonElementaryCount > 0) {
        value.warnings.push({
          code: 'NON_ELEMENTARY_EXCHANGES_SKIPPED',
          message: `Skipped ${exported.skippedNonElementaryCount} non-reference Product/Waste exchange(s) when exporting elementary LCI inventory.`,
        });
      }
      value.nextActions = [
        {
          description: 'Use the exported LCI artifact as a local Model prepare background input.',
          command: 'tiangong-lca dataset model prepare --help --json',
        },
      ];
      attachReplyTemplate(value, 'operation-completed');
      return renderResult(value, json, 0);
    }

    const outputDir = text(values['output-dir'], '--output-dir');
    const processIds = parseProcessIds(values['process-id']);
    const version = optionalText('version');
    if (processIds.length > 1 && version !== undefined) {
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        '--version can only be specified when pulling a single --process-id.',
      );
    }
    const pulled = await ports.pullTiangongLibrary({
      outputDir,
      processIds,
      version,
      name: optionalText('name'),
    });
    value.outcome = 'library_tiangong_pulled';
    value.summary = `Pulled and indexed ${pulled.fetchedProcesses.length} public TianGong process(es) into ${pulled.outputDir}.`;
    value.data = pulled;
    value.context = {
      execution: 'remote',
      environment: pulled.environment,
      outputDir: pulled.outputDir,
    };
    value.completeness = {
      scope: 'public_tiangong_processes',
      returned: pulled.fetchedProcesses.length,
      networkUsed: true,
    };
    value.nextActions = [
      {
        description: 'Search pulled processes offline.',
        command: `tiangong-lca library search --library-dir ${shellArgument(pulled.outputDir)} --query ${shellArgument(pulled.fetchedProcesses[0]!.id)} --json`,
      },
    ];
    attachReplyTemplate(value, 'operation-completed');
    return renderResult(value, json, 0);
  } catch (error) {
    const value = result(operation);
    const failure = commandFailure(error, 'LIBRARY_OPERATION_FAILED');
    value.status = 'failed';
    value.outcome = failure.category === 'input' ? 'invalid_input' : failure.category;
    value.summary = failure.message;
    value.error = { category: failure.category, code: failure.code, message: failure.message };
    if (action && !libraryActions.includes(action as LibraryAction)) {
      value.nextActions.push(
        ...suggestionNextActions(
          action,
          libraryActions,
          (candidate) => `tiangong-lca library ${candidate} --help --json`,
        ),
      );
    }
    value.nextActions.push({
      description: 'Inspect library commands and options.',
      command: 'tiangong-lca library --help --json',
    });
    attachReplyTemplate(value, 'command-failed');
    return renderResult(value, json, failure.exitCode);
  }
}
