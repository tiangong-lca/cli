import { CliError } from '../../shared/errors.js';
import { isRecord, type JsonObject } from '../dataset/local.js';
import { sha256Json } from '../platform/canonical-json-hash.js';
import {
  CANONICAL_UUID_PATTERN,
  CANONICAL_VERSION_PATTERN,
  ELEMENTARY_FLOW_DIRECTION_SCHEMA,
  exactString,
  exchangeInternalIdToken,
  type CanonicalCategoryNode,
  type ExchangeDirection,
  type FlowReferencePropertyResolution,
} from './elementary-flow-direction-rules.js';

export const UUID_PATTERN = CANONICAL_UUID_PATTERN;
export const VERSION_PATTERN = CANONICAL_VERSION_PATTERN;
export const SHA256_PATTERN = /^[0-9a-f]{64}$/u;

export type IntendedExchangeSourceRole =
  | 'emission'
  | 'resource_withdrawal'
  | 'purchased_product_or_service'
  | 'co_product_or_reference_output'
  | 'waste_output'
  | 'waste_input'
  | 'co2_capture_uptake';

export type IntendedExchangeRoleBinding = {
  exchangeInternalId: string;
  candidateSha256: string;
  sourceRole: IntendedExchangeSourceRole | string;
  sourceEvidenceRef: string;
};

export type ReviewedSemanticDecision = {
  exchangeInternalId: string;
  candidateSha256: string;
  flowId: string;
  flowVersion: string;
  decision: string;
  rationale: string;
  reviewedBy: string;
};

export type ElementaryFlowDirectionCandidateInput = {
  payload: JsonObject;
  source?: string;
  expectedSha256?: string;
  stateCode?: number | null;
  ownerUserId?: string | null;
  intendedRoles?: readonly IntendedExchangeRoleBinding[];
  reviewedDecisions?: readonly ReviewedSemanticDecision[];
};

export type ScopeProcessEntry = {
  processId: string;
  processVersion: string;
  stateCode: number;
  ownerUserId?: string | null;
  payloadSha256?: string;
  payload: JsonObject;
};

export type ElementaryFlowDirectionScopeInput = {
  scopeKind: 'editor' | 'public_release';
  projectRef: string;
  actorUserId?: string | null;
  manifestId: string;
  manifestSha256?: string;
  expectedBaselineSha256?: string;
  scanComplete: boolean;
  incompletenessReasons?: string[];
  entries: ScopeProcessEntry[];
};

export type EvidenceEnvelopeInput =
  | JsonObject
  | {
      payload: JsonObject;
      stateCode?: number | null;
      ownerUserId?: string | null;
      expectedSha256?: string;
    };

export type ElementaryFlowDirectionInput = {
  candidates: readonly ElementaryFlowDirectionCandidateInput[];
  flowDocuments?: readonly EvidenceEnvelopeInput[];
  referenceDocuments?: readonly EvidenceEnvelopeInput[];
  scope?: ElementaryFlowDirectionScopeInput | null;
  expectedRuleVersion?: string;
  expectedWorkerContractVersion?: string;
  priorReport?: JsonObject | null;
};

export type FindingCategory =
  | 'candidate_semantic_defect'
  | 'background_conflict'
  | 'unresolved_semantics'
  | 'scan_incompleteness';

export type FindingLocator = {
  processId: string | null;
  processVersion: string | null;
  processRole: 'candidate' | 'background' | 'scope' | 'flow_evidence' | 'reference_evidence';
  candidateIndex?: number;
  exchangeInternalId?: string | null;
  exchangePath?: string | null;
  flowId?: string | null;
  flowVersion?: string | null;
  declaredDirection?: string | null;
  amount?: number | null;
};

export type ElementaryFlowDirectionFinding = {
  findingId: string;
  category: FindingCategory;
  code: string;
  severity: 'error';
  blocking: {
    authoringAdmission: boolean;
    calculationReadiness: boolean;
  };
  flowId: string | null;
  message: string;
  locators: FindingLocator[];
  details?: JsonObject;
};

export type ExchangeDirectionOccurrence = {
  processId: string | null;
  processVersion: string | null;
  processRole: 'candidate' | 'background';
  candidateIndex: number | null;
  exchangeInternalId: string | null;
  exchangeIndex: number;
  exchangePath: string;
  flowId: string;
  flowVersion: string;
  declaredDirectionRaw: unknown;
  declaredDirection: ExchangeDirection | null;
  amountStatus: 'exact_zero' | 'finite_nonzero' | 'invalid';
  amount: number | null;
  attributedAmount: number | null;
  allocationZero: boolean;
  isNegativeAmount: boolean;
  observationInclusion:
    | 'included_finite_nonzero'
    | 'excluded_exact_zero'
    | 'excluded_allocation_zero'
    | 'invalid_observation';
  intendedRole: string | null;
  sourceEvidenceRef: string | null;
  reviewedDecision: string | null;
};

export type FlowVersionSummary = {
  version: string;
  evidencePresent: boolean;
  flowType: string | null;
  canonicalRole: 'emission' | 'resource_withdrawal' | null;
  expectedDirection: ExchangeDirection | null;
  categoryPath: CanonicalCategoryNode[];
  unresolvedReason: string | null;
  referenceProperty: FlowReferencePropertyResolution | null;
};

export type FlowDirectionAxisReport = {
  flowId: string;
  flowType: string | null;
  directionAxisApplicable: boolean;
  directionAxisStatus: 'consistent' | 'ambiguous' | 'no_active_observations' | 'exempt';
  observedActiveDirections: ExchangeDirection[];
  crossFlowVersionConflict: boolean;
  versions: FlowVersionSummary[];
  occurrences: ExchangeDirectionOccurrence[];
};

