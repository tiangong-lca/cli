import { renderCommandHelp } from '../help-text.js';
import { type CanonicalDatasetAction } from '../../application/dataset-types.js';
import { parseArgs } from 'node:util';
import { actionsFor, datasetTypes, type DatasetType } from '../../application/dataset-types.js';
import { attachReplyTemplate, renderResult } from '../../shared/command-presentation.js';
import { result, type CommandIO } from '../../shared/command-result.js';

export const common = ['help', 'json', 'output', 'force'];
export const commonFor = (action?: string) =>
  action === 'calculate' || action === 'preflight' || action === 'download-attachments'
    ? ['help', 'json']
    : common;
export function runDatasetHelp(args: string[]): CommandIO {
  try {
    const { values } = parseArgs({
      args,
      strict: true,
      allowPositionals: false,
      options: { help: { type: 'boolean', short: 'h' }, json: { type: 'boolean' } },
    });
    const manifest = {
      schemaVersion: 1,
      command: 'dataset',
      types: Object.fromEntries(datasetTypes.map((type) => [type, actionsFor(type)])),
      sharedDiscovery: ['classification children', 'classification path'],
      packageTools: ['import-lca convert'],
      maintenance: ['plan', 'apply', 'verify', 'clear-account'],
      batchApply: ['dataset batch-apply --manifest <path>'],
      effects:
        'Help is read-only. Inspect an action help for exact inputs, service semantics and recovery.',
    };
    return {
      exitCode: 0,
      stdout: values.json
        ? `${JSON.stringify(manifest)}\n`
        : `Usage: tiangong-lca dataset <type> <action> [options]\n\n${Object.entries(manifest.types)
            .map(([type, actions]) => `${type}: ${actions.join(' | ')}`)
            .join(
              '\n',
            )}\n\nShared discovery: dataset classification children | path\nBatch writes: dataset batch-apply --manifest <path> [--concurrency 1..8] [--checkpoint <path>] [--dry-run] [--readback]\nPackage tools: dataset import-lca convert\nMaintenance: dataset maintenance plan | apply | verify | clear-account\n\nUse dataset <type> <action> --help --json for inputs, effects, outputs and limits.\n`,
      stderr: '',
    };
  } catch {
    const value = result('dataset');
    value.status = 'failed';
    value.outcome = 'invalid_input';
    value.summary =
      'Dataset group help accepts --help and --json. Select an object type to execute an action.';
    value.error = { category: 'input', code: 'ARGUMENTS_INVALID', message: value.summary };
    attachReplyTemplate(value, 'command-failed');
    return renderResult(value, args.includes('--json'), 2);
  }
}
export const flags: Record<CanonicalDatasetAction, string[]> = {
  get: ['id', 'version', 'fields'],
  list: ['owner', 'state', 'limit', 'cursor', 'fields'],
  versions: ['id', 'limit', 'cursor', 'fields'],
  search: ['query', 'state', 'scope', 'limit'],
  contract: ['include'],
  'list-references': ['id', 'version', 'input', 'limit', 'cursor'],
  validate: [
    'input',
    'checks',
    'reference-documents',
    'inventory-triage',
    'inventory-triage-input',
    'elementary-directions',
    'elementary-direction-scope',
    'elementary-direction-bindings',
  ],
  admit: ['input', 'reference-documents', 'allow-unknown-annual'],
  triage: ['input', 'apply'],
  'check-elementary-directions': ['input'],
  diff: ['input'],
  patch: ['input'],
  'translations extract': ['input'],
  'translations apply': ['input'],
  graph: ['input'],
  prepare: ['input'],
  calculate: [
    'file',
    'batch',
    'engine',
    'static-cache',
    'output-dir',
    'timeout-ms',
    'jobs',
    'threads',
  ],
  preflight: ['input', 'engine', 'static-cache', 'timeout-ms', 'max-input-bytes'],
  'build-resulting-process': ['input'],
  'result-group': ['input'],
  create: ['input', 'dry-run'],
  save: ['input', 'dry-run'],
  delete: ['input', 'dry-run'],
  results: ['id', 'version'],
  'get-result': ['id', 'version', 'result-id', 'kind', 'max-items'],
  statistics: ['input', 'scope', 'owner', 'state', 'group-by', 'max-rows'],
  'download-attachments': ['id', 'version', 'output'],
  'upload-attachments': ['input', 'dry-run'],
  compare: ['input'],
  'identity-preflight': ['input'],
  'identity-verdict': ['input'],
};
export const actionFlags = (type: DatasetType, action: CanonicalDatasetAction): string[] =>
  action === 'create' && (type === 'flow' || type === 'process')
    ? [...flags.create, 'require-identity-verdict']
    : flags[action];
