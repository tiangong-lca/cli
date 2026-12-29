import {
  ProcessFlowNameAdmissionError,
  ProcessFlowNameLookupError,
} from '../lib/validation/process-flow-reference-names.js';
import { DatasetReadError } from '../adapters/dataset-read.js';
import {
  type DatasetAction,
  type CanonicalDatasetAction,
  type DatasetOperation,
} from '../application/dataset-types.js';
import { datasetMutationContinuation } from './mutation-presentation.js';
import { commandFailure } from '../shared/command-errors.js';
import { parseArgs } from 'node:util';
import {
  actionsFor,
  datasetTypes,
  requireContent,
  text,
  object,
  isObject,
  type DatasetType,
  type DatasetPorts,
  type JsonObject,
} from '../application/dataset-types.js';
import { queryCursor } from '../application/dataset-discovery.js';
import { discoverDatasets } from './dataset-discovery.js';
import { sourceDownloadRequest } from '../application/source-download.js';
import { compareSourceCandidates } from '../application/source-comparison.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
  type IdentityAdmissionDatasetType,
} from '../application/identity-verdict.js';
import { processResultRequest } from '../application/process-results.js';
import { statisticsRequest } from './dataset-statistics.js';
import {
  shellArgument,
  inputContinuation,
  queryContinuation,
} from '../shared/command-continuation.js';
import {
  contentDigest,
  diffContent,
  listContentReferences,
  patchContent,
} from '../application/dataset-content.js';
import { extractTranslations, applyTranslations } from '../application/dataset-translations.js';
import {
  readCommandInput,
  writeCommandOutput,
  assertSeparateCommandFiles,
} from '../shared/command-files.js';
import { attachReplyTemplate, renderResult } from '../shared/command-presentation.js';
import {
  CommandInputError,
  result,
  type CommandIO,
  type CommandResult,
} from '../shared/command-result.js';
import { commonFor, actionFlags, datasetHelpOutput, translationsHelp } from './dataset/help.js';
import {
  validationSummary,
  artifactSummary,
  comparisonSummary,
  identityPreflightSummary,
  identityVerdictSummary,
} from './dataset/presentation.js';
import { suggestionNextActions } from './command-suggestions.js';
export { runDatasetHelp } from './dataset/help.js';