export type CandidateDirectionAdmissionReport = {
  index: number;
  source: string;
  id: string | null;
  version: string | null;
  payloadSha256: string;
  admissionStatus:
    | 'admissible'
    | 'blocked_candidate_defect'
    | 'blocked_unresolved_semantics'
    | 'blocked_stale_input';
  defectCount: number;
  unresolvedCount: number;
  backgroundConflictCount: number;
};

export type ReportFreshnessCheck = {
  reusable: boolean;
  staleReasons: string[];
  priorInputDigest: string | null;
  currentInputDigest: string;
};

export type CandidateInputHashRecord = {
  index: number;
  source: string;
  id: string | null;
  version: string | null;
  payloadSha256: string;
  declaredExpectedSha256: string | null;
  stateCode: number | null;
  ownerUserId: string | null;
  intendedRolesSha256: string;
  reviewedDecisionsSha256: string;
};

export type EvidenceHashRecord = {
  kind: 'flow' | 'flowproperty' | 'unitgroup' | 'unknown';
  id: string | null;
  version: string | null;
  payloadSha256: string;
  declaredExpectedSha256: string | null;
  metadataStatus: string;
  stateCode: number | null;
  ownerUserId: string | null;
};

export type ElementaryFlowDirectionReport = {
  schemaVersion: typeof ELEMENTARY_FLOW_DIRECTION_SCHEMA;
  ruleVersion: string;
  workerContractVersion: string;
  runtimeVersion: string;
  status: 'ready' | 'blocked';
  calculationReadiness:
    | 'ready'
    | 'blocked_candidate_defect'
    | 'blocked_background_conflict'
    | 'blocked_unresolved_semantics'
    | 'blocked_incomplete_scope';
  scopeIdentity: {
    scopeKind: 'editor' | 'public_release' | 'candidate_only';
    projectRef: string | null;
    actorUserId: string | null;
    manifestId: string | null;
    manifestSha256: string | null;
  };
  completeness: {
    complete: boolean;
    candidateCount: number;
    backgroundProcessCount: number;
    resolvedFlowVersionCount: number;
    scopeEvaluated: boolean;
    scanComplete: boolean;
    incompletenessReasons: string[];
    publicationReferenceClosure: {
      checked: false;
      note: string;
    };
  };
  inputHashes: {
    candidates: CandidateInputHashRecord[];
    flowDocuments: EvidenceHashRecord[];
    referenceDocuments: EvidenceHashRecord[];
    scopeManifestSha256: string | null;
    scopeDeclaredManifestSha256: string | null;
    scopeExpectedBaselineSha256: string | null;
    scopeScanComplete: boolean;
    scopeIncompletenessReasons: string[];
    backgroundDeclaredPayloadHashes: Array<{
      processId: string;
      processVersion: string;
      declaredPayloadSha256: string | null;
    }>;
    integrityFailures: string[];
    reportInputDigest: string;
  };
  selectedScopeManifest: {
    scopeKind: 'editor' | 'public_release' | 'candidate_only';
    manifestId: string | null;
    manifestSha256: string | null;
    entryCount: number;
    entries: Array<{
      processId: string;
      processVersion: string;
      stateCode: number;
      ownerUserId: string | null;
      payloadSha256: string;
      eligible: boolean;
    }>;
  };
  counts: {
    findings: number;
    candidateSemanticDefects: number;
    backgroundConflicts: number;
    unresolvedSemantics: number;
    scanIncompleteness: number;
    elementaryFlowsObserved: number;
    conflictingElementaryFlows: number;
    nonElementaryFlowsExempt: number;
  };
  candidates: CandidateDirectionAdmissionReport[];
  flows: FlowDirectionAxisReport[];
  findings: ElementaryFlowDirectionFinding[];
  freshness?: ReportFreshnessCheck;
};

export function trimmed(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const out = value.trim();
  return out.length > 0 ? out : null;
}

export function compareStrings(left: string, right: string): number {
  return left.localeCompare(right);
}

/** Exact (non-whitespace-padded) canonical dataset UUID + NN.NN.NNN version extractor. */
export function exactDatasetIdentity(
  payload: JsonObject,
  kind: 'process' | 'flow' | 'flowproperty' | 'unitgroup',
): { id: string | null; version: string | null } {
  const map = {
    process: ['processDataSet', 'processInformation'],
    flow: ['flowDataSet', 'flowInformation'],
    flowproperty: ['flowPropertyDataSet', 'flowPropertiesInformation'],
    unitgroup: ['unitGroupDataSet', 'unitGroupInformation'],
  } as const;
  const [rootKey, infoKey] = map[kind];
  const root = payload[rootKey] as JsonObject;
  const info = isRecord(root[infoKey]) ? root[infoKey] : {};
  const dsi = isRecord(info.dataSetInformation) ? info.dataSetInformation : {};
  const admin = isRecord(root.administrativeInformation) ? root.administrativeInformation : {};
  const pub = isRecord(admin.publicationAndOwnership) ? admin.publicationAndOwnership : {};
  return {
    id: exactString(dsi['common:UUID']),
    version: exactString(pub['common:dataSetVersion']),
  };
}

export function extractReferenceExchangeInternalId(processDataSet: JsonObject): string | null {
  const procInfo = isRecord(processDataSet.processInformation)
    ? processDataSet.processInformation
    : {};
  const qr = isRecord(procInfo.quantitativeReference) ? procInfo.quantitativeReference : {};
  if (exactString(qr['@type']) !== 'Reference flow(s)') return null;
  const rawRef = qr.referenceToReferenceFlow;
  const unwrapped = Array.isArray(rawRef) ? (rawRef.length === 1 ? rawRef[0] : null) : rawRef;
  return exactString(unwrapped);
}

