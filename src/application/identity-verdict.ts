import { contentDigest } from './dataset-content.js';
import { object, text, type DatasetType, type JsonObject } from './dataset-types.js';
import {
  DEFAULT_FRESHNESS_WINDOW_SECONDS,
  IDENTITY_PREFLIGHT_SCHEMA_VERSION,
  IDENTITY_VERDICT_SCHEMA_VERSION,
  MAX_FRESHNESS_WINDOW_SECONDS,
  type IdentityAdmissionDatasetType,
  type IdentityAdmissionSummary,
  type IdentityCandidateDisposition,
  type IdentityPreflightArtifact,
  type IdentityPreflightCandidate,
  type IdentityReusedTarget,
  type IdentityTargetInfo,
  type IdentityVerdictArtifact,
  type IdentityVerdictDecision,
  type IdentityVerdictPreflightBinding,
  type IdentityVerdictReviewer,
  type ParsedIdentityAdmissionContext,
  type ParsedPreflight,
} from './identity-verdict-types.js';
import {
  assertAllowedKeys,
  computeDecisionStatus,
  exactUuid,
  exactVersion,
  extractIdentityTargetInfo,
  failIdentity,
  parseCandidateDispositions,
  parsePreflightCore,
  parsePreflightRequestCandidates,
  parseReusedTarget,
  parseReviewer,
  parseSearchCoverage,
  parseVerdictArtifact,
  preflightDigestPayload,
  strictIsoUtc,
  strictOrigin,
  toPreflightBinding,
  validateFreshnessWindow,
  verdictDigestPayload,
} from './identity-verdict-parse.js';

export {
  DEFAULT_FRESHNESS_WINDOW_SECONDS,
  IDENTITY_PREFLIGHT_SCHEMA_VERSION,
  IDENTITY_VERDICT_SCHEMA_VERSION,
  MAX_FRESHNESS_WINDOW_SECONDS,
  extractIdentityTargetInfo,
};
export type {
  AdmittedFlowType,
  IdentityAdmissionDatasetType,
  IdentityAdmissionSummary,
  IdentityCandidateDisposition,
  IdentityPreflightArtifact,
  IdentityPreflightCandidate,
  IdentityPreflightDecisionStatus,
  IdentityReusedTarget,
  IdentitySearchCoverage,
  IdentitySearchScope,
  IdentityVerdictArtifact,
  IdentityVerdictDecision,
  IdentityVerdictPreflightBinding,
  IdentityVerdictReviewer,
  ParsedIdentityAdmissionContext,
} from './identity-verdict-types.js';

function assertTimestampWithinWindow(issuedMs: number, expiresMs: number, nowMs: number): void {
  if (nowMs < issuedMs || nowMs > expiresMs) {
    failIdentity(
      'IDENTITY_VERDICT_EXPIRED',
      'Identity preflight is outside its valid [issuedAt, expiresAt] freshness window.',
    );
  }
}

function assertReviewedWithinObservation(
  issuedMs: number,
  reviewedMs: number,
  nowMs: number,
): void {
  if (reviewedMs < issuedMs || reviewedMs > nowMs) {
    failIdentity(
      'IDENTITY_VERDICT_EXPIRED',
      'reviewer.reviewedAt must satisfy issuedAt <= reviewedAt <= now <= expiresAt.',
    );
  }
}

function assertPreflightIntegrity(parsed: ParsedPreflight, label: string): void {
  if (parsed.artifact.candidateSetDigest !== parsed.recomputedCandidateSetDigest) {
    failIdentity(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      `${label}.candidateSetDigest does not match its canonical candidate set.`,
    );
  }
  if (
    parsed.artifact.decisionStatus !== parsed.recomputedDecisionStatus ||
    parsed.artifact.preflightDigest !== parsed.recomputedPreflightDigest
  ) {
    failIdentity(
      'IDENTITY_PREFLIGHT_DIGEST_MISMATCH',
      `${label}.preflightDigest or decisionStatus does not match its content.`,
    );
  }
}

