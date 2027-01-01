import { writeResearchReport } from './adapters/report.js';
import { createOfflineFetchGuard } from './lib/transport/http.js';
import { loadModule } from './shared/lazy-import.js';
import type { CliDeps, ResolvedCliDeps } from './cli-deps.js';

// Load heavy command adapters on first invocation so lightweight paths avoid SDK/Supabase boot cost.
export const cliDefaultLoaders = {
  runDatasetClassificationChildrenImpl: async () =>
    (
      await loadModule<typeof import('./lib/dataset/classification.js')>(
        './lib/dataset/classification.js',
        import.meta.url,
      )
    ).runDatasetClassificationChildren,
  runDatasetClassificationPathImpl: async () =>
    (
      await loadModule<typeof import('./lib/dataset/classification.js')>(
        './lib/dataset/classification.js',
        import.meta.url,
      )
    ).runDatasetClassificationPath,
  runValidationImpl: async () =>
    (
      await loadModule<typeof import('./lib/validation/validation.js')>(
        './lib/validation/validation.js',
        import.meta.url,
      )
    ).runValidation,
  runDatasetImportLcaConvertImpl: async () =>
    (
      await loadModule<typeof import('./lib/dataset/import-lca.js')>(
        './lib/dataset/import-lca.js',
        import.meta.url,
      )
    ).runDatasetImportLcaConvert,
  runDatasetClassificationAuditImpl: async () =>
    (
      await loadModule<typeof import('./lib/dataset/classification.js')>(
        './lib/dataset/classification.js',
        import.meta.url,
      )
    ).runDatasetClassificationAudit,
  runDatasetClassificationApplyImpl: async () =>
    (
      await loadModule<typeof import('./lib/dataset/classification.js')>(
        './lib/dataset/classification.js',
        import.meta.url,
      )
    ).runDatasetClassificationApply,
  runDatasetMaintenanceClearAccountImpl: async () =>
    (
      await loadModule<typeof import('./lib/maintenance/clear-account.js')>(
        './lib/maintenance/clear-account.js',
        import.meta.url,
      )
    ).runDatasetMaintenanceClearAccount,
  runDatasetMaintenancePlanImpl: async () =>
    (
      await loadModule<typeof import('./lib/maintenance/plan.js')>(
        './lib/maintenance/plan.js',
        import.meta.url,
      )
    ).runDatasetMaintenancePlan,
  runDatasetMaintenanceApplyImpl: async () =>
    (
      await loadModule<typeof import('./lib/maintenance/apply.js')>(
        './lib/maintenance/apply.js',
        import.meta.url,
      )
    ).runDatasetMaintenanceApply,
  runDatasetMaintenanceVerifyImpl: async () =>
    (
      await loadModule<typeof import('./lib/maintenance/verify.js')>(
        './lib/maintenance/verify.js',
        import.meta.url,
      )
    ).runDatasetMaintenanceVerify,
  runLcaReleaseImpl: async () =>
    (
      await loadModule<typeof import('./lib/release/lca-release.js')>(
        './lib/release/lca-release.js',
        import.meta.url,
      )
    ).runLcaRelease,
  runAuthIdentityReceiptImpl: async () =>
    (
      await loadModule<typeof import('./lib/auth/auth-identity-receipt.js')>(
        './lib/auth/auth-identity-receipt.js',
        import.meta.url,
      )
    ).runAuthIdentityReceipt,
  loginWithSupabaseOAuthImpl: async () =>
    (
      await loadModule<typeof import('./lib/auth/supabase-session.js')>(
        './lib/auth/supabase-session.js',
        import.meta.url,
      )
    ).loginWithSupabaseOAuth,
  logoutSupabaseUserSessionImpl: async () =>
    (
      await loadModule<typeof import('./lib/auth/supabase-session.js')>(
        './lib/auth/supabase-session.js',
        import.meta.url,
      )
    ).logoutSupabaseUserSession,
  inspectSupabaseAuthStatusImpl: async () =>
    (
      await loadModule<typeof import('./lib/auth/supabase-session.js')>(
        './lib/auth/supabase-session.js',
        import.meta.url,
      )
    ).inspectSupabaseAuthStatus,
} as const;

function lazyAsync<Args extends unknown[], Result>(
  load: () => Promise<(...args: Args) => Promise<Result> | Result>,
): (...args: Args) => Promise<Result> {
  return async (...args: Args) => await (await load())(...args);
}

/** Select production adapters once; callers may override explicit ports for isolated tests. */
export function composeCliDeps(deps: CliDeps): ResolvedCliDeps {
  const offline = deps.offline === true;
  return {
    ...deps,
    offline,
    fetchImpl: offline ? createOfflineFetchGuard() : deps.fetchImpl,
    writeResearchReportImpl: deps.writeResearchReportImpl ?? writeResearchReport,
    runDatasetClassificationChildrenImpl:
      deps.runDatasetClassificationChildrenImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetClassificationChildrenImpl),
    runDatasetClassificationPathImpl:
      deps.runDatasetClassificationPathImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetClassificationPathImpl),
    runValidationImpl: deps.runValidationImpl ?? lazyAsync(cliDefaultLoaders.runValidationImpl),
    runDatasetImportLcaConvertImpl:
      deps.runDatasetImportLcaConvertImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetImportLcaConvertImpl),
    runDatasetClassificationAuditImpl:
      deps.runDatasetClassificationAuditImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetClassificationAuditImpl),
    runDatasetClassificationApplyImpl:
      deps.runDatasetClassificationApplyImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetClassificationApplyImpl),
    runDatasetMaintenanceClearAccountImpl:
      deps.runDatasetMaintenanceClearAccountImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetMaintenanceClearAccountImpl),
    runDatasetMaintenancePlanImpl:
      deps.runDatasetMaintenancePlanImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetMaintenancePlanImpl),
    runDatasetMaintenanceApplyImpl:
      deps.runDatasetMaintenanceApplyImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetMaintenanceApplyImpl),
    runDatasetMaintenanceVerifyImpl:
      deps.runDatasetMaintenanceVerifyImpl ??
      lazyAsync(cliDefaultLoaders.runDatasetMaintenanceVerifyImpl),
    runLcaReleaseImpl: deps.runLcaReleaseImpl ?? lazyAsync(cliDefaultLoaders.runLcaReleaseImpl),
    runAuthIdentityReceiptImpl:
      deps.runAuthIdentityReceiptImpl ?? lazyAsync(cliDefaultLoaders.runAuthIdentityReceiptImpl),
    loginWithSupabaseOAuthImpl:
      deps.loginWithSupabaseOAuthImpl ?? lazyAsync(cliDefaultLoaders.loginWithSupabaseOAuthImpl),
    logoutSupabaseUserSessionImpl:
      deps.logoutSupabaseUserSessionImpl ??
      lazyAsync(cliDefaultLoaders.logoutSupabaseUserSessionImpl),
    inspectSupabaseAuthStatusImpl:
      deps.inspectSupabaseAuthStatusImpl ??
      lazyAsync(cliDefaultLoaders.inspectSupabaseAuthStatusImpl),
  };
}