export function isEligibleForScope(
  scopeKind: 'editor' | 'public_release',
  actorUserId: string | null,
  stateCode: number,
  ownerUserId: string | null,
): { eligible: boolean; reason?: string } {
  if (stateCode === 100) return { eligible: true };
  if (scopeKind === 'public_release') {
    return { eligible: false, reason: 'public_scope_contains_non_published' };
  }
  if (stateCode !== 0) {
    return { eligible: false, reason: 'unsupported_state_code' };
  }
  if (!actorUserId || !ownerUserId || ownerUserId.toLowerCase() !== actorUserId.toLowerCase()) {
    return { eligible: false, reason: 'foreign_draft_forbidden' };
  }
  return { eligible: true };
}

const TRANSPORT_WRAPPER_KEYS = [
  'payload',
  'json_ordered',
  'jsonOrdered',
  'json',
  'flow',
  'process',
  'lifecyclemodel',
  'contact',
  'source',
  'flowproperty',
  'unitgroup',
  'rows',
] as const;
const DATASET_ROOT_KEYS = [
  'processDataSet',
  'flowDataSet',
  'flowPropertyDataSet',
  'unitGroupDataSet',
  'lifeCycleModelDataSet',
  'contactDataSet',
  'sourceDataSet',
  'LCIAMethodDataSet',
] as const;
const ENVELOPE_METADATA_KEYS = new Set([
  'stateCode',
  'state_code',
  'ownerUserId',
  'user_id',
  'owner',
  'expectedSha256',
]);

export type NormalizedEnvelope = {
  payload: JsonObject;
  stateCode: number | null;
  ownerUserId: string | null;
  expectedSha256: string | null;
  ambiguous: boolean;
  invalidMetadataReason?: string;
};

/**
 * Single visibility-aware canonical envelope decoder for candidates, background entries,
 * and Flow/FlowProperty/UnitGroup evidence. Rejects competing wrapper keys (including
 * `rows`, `contact`, `source`, `lifecyclemodel`) and contradictory visibility/owner/hash
 * metadata at any nesting depth, and strips transport metadata keys from the canonical payload.
 */
export function extractStrictCanonicalEnvelope(
  raw: JsonObject,
  allowedRootKeys: readonly (typeof DATASET_ROOT_KEYS)[number][],
): NormalizedEnvelope {
  let current: JsonObject = raw;
  let stateCode: number | null = null;
  let ownerUserId: string | null = null;
  let expectedSha256: string | null = null;

  for (let depth = 0; depth < 4; depth += 1) {
    for (const key of ['stateCode', 'state_code'] as const) {
      if (Object.hasOwn(current, key) && current[key] !== undefined && current[key] !== null) {
        const value = current[key];
        if (!Number.isInteger(value)) {
          return {
            payload: current,
            stateCode,
            ownerUserId,
            expectedSha256,
            ambiguous: true,
            invalidMetadataReason: 'evidence_state_code_invalid',
          };
        }
        if (stateCode !== null && stateCode !== value) {
          return {
            payload: current,
            stateCode,
            ownerUserId,
            expectedSha256,
            ambiguous: true,
            invalidMetadataReason: 'evidence_state_code_conflict',
          };
        }
        stateCode = value as number;
      }
    }

    for (const key of ['ownerUserId', 'user_id', 'owner'] as const) {
      if (Object.hasOwn(current, key) && current[key] !== undefined && current[key] !== null) {
        const value = current[key];
        if (typeof value !== 'string' || (value.length > 0 && value !== value.trim())) {
          return {
            payload: current,
            stateCode,
            ownerUserId,
            expectedSha256,
            ambiguous: true,
            invalidMetadataReason: 'evidence_owner_invalid',
          };
        }
        const normalizedOwner = exactString(value);
        if (normalizedOwner !== null) {
          if (ownerUserId !== null && ownerUserId.toLowerCase() !== normalizedOwner.toLowerCase()) {
            return {
              payload: current,
              stateCode,
              ownerUserId,
              expectedSha256,
              ambiguous: true,
              invalidMetadataReason: 'evidence_owner_conflict',
            };
          }
          ownerUserId = normalizedOwner;
        }
      }
    }

    if (Object.hasOwn(current, 'expectedSha256') && current.expectedSha256 !== undefined) {
      const rawExpected = current.expectedSha256;
      if (typeof rawExpected !== 'string' || !SHA256_PATTERN.test(rawExpected)) {
        return {
          payload: current,
          stateCode,
          ownerUserId,
          expectedSha256,
          ambiguous: true,
          invalidMetadataReason: 'evidence_expected_sha256_invalid',
        };
      }
      if (expectedSha256 !== null && expectedSha256 !== rawExpected) {
        return {
          payload: current,
          stateCode,
          ownerUserId,
          expectedSha256,
          ambiguous: true,
          invalidMetadataReason: 'evidence_expected_sha256_invalid',
        };
      }
      expectedSha256 = rawExpected;
    }

    const transportKeys = TRANSPORT_WRAPPER_KEYS.filter(
      (key) => Object.hasOwn(current, key) && current[key] !== undefined,
    );
    const rootKeys = DATASET_ROOT_KEYS.filter(
      (key) => Object.hasOwn(current, key) && current[key] !== undefined,
    );
    if (
      transportKeys.length > 1 ||
      rootKeys.length > 1 ||
      (transportKeys.length > 0 && rootKeys.length > 0)
    ) {
      return {
        payload: current,
        stateCode,
        ownerUserId,
        expectedSha256,
        ambiguous: true,
        invalidMetadataReason: 'evidence_envelope_ambiguous',
      };
    }

    if (transportKeys.length === 1) {
      const next = current[transportKeys[0]!];
      if (!isRecord(next)) {
        return {
          payload: current,
          stateCode,
          ownerUserId,
          expectedSha256,
          ambiguous: true,
          invalidMetadataReason: 'evidence_envelope_malformed',
        };
      }
      current = next;
      continue;
    }

    const matchedRoot = allowedRootKeys.find((key) => isRecord(current[key]));
    if (!matchedRoot) {
      return {
        payload: current,
        stateCode,
        ownerUserId,
        expectedSha256,
        ambiguous: true,
        invalidMetadataReason: 'evidence_payload_unrecognized',
      };
    }
    const hasMetadataKeys = Object.keys(current).some((key) => ENVELOPE_METADATA_KEYS.has(key));
    const canonicalLeaf: JsonObject = hasMetadataKeys
      ? Object.fromEntries(
          Object.entries(current).filter(([key]) => !ENVELOPE_METADATA_KEYS.has(key)),
        )
      : current;
    return {
      payload: canonicalLeaf,
      stateCode,
      ownerUserId,
      expectedSha256,
      ambiguous: false,
    };
  }

  return {
    payload: current,
    stateCode,
    ownerUserId,
    expectedSha256,
    ambiguous: true,
    invalidMetadataReason: 'evidence_envelope_ambiguous',
  };
}

