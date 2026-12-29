import { contentDigest } from './dataset-content.js';
import {
  datasetWrappers,
  isObject,
  object,
  requireContent,
  text,
  type DatasetType,
  type JsonObject,
} from './dataset-types.js';
import { CommandInputError } from '../shared/command-result.js';

export type IdentityAdmissionDatasetType = 'flow' | 'process';
export type AdmittedFlowType = 'Product flow' | 'Waste flow';
export type IdentityPreflightDecisionStatus =
  'insufficient_search' | 'manual_review' | 'clear_in_checked_scope';
export type IdentityVerdictDecision = 'distinct' | 'reuse';
export type IdentitySearchScope = 'current-user' | 'public' | 'combined';

export const IDENTITY_PREFLIGHT_SCHEMA_VERSION = 'tiangong-lca.identity-preflight.v1';
export const IDENTITY_VERDICT_SCHEMA_VERSION = 'tiangong-lca.identity-verdict.v1';
export const DEFAULT_FRESHNESS_WINDOW_SECONDS = 3600;
export const MAX_FRESHNESS_WINDOW_SECONDS = 86_400;

export type IdentityPreflightCandidate = {
  id: string;
  version: string;
  stateCode: number;
  contentDigest: string;
  summary: string;
};

export type IdentitySearchCoverage = {
  scope: IdentitySearchScope;
  queries: string[];
  returned: number;
  total: number | null;
  truncated: boolean;
  candidateBudget: number | null;
  sufficientForAdmission: boolean;
  completeCatalogueSearched: false;
  globalAbsenceProven: false;
  unsearchedNote: string;
};

export type IdentityPreflightArtifact = {
  schemaVersion: typeof IDENTITY_PREFLIGHT_SCHEMA_VERSION;
  type: IdentityAdmissionDatasetType;
  flowType: AdmittedFlowType | null;
  targetId: string;
  targetVersion: string;
  targetContentDigest: string;
  expectedActor: string;
  expectedEnvironment: string;
  issuedAt: string;
  expiresAt: string;
  decisionStatus: IdentityPreflightDecisionStatus;
  candidateSetDigest: string;
  candidates: IdentityPreflightCandidate[];
  searchCoverage: IdentitySearchCoverage;
  preflightDigest: string;
  checkedInputsOnly: true;
  mutatesData: false;
};

export type IdentityReusedTarget = {
  id: string;
  version: string;
  contentDigest: string;
};

export type IdentityVerdictReviewer =
  | {
      kind: 'human';
      reviewerId: string;
      reviewedAt: string;
    }
  | {
      kind: 'preauthorized_agent';
      reviewerId: string;
      reviewedAt: string;
      agentId: string;
      authorizationRef: string;
      hostContractPin: string;
    };

export type IdentityCandidateDisposition = {
  id: string;
  version: string;
  disposition: IdentityVerdictDecision;
  reason: string;
  evidenceRefs?: string[];
};

export type IdentityVerdictPreflightBinding = Omit<
  IdentityPreflightArtifact,
  'checkedInputsOnly' | 'mutatesData'
>;

export type IdentityVerdictArtifact = {
  schemaVersion: typeof IDENTITY_VERDICT_SCHEMA_VERSION;
  type: IdentityAdmissionDatasetType;
  flowType: AdmittedFlowType | null;
  preflight: IdentityVerdictPreflightBinding;
  decision: IdentityVerdictDecision;
  reusedTarget: IdentityReusedTarget | null;
  reviewer: IdentityVerdictReviewer;
  provenanceDisclosure: 'human_reviewed' | 'preauthorized_agent_not_human';
  candidateDispositions: IdentityCandidateDisposition[];
  partialSearchAcknowledgment: string;
  verdictDigest: string;
  authorizesCreate: boolean;
  mutatesData: false;
};

