import { contentDigest } from './dataset-content.js';
import {
  datasetWrappers,
  isObject,
  object,
  requireContent,
  text,
  type JsonObject,
} from './dataset-types.js';
import {
  IDENTITY_PREFLIGHT_SCHEMA_VERSION,
  IDENTITY_VERDICT_SCHEMA_VERSION,
  MAX_FRESHNESS_WINDOW_SECONDS,
  type AdmittedFlowType,
  type IdentityAdmissionDatasetType,
  type IdentityCandidateDisposition,
  type IdentityPreflightArtifact,
  type IdentityPreflightCandidate,
  type IdentityPreflightDecisionStatus,
  type IdentityReusedTarget,
  type IdentitySearchCoverage,
  type IdentitySearchScope,
  type IdentityTargetInfo,
  type IdentityVerdictArtifact,
  type IdentityVerdictDecision,
  type IdentityVerdictPreflightBinding,
  type IdentityVerdictReviewer,
  type ParsedPreflight,
  type ParsedVerdict,
} from './identity-verdict-types.js';
import { CommandInputError } from '../shared/command-result.js';

const EXACT_UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;
const EXACT_VERSION_RE = /^\d{2}\.\d{2}\.\d{3}$/u;
const EXACT_SHA256_RE = /^[0-9a-f]{64}$/u;
const ISO_UTC_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?Z$/u;
const ALL_DATASET_WRAPPER_KEYS = Object.values(datasetWrappers);
const VALID_SCOPES: readonly IdentitySearchScope[] = ['current-user', 'public', 'combined'];
const VALID_DECISION_STATUSES: readonly IdentityPreflightDecisionStatus[] = [
  'insufficient_search',
  'manual_review',
  'clear_in_checked_scope',
];

export function failIdentity(code: string, message: string, details?: JsonObject): never {
  const error = new CommandInputError(code, message);
  if (details !== undefined) {
    Object.assign(error, { details });
  }
  throw error;
}

export function assertAllowedKeys(
  value: JsonObject,
  allowed: readonly string[],
  label: string,
): void {
  const unknown = Object.keys(value).find((key) => !allowed.includes(key));
  if (unknown !== undefined) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} contains unsupported field: ${unknown}.`);
  }
}

function exactString(value: unknown, label: string): string {
  if (typeof value !== 'string' || value.length === 0 || value.trim() !== value) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a non-empty string without leading or trailing whitespace.`,
    );
  }
  return value;
}

export function exactUuid(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_UUID_RE.test(raw)) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} must be a lowercase canonical UUID.`);
  }
  return raw;
}

export function exactVersion(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_VERSION_RE.test(raw)) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} must be an exact 00.00.000 dataset version.`);
  }
  return raw;
}

export function exactSha256(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_SHA256_RE.test(raw)) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a lowercase 64-character SHA-256 hex digest.`,
    );
  }
  return raw;
}

export function strictOrigin(value: unknown, label: string): string {
  const raw = exactString(value, label);
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} must be a valid origin URL.`);
  }
  const loopbackHttp =
    parsed.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(parsed.hostname);
  if (
    (parsed.protocol !== 'https:' && !loopbackHttp) ||
    parsed.origin !== raw ||
    parsed.username !== '' ||
    parsed.password !== ''
  ) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a bare https: or loopback http: origin without path, query, or credentials.`,
    );
  }
  return raw;
}

export function strictIsoUtc(value: unknown, label: string): { iso: string; ms: number } {
  const raw = exactString(value, label);
  if (!ISO_UTC_RE.test(raw)) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must be an ISO-8601 UTC timestamp ending in Z.`,
    );
  }
  const ms = Date.parse(raw);
  if (!Number.isFinite(ms) || new Date(ms).toISOString().slice(0, 19) !== raw.slice(0, 19)) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a valid calendar ISO-8601 UTC timestamp.`,
    );
  }
  return { iso: raw, ms };
}

export function validateFreshnessWindow(issuedMs: number, expiresMs: number, label: string): void {
  const windowMs = expiresMs - issuedMs;
  if (windowMs <= 0 || windowMs > MAX_FRESHNESS_WINDOW_SECONDS * 1000) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} validity window must be between 1 and ${MAX_FRESHNESS_WINDOW_SECONDS} seconds.`,
    );
  }
}