export function normalizeEvidenceEnvelope(entry: EvidenceEnvelopeInput): NormalizedEnvelope {
  return extractStrictCanonicalEnvelope(entry as JsonObject, [
    'flowDataSet',
    'flowPropertyDataSet',
    'unitGroupDataSet',
  ]);
}

export function normalizeProcessEnvelope(raw: JsonObject): NormalizedEnvelope {
  return extractStrictCanonicalEnvelope(raw, ['processDataSet']);
}

export function computeScopeManifestSha256(scope: ElementaryFlowDirectionScopeInput): string {
  const entries = scope.entries
    .map((entry) => ({
      processId: entry.processId.toLowerCase(),
      processVersion: entry.processVersion,
      stateCode: entry.stateCode,
      ownerUserId: entry.ownerUserId ? entry.ownerUserId.toLowerCase() : null,
      payloadSha256: sha256Json(normalizeProcessEnvelope(entry.payload).payload),
    }))
    .sort((left, right) =>
      compareStrings(
        `${left.processId}|${left.processVersion}|${left.payloadSha256}`,
        `${right.processId}|${right.processVersion}|${right.payloadSha256}`,
      ),
    );
  return sha256Json({
    scopeKind: scope.scopeKind,
    projectRef: scope.projectRef,
    actorUserId: scope.actorUserId ? scope.actorUserId.toLowerCase() : null,
    manifestId: scope.manifestId,
    scanComplete: scope.scanComplete,
    entries,
  });
}

export function makeFinding(
  category: FindingCategory,
  code: string,
  flowId: string | null,
  message: string,
  locators: FindingLocator[],
  details?: JsonObject,
  discriminator?: string,
): ElementaryFlowDirectionFinding {
  const sortedLocators = [...locators].sort((left, right) =>
    compareStrings(
      JSON.stringify([
        left.processRole,
        left.processId,
        left.processVersion,
        left.exchangePath,
        left.flowId,
        left.flowVersion,
      ]),
      JSON.stringify([
        right.processRole,
        right.processId,
        right.processVersion,
        right.exchangePath,
        right.flowId,
        right.flowVersion,
      ]),
    ),
  );
  const findingId = `efd_${sha256Json({
    category,
    code,
    flowId: flowId ? flowId.toLowerCase() : null,
    locators: sortedLocators,
    ...(discriminator !== undefined ? { discriminator } : {}),
  }).slice(0, 16)}`;
  return {
    findingId,
    category,
    code,
    severity: 'error',
    blocking: {
      authoringAdmission: category === 'candidate_semantic_defect',
      calculationReadiness: true,
    },
    flowId,
    message,
    locators: sortedLocators,
    ...(details ? { details } : {}),
  };
}

