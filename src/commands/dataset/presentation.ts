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
  if (isObject(report.inventory_triage))
    summary.inventory_triage = triageReportSummary(report.inventory_triage);
  return summary;
}
export function triageReportSummary(report: JsonObject): JsonObject {
  const findings = report.findings as JsonObject[];
  const countsByState = {
    review_required: 0,
    deterministic_fix_hint: 0,
    advisory_log: 0,
  };
  for (const finding of findings) {
    countsByState[finding.state as keyof typeof countsByState] += 1;
  }
  return {
    contract: report.contract,
    subject: report.subject,
    state: report.state,
    findingCount: findings.length,
    countsByState,
    findings: findings.slice(0, 5).map((finding) => {
      const evidence = finding.evidence as JsonObject;
      const operations = finding.operations as unknown[];
      return {
        rule: finding.rule,
        state: finding.state,
        subject: finding.subject,
        exchangeIds: evidence.exchange_ids,
        detail: evidence.detail,
        operationCount: operations.length,
      };
    }),
  };
}
export function triageCommandSummary(data: JsonObject): JsonObject {
  const summary = artifactSummary(data);
  summary.triage = triageReportSummary(summary.triage as JsonObject);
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
export function artifactSummary(data: JsonObject): JsonObject {
  const summary = { ...data };
  for (const name of ['content', 'document', 'bundle', 'projection', 'graphs']) {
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