export const positiveLimit = (value: unknown) => {
  const limit = value === undefined ? 20 : Number(value);
  if (!Number.isInteger(limit) || limit < 1 || limit > 100)
    throw new CommandInputError('LIMIT_INVALID', '--limit must be an integer from 1 to 100.');
  return limit;
};
export function csv(value: string, supported: string[], label: string) {
  const list = value.split(',');
  if (
    !list.length ||
    list.some((item) => !supported.includes(item)) ||
    new Set(list).size !== list.length
  )
    throw new CommandInputError(
      'SELECTION_INVALID',
      `${label}: choose unique values from ${supported.join(',')}.`,
    );
  return list;
}
export async function runDatasetCommand(
  args: string[],
  ports: DatasetPorts,
  readInput: (file: string) => JsonObject | Promise<JsonObject> = readCommandInput,
): Promise<CommandIO> {
  const type = args[0] as DatasetType;
  let action = args[1] as DatasetAction | undefined;
  let start = 2;
  const translationGroup =
    String(action) === 'translations' && (!args[2] || args[2].startsWith('-'));
  if (String(action) === 'translations' && !translationGroup) {
    action = `translations ${args[2]}` as DatasetAction;
    start = 3;
  }
  if (action === 'aggregate') action = 'build-resulting-process';
  const json = args.includes('--json');
  const operation = `dataset ${type}${action && !action.startsWith('--') ? ` ${action}` : ''}`;
  let parsedOwner: string | undefined;
  try {
    if (!datasetTypes.includes(type))
      throw new CommandInputError('TYPE_UNSUPPORTED', 'Select a supported Dataset type.');
    if (translationGroup) {
      if (!actionsFor(type).includes('translations extract'))
        throw new CommandInputError(
          'CAPABILITY_UNSUPPORTED',
          'Translations are not exposed for this Dataset type.',
        );
      try {
        return translationsHelp(type, args.slice(2), json);
      } catch {
        throw new CommandInputError(
          'ARGUMENTS_INVALID',
          'Translations help accepts only --help and --json.',
        );
      }
    }
    const group = !action || action.startsWith('-');
    if (!group && !actionsFor(type).includes(action!))
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        `This type does not support ${action}.`,
      );
    if (
      action === 'create' &&
      type !== 'flow' &&
      type !== 'process' &&
      args.includes('--require-identity-verdict')
    )
      throw new CommandInputError(
        'CAPABILITY_UNSUPPORTED',
        '--require-identity-verdict is supported only for dataset flow create and dataset process create.',
      );
    let values: Record<string, string | boolean | undefined>;
    try {
      const allowed = [
        ...commonFor(group ? undefined : action),
        ...(group ? [] : actionFlags(type, action as CanonicalDatasetAction)),
      ];
      const parsed = parseArgs({
        args: args.slice(group ? 1 : start),
        strict: true,
        allowPositionals: false,
        tokens: true,
        options: Object.fromEntries(
          allowed.map((name) => [
            name,
            {
              type: [
                'help',
                'json',
                'force',
                'dry-run',
                'allow-unknown-annual',
                'require-identity-verdict',
              ].includes(name)
                ? 'boolean'
                : 'string',
              ...(name === 'help' ? { short: 'h' } : {}),
            },
          ]),
        ),
      });
      const names = parsed.tokens
        .filter((token) => token.kind === 'option')
        .map((token) => token.name);
      if (new Set(names).size !== names.length) throw new Error('duplicate');
      values = parsed.values;
    } catch {
      throw new CommandInputError(
        'ARGUMENTS_INVALID',
        'Unknown, repeated or malformed option. Inspect command --help.',
      );
    }
    if (group || values.help)
      return datasetHelpOutput(type, group ? undefined : (action as CanonicalDatasetAction), json);
    const string = (name: string) =>
      values[name] === undefined ? undefined : text(values[name], `--${name}`);
    if (values.force && !values.output)
      throw new CommandInputError('OUTPUT_REQUIRED', '--force requires --output.');
    if (values.output !== undefined) string('output');
    let value: CommandResult;
    const local = result(operation);
    local.context = {
      environment: null,
      actor: null,
      observation: { source: 'local', time: ports.now() },
      effectiveInput: {},
      defaultedInputs: {},
    };
    let artifact: unknown;
    if (action === 'download-attachments') {
      const request = sourceDownloadRequest(values);
      const { files, environment } = await ports.downloadSourceAttachments(request);
      local.context = {
        ...local.context,
        environment,
        actor: { status: 'not_independently_verified' },
        effectiveInput: request,
        observation: { source: 'remote', time: ports.now() },
      };
      local.outcome = 'attachments_downloaded';
      local.summary = `Downloaded ${files.length} distinct Source attachment(s).`;
      local.data = { subject: { type, id: request.id, version: request.version }, files };
      local.artifacts = files.map(({ path, bytes }) => ({
        path,
        bytes,
        purpose: 'Source attachment',
      }));
      local.completeness = {
        scope: 'current_source_attachments',
        returned: files.length,
        snapshot: false,
        notChecked: ['publisher_digest'],
      };
      attachReplyTemplate(local, 'operation-completed');
      return renderResult(local, json, 0);
    }
    if (['get', 'list', 'versions'].includes(action!)) {
      const id = ['get', 'versions'].includes(action!) ? text(values.id, '--id') : undefined;
      const version = action === 'get' ? text(values.version, '--version') : undefined;
      const state = values.state === undefined ? undefined : Number(values.state);
      if (state !== undefined && !Number.isSafeInteger(state))
        throw new CommandInputError('STATE_INVALID', '--state must be an integer code.');
      const limit = action === 'get' ? 1 : positiveLimit(values.limit);
      const fields =
        values.fields === undefined
          ? undefined
          : csv(
              String(values.fields),
              [
                'type',
                'id',
                'version',
                'modifiedAt',
                'stateCode',
                'owner',
                'content',
                ...(type === 'process' ? ['model_id', 'model_version'] : []),
                ...(type === 'process' && action === 'get' ? ['exchanges'] : []),
              ],
              '--fields',
            );
      const binding = {
        type,
        action,
        ...(id ? { id } : {}),
        ...(version ? { version } : {}),
        ...(values.owner ? { owner: String(values.owner) } : {}),
        ...(state === undefined ? {} : { state }),
        ...(fields ? { fields: fields.join(',') } : {}),
        limit,
      };
      const owner = string('owner');
      parsedOwner = owner;
      const includeContent = action === 'get' || Boolean(fields?.includes('content'));
      const omitExactCount = action === 'list';
      const offset = queryCursor(string('cursor'), binding);
      value = await discoverDatasets(
        type,
        action as 'get',
        {
          id,
          version,
          state,
          owner,
          limit,
          offset,
          includeContent,
          omitExactCount,
        },
        binding,
        ports,
      );
      if (fields && value.status === 'completed') {
        const project = (row: unknown) =>
          Object.fromEntries(
            Object.entries(object(row, 'record')).filter(
              ([key]) => ['type', 'id', 'version'].includes(key) || fields.includes(key),
            ),
          );
        if (action === 'get') {
          if (fields.includes('exchanges'))
            value.data.exchanges =
              object(object(value.data.content, 'content').processDataSet, 'processDataSet')
                .exchanges ?? null;
          if (!fields.includes('content')) delete value.data.content;
          value.completeness.contentProjection = fields;
          value.completeness.completeContent = fields.includes('content');
          value.data.subject = project(value.data.subject);
        } else value.data.items = (value.data.items as unknown[]).map(project);
      }
      if (value.completeness.nextCursor)
        value.nextActions.push({
          description: 'Read the next visible page.',
          command: queryContinuation(type, action!, binding, value.completeness.nextCursor),
        });
      if (action !== 'get' && values.limit === undefined)
        value.context.defaultedInputs = { limit: 20 };
      artifact = action === 'get' ? (value.data.content ?? value.data) : value.data;
    } else if (action === 'search') {
      const query = text(values.query, '--query');
      const limit = positiveLimit(values.limit);
      const state = values.state === undefined ? undefined : Number(values.state);
      if (state !== undefined && !Number.isSafeInteger(state))
        throw new CommandInputError('STATE_INVALID', '--state must be an integer code.');
      const scope = string('scope') ?? 'current-user';
      if (scope !== 'public' && scope !== 'current-user')
        throw new CommandInputError(
          'SEARCH_SCOPE_INVALID',
          '--scope must be public or current-user.',
        );
      if (scope === 'public' && state !== undefined && state !== 100)
        throw new CommandInputError(
          'SEARCH_STATE_INVALID',
          'Public search uses state 100. Select current-user for other states.',
        );
      const found = await ports.search(type, query, limit, 0, state, scope);
      value = local;
      value.data = { candidates: found.candidates };
      value.context = {
        environment: found.environment,
        actor: { status: 'online_session' },
        observation: { source: 'domain_search', time: ports.now() },
        effectiveInput: { query, limit, state, scope },
        defaultedInputs: values.limit === undefined ? { limit: 20 } : {},
      };
      value.completeness = { ...found, candidates: undefined, environment: undefined };
      value.summary = `${type}: ${found.returned} search candidate(s), within the declared search scope.`;
      value.outcome = 'candidates_returned';
      value.nextActions = [
        {
          description:
            'Choose a candidate identity and read its exact version; scores do not establish equivalence.',
        },
      ];
      artifact = found;
    } else if (action === 'results' || action === 'get-result') {
      const request = processResultRequest({
        id: string('id'),
        version: string('version'),
        resultId: string('result-id'),
        kind: string('kind'),
        ...(values['max-items'] === undefined ? {} : { maxItems: Number(values['max-items']) }),
      });
      if (action === 'get-result' && request.kind === 'lci' && !values.output)
        throw new CommandInputError(
          'OUTPUT_REQUIRED',
          'Complete LCI inventories require --output <file>. Use --kind overview for a compact preview.',
        );
      value = local;
      value.data = await ports.operations({ type: 'process', action, request, inputPath: '' });
      value.context = {
        environment: value.data.environment,
        effectiveInput: request,
        observation: { source: 'published_result', time: ports.now() },
      };
      delete value.data.environment;
      value.completeness = {
        scope: 'one_process_published_results',
        complete: true,
        truncated: false,
      };
      value.outcome = action === 'results' ? 'result_candidates_returned' : 'published_result_read';
      value.summary =
        action === 'results'
          ? 'Published result candidates read; no calculation started.'
          : `Published ${request.kind.toUpperCase()} read completely; no calculation started.`;
      artifact = value.data;
      value.nextActions = [
        {
          description:
            action === 'results'
              ? 'Read one result with get-result; select --result-id when several candidates exist.'
              : 'Use this result as evidence; full LCI can be prepared as an explicit background input.',
        },
      ];
    } else if (action === 'calculate' || action === 'prepare') {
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
            ...(values['timeout-ms'] === undefined
              ? {}
              : { timeoutMs: Number(values['timeout-ms']) }),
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
            ...(values['timeout-ms'] === undefined
              ? {}
              : { timeoutMs: Number(values['timeout-ms']) }),
            ...(values.threads === undefined ? {} : { threads: Number(values.threads) }),
          };
        }
      }
      value = local;
      value.data = await ports.operations({
        type: 'model',
        action,
        inputPath,
        request: requestPayload,
      });
      artifact = value.data;
      const partialBatch = isBatch && value.data.partialFailure === true;
      value.status = partialBatch ? 'failed' : 'completed';
      value.outcome =
        action === 'prepare'
          ? 'calculation_input_prepared'
          : partialBatch
            ? 'calculation_partial_failure'
            : 'calculation_completed';
      value.summary =
        action === 'prepare'
          ? 'Calculation input assembled; numerical validation and calculation have not run.'
          : isBatch
            ? `Local batch calculation ${partialBatch ? 'partially failed' : 'completed'} (${String(value.data.completedCount)}/${String(value.data.totalCount)} scenarios).`
            : 'Local calculation completed; input, results and diagnostics saved in the new Run directory.';
      value.completeness = {
        scope: action === 'prepare' ? 'numerical_dependencies' : 'local_calculation',
        remoteMutation: false,
      };
      if (action === 'calculate') {
        value.context.effectiveInput = {
          execution: 'local',
          engine: value.data.engine,
          engineVersion: value.data.engineVersion,
          ...(isBatch ? { mode: 'batch' } : { outputDirectory: value.data.outputDirectory }),
        };
        value.artifacts.push(...(value.data.artifacts as CommandResult['artifacts']));
        delete value.data.artifacts;
        value.nextActions = isBatch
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
                command: `tiangong-lca calculation get --dir ${shellArgument(String(value.data.outputDirectory))} --json`,
              },
            ];
        if (partialBatch) {
          value.error = {
            code: 'CALCULATION_EXECUTION_FAILED',
            category: 'precondition',
            message: value.summary,
          };
          attachReplyTemplate(value, 'command-failed');
          return renderResult(value, json, 1);
        }
      } else
        value.nextActions = [
          {
            description:
              'Configure the local engine and LCIA factor cache, then calculate the prepared input.',
          },
        ];
    } else if (action === 'contract') {
      const include = csv(
        string('include') ?? 'schema,methodology,ruleset',
        ['schema', 'methodology', 'ruleset'],
        '--include',
      );
      value = local;
      value.data = await ports.contract(type, include);
      artifact = value.data;
      const components = object(value.data.components, 'contract components');
      value.data = {
        ...value.data,
        components: Object.fromEntries(
          Object.entries(components).map(([name, component]) => [
            name,
            {
              available: component != null,
              bytes:
                component == null
                  ? null
                  : Buffer.byteLength(
                      typeof component === 'string' ? component : JSON.stringify(component),
                    ),
              digest: component == null ? null : contentDigest(component),
            },
          ]),
        ),
      };
      value.completeness = {
        scope: 'contract_component_metadata',
        detailsInArtifact: !!values.output,
      };
      if (!values.output)
        value.nextActions.push({
          description: 'Use --output to write the selected complete contract components.',
        });
      value.summary = `${type} content contract and component availability read.`;
      value.outcome = 'contract_read';
    } else if (action === 'list-references') {
      if (values.input && (values.id || values.version))
        throw new CommandInputError(
          'INPUT_AMBIGUOUS',
          'Choose local --input or remote --id and --version.',
        );
      let content: JsonObject;
      value = local;
      if (values.input)
        content = requireContent(type, await readInput(text(values.input, '--input')));
      else {
        const id = text(values.id, '--id');
        const version = text(values.version, '--version');
        if (version === 'latest')
          throw new CommandInputError(
            'EXACT_VERSION_REQUIRED',
            'Reference discovery requires an exact version.',
          );
        value = await discoverDatasets(
          type,
          'get',
          { id, version, limit: 1, offset: 0 },
          { id, version },
          ports,
        );
        if (value.status === 'failed') {
          attachReplyTemplate(value, 'command-failed');
          return renderResult(value, json, 1);
        }
        content = object(value.data.content, 'content');
        value.operation = operation;
      }
      const references = listContentReferences(content);
      const limit = positiveLimit(values.limit);
      const binding = { type, action, digest: contentDigest(content), limit };
      const offset = queryCursor(string('cursor'), binding);
      value.data = {
        contentDigest: binding.digest,
        references: references.slice(offset, offset + limit),
      };
      // A complete explicit artifact contains every occurrence, without target lookups.
      artifact = { contentDigest: binding.digest, references };
      value.completeness = {
        scope: 'outgoing_references',
        total: references.length,
        returned: Math.min(limit, Math.max(0, references.length - offset)),
        hasMore: offset + limit < references.length,
        nextCursor:
          offset + limit < references.length
            ? Buffer.from(
                JSON.stringify({ offset: offset + limit, binding: contentDigest(binding) }),
              ).toString('base64url')
            : null,
        truncated: false,
        targetsChecked: false,
      };
      value.summary = `${references.length} outgoing reference occurrence(s); targets were not checked.`;
      value.outcome = 'references_listed';
      if (value.completeness.nextCursor) {
        const source = values.input
          ? inputContinuation(String(values.input))
          : `--id ${shellArgument(String(values.id))} --version ${shellArgument(String(values.version))}`;
        value.nextActions.push(
          source
            ? {
                description: 'Continue reference discovery using the same input and cursor.',
                command: `tiangong-lca dataset ${type} list-references ${source} --limit ${limit} --cursor ${shellArgument(String(value.completeness.nextCursor))} --json`,
              }
            : {
                description:
                  'Save the unchanged stdin content to a file and continue reference discovery with that file and the returned cursor.',
              },
        );
      }
    } else if (action === 'admit') {
      const inputPath = text(values.input, '--input');
      const referenceDocumentsPath = string('reference-documents');
      const allowUnknownAnnual = values['allow-unknown-annual'] === true;
      if (values.output) {
        assertSeparateCommandFiles(String(values.output), inputPath);
        if (referenceDocumentsPath) {
          assertSeparateCommandFiles(String(values.output), referenceDocumentsPath);
        }
      }
      value = local;
      const admission = await ports.operations({
        type: 'process',
        action: 'admit',
        inputPath,
        request: {
          ...(referenceDocumentsPath ? { referenceDocumentsPath } : {}),
          allowUnknownAnnual,
        },
      });
      value.data = { admission };
      artifact = admission;
      const admitStatus = String(admission.status);
      if (admitStatus === 'failed') value.status = 'failed';
      else if (admitStatus === 'incomplete') value.status = 'partial';
      value.outcome = `process_admit_${admitStatus}`;
      const counts = object(admission.counts, 'admission counts');
      value.summary = `process offline admission ${admitStatus}: ${counts.total} dataset(s), ${counts.admitted} admitted, ${counts.admittedWithUnknownAnnual} admitted_with_unknown_annual, ${counts.incomplete} incomplete, ${counts.rejected} rejected.`;
      value.context.effectiveInput = {
        inputPath,
        ...(referenceDocumentsPath ? { referenceDocumentsPath } : {}),
        allowUnknownAnnual,
      };
      value.context.defaultedInputs =
        values['allow-unknown-annual'] === undefined ? { allowUnknownAnnual: false } : {};
      value.completeness = {
        scope: 'offline_process_admission',
        networkUsed: false,
        truncated: false,
      };
    } else {
      const inputPath =
        action === 'statistics' && values.input === undefined ? '-' : text(values.input, '--input');
      const request =
        action === 'statistics' ? await statisticsRequest(values) : await readInput(inputPath);
      value = local;
      if (action === 'validate') {
        const checks = csv(
          string('checks') ?? (type === 'lciamethod' ? 'schema' : 'schema,business'),
          ['schema', 'references', 'business'],
          '--checks',
        );
        if (type === 'lciamethod' && checks.join(',') !== 'schema')
          throw new CommandInputError(
            'CHECKS_UNSUPPORTED',
            'LCIA Method currently supports schema checks only.',
          );
        let referenceDocuments: JsonObject[] | undefined;
        if (values['reference-documents'] !== undefined) {
          if (values.output)
            assertSeparateCommandFiles(
              String(values.output),
              String(values['reference-documents']),
            );
          const supplied = (
            await readInput(text(values['reference-documents'], '--reference-documents'))
          ).documents;
          if (
            type !== 'process' ||
            !checks.includes('business') ||
            !Array.isArray(supplied) ||
            supplied.some((x) => !isObject(x))
          )
            throw new CommandInputError(
              'ANNUAL_REFERENCE_INPUT_INVALID',
              'Process business validation accepts --reference-documents as {documents: [...]} of exact Flow, FlowProperty and UnitGroup datasets.',
            );
          referenceDocuments = supplied as JsonObject[];
        }
        const validation = await ports.validate(
          type,
          requireContent(type, request),
          checks,
          referenceDocuments,
        );
        value.data = { validation };
        artifact = validation;
        value.outcome = `validation_${validation.status}`;
        value.summary = `${type} validation ${validation.status}; checks: ${checks.join(',')}.`;
        value.context.effectiveInput = { checks, contentDigest: contentDigest(request) };
        value.context.defaultedInputs = values.checks === undefined ? { checks } : {};
        value.completeness = {
          scope: checks.includes('references')
            ? 'local_and_remote_reference_admission'
            : 'local_validation',
          notChecked: validation.notChecked,
          truncated: false,
        };
      } else if (action === 'compare') {
        const { outcome, report } = compareSourceCandidates(request);
        value.data = report;
        artifact = report;
        value.outcome = outcome;
        const counts = object(report.counts, 'comparison counts');
        const coverage = object(report.coverage, 'comparison coverage');
        value.context.effectiveInput = {
          inputPath,
          suppliedCandidateCount: coverage.suppliedCandidateCount,
        };
        value.completeness = {
          scope: String(coverage.scope),
          source: String(coverage.source),
          suppliedCandidateCount: coverage.suppliedCandidateCount,
          checkedCandidateCount: coverage.checkedCandidateCount,
          failedReadCount: coverage.failedReadCount,
          truncated: coverage.truncated,
          globalAbsenceProven: false,
          notChecked: coverage.notChecked,
        };
        if (outcome === 'comparison_read_failed') {
          value.status = 'failed';
          value.summary = `Source comparison read failed (${String(counts.failedReads)} failed read(s), ${String(coverage.checkedCandidateCount)} candidate(s) compared); absence outside checked inputs is not proven.`;
          value.error = {
            category: 'precondition',
            code: 'SOURCE_COMPARISON_READ_FAILED',
            message: value.summary,
          };
        } else if (outcome === 'empty_bounded_candidates') {
          value.summary =
            'Source comparison checked 0 supplied candidates (empty bounded set); absence outside checked scope is not proven.';
        } else if (outcome === 'no_match_in_checked_scope') {
          value.summary = `Source comparison checked ${String(coverage.checkedCandidateCount)} candidate(s) with no exact identifier match in the supplied scope (editionMismatch: ${String(counts.editionMismatch)}, roleAmbiguous: ${String(counts.roleAmbiguous)}, citedOnly: ${String(counts.citedOnlyNotSameWork)}); absence outside checked scope is not proven.`;
        } else {
          value.summary = `Source comparison checked ${String(coverage.checkedCandidateCount)} candidate(s): ${String(counts.exactIdentifierMatch)} exact identifier match(es), ${String(counts.conflictingIdentifierSignals)} conflicting signal(s); no winner selected and no dataset mutated.`;
        }
        value.nextActions = [
          {
            description:
              'Review exact candidate UUID/version, matchBasis, fieldConflicts, and attachmentDiff before deciding reuse; comparison never selects a winner or mutates datasets.',
          },
        ];
      } else if (action === 'identity-preflight') {
        const preflight = buildIdentityPreflight(
          type as IdentityAdmissionDatasetType,
          request,
          ports.now(),
        );
        value.data = preflight;
        artifact = preflight;
        value.outcome = `identity_preflight_${preflight.decisionStatus}`;
        value.context.effectiveInput = {
          inputPath,
          targetId: preflight.targetId,
          targetVersion: preflight.targetVersion,
          candidateCount: preflight.candidates.length,
        };
        value.completeness = {
          scope: preflight.searchCoverage.scope,
          returned: preflight.searchCoverage.returned,
          total: preflight.searchCoverage.total,
          truncated: preflight.searchCoverage.truncated,
          sufficientForAdmission: preflight.searchCoverage.sufficientForAdmission,
          completeCatalogueSearched: false,
          globalAbsenceProven: false,
          checkedInputsOnly: true,
        };
        if (preflight.decisionStatus === 'insufficient_search') {
          value.status = 'failed';
          value.summary = `${type} identity preflight failed closed: bounded search coverage is insufficient for identity admission (absence outside checked scope is not proven).`;
          value.error = {
            category: 'precondition',
            code: 'IDENTITY_SEARCH_INSUFFICIENT',
            message: value.summary,
          };
          value.nextActions = [
            {
              description:
                'Broaden bounded search coverage until sufficientForAdmission is true, then run identity-preflight again.',
            },
          ];
        } else if (preflight.decisionStatus === 'manual_review') {
          value.summary = `${type} identity preflight requires manual review (${preflight.candidates.length} candidate(s), truncated=${String(preflight.searchCoverage.truncated)}); supply a content-bound identity-verdict before create.`;
          value.nextActions = [
            {
              description:
                'Review every candidate and issue a content-bound distinct or reuse verdict receipt with identity-verdict before dataset create.',
              command: `tiangong-lca dataset ${type} identity-verdict --input verdict-request.json --output verdict.json --json`,
            },
          ];
        } else {
          value.summary = `${type} identity preflight found 0 candidates in checked scope (completeCatalogueSearched=false, globalAbsenceProven=false); no dataset was mutated.`;
          value.nextActions = [
            {
              description:
                'Attach this preflight artifact (or an explicit identity-verdict receipt when --require-identity-verdict is used) to dataset create --dry-run.',
            },
          ];
        }
      } else if (action === 'identity-verdict') {
        const verdict = buildIdentityVerdict(
          type as IdentityAdmissionDatasetType,
          request,
          ports.now(),
        );
        value.data = verdict;
        artifact = verdict;
        value.outcome =
          verdict.decision === 'distinct' ? 'identity_verdict_distinct' : 'identity_verdict_reuse';
        value.context.effectiveInput = {
          inputPath,
          preflightDigest: verdict.preflight.preflightDigest,
          decision: verdict.decision,
          reviewerKind: verdict.reviewer.kind,
        };
        value.completeness = {
          scope: verdict.preflight.searchCoverage.scope,
          candidateCount: verdict.preflight.candidates.length,
          completeCatalogueSearched: false,
          globalAbsenceProven: false,
          checkedInputsOnly: true,
          mutatesData: false,
        };
        if (verdict.decision === 'distinct') {
          value.summary = `${type} identity verdict recorded distinct (${verdict.provenanceDisclosure}) for ${verdict.preflight.targetId}@${verdict.preflight.targetVersion}; no dataset was mutated.`;
          value.nextActions = [
            {
              description:
                'Pass this content-bound verdict receipt to dataset create --dry-run and then create.',
            },
          ];
        } else {
          const reused = verdict.reusedTarget!;
          value.summary = `${type} identity verdict selected reuse of ${reused.id}@${reused.version}; create is blocked and no dataset was mutated.`;
          value.nextActions = [
            {
              description: 'Inspect and reuse the selected existing dataset identity.',
              command: `tiangong-lca dataset ${type} get --id ${shellArgument(reused.id)} --version ${shellArgument(reused.version)} --json`,
            },
          ];
        }
      } else if (action === 'diff') {
        requireContent(type, request.before);
        requireContent(type, request.after);
        value.data = {
          beforeDigest: contentDigest(request.before),
          afterDigest: contentDigest(request.after),
          changes: diffContent(request.before, request.after),
        };
        artifact = value.data;
      } else if (action === 'patch') {
        requireContent(type, request.content);
        value.data = patchContent(request);
        requireContent(type, value.data.content);
        artifact = value.data.content;
      } else if (action?.startsWith('translations ')) {
        requireContent(type, request.content);
        value.data = action.endsWith('extract')
          ? extractTranslations(request)
          : applyTranslations(request);
        artifact = value.data;
      } else if (['create', 'save', 'delete'].includes(action!)) {
        value = await ports.mutate(
          type,
          action as 'create' | 'save' | 'delete',
          request,
          values['dry-run'] === true,
          ...(values['require-identity-verdict'] === true
            ? [{ requireIdentityVerdict: true }]
            : []),
        );
        datasetMutationContinuation(value);
        artifact = value;
      } else {
        value.data = await ports.operations({
          type,
          action: action!,
          request:
            action === 'upload-attachments'
              ? { ...request, dryRun: values['dry-run'] === true }
              : request,
          inputPath,
        } as DatasetOperation);
        if (value.data.status === 'partial' || value.data.status === 'completed_with_findings')
          value.status = 'partial';
        if (action === 'result-group') {
          const status = value.data.status;
          if (status === 'unknown') value.status = 'unknown';
          if (status === 'committed_readback_unverified') value.status = 'partial';
          if (status === 'draft_validation_failed') value.status = 'partial';
          value.outcome = String(status);
          value.summary =
            status === 'verified'
              ? 'Model and complete result group verified after saving.'
              : status === 'committed_readback_unverified'
                ? 'The original save committed, but the current group does not match its receipt.'
                : status === 'unknown'
                  ? 'The original save has not been confirmed.'
                  : status === 'draft_validation_failed'
                    ? 'Result group draft validation failed before any write.'
                    : 'Model result group observed without writing.';
          if (typeof value.data.recoveryFile === 'string') {
            value.nextActions.push({
              description: 'Read the original operation receipt using the saved recovery input.',
              command: `tiangong-lca dataset model result-group --input ${JSON.stringify(value.data.recoveryFile)} --json`,
            });
          }
        }
        if (
          action === 'build-resulting-process' &&
          object(value.data.qualification, 'qualification').status !== 'qualified'
        )
          value.status = 'partial';
        if (action === 'upload-attachments') {
          value.outcome =
            value.data.status === 'preview_completed'
              ? 'preview_completed'
              : value.status === 'partial'
                ? 'attachments_partially_uploaded'
                : 'attachments_uploaded';
          value.summary =
            value.data.status === 'preview_completed'
              ? 'Attachment selection checked; no upload was dispatched.'
              : value.status === 'partial'
                ? 'Some attachments failed; unsuccessful references retain their original values.'
                : 'Selected attachments uploaded; Source content has not been saved.';
        }
        if (action === 'statistics') {
          value.context = object(value.data.context, 'statistics context');
          value.completeness = object(value.data.completeness, 'statistics completeness');
          delete value.data.context;
        }
        artifact = value.data;
      }
      if (!value.summary)
        value.summary = `${type} ${action} completed; remote dataset content was not saved.`;
      if (value.outcome === 'completed') value.outcome = 'content_processed';
    }
    if (
      values.output &&
      (['completed', 'unknown', 'accepted', 'partial'].includes(value.status) ||
        action === 'admit' ||
        action === 'compare' ||
        action === 'identity-preflight')
    ) {
      try {
        value.artifacts.push(
          writeCommandOutput(
            String(values.output),
            artifact,
            values.force === true,
            values.input as string | undefined,
          ),
        );
      } catch {
        value.warnings.push({
          code: 'OUTPUT_UNAVAILABLE',
          message:
            'Output file could not be written; the business result and recovery identity are preserved.',
        });
        if (value.status === 'completed') value.status = 'partial';
      }
      if (value.artifacts.length) {
        if (action === 'prepare') {
          value.data = {
            schemaVersion: value.data.schemaVersion,
            datasetCount: (value.data.datasets as unknown[]).length,
            backgroundCount: (value.data.backgrounds as unknown[]).length,
            methods: value.data.methods,
            amount: value.data.amount,
          };
        }
        if (action === 'get-result') {
          const details = object(value.data.data, 'result data');
          value.data = {
            ...value.data,
            data: {
              result: details.result,
              ...(Array.isArray(details.items) ? { itemCount: details.items.length } : {}),
              ...(Array.isArray(details.impacts) ? { impactCount: details.impacts.length } : {}),
              ...(details.lciAvailable === undefined
                ? {}
                : { lciAvailable: details.lciAvailable, lciaAvailable: details.lciaAvailable }),
            },
          };
        }
        if (action === 'get') delete value.data.content;
        if (action === 'compare') {
          value.data = comparisonSummary(value.data);
          value.completeness.stdoutProjection = 'artifact_summary';
        }
        if (action === 'identity-preflight') {
          value.data = identityPreflightSummary(value.data);
          value.completeness.stdoutProjection = 'artifact_summary';
        }
        if (action === 'identity-verdict') {
          value.data = identityVerdictSummary(value.data);
          value.completeness.stdoutProjection = 'artifact_summary';
        }
        if (
          [
            'get-result',
            'diff',
            'patch',
            'translations extract',
            'translations apply',
            'graph',
            'build-resulting-process',
            'upload-attachments',
          ].includes(action!)
        ) {
          value.data = artifactSummary(value.data);
          value.completeness.stdoutProjection = 'artifact_summary';
        }
      }
    }
    if (action === 'statistics') {
      const groups = value.data.groups as unknown[];
      if (Array.isArray(groups) && groups.length > 5) {
        value.data = artifactSummary(value.data);
        value.completeness.truncated = true;
        value.nextActions.push({ description: 'Use --output to save every statistics group.' });
      }
    }
    if (action === 'validate') {
      const validation = value.data.validation as JsonObject;
      value.data.validation = validationSummary(validation);
      value.completeness.truncated =
        JSON.stringify(validation) !== JSON.stringify(value.data.validation);
      if (value.completeness.truncated && !values.output)
        value.nextActions.push({
          description: 'Use --output to save the complete validation findings.',
        });
    }
    attachReplyTemplate(
      value,
      value.status === 'unknown'
        ? 'outcome-unknown'
        : value.status === 'partial'
          ? 'partial-result'
          : value.outcome === 'preview_completed'
            ? 'preview-result'
            : ['create', 'save', 'delete'].includes(action!) && value.status === 'completed'
              ? values['dry-run']
                ? 'preview-result'
                : 'operation-completed'
              : value.status === 'failed'
                ? 'command-failed'
                : action === 'validate' || action === 'admit'
                  ? 'validation-result'
                  : [
                        'diff',
                        'patch',
                        'translations extract',
                        'translations apply',
                        'graph',
                        'build-resulting-process',
                        'upload-attachments',
                        'identity-verdict',
                      ].includes(action!)
                    ? 'operation-completed'
                    : (action === 'search' && (value.data.candidates as unknown[]).length > 1) ||
                        (action === 'identity-preflight' &&
                          value.outcome === 'identity_preflight_manual_review')
                      ? 'decision-required'
                      : 'query-result',
    );
    return renderResult(
      value,
      json,
      ['failed', 'partial', 'unknown'].includes(value.status) ||
        (action === 'validate' && (value.data.validation as JsonObject).status !== 'passed')
        ? 1
        : 0,
    );
  } catch (error) {
    const value = result(operation);
    const failure = commandFailure(error, 'DATASET_OPERATION_FAILED');
    value.status = 'failed';
    value.outcome = failure.category === 'input' ? 'invalid_input' : failure.category;
    value.summary = failure.message;
    value.error = { category: failure.category, code: failure.code, message: failure.message };
    if (error instanceof ProcessFlowNameAdmissionError) {
      value.summary = error.message;
      value.error.message = error.message;
      value.data.validation = { flow_reference_names: validationSummary(error.report) };
    } else if (error instanceof ProcessFlowNameLookupError) {
      value.summary = error.message;
      value.error.message = error.message;
      value.data.validation = validationSummary(error.validation);
    } else if (error instanceof DatasetReadError) {
      if (error.httpStatus !== undefined) value.error.httpStatus = error.httpStatus;
      if (error.serviceCode !== undefined) value.error.serviceCode = error.serviceCode;
      if (error.timedOut) {
        value.error.timedOut = true;
        if (action === 'list') {
          value.summary =
            'Dataset list read timed out. Narrow the query with --owner, a smaller --limit, omitting --fields content, or switch to the public-only --state 100 scope.';
          value.error.message = value.summary;
          const scopeCommand = [
            `tiangong-lca dataset ${type} list`,
            ...(parsedOwner ? [`--owner ${shellArgument(parsedOwner)}`] : []),
            '--state 100',
            '--limit 20',
            '--json',
          ].join(' ');
          value.nextActions.push({
            description:
              'Narrow the list query with --owner <uuid>, a smaller --limit, omitting --fields content, or switch to the public-only --state 100 scope.',
            command: scopeCommand,
          });
        } else {
          value.summary = 'Dataset read timed out before the remote service responded.';
          value.error.message = value.summary;
          value.nextActions.push({
            description:
              action === 'versions'
                ? 'Retry with a smaller --limit or omit --fields content.'
                : 'Retry the read or verify remote service health with doctor.',
          });
        }
      }
    }
    if (action && !action.startsWith('-') && datasetTypes.includes(type)) {
      const supported = actionsFor(type);
      if (!supported.includes(action)) {
        value.nextActions.push(
          ...suggestionNextActions(
            action,
            supported,
            (candidate) => `tiangong-lca dataset ${type} ${candidate} --help --json`,
          ),
        );
      }
    }
    value.nextActions.push({
      description: 'Inspect the command contract.',
      command: `tiangong-lca dataset ${type} --help --json`,
    });
    attachReplyTemplate(value, 'command-failed');
    return renderResult(value, json, failure.exitCode);
  }
}