export type IdentityAdmissionSummary = {
  status: 'admitted' | 'admitted_clear_in_checked_scope';
  decision: 'distinct' | 'clear_in_checked_scope';
  type: IdentityAdmissionDatasetType;
  flowType: AdmittedFlowType | null;
  preflightDigest: string;
  verdictDigest: string | null;
  candidateSetDigest: string;
  candidateCount: number;
  reviewerKind: 'human' | 'preauthorized_agent' | null;
  reviewerId: string | null;
  provenanceDisclosure:
    'human_reviewed' | 'preauthorized_agent_not_human' | 'clear_in_checked_scope_no_verdict';
  agentId?: string;
  authorizationRef?: string;
  hostContractPin?: string;
  searchCoverage: IdentitySearchCoverage;
  partialSearchDisclosed: true;
  globalAbsenceProven: false;
  checkedInputsOnly: true;
  partialSearchAcknowledgment?: string;
};

export type ParsedIdentityAdmissionContext = {
  targetInfo: {
    type: IdentityAdmissionDatasetType;
    flowType: AdmittedFlowType | null;
    targetId: string;
    targetVersion: string;
    targetContentDigest: string;
  };
  preflight: ParsedPreflight | null;
  verdict: ParsedVerdict | null;
  allowPreauthorizedAgentProfile: boolean;
  requireIdentityVerdict: boolean;
};

type ParsedPreflight = {
  artifact: IdentityPreflightArtifact;
  issuedMs: number;
  expiresMs: number;
  recomputedCandidateSetDigest: string;
  recomputedDecisionStatus: IdentityPreflightDecisionStatus;
  recomputedPreflightDigest: string;
};

type ParsedVerdict = {
  artifact: IdentityVerdictArtifact;
  parsedPreflight: ParsedPreflight;
  reviewedMs: number;
  recomputedVerdictDigest: string;
};

const EXACT_UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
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

function fail(code: string, message: string, details?: JsonObject): never {
  const error = new CommandInputError(code, message);
  if (details !== undefined) {
    Object.assign(error, { details });
  }
  throw error;
}

function assertAllowedKeys(value: JsonObject, allowed: readonly string[], label: string): void {
  const unknown = Object.keys(value).find((key) => !allowed.includes(key));
  if (unknown !== undefined) {
    fail('IDENTITY_INPUT_INVALID', `${label} contains unsupported field: ${unknown}.`);
  }
}

function exactString(value: unknown, label: string): string {
  if (typeof value !== 'string' || value.length === 0 || value.trim() !== value) {
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a non-empty string without leading or trailing whitespace.`,
    );
  }
  return value;
}

function exactUuid(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_UUID_RE.test(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be a canonical UUID.`);
  }
  return raw;
}

function exactVersion(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_VERSION_RE.test(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be an exact 00.00.000 dataset version.`);
  }
  return raw;
}

function exactSha256(value: unknown, label: string): string {
  const raw = exactString(value, label);
  if (!EXACT_SHA256_RE.test(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be a lowercase 64-character SHA-256 hex digest.`);
  }
  return raw;
}

