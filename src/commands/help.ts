import { reviewActions } from './review.js';
import { libraryActions } from './library.js';
import { datasetTypes, actionsFor } from '../application/dataset-types.js';
import type { CommandIO } from '../shared/command-result.js';

type CommandMetadataEntry = {
  description: string;
  subcommands: string[];
  machineHelp: boolean;
  examples: string[];
};

export function rootHelp(usage: string): CommandIO {
  const processActions = actionsFor('process');
  const commandMetadata: Record<string, CommandMetadataEntry> = {
    setup: {
      description: 'Install or inspect local model-calculation engine and LCIA static cache.',
      subcommands: ['model-calculation'],
      machineHelp: true,
      examples: ['tiangong-lca setup model-calculation --check --json'],
    },
    calculation: {
      description: 'Inspect local calculation Runs, LCI/LCIA results, and scenario comparisons.',
      subcommands: ['get', 'result', 'compare'],
      machineHelp: true,
      examples: ['tiangong-lca calculation result --dir ./run-1 --kind lcia --json'],
    },
    library: {
      description:
        'Stateless local SQLite background library indexing, offline EN/CJK search, inspection, LCI export, and public TianGong pull.',
      subcommands: [...libraryActions],
      machineHelp: true,
      examples: [
        'tiangong-lca library import --input ./source.zip --library-dir ./lib --json',
        'tiangong-lca library search --library-dir ./lib --query electricity --json',
        'tiangong-lca library inspect --library-dir ./lib --process-id <uuid> --json',
        'tiangong-lca library export-lci --library-dir ./lib --process-id <uuid> --output ./bg.json --json',
        'tiangong-lca library pull-tiangong --output-dir ./lib --process-id <uuid> --json',
      ],
    },
    report: {
      description: 'Render explicit research JSON into an offline interactive HTML report.',
      subcommands: ['render'],
      machineHelp: true,
      examples: ['tiangong-lca report render --input report.json --output report.html --json'],
    },
    doctor: {
      description: 'Inspect local runtime/configuration and optional public Auth health.',
      subcommands: ['--online'],
      machineHelp: true,
      examples: ['tiangong-lca doctor --json', 'tiangong-lca doctor --online --json'],
    },
    auth: {
      description: 'Manage local OAuth PKCE sessions and live redacted identity proofs.',
      subcommands: ['login', 'status', 'whoami', 'doctor-auth', 'logout', 'identity-receipt'],
      machineHelp: true,
      examples: [
        'tiangong-lca auth login --expect-email user@example.com --prompt-login --json',
        'tiangong-lca auth whoami --json',
        'tiangong-lca auth identity-receipt --json',
      ],
    },
    dataset: {
      description:
        'Typed dataset discovery, offline admission, content editing, single-process batch writes, and guarded maintenance.',
      subcommands: [...datasetTypes, 'classification', 'maintenance', 'import-lca', 'batch-apply'],
      machineHelp: true,
      examples: [
        'tiangong-lca dataset flow search --query electricity --json',
        'tiangong-lca dataset process get --id <id> --version <version> --output process.json --json',
        'tiangong-lca dataset process validate --input process.json --json',
        'tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json',
        'tiangong-lca dataset process triage --input triage-request.json --json',
        'tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json',
        'tiangong-lca dataset model aggregate --help --json',
        'tiangong-lca dataset source compare --input comparison-request.json --json',
        'tiangong-lca dataset source download-attachments --id <uuid> --version 01.00.000 --output ./attachments --json',
      ],
    },
    'dataset process admit': {
      description:
        'Offline consolidated Process admission report (schema, hygiene, flow names, collisions, annual volume, and optional process-metadata-unknown-annual.v1).',
      subcommands: [],
      machineHelp: true,
      examples: [
        'tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json',
        'tiangong-lca dataset process triage --input triage-request.json --json',
        'tiangong-lca dataset process admit --input ./processes --allow-unknown-annual --json',
      ],
    },
    'dataset batch-apply': {
      description:
        'Single-process keep-alive batch create/save/delete from a JSON/JSONL manifest with resumable checkpointing, server CAS, and optional readback.',
      subcommands: [],
      machineHelp: true,
      examples: [
        'tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json',
        'tiangong-lca dataset batch-apply --manifest ./manifest.jsonl --concurrency 4 --checkpoint ./checkpoint.jsonl --readback --json',
      ],
    },
    'dataset maintenance': {
      description:
        'Current-user RLS-scoped row maintenance planning, guarded apply, verification, and account clearing.',
      subcommands: ['plan', 'apply', 'verify', 'clear-account'],
      machineHelp: false,
      examples: [
        'tiangong-lca dataset maintenance plan --scope ./scope.json --operation delete_drafts --out-dir ./plan --json',
        'tiangong-lca dataset maintenance verify --plan ./plan/plan.json --json',
      ],
    },
    'dataset import-lca': {
      description: 'Convert external LCA source packages through the native Rust tidas importer.',
      subcommands: ['convert'],
      machineHelp: false,
      examples: [
        'tiangong-lca dataset import-lca convert --input ./source.zip --output-dir ./imported --json',
      ],
    },
    'dataset classification': {
      description:
        'Browse classification trees locally and audit/apply classification maintenance.',
      subcommands: ['children', 'path', 'audit', 'apply'],
      machineHelp: true,
      examples: ['tiangong-lca dataset classification children --type process --json'],
    },
    review: {
      description: 'Submit, inspect, comment on, and record decisions for dataset reviews.',
      subcommands: reviewActions,
      machineHelp: true,
      examples: [
        'tiangong-lca review capabilities --json',
        'tiangong-lca review list --role reviewer --queue pending --json',
        'tiangong-lca review draft save --input draft.json --dry-run --json',
        'tiangong-lca review list --role submitter --json',
        'tiangong-lca review --help --json',
      ],
    },
    study: {
      description: 'Versioned hosted LCA Study lifecycle, calculations, reporting, and exports.',
      subcommands: [
        'capabilities',
        'create',
        'get',
        'list',
        'resources',
        'archive',
        'run',
        'task',
        'request',
      ],
      machineHelp: false,
      examples: ['tiangong-lca study capabilities --json'],
    },
    release: {
      description:
        'Authenticated LCI/LCIA data-release preparation, upload, publication, and downloads.',
      subcommands: [
        'prepare',
        'upload',
        'finalize',
        'approve',
        'publish',
        'readback-verify',
        'unpublish',
        'status',
        'current',
        'calculation-bundle',
        'calculation-artifact',
        'artifact-download',
      ],
      machineHelp: false,
      examples: ['tiangong-lca release current --json'],
    },
    runtime: {
      description:
        'Inspect and manage installed CLI/Node/runtime descriptors, leases, and host exec.',
      subcommands: ['describe', 'ensure', 'status', 'prune', 'lease-release', 'exec'],
      machineHelp: false,
      examples: ['tiangong-lca runtime describe --json'],
    },
    pcr: {
      description: 'Manage pinned task PCR content snapshots and shell-free PCR execution.',
      subcommands: ['snapshot', 'exec'],
      machineHelp: false,
      examples: ['tiangong-lca pcr snapshot status --task-dir ./task --cache-dir ./cache --json'],
    },
    validation: {
      description: 'Validate a local TIDAS package directory.',
      subcommands: ['run'],
      machineHelp: false,
      examples: ['tiangong-lca validation run --input-dir ./tidas-package --json'],
    },
    admin: {
      description: 'Authorized administrative remote commands.',
      subcommands: ['embedding-run'],
      machineHelp: false,
      examples: ['tiangong-lca admin embedding-run --input ./job.json --dry-run --json'],
    },
  };

  const examples = [
    'tiangong-lca auth login --expect-email user@example.com --prompt-login --json',
    'tiangong-lca auth whoami --json',
    'tiangong-lca auth identity-receipt --json',
    'tiangong-lca dataset flow search --query electricity --json',
    'tiangong-lca dataset process get --id <id> --version <version> --output process.json --json',
    'tiangong-lca dataset process validate --input process.json --json',
    'tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json',
    'tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json',
    'tiangong-lca dataset maintenance plan --scope ./scope.json --operation delete_drafts --out-dir ./plan --json',
    'tiangong-lca dataset import-lca convert --input ./source.zip --output-dir ./imported --json',
    'tiangong-lca dataset model aggregate --help --json',
    'tiangong-lca dataset model preflight --input input.json --static-cache ./lcia-cache --json',
    'tiangong-lca library search --library-dir ./lib --query electricity --json',
    'tiangong-lca review --help --json',
  ];

  const manifest = {
    schemaVersion: 1,
    command: 'tiangong-lca',
    globalOptions: {
      '--offline':
        'Block all remote HTTP/Supabase network requests and fail closed with CLI_OFFLINE_NETWORK_BLOCKED (exit code 69).',
    },
    commands: {
      setup: ['model-calculation'],
      calculation: ['get', 'result', 'compare'],
      library: [...libraryActions],
      report: ['render'],
      doctor: ['local diagnostics', '--online selected Auth health'],
      auth: ['login', 'status', 'whoami', 'doctor-auth', 'logout', 'identity-receipt'],
      dataset: {
        ...Object.fromEntries(datasetTypes.map((type) => [type, actionsFor(type)])),
        process: processActions,
        classification: ['children', 'path', 'audit', 'apply'],
        maintenance: ['plan', 'apply', 'verify', 'clear-account'],
        'import-lca': ['convert'],
        'batch-apply': ['--manifest', '--concurrency', '--checkpoint', '--dry-run', '--readback'],
      },
      review: reviewActions,
      study: 'Existing versioned Study protocol; inspect study --help',
      release: 'Existing release command protocol; inspect release --help',
    },
    commandMetadata,
    examples,
    runtimeSupport: [
      'runtime describe|ensure|status|prune|lease-release|exec',
      'pcr snapshot ensure|status',
      'pcr exec',
    ],
    packageTools: ['dataset import-lca convert', 'validation run'],
    outputProtocols: {
      core: {
        commands: [
          'setup',
          'calculation',
          'library',
          'report',
          'doctor',
          'auth',
          'dataset',
          'review',
        ],
        machineHelp: true,
        results: 'Shared result on stdout; stable structured errors.',
      },
      study: {
        machineHelp: false,
        results:
          'Versioned Study result on stdout; structured errors emitted on stdout when --json is passed (and preserved on stderr). Inspect study --help and the Study contract.',
      },
      runtime: {
        machineHelp: false,
        results: 'Runtime descriptor/manager schemas; exec preserves child stdout/stderr.',
      },
      pcr: {
        machineHelp: false,
        results: 'Pinned snapshot results; exec preserves child stdout/stderr.',
      },
      release: { machineHelp: false, results: 'Existing Release result/error/recovery contract.' },
      specializedTools: {
        commands: [
          'dataset maintenance',
          'dataset classification audit|apply',
          'dataset import-lca',
          'validation',
          'admin',
        ],
        machineHelp: false,
        results: 'Existing specialized report/error contracts with --json stdout error parity.',
      },
    },
    discovery:
      'Use core <command> --help --json for inputs, effects, limits and recovery; retained protocols use their documented help modes. Help does not execute a business operation.',
    result:
      'Core results carry actual scope, context, nextActions and an installed Markdown replyTemplate; Release and child process protocols retain their existing contracts.',
    usage,
  };
  return {
    exitCode: 0,
    stdout: `${JSON.stringify(manifest)}\n`,
    stderr: '',
  };
}
