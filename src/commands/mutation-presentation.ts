import type { CommandResult } from '../shared/command-result.js';
import { isObject, type JsonObject } from '../application/dataset-types.js';

export function datasetMutationContinuation(value: CommandResult): void {
  if (isObject(value.data.identityAdmission)) {
    const admission = value.data.identityAdmission;
    const reviewerPart =
      admission.provenanceDisclosure === 'preauthorized_agent_not_human'
        ? `preauthorized_agent_not_human (${String(admission.reviewerId)}, agent=${String(admission.agentId)}, auth=${String(admission.authorizationRef)}, pin=${String(admission.hostContractPin)})`
        : admission.provenanceDisclosure === 'human_reviewed'
          ? `human_reviewed (${String(admission.reviewerId)})`
          : 'clear_in_checked_scope_no_verdict';
    value.summary = `${value.summary} Identity admission: ${String(admission.decision)}, reviewer=${reviewerPart}, bounded search (completeCatalogueSearched=false, globalAbsenceProven=false).`;
  }
  if (value.error?.code === 'IDENTITY_VERDICT_REUSE_REQUIRED') {
    const details = value.data.details as JsonObject;
    const reused = details.reusedTarget as JsonObject;
    const subject = value.data.subject as JsonObject;
    const reusedId = String(reused.id);
    const reusedVersion = String(reused.version);
    value.summary = `Identity verdict selected reuse of ${reusedId}@${reusedVersion}; create blocked before dispatch.`;
    value.nextActions = [
      {
        description: `Inspect and reuse existing ${String(subject.type)} ${reusedId}@${reusedVersion}.`,
        command: `tiangong-lca dataset ${String(subject.type)} get --id ${reusedId} --version ${reusedVersion} --json`,
      },
    ];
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