export function verifyElementaryFlowDirectionReportFreshness(
  priorReport: JsonObject,
  currentReport: ElementaryFlowDirectionReport,
): ReportFreshnessCheck {
  const staleReasons: string[] = [];
  if (priorReport.schemaVersion !== ELEMENTARY_FLOW_DIRECTION_SCHEMA) {
    staleReasons.push('schema_version_mismatch');
  }
  if (priorReport.ruleVersion !== currentReport.ruleVersion) {
    staleReasons.push('rule_version_drift');
  }
  if (priorReport.workerContractVersion !== currentReport.workerContractVersion) {
    staleReasons.push('worker_contract_drift');
  }
  const priorScope = isRecord(priorReport.scopeIdentity) ? priorReport.scopeIdentity : {};
  if (
    priorScope.scopeKind !== currentReport.scopeIdentity.scopeKind ||
    priorScope.projectRef !== currentReport.scopeIdentity.projectRef ||
    priorScope.actorUserId !== currentReport.scopeIdentity.actorUserId ||
    priorScope.manifestId !== currentReport.scopeIdentity.manifestId
  ) {
    staleReasons.push('scope_identity_drift');
  }
  const priorHashes = isRecord(priorReport.inputHashes) ? priorReport.inputHashes : {};
  const priorInputDigest = trimmed(priorHashes.reportInputDigest);
  if (
    sha256Json(priorHashes.candidates ?? null) !== sha256Json(currentReport.inputHashes.candidates)
  ) {
    staleReasons.push('candidate_hash_stale');
  }
  if (
    sha256Json(priorHashes.flowDocuments ?? null) !==
      sha256Json(currentReport.inputHashes.flowDocuments) ||
    sha256Json(priorHashes.referenceDocuments ?? null) !==
      sha256Json(currentReport.inputHashes.referenceDocuments)
  ) {
    staleReasons.push('reference_evidence_stale');
  }
  if (
    (priorHashes.scopeManifestSha256 ?? null) !== currentReport.inputHashes.scopeManifestSha256 ||
    (priorHashes.scopeDeclaredManifestSha256 ?? null) !==
      currentReport.inputHashes.scopeDeclaredManifestSha256 ||
    (priorHashes.scopeExpectedBaselineSha256 ?? null) !==
      currentReport.inputHashes.scopeExpectedBaselineSha256 ||
    sha256Json(priorHashes.backgroundDeclaredPayloadHashes ?? null) !==
      sha256Json(currentReport.inputHashes.backgroundDeclaredPayloadHashes)
  ) {
    staleReasons.push('selected_baseline_drift');
  }
  if (
    priorHashes.scopeScanComplete !== currentReport.inputHashes.scopeScanComplete ||
    sha256Json(priorHashes.scopeIncompletenessReasons ?? null) !==
      sha256Json(currentReport.inputHashes.scopeIncompletenessReasons)
  ) {
    staleReasons.push('scope_completeness_drift');
  }
  if (currentReport.inputHashes.integrityFailures.length > 0) {
    staleReasons.push('current_integrity_assertion_failed');
  }
  if (
    priorInputDigest !== currentReport.inputHashes.reportInputDigest &&
    staleReasons.length === 0
  ) {
    staleReasons.push('report_input_digest_mismatch');
  }
  return {
    reusable: staleReasons.length === 0,
    staleReasons,
    priorInputDigest,
    currentInputDigest: currentReport.inputHashes.reportInputDigest,
  };
}

const REQUEST_ALLOWED_KEYS = new Set([
  'candidates',
  'flowDocuments',
  'referenceDocuments',
  'scope',
  'expectedRuleVersion',
  'expectedWorkerContractVersion',
  'priorReport',
]);
const CANDIDATE_ALLOWED_KEYS = new Set([
  'payload',
  'source',
  'expectedSha256',
  'stateCode',
  'ownerUserId',
  'intendedRoles',
  'reviewedDecisions',
]);
const BINDING_ALLOWED_KEYS = new Set([
  'expectedSha256',
  'intendedRoles',
  'reviewedDecisions',
  'expectedRuleVersion',
  'expectedWorkerContractVersion',
  'priorReport',
]);
const SCOPE_ALLOWED_KEYS = new Set([
  'scopeKind',
  'projectRef',
  'actorUserId',
  'manifestId',
  'manifestSha256',
  'expectedBaselineSha256',
  'scanComplete',
  'incompletenessReasons',
  'entries',
]);
const SCOPE_ENTRY_ALLOWED_KEYS = new Set([
  'processId',
  'processVersion',
  'stateCode',
  'ownerUserId',
  'payloadSha256',
  'payload',
]);

function assertDirectionInput(condition: boolean, message: string): asserts condition {
  if (!condition) {
    throw new CliError(message, { code: 'ELEMENTARY_DIRECTION_INPUT_INVALID', exitCode: 2 });
  }
}

export function assertValidProcessStructure(
  payload: JsonObject,
  label: string,
): NormalizedEnvelope {
  const decoded = normalizeProcessEnvelope(payload);
  assertDirectionInput(
    !decoded.ambiguous,
    `${label} has ambiguous or malformed process envelope (${decoded.invalidMetadataReason}).`,
  );
  const canonical = decoded.payload;
  const identity = exactDatasetIdentity(canonical, 'process');
  assertDirectionInput(
    identity.id !== null &&
      UUID_PATTERN.test(identity.id) &&
      identity.version !== null &&
      VERSION_PATTERN.test(identity.version),
    `${label} must declare a valid canonical UUID and NN.NN.NNN dataSetVersion.`,
  );
  const root = canonical.processDataSet as JsonObject;
  const exchangesNode = root.exchanges;
  assertDirectionInput(
    isRecord(exchangesNode),
    `${label}.processDataSet.exchanges must be a non-empty exchanges object.`,
  );
  const list = exchangesNode.exchange;
  const rawExchanges = isRecord(list) ? [list] : Array.isArray(list) ? list : null;
  assertDirectionInput(
    rawExchanges !== null && rawExchanges.length > 0 && rawExchanges.every(isRecord),
    `${label}.processDataSet.exchanges.exchange must be a non-empty object or array of objects.`,
  );
  const refId = extractReferenceExchangeInternalId(root);
  const refMatches = refId
    ? rawExchanges.filter((exch) => exchangeInternalIdToken(exch) === refId).length
    : 0;
  assertDirectionInput(
    refMatches === 1,
    `${label} must declare a quantitativeReference pointing to exactly one Process exchange.`,
  );
  return decoded;
}

export function assertNoCompetingDatasetWrapper(payload: JsonObject, label: string): void {
  const competing = [
    ...TRANSPORT_WRAPPER_KEYS.filter(
      (key) => Object.hasOwn(payload, key) && payload[key] !== undefined,
    ),
    ...DATASET_ROOT_KEYS.filter(
      (key) =>
        key !== 'processDataSet' && Object.hasOwn(payload, key) && payload[key] !== undefined,
    ),
  ];
  assertDirectionInput(
    competing.length === 0,
    `${label} cannot mix canonical processDataSet with competing wrapper field(s): ${competing.join(', ')}.`,
  );
}

