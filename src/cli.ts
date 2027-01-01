import { renderMainHelp, parseCommandLine } from './commands/root.js';
import { composeCliDeps } from './cli-composition.js';
import type { ResolvedCliDeps } from './cli-deps.js';
import { extractOfflineFlag, normalizeRootArguments } from './commands/root-arguments.js';
import { datasetTypes } from './application/dataset-types.js';
import { CliError } from './shared/errors.js';
import { loadModule } from './shared/lazy-import.js';
import { loadCliPackageVersion } from './lib/platform/package-version.js';

import { cliFailure, type CliDeps, type CliResult } from './cli-deps.js';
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
  ) {
    const { rootHelp } = await loadModule<typeof import('./commands/help.js')>(
      './commands/help.js',
      import.meta.url,
    );
    return rootHelp(renderMainHelp(deps.dotEnvStatus));
  }

  if (argv[0] === 'auth') {
    const [{ runAuthCommand }, { executeAuthService }, { readRuntimeEnv }] = await Promise.all([
      loadModule<typeof import('./commands/auth.js')>('./commands/auth.js', import.meta.url),
      loadModule<typeof import('./commands/auth-service.js')>(
        './commands/auth-service.js',
        import.meta.url,
      ),
      loadModule<typeof import('./lib/config/env.js')>('./lib/config/env.js', import.meta.url),
    ]);
    return runAuthCommand(
      argv.slice(1),
      (args) => {
        const subcommand = args[0] && !args[0].startsWith('-') ? args[0] : null;
        return executeAuthService(subcommand, subcommand ? args.slice(1) : args, deps);
      },
      readRuntimeEnv(deps.env).apiBaseUrl,
    );
  }
  return executeCore(argv, deps);
}