function assertDispositionsMatchCandidates(
  candidates: readonly IdentityPreflightCandidate[],
  dispositions: readonly IdentityCandidateDisposition[],
  decision: IdentityVerdictDecision,
  reusedTarget: IdentityReusedTarget | null,
): void {
  if (candidates.length !== dispositions.length) {
    failIdentity(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      'candidateDispositions must provide an exact 1-to-1 disposition for every preflight candidate.',
    );
  }
  for (let index = 0; index < candidates.length; index++) {
    const candidate = candidates[index]!;
    const disposition = dispositions[index]!;
    if (candidate.id !== disposition.id || candidate.version !== disposition.version) {
      failIdentity(
        'IDENTITY_VERDICT_CANDIDATE_DRIFT',
        'candidateDispositions identities do not match preflight candidates.',
      );
    }
  }
  if (decision === 'distinct') {
    if (reusedTarget !== null) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        'reusedTarget must be omitted or null when decision is distinct.',
      );
    }
    if (dispositions.some((entry) => entry.disposition === 'reuse')) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        'Cannot issue decision=distinct while a candidate disposition is reuse.',
      );
    }
    return;
  }
  if (reusedTarget === null) {
    failIdentity('IDENTITY_INPUT_INVALID', 'reusedTarget is required when decision is reuse.');
  }
  const matchedIndex = candidates.findIndex(
    (entry) =>
      entry.id === reusedTarget.id &&
      entry.version === reusedTarget.version &&
      entry.contentDigest === reusedTarget.contentDigest,
  );
  if (matchedIndex === -1) {
    failIdentity(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      'reusedTarget must match an exact candidate (id, version, contentDigest) from preflight.',
    );
  }
  if (dispositions[matchedIndex]!.disposition !== 'reuse') {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      'The candidate selected as reusedTarget must have disposition reuse.',
    );
  }
}

function assertReviewerProvenancePolicy(
  type: IdentityAdmissionDatasetType,
  reviewer: IdentityVerdictReviewer,
  allowPreauthorizedAgentProfile: boolean,
): void {
  if (reviewer.kind === 'human') return;
  if (type !== 'flow' || !allowPreauthorizedAgentProfile) {
    failIdentity(
      'IDENTITY_VERDICT_HUMAN_REQUIRED',
      'Human reviewer provenance is required by default; preauthorized_agent requires explicit Product/Waste Flow opt-in.',
    );
  }
}

export function buildIdentityPreflight(
  type: IdentityAdmissionDatasetType,
  request: JsonObject,
  nowIso: string,
): IdentityPreflightArtifact {
  const input = object(request, 'preflight request');
  assertAllowedKeys(
    input,
    [
      'target',
      'expectedActor',
      'expectedEnvironment',
      'candidates',
      'searchCoverage',
      'issuedAt',
      'expiresAt',
      'freshnessWindowSeconds',
    ],
    'preflight request',
  );
  if (input.expiresAt !== undefined && input.freshnessWindowSeconds !== undefined) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      'Specify at most one of expiresAt or freshnessWindowSeconds in preflight request.',
    );
  }
  const now = strictIsoUtc(nowIso, 'now');
  const target = extractIdentityTargetInfo(type, input.target, 'target');
  const expectedActor = exactUuid(input.expectedActor, 'expectedActor');
  const expectedEnvironment = strictOrigin(input.expectedEnvironment, 'expectedEnvironment');
  const issued = input.issuedAt === undefined ? now : strictIsoUtc(input.issuedAt, 'issuedAt');
  if (issued.ms > now.ms) {
    failIdentity('IDENTITY_INPUT_INVALID', 'issuedAt cannot be in the future.');
  }

  let expiresAt: string;
  let expiresMs: number;
  if (input.expiresAt !== undefined) {
    const parsedExpires = strictIsoUtc(input.expiresAt, 'expiresAt');
    expiresAt = parsedExpires.iso;
    expiresMs = parsedExpires.ms;
  } else {
    const windowSeconds =
      input.freshnessWindowSeconds === undefined
        ? DEFAULT_FRESHNESS_WINDOW_SECONDS
        : input.freshnessWindowSeconds;
    if (
      typeof windowSeconds !== 'number' ||
      !Number.isSafeInteger(windowSeconds) ||
      windowSeconds < 1 ||
      windowSeconds > MAX_FRESHNESS_WINDOW_SECONDS
    ) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `freshnessWindowSeconds must be an integer from 1 to ${MAX_FRESHNESS_WINDOW_SECONDS}.`,
      );
    }
    expiresMs = issued.ms + windowSeconds * 1000;
    expiresAt = new Date(expiresMs).toISOString();
  }
  validateFreshnessWindow(issued.ms, expiresMs, 'preflight');
  if (expiresMs <= now.ms) {
    failIdentity(
      'IDENTITY_VERDICT_EXPIRED',
      'Computed preflight expiresAt is already expired at issuance time.',
    );
  }

  const candidates = parsePreflightRequestCandidates(type, input.candidates);
  const searchCoverage = parseSearchCoverage(
    input.searchCoverage,
    candidates.length,
    false,
    'searchCoverage',
  );
  const body: Omit<
    IdentityPreflightArtifact,
    'preflightDigest' | 'checkedInputsOnly' | 'mutatesData'
  > = {
    schemaVersion: IDENTITY_PREFLIGHT_SCHEMA_VERSION,
    type: target.type,
    flowType: target.flowType,
    targetId: target.targetId,
    targetVersion: target.targetVersion,
    targetContentDigest: target.targetContentDigest,
    expectedActor,
    expectedEnvironment,
    issuedAt: issued.iso,
    expiresAt,
    decisionStatus: computeDecisionStatus(candidates, searchCoverage),
    candidateSetDigest: contentDigest(candidates),
    candidates,
    searchCoverage,
  };
  return {
    ...body,
    preflightDigest: contentDigest(preflightDigestPayload(body)),
    checkedInputsOnly: true,
    mutatesData: false,
  };
}