function strictOrigin(value: unknown, label: string): string {
  const raw = exactString(value, label);
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    fail('IDENTITY_INPUT_INVALID', `${label} must be a valid origin URL.`);
  }
  const loopbackHttp =
    parsed.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(parsed.hostname);
  if (
    (parsed.protocol !== 'https:' && !loopbackHttp) ||
    parsed.origin !== raw ||
    parsed.username !== '' ||
    parsed.password !== ''
  ) {
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label} must be a bare https: or loopback http: origin without path, query, or credentials.`,
    );
  }
  return raw;
}

function strictIsoUtc(value: unknown, label: string): { iso: string; ms: number } {
  const raw = exactString(value, label);
  if (!ISO_UTC_RE.test(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be an ISO-8601 UTC timestamp ending in Z.`);
  }
  const ms = Date.parse(raw);
  if (!Number.isFinite(ms) || new Date(ms).toISOString().slice(0, 19) !== raw.slice(0, 19)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be a valid calendar ISO-8601 UTC timestamp.`);
  }
  return { iso: raw, ms };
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
    fail(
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
    fail(
      'IDENTITY_ADMISSION_TYPE_EXCLUDED',
      'Elementary Flow datasets are excluded from new-identity verdict admission.',
    );
  }
  if (flowType !== 'Product flow' && flowType !== 'Waste flow') {
    fail(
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
): {
  type: IdentityAdmissionDatasetType;
  flowType: AdmittedFlowType | null;
  targetId: string;
  targetVersion: string;
  targetContentDigest: string;
} {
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

function parseSearchCoverage(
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
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label}.scope must be one of: current-user, public, combined.`,
    );
  }
  const scope = coverage.scope as IdentitySearchScope;

  if (!Array.isArray(coverage.queries) || coverage.queries.length === 0) {
    fail('IDENTITY_INPUT_INVALID', `${label}.queries must be a non-empty array of query strings.`);
  }
  const queries = coverage.queries.map((entry, index) => text(entry, `${label}.queries[${index}]`));

  if (
    typeof coverage.returned !== 'number' ||
    !Number.isSafeInteger(coverage.returned) ||
    coverage.returned < 0
  ) {
    fail('IDENTITY_INPUT_INVALID', `${label}.returned must be a non-negative safe integer.`);
  }
  if (coverage.returned < candidateCount) {
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label}.returned (${coverage.returned}) cannot be smaller than candidates.length (${candidateCount}).`,
    );
  }

  let total: number | null = null;
  if (coverage.total !== undefined && coverage.total !== null) {
    if (
      typeof coverage.total !== 'number' ||
      !Number.isSafeInteger(coverage.total) ||
      coverage.total < coverage.returned
    ) {
      fail(
        'IDENTITY_INPUT_INVALID',
        `${label}.total must be null or an integer greater than or equal to returned.`,
      );
    }
    total = coverage.total;
  }

  if (typeof coverage.truncated !== 'boolean') {
    fail('IDENTITY_INPUT_INVALID', `${label}.truncated must be a boolean.`);
  }
  if (total !== null && total > coverage.returned && !coverage.truncated) {
    fail(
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
      fail(
        'IDENTITY_INPUT_INVALID',
        `${label}.candidateBudget must be null or a positive integer.`,
      );
    }
    if (coverage.returned > coverage.candidateBudget) {
      fail(
        'IDENTITY_INPUT_INVALID',
        `${label}.returned (${coverage.returned}) cannot exceed candidateBudget (${coverage.candidateBudget}).`,
      );
    }
    candidateBudget = coverage.candidateBudget;
  }

  if (typeof coverage.sufficientForAdmission !== 'boolean') {
    fail('IDENTITY_INPUT_INVALID', `${label}.sufficientForAdmission must be a boolean.`);
  }
  if (fromArtifact) {
    if (coverage.completeCatalogueSearched !== false || coverage.globalAbsenceProven !== false) {
      fail(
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

function parsePreflightRequestCandidates(
  type: IdentityAdmissionDatasetType,
  raw: unknown,
): IdentityPreflightCandidate[] {
  if (!Array.isArray(raw)) {
    fail('IDENTITY_INPUT_INVALID', 'candidates must be an array.');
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
      fail('IDENTITY_INPUT_INVALID', `${label}.stateCode must be a safe integer.`);
    }
    const summary = text(entry.summary, `${label}.summary`);
    let digest: string;
    if (entry.content !== undefined) {
      const candidateContent = requireContent(type, entry.content);
      const identity = extractCanonicalDatasetIdentity(type, candidateContent, `${label}.content`);
      if (identity.id !== id || identity.version !== version) {
        fail(
          'IDENTITY_INPUT_INVALID',
          `${label}.content identity must equal candidate id and version.`,
        );
      }
      digest = contentDigest(candidateContent);
      if (entry.contentDigest !== undefined) {
        const suppliedDigest = exactSha256(entry.contentDigest, `${label}.contentDigest`);
        if (suppliedDigest !== digest) {
          fail(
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
      fail('IDENTITY_INPUT_INVALID', `Duplicate candidate identity in preflight: ${key}.`);
    }
    seen.add(key);
    normalized.push({
      id,
      version,
      stateCode: entry.stateCode,
      contentDigest: digest,
      summary,
    });
  }
  normalized.sort(compareIdentityPair);
  return normalized;
}

function parseArtifactCandidates(raw: unknown, label: string): IdentityPreflightCandidate[] {
  if (!Array.isArray(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be an array.`);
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
      fail('IDENTITY_INPUT_INVALID', `${entryLabel}.stateCode must be a safe integer.`);
    }
    const digest = exactSha256(entry.contentDigest, `${entryLabel}.contentDigest`);
    const summary = text(entry.summary, `${entryLabel}.summary`);
    const key = candidateKey({ id, version });
    if (seen.has(key)) {
      fail('IDENTITY_INPUT_INVALID', `Duplicate candidate identity in ${label}: ${key}.`);
    }
    seen.add(key);
    parsed.push({ id, version, stateCode: entry.stateCode, contentDigest: digest, summary });
  }
  for (let index = 1; index < parsed.length; index++) {
    if (compareIdentityPair(parsed[index - 1]!, parsed[index]!) > 0) {
      fail('IDENTITY_INPUT_INVALID', `${label} must be canonically sorted by (id, version).`);
    }
  }
  return parsed;
}

