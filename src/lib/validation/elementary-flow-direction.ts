import { isRecord, type JsonObject } from '../dataset/local.js';
import { sha256Json } from '../platform/canonical-json-hash.js';
import { loadCliPackageVersion } from '../platform/package-version.js';
import {
  ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
  ELEMENTARY_FLOW_DIRECTION_SCHEMA,
  WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
  buildProcessAllocationContext,
  exactString,
  exchangeInternalIdToken,
  identityKey,
  parseWorkerCalculationAmount,
  parseWorkerExchangeDirection,
  resolveCanonicalElementaryClassification,
  resolveFlowReferencePropertyUnit,
  type AllocationTargetFlowType,
  type CanonicalFlowClassification,
  type ExchangeDirection,
  type FlowReferencePropertyResolution,
  type ProcessAllocationContext,
} from './elementary-flow-direction-rules.js';
import {
  UUID_PATTERN,
  VERSION_PATTERN,
  assertNoCompetingDatasetWrapper,
  compareStrings,
  computeScopeManifestSha256,
  exactDatasetIdentity,
  extractReferenceExchangeInternalId,
  isEligibleForScope,
  makeFinding,
  normalizeEvidenceEnvelope,
  normalizeProcessEnvelope,
  parseElementaryDirectionBindings,
  parseElementaryFlowDirectionRequest,
  parseElementaryFlowDirectionScope,
  trimmed,
  validateEvidenceEnvelopeList,
  verifyElementaryFlowDirectionReportFreshness,
  type CandidateDirectionAdmissionReport,
  type CandidateInputHashRecord,
  type ElementaryFlowDirectionFinding,
  type ElementaryFlowDirectionInput,
  type ElementaryFlowDirectionReport,
  type EvidenceEnvelopeInput,
  type EvidenceHashRecord,
  type ExchangeDirectionOccurrence,
  type FindingCategory,
  type FindingLocator,
  type FlowDirectionAxisReport,
  type FlowVersionSummary,
  type IntendedExchangeRoleBinding,
  type ReportFreshnessCheck,
  type ReviewedSemanticDecision,
} from './elementary-flow-direction-input.js';

export {
  ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
  ELEMENTARY_FLOW_DIRECTION_SCHEMA,
  WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
  assertNoCompetingDatasetWrapper,
  computeScopeManifestSha256,
  normalizeEvidenceEnvelope,
  parseElementaryDirectionBindings,
  parseElementaryFlowDirectionScope,
  validateEvidenceEnvelopeList,
  verifyElementaryFlowDirectionReportFreshness,
};
export type {
  CandidateDirectionAdmissionReport,
  ElementaryFlowDirectionCandidateInput,
  ElementaryFlowDirectionFinding,
  ElementaryFlowDirectionInput,
  ElementaryFlowDirectionReport,
  ElementaryFlowDirectionScopeInput,
  EvidenceEnvelopeInput,
  ExchangeDirectionOccurrence,
  FindingCategory,
  FindingLocator,
  FlowDirectionAxisReport,
  FlowVersionSummary,
  IntendedExchangeRoleBinding,
  IntendedExchangeSourceRole,
  ReportFreshnessCheck,
  ReviewedSemanticDecision,
  ScopeProcessEntry,
} from './elementary-flow-direction-input.js';

function inspectProcessPayload(canonicalPayload: JsonObject): {
  validStructure: boolean;
  structureReason?: string;
  identity: { id: string | null; version: string | null };
  referenceInternalId: string | null;
  rawExchanges: unknown[];
} {
  if (!isRecord(canonicalPayload.processDataSet)) {
    return {
      validStructure: false,
      structureReason: 'process_dataset_missing',
      identity: { id: null, version: null },
      referenceInternalId: null,
      rawExchanges: [],
    };
  }
  const identity = exactDatasetIdentity(canonicalPayload, 'process');
  const root = canonicalPayload.processDataSet;
  const referenceInternalId = extractReferenceExchangeInternalId(root);
  const hasValidIdentity =
    identity.id !== null &&
    UUID_PATTERN.test(identity.id) &&
    identity.version !== null &&
    VERSION_PATTERN.test(identity.version);

  const exchangesNode = root.exchanges;
  if (!isRecord(exchangesNode)) {
    return {
      validStructure: false,
      structureReason:
        exchangesNode === undefined
          ? 'process_inventory_empty_or_unreferenced'
          : 'process_exchanges_malformed',
      identity,
      referenceInternalId,
      rawExchanges: [],
    };
  }
  const rawExch = exchangesNode.exchange;
  if (rawExch !== undefined && !isRecord(rawExch) && !Array.isArray(rawExch)) {
    return {
      validStructure: false,
      structureReason: 'process_exchanges_malformed',
      identity,
      referenceInternalId,
      rawExchanges: [],
    };
  }
  const rawExchanges = rawExch === undefined ? [] : Array.isArray(rawExch) ? rawExch : [rawExch];
  if (rawExchanges.length === 0) {
    return {
      validStructure: false,
      structureReason: 'process_inventory_empty_or_unreferenced',
      identity,
      referenceInternalId,
      rawExchanges: [],
    };
  }
  const refMatches = referenceInternalId
    ? rawExchanges.filter(
        (exch) => isRecord(exch) && exchangeInternalIdToken(exch) === referenceInternalId,
      ).length
    : 0;
  if (!hasValidIdentity) {
    return {
      validStructure: false,
      structureReason: 'process_identity_invalid',
      identity,
      referenceInternalId,
      rawExchanges,
    };
  }
  if (refMatches !== 1) {
    return {
      validStructure: false,
      structureReason: 'process_inventory_empty_or_unreferenced',
      identity,
      referenceInternalId,
      rawExchanges,
    };
  }
  return {
    validStructure: true,
    identity,
    referenceInternalId,
    rawExchanges,
  };
}

function evaluateIntendedRole(
  intended: IntendedExchangeRoleBinding,
  reviewed: ReviewedSemanticDecision | undefined,
  classification: CanonicalFlowClassification,
  declaredDirection: ExchangeDirection | null,
  amount: ReturnType<typeof parseWorkerCalculationAmount>,
  flowId: string,
  flowVersion: string,
  exchangePath: string,
  exchangeLocator: FindingLocator,
): { defect?: ElementaryFlowDirectionFinding; unresolved?: ElementaryFlowDirectionFinding } {
  const role = intended.sourceRole;
  if (role === 'emission' || role === 'resource_withdrawal') {
    if (classification.status !== 'mapped' || classification.canonicalRole !== role) {
      return {
        defect: makeFinding(
          'candidate_semantic_defect',
          'resource_emission_product_confusion',
          flowId,
          `Intended role ${role} at ${exchangePath} conflicts with Flow ${flowId}@${flowVersion} (${classification.status === 'mapped' ? classification.canonicalRole : classification.flowType}).`,
          [exchangeLocator],
          {
            intendedRole: role,
            sourceEvidenceRef: intended.sourceEvidenceRef,
            flowType: classification.flowType,
            canonicalRole: classification.canonicalRole,
          },
        ),
      };
    }
    return {};
  }
  if (role === 'purchased_product_or_service') {
    if (
      classification.status !== 'non_elementary' ||
      classification.flowType !== 'Product flow' ||
      declaredDirection === 'Output'
    ) {
      return {
        defect: makeFinding(
          'candidate_semantic_defect',
          'resource_emission_product_confusion',
          flowId,
          `Intended role ${role} at ${exchangePath} requires a Product flow with Input direction, not ${classification.flowType} (${declaredDirection ?? 'invalid'}).`,
          [exchangeLocator],
          {
            intendedRole: role,
            sourceEvidenceRef: intended.sourceEvidenceRef,
            flowType: classification.flowType,
            declaredDirection,
          },
        ),
      };
    }
    return {};
  }
  if (role === 'co_product_or_reference_output') {
    if (
      classification.status !== 'non_elementary' ||
      classification.flowType !== 'Product flow' ||
      declaredDirection === 'Input'
    ) {
      return {
        defect: makeFinding(
          'candidate_semantic_defect',
          'resource_emission_product_confusion',
          flowId,
          `Intended role ${role} at ${exchangePath} requires a Product flow with Output direction, not ${classification.flowType} (${declaredDirection ?? 'invalid'}).`,
          [exchangeLocator],
          {
            intendedRole: role,
            sourceEvidenceRef: intended.sourceEvidenceRef,
            flowType: classification.flowType,
            declaredDirection,
          },
        ),
      };
    }
    return {};
  }
  if (role === 'waste_output' || role === 'waste_input') {
    const expectedWasteDir = role === 'waste_output' ? 'Output' : 'Input';
    if (
      classification.status !== 'non_elementary' ||
      classification.flowType !== 'Waste flow' ||
      (declaredDirection !== null && declaredDirection !== expectedWasteDir)
    ) {
      return {
        defect: makeFinding(
          'candidate_semantic_defect',
          'resource_emission_product_confusion',
          flowId,
          `Intended role ${role} at ${exchangePath} requires a Waste flow with direction ${expectedWasteDir}.`,
          [exchangeLocator],
          {
            intendedRole: role,
            sourceEvidenceRef: intended.sourceEvidenceRef,
            flowType: classification.flowType,
          },
        ),
      };
    }
    return {};
  }
  if (role === 'co2_capture_uptake') {
    const boundaryConfirmed =
      reviewed !== undefined &&
      reviewed.flowId.toLowerCase() === flowId.toLowerCase() &&
      reviewed.flowVersion === flowVersion &&
      reviewed.decision === 'boundary_representation_confirmed' &&
      reviewed.reviewedBy.trim().length > 0 &&
      reviewed.rationale.trim().length > 0;
    const admitted =
      classification.status === 'mapped' &&
      classification.canonicalRole === 'resource_withdrawal' &&
      classification.compartmentCatId === '2.3' &&
      declaredDirection === 'Input' &&
      amount.status === 'finite_nonzero' &&
      amount.attributedValue > 0 &&
      boundaryConfirmed;
    if (admitted) return {};
    // Wrong-direction mapped flows are already emitted as elementary_direction_mismatch by evaluateExchange.
    if (
      classification.status === 'mapped' &&
      declaredDirection !== null &&
      declaredDirection !== classification.expectedDirection
    ) {
      return {};
    }
    return {
      unresolved: makeFinding(
        'unresolved_semantics',
        'capture_uptake_representation_unresolved',
        flowId,
        `Intentional CO2 capture/uptake at ${exchangePath} requires a Resources-from-air (2.3.*) Flow as Input with strictly positive finite attributed withdrawal and reviewed boundary confirmation; automatic direction/sign reversal is forbidden.`,
        [exchangeLocator],
        {
          intendedRole: role,
          sourceEvidenceRef: intended.sourceEvidenceRef,
          flowType: classification.flowType,
          declaredDirection,
          amount: amount.value,
          attributedAmount: amount.attributedValue,
          boundaryConfirmed,
          automaticReversalForbidden: true,
        },
      ),
    };
  }
  return {
    unresolved: makeFinding(
      'unresolved_semantics',
      'intended_role_unresolved',
      flowId,
      `Intended role "${role}" at ${exchangePath} is not a recognized canonical source role.`,
      [exchangeLocator],
      { intendedRole: role, sourceEvidenceRef: intended.sourceEvidenceRef },
    ),
  };
}