export function buildIdentityVerdict(
  type: IdentityAdmissionDatasetType,
  request: JsonObject,
  nowIso: string,
): IdentityVerdictArtifact {
  const input = object(request, 'verdict request');
  assertAllowedKeys(
    input,
    [
      'preflight',
      'decision',
      'reusedTarget',
      'reviewer',
      'candidateDispositions',
      'partialSearchAcknowledgment',
      'allowPreauthorizedAgentProfile',
    ],
    'verdict request',
  );
  const now = strictIsoUtc(nowIso, 'now');
  const parsedPreflight = parsePreflightCore(input.preflight, false, 'preflight');
  assertPreflightIntegrity(parsedPreflight, 'preflight');

  if (parsedPreflight.artifact.type !== type) {
    failIdentity(
      'IDENTITY_VERDICT_TYPE_DRIFT',
      `Preflight type (${parsedPreflight.artifact.type}) does not match command type (${type}).`,
    );
  }
  if (!parsedPreflight.artifact.searchCoverage.sufficientForAdmission) {
    const coverage = parsedPreflight.artifact.searchCoverage;
    failIdentity(
      'IDENTITY_SEARCH_INSUFFICIENT',
      `Search coverage is insufficient for identity admission (bounded scope=${coverage.scope}, completeCatalogueSearched=false, globalAbsenceProven=false; ${coverage.unsearchedNote}); broaden bounded search before issuing a verdict.`,
      {
        preflightDigest: parsedPreflight.artifact.preflightDigest,
        searchCoverage: coverage,
        partialSearchDisclosed: true,
        globalAbsenceProven: false,
        checkedInputsOnly: true,
      },
    );
  }
  assertTimestampWithinWindow(parsedPreflight.issuedMs, parsedPreflight.expiresMs, now.ms);

  if (input.decision !== 'distinct' && input.decision !== 'reuse') {
    failIdentity('IDENTITY_INPUT_INVALID', 'decision must be distinct or reuse.');
  }
  const decision: IdentityVerdictDecision = input.decision;

  let allowPreauthorizedAgentProfile = false;
  if (input.allowPreauthorizedAgentProfile !== undefined) {
    if (typeof input.allowPreauthorizedAgentProfile !== 'boolean') {
      failIdentity('IDENTITY_INPUT_INVALID', 'allowPreauthorizedAgentProfile must be a boolean.');
    }
    allowPreauthorizedAgentProfile = input.allowPreauthorizedAgentProfile;
  }

  const { reviewer, reviewedMs } = parseReviewer(input.reviewer, 'reviewer');
  assertReviewerProvenancePolicy(type, reviewer, allowPreauthorizedAgentProfile);
  assertReviewedWithinObservation(parsedPreflight.issuedMs, reviewedMs, now.ms);

  const candidateDispositions = parseCandidateDispositions(
    input.candidateDispositions,
    'candidateDispositions',
    false,
  );
  const reusedTarget =
    input.reusedTarget === undefined || input.reusedTarget === null
      ? null
      : parseReusedTarget(input.reusedTarget, 'reusedTarget');
  assertDispositionsMatchCandidates(
    parsedPreflight.artifact.candidates,
    candidateDispositions,
    decision,
    reusedTarget,
  );
  const partialSearchAcknowledgment = text(
    input.partialSearchAcknowledgment,
    'partialSearchAcknowledgment',
  );

  const provenanceDisclosure =
    reviewer.kind === 'human' ? 'human_reviewed' : 'preauthorized_agent_not_human';
  const body = {
    schemaVersion: IDENTITY_VERDICT_SCHEMA_VERSION,
    type: parsedPreflight.artifact.type,
    flowType: parsedPreflight.artifact.flowType,
    preflight: toPreflightBinding(parsedPreflight.artifact),
    decision,
    reusedTarget,
    reviewer,
    provenanceDisclosure,
    candidateDispositions,
    partialSearchAcknowledgment,
  } as const;
  return {
    ...body,
    verdictDigest: contentDigest(verdictDigestPayload(body)),
    authorizesCreate: decision === 'distinct',
    mutatesData: false,
  };
}