function compareIdentityPair(
  left: { id: string; version: string },
  right: { id: string; version: string },
): number {
  if (left.id !== right.id) return left.id < right.id ? -1 : 1;
  return left.version < right.version ? -1 : 1;
}

function candidateKey(item: { id: string; version: string }): string {
  return `${item.id}@${item.version}`;
}

function assertSingleCanonicalWrapper(
  type: IdentityAdmissionDatasetType,
  content: JsonObject,
): void {
  const expectedWrapper = datasetWrappers[type];
  const extraWrapper = ALL_DATASET_WRAPPER_KEYS.find(
    (key) => key !== expectedWrapper && Object.hasOwn(content, key),
  );
  if (extraWrapper !== undefined) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `Target content contains competing dataset wrapper ${extraWrapper} alongside ${expectedWrapper}.`,
    );
  }
}

function extractCanonicalDatasetIdentity(
  type: IdentityAdmissionDatasetType,
  content: JsonObject,
  label: string,
): { id: string; version: string } {
  assertSingleCanonicalWrapper(type, content);
  const root = object(content[datasetWrappers[type]], `${label}.${datasetWrappers[type]}`);
  const infoKey = type === 'flow' ? 'flowInformation' : 'processInformation';
  const info = object(root[infoKey], `${label}.${infoKey}`);
  const dataSetInformation = object(
    info.dataSetInformation,
    `${label}.${infoKey}.dataSetInformation`,
  );
  const admin = object(root.administrativeInformation, `${label}.administrativeInformation`);
  const pub = object(
    admin.publicationAndOwnership,
    `${label}.administrativeInformation.publicationAndOwnership`,
  );
  return {
    id: exactUuid(dataSetInformation['common:UUID'], `${label}.common:UUID`),
    version: exactVersion(pub['common:dataSetVersion'], `${label}.common:dataSetVersion`),
  };
}

function extractFlowType(content: JsonObject, label: string): AdmittedFlowType {
  const root = object(content.flowDataSet, `${label}.flowDataSet`);
  const modelling = isObject(root.modellingAndValidation) ? root.modellingAndValidation : null;
  const lciMethod = modelling && isObject(modelling.LCIMethod) ? modelling.LCIMethod : null;
  const flowType = lciMethod?.typeOfDataSet;
  if (flowType === 'Elementary flow') {
    failIdentity(
      'IDENTITY_ADMISSION_TYPE_EXCLUDED',
      'Elementary Flow datasets are excluded from new-identity verdict admission.',
    );
  }
  if (flowType !== 'Product flow' && flowType !== 'Waste flow') {
    failIdentity(
      'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
      'Identity verdict admission supports only Product flow and Waste flow datasets.',
    );
  }
  return flowType;
}

export function extractIdentityTargetInfo(
  type: IdentityAdmissionDatasetType,
  rawTarget: unknown,
  label = 'target',
): IdentityTargetInfo {
  const content = requireContent(type, rawTarget);
  const { id: targetId, version: targetVersion } = extractCanonicalDatasetIdentity(
    type,
    content,
    label,
  );
  const flowType = type === 'flow' ? extractFlowType(content, label) : null;
  return {
    type,
    flowType,
    targetId,
    targetVersion,
    targetContentDigest: contentDigest(content),
  };
}