export function analyzeElementaryFlowDirections(
  input: ElementaryFlowDirectionInput,
): ElementaryFlowDirectionReport {
  const runtimeVersion = loadCliPackageVersion();
  const findings: ElementaryFlowDirectionFinding[] = [];
  const incompletenessReasons: string[] = [];
  const integrityFailures = new Set<string>();

  if (
    input.expectedRuleVersion !== undefined &&
    input.expectedRuleVersion !== ELEMENTARY_FLOW_DIRECTION_RULE_VERSION
  ) {
    incompletenessReasons.push('rule_version_drift');
    integrityFailures.add('rule_version_drift');
    findings.push(
      makeFinding(
        'scan_incompleteness',
        'rule_version_drift',
        null,
        `Expected rule version ${input.expectedRuleVersion} does not match current ${ELEMENTARY_FLOW_DIRECTION_RULE_VERSION}.`,
        [{ processId: null, processVersion: null, processRole: 'scope' }],
      ),
    );
  }
  if (
    input.expectedWorkerContractVersion !== undefined &&
    input.expectedWorkerContractVersion !== WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION
  ) {
    incompletenessReasons.push('worker_contract_drift');
    integrityFailures.add('worker_contract_drift');
    findings.push(
      makeFinding(
        'scan_incompleteness',
        'worker_contract_drift',
        null,
        `Expected worker contract version ${input.expectedWorkerContractVersion} does not match current ${WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION}.`,
        [{ processId: null, processVersion: null, processRole: 'scope' }],
      ),
    );
  }

  const scope = input.scope ?? null;
  const scopeKind = scope?.scopeKind ?? 'candidate_only';
  const projectRef = scope ? trimmed(scope.projectRef) : null;
  const actorUserId = scope ? exactString(scope.actorUserId) : null;
  const manifestId = scope ? trimmed(scope.manifestId) : null;
  const scopeDeclaredReasons = [...(scope?.incompletenessReasons ?? [])].sort(compareStrings);
  const manifestSha256 = scope ? computeScopeManifestSha256(scope) : null;
  const scopeScanComplete = scope ? scope.scanComplete && scopeDeclaredReasons.length === 0 : false;

  const eligibleBackgroundEntries: Array<{
    processId: string;
    processVersion: string;
    payload: JsonObject;
    payloadSha256: string;
  }> = [];
  const manifestEntrySummaries: ElementaryFlowDirectionReport['selectedScopeManifest']['entries'] =
    [];
  const backgroundDeclaredPayloadHashes: ElementaryFlowDirectionReport['inputHashes']['backgroundDeclaredPayloadHashes'] =
    [];

  if (!scope) {
    incompletenessReasons.push('scope_manifest_missing');
    findings.push(
      makeFinding(
        'scan_incompleteness',
        'scope_manifest_missing',
        null,
        'No frozen editor or public_release scope manifest was supplied; calculation readiness cannot be certified from candidate payloads alone.',
        [{ processId: null, processVersion: null, processRole: 'scope' }],
      ),
    );
  } else {
    if (!projectRef || !manifestId) {
      incompletenessReasons.push('scope_identity_incomplete');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'scope_identity_incomplete',
          null,
          'Scope manifest must declare non-empty projectRef and manifestId.',
          [{ processId: null, processVersion: null, processRole: 'scope' }],
        ),
      );
    }
    if (scope.scopeKind === 'editor' && (!actorUserId || !UUID_PATTERN.test(actorUserId))) {
      incompletenessReasons.push('editor_actor_identity_missing');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'editor_actor_identity_missing',
          null,
          'Editor scope requires a verified actorUserId UUID.',
          [{ processId: null, processVersion: null, processRole: 'scope' }],
        ),
      );
    }
    if (!scope.scanComplete) {
      const reasons =
        scopeDeclaredReasons.length > 0 ? scopeDeclaredReasons : ['scope_scan_incomplete'];
      incompletenessReasons.push(...reasons);
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'scope_scan_incomplete',
          null,
          `Frozen ${scope.scopeKind} scope scan is incomplete (${reasons.join(', ')}); calculation readiness is blocked.`,
          [{ processId: null, processVersion: null, processRole: 'scope' }],
          { reasons },
        ),
      );
    } else if (scopeDeclaredReasons.length > 0) {
      incompletenessReasons.push(...scopeDeclaredReasons, 'scope_incompleteness_reasons_present');
      integrityFailures.add('scope_incompleteness_reasons_present');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'scope_scan_incomplete',
          null,
          `Frozen ${scope.scopeKind} scope declared non-empty incompletenessReasons (${scopeDeclaredReasons.join(', ')}) alongside scanComplete=true.`,
          [{ processId: null, processVersion: null, processRole: 'scope' }],
          { reasons: scopeDeclaredReasons },
        ),
      );
    }
    if (scope.manifestSha256 !== undefined && scope.manifestSha256 !== manifestSha256) {
      incompletenessReasons.push('selected_baseline_drift');
      integrityFailures.add('manifest_sha256_mismatch');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'selected_baseline_drift',
          null,
          'Declared scope.manifestSha256 does not match the canonical hash of scope.entries.',
          [{ processId: null, processVersion: null, processRole: 'scope' }],
          { declaredManifestSha256: scope.manifestSha256, computedManifestSha256: manifestSha256 },
          'manifest_sha256_mismatch',
        ),
      );
    }
    if (
      scope.expectedBaselineSha256 !== undefined &&
      scope.expectedBaselineSha256 !== manifestSha256
    ) {
      incompletenessReasons.push('selected_baseline_drift');
      integrityFailures.add('expected_baseline_sha256_mismatch');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'selected_baseline_drift',
          null,
          'Selected baseline digest drifted from the frozen scope manifest.',
          [{ processId: null, processVersion: null, processRole: 'scope' }],
          {
            expectedBaselineSha256: scope.expectedBaselineSha256,
            actualManifestSha256: manifestSha256,
          },
          'expected_baseline_sha256_mismatch',
        ),
      );
    }

    for (const entry of scope.entries) {
      const decoded = normalizeProcessEnvelope(entry.payload);
      const payload = decoded.payload;
      const payloadSha256 = sha256Json(payload);
      const ownerUserId = exactString(entry.ownerUserId);
      const effectivePayloadSha256 = entry.payloadSha256 ?? decoded.expectedSha256;
      const nestedShaConflict =
        entry.payloadSha256 !== undefined &&
        decoded.expectedSha256 !== null &&
        entry.payloadSha256 !== decoded.expectedSha256;

      backgroundDeclaredPayloadHashes.push({
        processId: entry.processId,
        processVersion: entry.processVersion,
        declaredPayloadSha256: effectivePayloadSha256,
      });

      const nestedStateConflict =
        decoded.stateCode !== null && decoded.stateCode !== entry.stateCode;
      const nestedOwnerConflict =
        decoded.ownerUserId !== null &&
        (!ownerUserId || decoded.ownerUserId.toLowerCase() !== ownerUserId.toLowerCase());
      if (decoded.ambiguous || nestedStateConflict || nestedOwnerConflict || nestedShaConflict) {
        const reason =
          decoded.invalidMetadataReason ??
          (nestedStateConflict
            ? 'evidence_state_code_conflict'
            : nestedOwnerConflict
              ? 'evidence_owner_conflict'
              : 'evidence_expected_sha256_invalid');
        incompletenessReasons.push(reason);
        integrityFailures.add(reason);
        manifestEntrySummaries.push({
          processId: entry.processId,
          processVersion: entry.processVersion,
          stateCode: entry.stateCode,
          ownerUserId,
          payloadSha256,
          eligible: false,
        });
        findings.push(
          makeFinding(
            'scan_incompleteness',
            reason,
            null,
            `Background process ${entry.processId}@${entry.processVersion} has ambiguous or conflicting nested visibility/hash metadata (${reason}).`,
            [
              {
                processId: entry.processId,
                processVersion: entry.processVersion,
                processRole: 'background',
              },
            ],
            {
              declaredStateCode: entry.stateCode,
              nestedStateCode: decoded.stateCode,
              declaredOwnerUserId: ownerUserId,
              nestedOwnerUserId: decoded.ownerUserId,
            },
          ),
        );
        continue;
      }

      const identity = exactDatasetIdentity(payload, 'process');
      const eligibility = isEligibleForScope(
        scope.scopeKind,
        actorUserId,
        entry.stateCode,
        ownerUserId,
      );
      manifestEntrySummaries.push({
        processId: entry.processId,
        processVersion: entry.processVersion,
        stateCode: entry.stateCode,
        ownerUserId,
        payloadSha256,
        eligible: eligibility.eligible,
      });
      if (!eligibility.eligible) {
        incompletenessReasons.push(eligibility.reason!);
        integrityFailures.add(eligibility.reason!);
        findings.push(
          makeFinding(
            'scan_incompleteness',
            eligibility.reason!,
            null,
            `Background process ${entry.processId}@${entry.processVersion} (state_code=${entry.stateCode}) is outside ${scopeKind} scope eligibility.`,
            [
              {
                processId: entry.processId,
                processVersion: entry.processVersion,
                processRole: 'background',
              },
            ],
            { stateCode: entry.stateCode, ownerUserId, scopeKind },
          ),
        );
        continue;
      }
      if (
        (effectivePayloadSha256 !== null && effectivePayloadSha256 !== payloadSha256) ||
        identity.id?.toLowerCase() !== entry.processId.toLowerCase() ||
        identity.version !== entry.processVersion
      ) {
        incompletenessReasons.push('selected_baseline_drift');
        integrityFailures.add('entry_payload_drift');
        findings.push(
          makeFinding(
            'scan_incompleteness',
            'selected_baseline_drift',
            null,
            `Background process ${entry.processId}@${entry.processVersion} drifted from its declared manifest identity or hash.`,
            [
              {
                processId: entry.processId,
                processVersion: entry.processVersion,
                processRole: 'background',
              },
            ],
            undefined,
            'entry_payload_drift',
          ),
        );
        continue;
      }
      eligibleBackgroundEntries.push({
        processId: entry.processId,
        processVersion: entry.processVersion,
        payload,
        payloadSha256,
      });
    }
  }

  // Normalize ALL supplied evidence entries (flowDocuments and referenceDocuments) through one strict visibility/hash gate.
  const flowPropertiesByKey = new Map<string, { payload: JsonObject; payloadSha256: string }>();
  const conflictingFlowPropertyKeys = new Set<string>();
  const unitGroupsByKey = new Map<string, { payload: JsonObject; payloadSha256: string }>();
  const conflictingUnitGroupKeys = new Set<string>();
  const rawFlowEnvelopes: Array<{
    payload: JsonObject;
    payloadSha256: string;
    stateCode: number | null;
    ownerUserId: string | null;
  }> = [];
  const allFlowHashRecords: EvidenceHashRecord[] = [];
  const allReferenceHashRecords: EvidenceHashRecord[] = [];

  const ingestEvidence = (
    entry: EvidenceEnvelopeInput,
    sourceChannel: 'flowDocuments' | 'referenceDocuments',
  ) => {
    const normalized = normalizeEvidenceEnvelope(entry);
    const payload = normalized.payload;
    const payloadSha256 = sha256Json(payload);
    const kind = isRecord(payload.flowDataSet)
      ? 'flow'
      : isRecord(payload.flowPropertyDataSet)
        ? 'flowproperty'
        : isRecord(payload.unitGroupDataSet)
          ? 'unitgroup'
          : 'unknown';
    const identity =
      kind === 'flow' || kind === 'flowproperty' || kind === 'unitgroup'
        ? exactDatasetIdentity(payload, kind)
        : { id: null, version: null };
    const hashRecord: EvidenceHashRecord = {
      kind,
      id: identity.id,
      version: identity.version,
      payloadSha256,
      declaredExpectedSha256: normalized.expectedSha256,
      metadataStatus: normalized.invalidMetadataReason ?? 'ok',
      stateCode: normalized.stateCode,
      ownerUserId: normalized.ownerUserId,
    };
    if (sourceChannel === 'flowDocuments' || kind === 'flow') {
      allFlowHashRecords.push(hashRecord);
    } else {
      allReferenceHashRecords.push(hashRecord);
    }
    const locatorRole =
      kind === 'flow' ? ('flow_evidence' as const) : ('reference_evidence' as const);
    const evidenceLocator: FindingLocator = {
      processId: null,
      processVersion: null,
      processRole: locatorRole,
      flowId: identity.id,
      flowVersion: identity.version,
    };

    if (normalized.ambiguous) {
      const reason = normalized.invalidMetadataReason!;
      incompletenessReasons.push(reason);
      integrityFailures.add(reason);
      findings.push(
        makeFinding(
          'scan_incompleteness',
          reason,
          identity.id,
          `Supplied ${kind} evidence has ambiguous or invalid visibility/hash metadata (${reason}).`,
          [evidenceLocator],
          { sourceChannel },
        ),
      );
      return;
    }
    if (normalized.expectedSha256 !== null && normalized.expectedSha256 !== payloadSha256) {
      incompletenessReasons.push('reference_evidence_stale');
      integrityFailures.add('reference_evidence_stale');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'reference_evidence_stale',
          identity.id,
          `Supplied ${kind} evidence ${identity.id ?? 'unknown'}@${identity.version ?? 'unknown'} does not match expectedSha256.`,
          [evidenceLocator],
          { sourceChannel },
        ),
      );
      return;
    }
    if (normalized.stateCode !== null && scope) {
      const eligibility = isEligibleForScope(
        scope.scopeKind,
        actorUserId,
        normalized.stateCode,
        normalized.ownerUserId,
      );
      if (!eligibility.eligible) {
        const outCode = kind === 'flow' ? 'out_of_scope_flow_reference' : 'out_of_scope_reference';
        incompletenessReasons.push(outCode);
        integrityFailures.add(outCode);
        findings.push(
          makeFinding(
            'scan_incompleteness',
            outCode,
            identity.id,
            `Referenced ${kind} ${identity.id ?? 'unknown'}@${identity.version ?? 'unknown'} (state_code=${normalized.stateCode}) is outside ${scope.scopeKind} scope eligibility.`,
            [evidenceLocator],
            {
              kind,
              stateCode: normalized.stateCode,
              ownerUserId: normalized.ownerUserId,
              scopeKind: scope.scopeKind,
              sourceChannel,
            },
          ),
        );
        return;
      }
    }
    if (kind === 'flow') {
      rawFlowEnvelopes.push({
        payload,
        payloadSha256,
        stateCode: normalized.stateCode,
        ownerUserId: normalized.ownerUserId,
      });
      return;
    }
    const validRefIdentity =
      identity.id !== null &&
      UUID_PATTERN.test(identity.id) &&
      identity.version !== null &&
      VERSION_PATTERN.test(identity.version);
    if (!validRefIdentity) {
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'reference_evidence_identity_invalid',
          identity.id,
          `Supplied ${kind} document is missing canonical UUID or NN.NN.NNN version.`,
          [evidenceLocator],
          { kind },
        ),
      );
      return;
    }
    if (kind === 'flowproperty') {
      const fpKey = identityKey(identity.id!, identity.version!);
      const existing = flowPropertiesByKey.get(fpKey);
      if (existing) {
        if (existing.payloadSha256 !== payloadSha256) {
          conflictingFlowPropertyKeys.add(fpKey);
          findings.push(
            makeFinding(
              'unresolved_semantics',
              'reference_evidence_conflict',
              null,
              `Conflicting FlowProperty documents were supplied for exact identity ${identity.id}@${identity.version}.`,
              [evidenceLocator],
              { kind: 'flowproperty' },
            ),
          );
        }
        return;
      }
      flowPropertiesByKey.set(fpKey, { payload, payloadSha256 });
      return;
    }
    const ugKey = identityKey(identity.id!, identity.version!);
    const existing = unitGroupsByKey.get(ugKey);
    if (existing) {
      if (existing.payloadSha256 !== payloadSha256) {
        conflictingUnitGroupKeys.add(ugKey);
        findings.push(
          makeFinding(
            'unresolved_semantics',
            'reference_evidence_conflict',
            null,
            `Conflicting UnitGroup documents were supplied for exact identity ${identity.id}@${identity.version}.`,
            [evidenceLocator],
            { kind: 'unitgroup' },
          ),
        );
      }
      return;
    }
    unitGroupsByKey.set(ugKey, { payload, payloadSha256 });
  };

  for (const doc of input.referenceDocuments ?? []) {
    ingestEvidence(doc, 'referenceDocuments');
  }
  for (const doc of input.flowDocuments ?? []) {
    ingestEvidence(doc, 'flowDocuments');
  }

  const resolvedFpMap = new Map<string, JsonObject>();
  for (const [k, v] of flowPropertiesByKey) resolvedFpMap.set(k, v.payload);
  const resolvedUgMap = new Map<string, JsonObject>();
  for (const [k, v] of unitGroupsByKey) resolvedUgMap.set(k, v.payload);

  const flowsByExactKey = new Map<
    string,
    {
      id: string;
      version: string;
      payloadSha256: string;
      classification: CanonicalFlowClassification;
      referenceProperty: FlowReferencePropertyResolution;
    }
  >();
  const conflictingFlowKeys = new Set<string>();

  for (const item of rawFlowEnvelopes) {
    const identity = exactDatasetIdentity(item.payload, 'flow');
    if (
      !identity.id ||
      !UUID_PATTERN.test(identity.id) ||
      !identity.version ||
      !VERSION_PATTERN.test(identity.version)
    ) {
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'flow_evidence_identity_missing',
          identity.id,
          'Supplied Flow document is missing canonical UUID or NN.NN.NNN dataSetVersion.',
          [
            {
              processId: null,
              processVersion: null,
              processRole: 'flow_evidence',
              flowId: identity.id,
              flowVersion: identity.version,
            },
          ],
        ),
      );
      continue;
    }
    const key = identityKey(identity.id, identity.version);
    const existing = flowsByExactKey.get(key);
    if (existing) {
      if (existing.payloadSha256 !== item.payloadSha256) {
        conflictingFlowKeys.add(key);
        findings.push(
          makeFinding(
            'unresolved_semantics',
            'flow_evidence_conflict',
            identity.id,
            `Conflicting Flow documents were supplied for exact identity ${identity.id}@${identity.version}.`,
            [
              {
                processId: null,
                processVersion: null,
                processRole: 'flow_evidence',
                flowId: identity.id,
                flowVersion: identity.version,
              },
            ],
          ),
        );
      }
      continue;
    }
    flowsByExactKey.set(key, {
      id: identity.id,
      version: identity.version,
      payloadSha256: item.payloadSha256,
      classification: resolveCanonicalElementaryClassification(item.payload),
      referenceProperty: resolveFlowReferencePropertyUnit(
        item.payload,
        resolvedFpMap,
        resolvedUgMap,
        conflictingFlowPropertyKeys,
        conflictingUnitGroupKeys,
      ),
    });
  }

  const resolveFlowTypeForAllocation = (
    flowId: string,
    flowVersion: string,
  ): AllocationTargetFlowType => {
    const key = identityKey(flowId, flowVersion);
    if (conflictingFlowKeys.has(key)) return 'unresolved';
    const record = flowsByExactKey.get(key);
    if (!record) return 'unresolved';
    if (record.classification.status === 'non_elementary') return record.classification.flowType;
    if (record.classification.status === 'mapped') return 'Elementary flow';
    return 'unresolved';
  };

  const occurrences: ExchangeDirectionOccurrence[] = [];
  const candidateReports: CandidateDirectionAdmissionReport[] = [];
  const candidateHashRecords: CandidateInputHashRecord[] = [];
  const candidateExactPayloads = new Set<string>();

  const evaluateExchange = (params: {
    processId: string | null;
    processVersion: string | null;
    processRole: 'candidate' | 'background';
    candidateIndex: number | null;
    exchangeIndex: number;
    exchange: JsonObject;
    allocationContext: ProcessAllocationContext;
    intended?: IntendedExchangeRoleBinding;
    reviewed?: ReviewedSemanticDecision;
  }): { defects: number; unresolved: number; stale: boolean } => {
    let defects = 0;
    let unresolved = 0;
    let stale = false;
    const {
      processId,
      processVersion,
      processRole,
      candidateIndex,
      exchangeIndex,
      exchange,
      allocationContext,
      intended,
      reviewed,
    } = params;
    const defectCategory: FindingCategory =
      processRole === 'candidate' ? 'candidate_semantic_defect' : 'background_conflict';
    const ref = isRecord(exchange.referenceToFlowDataSet) ? exchange.referenceToFlowDataSet : {};
    const flowId = exactString(ref['@refObjectId']);
    const flowVersion = exactString(ref['@version']);
    const refType = exactString(ref['@type']);
    const internalId = exchangeInternalIdToken(exchange);
    const exchangePath = `/processDataSet/exchanges/exchange/${exchangeIndex}`;
    const declaredDirectionRaw = exchange.exchangeDirection;
    const declaredDirection = parseWorkerExchangeDirection(declaredDirectionRaw);
    const amount = parseWorkerCalculationAmount(exchange, allocationContext);
    const exchangeLocator: FindingLocator = {
      processId,
      processVersion,
      processRole,
      ...(candidateIndex !== null ? { candidateIndex } : {}),
      exchangeInternalId: internalId,
      exchangePath,
      flowId,
      flowVersion,
      declaredDirection:
        declaredDirection ??
        (typeof declaredDirectionRaw === 'string' ? declaredDirectionRaw : null),
      amount: amount.value,
    };

    if (internalId === null) {
      defects += 1;
      findings.push(
        makeFinding(
          defectCategory,
          'exchange_internal_id_missing',
          flowId,
          `Exchange ${exchangePath} in ${processRole} process is missing a non-blank @dataSetInternalID.`,
          [exchangeLocator],
        ),
      );
    }

    if (declaredDirection === null) {
      defects += 1;
      findings.push(
        makeFinding(
          defectCategory,
          'unsupported_exchange_direction',
          flowId,
          `Exchange ${exchangePath} in ${processRole} process declares unsupported exchangeDirection; only exact "Input" or "Output" is supported.`,
          [exchangeLocator],
        ),
      );
    }
    const isReferenceExchange =
      internalId !== null &&
      allocationContext.referenceInternalId === internalId &&
      allocationContext.referenceExchangeCount === 1;
    const referencePivotInvalid =
      isReferenceExchange &&
      (amount.status !== 'finite_nonzero' ||
        !Number.isFinite(1 / Math.abs(amount.attributedValue)));
    if (amount.status === 'invalid' || referencePivotInvalid) {
      defects += 1;
      findings.push(
        makeFinding(
          defectCategory,
          'invalid_exchange_amount',
          flowId,
          referencePivotInvalid
            ? `Quantitative reference exchange ${exchangePath} in ${processRole} process must have a nonzero finite invertible amount.`
            : `Exchange ${exchangePath} in ${processRole} process has a missing, non-finite, or malformed calculation/allocation amount.`,
          [exchangeLocator],
        ),
      );
    }

    const flowRefValid =
      flowId !== null &&
      UUID_PATTERN.test(flowId) &&
      flowVersion !== null &&
      VERSION_PATTERN.test(flowVersion) &&
      refType === 'flow data set';
    if (!flowRefValid) {
      unresolved += 1;
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'exchange_flow_reference_incomplete',
          flowId,
          `Exchange ${exchangePath} in ${processRole} process ${processId ?? 'unknown'}@${processVersion ?? 'unknown'} must declare exact canonical Flow UUID, NN.NN.NNN version, and "@type": "flow data set".`,
          [exchangeLocator],
        ),
      );
      return { defects, unresolved, stale };
    }

    let matchedReviewed: ReviewedSemanticDecision | undefined = reviewed;
    if (
      reviewed !== undefined &&
      (reviewed.flowId.toLowerCase() !== flowId.toLowerCase() ||
        reviewed.flowVersion !== flowVersion)
    ) {
      matchedReviewed = undefined;
      stale = true;
      incompletenessReasons.push('reviewed_decision_flow_mismatch');
      integrityFailures.add('reviewed_decision_flow_mismatch');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'reviewed_decision_flow_mismatch',
          flowId,
          `Reviewed decision for exchange ${exchangePath} targets ${reviewed.flowId}@${reviewed.flowVersion} instead of current Flow ${flowId}@${flowVersion}.`,
          [exchangeLocator],
          {
            reviewedFlowId: reviewed.flowId,
            reviewedFlowVersion: reviewed.flowVersion,
            exchangeFlowId: flowId,
            exchangeFlowVersion: flowVersion,
          },
        ),
      );
    }

    const observationInclusion: ExchangeDirectionOccurrence['observationInclusion'] =
      declaredDirection === null || amount.status === 'invalid'
        ? 'invalid_observation'
        : amount.status === 'exact_zero'
          ? amount.allocationZero
            ? 'excluded_allocation_zero'
            : 'excluded_exact_zero'
          : 'included_finite_nonzero';

    occurrences.push({
      processId,
      processVersion,
      processRole,
      candidateIndex,
      exchangeInternalId: internalId,
      exchangeIndex,
      exchangePath,
      flowId,
      flowVersion,
      declaredDirectionRaw,
      declaredDirection,
      amountStatus: amount.status,
      amount: amount.value,
      attributedAmount: amount.attributedValue,
      allocationZero: amount.allocationZero,
      isNegativeAmount: amount.isNegative,
      observationInclusion,
      intendedRole: intended ? String(intended.sourceRole) : null,
      sourceEvidenceRef: intended ? intended.sourceEvidenceRef : null,
      reviewedDecision: matchedReviewed ? matchedReviewed.decision : null,
    });

    const exactKey = identityKey(flowId, flowVersion);
    if (conflictingFlowKeys.has(exactKey)) {
      unresolved += 1;
      return { defects, unresolved, stale };
    }
    const flowRecord = flowsByExactKey.get(exactKey);
    if (!flowRecord) {
      unresolved += 1;
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'missing_exact_flow_evidence',
          flowId,
          `Exact Flow evidence ${flowId}@${flowVersion} referenced by ${processRole} process is missing; direction semantics cannot pass without exact Flow classification and reference property/unit.`,
          [exchangeLocator],
        ),
      );
      return { defects, unresolved, stale };
    }

    if (flowRecord.referenceProperty.status === 'unresolved') {
      unresolved += 1;
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'flow_reference_property_unresolved',
          flowId,
          `Referenced Flow ${flowId}@${flowVersion} lacks complete valid reference property/unit chain (${flowRecord.referenceProperty.reason}).`,
          [exchangeLocator],
          { reason: flowRecord.referenceProperty.reason },
        ),
      );
    }

    const classification = flowRecord.classification;
    if (classification.status === 'unresolved') {
      unresolved += 1;
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'elementary_classification_unresolved',
          flowId,
          `Referenced Flow ${flowId}@${flowVersion} has unresolved canonical classification (${classification.unresolvedReason}); missing or unrecognized semantics never pass.`,
          [exchangeLocator],
          { reason: classification.unresolvedReason, flowType: classification.flowType },
        ),
      );
      return { defects, unresolved, stale };
    }

    // Canonical direction rule applies to all mapped elementary exchanges regardless of zero/allocation-zero exclusion.
    if (
      classification.status === 'mapped' &&
      declaredDirection !== null &&
      declaredDirection !== classification.expectedDirection
    ) {
      defects += 1;
      findings.push(
        makeFinding(
          defectCategory,
          'elementary_direction_mismatch',
          flowId,
          `Elementary flow ${flowId}@${flowVersion} (${classification.canonicalRole}) expects ${classification.expectedDirection} but ${processRole} exchange ${exchangePath} declares ${declaredDirection}.`,
          [exchangeLocator],
          {
            canonicalRole: classification.canonicalRole,
            expectedDirection: classification.expectedDirection,
            declaredDirection,
            categoryPath: classification.categoryPath,
            preservesSignedAmount: true,
            automaticReversalForbidden: true,
          },
        ),
      );
    }

    if (processRole === 'candidate') {
      if (intended) {
        const roleOutcome = evaluateIntendedRole(
          intended,
          matchedReviewed,
          classification,
          declaredDirection,
          amount,
          flowId,
          flowVersion,
          exchangePath,
          exchangeLocator,
        );
        if (roleOutcome.defect) {
          defects += 1;
          findings.push(roleOutcome.defect);
        }
        if (roleOutcome.unresolved) {
          unresolved += 1;
          findings.push(roleOutcome.unresolved);
        }
      } else if (classification.status === 'mapped' && amount.status === 'finite_nonzero') {
        unresolved += 1;
        findings.push(
          makeFinding(
            'unresolved_semantics',
            'missing_intended_role_binding',
            flowId,
            `Candidate elementary exchange ${exchangePath} (${flowId}@${flowVersion}) lacks a source-backed intendedRole binding.`,
            [exchangeLocator],
          ),
        );
      }
    }

    return { defects, unresolved, stale };
  };

  for (const [candidateIndex, candidate] of input.candidates.entries()) {
    const decodedCandidate = normalizeProcessEnvelope(candidate.payload);
    const payload = decodedCandidate.payload;
    const payloadSha256 = sha256Json(payload);
    const inspected = inspectProcessPayload(payload);
    const identity = inspected.identity;
    const source = candidate.source ?? `candidate#${candidateIndex}`;

    const effectiveExpectedSha256 = candidate.expectedSha256 ?? decodedCandidate.expectedSha256;
    const candidateShaConflict =
      candidate.expectedSha256 !== undefined &&
      decodedCandidate.expectedSha256 !== null &&
      candidate.expectedSha256 !== decodedCandidate.expectedSha256;
    const outerStateCode = candidate.stateCode ?? null;
    const effectiveStateCode = outerStateCode ?? decodedCandidate.stateCode;
    const candidateStateConflict =
      outerStateCode !== null &&
      decodedCandidate.stateCode !== null &&
      outerStateCode !== decodedCandidate.stateCode;
    const outerOwnerUserId = exactString(candidate.ownerUserId);
    const effectiveOwnerUserId = outerOwnerUserId ?? decodedCandidate.ownerUserId;
    const candidateOwnerConflict =
      outerOwnerUserId !== null &&
      decodedCandidate.ownerUserId !== null &&
      outerOwnerUserId.toLowerCase() !== decodedCandidate.ownerUserId.toLowerCase();

    const sortedIntendedRoles = [...(candidate.intendedRoles ?? [])].sort((left, right) =>
      compareStrings(
        JSON.stringify([
          left.exchangeInternalId,
          left.sourceRole,
          left.sourceEvidenceRef,
          left.candidateSha256,
        ]),
        JSON.stringify([
          right.exchangeInternalId,
          right.sourceRole,
          right.sourceEvidenceRef,
          right.candidateSha256,
        ]),
      ),
    );
    const sortedReviewedDecisions = [...(candidate.reviewedDecisions ?? [])].sort((left, right) =>
      compareStrings(
        JSON.stringify([
          left.exchangeInternalId,
          left.flowId,
          left.flowVersion,
          left.decision,
          left.rationale,
          left.reviewedBy,
          left.candidateSha256,
        ]),
        JSON.stringify([
          right.exchangeInternalId,
          right.flowId,
          right.flowVersion,
          right.decision,
          right.rationale,
          right.reviewedBy,
          right.candidateSha256,
        ]),
      ),
    );
    candidateHashRecords.push({
      index: candidateIndex,
      source,
      id: identity.id,
      version: identity.version,
      payloadSha256,
      declaredExpectedSha256: effectiveExpectedSha256,
      stateCode: effectiveStateCode,
      ownerUserId: effectiveOwnerUserId,
      intendedRolesSha256: sha256Json(sortedIntendedRoles),
      reviewedDecisionsSha256: sha256Json(sortedReviewedDecisions),
    });
    if (identity.id && identity.version) {
      candidateExactPayloads.add(`${identityKey(identity.id, identity.version)}#${payloadSha256}`);
    }

    let defects = 0;
    let unresolved = 0;
    let stale = false;
    const locatorBase: FindingLocator = {
      processId: identity.id,
      processVersion: identity.version,
      processRole: 'candidate',
      candidateIndex,
    };

    if (decodedCandidate.ambiguous || !inspected.validStructure) {
      defects += 1;
      const reason = decodedCandidate.invalidMetadataReason ?? inspected.structureReason!;
      if (decodedCandidate.ambiguous) {
        incompletenessReasons.push(reason);
        integrityFailures.add(reason);
      }
      findings.push(
        makeFinding(
          'candidate_semantic_defect',
          'process_structure_malformed',
          null,
          `Candidate ${source} has ambiguous or malformed Process structure (${reason}).`,
          [locatorBase],
          { reason },
        ),
      );
    }

    if (candidateStateConflict || candidateOwnerConflict || candidateShaConflict) {
      stale = true;
      const reason = candidateStateConflict
        ? 'evidence_state_code_conflict'
        : candidateOwnerConflict
          ? 'evidence_owner_conflict'
          : 'evidence_expected_sha256_invalid';
      incompletenessReasons.push(reason);
      integrityFailures.add(reason);
      findings.push(
        makeFinding(
          'scan_incompleteness',
          reason,
          null,
          `Candidate ${source} declares conflicting outer and nested visibility/hash metadata (${reason}).`,
          [locatorBase],
        ),
      );
    } else if (effectiveStateCode !== null && scope) {
      const eligibility = isEligibleForScope(
        scope.scopeKind,
        actorUserId,
        effectiveStateCode,
        effectiveOwnerUserId,
      );
      if (!eligibility.eligible) {
        stale = true;
        incompletenessReasons.push(eligibility.reason!);
        integrityFailures.add(eligibility.reason!);
        findings.push(
          makeFinding(
            'scan_incompleteness',
            eligibility.reason!,
            null,
            `Candidate ${source} (state_code=${effectiveStateCode}) is outside ${scope.scopeKind} scope eligibility.`,
            [locatorBase],
            { stateCode: effectiveStateCode, ownerUserId: effectiveOwnerUserId },
          ),
        );
      }
    }

    if (effectiveExpectedSha256 !== null && effectiveExpectedSha256 !== payloadSha256) {
      stale = true;
      incompletenessReasons.push('candidate_hash_stale');
      integrityFailures.add('candidate_hash_stale');
      findings.push(
        makeFinding(
          'scan_incompleteness',
          'candidate_hash_stale',
          null,
          `Candidate ${source} payload hash does not match expectedSha256.`,
          [locatorBase],
        ),
      );
    }

    const rolesByExchange = new Map<string, IntendedExchangeRoleBinding>();
    const rolesGrouped = new Map<string, IntendedExchangeRoleBinding[]>();
    for (const binding of sortedIntendedRoles) {
      if (binding.candidateSha256 !== payloadSha256) {
        stale = true;
        incompletenessReasons.push('intended_role_hash_stale');
        integrityFailures.add('intended_role_hash_stale');
        findings.push(
          makeFinding(
            'scan_incompleteness',
            'intended_role_hash_stale',
            null,
            `Intended role binding for exchange ${binding.exchangeInternalId} does not match current candidate hash.`,
            [{ ...locatorBase, exchangeInternalId: binding.exchangeInternalId }],
          ),
        );
      } else {
        const list = rolesGrouped.get(binding.exchangeInternalId) ?? [];
        list.push(binding);
        rolesGrouped.set(binding.exchangeInternalId, list);
      }
    }
    for (const [exchangeId, list] of rolesGrouped) {
      if (list.length > 1) {
        defects += 1;
        findings.push(
          makeFinding(
            'candidate_semantic_defect',
            'duplicate_intended_role_binding',
            null,
            `Duplicate intendedRole binding for exchange ${exchangeId} in candidate ${source}.`,
            [{ ...locatorBase, exchangeInternalId: exchangeId }],
            { sourceRoles: list.map((item) => item.sourceRole) },
          ),
        );
      } else {
        rolesByExchange.set(exchangeId, list[0]!);
      }
    }

    const decisionsByExchange = new Map<string, ReviewedSemanticDecision>();
    const decisionsGrouped = new Map<string, ReviewedSemanticDecision[]>();
    for (const decision of sortedReviewedDecisions) {
      if (decision.candidateSha256 !== payloadSha256) {
        stale = true;
        incompletenessReasons.push('reviewed_decision_hash_stale');
        integrityFailures.add('reviewed_decision_hash_stale');
        findings.push(
          makeFinding(
            'scan_incompleteness',
            'reviewed_decision_hash_stale',
            decision.flowId,
            `Reviewed semantic decision for exchange ${decision.exchangeInternalId} does not match current candidate hash.`,
            [
              {
                ...locatorBase,
                exchangeInternalId: decision.exchangeInternalId,
                flowId: decision.flowId,
                flowVersion: decision.flowVersion,
              },
            ],
          ),
        );
      } else {
        const list = decisionsGrouped.get(decision.exchangeInternalId) ?? [];
        list.push(decision);
        decisionsGrouped.set(decision.exchangeInternalId, list);
      }
    }
    for (const [exchangeId, list] of decisionsGrouped) {
      if (list.length > 1) {
        defects += 1;
        findings.push(
          makeFinding(
            'candidate_semantic_defect',
            'duplicate_reviewed_decision',
            null,
            `Duplicate reviewedDecision binding for exchange ${exchangeId} in candidate ${source}.`,
            [{ ...locatorBase, exchangeInternalId: exchangeId }],
            {
              conflictingFlowIdentities: list.map((item) => `${item.flowId}@${item.flowVersion}`),
            },
          ),
        );
      } else {
        decisionsByExchange.set(exchangeId, list[0]!);
      }
    }

    const allocationContext = buildProcessAllocationContext(
      inspected.rawExchanges,
      inspected.referenceInternalId,
      resolveFlowTypeForAllocation,
    );
    const seenExchangeInternalIds = new Set<string>();
    for (const [exchangeIndex, rawExchange] of inspected.rawExchanges.entries()) {
      const exchangePath = `/processDataSet/exchanges/exchange/${exchangeIndex}`;
      if (!isRecord(rawExchange)) {
        defects += 1;
        findings.push(
          makeFinding(
            'candidate_semantic_defect',
            'exchange_entry_malformed',
            null,
            `Candidate ${source} contains a non-object exchange entry at ${exchangePath}.`,
            [{ ...locatorBase, exchangePath }],
          ),
        );
        continue;
      }
      const internalId = exchangeInternalIdToken(rawExchange);
      const isDuplicateId =
        internalId !== null && allocationContext.duplicateExchangeInternalIds.has(internalId);
      if (internalId) seenExchangeInternalIds.add(internalId);
      if (isDuplicateId) {
        defects += 1;
        findings.push(
          makeFinding(
            'candidate_semantic_defect',
            'duplicate_exchange_internal_id',
            null,
            `Candidate ${source} has duplicate exchange @dataSetInternalID "${internalId}" at ${exchangePath}; unique IDs are required for bindings and allocations.`,
            [{ ...locatorBase, exchangeInternalId: internalId, exchangePath }],
          ),
        );
      }
      const outcome = evaluateExchange({
        processId: identity.id,
        processVersion: identity.version,
        processRole: 'candidate',
        candidateIndex,
        exchangeIndex,
        exchange: rawExchange,
        allocationContext,
        intended: internalId && !isDuplicateId ? rolesByExchange.get(internalId) : undefined,
        reviewed: internalId && !isDuplicateId ? decisionsByExchange.get(internalId) : undefined,
      });
      defects += outcome.defects;
      unresolved += outcome.unresolved;
      if (outcome.stale) stale = true;
    }

    for (const binding of rolesByExchange.values()) {
      if (!seenExchangeInternalIds.has(binding.exchangeInternalId)) {
        stale = true;
        incompletenessReasons.push('intended_role_exchange_not_found');
        integrityFailures.add('intended_role_exchange_not_found');
        findings.push(
          makeFinding(
            'scan_incompleteness',
            'intended_role_exchange_not_found',
            null,
            `Intended role binding targets exchange ${binding.exchangeInternalId}, which does not exist in candidate ${source}.`,
            [{ ...locatorBase, exchangeInternalId: binding.exchangeInternalId }],
          ),
        );
      }
    }
    for (const decision of decisionsByExchange.values()) {
      if (!seenExchangeInternalIds.has(decision.exchangeInternalId)) {
        stale = true;
        incompletenessReasons.push('reviewed_decision_exchange_not_found');
        integrityFailures.add('reviewed_decision_exchange_not_found');
        findings.push(
          makeFinding(
            'scan_incompleteness',
            'reviewed_decision_exchange_not_found',
            decision.flowId,
            `Reviewed semantic decision targets exchange ${decision.exchangeInternalId}, which does not exist in candidate ${source}.`,
            [
              {
                ...locatorBase,
                exchangeInternalId: decision.exchangeInternalId,
                flowId: decision.flowId,
                flowVersion: decision.flowVersion,
              },
            ],
          ),
        );
      }
    }

    candidateReports.push({
      index: candidateIndex,
      source,
      id: identity.id,
      version: identity.version,
      payloadSha256,
      admissionStatus: stale
        ? 'blocked_stale_input'
        : defects > 0
          ? 'blocked_candidate_defect'
          : unresolved > 0
            ? 'blocked_unresolved_semantics'
            : 'admissible',
      defectCount: defects,
      unresolvedCount: unresolved,
      backgroundConflictCount: 0,
    });
  }

  let backgroundProcessCount = 0;
  for (const bg of eligibleBackgroundEntries) {
    if (
      candidateExactPayloads.has(
        `${identityKey(bg.processId, bg.processVersion)}#${bg.payloadSha256}`,
      )
    ) {
      continue;
    }
    backgroundProcessCount += 1;
    const inspected = inspectProcessPayload(bg.payload);
    if (!inspected.validStructure) {
      findings.push(
        makeFinding(
          'background_conflict',
          'process_structure_malformed',
          null,
          `Background process ${bg.processId}@${bg.processVersion} has malformed Process structure (${inspected.structureReason}).`,
          [
            {
              processId: bg.processId,
              processVersion: bg.processVersion,
              processRole: 'background',
            },
          ],
          { reason: inspected.structureReason },
        ),
      );
      continue;
    }
    const allocationContext = buildProcessAllocationContext(
      inspected.rawExchanges,
      inspected.referenceInternalId,
      resolveFlowTypeForAllocation,
    );
    for (const [exchangeIndex, rawExchange] of inspected.rawExchanges.entries()) {
      const exchangePath = `/processDataSet/exchanges/exchange/${exchangeIndex}`;
      if (!isRecord(rawExchange)) {
        findings.push(
          makeFinding(
            'background_conflict',
            'exchange_entry_malformed',
            null,
            `Background process ${bg.processId}@${bg.processVersion} contains a non-object exchange entry at ${exchangePath}.`,
            [
              {
                processId: bg.processId,
                processVersion: bg.processVersion,
                processRole: 'background',
                exchangePath,
              },
            ],
          ),
        );
        continue;
      }
      const internalId = exchangeInternalIdToken(rawExchange);
      if (internalId !== null && allocationContext.duplicateExchangeInternalIds.has(internalId)) {
        findings.push(
          makeFinding(
            'background_conflict',
            'duplicate_exchange_internal_id',
            null,
            `Background process ${bg.processId}@${bg.processVersion} has duplicate exchange @dataSetInternalID "${internalId}" at ${exchangePath}.`,
            [
              {
                processId: bg.processId,
                processVersion: bg.processVersion,
                processRole: 'background',
                exchangeInternalId: internalId,
                exchangePath,
              },
            ],
          ),
        );
      }
      evaluateExchange({
        processId: bg.processId,
        processVersion: bg.processVersion,
        processRole: 'background',
        candidateIndex: null,
        exchangeIndex,
        exchange: rawExchange,
        allocationContext,
      });
    }
  }

  const occurrencesByFlowUuid = new Map<string, ExchangeDirectionOccurrence[]>();
  for (const occurrence of occurrences) {
    const bucketKey = occurrence.flowId.toLowerCase();
    const list = occurrencesByFlowUuid.get(bucketKey) ?? [];
    list.push(occurrence);
    occurrencesByFlowUuid.set(bucketKey, list);
  }

  const flowReports: FlowDirectionAxisReport[] = [];
  let elementaryFlowsObserved = 0;
  let conflictingElementaryFlows = 0;
  let nonElementaryFlowsExempt = 0;

  for (const bucketKey of [...occurrencesByFlowUuid.keys()].sort(compareStrings)) {
    const flowOccurrences = [...occurrencesByFlowUuid.get(bucketKey)!].sort((left, right) =>
      compareStrings(
        JSON.stringify([
          left.processRole,
          left.processId,
          left.processVersion,
          String(left.exchangeIndex).padStart(6, '0'),
        ]),
        JSON.stringify([
          right.processRole,
          right.processId,
          right.processVersion,
          String(right.exchangeIndex).padStart(6, '0'),
        ]),
      ),
    );
    const canonicalFlowId = flowOccurrences[0]!.flowId;
    const versionMap = new Map<string, FlowVersionSummary>();
    const elementaryOccurrences: ExchangeDirectionOccurrence[] = [];
    let hasNonElementary = false;
    let hasUnresolvedFlow = false;

    for (const occ of flowOccurrences) {
      const exactKey = identityKey(occ.flowId, occ.flowVersion);
      const record = conflictingFlowKeys.has(exactKey) ? undefined : flowsByExactKey.get(exactKey);
      if (!versionMap.has(occ.flowVersion)) {
        if (!record) {
          versionMap.set(occ.flowVersion, {
            version: occ.flowVersion,
            evidencePresent: false,
            flowType: null,
            canonicalRole: null,
            expectedDirection: null,
            categoryPath: [],
            unresolvedReason: conflictingFlowKeys.has(exactKey)
              ? 'flow_evidence_conflict'
              : 'missing_exact_flow_evidence',
            referenceProperty: null,
          });
        } else {
          versionMap.set(occ.flowVersion, {
            version: occ.flowVersion,
            evidencePresent: true,
            flowType: record.classification.flowType,
            canonicalRole: record.classification.canonicalRole,
            expectedDirection: record.classification.expectedDirection,
            categoryPath: record.classification.categoryPath,
            unresolvedReason:
              record.classification.status === 'unresolved'
                ? record.classification.unresolvedReason
                : null,
            referenceProperty: record.referenceProperty,
          });
        }
      }
      if (!record) {
        hasUnresolvedFlow = true;
      } else if (record.classification.status === 'non_elementary') {
        hasNonElementary = true;
      } else {
        elementaryOccurrences.push(occ);
      }
    }

    const sortedVersions = [...versionMap.values()].sort((left, right) =>
      compareStrings(left.version, right.version),
    );
    const flowTypes = [...new Set(sortedVersions.map((v) => v.flowType).filter(Boolean))];
    const summaryFlowType =
      flowTypes.length === 1 ? flowTypes[0]! : flowTypes.length > 1 ? 'mixed' : null;

    if (flowTypes.length > 1) {
      findings.push(
        makeFinding(
          'unresolved_semantics',
          'mixed_flow_type_across_revisions',
          canonicalFlowId,
          `Flow UUID ${canonicalFlowId} resolves to multiple incompatible flow types (${flowTypes.join(', ')}) across exact revisions.`,
          flowOccurrences.map((occ) => ({
            processId: occ.processId,
            processVersion: occ.processVersion,
            processRole: occ.processRole,
            ...(occ.candidateIndex !== null ? { candidateIndex: occ.candidateIndex } : {}),
            exchangeInternalId: occ.exchangeInternalId,
            exchangePath: occ.exchangePath,
            flowId: occ.flowId,
            flowVersion: occ.flowVersion,
            declaredDirection: occ.declaredDirection,
            amount: occ.amount,
          })),
          { flowTypes },
        ),
      );
      const affectedCandidateIndices = new Set(
        flowOccurrences
          .map((occ) => occ.candidateIndex)
          .filter((index): index is number => index !== null),
      );
      for (const idx of affectedCandidateIndices) {
        const cand = candidateReports[idx]!;
        cand.unresolvedCount += 1;
        if (cand.admissionStatus === 'admissible') {
          cand.admissionStatus = 'blocked_unresolved_semantics';
        }
      }
    }

    if (elementaryOccurrences.length === 0) {
      const nonElementaryAll = hasNonElementary && !hasUnresolvedFlow;
      if (nonElementaryAll) nonElementaryFlowsExempt += 1;
      const activeAll = flowOccurrences.filter(
        (occ) =>
          occ.observationInclusion === 'included_finite_nonzero' && occ.declaredDirection !== null,
      );
      const observedAll = [
        ...new Set(activeAll.map((occ) => occ.declaredDirection!)),
      ].sort() as ExchangeDirection[];
      flowReports.push({
        flowId: canonicalFlowId,
        flowType: summaryFlowType,
        directionAxisApplicable: false,
        directionAxisStatus: nonElementaryAll ? 'exempt' : 'no_active_observations',
        observedActiveDirections: observedAll,
        crossFlowVersionConflict: false,
        versions: sortedVersions,
        occurrences: flowOccurrences,
      });
      continue;
    }

    elementaryFlowsObserved += 1;
    const activeOccurrences = elementaryOccurrences.filter(
      (occ) =>
        occ.observationInclusion === 'included_finite_nonzero' && occ.declaredDirection !== null,
    );
    const observedActiveDirections = [
      ...new Set(activeOccurrences.map((occ) => occ.declaredDirection!)),
    ].sort() as ExchangeDirection[];
    const isAmbiguous = observedActiveDirections.length > 1;
    const observedFlowVersions = new Set(activeOccurrences.map((occ) => occ.flowVersion));
    const crossFlowVersionConflict = isAmbiguous && observedFlowVersions.size > 1;

    if (isAmbiguous) {
      conflictingElementaryFlows += 1;
      const candidateActive = activeOccurrences.filter((occ) => occ.processRole === 'candidate');
      const backgroundActive = activeOccurrences.filter((occ) => occ.processRole === 'background');
      const candidateDirs = new Set(candidateActive.map((occ) => occ.declaredDirection!));
      const backgroundDirs = new Set(backgroundActive.map((occ) => occ.declaredDirection!));

      const toLocators = (items: ExchangeDirectionOccurrence[]): FindingLocator[] =>
        items.map((occ) => ({
          processId: occ.processId,
          processVersion: occ.processVersion,
          processRole: occ.processRole,
          ...(occ.candidateIndex !== null ? { candidateIndex: occ.candidateIndex } : {}),
          exchangeInternalId: occ.exchangeInternalId,
          exchangePath: occ.exchangePath,
          flowId: occ.flowId,
          flowVersion: occ.flowVersion,
          declaredDirection: occ.declaredDirection,
          amount: occ.amount,
        }));

      if (candidateDirs.size > 1) {
        const candidateKeys = new Set(
          candidateActive.map(
            (occ) => `${occ.candidateIndex}:${occ.processId}@${occ.processVersion}`,
          ),
        );
        const conflictScope = candidateKeys.size === 1 ? 'same_process' : 'cross_candidate';
        findings.push(
          makeFinding(
            'candidate_semantic_defect',
            'ambiguous_elementary_flow_direction_axis',
            canonicalFlowId,
            `Elementary Flow UUID ${canonicalFlowId} has conflicting active candidate directions (${observedActiveDirections.join(' vs ')}) (${conflictScope}).`,
            toLocators(candidateActive),
            {
              conflictScope,
              observedActiveDirections,
              crossFlowVersionConflict,
              observedFlowVersions: [...observedFlowVersions].sort(compareStrings),
              automaticReversalForbidden: true,
            },
            'candidate_axis_conflict',
          ),
        );
        for (const occ of candidateActive) {
          const cand = candidateReports[occ.candidateIndex!]!;
          cand.defectCount += 1;
          if (cand.admissionStatus === 'admissible') {
            cand.admissionStatus = 'blocked_candidate_defect';
          }
        }
      }

      if (backgroundActive.length > 0 && (backgroundDirs.size > 1 || candidateActive.length > 0)) {
        const conflictScope =
          backgroundDirs.size > 1 && candidateActive.length === 0
            ? 'background_internal'
            : 'candidate_vs_background';
        findings.push(
          makeFinding(
            'background_conflict',
            'ambiguous_elementary_flow_direction_axis',
            canonicalFlowId,
            `Elementary Flow UUID ${canonicalFlowId} has conflicting active directions (${observedActiveDirections.join(' vs ')}) across the frozen scope (${conflictScope}).`,
            toLocators(activeOccurrences),
            {
              conflictScope,
              observedActiveDirections,
              crossFlowVersionConflict,
              observedFlowVersions: [...observedFlowVersions].sort(compareStrings),
              automaticReversalForbidden: true,
            },
            'background_axis_conflict',
          ),
        );
        for (const occ of candidateActive) {
          candidateReports[occ.candidateIndex!]!.backgroundConflictCount += 1;
        }
      }
    }

    flowReports.push({
      flowId: canonicalFlowId,
      flowType: summaryFlowType,
      directionAxisApplicable: true,
      directionAxisStatus: isAmbiguous
        ? 'ambiguous'
        : observedActiveDirections.length === 0
          ? 'no_active_observations'
          : 'consistent',
      observedActiveDirections,
      crossFlowVersionConflict,
      versions: sortedVersions,
      occurrences: flowOccurrences,
    });
  }

  const sortEvidence = (records: EvidenceHashRecord[]) =>
    [...records].sort((left, right) =>
      compareStrings(
        JSON.stringify([
          left.kind,
          left.id,
          left.version,
          left.payloadSha256,
          left.declaredExpectedSha256,
          left.metadataStatus,
          left.stateCode,
          left.ownerUserId,
        ]),
        JSON.stringify([
          right.kind,
          right.id,
          right.version,
          right.payloadSha256,
          right.declaredExpectedSha256,
          right.metadataStatus,
          right.stateCode,
          right.ownerUserId,
        ]),
      ),
    );
  const sortedFlowHashes = sortEvidence(allFlowHashRecords);
  const sortedReferenceHashes = sortEvidence(allReferenceHashRecords);
  const sortedManifestEntries = [...manifestEntrySummaries].sort((left, right) =>
    compareStrings(
      `${left.processId}|${left.processVersion}|${left.payloadSha256}`,
      `${right.processId}|${right.processVersion}|${right.payloadSha256}`,
    ),
  );
  const sortedBackgroundDeclared = [...backgroundDeclaredPayloadHashes].sort((left, right) =>
    compareStrings(
      `${left.processId}|${left.processVersion}|${left.declaredPayloadSha256 ?? ''}`,
      `${right.processId}|${right.processVersion}|${right.declaredPayloadSha256 ?? ''}`,
    ),
  );
  const sortedIntegrityFailures = [...integrityFailures].sort(compareStrings);
  const scopeDeclaredManifestSha256 = scope?.manifestSha256 ?? null;
  const scopeExpectedBaselineSha256 = scope?.expectedBaselineSha256 ?? null;

  const reportInputDigest = sha256Json({
    ruleVersion: ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
    workerContractVersion: WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
    expectedRuleVersion: input.expectedRuleVersion ?? null,
    expectedWorkerContractVersion: input.expectedWorkerContractVersion ?? null,
    scopeIdentity: { scopeKind, projectRef, actorUserId, manifestId, manifestSha256 },
    scopeDeclaredManifestSha256,
    scopeExpectedBaselineSha256,
    scopeScanComplete,
    scopeIncompletenessReasons: scopeDeclaredReasons,
    backgroundDeclaredPayloadHashes: sortedBackgroundDeclared,
    integrityFailures: sortedIntegrityFailures,
    candidates: candidateHashRecords,
    flowDocuments: sortedFlowHashes,
    referenceDocuments: sortedReferenceHashes,
  });

  const buildReport = (
    currentFindings: ElementaryFlowDirectionFinding[],
    freshness?: ReportFreshnessCheck,
  ): ElementaryFlowDirectionReport => {
    const sortedFindings = [...currentFindings].sort((left, right) =>
      compareStrings(
        `${left.category}|${left.code}|${left.findingId}`,
        `${right.category}|${right.code}|${right.findingId}`,
      ),
    );
    const candidateSemanticDefects = sortedFindings.filter(
      (item) => item.category === 'candidate_semantic_defect',
    ).length;
    const backgroundConflicts = sortedFindings.filter(
      (item) => item.category === 'background_conflict',
    ).length;
    const unresolvedSemantics = sortedFindings.filter(
      (item) => item.category === 'unresolved_semantics',
    ).length;
    const scanIncompleteness = sortedFindings.filter(
      (item) => item.category === 'scan_incompleteness',
    ).length;
    const calculationReadiness: ElementaryFlowDirectionReport['calculationReadiness'] =
      candidateSemanticDefects > 0
        ? 'blocked_candidate_defect'
        : backgroundConflicts > 0
          ? 'blocked_background_conflict'
          : unresolvedSemantics > 0
            ? 'blocked_unresolved_semantics'
            : scanIncompleteness > 0
              ? 'blocked_incomplete_scope'
              : 'ready';
    const uniqueReasons = [...new Set(incompletenessReasons)].sort(compareStrings);
    return {
      schemaVersion: ELEMENTARY_FLOW_DIRECTION_SCHEMA,
      ruleVersion: ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
      workerContractVersion: WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
      runtimeVersion,
      status: calculationReadiness === 'ready' ? 'ready' : 'blocked',
      calculationReadiness,
      scopeIdentity: {
        scopeKind,
        projectRef,
        actorUserId,
        manifestId,
        manifestSha256,
      },
      completeness: {
        complete: scanIncompleteness === 0 && scope !== null && scopeScanComplete,
        candidateCount: candidateReports.length,
        backgroundProcessCount,
        resolvedFlowVersionCount: flowsByExactKey.size,
        scopeEvaluated: scope !== null,
        scanComplete: scopeScanComplete,
        incompletenessReasons: uniqueReasons,
        publicationReferenceClosure: {
          checked: false,
          note: 'Direction QA passing does not prove that exact referenced draft dependencies are published.',
        },
      },
      inputHashes: {
        candidates: candidateHashRecords,
        flowDocuments: sortedFlowHashes,
        referenceDocuments: sortedReferenceHashes,
        scopeManifestSha256: manifestSha256,
        scopeDeclaredManifestSha256,
        scopeExpectedBaselineSha256,
        scopeScanComplete,
        scopeIncompletenessReasons: scopeDeclaredReasons,
        backgroundDeclaredPayloadHashes: sortedBackgroundDeclared,
        integrityFailures: sortedIntegrityFailures,
        reportInputDigest,
      },
      selectedScopeManifest: {
        scopeKind,
        manifestId,
        manifestSha256,
        entryCount: sortedManifestEntries.length,
        entries: sortedManifestEntries,
      },
      counts: {
        findings: sortedFindings.length,
        candidateSemanticDefects,
        backgroundConflicts,
        unresolvedSemantics,
        scanIncompleteness,
        elementaryFlowsObserved,
        conflictingElementaryFlows,
        nonElementaryFlowsExempt,
      },
      candidates: candidateReports,
      flows: flowReports,
      findings: sortedFindings,
      ...(freshness ? { freshness } : {}),
    };
  };

  const baseReport = buildReport(findings);
  if (!input.priorReport) return baseReport;

  const freshness = verifyElementaryFlowDirectionReportFreshness(input.priorReport, baseReport);
  if (!freshness.reusable) {
    incompletenessReasons.push(...freshness.staleReasons);
    findings.push(
      makeFinding(
        'scan_incompleteness',
        'stale_direction_report',
        null,
        `Prior elementary-flow direction report is stale (${freshness.staleReasons.join(', ')}) and cannot be reused.`,
        [{ processId: null, processVersion: null, processRole: 'scope' }],
        { staleReasons: freshness.staleReasons },
      ),
    );
  }
  return buildReport(findings, freshness);
}

export function runElementaryFlowDirectionOperation(
  request: JsonObject,
): ElementaryFlowDirectionReport {
  return analyzeElementaryFlowDirections(parseElementaryFlowDirectionRequest(request));
}