export const requestShapes: Partial<Record<CanonicalDatasetAction, unknown>> = {
  'download-attachments': {
    id: 'Source UUID',
    version: 'exact 00.00.000',
    output: 'new directory in an existing parent',
  },
  compare: {
    proposed:
      'canonical proposed Source document ({ sourceDataSet: { sourceInformation: { dataSetInformation: ... } } }) with at least one bibliographic or identity field',
    candidates:
      'array of mutually exclusive entries: (a) direct canonical Source document ({ sourceDataSet }) with exact UUID and 00.00.000 version; (b) successful descriptor ({ readStatus?: "ok", content, id?, version?, stateCode?, availableVersions? }); or (c) failed-read descriptor ({ readStatus: "failed", readError: "<required>", id?, version?, availableVersions? }) without content',
    coverage:
      'optional bounded discovery metadata ({ scope?, source?, query?, returned?: >=0, total?: >=returned|null, truncated?: boolean, candidateBudget?: >=1|null, readStatus?: "ok"|"failed", readError?: "<required when readStatus is failed, forbidden when ok>" })',
  },
  'upload-attachments': {
    content: 'canonical Source with referenceToDigitalFile entries',
    bucket: 'explicit storage bucket',
    attachments: [
      {
        name: 'filename used by the Source reference',
        path: 'path relative to request file (absolute for stdin)',
        size: 'exact byte length',
        sha256: 'exact SHA-256',
      },
    ],
  },
  validate: {
    content: 'canonical dataset JSON in --input',
    referenceDocuments:
      'optional --reference-documents JSON object {documents: [...]} of exact Flow documents for exchange-name and allocation semantic checks, FlowProperty/UnitGroup documents for annual evidence, and optional inventory-triage context when --inventory-triage is set',
    inventoryTriage:
      'optional --inventory-triage flag (process/flow; requires schema or business in --checks) attaching read-only inventory_triage.v1 from @tiangong-lca/tidas-sdk without altering schema/business status',
    inventoryTriageInput:
      'optional --inventory-triage-input JSON file ({ normalized: InventoryTriageInput }) binding normalized SDK triage evidence to the canonical candidate type, UUID, and version (requires --inventory-triage)',
    elementaryDirections:
      'optional --elementary-directions flag (process business validation) attaching deterministic elementary-flow role & direction conflict checks (tiangong.cli.elementary-flow-direction.v1)',
    elementaryDirectionScope:
      'optional --elementary-direction-scope JSON file declaring a frozen editor or public_release scope manifest (requires --elementary-directions)',
    elementaryDirectionBindings:
      'optional --elementary-direction-bindings JSON file supplying candidate-hash-bound intendedRoles, reviewedDecisions, expectedSha256, rule/contract expectations, or priorReport freshness check (requires --elementary-directions)',
  },
  'check-elementary-directions': {
    candidates:
      'non-empty array of canonical processDataSet payloads or { payload, source?, expectedSha256?, intendedRoles?, reviewedDecisions? } entries',
    flowDocuments:
      'optional array of exact Flow documents or { payload, stateCode?, ownerUserId?, expectedSha256? } entries',
    referenceDocuments: 'optional array of exact Flow, FlowProperty, and UnitGroup documents',
    scope:
      'optional frozen scope manifest ({ scopeKind: "editor"|"public_release", projectRef, actorUserId?, manifestId, manifestSha256?, expectedBaselineSha256?, scanComplete, incompletenessReasons?, entries: [...] })',
    priorReport:
      'optional prior tiangong.cli.elementary-flow-direction.v1 report for freshness verification against current candidate, reference, rule, and scope hashes',
  },
  admit: {
    input: 'single Process JSON/JSONL file or directory of Process JSON/JSONL files',
    referenceDocuments:
      'optional --reference-documents JSON file or directory of exact Flow, FlowProperty, and UnitGroup documents',
    allowUnknownAnnual:
      'optional --allow-unknown-annual opt-in for process-metadata-unknown-annual.v1 (annualSupplyOrProductionVolume: [], emits ruleVerification: false without fabricating quantities)',
  },
  triage: {
    normalized:
      'normalized InventoryTriageInput matching @tiangong-lca/tidas-sdk analyzeInventoryTriage (read-only; mutually exclusive with document)',
    document:
      'raw canonical TIDAS Process or Flow JSON document with optional referenceDocuments, activity, boundary, numberOfItemsReference, standardAirFlowDocuments, characterizedDirections, and otherFlowUses',
    report:
      'optional prior inventory_triage.v1 report (accepted only with --apply and document); reverified against fresh SDK analysis of current document and reference evidence before applying',
    apply:
      'optional --apply flag (requires document) to apply deterministic_fix_hint operations locally after atomic report-wide preimage and duplicate-target verification; never saves remotely',
  },
  create: {
    id: 'UUID',
    version: '00.00.000',
    content: 'canonical content with same identity',
    requestId: 'stable caller request identity',
    expectedActor: 'online user UUID',
    expectedEnvironment: 'exact project origin',
  },
  'identity-preflight': {
    target:
      'canonical Product flow, Waste flow, or Process dataset ({ flowDataSet } or { processDataSet }); Elementary flow is excluded',
    expectedActor: 'exact actor UUID',
    expectedEnvironment: 'exact https: or loopback http: project origin',
    candidates:
      'array of candidate entries ({ id, version, stateCode, summary, contentDigest or content })',
    searchCoverage:
      '{ scope: "current-user"|"public"|"combined", queries: [...], returned, total, truncated, candidateBudget, sufficientForAdmission, unsearchedNote }',
    issuedAt: 'optional ISO-8601 UTC timestamp (default now, not future)',
    expiresAt:
      'optional ISO-8601 UTC expiry (max 86400s after issuedAt; mutually exclusive with freshnessWindowSeconds)',
    freshnessWindowSeconds: 'optional integer 1..86400 (default 3600)',
  },
  'identity-verdict': {
    preflight: 'verified tiangong-lca.identity-preflight.v1 artifact',
    decision: 'distinct | reuse',
    reusedTarget:
      'required { id, version, contentDigest } matching a preflight candidate when decision is reuse; omitted/null when distinct',
    reviewer:
      '{ kind: "human", reviewerId, reviewedAt } (default) or { kind: "preauthorized_agent", reviewerId, reviewedAt, agentId, authorizationRef, hostContractPin } (Product/Waste Flow explicit opt-in only)',
    candidateDispositions:
      'exhaustive 1-to-1 array [{ id, version, disposition: "distinct"|"reuse", reason, evidenceRefs? }] covering every preflight candidate',
    partialSearchAcknowledgment:
      'required non-empty acknowledgment disclosing that bounded search is not a full-catalogue proof of absence',
    allowPreauthorizedAgentProfile:
      'optional boolean opt-in enabling preauthorized_agent provenance on Product/Waste Flow only; default false',
  },
  save: {
    id: 'UUID',
    version: '00.00.000',
    content: 'complete candidate content',
    expectedContent:
      'complete previously read content; ordinary save uses server CAS, Model save uses a preflight check with transactional service update',
    requestId: 'stable caller request identity',
    expectedActor: 'online user UUID',
    expectedEnvironment: 'exact project origin',
  },
  delete: {
    id: 'UUID',
    version: '00.00.000',
    expectedContent: 'complete previously read draft content',
    requestId: 'stable caller request identity',
    expectedActor: 'online user UUID',
    expectedEnvironment: 'exact project origin',
  },
  diff: { before: 'canonical content', after: 'canonical content' },
  patch: {
    content: 'canonical content',
    expectedDigest: 'SHA-256 of JSON.stringify(content)',
    operations: [
      {
        op: 'test|add|replace|remove',
        path: '/JSON/pointer',
        value: 'JSON value',
        basis: 'reason/evidence (required for changes)',
      },
    ],
  },
  'translations extract': {
    content: 'canonical content',
    sourceLanguage: 'en',
    targetLanguage: 'zh',
  },
  'translations apply': {
    content: 'canonical content',
    sourceDigest: 'digest returned by extract',
    sourceLanguage: 'en',
    targetLanguage: 'zh',
    translations: [
      {
        path: '/field',
        sourceText: 'unchanged source text',
        text: 'given translation',
        basis: 'evidence',
      },
    ],
  },
  statistics: {
    scope: 'visible (default) or current-user',
    owner: 'optional exact visible owner',
    stateCodes: 'optional distinct integer states; omitted means all visible states',
    groupBy: 'state and/or classification; default [state]',
    maxRows: '1..100000; default 10000; incomplete scans return partial',
  },
  prepare: {
    model: { file: 'canonical Model JSON path' },
    datasets: [{ file: 'canonical supporting Dataset JSON path' }],
    backgrounds: [{ file: 'complete Process get-result --kind lci artifact' }],
    methods: [{ id: 'LCIA method UUID', version: 'exact version' }],
    amount: 'positive functional amount; default 1',
    cutoffs: 'explicit declared unconnected ports; default []',
    limits: 'optional native resource budgets',
    allowRemoteLookup: 'false by default; true fetches missing exact numerical dependencies only',
  },
  calculate: {
    file: 'complete lca.model-input.v1 JSON from prepare',
    engine: 'native executable; or TIANGONG_LCA_MODEL_ENGINE',
    staticCache: 'LCIA factor directory; environment or saved setup configuration',
    outputDir: 'new local Run directory',
    timeoutMs: 'whole-process deadline; default 120000',
  },
  preflight: {
    input: 'complete lca.model-input.v1 JSON path',
    engine: 'native executable; or TIANGONG_LCA_MODEL_ENGINE',
    staticCache: 'LCIA factor directory; environment or saved setup configuration',
    timeoutMs: 'whole-process deadline; default 120000',
    maxInputBytes: 'maximum input byte budget; default 4194304',
  },
  graph: { content: 'canonical Model content' },
  'build-resulting-process': {
    source_model: 'explicit model content or json_ordered_path',
    projection: 'explicit reference output/projection/allocation',
    process_sources:
      'exact Process JSON files/catalog; allow_remote_lookup enables exact Process and Flow reads',
    semantic_context:
      '{flow_documents: [...]} of exact Flow documents for canonical exchange descriptions in local builds',
  },
  'result-group': {
    action: 'inspect | save | recover',
    modelId: 'exact Model UUID',
    version: 'exact Model version',
    save: {
      baseline: 'path to an inspect artifact for editing, or null for creation',
      generation: 'build-resulting-process request with the edited Model and exact source inputs',
    },
    recover: 'Pass the original recovery input file returned by save.',
  },
};
function actionExample(type: DatasetType, action: CanonicalDatasetAction): string {
  const command = `tiangong-lca dataset ${type} ${action}`;
  const id = '00000000-0000-4000-8000-000000000001';
  switch (action) {
    case 'download-attachments':
      return `${command} --id ${id} --version 01.00.000 --output ./attachments --json`;
    case 'prepare':
      return `${command} --input request.json --output input.json --json`;
    case 'calculate':
      return `${command} --file input.json --engine model_calculate --static-cache ./lcia-cache --output-dir ./run-1 --json`;
    case 'preflight':
      return `${command} --input input.json --static-cache ./lcia-cache --json`;
    case 'results':
    case 'get-result':
    case 'get':
      return `${command} --id ${id} --version 01.00.000 --json`;
    case 'versions':
      return `${command} --id ${id} --limit 20 --json`;
    case 'list':
      return `${command} --limit 20 --json`;
    case 'search':
      return `${command} --query electricity --limit 20 --json`;
    case 'contract':
    case 'statistics':
      return `${command} --json`;
    case 'validate':
    case 'list-references':
      return `${command} --input content.json --json`;
    case 'admit':
      return `${command} --input ./processes --reference-documents ./references.json --json`;
    case 'check-elementary-directions':
      return `${command} --input direction-check-request.json --json`;
    case 'compare':
      return `${command} --input comparison-request.json --json`;
    case 'triage':
      return `${command} --input triage-request.json --json`;
    case 'identity-preflight':
      return `${command} --input preflight-request.json --output preflight.json --json`;
    case 'identity-verdict':
      return `${command} --input verdict-request.json --output verdict.json --json`;
    case 'create':
    case 'save':
    case 'delete':
    case 'upload-attachments':
      return `${command} --input request.json --dry-run --json`;
    default:
      return `${command} --input request.json --json`;
  }
}
export function requestShapeFor(type: DatasetType, action: CanonicalDatasetAction): unknown {
  if (action === 'create' && (type === 'flow' || type === 'process')) {
    return {
      ...(requestShapes.create as Record<string, unknown>),
      identityPreflight:
        'optional tiangong-lca.identity-preflight.v1 artifact (Product/Waste Flow and Process create only)',
      identityVerdict:
        'optional tiangong-lca.identity-verdict.v1 receipt (Product/Waste Flow and Process create only; required for manual_review or --require-identity-verdict)',
      allowPreauthorizedAgentProfile:
        'optional boolean opt-in for preauthorized_agent reviewer provenance on Product/Waste Flow create only; default false',
    };
  }
  return requestShapes[action] ?? null;
}