export function validateEvidenceEnvelopeList(
  entries: unknown,
  label: string,
): EvidenceEnvelopeInput[] {
  assertDirectionInput(
    Array.isArray(entries) && entries.every(isRecord),
    `${label} must be an array of JSON objects.`,
  );
  for (const [index, entry] of entries.entries()) {
    const normalized = normalizeEvidenceEnvelope(entry);
    assertDirectionInput(
      !normalized.ambiguous,
      `${label}[${index}] has malformed or conflicting evidence envelope (${normalized.invalidMetadataReason}).`,
    );
  }
  return entries as EvidenceEnvelopeInput[];
}

function validateIntendedRoles(value: unknown, label: string): IntendedExchangeRoleBinding[] {
  assertDirectionInput(
    Array.isArray(value) &&
      value.every(
        (item) =>
          isRecord(item) &&
          typeof item.exchangeInternalId === 'string' &&
          item.exchangeInternalId.trim().length > 0 &&
          typeof item.candidateSha256 === 'string' &&
          SHA256_PATTERN.test(item.candidateSha256) &&
          typeof item.sourceRole === 'string' &&
          item.sourceRole.trim().length > 0 &&
          typeof item.sourceEvidenceRef === 'string' &&
          item.sourceEvidenceRef.trim().length > 0,
      ),
    `${label} entries require non-empty exchangeInternalId, 64-hex candidateSha256, sourceRole, and sourceEvidenceRef.`,
  );
  return value as IntendedExchangeRoleBinding[];
}

function validateReviewedDecisions(value: unknown, label: string): ReviewedSemanticDecision[] {
  assertDirectionInput(
    Array.isArray(value) &&
      value.every(
        (item) =>
          isRecord(item) &&
          typeof item.exchangeInternalId === 'string' &&
          item.exchangeInternalId.trim().length > 0 &&
          typeof item.candidateSha256 === 'string' &&
          SHA256_PATTERN.test(item.candidateSha256) &&
          typeof item.flowId === 'string' &&
          UUID_PATTERN.test(item.flowId) &&
          typeof item.flowVersion === 'string' &&
          VERSION_PATTERN.test(item.flowVersion) &&
          typeof item.decision === 'string' &&
          item.decision.trim().length > 0 &&
          typeof item.rationale === 'string' &&
          item.rationale.trim().length > 0 &&
          typeof item.reviewedBy === 'string' &&
          item.reviewedBy.trim().length > 0,
      ),
    `${label} entries require complete non-empty binding metadata (exchangeInternalId, candidateSha256, flowId, flowVersion, decision, rationale, reviewedBy).`,
  );
  return value as ReviewedSemanticDecision[];
}

export function parseElementaryDirectionBindings(value: unknown): JsonObject {
  assertDirectionInput(isRecord(value), 'elementary direction bindings must be a JSON object.');
  const unknownKeys = Object.keys(value).filter((key) => !BINDING_ALLOWED_KEYS.has(key));
  assertDirectionInput(
    unknownKeys.length === 0,
    `Unsupported elementary direction binding field(s): ${unknownKeys.join(', ')}.`,
  );
  const out: JsonObject = {};
  if (value.expectedSha256 !== undefined) {
    assertDirectionInput(
      typeof value.expectedSha256 === 'string' && SHA256_PATTERN.test(value.expectedSha256),
      'expectedSha256 must be a 64-char lowercase hex SHA-256.',
    );
    out.expected_sha256 = value.expectedSha256;
  }
  if (value.intendedRoles !== undefined) {
    out.intended_roles = validateIntendedRoles(value.intendedRoles, 'intendedRoles');
  }
  if (value.reviewedDecisions !== undefined) {
    out.reviewed_decisions = validateReviewedDecisions(
      value.reviewedDecisions,
      'reviewedDecisions',
    );
  }
  if (value.expectedRuleVersion !== undefined) {
    assertDirectionInput(
      typeof value.expectedRuleVersion === 'string' && value.expectedRuleVersion.trim().length > 0,
      'expectedRuleVersion must be a non-empty string.',
    );
    out.expected_rule_version = value.expectedRuleVersion;
  }
  if (value.expectedWorkerContractVersion !== undefined) {
    assertDirectionInput(
      typeof value.expectedWorkerContractVersion === 'string' &&
        value.expectedWorkerContractVersion.trim().length > 0,
      'expectedWorkerContractVersion must be a non-empty string.',
    );
    out.expected_worker_contract_version = value.expectedWorkerContractVersion;
  }
  if (value.priorReport !== undefined && value.priorReport !== null) {
    assertDirectionInput(isRecord(value.priorReport), 'priorReport must be a JSON object.');
    out.prior_report = value.priorReport;
  }
  return out;
}

