import { renderMainHelp, parseCommandLine } from './commands/root.js';
import { composeCliDeps } from './cli-composition.js';
import type { ResolvedCliDeps } from './cli-deps.js';
import { extractOfflineFlag, normalizeRootArguments } from './commands/root-arguments.js';
import { runLibraryCommand } from './commands/library.js';
import { createLibraryPorts } from './adapters/library.js';
import { runDatasetCommand, runDatasetHelp } from './commands/dataset.js';
import { createDatasetPorts } from './adapters/dataset.js';
import { datasetTypes } from './application/dataset-types.js';
import {
  createBatchApplyRunner,
  runDatasetBatchApplyCommand,
} from './commands/dataset-batch-apply.js';
import { createDatasetBatchApplyPorts, loadBatchManifest } from './adapters/dataset-batch-apply.js';
import { runReviewCommand } from './commands/review.js';
import { reviewCapabilities } from './adapters/review-capabilities.js';
import { reviewPackage } from './adapters/review-package.js';
import { reviewWorkload } from './adapters/review-workload.js';
import { reviewReader } from './adapters/review-read.js';
import { reviewWriter } from './adapters/review-write.js';
import { reviewMaterials } from './adapters/review-materials.js';
import { runAuthCommand } from './commands/auth.js';
import { runReportCommand } from './commands/report.js';
import { runSetupCommand } from './commands/setup.js';
import { setupLocalModel } from './adapters/model-install.js';
import { runCalculationCommand } from './commands/calculation.js';
import { readLocalCalculation } from './adapters/calculation.js';
import { runDoctorCommand } from './commands/doctor.js';
import { doctorPorts } from './adapters/doctor.js';
import { runClassificationCommand } from './commands/classification.js';
import { rootHelp } from './commands/help.js';
import { runRuntimeCommand } from './commands/runtime/command.js';
import { runPcrCommand } from './commands/pcr.js';
import { runStudyCommand } from './commands/study.js';
import { readRuntimeEnv } from './lib/config/env.js';
import { CliError } from './shared/errors.js';
import { loadCliPackageVersion } from './lib/platform/package-version.js';

import { cliFailure, type CliDeps, type CliResult } from './cli-deps.js';
import { executeAuthService } from './commands/auth-service.js';
import { executeReleaseCommand } from './commands/release.js';
import { executeAdminCommand } from './commands/admin.js';
import { executePackageTool } from './commands/package-tools.js';
import { executeClassificationMaintenance } from './commands/classification-maintenance.js';
import { executeMaintenanceCommand } from './commands/maintenance.js';
import {
  isRetiredDatasetAction,
  isRetiredRootCommand,
  suggestionNextActions,
} from './commands/command-suggestions.js';
export type { CliDeps, CliResult } from './cli-deps.js';

const ROOT_COMMANDS = [
  'setup',
  'calculation',
  'library',
  'report',
  'doctor',
  'auth',
  'dataset',
  'review',
  'study',
  'release',
  'runtime',
  'pcr',
  'validation',
  'admin',
] as const;

const CORE_HELP_COMMANDS = new Set([
  'setup',
  'calculation',
  'library',
  'report',
  'doctor',
  'auth',
  'dataset',
  'review',
]);

const DATASET_SUBCOMMANDS = [
  ...datasetTypes,
  'classification',
  'maintenance',
  'import-lca',
  'batch-apply',
] as const;

function hasJsonFlagBeforeSeparator(argv: string[]): boolean {
  const separator = argv.indexOf('--');
  const slice = separator === -1 ? argv : argv.slice(0, separator);
  return slice.includes('--json');
}

function unknownCommand(
  command: string,
  subcommand: string | undefined,
  emitJsonStdout: boolean,
): CliResult {
  const selected = subcommand ? `${command} ${subcommand}` : command;
  const error = new CliError(`Unknown command '${selected}'. Inspect tiangong-lca --help --json.`, {
    code: 'UNKNOWN_COMMAND',
    exitCode: 2,
  });
  if (
    isRetiredRootCommand(command) ||
    (command === 'dataset' && subcommand !== undefined && isRetiredDatasetAction(subcommand))
  ) {
    return cliFailure(error);
  }
  const suggestions =
    command === 'dataset' && subcommand !== undefined
      ? suggestionNextActions(
          subcommand,
          DATASET_SUBCOMMANDS,
          (candidate) =>
            `tiangong-lca dataset ${candidate} --help${['maintenance', 'import-lca'].includes(candidate) ? '' : ' --json'}`,
        )
      : suggestionNextActions(
          command,
          ROOT_COMMANDS,
          (candidate) =>
            `tiangong-lca ${candidate} --help${CORE_HELP_COMMANDS.has(candidate) ? ' --json' : ''}`,
        );
  const nextActions = [
    ...suggestions,
    {
      description: 'Inspect available commands.',
      command: 'tiangong-lca --help --json',
    },
  ];
  return cliFailure(error, { emitJsonStdout, nextActions });
}