function computeDecisionStatus(
  candidates: readonly IdentityPreflightCandidate[],
  searchCoverage: IdentitySearchCoverage,
): IdentityPreflightDecisionStatus {
  if (!searchCoverage.sufficientForAdmission) return 'insufficient_search';
  if (candidates.length > 0 || searchCoverage.truncated) return 'manual_review';
  return 'clear_in_checked_scope';
}

function preflightDigestPayload(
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

function verdictDigestPayload(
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

function validateFreshnessWindow(issuedMs: number, expiresMs: number, label: string): void {
  const windowMs = expiresMs - issuedMs;
  if (windowMs <= 0 || windowMs > MAX_FRESHNESS_WINDOW_SECONDS * 1000) {
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label} validity window must be between 1 and ${MAX_FRESHNESS_WINDOW_SECONDS} seconds.`,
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
    fail(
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
    fail('IDENTITY_INPUT_INVALID', 'issuedAt cannot be in the future.');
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
      fail(
        'IDENTITY_INPUT_INVALID',
        `freshnessWindowSeconds must be an integer from 1 to ${MAX_FRESHNESS_WINDOW_SECONDS}.`,
      );
    }
    expiresMs = issued.ms + windowSeconds * 1000;
    expiresAt = new Date(expiresMs).toISOString();
  }
  validateFreshnessWindow(issued.ms, expiresMs, 'preflight');

  const candidates = parsePreflightRequestCandidates(type, input.candidates);
  const searchCoverage = parseSearchCoverage(
    input.searchCoverage,
    candidates.length,
    false,
    'searchCoverage',
  );
  const candidateSetDigest = contentDigest(candidates);
  const decisionStatus = computeDecisionStatus(candidates, searchCoverage);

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
    decisionStatus,
    candidateSetDigest,
    candidates,
    searchCoverage,
  };
  const preflightDigest = contentDigest(preflightDigestPayload(body));
  return {
    ...body,
    preflightDigest,
    checkedInputsOnly: true,
    mutatesData: false,
  };
}

function parsePreflightTypeAndFlowType(
  rawType: unknown,
  rawFlowType: unknown,
  label: string,
): { type: IdentityAdmissionDatasetType; flowType: AdmittedFlowType | null } {
  if (rawType !== 'flow' && rawType !== 'process') {
    fail('IDENTITY_INPUT_INVALID', `${label}.type must be flow or process.`);
  }
  if (rawType === 'flow') {
    if (rawFlowType === 'Elementary flow') {
      fail(
        'IDENTITY_ADMISSION_TYPE_EXCLUDED',
        'Elementary Flow datasets are excluded from new-identity verdict admission.',
      );
    }
    if (rawFlowType !== 'Product flow' && rawFlowType !== 'Waste flow') {
      fail(
        'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
        `${label}.flowType must be Product flow or Waste flow.`,
      );
    }
    return { type: 'flow', flowType: rawFlowType };
  }
  if (rawFlowType !== null) {
    fail('IDENTITY_INPUT_INVALID', `${label}.flowType must be null for process datasets.`);
  }
  return { type: 'process', flowType: null };
}

function parsePreflightCore(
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
    fail(
      'IDENTITY_INPUT_INVALID',
      `${label}.schemaVersion must equal ${IDENTITY_PREFLIGHT_SCHEMA_VERSION}.`,
    );
  }
  if (!embeddedInVerdict && (obj.checkedInputsOnly !== true || obj.mutatesData !== false)) {
    fail(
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
    fail('IDENTITY_INPUT_INVALID', `${label}.decisionStatus is invalid.`);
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
  const recomputedPreflightDigest = contentDigest(preflightDigestPayload(artifact));
  return {
    artifact,
    issuedMs: issued.ms,
    expiresMs: expires.ms,
    recomputedCandidateSetDigest,
    recomputedDecisionStatus,
    recomputedPreflightDigest,
  };
}

function assertPreflightIntegrity(parsed: ParsedPreflight, label: string): void {
  if (parsed.artifact.candidateSetDigest !== parsed.recomputedCandidateSetDigest) {
    fail(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      `${label}.candidateSetDigest does not match its canonical candidate set.`,
    );
  }
  if (
    parsed.artifact.decisionStatus !== parsed.recomputedDecisionStatus ||
    parsed.artifact.preflightDigest !== parsed.recomputedPreflightDigest
  ) {
    fail(
      'IDENTITY_PREFLIGHT_DIGEST_MISMATCH',
      `${label}.preflightDigest or decisionStatus does not match its content.`,
    );
  }
}

function parseReviewer(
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
    const agentId = text(reviewer.agentId, `${label}.agentId`);
    const authorizationRef = text(reviewer.authorizationRef, `${label}.authorizationRef`);
    const hostContractPin = text(reviewer.hostContractPin, `${label}.hostContractPin`);
    return {
      reviewer: {
        kind: 'preauthorized_agent',
        reviewerId,
        reviewedAt: reviewed.iso,
        agentId,
        authorizationRef,
        hostContractPin,
      },
      reviewedMs: reviewed.ms,
    };
  }
  fail('IDENTITY_INPUT_INVALID', `${label}.kind must be human or preauthorized_agent.`);
}

function parseCandidateDispositions(
  raw: unknown,
  label: string,
  requireSorted: boolean,
): IdentityCandidateDisposition[] {
  if (!Array.isArray(raw)) {
    fail('IDENTITY_INPUT_INVALID', `${label} must be an array.`);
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
      fail('IDENTITY_INPUT_INVALID', `${entryLabel}.disposition must be distinct or reuse.`);
    }
    const reason = text(entry.reason, `${entryLabel}.reason`);
    let evidenceRefs: string[] | undefined;
    if (entry.evidenceRefs !== undefined) {
      if (!Array.isArray(entry.evidenceRefs)) {
        fail('IDENTITY_INPUT_INVALID', `${entryLabel}.evidenceRefs must be an array of strings.`);
      }
      evidenceRefs = entry.evidenceRefs.map((ref, refIndex) =>
        text(ref, `${entryLabel}.evidenceRefs[${refIndex}]`),
      );
    }
    const key = candidateKey({ id, version });
    if (seen.has(key)) {
      fail('IDENTITY_INPUT_INVALID', `Duplicate candidate disposition: ${key}.`);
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
        fail('IDENTITY_INPUT_INVALID', `${label} must be canonically sorted by (id, version).`);
      }
    }
  } else {
    dispositions.sort(compareIdentityPair);
  }
  return dispositions;
}

function parseReusedTarget(raw: unknown, label: string): IdentityReusedTarget {
  const target = object(raw, label);
  assertAllowedKeys(target, ['id', 'version', 'contentDigest'], label);
  return {
    id: exactUuid(target.id, `${label}.id`),
    version: exactVersion(target.version, `${label}.version`),
    contentDigest: exactSha256(target.contentDigest, `${label}.contentDigest`),
  };
}

function assertDispositionsMatchCandidates(
  candidates: readonly IdentityPreflightCandidate[],
  dispositions: readonly IdentityCandidateDisposition[],
  decision: IdentityVerdictDecision,
  reusedTarget: IdentityReusedTarget | null,
): void {
  if (candidates.length !== dispositions.length) {
    fail(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      'candidateDispositions must provide an exact 1-to-1 disposition for every preflight candidate.',
    );
  }
  for (let index = 0; index < candidates.length; index++) {
    const candidate = candidates[index]!;
    const disposition = dispositions[index]!;
    if (candidate.id !== disposition.id || candidate.version !== disposition.version) {
      fail(
        'IDENTITY_VERDICT_CANDIDATE_DRIFT',
        'candidateDispositions identities do not match preflight candidates.',
      );
    }
  }
  if (decision === 'distinct') {
    if (reusedTarget !== null) {
      fail(
        'IDENTITY_INPUT_INVALID',
        'reusedTarget must be omitted or null when decision is distinct.',
      );
    }
    if (dispositions.some((entry) => entry.disposition === 'reuse')) {
      fail(
        'IDENTITY_INPUT_INVALID',
        'Cannot issue decision=distinct while a candidate disposition is reuse.',
      );
    }
    return;
  }
  if (reusedTarget === null) {
    fail('IDENTITY_INPUT_INVALID', 'reusedTarget is required when decision is reuse.');
  }
  const matchedIndex = candidates.findIndex(
    (entry) =>
      entry.id === reusedTarget.id &&
      entry.version === reusedTarget.version &&
      entry.contentDigest === reusedTarget.contentDigest,
  );
  if (matchedIndex === -1) {
    fail(
      'IDENTITY_VERDICT_CANDIDATE_DRIFT',
      'reusedTarget must match an exact candidate (id, version, contentDigest) from preflight.',
    );
  }
  if (dispositions[matchedIndex]!.disposition !== 'reuse') {
    fail(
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
    fail(
      'IDENTITY_VERDICT_HUMAN_REQUIRED',
      'Human reviewer provenance is required by default; preauthorized_agent requires explicit Product/Waste Flow opt-in.',
    );
  }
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
    fail(
      'IDENTITY_VERDICT_TYPE_DRIFT',
      `Preflight type (${parsedPreflight.artifact.type}) does not match command type (${type}).`,
    );
  }
  if (!parsedPreflight.artifact.searchCoverage.sufficientForAdmission) {
    fail(
      'IDENTITY_SEARCH_INSUFFICIENT',
      'Search coverage is insufficient for identity admission; broaden bounded search before issuing a verdict.',
    );
  }
  if (now.ms < parsedPreflight.issuedMs || now.ms > parsedPreflight.expiresMs) {
    fail(
      'IDENTITY_VERDICT_EXPIRED',
      'Identity preflight is outside its valid [issuedAt, expiresAt] freshness window.',
    );
  }

  if (input.decision !== 'distinct' && input.decision !== 'reuse') {
    fail('IDENTITY_INPUT_INVALID', 'decision must be distinct or reuse.');
  }
  const decision: IdentityVerdictDecision = input.decision;

  let allowPreauthorizedAgentProfile = false;
  if (input.allowPreauthorizedAgentProfile !== undefined) {
    if (typeof input.allowPreauthorizedAgentProfile !== 'boolean') {
      fail('IDENTITY_INPUT_INVALID', 'allowPreauthorizedAgentProfile must be a boolean.');
    }
    allowPreauthorizedAgentProfile = input.allowPreauthorizedAgentProfile;
  }

  const { reviewer, reviewedMs } = parseReviewer(input.reviewer, 'reviewer');
  assertReviewerProvenancePolicy(type, reviewer, allowPreauthorizedAgentProfile);
  if (reviewedMs < parsedPreflight.issuedMs || reviewedMs > parsedPreflight.expiresMs) {
    fail(
      'IDENTITY_VERDICT_EXPIRED',
      'reviewer.reviewedAt must fall within the preflight [issuedAt, expiresAt] freshness window.',
    );
  }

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

  const preflightBinding: IdentityVerdictPreflightBinding = {
    schemaVersion: parsedPreflight.artifact.schemaVersion,
    type: parsedPreflight.artifact.type,
    flowType: parsedPreflight.artifact.flowType,
    targetId: parsedPreflight.artifact.targetId,
    targetVersion: parsedPreflight.artifact.targetVersion,
    targetContentDigest: parsedPreflight.artifact.targetContentDigest,
    expectedActor: parsedPreflight.artifact.expectedActor,
    expectedEnvironment: parsedPreflight.artifact.expectedEnvironment,
    issuedAt: parsedPreflight.artifact.issuedAt,
    expiresAt: parsedPreflight.artifact.expiresAt,
    decisionStatus: parsedPreflight.artifact.decisionStatus,
    candidateSetDigest: parsedPreflight.artifact.candidateSetDigest,
    candidates: parsedPreflight.artifact.candidates,
    searchCoverage: parsedPreflight.artifact.searchCoverage,
    preflightDigest: parsedPreflight.artifact.preflightDigest,
  };
  const provenanceDisclosure =
    reviewer.kind === 'human' ? 'human_reviewed' : 'preauthorized_agent_not_human';
  const body = {
    schemaVersion: IDENTITY_VERDICT_SCHEMA_VERSION,
    type: parsedPreflight.artifact.type,
    flowType: parsedPreflight.artifact.flowType,
    preflight: preflightBinding,
    decision,
    reusedTarget,
    reviewer,
    provenanceDisclosure,
    candidateDispositions,
    partialSearchAcknowledgment,
  } as const;
  const verdictDigest = contentDigest(verdictDigestPayload(body));
  return {
    ...body,
    verdictDigest,
    authorizesCreate: decision === 'distinct',
    mutatesData: false,
  };
}

function parseVerdictArtifact(raw: unknown): ParsedVerdict {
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
    fail(
      'IDENTITY_INPUT_INVALID',
      `identityVerdict.schemaVersion must equal ${IDENTITY_VERDICT_SCHEMA_VERSION}.`,
    );
  }
  if (obj.mutatesData !== false || typeof obj.authorizesCreate !== 'boolean') {
    fail(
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
    fail('IDENTITY_INPUT_INVALID', 'identityVerdict.decision must be distinct or reuse.');
  }
  const decision: IdentityVerdictDecision = obj.decision;
  if (obj.authorizesCreate !== (decision === 'distinct')) {
    fail(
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
    fail(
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

  const preflightBinding: IdentityVerdictPreflightBinding = {
    schemaVersion: parsedPreflight.artifact.schemaVersion,
    type: parsedPreflight.artifact.type,
    flowType: parsedPreflight.artifact.flowType,
    targetId: parsedPreflight.artifact.targetId,
    targetVersion: parsedPreflight.artifact.targetVersion,
    targetContentDigest: parsedPreflight.artifact.targetContentDigest,
    expectedActor: parsedPreflight.artifact.expectedActor,
    expectedEnvironment: parsedPreflight.artifact.expectedEnvironment,
    issuedAt: parsedPreflight.artifact.issuedAt,
    expiresAt: parsedPreflight.artifact.expiresAt,
    decisionStatus: parsedPreflight.artifact.decisionStatus,
    candidateSetDigest: parsedPreflight.artifact.candidateSetDigest,
    candidates: parsedPreflight.artifact.candidates,
    searchCoverage: parsedPreflight.artifact.searchCoverage,
    preflightDigest: parsedPreflight.artifact.preflightDigest,
  };
  const artifact: IdentityVerdictArtifact = {
    schemaVersion: IDENTITY_VERDICT_SCHEMA_VERSION,
    type,
    flowType,
    preflight: preflightBinding,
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
  const recomputedVerdictDigest = contentDigest(verdictDigestPayload(artifact));
  return {
    artifact,
    parsedPreflight,
    reviewedMs,
    recomputedVerdictDigest,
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
      fail(
        'CAPABILITY_UNSUPPORTED',
        'Identity verdict admission is supported only for dataset flow create and dataset process create.',
      );
    }
    return null;
  }

  if (!input.requireIdentityVerdict && !hasPreflight && !hasVerdict && !hasAgentFlag) {
    return null;
  }

  let allowPreauthorizedAgentProfile = false;
  if (hasAgentFlag) {
    if (typeof input.request.allowPreauthorizedAgentProfile !== 'boolean') {
      fail('IDENTITY_INPUT_INVALID', 'allowPreauthorizedAgentProfile must be a boolean.');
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
  targetInfo: ParsedIdentityAdmissionContext['targetInfo'],
  id: string,
  version: string,
  actorId: string,
  environment: string,
  nowMs: number,
): void {
  if (preflight.type !== targetInfo.type || preflight.flowType !== targetInfo.flowType) {
    fail(
      'IDENTITY_VERDICT_TYPE_DRIFT',
      'Identity preflight dataset type or flowType does not match the target dataset.',
    );
  }
  if (preflight.targetId !== id || preflight.targetVersion !== version) {
    fail(
      'IDENTITY_VERDICT_IDENTITY_DRIFT',
      'Identity preflight target id or version does not match the create request.',
    );
  }
  if (preflight.targetContentDigest !== targetInfo.targetContentDigest) {
    fail(
      'IDENTITY_VERDICT_TARGET_DRIFT',
      'Target dataset content has drifted since identity preflight was captured.',
    );
  }
  if (preflight.expectedActor !== actorId || preflight.expectedEnvironment !== environment) {
    fail(
      'IDENTITY_VERDICT_CONTEXT_DRIFT',
      'Current actor or environment does not match the identity preflight binding.',
    );
  }
  if (!preflight.searchCoverage.sufficientForAdmission) {
    fail(
      'IDENTITY_SEARCH_INSUFFICIENT',
      'Search coverage is insufficient for identity admission; broaden bounded search before creating a new dataset.',
    );
  }
  if (nowMs < issuedMs || nowMs > expiresMs) {
    fail(
      'IDENTITY_VERDICT_EXPIRED',
      'Identity preflight is outside its valid [issuedAt, expiresAt] freshness window.',
    );
  }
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
    if (parsed.requireIdentityVerdict) {
      fail(
        'IDENTITY_VERDICT_REQUIRED',
        'An explicit content-bound identityVerdict is required when --require-identity-verdict is enabled.',
      );
    }
    if (parsed.preflight === null || parsed.allowPreauthorizedAgentProfile) {
      fail(
        'IDENTITY_VERDICT_REQUIRED',
        'allowPreauthorizedAgentProfile requires an explicit content-bound identityVerdict.',
      );
    }
    if (parsed.preflight.artifact.decisionStatus === 'manual_review') {
      fail(
        'IDENTITY_VERDICT_REQUIRED',
        'Unreviewed manual_review identity preflight blocks dataset creation; supply a content-bound identityVerdict.',
        {
          preflightDigest: parsed.preflight.artifact.preflightDigest,
          decisionStatus: parsed.preflight.artifact.decisionStatus,
          candidateCount: parsed.preflight.artifact.candidates.length,
        },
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
    fail('IDENTITY_VERDICT_DIGEST_MISMATCH', 'Identity verdict digest does not match its content.');
  }
  assertPreflightIntegrity(verdict.parsedPreflight, 'identityVerdict.preflight');
  if (
    verdict.artifact.type !== verdict.artifact.preflight.type ||
    verdict.artifact.flowType !== verdict.artifact.preflight.flowType
  ) {
    fail(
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
  if (
    verdict.reviewedMs < verdict.parsedPreflight.issuedMs ||
    verdict.reviewedMs > verdict.parsedPreflight.expiresMs
  ) {
    fail(
      'IDENTITY_VERDICT_EXPIRED',
      'Verdict reviewedAt falls outside its preflight [issuedAt, expiresAt] validity window.',
    );
  }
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
    fail(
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
    fail(
      'IDENTITY_VERDICT_REUSE_REQUIRED',
      'Identity verdict selected reuse; reuse the existing dataset identity instead of creating a new draft.',
      {
        reusedTarget: verdict.artifact.reusedTarget!,
        preflightDigest: verdict.artifact.preflight.preflightDigest,
        verdictDigest: verdict.artifact.verdictDigest,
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
