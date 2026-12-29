import { isObject, object, type JsonObject } from '../../application/dataset-types.js';
import { contentDigest } from '../../application/dataset-content.js';
import { compareSourceCandidates } from '../../application/source-comparison.js';
import type { CommandResult } from '../../shared/command-result.js';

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
  if (isObject(report.elementary_flow_directions))
    summary.elementary_flow_directions = elementaryDirectionSummary(
      report.elementary_flow_directions,
    );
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
export function elementaryDirectionSummary(report: JsonObject): JsonObject {
  const findings = report.findings as JsonObject[];
  const flows = report.flows as JsonObject[];
  const inputHashes = report.inputHashes as JsonObject;
  return {
    schemaVersion: report.schemaVersion,
    ruleVersion: report.ruleVersion,
    workerContractVersion: report.workerContractVersion,
    runtimeVersion: report.runtimeVersion,
    status: report.status,
    calculationReadiness: report.calculationReadiness,
    scopeIdentity: report.scopeIdentity,
    completeness: report.completeness,
    counts: report.counts,
    reportInputDigest: inputHashes.reportInputDigest,
    candidates: report.candidates,
    flowCount: flows.length,
    findingCount: findings.length,
    findings: findings.slice(0, 5),
    ...(report.freshness !== undefined ? { freshness: report.freshness } : {}),
  };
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
export function projectDatasetOutputData(action: string | undefined, value: CommandResult): void {
  if (action === 'prepare') {
    value.data = {
      schemaVersion: value.data.schemaVersion,
      datasetCount: (value.data.datasets as unknown[]).length,
      backgroundCount: (value.data.backgrounds as unknown[]).length,
      methods: value.data.methods,
      amount: value.data.amount,
    };
  }
  if (action === 'get-result') {
    const details = object(value.data.data, 'result data');
    value.data = {
      ...value.data,
      data: {
        result: details.result,
        ...(Array.isArray(details.items) ? { itemCount: details.items.length } : {}),
        ...(Array.isArray(details.impacts) ? { impactCount: details.impacts.length } : {}),
        ...(details.lciAvailable === undefined
          ? {}
          : { lciAvailable: details.lciAvailable, lciaAvailable: details.lciaAvailable }),
      },
    };
  }
  if (action === 'get') delete value.data.content;
  if (action === 'compare') {
    value.data = comparisonSummary(value.data);
    value.completeness.stdoutProjection = 'artifact_summary';
  }
  if (action === 'triage') {
    const full = value.data;
    value.data = triageCommandSummary(full);
    value.completeness.stdoutProjection = 'triage_summary';
    value.completeness.truncated = JSON.stringify(full) !== JSON.stringify(value.data);
  }
  if (action === 'check-elementary-directions') {
    const full = value.data;
    value.data = elementaryDirectionSummary(full);
    value.completeness.stdoutProjection = 'elementary_direction_summary';
    value.completeness.truncated = JSON.stringify(full) !== JSON.stringify(value.data);
  }
  if (action === 'identity-preflight') {
    value.data = identityPreflightSummary(value.data);
    value.completeness.stdoutProjection = 'artifact_summary';
  }
  if (action === 'identity-verdict') {
    value.data = identityVerdictSummary(value.data);
    value.completeness.stdoutProjection = 'artifact_summary';
  }
  if (
    [
      'get-result',
      'diff',
      'patch',
      'translations extract',
      'translations apply',
      'graph',
      'build-resulting-process',
      'upload-attachments',
    ].includes(action!)
  ) {
    value.data = artifactSummary(value.data);
    value.completeness.stdoutProjection = 'artifact_summary';
  }
}
export function selectDatasetReplyTemplate(
  action: string | undefined,
  value: CommandResult,
  dryRun: boolean,
) {
  if (value.status === 'unknown') return 'outcome-unknown' as const;
  if (value.status === 'partial') return 'partial-result' as const;
  if (value.outcome === 'preview_completed') return 'preview-result' as const;
  if (['create', 'save', 'delete'].includes(action!) && value.status === 'completed')
    return dryRun ? ('preview-result' as const) : ('operation-completed' as const);
  if (value.status === 'failed') return 'command-failed' as const;
  if (
    action === 'validate' ||
    action === 'admit' ||
    action === 'triage' ||
    action === 'check-elementary-directions'
  )
    return 'validation-result' as const;
  if (
    [
      'diff',
      'patch',
      'translations extract',
      'translations apply',
      'graph',
      'build-resulting-process',
      'upload-attachments',
      'identity-verdict',
    ].includes(action!)
  )
    return 'operation-completed' as const;
  if (
    (action === 'search' && (value.data.candidates as unknown[]).length > 1) ||
    (action === 'identity-preflight' && value.outcome === 'identity_preflight_manual_review')
  )
    return 'decision-required' as const;
  return 'query-result' as const;
}

export function applySourceCompareAction(
  request: JsonObject,
  inputPath: string,
  value: CommandResult,
): JsonObject {
  const { outcome, report } = compareSourceCandidates(request);
  value.data = report;
  value.outcome = outcome;
  const counts = object(report.counts, 'comparison counts');
  const coverage = object(report.coverage, 'comparison coverage');
  value.context.effectiveInput = {
    inputPath,
    suppliedCandidateCount: coverage.suppliedCandidateCount,
  };
  value.completeness = {
    scope: String(coverage.scope),
    source: String(coverage.source),
    suppliedCandidateCount: coverage.suppliedCandidateCount,
    checkedCandidateCount: coverage.checkedCandidateCount,
    failedReadCount: coverage.failedReadCount,
    truncated: coverage.truncated,
    globalAbsenceProven: false,
    notChecked: coverage.notChecked,
  };
  if (outcome === 'comparison_read_failed') {
    value.status = 'failed';
    value.summary = `Source comparison read failed (${String(counts.failedReads)} failed read(s), ${String(coverage.checkedCandidateCount)} candidate(s) compared); absence outside checked inputs is not proven.`;
    value.error = {
      category: 'precondition',
      code: 'SOURCE_COMPARISON_READ_FAILED',
      message: value.summary,
    };
  } else if (outcome === 'empty_bounded_candidates') {
    value.summary =
      'Source comparison checked 0 supplied candidates (empty bounded set); absence outside checked scope is not proven.';
  } else if (outcome === 'no_match_in_checked_scope') {
    value.summary = `Source comparison checked ${String(coverage.checkedCandidateCount)} candidate(s) with no exact identifier match in the supplied scope (editionMismatch: ${String(counts.editionMismatch)}, roleAmbiguous: ${String(counts.roleAmbiguous)}, citedOnly: ${String(counts.citedOnlyNotSameWork)}); absence outside checked scope is not proven.`;
  } else {
    value.summary = `Source comparison checked ${String(coverage.checkedCandidateCount)} candidate(s): ${String(counts.exactIdentifierMatch)} exact identifier match(es), ${String(counts.conflictingIdentifierSignals)} conflicting signal(s); no winner selected and no dataset mutated.`;
  }
  value.nextActions = [
    {
      description:
        'Review exact candidate UUID/version, matchBasis, fieldConflicts, and attachmentDiff before deciding reuse; comparison never selects a winner or mutates datasets.',
    },
  ];
  return report;
}