export function parseSearchCoverage(
  raw: unknown,
  candidateCount: number,
  fromArtifact: boolean,
  label: string,
): IdentitySearchCoverage {
  const coverage = object(raw, label);
  const allowed = fromArtifact
    ? [
        'scope',
        'queries',
        'returned',
        'total',
        'truncated',
        'candidateBudget',
        'sufficientForAdmission',
        'completeCatalogueSearched',
        'globalAbsenceProven',
        'unsearchedNote',
      ]
    : [
        'scope',
        'queries',
        'returned',
        'total',
        'truncated',
        'candidateBudget',
        'sufficientForAdmission',
        'unsearchedNote',
      ];
  assertAllowedKeys(coverage, allowed, label);

  if (
    typeof coverage.scope !== 'string' ||
    !VALID_SCOPES.includes(coverage.scope as IdentitySearchScope)
  ) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.scope must be one of: current-user, public, combined.`,
    );
  }
  const scope = coverage.scope as IdentitySearchScope;

  if (!Array.isArray(coverage.queries) || coverage.queries.length === 0) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.queries must be a non-empty array of query strings.`,
    );
  }
  const queries = coverage.queries.map((entry, index) => text(entry, `${label}.queries[${index}]`));

  if (
    typeof coverage.returned !== 'number' ||
    !Number.isSafeInteger(coverage.returned) ||
    coverage.returned < 0
  ) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.returned must be a non-negative safe integer.`,
    );
  }
  if (coverage.returned !== candidateCount) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.returned (${coverage.returned}) must equal candidates.length (${candidateCount}); every returned search result must be accounted for.`,
    );
  }

  let total: number | null = null;
  if (coverage.total !== undefined && coverage.total !== null) {
    if (
      typeof coverage.total !== 'number' ||
      !Number.isSafeInteger(coverage.total) ||
      coverage.total < coverage.returned
    ) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${label}.total must be null or an integer greater than or equal to returned.`,
      );
    }
    total = coverage.total;
  }

  if (typeof coverage.truncated !== 'boolean') {
    failIdentity('IDENTITY_INPUT_INVALID', `${label}.truncated must be a boolean.`);
  }
  if (total !== null && total > coverage.returned && !coverage.truncated) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.truncated must be true when total (${total}) exceeds returned (${coverage.returned}).`,
    );
  }

  let candidateBudget: number | null = null;
  if (coverage.candidateBudget !== undefined && coverage.candidateBudget !== null) {
    if (
      typeof coverage.candidateBudget !== 'number' ||
      !Number.isSafeInteger(coverage.candidateBudget) ||
      coverage.candidateBudget < 1
    ) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${label}.candidateBudget must be null or a positive integer.`,
      );
    }
    if (coverage.returned > coverage.candidateBudget) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${label}.returned (${coverage.returned}) cannot exceed candidateBudget (${coverage.candidateBudget}).`,
      );
    }
    candidateBudget = coverage.candidateBudget;
  }

  if (typeof coverage.sufficientForAdmission !== 'boolean') {
    failIdentity('IDENTITY_INPUT_INVALID', `${label}.sufficientForAdmission must be a boolean.`);
  }
  if (fromArtifact) {
    if (coverage.completeCatalogueSearched !== false || coverage.globalAbsenceProven !== false) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${label} must preserve completeCatalogueSearched: false and globalAbsenceProven: false.`,
      );
    }
  }
  const unsearchedNote = text(coverage.unsearchedNote, `${label}.unsearchedNote`);
  return {
    scope,
    queries,
    returned: coverage.returned,
    total,
    truncated: coverage.truncated,
    candidateBudget,
    sufficientForAdmission: coverage.sufficientForAdmission,
    completeCatalogueSearched: false,
    globalAbsenceProven: false,
    unsearchedNote,
  };
}

export function parsePreflightRequestCandidates(
  type: IdentityAdmissionDatasetType,
  raw: unknown,
): IdentityPreflightCandidate[] {
  if (!Array.isArray(raw)) {
    failIdentity('IDENTITY_INPUT_INVALID', 'candidates must be an array.');
  }
  const seen = new Set<string>();
  const normalized: IdentityPreflightCandidate[] = [];
  for (let index = 0; index < raw.length; index++) {
    const label = `candidates[${index}]`;
    const entry = object(raw[index], label);
    assertAllowedKeys(
      entry,
      ['id', 'version', 'stateCode', 'contentDigest', 'summary', 'content'],
      label,
    );
    const id = exactUuid(entry.id, `${label}.id`);
    const version = exactVersion(entry.version, `${label}.version`);
    if (typeof entry.stateCode !== 'number' || !Number.isSafeInteger(entry.stateCode)) {
      failIdentity('IDENTITY_INPUT_INVALID', `${label}.stateCode must be a safe integer.`);
    }
    const summary = text(entry.summary, `${label}.summary`);
    let digest: string;
    if (entry.content !== undefined) {
      const candidateContent = requireContent(type, entry.content);
      const identity = extractCanonicalDatasetIdentity(type, candidateContent, `${label}.content`);
      if (identity.id !== id || identity.version !== version) {
        failIdentity(
          'IDENTITY_INPUT_INVALID',
          `${label}.content identity must equal candidate id and version.`,
        );
      }
      digest = contentDigest(candidateContent);
      if (entry.contentDigest !== undefined) {
        const suppliedDigest = exactSha256(entry.contentDigest, `${label}.contentDigest`);
        if (suppliedDigest !== digest) {
          failIdentity(
            'IDENTITY_INPUT_INVALID',
            `${label}.contentDigest does not match the digest of ${label}.content.`,
          );
        }
      }
    } else {
      digest = exactSha256(entry.contentDigest, `${label}.contentDigest`);
    }
    const key = candidateKey({ id, version });
    if (seen.has(key)) {
      failIdentity('IDENTITY_INPUT_INVALID', `Duplicate candidate identity in preflight: ${key}.`);
    }
    seen.add(key);
    normalized.push({ id, version, stateCode: entry.stateCode, contentDigest: digest, summary });
  }
  normalized.sort(compareIdentityPair);
  return normalized;
}

function parseArtifactCandidates(raw: unknown, label: string): IdentityPreflightCandidate[] {
  if (!Array.isArray(raw)) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} must be an array.`);
  }
  const seen = new Set<string>();
  const parsed: IdentityPreflightCandidate[] = [];
  for (let index = 0; index < raw.length; index++) {
    const entryLabel = `${label}[${index}]`;
    const entry = object(raw[index], entryLabel);
    assertAllowedKeys(
      entry,
      ['id', 'version', 'stateCode', 'contentDigest', 'summary'],
      entryLabel,
    );
    const id = exactUuid(entry.id, `${entryLabel}.id`);
    const version = exactVersion(entry.version, `${entryLabel}.version`);
    if (typeof entry.stateCode !== 'number' || !Number.isSafeInteger(entry.stateCode)) {
      failIdentity('IDENTITY_INPUT_INVALID', `${entryLabel}.stateCode must be a safe integer.`);
    }
    const digest = exactSha256(entry.contentDigest, `${entryLabel}.contentDigest`);
    const summary = text(entry.summary, `${entryLabel}.summary`);
    const key = candidateKey({ id, version });
    if (seen.has(key)) {
      failIdentity('IDENTITY_INPUT_INVALID', `Duplicate candidate identity in ${label}: ${key}.`);
    }
    seen.add(key);
    parsed.push({ id, version, stateCode: entry.stateCode, contentDigest: digest, summary });
  }
  for (let index = 1; index < parsed.length; index++) {
    if (compareIdentityPair(parsed[index - 1]!, parsed[index]!) > 0) {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${label} must be canonically sorted by (id, version).`,
      );
    }
  }
  return parsed;
}

export function computeDecisionStatus(
  candidates: readonly IdentityPreflightCandidate[],
  searchCoverage: IdentitySearchCoverage,
): IdentityPreflightDecisionStatus {
  if (!searchCoverage.sufficientForAdmission) return 'insufficient_search';
  if (candidates.length > 0 || searchCoverage.truncated) return 'manual_review';
  return 'clear_in_checked_scope';
}

export function preflightDigestPayload(
  artifact: Omit<
    IdentityPreflightArtifact,
    'preflightDigest' | 'checkedInputsOnly' | 'mutatesData'
  >,
): JsonObject {
  return {
    schemaVersion: artifact.schemaVersion,
    type: artifact.type,
    flowType: artifact.flowType,
    targetId: artifact.targetId,
    targetVersion: artifact.targetVersion,
    targetContentDigest: artifact.targetContentDigest,
    expectedActor: artifact.expectedActor,
    expectedEnvironment: artifact.expectedEnvironment,
    issuedAt: artifact.issuedAt,
    expiresAt: artifact.expiresAt,
    decisionStatus: artifact.decisionStatus,
    candidateSetDigest: artifact.candidateSetDigest,
    candidates: artifact.candidates,
    searchCoverage: artifact.searchCoverage,
  };
}

export function verdictDigestPayload(
  artifact: Omit<IdentityVerdictArtifact, 'verdictDigest' | 'authorizesCreate' | 'mutatesData'>,
): JsonObject {
  return {
    schemaVersion: artifact.schemaVersion,
    type: artifact.type,
    flowType: artifact.flowType,
    preflight: artifact.preflight,
    decision: artifact.decision,
    reusedTarget: artifact.reusedTarget,
    reviewer: artifact.reviewer,
    provenanceDisclosure: artifact.provenanceDisclosure,
    candidateDispositions: artifact.candidateDispositions,
    partialSearchAcknowledgment: artifact.partialSearchAcknowledgment,
  };
}

export function toPreflightBinding(
  artifact: IdentityPreflightArtifact,
): IdentityVerdictPreflightBinding {
  return {
    schemaVersion: artifact.schemaVersion,
    type: artifact.type,
    flowType: artifact.flowType,
    targetId: artifact.targetId,
    targetVersion: artifact.targetVersion,
    targetContentDigest: artifact.targetContentDigest,
    expectedActor: artifact.expectedActor,
    expectedEnvironment: artifact.expectedEnvironment,
    issuedAt: artifact.issuedAt,
    expiresAt: artifact.expiresAt,
    decisionStatus: artifact.decisionStatus,
    candidateSetDigest: artifact.candidateSetDigest,
    candidates: artifact.candidates,
    searchCoverage: artifact.searchCoverage,
    preflightDigest: artifact.preflightDigest,
  };
}

function parsePreflightTypeAndFlowType(
  rawType: unknown,
  rawFlowType: unknown,
  label: string,
): { type: IdentityAdmissionDatasetType; flowType: AdmittedFlowType | null } {
  if (rawType !== 'flow' && rawType !== 'process') {
    failIdentity('IDENTITY_INPUT_INVALID', `${label}.type must be flow or process.`);
  }
  if (rawType === 'flow') {
    if (rawFlowType === 'Elementary flow') {
      failIdentity(
        'IDENTITY_ADMISSION_TYPE_EXCLUDED',
        'Elementary Flow datasets are excluded from new-identity verdict admission.',
      );
    }
    if (rawFlowType !== 'Product flow' && rawFlowType !== 'Waste flow') {
      failIdentity(
        'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
        `${label}.flowType must be Product flow or Waste flow.`,
      );
    }
    return { type: 'flow', flowType: rawFlowType };
  }
  if (rawFlowType !== null) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label}.flowType must be null for process datasets.`);
  }
  return { type: 'process', flowType: null };
}