export async function executeCli(argv: string[], input: CliDeps): Promise<CliResult> {
  const { argv: strippedArgv, offline: argvOffline } = extractOfflineFlag(argv);
  const deps = composeCliDeps({ ...input, offline: input.offline === true || argvOffline });
  argv = normalizeRootArguments(strippedArgv);
  if (
    argv.includes('--json') &&
    argv.every((arg) => ['help', '--help', '-h', '--json'].includes(arg))
  )
    return rootHelp(renderMainHelp(deps.dotEnvStatus));

  if (argv[0] === 'auth')
    return runAuthCommand(
      argv.slice(1),
      (args) => {
        const subcommand = args[0] && !args[0].startsWith('-') ? args[0] : null;
        return executeAuthService(subcommand, subcommand ? args.slice(1) : args, deps);
      },
      readRuntimeEnv(deps.env).apiBaseUrl,
    );
  return executeCore(argv, deps);
}
async function executeCore(argv: string[], deps: ResolvedCliDeps): Promise<CliResult> {
  const emitJsonStdout = hasJsonFlagBeforeSeparator(argv);
  try {
    if (argv[0] === 'dataset' && (!argv[1] || argv[1].startsWith('-')))
      return runDatasetHelp(argv.slice(1));
    if (argv[0] === 'dataset' && argv[1] === 'batch-apply')
      return await runDatasetBatchApplyCommand(
        argv.slice(2),
        createBatchApplyRunner(loadBatchManifest, (manifestDir, checkpointPath) =>
          createDatasetBatchApplyPorts({
            manifestDir,
            checkpointPath,
            env: deps.env,
            fetchImpl: deps.fetchImpl,
          }),
        ),
      );
    if (argv[0] === 'report') return runReportCommand(argv.slice(1), deps.writeResearchReportImpl);
    if (argv[0] === 'setup')
      return runSetupCommand(argv.slice(1), (request) => setupLocalModel(request, deps.env));
    if (argv[0] === 'calculation')
      return runCalculationCommand(argv.slice(1), readLocalCalculation);
    if (argv[0] === 'library')
      return await runLibraryCommand(
        argv.slice(1),
        createLibraryPorts({
          env: deps.env,
          fetchImpl: deps.fetchImpl,
          convertLca: deps.runDatasetImportLcaConvertImpl,
        }),
      );
    if (argv[0] === 'review')
      return await runReviewCommand(argv.slice(1), reviewReader(deps.env, deps.fetchImpl), {
        capabilities: reviewCapabilities(deps.env, deps.fetchImpl),
        package: reviewPackage(deps.env, deps.fetchImpl),
        workload: reviewWorkload(deps.env, deps.fetchImpl),
        mutate: reviewWriter(deps.env, deps.fetchImpl),
        materials: reviewMaterials(deps.env, deps.fetchImpl),
      });
    if (argv[0] === 'dataset' && datasetTypes.includes(argv[1] as (typeof datasetTypes)[number])) {
      return await runDatasetCommand(
        argv.slice(1),
        createDatasetPorts(deps.env, deps.fetchImpl),
        undefined,
        deps.offline,
      );
    }
    if (
      argv[0] === 'dataset' &&
      argv[1] === 'classification' &&
      !['audit', 'apply'].includes(argv[2] ?? '')
    )
      return runClassificationCommand(argv.slice(2), {
        children: deps.runDatasetClassificationChildrenImpl,
        path: deps.runDatasetClassificationPathImpl,
      });
    const { flags, command, subcommand, commandArgs } = parseCommandLine(argv);
    if (flags.version)
      return { exitCode: 0, stdout: `${loadCliPackageVersion(import.meta.url)}\n`, stderr: '' };
    if (!command || command === 'help' || flags.help)
      return { exitCode: 0, stdout: `${renderMainHelp(deps.dotEnvStatus)}\n`, stderr: '' };
    const handlers: Record<string, () => CliResult | Promise<CliResult>> = {
      runtime: () =>
        runRuntimeCommand(subcommand, commandArgs, undefined, deps.fetchImpl, deps.env),
      pcr: () => runPcrCommand(subcommand, commandArgs, deps.fetchImpl, deps.env),
      study: () => runStudyCommand(subcommand, commandArgs, deps.fetchImpl, deps.env),
      doctor: () =>
        runDoctorCommand(commandArgs, doctorPorts(deps.env, deps.dotEnvStatus, deps.fetchImpl)),
      dataset: () => {
        if (subcommand === 'maintenance') return executeMaintenanceCommand(commandArgs, deps);
        if (subcommand === 'classification')
          return executeClassificationMaintenance(commandArgs, deps);
        if (subcommand === 'import-lca')
          return executePackageTool(command, subcommand, commandArgs, deps);
        return unknownCommand(command, subcommand!, emitJsonStdout);
      },
      validation: () => executePackageTool(command, subcommand, commandArgs, deps),
      release: () => executeReleaseCommand(subcommand, commandArgs, deps),
      admin: () => executeAdminCommand(subcommand, commandArgs, deps),
    };
    if (Object.hasOwn(handlers, command)) return await handlers[command]();
    return unknownCommand(command, subcommand ?? undefined, emitJsonStdout);
  } catch (error) {
    return cliFailure(error, { emitJsonStdout });
  }
}