function parseCandidateEntry(entry: unknown, index: number): ElementaryFlowDirectionCandidateInput {
  assertDirectionInput(isRecord(entry), `candidates[${index}] must be a JSON object.`);
  if (Object.hasOwn(entry, 'processDataSet')) {
    assertDirectionInput(
      Object.keys(entry).length === 1 && isRecord(entry.processDataSet),
      `candidates[${index}] raw processDataSet form cannot carry sibling wrapper fields; use { payload: { processDataSet }, ... }.`,
    );
    const decoded = assertValidProcessStructure(entry, `candidates[${index}]`);
    return { payload: decoded.payload };
  }
  const unknownKeys = Object.keys(entry).filter((key) => !CANDIDATE_ALLOWED_KEYS.has(key));
  assertDirectionInput(
    unknownKeys.length === 0,
    `candidates[${index}] contains unsupported field(s): ${unknownKeys.join(', ')}.`,
  );
  assertDirectionInput(
    isRecord(entry.payload),
    `candidates[${index}] must be a processDataSet or { payload: processDataSet, ... }.`,
  );
  const decoded = assertValidProcessStructure(entry.payload, `candidates[${index}].payload`);
  if (entry.source !== undefined) {
    assertDirectionInput(
      typeof entry.source === 'string' && entry.source.trim().length > 0,
      `candidates[${index}].source must be a non-empty string.`,
    );
  }
  if (entry.expectedSha256 !== undefined) {
    assertDirectionInput(
      typeof entry.expectedSha256 === 'string' && SHA256_PATTERN.test(entry.expectedSha256),
      `candidates[${index}].expectedSha256 must be a 64-char lowercase hex SHA-256.`,
    );
    assertDirectionInput(
      decoded.expectedSha256 === null || decoded.expectedSha256 === entry.expectedSha256,
      `candidates[${index}].payload declares a nested expectedSha256 conflicting with candidate.expectedSha256.`,
    );
  }
  if (entry.stateCode !== undefined && entry.stateCode !== null) {
    assertDirectionInput(
      Number.isInteger(entry.stateCode),
      `candidates[${index}].stateCode must be an integer.`,
    );
    assertDirectionInput(
      decoded.stateCode === null || decoded.stateCode === entry.stateCode,
      `candidates[${index}].payload declares a nested state_code conflicting with candidate.stateCode.`,
    );
  }
  if (entry.ownerUserId !== undefined && entry.ownerUserId !== null) {
    assertDirectionInput(
      typeof entry.ownerUserId === 'string' &&
        (entry.ownerUserId.length === 0 || entry.ownerUserId === entry.ownerUserId.trim()),
      `candidates[${index}].ownerUserId must be an exact unpadded string or null.`,
    );
    const outerOwner = exactString(entry.ownerUserId);
    assertDirectionInput(
      decoded.ownerUserId === null ||
        (outerOwner !== null && decoded.ownerUserId.toLowerCase() === outerOwner.toLowerCase()),
      `candidates[${index}].payload declares a nested owner conflicting with candidate.ownerUserId.`,
    );
  }
  const effectiveExpectedSha256 =
    typeof entry.expectedSha256 === 'string' ? entry.expectedSha256 : decoded.expectedSha256;
  const effectiveStateCode =
    typeof entry.stateCode === 'number' ? entry.stateCode : decoded.stateCode;
  const effectiveOwnerUserId =
    typeof entry.ownerUserId === 'string' ? exactString(entry.ownerUserId) : decoded.ownerUserId;
  return {
    payload: decoded.payload,
    ...(typeof entry.source === 'string' ? { source: entry.source } : {}),
    ...(effectiveExpectedSha256 !== null ? { expectedSha256: effectiveExpectedSha256 } : {}),
    ...(effectiveStateCode !== null ? { stateCode: effectiveStateCode } : {}),
    ...(effectiveOwnerUserId !== null ? { ownerUserId: effectiveOwnerUserId } : {}),
    ...(entry.intendedRoles !== undefined
      ? {
          intendedRoles: validateIntendedRoles(
            entry.intendedRoles,
            `candidates[${index}].intendedRoles`,
          ),
        }
      : {}),
    ...(entry.reviewedDecisions !== undefined
      ? {
          reviewedDecisions: validateReviewedDecisions(
            entry.reviewedDecisions,
            `candidates[${index}].reviewedDecisions`,
          ),
        }
      : {}),
  };
}