export function parsePreflightCore(
  raw: unknown,
  embeddedInVerdict: boolean,
  label: string,
): ParsedPreflight {
  const obj = object(raw, label);
  const allowed = embeddedInVerdict
    ? [
        'schemaVersion',
        'type',
        'flowType',
        'targetId',
        'targetVersion',
        'targetContentDigest',
        'expectedActor',
        'expectedEnvironment',
        'issuedAt',
        'expiresAt',
        'decisionStatus',
        'candidateSetDigest',
        'candidates',
        'searchCoverage',
        'preflightDigest',
      ]
    : [
        'schemaVersion',
        'type',
        'flowType',
        'targetId',
        'targetVersion',
        'targetContentDigest',
        'expectedActor',
        'expectedEnvironment',
        'issuedAt',
        'expiresAt',
        'decisionStatus',
        'candidateSetDigest',
        'candidates',
        'searchCoverage',
        'preflightDigest',
        'checkedInputsOnly',
        'mutatesData',
      ];
  assertAllowedKeys(obj, allowed, label);
  if (obj.schemaVersion !== IDENTITY_PREFLIGHT_SCHEMA_VERSION) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label}.schemaVersion must equal ${IDENTITY_PREFLIGHT_SCHEMA_VERSION}.`,
    );
  }
  if (!embeddedInVerdict && (obj.checkedInputsOnly !== true || obj.mutatesData !== false)) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `${label} must carry checkedInputsOnly: true and mutatesData: false.`,
    );
  }
  const { type, flowType } = parsePreflightTypeAndFlowType(obj.type, obj.flowType, label);
  const targetId = exactUuid(obj.targetId, `${label}.targetId`);
  const targetVersion = exactVersion(obj.targetVersion, `${label}.targetVersion`);
  const targetContentDigest = exactSha256(obj.targetContentDigest, `${label}.targetContentDigest`);
  const expectedActor = exactUuid(obj.expectedActor, `${label}.expectedActor`);
  const expectedEnvironment = strictOrigin(obj.expectedEnvironment, `${label}.expectedEnvironment`);
  const issued = strictIsoUtc(obj.issuedAt, `${label}.issuedAt`);
  const expires = strictIsoUtc(obj.expiresAt, `${label}.expiresAt`);
  validateFreshnessWindow(issued.ms, expires.ms, label);

  if (
    typeof obj.decisionStatus !== 'string' ||
    !VALID_DECISION_STATUSES.includes(obj.decisionStatus as IdentityPreflightDecisionStatus)
  ) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label}.decisionStatus is invalid.`);
  }
  const decisionStatus = obj.decisionStatus as IdentityPreflightDecisionStatus;
  const candidateSetDigest = exactSha256(obj.candidateSetDigest, `${label}.candidateSetDigest`);
  const candidates = parseArtifactCandidates(obj.candidates, `${label}.candidates`);
  const searchCoverage = parseSearchCoverage(
    obj.searchCoverage,
    candidates.length,
    true,
    `${label}.searchCoverage`,
  );
  const preflightDigest = exactSha256(obj.preflightDigest, `${label}.preflightDigest`);
  const recomputedCandidateSetDigest = contentDigest(candidates);
  const recomputedDecisionStatus = computeDecisionStatus(candidates, searchCoverage);
  const artifact: IdentityPreflightArtifact = {
    schemaVersion: IDENTITY_PREFLIGHT_SCHEMA_VERSION,
    type,
    flowType,
    targetId,
    targetVersion,
    targetContentDigest,
    expectedActor,
    expectedEnvironment,
    issuedAt: issued.iso,
    expiresAt: expires.iso,
    decisionStatus,
    candidateSetDigest,
    candidates,
    searchCoverage,
    preflightDigest,
    checkedInputsOnly: true,
    mutatesData: false,
  };
  return {
    artifact,
    issuedMs: issued.ms,
    expiresMs: expires.ms,
    recomputedCandidateSetDigest,
    recomputedDecisionStatus,
    recomputedPreflightDigest: contentDigest(preflightDigestPayload(artifact)),
  };
}

