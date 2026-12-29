import { isObject, type JsonObject } from '../../application/dataset-types.js';
import { contentDigest } from '../../application/dataset-content.js';

export function validationSummary(report: JsonObject): JsonObject {
  const summary = { ...report };
  for (const name of ['issues', 'checks', 'blockers', 'coverage', 'dependencies'])
    if (Array.isArray(summary[name])) summary[name] = summary[name].slice(0, 5);
  if (isObject(report.validation_layers))
    summary.validation_layers = Object.fromEntries(
      Object.entries(report.validation_layers).map(([name, layer]) => [
        name,
        isObject(layer) ? { status: layer.status, issue_count: layer.issue_count } : layer,
      ]),
    );
  if (isObject(report.references)) summary.references = validationSummary(report.references);
  if (isObject(report.local)) summary.local = validationSummary(report.local);
  if (isObject(report.flow_reference_names))
    summary.flow_reference_names = validationSummary(report.flow_reference_names);
  return summary;
}
export function comparisonSummary(report: JsonObject): JsonObject {
  const comparisons = report.comparisons as JsonObject[];
  const failedReads = report.failedReads as JsonObject[];
  const versionGroups = report.versionGroups as JsonObject[];
  const proposed = report.proposed as JsonObject;
  const proposedIdentifiers = proposed.extractedIdentifiers as unknown[];
  const proposedAttachments = proposed.attachmentUris as unknown[];
  return {
    schemaVersion: report.schemaVersion,
    comparisonOutcome: report.comparisonOutcome,
    mutatesData: report.mutatesData,
    selectedWinner: report.selectedWinner,
    mergePerformed: report.mergePerformed,
    createSemanticsChanged: report.createSemanticsChanged,
    proposed: {
      id: proposed.id,
      version: proposed.version,
      contentDigest: proposed.contentDigest,
      identifierCount: proposedIdentifiers.length,
      attachmentCount: proposedAttachments.length,
    },
    coverage: report.coverage,
    counts: report.counts,
    comparisonCount: comparisons.length,
    comparisons: comparisons.slice(0, 5).map((item) => ({
      candidate: item.candidate,
      relation: item.relation,
      matchedIdentifierCount: (item.matchedIdentifiers as unknown[]).length,
      fieldConflictCount: (item.fieldConflicts as unknown[]).length,
      attachmentDiffers: (item.attachmentDiff as JsonObject).differs === true,
    })),
    failedReadCount: failedReads.length,
    failedReads: failedReads.slice(0, 5),
    versionGroupCount: versionGroups.length,
    versionGroups: versionGroups.slice(0, 5),
  };
}
export function identityPreflightSummary(report: JsonObject): JsonObject {
  const candidates = report.candidates as JsonObject[];
  return {
    schemaVersion: report.schemaVersion,
    type: report.type,
    flowType: report.flowType,
    targetId: report.targetId,
    targetVersion: report.targetVersion,
    targetContentDigest: report.targetContentDigest,
    decisionStatus: report.decisionStatus,
    preflightDigest: report.preflightDigest,
    candidateSetDigest: report.candidateSetDigest,
    candidateCount: candidates.length,
    issuedAt: report.issuedAt,
    expiresAt: report.expiresAt,
    searchCoverage: report.searchCoverage,
    checkedInputsOnly: report.checkedInputsOnly,
    mutatesData: report.mutatesData,
  };
}
export function identityVerdictSummary(report: JsonObject): JsonObject {
  const preflight = report.preflight as JsonObject;
  const dispositions = report.candidateDispositions as JsonObject[];
  return {
    schemaVersion: report.schemaVersion,
    type: report.type,
    flowType: report.flowType,
    decision: report.decision,
    reusedTarget: report.reusedTarget,
    preflightDigest: preflight.preflightDigest,
    verdictDigest: report.verdictDigest,
    candidateSetDigest: preflight.candidateSetDigest,
    candidateDispositionCount: dispositions.length,
    reviewer: report.reviewer,
    provenanceDisclosure: report.provenanceDisclosure,
    authorizesCreate: report.authorizesCreate,
    mutatesData: report.mutatesData,
  };
}
export function artifactSummary(data: JsonObject): JsonObject {
  const summary = { ...data };
  for (const name of ['content', 'bundle', 'projection', 'graphs']) {
    if (Object.hasOwn(summary, name)) {
      summary[`${name}Digest`] = contentDigest(summary[name]);
      delete summary[name];
    }
  }
  for (const name of [
    'changes',
    'units',
    'references',
    'files',
    'inputBindings',
    'findings',
    'groups',
  ]) {
    const entries = summary[name];
    if (Array.isArray(entries) && entries.length > 5) {
      summary[`${name}Count`] = entries.length;
      summary[name] = entries.slice(0, 5);
    }
  }
  return summary;
}