export function parseElementaryFlowDirectionScope(
  value: unknown,
): ElementaryFlowDirectionScopeInput {
  assertDirectionInput(isRecord(value), 'scope must be a JSON object.');
  const unknownScopeKeys = Object.keys(value).filter((key) => !SCOPE_ALLOWED_KEYS.has(key));
  assertDirectionInput(
    unknownScopeKeys.length === 0,
    `Unsupported scope field(s): ${unknownScopeKeys.join(', ')}.`,
  );
  assertDirectionInput(
    value.scopeKind === 'editor' || value.scopeKind === 'public_release',
    'scope.scopeKind must be "editor" or "public_release".',
  );
  assertDirectionInput(typeof value.projectRef === 'string', 'scope.projectRef must be a string.');
  assertDirectionInput(typeof value.manifestId === 'string', 'scope.manifestId must be a string.');
  assertDirectionInput(
    typeof value.scanComplete === 'boolean',
    'scope.scanComplete must be a boolean.',
  );
  if (value.actorUserId !== undefined && value.actorUserId !== null) {
    assertDirectionInput(
      typeof value.actorUserId === 'string' &&
        (value.actorUserId.length === 0 || value.actorUserId === value.actorUserId.trim()),
      'scope.actorUserId must be an exact unpadded string or null.',
    );
  }
  if (value.manifestSha256 !== undefined) {
    assertDirectionInput(
      typeof value.manifestSha256 === 'string' && SHA256_PATTERN.test(value.manifestSha256),
      'scope.manifestSha256 must be a 64-char lowercase hex SHA-256.',
    );
  }
  if (value.expectedBaselineSha256 !== undefined) {
    assertDirectionInput(
      typeof value.expectedBaselineSha256 === 'string' &&
        SHA256_PATTERN.test(value.expectedBaselineSha256),
      'scope.expectedBaselineSha256 must be a 64-char lowercase hex SHA-256.',
    );
  }
  if (value.incompletenessReasons !== undefined) {
    assertDirectionInput(
      Array.isArray(value.incompletenessReasons) &&
        value.incompletenessReasons.every((item) => typeof item === 'string'),
      'scope.incompletenessReasons must be an array of strings.',
    );
  }
  assertDirectionInput(
    Array.isArray(value.entries),
    'scope.entries must be an array of { processId, processVersion, stateCode, payload: processDataSet } objects.',
  );
  const parsedEntries: ScopeProcessEntry[] = value.entries.map((entry, index) => {
    assertDirectionInput(
      isRecord(entry) &&
        Object.keys(entry).every((key) => SCOPE_ENTRY_ALLOWED_KEYS.has(key)) &&
        typeof entry.processId === 'string' &&
        UUID_PATTERN.test(entry.processId) &&
        typeof entry.processVersion === 'string' &&
        VERSION_PATTERN.test(entry.processVersion) &&
        typeof entry.stateCode === 'number' &&
        Number.isInteger(entry.stateCode) &&
        (entry.ownerUserId === undefined ||
          entry.ownerUserId === null ||
          (typeof entry.ownerUserId === 'string' &&
            (entry.ownerUserId.length === 0 || entry.ownerUserId === entry.ownerUserId.trim()))) &&
        (entry.payloadSha256 === undefined ||
          (typeof entry.payloadSha256 === 'string' && SHA256_PATTERN.test(entry.payloadSha256))) &&
        isRecord(entry.payload),
      `scope.entries[${index}] must declare valid processId, processVersion, stateCode, and payload.`,
    );
    const decoded = assertValidProcessStructure(entry.payload, `scope.entries[${index}].payload`);
    assertDirectionInput(
      decoded.stateCode === null || decoded.stateCode === entry.stateCode,
      `scope.entries[${index}].payload declares a nested state_code conflicting with entry.stateCode.`,
    );
    const outerOwner = exactString(entry.ownerUserId);
    assertDirectionInput(
      decoded.ownerUserId === null ||
        (outerOwner !== null && decoded.ownerUserId.toLowerCase() === outerOwner.toLowerCase()),
      `scope.entries[${index}].payload declares a nested owner conflicting with entry.ownerUserId.`,
    );
    assertDirectionInput(
      decoded.expectedSha256 === null ||
        entry.payloadSha256 === undefined ||
        decoded.expectedSha256 === entry.payloadSha256,
      `scope.entries[${index}].payload declares a nested expectedSha256 conflicting with entry.payloadSha256.`,
    );
    const effectivePayloadSha256 = entry.payloadSha256 ?? decoded.expectedSha256;
    return {
      processId: entry.processId,
      processVersion: entry.processVersion,
      stateCode: entry.stateCode,
      ...(entry.ownerUserId !== undefined ? { ownerUserId: entry.ownerUserId } : {}),
      ...(effectivePayloadSha256 !== null ? { payloadSha256: effectivePayloadSha256 } : {}),
      payload: decoded.payload,
    };
  });
  return {
    scopeKind: value.scopeKind,
    projectRef: value.projectRef,
    ...(value.actorUserId !== undefined ? { actorUserId: value.actorUserId as string | null } : {}),
    manifestId: value.manifestId,
    ...(typeof value.manifestSha256 === 'string' ? { manifestSha256: value.manifestSha256 } : {}),
    ...(typeof value.expectedBaselineSha256 === 'string'
      ? { expectedBaselineSha256: value.expectedBaselineSha256 }
      : {}),
    scanComplete: value.scanComplete,
    ...(Array.isArray(value.incompletenessReasons)
      ? { incompletenessReasons: value.incompletenessReasons as string[] }
      : {}),
    entries: parsedEntries,
  };
}

export function parseElementaryFlowDirectionRequest(
  request: JsonObject,
): ElementaryFlowDirectionInput {
  const unknownKeys = Object.keys(request).filter((key) => !REQUEST_ALLOWED_KEYS.has(key));
  assertDirectionInput(
    unknownKeys.length === 0,
    `Unsupported check-elementary-directions field(s): ${unknownKeys.join(', ')}.`,
  );
  assertDirectionInput(
    Array.isArray(request.candidates) && request.candidates.length > 0,
    'check-elementary-directions requires a non-empty candidates array.',
  );
  const candidates = request.candidates.map(parseCandidateEntry);
  const flowDocuments =
    request.flowDocuments !== undefined
      ? validateEvidenceEnvelopeList(request.flowDocuments, 'flowDocuments')
      : undefined;
  const referenceDocuments =
    request.referenceDocuments !== undefined
      ? validateEvidenceEnvelopeList(request.referenceDocuments, 'referenceDocuments')
      : undefined;
  const scope =
    request.scope === undefined || request.scope === null
      ? null
      : parseElementaryFlowDirectionScope(request.scope);
  if (request.expectedRuleVersion !== undefined) {
    assertDirectionInput(
      typeof request.expectedRuleVersion === 'string' &&
        request.expectedRuleVersion.trim().length > 0,
      'expectedRuleVersion must be a non-empty string.',
    );
  }
  if (request.expectedWorkerContractVersion !== undefined) {
    assertDirectionInput(
      typeof request.expectedWorkerContractVersion === 'string' &&
        request.expectedWorkerContractVersion.trim().length > 0,
      'expectedWorkerContractVersion must be a non-empty string.',
    );
  }
  if (request.priorReport !== undefined && request.priorReport !== null) {
    assertDirectionInput(isRecord(request.priorReport), 'priorReport must be a JSON object.');
  }
  return {
    candidates,
    ...(flowDocuments ? { flowDocuments } : {}),
    ...(referenceDocuments ? { referenceDocuments } : {}),
    scope,
    ...(typeof request.expectedRuleVersion === 'string'
      ? { expectedRuleVersion: request.expectedRuleVersion }
      : {}),
    ...(typeof request.expectedWorkerContractVersion === 'string'
      ? { expectedWorkerContractVersion: request.expectedWorkerContractVersion }
      : {}),
    ...(isRecord(request.priorReport) ? { priorReport: request.priorReport } : {}),
  };
}