export function parseReviewer(
  raw: unknown,
  label: string,
): { reviewer: IdentityVerdictReviewer; reviewedMs: number } {
  const reviewer = object(raw, label);
  if (reviewer.kind === 'human') {
    assertAllowedKeys(reviewer, ['kind', 'reviewerId', 'reviewedAt'], label);
    const reviewerId = text(reviewer.reviewerId, `${label}.reviewerId`);
    const reviewed = strictIsoUtc(reviewer.reviewedAt, `${label}.reviewedAt`);
    return {
      reviewer: { kind: 'human', reviewerId, reviewedAt: reviewed.iso },
      reviewedMs: reviewed.ms,
    };
  }
  if (reviewer.kind === 'preauthorized_agent') {
    assertAllowedKeys(
      reviewer,
      ['kind', 'reviewerId', 'reviewedAt', 'agentId', 'authorizationRef', 'hostContractPin'],
      label,
    );
    const reviewerId = text(reviewer.reviewerId, `${label}.reviewerId`);
    const reviewed = strictIsoUtc(reviewer.reviewedAt, `${label}.reviewedAt`);
    return {
      reviewer: {
        kind: 'preauthorized_agent',
        reviewerId,
        reviewedAt: reviewed.iso,
        agentId: text(reviewer.agentId, `${label}.agentId`),
        authorizationRef: text(reviewer.authorizationRef, `${label}.authorizationRef`),
        hostContractPin: text(reviewer.hostContractPin, `${label}.hostContractPin`),
      },
      reviewedMs: reviewed.ms,
    };
  }
  failIdentity('IDENTITY_INPUT_INVALID', `${label}.kind must be human or preauthorized_agent.`);
}