export function parseIdentityAdmissionRequest(input: {
  type: DatasetType;
  action: 'create' | 'save' | 'delete';
  content: JsonObject;
  request: JsonObject;
  requireIdentityVerdict: boolean;
}): ParsedIdentityAdmissionContext | null {
  const hasPreflight = input.request.identityPreflight !== undefined;
  const hasVerdict = input.request.identityVerdict !== undefined;
  const hasAgentFlag = input.request.allowPreauthorizedAgentProfile !== undefined;

  if (input.action !== 'create' || (input.type !== 'flow' && input.type !== 'process')) {
    if (input.requireIdentityVerdict) {
      failIdentity(
        'CAPABILITY_UNSUPPORTED',
        'Identity verdict admission is supported only for dataset flow create and dataset process create.',
      );
    }
    return null;
  }

  if (!input.requireIdentityVerdict && !hasPreflight && !hasVerdict && !hasAgentFlag) {
    return null;
  }

  exactUuid(input.request.id, 'id');
  exactVersion(input.request.version, 'version');
  exactUuid(input.request.expectedActor, 'expectedActor');
  strictOrigin(input.request.expectedEnvironment, 'expectedEnvironment');

  let allowPreauthorizedAgentProfile = false;
  if (hasAgentFlag) {
    if (typeof input.request.allowPreauthorizedAgentProfile !== 'boolean') {
      failIdentity('IDENTITY_INPUT_INVALID', 'allowPreauthorizedAgentProfile must be a boolean.');
    }
    allowPreauthorizedAgentProfile = input.request.allowPreauthorizedAgentProfile;
  }

  const targetInfo = extractIdentityTargetInfo(input.type, input.content, 'content');
  const preflight = hasPreflight
    ? parsePreflightCore(input.request.identityPreflight, false, 'identityPreflight')
    : null;
  const verdict = hasVerdict ? parseVerdictArtifact(input.request.identityVerdict) : null;

  return {
    targetInfo,
    preflight,
    verdict,
    allowPreauthorizedAgentProfile,
    requireIdentityVerdict: input.requireIdentityVerdict,
  };
}

function assertPreflightMatchesTarget(
  preflight: IdentityPreflightArtifact | IdentityVerdictPreflightBinding,
  issuedMs: number,
  expiresMs: number,
  targetInfo: IdentityTargetInfo,
  id: string,
  version: string,
  actorId: string,
  environment: string,
  nowMs: number,
): void {
  if (preflight.type !== targetInfo.type || preflight.flowType !== targetInfo.flowType) {
    failIdentity(
      'IDENTITY_VERDICT_TYPE_DRIFT',
      'Identity preflight dataset type or flowType does not match the target dataset.',
    );
  }
  if (preflight.targetId !== id || preflight.targetVersion !== version) {
    failIdentity(
      'IDENTITY_VERDICT_IDENTITY_DRIFT',
      'Identity preflight target id or version does not match the create request.',
    );
  }
  if (preflight.targetContentDigest !== targetInfo.targetContentDigest) {
    failIdentity(
      'IDENTITY_VERDICT_TARGET_DRIFT',
      'Target dataset content has drifted since identity preflight was captured.',
    );
  }
  if (preflight.expectedActor !== actorId || preflight.expectedEnvironment !== environment) {
    failIdentity(
      'IDENTITY_VERDICT_CONTEXT_DRIFT',
      'Current actor or environment does not match the identity preflight binding.',
    );
  }
  if (!preflight.searchCoverage.sufficientForAdmission) {
    failIdentity(
      'IDENTITY_SEARCH_INSUFFICIENT',
      'Search coverage is insufficient for identity admission; broaden bounded search before creating a new dataset.',
      {
        preflightDigest: preflight.preflightDigest,
        searchCoverage: preflight.searchCoverage,
        partialSearchDisclosed: true,
        globalAbsenceProven: false,
        checkedInputsOnly: true,
      },
    );
  }
  assertTimestampWithinWindow(issuedMs, expiresMs, nowMs);
}

