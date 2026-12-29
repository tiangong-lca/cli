import type { CommandResult } from '../shared/command-result.js';
import { isObject, type JsonObject } from '../application/dataset-types.js';

function formatReviewerDisclosure(provenance: unknown, reviewer: JsonObject): string {
  return provenance === 'preauthorized_agent_not_human'
    ? `preauthorized_agent_not_human (${String(reviewer.reviewerId)}, agent=${String(reviewer.agentId)}, auth=${String(reviewer.authorizationRef)}, pin=${String(reviewer.hostContractPin)})`
    : `human_reviewed (${String(reviewer.reviewerId)})`;
}

export function datasetMutationContinuation(value: CommandResult): void {
  if (isObject(value.data.identityAdmission)) {
    const admission = value.data.identityAdmission;
    const reviewerPart =
      admission.provenanceDisclosure === 'clear_in_checked_scope_no_verdict'
        ? 'clear_in_checked_scope_no_verdict'
        : formatReviewerDisclosure(admission.provenanceDisclosure, admission);
    value.summary = `${value.summary} Identity admission: ${String(admission.decision)}, reviewer=${reviewerPart}, bounded search (completeCatalogueSearched=false, globalAbsenceProven=false).`;
  }
  if (value.error?.code === 'IDENTITY_VERDICT_REUSE_REQUIRED') {
    const details = value.data.details as JsonObject;
    const reused = details.reusedTarget as JsonObject;
    const subject = value.data.subject as JsonObject;
    const reviewer = details.reviewer as JsonObject;
    const coverage = details.searchCoverage as JsonObject;
    const reusedId = String(reused.id);
    const reusedVersion = String(reused.version);
    const reusedDigest = String(reused.contentDigest);
    const reviewerPart = formatReviewerDisclosure(details.provenanceDisclosure, reviewer);
    value.summary = `Identity verdict (${reviewerPart}) selected reuse of ${reusedId}@${reusedVersion} (digest=${reusedDigest}) over bounded scope=${String(coverage.scope)} (completeCatalogueSearched=false, globalAbsenceProven=false); create blocked before dispatch.`;
    value.nextActions = [
      {
        description: `Inspect and reuse existing ${String(subject.type)} ${reusedId}@${reusedVersion} (digest=${reusedDigest}).`,
        command: `tiangong-lca dataset ${String(subject.type)} get --id ${reusedId} --version ${reusedVersion} --json`,
      },
    ];
    return;
  }
  if (
    (value.error?.code === 'IDENTITY_VERDICT_REQUIRED' ||
      value.error?.code === 'IDENTITY_SEARCH_INSUFFICIENT') &&
    isObject(value.data.details)
  ) {
    const coverage = isObject(value.data.details.searchCoverage)
      ? value.data.details.searchCoverage
      : null;
    value.summary = coverage
      ? `${value.summary} Bounded search scope=${String(coverage.scope)} (completeCatalogueSearched=false, globalAbsenceProven=false; ${String(coverage.unsearchedNote)}).`
      : `${value.summary} Bounded search disclosure: completeCatalogueSearched=false, globalAbsenceProven=false.`;
    return;
  }
  if (value.status !== 'unknown' && !['dataset_written', 'dataset_deleted'].includes(value.outcome))
    return;
  if (value.outcome === 'dataset_deleted') {
    value.nextActions = [
      {
        description:
          'Deletion is acknowledged and exact target absence has already been independently verified.',
      },
    ];
    return;
  }
  const subject = value.data.subject;
  if (!isObject(subject)) return;
  value.nextActions = [
    {
      description:
        value.status === 'unknown'
          ? 'Read the exact target and reconcile the original request; do not generate a new request to hide an unknown result.'
          : 'Read the saved dataset.',
      command: `tiangong-lca dataset ${subject.type} get --id ${subject.id} --version ${subject.version} --json`,
    },
  ];
}

export function reviewMutationContinuation(value: CommandResult, request: JsonObject): void {
  const reviewId = value.data.reviewId;
  const submitting = value.operation === 'review submit' || value.operation === 'review resubmit';
  value.nextActions = [
    {
      description: reviewId
        ? 'Read the accepted review.'
        : 'Read the actual current review record; acceptance is not approval.',
      command: reviewId
        ? `tiangong-lca review get --id ${reviewId} --json`
        : submitting
          ? 'tiangong-lca review list --role submitter --json'
          : `tiangong-lca review get --id ${request.reviewId} --json`,
    },
  ];
}