export function help(type: DatasetType, action?: CanonicalDatasetAction) {
  return {
    schemaVersion: 1,
    command: `dataset ${type}${action ? ` ${action}` : ''}`,
    implementedActions: actionsFor(type),
    unavailableActions: Object.fromEntries(
      Object.keys(flags)
        .filter((name) => !actionsFor(type).includes(name as CanonicalDatasetAction))
        .map((name) => [name, 'Not exposed for this type by the current service interface.']),
    ),
    aliases: type === 'model' ? { aggregate: 'build-resulting-process' } : {},
    options: [...commonFor(action), ...(action ? actionFlags(type, action) : [])],
    request: action ? requestShapeFor(type, action) : null,
    result: {
      schemaVersion: 1,
      fields: [
        'operation',
        'status',
        'outcome',
        'summary',
        'data',
        'context',
        'completeness',
        'artifacts',
        'warnings',
        'error',
        'nextActions',
        'replyTemplate',
      ],
    },
    effects:
      action === 'download-attachments'
        ? 'Read one visible Source version and its authorized ../external_docs/ files. Create a new directory only on complete success. data.files lists source_uri, path, bytes, sha256 and content_type. External links and redirects are refused.'
        : action === 'compare'
          ? 'Strictly offline and read-only. Compares a proposed canonical Source against supplied candidate versions, reporting normalized identifier equivalence, own vs cited vs ambiguous roles, edition differences, bibliographic conflicts, attachment diffs, and bounded coverage without selecting a winner or mutating datasets.'
          : action === 'triage'
            ? 'Strictly local inventory_triage.v1 diagnostics powered by @tiangong-lca/tidas-sdk. Default mode is read-only and performs no save. Explicit --apply mutates only a local candidate copy after all preimages verify atomically and never saves remotely.'
            : action === 'check-elementary-directions'
              ? 'Strictly offline and read-only. Validates elementary-flow canonical roles, Worker-aligned single-direction consistency across exact Flow UUIDs, and frozen editor/public scope manifests without mutating payloads or reversing signs/directions.'
              : action === 'identity-preflight'
                ? 'Strictly read-only. Emits a deterministic content-bound tiangong-lca.identity-preflight.v1 snapshot binding target content, actor, environment, canonical candidate set, bounded search coverage, and freshness window without mutating datasets.'
                : action === 'identity-verdict'
                  ? 'Strictly read-only. Emits a deterministic content-bound tiangong-lca.identity-verdict.v1 receipt binding reviewer provenance, exhaustive per-candidate dispositions, partial-search acknowledgment, and distinct/reuse decision without mutating datasets.'
                  : action === 'result-group'
                    ? 'Inspect and recover are read-only. Save computes and persists one exact Model and its complete result group using the guarded service.'
                    : 'Reads and local processing do not save, review or publish datasets. Mutations are explicit.',
    defaults:
      action === 'validate'
        ? { checks: type === 'lciamethod' ? ['schema'] : ['schema', 'business'] }
        : action === 'admit'
          ? { allowUnknownAnnual: false }
          : action === 'triage'
            ? { apply: false }
            : action === 'search'
              ? { limit: 20, scope: 'current-user' }
              : action && ['list', 'versions', 'list-references'].includes(action)
                ? { limit: 20 }
                : action === 'statistics'
                  ? { scope: 'visible', groupBy: ['state'], maxRows: 10000 }
                  : action === 'create' && (type === 'flow' || type === 'process')
                    ? { dryRun: false, requireIdentityVerdict: false }
                    : action && ['create', 'save', 'delete', 'upload-attachments'].includes(action)
                      ? { dryRun: false }
                      : {},
    limitations:
      action === 'calculate'
        ? [
            'Local complete inputs only; no login, network lookup, upload or retry. Use setup model-calculation to verify and save installed engine/cache paths. Explicit flags override environment then saved configuration. Source input is copied into the new Run. timeout-ms is a whole-process deadline; limits.timeoutMs bounds numerical preparation/execution.',
          ]
        : action === 'preflight'
          ? [
              'Local preflight only; invokes model_calculate --preflight without creating any Run directory or performing network access. Reports readiness, blockers, and per-method unmatched elementary flows; returns non-zero when blocked.',
            ]
          : action === 'prepare'
            ? [
                'Requires --output. File selections are relative to the request file. Preparation resolves numerical dependencies, without calculating or selecting providers. Methods/factors are checked by the explicitly configured engine at calculation time. Backgrounds replace original Process inventories.',
              ]
            : action === 'get-result'
              ? [
                  'Read overview (default), lci or lcia. LCI requires --output and reads all pages; --max-items defaults to 100000. Use --result-id only to disambiguate results. Service bindings and one bounded whole-read restart are automatic.',
                ]
              : action === 'results'
                ? [
                    'List published direct results for one exact Process version. No calculation is started.',
                  ]
                : action === 'search'
                  ? [
                      'Search scope: current-user (default) or public (state 100). Flow/Process search matches exact versions; other types use the service candidate version policy. Cursors are not supported; narrow the query.',
                    ]
                  : action === 'validate'
                    ? [
                        'Remote reference relationship checks require independently selected evidence.',
                      ]
                    : action === 'admit'
                      ? [
                          'Strictly offline with zero network calls. Evaluates schema, content hygiene, flow-name admission (against --reference-documents), batch duplicate/version collisions, and annualSupplyOrProductionVolume. --allow-unknown-annual enables process-metadata-unknown-annual.v1 only for explicit [] and emits ruleVerification: false.',
                        ]
                      : action === 'compare'
                        ? [
                            'Operates only on supplied canonical Source documents and declared bounded coverage metadata. Matches apply only to the exact compared candidate version and never transfer silently to other versions. Never claims absence outside the checked scope, selects a winner, merges records, or changes create semantics.',
                          ]
                        : action === 'triage'
                          ? [
                              'Delegates directly to @tiangong-lca/tidas-sdk inventory_triage.v1 so normalized inputs yield identical rule, state, evidence, and pointers across SDK and CLI. Explicit --apply requires raw document input and rejects stale references, missing paths, or preimage drift with zero writes.',
                            ]
                          : action === 'check-elementary-directions'
                            ? [
                                'Requires explicit exact Flow evidence and a frozen editor or public_release scope manifest to certify readiness; never defaults to newest/public-only rows, reads foreign drafts, or flips directions/signs. Direction QA passing never proves publication reference closure.',
                              ]
                            : action === 'identity-preflight'
                              ? [
                                  'Supports Product flow, Waste flow, and Process only; Elementary flow is explicitly excluded. Bounded search coverage always declares completeCatalogueSearched: false and globalAbsenceProven: false. Validity windows are capped at 86400 seconds.',
                                ]
                              : action === 'identity-verdict'
                                ? [
                                    'Supports Product flow, Waste flow, and Process only; Elementary flow is explicitly excluded. Fails closed on insufficient search coverage. Requires human provenance by default; preauthorized_agent requires explicit Product/Waste Flow opt-in with authorizationRef, agentId, and hostContractPin and never masquerades as human. reuse verdicts never authorize create.',
                                  ]
                                : action && ['create', 'save', 'delete'].includes(action)
                                  ? [
                                      'Unavailable server protections fail explicitly before mutation.',
                                    ]
                                  : [],
    errors: {
      0: 'completed or accepted',
      1: 'business failure, partial/incomplete or unknown result',
      2: 'invalid input or unsupported capability',
    },
    examples: action
      ? [actionExample(type, action)]
      : [
          `tiangong-lca dataset ${type} contract --json`,
          `tiangong-lca dataset ${type} validate --input content.json --json`,
        ],
  };
}

export function datasetHelpOutput(
  type: DatasetType,
  action: CanonicalDatasetAction | undefined,
  json: boolean,
): CommandIO {
  const manifest = help(type, action);
  return {
    exitCode: 0,
    stdout: json ? `${JSON.stringify(manifest)}\n` : renderCommandHelp(manifest),
    stderr: '',
  };
}
export function translationsHelp(type: DatasetType, args: string[], json: boolean): CommandIO {
  parseArgs({
    args,
    strict: true,
    allowPositionals: false,
    options: { help: { type: 'boolean', short: 'h' }, json: { type: 'boolean' } },
  });
  const manifest = {
    schemaVersion: 1,
    command: `dataset ${type} translations`,
    implementedActions: ['extract', 'apply'],
    options: ['--help', '--json'],
    effects:
      'Extract translation positions or apply supplied translations to candidate content. Neither action saves the dataset.',
    examples: [
      `tiangong-lca dataset ${type} translations extract --help`,
      `tiangong-lca dataset ${type} translations apply --help --json`,
    ],
  };
  return {
    exitCode: 0,
    stdout: json ? `${JSON.stringify(manifest)}\n` : renderCommandHelp(manifest),
    stderr: '',
  };
}
