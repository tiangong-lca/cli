import { isObject, type JsonObject } from '../../application/dataset-types.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
  type IdentityAdmissionDatasetType,
} from '../../application/identity-verdict.js';
import { shellArgument } from '../../shared/command-continuation.js';
import { CommandInputError, type CommandResult } from '../../shared/command-result.js';

export function applyIdentityFailureDisclosure(value: CommandResult, error: unknown): void {
  if (
    error instanceof CommandInputError &&
    'details' in error &&
    isObject(error.details) &&
    error.details.partialSearchDisclosed === true
  ) {
    const coverage = error.details.searchCoverage as JsonObject;
    value.data.details = error.details;
    value.completeness = {
      scope: coverage.scope,
      returned: coverage.returned,
      total: coverage.total,
      truncated: coverage.truncated,
      sufficientForAdmission: coverage.sufficientForAdmission,
      completeCatalogueSearched: false,
      globalAbsenceProven: false,
      checkedInputsOnly: true,
    };
  }
}

export function applyIdentityPreflightAction(
  type: IdentityAdmissionDatasetType,
  request: JsonObject,
  inputPath: string,
  nowIso: string,
  value: CommandResult,
): unknown {
  const preflight = buildIdentityPreflight(type, request, nowIso);
  value.data = preflight;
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
  const coverageDisclosure = `bounded scope=${preflight.searchCoverage.scope} (completeCatalogueSearched=false, globalAbsenceProven=false; ${preflight.searchCoverage.unsearchedNote})`;
  if (preflight.decisionStatus === 'insufficient_search') {
    value.status = 'failed';
    value.summary = `${type} identity preflight failed closed: bounded search coverage is insufficient for identity admission (${coverageDisclosure}).`;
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
    value.summary = `${type} identity preflight requires manual review (${preflight.candidates.length} candidate(s), truncated=${String(preflight.searchCoverage.truncated)}, ${coverageDisclosure}); supply a content-bound identity-verdict before create.`;
    value.nextActions = [
      {
        description:
          'Review every candidate and issue a content-bound distinct or reuse verdict receipt with identity-verdict before dataset create.',
        command: `tiangong-lca dataset ${type} identity-verdict --input verdict-request.json --output verdict.json --json`,
      },
    ];
  } else {
    value.summary = `${type} identity preflight found 0 candidates in checked scope (${coverageDisclosure}); no dataset was mutated.`;
    value.nextActions = [
      {
        description:
          'Attach this preflight artifact (or an explicit identity-verdict receipt when --require-identity-verdict is used) to dataset create --dry-run.',
      },
    ];
  }
  return preflight;
}

export function applyIdentityVerdictAction(
  type: IdentityAdmissionDatasetType,
  request: JsonObject,
  inputPath: string,
  nowIso: string,
  value: CommandResult,
): unknown {
  const verdict = buildIdentityVerdict(type, request, nowIso);
  value.data = verdict;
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
  const reviewerLabel =
    verdict.reviewer.kind === 'preauthorized_agent'
      ? `${verdict.provenanceDisclosure} (${verdict.reviewer.reviewerId}, agent=${verdict.reviewer.agentId}, auth=${verdict.reviewer.authorizationRef}, pin=${verdict.reviewer.hostContractPin})`
      : `${verdict.provenanceDisclosure} (${verdict.reviewer.reviewerId})`;
  const boundsLabel = `bounded scope=${verdict.preflight.searchCoverage.scope} (completeCatalogueSearched=false, globalAbsenceProven=false)`;
  if (verdict.decision === 'distinct') {
    value.summary = `${type} identity verdict recorded distinct by ${reviewerLabel} for ${verdict.preflight.targetId}@${verdict.preflight.targetVersion} over ${boundsLabel}; no dataset was mutated.`;
    value.nextActions = [
      {
        description:
          'Pass this content-bound verdict receipt to dataset create --dry-run and then create.',
      },
    ];
  } else {
    const reused = verdict.reusedTarget!;
    value.summary = `${type} identity verdict by ${reviewerLabel} selected reuse of ${reused.id}@${reused.version} (digest=${reused.contentDigest}) over ${boundsLabel}; create is blocked and no dataset was mutated.`;
    value.nextActions = [
      {
        description: `Inspect and reuse existing ${type} ${reused.id}@${reused.version} (digest=${reused.contentDigest}).`,
        command: `tiangong-lca dataset ${type} get --id ${shellArgument(reused.id)} --version ${shellArgument(reused.version)} --json`,
      },
    ];
  }
  return verdict;
}