export function parseCandidateDispositions(
  raw: unknown,
  label: string,
  requireSorted: boolean,
): IdentityCandidateDisposition[] {
  if (!Array.isArray(raw)) {
    failIdentity('IDENTITY_INPUT_INVALID', `${label} must be an array.`);
  }
  const seen = new Set<string>();
  const dispositions: IdentityCandidateDisposition[] = [];
  for (let index = 0; index < raw.length; index++) {
    const entryLabel = `${label}[${index}]`;
    const entry = object(raw[index], entryLabel);
    assertAllowedKeys(
      entry,
      ['id', 'version', 'disposition', 'reason', 'evidenceRefs'],
      entryLabel,
    );
    const id = exactUuid(entry.id, `${entryLabel}.id`);
    const version = exactVersion(entry.version, `${entryLabel}.version`);
    if (entry.disposition !== 'distinct' && entry.disposition !== 'reuse') {
      failIdentity(
        'IDENTITY_INPUT_INVALID',
        `${entryLabel}.disposition must be distinct or reuse.`,
      );
    }
    const reason = text(entry.reason, `${entryLabel}.reason`);
    let evidenceRefs: string[] | undefined;
    if (entry.evidenceRefs !== undefined) {
      if (!Array.isArray(entry.evidenceRefs)) {
        failIdentity(
          'IDENTITY_INPUT_INVALID',
          `${entryLabel}.evidenceRefs must be an array of strings.`,
        );
      }
      evidenceRefs = entry.evidenceRefs.map((ref, refIndex) =>
        text(ref, `${entryLabel}.evidenceRefs[${refIndex}]`),
      );
    }
    const key = candidateKey({ id, version });
    if (seen.has(key)) {
      failIdentity('IDENTITY_INPUT_INVALID', `Duplicate candidate disposition: ${key}.`);
    }
    seen.add(key);
    dispositions.push({
      id,
      version,
      disposition: entry.disposition,
      reason,
      ...(evidenceRefs === undefined ? {} : { evidenceRefs }),
    });
  }
  if (requireSorted) {
    for (let index = 1; index < dispositions.length; index++) {
      if (compareIdentityPair(dispositions[index - 1]!, dispositions[index]!) > 0) {
        failIdentity(
          'IDENTITY_INPUT_INVALID',
          `${label} must be canonically sorted by (id, version).`,
        );
      }
    }
  } else {
    dispositions.sort(compareIdentityPair);
  }
  return dispositions;
}

