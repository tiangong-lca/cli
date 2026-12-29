import type { JsonObject } from './dataset-types.js';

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

export type ParsedPreflight = {
  artifact: IdentityPreflightArtifact;
  issuedMs: number;
  expiresMs: number;
  recomputedCandidateSetDigest: string;
  recomputedDecisionStatus: IdentityPreflightDecisionStatus;
  recomputedPreflightDigest: string;
};

export type ParsedVerdict = {
  artifact: IdentityVerdictArtifact;
  parsedPreflight: ParsedPreflight;
  reviewedMs: number;
  recomputedVerdictDigest: string;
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

export type IdentityTargetInfo = ParsedIdentityAdmissionContext['targetInfo'];
export type IdentityJsonObject = JsonObject;