export function assertIdentityAdmissionFresh(
  parsed: ParsedIdentityAdmissionContext,
  nowIso: string,
): void {
  const now = strictIsoUtc(nowIso, 'now');
  if (parsed.verdict !== null) {
    assertTimestampWithinWindow(
      parsed.verdict.parsedPreflight.issuedMs,
      parsed.verdict.parsedPreflight.expiresMs,
      now.ms,
    );
    assertReviewedWithinObservation(
      parsed.verdict.parsedPreflight.issuedMs,
      parsed.verdict.reviewedMs,
      now.ms,
    );
    return;
  }
  assertTimestampWithinWindow(parsed.preflight!.issuedMs, parsed.preflight!.expiresMs, now.ms);
}

export function verifyIdentityAdmissionForCreate(
  parsed: ParsedIdentityAdmissionContext,
  live: {
    id: string;
    version: string;
    actorId: string;
    environment: string;
    nowIso: string;
  },
): IdentityAdmissionSummary {
  const now = strictIsoUtc(live.nowIso, 'now');

  if (parsed.preflight !== null) {
    assertPreflightIntegrity(parsed.preflight, 'identityPreflight');
    assertPreflightMatchesTarget(
      parsed.preflight.artifact,
      parsed.preflight.issuedMs,
      parsed.preflight.expiresMs,
      parsed.targetInfo,
      live.id,
      live.version,
      live.actorId,
      live.environment,
      now.ms,
    );
  }

  if (parsed.verdict === null) {
    const preflightDetails: JsonObject = parsed.preflight
      ? {
          preflightDigest: parsed.preflight.artifact.preflightDigest,
          decisionStatus: parsed.preflight.artifact.decisionStatus,
          candidateCount: parsed.preflight.artifact.candidates.length,
          searchCoverage: parsed.preflight.artifact.searchCoverage,
          partialSearchDisclosed: true,
          globalAbsenceProven: false,
          checkedInputsOnly: true,
        }
      : {
          searchCoverage: null,
          partialSearchDisclosed: true,
          globalAbsenceProven: false,
          checkedInputsOnly: true,
        };
    if (parsed.requireIdentityVerdict) {
      failIdentity(
        'IDENTITY_VERDICT_REQUIRED',
        'An explicit content-bound identityVerdict is required when --require-identity-verdict is enabled.',
        preflightDetails,
      );
    }
    if (parsed.preflight === null || parsed.allowPreauthorizedAgentProfile) {
      failIdentity(
        'IDENTITY_VERDICT_REQUIRED',
        'allowPreauthorizedAgentProfile requires an explicit content-bound identityVerdict.',
        preflightDetails,
      );
    }
    if (parsed.preflight.artifact.decisionStatus === 'manual_review') {
      failIdentity(
        'IDENTITY_VERDICT_REQUIRED',
        'Unreviewed manual_review identity preflight blocks dataset creation; supply a content-bound identityVerdict.',
        preflightDetails,
      );
    }
    return {
      status: 'admitted_clear_in_checked_scope',
      decision: 'clear_in_checked_scope',
      type: parsed.targetInfo.type,
      flowType: parsed.targetInfo.flowType,
      preflightDigest: parsed.preflight.artifact.preflightDigest,
      verdictDigest: null,
      candidateSetDigest: parsed.preflight.artifact.candidateSetDigest,
      candidateCount: 0,
      reviewerKind: null,
      reviewerId: null,
      provenanceDisclosure: 'clear_in_checked_scope_no_verdict',
      searchCoverage: parsed.preflight.artifact.searchCoverage,
      partialSearchDisclosed: true,
      globalAbsenceProven: false,
      checkedInputsOnly: true,
    };
  }

  const verdict = parsed.verdict;
  if (verdict.artifact.verdictDigest !== verdict.recomputedVerdictDigest) {
    failIdentity(
      'IDENTITY_VERDICT_DIGEST_MISMATCH',
      'Identity verdict digest does not match its content.',
    );
  }
  assertPreflightIntegrity(verdict.parsedPreflight, 'identityVerdict.preflight');
  if (
    verdict.artifact.type !== verdict.artifact.preflight.type ||
    verdict.artifact.flowType !== verdict.artifact.preflight.flowType
  ) {
    failIdentity(
      'IDENTITY_VERDICT_TYPE_DRIFT',
      'Identity verdict type or flowType does not match its embedded preflight.',
    );
  }

  assertPreflightMatchesTarget(
    verdict.artifact.preflight,
    verdict.parsedPreflight.issuedMs,
    verdict.parsedPreflight.expiresMs,
    parsed.targetInfo,
    live.id,
    live.version,
    live.actorId,
    live.environment,
    now.ms,
  );
  assertReviewedWithinObservation(verdict.parsedPreflight.issuedMs, verdict.reviewedMs, now.ms);
  assertDispositionsMatchCandidates(
    verdict.artifact.preflight.candidates,
    verdict.artifact.candidateDispositions,
    verdict.artifact.decision,
    verdict.artifact.reusedTarget,
  );
  if (
    parsed.preflight !== null &&
    (parsed.preflight.artifact.candidateSetDigest !==
      verdict.artifact.preflight.candidateSetDigest ||
      parsed.preflight.artifact.preflightDigest !== verdict.artifact.preflight.preflightDigest)
  ) {
    failIdentity(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      'Current identity preflight or candidate set no longer matches the reviewed verdict.',
    );
  }

  assertReviewerProvenancePolicy(
    parsed.targetInfo.type,
    verdict.artifact.reviewer,
    parsed.allowPreauthorizedAgentProfile,
  );

  if (verdict.artifact.decision === 'reuse') {
    const reused = verdict.artifact.reusedTarget!;
    failIdentity(
      'IDENTITY_VERDICT_REUSE_REQUIRED',
      `Identity verdict selected reuse of ${reused.id}@${reused.version} (digest=${reused.contentDigest}); reuse the existing dataset identity instead of creating a new draft.`,
      {
        reusedTarget: reused,
        preflightDigest: verdict.artifact.preflight.preflightDigest,
        verdictDigest: verdict.artifact.verdictDigest,
        candidateSetDigest: verdict.artifact.preflight.candidateSetDigest,
        reviewer: verdict.artifact.reviewer,
        provenanceDisclosure: verdict.artifact.provenanceDisclosure,
        searchCoverage: verdict.artifact.preflight.searchCoverage,
        partialSearchDisclosed: true,
        globalAbsenceProven: false,
        checkedInputsOnly: true,
        partialSearchAcknowledgment: verdict.artifact.partialSearchAcknowledgment,
      },
    );
  }

  return {
    status: 'admitted',
    decision: 'distinct',
    type: parsed.targetInfo.type,
    flowType: parsed.targetInfo.flowType,
    preflightDigest: verdict.artifact.preflight.preflightDigest,
    verdictDigest: verdict.artifact.verdictDigest,
    candidateSetDigest: verdict.artifact.preflight.candidateSetDigest,
    candidateCount: verdict.artifact.preflight.candidates.length,
    reviewerKind: verdict.artifact.reviewer.kind,
    reviewerId: verdict.artifact.reviewer.reviewerId,
    provenanceDisclosure: verdict.artifact.provenanceDisclosure,
    ...(verdict.artifact.reviewer.kind === 'preauthorized_agent'
      ? {
          agentId: verdict.artifact.reviewer.agentId,
          authorizationRef: verdict.artifact.reviewer.authorizationRef,
          hostContractPin: verdict.artifact.reviewer.hostContractPin,
        }
      : {}),
    searchCoverage: verdict.artifact.preflight.searchCoverage,
    partialSearchDisclosed: true,
    globalAbsenceProven: false,
    checkedInputsOnly: true,
    partialSearchAcknowledgment: verdict.artifact.partialSearchAcknowledgment,
  };
}