export function parseReusedTarget(raw: unknown, label: string): IdentityReusedTarget {
  const target = object(raw, label);
  assertAllowedKeys(target, ['id', 'version', 'contentDigest'], label);
  return {
    id: exactUuid(target.id, `${label}.id`),
    version: exactVersion(target.version, `${label}.version`),
    contentDigest: exactSha256(target.contentDigest, `${label}.contentDigest`),
  };
}

export function parseVerdictArtifact(raw: unknown): ParsedVerdict {
  const obj = object(raw, 'identityVerdict');
  assertAllowedKeys(
    obj,
    [
      'schemaVersion',
      'type',
      'flowType',
      'preflight',
      'decision',
      'reusedTarget',
      'reviewer',
      'provenanceDisclosure',
      'candidateDispositions',
      'partialSearchAcknowledgment',
      'verdictDigest',
      'authorizesCreate',
      'mutatesData',
    ],
    'identityVerdict',
  );
  if (obj.schemaVersion !== IDENTITY_VERDICT_SCHEMA_VERSION) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `identityVerdict.schemaVersion must equal ${IDENTITY_VERDICT_SCHEMA_VERSION}.`,
    );
  }
  if (obj.mutatesData !== false || typeof obj.authorizesCreate !== 'boolean') {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      'identityVerdict must carry mutatesData: false and boolean authorizesCreate.',
    );
  }
  const { type, flowType } = parsePreflightTypeAndFlowType(
    obj.type,
    obj.flowType,
    'identityVerdict',
  );
  const parsedPreflight = parsePreflightCore(obj.preflight, true, 'identityVerdict.preflight');
  if (obj.decision !== 'distinct' && obj.decision !== 'reuse') {
    failIdentity('IDENTITY_INPUT_INVALID', 'identityVerdict.decision must be distinct or reuse.');
  }
  const decision: IdentityVerdictDecision = obj.decision;
  if (obj.authorizesCreate !== (decision === 'distinct')) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      'identityVerdict.authorizesCreate must equal (decision === "distinct").',
    );
  }
  const reusedTarget =
    obj.reusedTarget === null
      ? null
      : parseReusedTarget(obj.reusedTarget, 'identityVerdict.reusedTarget');
  const { reviewer, reviewedMs } = parseReviewer(obj.reviewer, 'identityVerdict.reviewer');
  const expectedDisclosure =
    reviewer.kind === 'human' ? 'human_reviewed' : 'preauthorized_agent_not_human';
  if (obj.provenanceDisclosure !== expectedDisclosure) {
    failIdentity(
      'IDENTITY_INPUT_INVALID',
      `identityVerdict.provenanceDisclosure must equal ${expectedDisclosure}.`,
    );
  }
  const candidateDispositions = parseCandidateDispositions(
    obj.candidateDispositions,
    'identityVerdict.candidateDispositions',
    true,
  );
  const partialSearchAcknowledgment = text(
    obj.partialSearchAcknowledgment,
    'identityVerdict.partialSearchAcknowledgment',
  );
  const verdictDigest = exactSha256(obj.verdictDigest, 'identityVerdict.verdictDigest');
  const artifact: IdentityVerdictArtifact = {
    schemaVersion: IDENTITY_VERDICT_SCHEMA_VERSION,
    type,
    flowType,
    preflight: toPreflightBinding(parsedPreflight.artifact),
    decision,
    reusedTarget,
    reviewer,
    provenanceDisclosure: expectedDisclosure,
    candidateDispositions,
    partialSearchAcknowledgment,
    verdictDigest,
    authorizesCreate: decision === 'distinct',
    mutatesData: false,
  };
  return {
    artifact,
    parsedPreflight,
    reviewedMs,
    recomputedVerdictDigest: contentDigest(verdictDigestPayload(artifact)),
  };
}