async function executeCore(argv: string[], deps: ResolvedCliDeps): Promise<CliResult> {
  const emitJsonStdout = hasJsonFlagBeforeSeparator(argv);
  try {
    if (argv[0] === 'dataset' && (!argv[1] || argv[1].startsWith('-'))) {
      const { runDatasetHelp } = await loadModule<typeof import('./commands/dataset.js')>(
        './commands/dataset.js',
        import.meta.url,
      );
      return runDatasetHelp(argv.slice(1));
    }
    if (argv[0] === 'dataset' && argv[1] === 'batch-apply') {
      const [
        { createBatchApplyRunner, runDatasetBatchApplyCommand },
        { createDatasetBatchApplyPorts, loadBatchManifest },
      ] = await Promise.all([
        loadModule<typeof import('./commands/dataset-batch-apply.js')>(
          './commands/dataset-batch-apply.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/dataset-batch-apply.js')>(
          './adapters/dataset-batch-apply.js',
          import.meta.url,
        ),
      ]);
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
    }
    if (argv[0] === 'report') {
      const { runReportCommand } = await loadModule<typeof import('./commands/report.js')>(
        './commands/report.js',
        import.meta.url,
      );
      return runReportCommand(argv.slice(1), deps.writeResearchReportImpl);
    }
    if (argv[0] === 'setup') {
      const [{ runSetupCommand }, { setupLocalModel }] = await Promise.all([
        loadModule<typeof import('./commands/setup.js')>('./commands/setup.js', import.meta.url),
        loadModule<typeof import('./adapters/model-install.js')>(
          './adapters/model-install.js',
          import.meta.url,
        ),
      ]);
      return runSetupCommand(argv.slice(1), (request) => setupLocalModel(request, deps.env));
    }
    if (argv[0] === 'calculation') {
      const [{ runCalculationCommand }, { readLocalCalculation }] = await Promise.all([
        loadModule<typeof import('./commands/calculation.js')>(
          './commands/calculation.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/calculation.js')>(
          './adapters/calculation.js',
          import.meta.url,
        ),
      ]);
      return runCalculationCommand(argv.slice(1), readLocalCalculation);
    }
    if (argv[0] === 'library') {
      const [{ runLibraryCommand }, { createLibraryPorts }] = await Promise.all([
        loadModule<typeof import('./commands/library.js')>(
          './commands/library.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/library.js')>(
          './adapters/library.js',
          import.meta.url,
        ),
      ]);
      return await runLibraryCommand(
        argv.slice(1),
        createLibraryPorts({
          env: deps.env,
          fetchImpl: deps.fetchImpl,
          convertLca: deps.runDatasetImportLcaConvertImpl,
        }),
      );
    }
    if (argv[0] === 'review') {
      const [
        { runReviewCommand },
        { reviewCapabilities },
        { reviewPackage },
        { reviewWorkload },
        { reviewReader },
        { reviewWriter },
        { reviewMaterials },
      ] = await Promise.all([
        loadModule<typeof import('./commands/review.js')>('./commands/review.js', import.meta.url),
        loadModule<typeof import('./adapters/review-capabilities.js')>(
          './adapters/review-capabilities.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/review-package.js')>(
          './adapters/review-package.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/review-workload.js')>(
          './adapters/review-workload.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/review-read.js')>(
          './adapters/review-read.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/review-write.js')>(
          './adapters/review-write.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/review-materials.js')>(
          './adapters/review-materials.js',
          import.meta.url,
        ),
      ]);
      return await runReviewCommand(argv.slice(1), reviewReader(deps.env, deps.fetchImpl), {
        capabilities: reviewCapabilities(deps.env, deps.fetchImpl),
        package: reviewPackage(deps.env, deps.fetchImpl),
        workload: reviewWorkload(deps.env, deps.fetchImpl),
        mutate: reviewWriter(deps.env, deps.fetchImpl),
        materials: reviewMaterials(deps.env, deps.fetchImpl),
      });
    }
    if (argv[0] === 'dataset' && datasetTypes.includes(argv[1] as (typeof datasetTypes)[number])) {
      const [{ runDatasetCommand }, { createDatasetPorts }] = await Promise.all([
        loadModule<typeof import('./commands/dataset.js')>(
          './commands/dataset.js',
          import.meta.url,
        ),
        loadModule<typeof import('./adapters/dataset.js')>(
          './adapters/dataset.js',
          import.meta.url,
        ),
      ]);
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
    ) {
      const { runClassificationCommand } = await loadModule<
        typeof import('./commands/classification.js')
      >('./commands/classification.js', import.meta.url);
      return runClassificationCommand(argv.slice(2), {
        children: deps.runDatasetClassificationChildrenImpl,
        path: deps.runDatasetClassificationPathImpl,
      });
    }
    const { flags, command, subcommand, commandArgs } = parseCommandLine(argv);
    if (flags.version)
      return { exitCode: 0, stdout: `${loadCliPackageVersion(import.meta.url)}\n`, stderr: '' };
    if (!command || command === 'help' || flags.help)
      return { exitCode: 0, stdout: `${renderMainHelp(deps.dotEnvStatus)}\n`, stderr: '' };
    const handlers: Record<string, () => CliResult | Promise<CliResult>> = {
      runtime: async () =>
        (
          await loadModule<typeof import('./commands/runtime/command.js')>(
            './commands/runtime/command.js',
            import.meta.url,
          )
        ).runRuntimeCommand(subcommand, commandArgs, undefined, deps.fetchImpl, deps.env),
      pcr: async () =>
        (
          await loadModule<typeof import('./commands/pcr.js')>('./commands/pcr.js', import.meta.url)
        ).runPcrCommand(subcommand, commandArgs, deps.fetchImpl, deps.env),
      study: async () =>
        (
          await loadModule<typeof import('./commands/study.js')>(
            './commands/study.js',
            import.meta.url,
          )
        ).runStudyCommand(subcommand, commandArgs, deps.fetchImpl, deps.env),
      doctor: async () => {
        const [{ runDoctorCommand }, { doctorPorts }] = await Promise.all([
          loadModule<typeof import('./commands/doctor.js')>(
            './commands/doctor.js',
            import.meta.url,
          ),
          loadModule<typeof import('./adapters/doctor.js')>(
            './adapters/doctor.js',
            import.meta.url,
          ),
        ]);
        return runDoctorCommand(
          commandArgs,
          doctorPorts(deps.env, deps.dotEnvStatus, deps.fetchImpl),
        );
      },
      dataset: async () => {
        if (subcommand === 'maintenance')
          return (
            await loadModule<typeof import('./commands/maintenance.js')>(
              './commands/maintenance.js',
              import.meta.url,
            )
          ).executeMaintenanceCommand(commandArgs, deps);
        if (subcommand === 'classification')
          return (
            await loadModule<typeof import('./commands/classification-maintenance.js')>(
              './commands/classification-maintenance.js',
              import.meta.url,
            )
          ).executeClassificationMaintenance(commandArgs, deps);
        if (subcommand === 'import-lca')
          return (
            await loadModule<typeof import('./commands/package-tools.js')>(
              './commands/package-tools.js',
              import.meta.url,
            )
          ).executePackageTool(command, subcommand, commandArgs, deps);
        return unknownCommand(command, subcommand!, emitJsonStdout);
      },
      validation: async () =>
        (
          await loadModule<typeof import('./commands/package-tools.js')>(
            './commands/package-tools.js',
            import.meta.url,
          )
        ).executePackageTool(command, subcommand, commandArgs, deps),
      release: async () =>
        (
          await loadModule<typeof import('./commands/release.js')>(
            './commands/release.js',
            import.meta.url,
          )
        ).executeReleaseCommand(subcommand, commandArgs, deps),
      admin: async () =>
        (
          await loadModule<typeof import('./commands/admin.js')>(
            './commands/admin.js',
            import.meta.url,
          )
        ).executeAdminCommand(subcommand, commandArgs, deps),
    };
    if (Object.hasOwn(handlers, command)) return await handlers[command]();
    return unknownCommand(command, subcommand ?? undefined, emitJsonStdout);
  } catch (error) {
    return cliFailure(error, { emitJsonStdout });
  }
}
