import { isDeepStrictEqual } from 'node:util';
import {
  INVENTORY_TRIAGE_CONTRACT,
  analyzeInventoryTriage,
  analyzeTidasInventoryTriage,
  applyInventoryTriageOperations,
  type ApplyInventoryTriageResult,
  type InventoryExchangeEvidence,
  type InventoryFlowEvidence,
  type InventoryFlowTriageInput,
  type InventoryProcessTriageInput,
  type InventoryStandardAirCandidate,
  type InventoryTriageAmount,
  type InventoryTriageBoundary,
  type InventoryTriageDirection,
  type InventoryTriageFinding,
  type InventoryTriageFindingEvidence,
  type InventoryTriageFindingState,
  type InventoryTriageFlowType,
  type InventoryTriageInput,
  type InventoryTriageLiquidKind,
  type InventoryTriageOperation,
  type InventoryTriagePropertyEvidence,
  type InventoryTriageReference,
  type InventoryTriageReport,
  type InventoryTriageRule,
  type InventoryTriageState,
  type InventoryTriageSubject,
  type TidasInventoryTriageOptions,
} from '@tiangong-lca/tidas-sdk';
import { CliError } from '../../shared/errors.js';
import { datasetIdentity } from '../dataset/local.js';

export {
  INVENTORY_TRIAGE_CONTRACT,
  analyzeInventoryTriage,
  analyzeTidasInventoryTriage,
  applyInventoryTriageOperations,
  type ApplyInventoryTriageResult,
  type InventoryExchangeEvidence,
  type InventoryFlowEvidence,
  type InventoryFlowTriageInput,
  type InventoryProcessTriageInput,
  type InventoryStandardAirCandidate,
  type InventoryTriageAmount,
  type InventoryTriageBoundary,
  type InventoryTriageDirection,
  type InventoryTriageFinding,
  type InventoryTriageFindingEvidence,
  type InventoryTriageFindingState,
  type InventoryTriageFlowType,
  type InventoryTriageInput,
  type InventoryTriageLiquidKind,
  type InventoryTriageOperation,
  type InventoryTriagePropertyEvidence,
  type InventoryTriageReference,
  type InventoryTriageReport,
  type InventoryTriageRule,
  type InventoryTriageState,
  type InventoryTriageSubject,
  type TidasInventoryTriageOptions,
};

export type TidasInventoryTriageRunOptions = Omit<
  TidasInventoryTriageOptions,
  'document' | 'referenceDocuments'
>;

export type NormalizedTriageSelection = {
  normalized: InventoryTriageInput;
};

export function isNormalizedTriageSelection(value: unknown): value is NormalizedTriageSelection {
  return isPlainRecord(value) && value.normalized !== undefined;
}

export function canonicalTriageSubjectIdentity(
  type: 'process' | 'flow',
  content: Record<string, unknown>,
): { id: string | null; version: string | null } {
  return datasetIdentity({}, content, type);
}

export function evaluateBoundNormalizedTriage(params: {
  type: 'process' | 'flow';
  payloadIdentity: { id: string | null; version: string | null };
  outerIdentity: { id: string | null; version: string | null };
  evidence: InventoryTriageInput;
}): InventoryTriageReport {
  const { type, payloadIdentity, outerIdentity, evidence } = params;
  const outerConflict =
    (outerIdentity.id !== null &&
      payloadIdentity.id !== null &&
      outerIdentity.id !== payloadIdentity.id) ||
    (outerIdentity.version !== null &&
      payloadIdentity.version !== null &&
      outerIdentity.version !== payloadIdentity.version);
  const subjectMatches =
    !outerConflict &&
    evidence.subject.kind === type &&
    evidence.subject.id === payloadIdentity.id &&
    evidence.subject.version === payloadIdentity.version;
  if (subjectMatches) {
    return analyzeInventoryTriage(evidence);
  }
  const subject: InventoryTriageSubject = {
    kind: type,
    id: payloadIdentity.id ?? 'unknown',
    version: payloadIdentity.version ?? 'unknown',
  };
  return {
    contract: INVENTORY_TRIAGE_CONTRACT,
    subject,
    state: 'review_required',
    findings: [
      {
        rule: 'reference_evidence_unresolved',
        state: 'review_required',
        subject,
        evidence: {
          exchange_ids: [],
          detail: outerConflict
            ? 'Outer row metadata conflicts with canonical payload identity; normalized inventory triage evidence was rejected.'
            : 'Normalized inventory triage subject identity does not match canonical payload type, UUID, and version.',
          structured: {
            expected_subject: subject,
            supplied_subject: evidence.subject,
            outer_identity_conflict: outerConflict,
          },
        },
        operations: [],
      },
    ],
  };
}

export type ApplyInventoryTriageHintsResult<T extends Record<string, unknown>> =
  | {
      applied: true;
      document: T;
      appliedFindingCount: number;
      appliedOperations: number;
    }
  | {
      applied: false;
      reason:
        | 'no_deterministic_hints'
        | 'duplicate_target'
        | 'empty_operations'
        | 'invalid_pointer'
        | 'path_missing'
        | 'preimage_mismatch'
        | 'missing_preimage'
        | 'unsupported_operation';
      document: T;
      appliedFindingCount: 0;
      appliedOperations: 0;
      failedRule?: InventoryTriageRule;
      failedOperationIndex?: number;
      path?: string;
    };

const ALLOWED_WATER_BOUNDARIES = new Set<InventoryTriageBoundary>([
  'seawater',
  'biological_growth',
  'brine',
  'concentration',
  'refining',
  'high_purity',
  'high_energy',
]);

const ALLOWED_FLOW_TYPES = new Set<InventoryTriageFlowType>([
  'Product',
  'Waste',
  'Elementary',
  'Other',
]);

const ALLOWED_FINDING_STATES = new Set<InventoryTriageFindingState>([
  'deterministic_fix_hint',
  'review_required',
  'advisory_log',
]);

const ALLOWED_REPORT_STATES = new Set<InventoryTriageState>([
  'pass',
  'deterministic_fix_hint',
  'review_required',
  'advisory_log',
]);

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function failInput(message: string): never {
  throw new CliError(message, {
    code: 'TRIAGE_INPUT_INVALID',
    exitCode: 2,
  });
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim() !== '';
}

function pathsOverlap(left: string, right: string): boolean {
  return left === right || left.startsWith(`${right}/`) || right.startsWith(`${left}/`);
}

function validateSubject(value: unknown, expectedKind: 'process' | 'flow', label: string): void {
  if (
    !isPlainRecord(value) ||
    value.kind !== expectedKind ||
    !isNonEmptyString(value.id) ||
    !isNonEmptyString(value.version)
  ) {
    failInput(`${label} must declare kind "${expectedKind}" with non-empty id and version.`);
  }
}

function validateFlowEvidence(value: unknown, label: string): void {
  if (!isPlainRecord(value)) failInput(`${label} must be a JSON object.`);
  validateSubject(value.subject, 'flow', `${label}.subject`);
  if (
    typeof value.type !== 'string' ||
    !ALLOWED_FLOW_TYPES.has(value.type as InventoryTriageFlowType)
  ) {
    failInput(`${label}.type must be Product, Waste, Elementary, or Other.`);
  }
  if (typeof value.unit !== 'string') {
    failInput(`${label}.unit must be a string.`);
  }
}

function validateExchangeEvidence(value: unknown, label: string): void {
  if (!isPlainRecord(value)) failInput(`${label} must be a JSON object.`);
  if (!isNonEmptyString(value.id)) failInput(`${label}.id must be a non-empty string.`);
  if (typeof value.pointer !== 'string' || !value.pointer.startsWith('/')) {
    failInput(`${label}.pointer must be a JSON Pointer starting with "/".`);
  }
  if (value.direction !== 'Input' && value.direction !== 'Output') {
    failInput(`${label}.direction must be "Input" or "Output".`);
  }
  if (!isPlainRecord(value.flowReference)) {
    failInput(`${label}.flowReference must be a JSON object.`);
  }
  validateFlowEvidence(value.flow, `${label}.flow`);
}

export function validateNormalizedTriageInput(
  type: 'process' | 'flow',
  value: unknown,
): InventoryTriageInput {
  if (!isPlainRecord(value)) {
    failInput('normalized must be an InventoryTriageInput JSON object.');
  }
  validateSubject(value.subject, type, 'normalized.subject');
  if (value.otherFlowUses !== undefined) {
    if (!Array.isArray(value.otherFlowUses)) {
      failInput('normalized.otherFlowUses must be an array of exchange evidence objects.');
    }
    value.otherFlowUses.forEach((entry, idx) =>
      validateExchangeEvidence(entry, `normalized.otherFlowUses[${idx}]`),
    );
  }
  if (type === 'flow') {
    validateFlowEvidence(value.flow, 'normalized.flow');
    return value as unknown as InventoryFlowTriageInput;
  }
  if (value.referenceId !== null && typeof value.referenceId !== 'string') {
    failInput('normalized.referenceId must be a string or null.');
  }
  if (!Array.isArray(value.exchanges)) {
    failInput('normalized.exchanges must be an array of exchange evidence objects.');
  }
  value.exchanges.forEach((entry, idx) =>
    validateExchangeEvidence(entry, `normalized.exchanges[${idx}]`),
  );
  return value as unknown as InventoryProcessTriageInput;
}

function validatePriorTriageReport(
  type: 'process' | 'flow',
  value: unknown,
): InventoryTriageReport {
  if (
    !isPlainRecord(value) ||
    value.contract !== INVENTORY_TRIAGE_CONTRACT ||
    typeof value.state !== 'string' ||
    !ALLOWED_REPORT_STATES.has(value.state as InventoryTriageState) ||
    !Array.isArray(value.findings)
  ) {
    failInput('report must be a valid inventory_triage.v1 report object.');
  }
  validateSubject(value.subject, type, 'report.subject');
  for (const [idx, entry] of value.findings.entries()) {
    if (
      !isPlainRecord(entry) ||
      !isNonEmptyString(entry.rule) ||
      typeof entry.state !== 'string' ||
      !ALLOWED_FINDING_STATES.has(entry.state as InventoryTriageFindingState) ||
      !isPlainRecord(entry.subject) ||
      !isPlainRecord(entry.evidence) ||
      !Array.isArray(entry.operations) ||
      entry.operations.some(
        (op) =>
          !isPlainRecord(op) ||
          (op.op !== 'test' && op.op !== 'replace') ||
          typeof op.path !== 'string',
      )
    ) {
      failInput(`report.findings[${idx}] is not a valid inventory_triage.v1 finding.`);
    }
  }
  return value as unknown as InventoryTriageReport;
}

/**
 * Explicitly applies deterministic fix hints from an `inventory_triage.v1` report
 * to a cloned document only after every preimage verifies atomically against the
 * original snapshot with zero duplicate or overlapping replacement targets.
 */
export function applyInventoryTriageHints<T extends Record<string, unknown>>(
  document: T,
  report: InventoryTriageReport,
): ApplyInventoryTriageHintsResult<T> {
  const originalClone = structuredClone(document);
  const actionable = report.findings.filter(
    (finding) => finding.state === 'deterministic_fix_hint' && finding.operations.length > 0,
  );
  if (actionable.length === 0) {
    return {
      applied: false,
      reason: 'no_deterministic_hints',
      document: originalClone,
      appliedFindingCount: 0,
      appliedOperations: 0,
    };
  }

  // Phase 1: preflight every finding against the exact unmodified original snapshot
  // and reject duplicate or overlapping replace targets across the complete report.
  const seenReplacePaths: string[] = [];
  for (const finding of actionable) {
    const check = applyInventoryTriageOperations(document, finding.operations);
    if (!check.applied) {
      return {
        applied: false,
        reason: check.reason,
        document: originalClone,
        appliedFindingCount: 0,
        appliedOperations: 0,
        failedRule: finding.rule,
        failedOperationIndex: check.failedOperationIndex,
        path: check.path,
      };
    }
    for (const [opIndex, op] of finding.operations.entries()) {
      if (op.op !== 'replace') continue;
      if (seenReplacePaths.some((existing) => pathsOverlap(existing, op.path))) {
        return {
          applied: false,
          reason: 'duplicate_target',
          document: originalClone,
          appliedFindingCount: 0,
          appliedOperations: 0,
          failedRule: finding.rule,
          failedOperationIndex: opIndex,
          path: op.path,
        };
      }
      seenReplacePaths.push(op.path);
    }
  }

  // Phase 2: commit all verified non-overlapping replacements atomically onto a clone.
  let current = structuredClone(document);
  let totalOperations = 0;
  for (const finding of actionable) {
    const step = applyInventoryTriageOperations(current, finding.operations);
    if (!step.applied) {
      return {
        applied: false,
        reason: step.reason,
        document: originalClone,
        appliedFindingCount: 0,
        appliedOperations: 0,
        failedRule: finding.rule,
        failedOperationIndex: step.failedOperationIndex,
        path: step.path,
      };
    }
    current = step.document;
    totalOperations += step.appliedOperations;
  }

  return {
    applied: true,
    document: current,
    appliedFindingCount: actionable.length,
    appliedOperations: totalOperations,
  };
}

export const TRIAGE_RUN_OPTION_KEYS = new Set([
  'activity',
  'boundary',
  'numberOfItemsReference',
  'standardAirFlowDocuments',
  'characterizedDirections',
  'otherFlowUses',
]);

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
const EXACT_VERSION_RE = /^\d{2}\.\d{2}\.\d{3}$/u;

function isValidShortDescriptionItem(value: unknown): boolean {
  return (
    isPlainRecord(value) && isNonEmptyString(value['@xml:lang']) && isNonEmptyString(value['#text'])
  );
}

function isCompleteFlowPropertyGlobalReference(value: unknown): boolean {
  if (!isPlainRecord(value)) return false;
  if (
    value['@type'] !== 'flow property data set' ||
    !isNonEmptyString(value['@refObjectId']) ||
    !UUID_RE.test(value['@refObjectId'].trim()) ||
    !isNonEmptyString(value['@version']) ||
    !EXACT_VERSION_RE.test(value['@version'].trim()) ||
    !isNonEmptyString(value['@uri'])
  ) {
    return false;
  }
  const desc = value['common:shortDescription'];
  return Array.isArray(desc)
    ? desc.length > 0 && desc.every(isValidShortDescriptionItem)
    : isValidShortDescriptionItem(desc);
}

export function extractTidasTriageRunOptions(
  source: Record<string, unknown>,
): TidasInventoryTriageRunOptions {
  const options: TidasInventoryTriageRunOptions = {};
  if (source.activity !== undefined) {
    if (source.activity !== 'ground' && source.activity !== 'aviation') {
      failInput('activity must be "ground" or "aviation".');
    }
    options.activity = source.activity;
  }
  if (source.boundary !== undefined) {
    if (
      typeof source.boundary !== 'string' ||
      !ALLOWED_WATER_BOUNDARIES.has(source.boundary as InventoryTriageBoundary)
    ) {
      failInput(
        'boundary must be one of seawater, biological_growth, brine, concentration, refining, high_purity, high_energy.',
      );
    }
    options.boundary = source.boundary as InventoryTriageBoundary;
  }
  if (source.numberOfItemsReference !== undefined) {
    if (!isCompleteFlowPropertyGlobalReference(source.numberOfItemsReference)) {
      failInput(
        'numberOfItemsReference must be a complete schema-valid flow property data set GlobalReference.',
      );
    }
    options.numberOfItemsReference = source.numberOfItemsReference as InventoryTriageReference;
  }
  if (source.standardAirFlowDocuments !== undefined) {
    if (
      !Array.isArray(source.standardAirFlowDocuments) ||
      source.standardAirFlowDocuments.some((entry) => !isPlainRecord(entry))
    ) {
      failInput('standardAirFlowDocuments must be an array of Flow objects.');
    }
    options.standardAirFlowDocuments = source.standardAirFlowDocuments;
  }
  if (source.characterizedDirections !== undefined) {
    if (!isPlainRecord(source.characterizedDirections)) {
      failInput('characterizedDirections must be a map of uuid@version to direction.');
    }
    for (const [, direction] of Object.entries(source.characterizedDirections)) {
      if (direction !== 'Input' && direction !== 'Output') {
        failInput('characterizedDirections values must be "Input" or "Output".');
      }
    }
    options.characterizedDirections = source.characterizedDirections as Record<
      string,
      InventoryTriageDirection
    >;
  }
  if (source.otherFlowUses !== undefined) {
    if (!Array.isArray(source.otherFlowUses)) {
      failInput('otherFlowUses must be an array of exchange evidence objects.');
    }
    source.otherFlowUses.forEach((entry, idx) =>
      validateExchangeEvidence(entry, `otherFlowUses[${idx}]`),
    );
    options.otherFlowUses = source.otherFlowUses as unknown as InventoryExchangeEvidence[];
  }
  return options;
}

const TRIAGE_REQUEST_KEYS = new Set([
  'normalized',
  'document',
  'report',
  'referenceDocuments',
  'activity',
  'boundary',
  'numberOfItemsReference',
  'standardAirFlowDocuments',
  'characterizedDirections',
  'otherFlowUses',
  'apply',
]);

const DOCUMENT_ONLY_TRIAGE_KEYS = [
  'report',
  'referenceDocuments',
  'activity',
  'boundary',
  'numberOfItemsReference',
  'standardAirFlowDocuments',
  'characterizedDirections',
  'otherFlowUses',
] as const;

export function runInventoryTriageOperation(
  type: 'process' | 'flow',
  request: Record<string, unknown>,
): Record<string, unknown> {
  for (const key of Object.keys(request)) {
    if (!TRIAGE_REQUEST_KEYS.has(key)) {
      failInput(`Unsupported triage request field "${key}".`);
    }
  }
  const apply = request.apply === true;
  const hasNormalized = request.normalized !== undefined;
  const hasDocument = request.document !== undefined;
  if (hasNormalized === hasDocument) {
    failInput('Specify exactly one of "normalized" or "document" in the triage request.');
  }

  if (hasNormalized) {
    if (apply) {
      throw new CliError('--apply requires a raw TIDAS "document" payload, not "normalized".', {
        code: 'TRIAGE_APPLY_DOCUMENT_REQUIRED',
        exitCode: 2,
      });
    }
    for (const key of DOCUMENT_ONLY_TRIAGE_KEYS) {
      if (request[key] !== undefined) {
        failInput(`"${key}" cannot be combined with "normalized" triage input.`);
      }
    }
    const normalized = validateNormalizedTriageInput(type, request.normalized);
    const triage = analyzeInventoryTriage(normalized);
    return {
      triage,
      mutatesData: false,
      hintsApplied: false,
      savedRemotely: false,
    };
  }

  if (!isPlainRecord(request.document)) {
    failInput('document must be a canonical TIDAS JSON object.');
  }
  const wrapper = type === 'process' ? 'processDataSet' : 'flowDataSet';
  const otherWrapper = type === 'process' ? 'flowDataSet' : 'processDataSet';
  if (!isPlainRecord(request.document[wrapper]) || request.document[otherWrapper] !== undefined) {
    failInput(`document must contain only a ${wrapper} object.`);
  }
  let referenceDocuments: Record<string, unknown>[] | undefined;
  if (request.referenceDocuments !== undefined) {
    if (
      !Array.isArray(request.referenceDocuments) ||
      request.referenceDocuments.some((entry) => !isPlainRecord(entry))
    ) {
      failInput('referenceDocuments must be an array of dataset objects.');
    }
    referenceDocuments = request.referenceDocuments;
  }

  const runOptions = extractTidasTriageRunOptions(request);
  const freshReport = analyzeTidasInventoryTriage({
    document: request.document,
    ...(referenceDocuments !== undefined ? { referenceDocuments } : {}),
    ...runOptions,
  });

  if (!apply) {
    if (request.report !== undefined) {
      failInput('"report" is accepted only with --apply to verify and apply prior hints.');
    }
    return {
      triage: freshReport,
      mutatesData: false,
      hintsApplied: false,
      savedRemotely: false,
    };
  }

  const targetReport =
    request.report !== undefined ? validatePriorTriageReport(type, request.report) : freshReport;
  const applied = applyInventoryTriageHints(request.document, targetReport);
  if (!applied.applied && applied.reason !== 'no_deterministic_hints') {
    return {
      triage: freshReport,
      mutatesData: false,
      hintsApplied: false,
      applyRejected: true,
      reason: applied.reason,
      failedRule: applied.failedRule,
      failedOperationIndex: applied.failedOperationIndex,
      path: applied.path,
      savedRemotely: false,
    };
  }
  if (request.report !== undefined) {
    const suppliedActionable = targetReport.findings.filter(
      (finding) => finding.state === 'deterministic_fix_hint' && finding.operations.length > 0,
    );
    const freshActionable = freshReport.findings.filter(
      (finding) => finding.state === 'deterministic_fix_hint' && finding.operations.length > 0,
    );
    if (
      !isDeepStrictEqual(targetReport.subject, freshReport.subject) ||
      !isDeepStrictEqual(suppliedActionable, freshActionable)
    ) {
      return {
        triage: freshReport,
        mutatesData: false,
        hintsApplied: false,
        applyRejected: true,
        reason: 'report_stale',
        savedRemotely: false,
      };
    }
  }
  if (!applied.applied) {
    return {
      triage: freshReport,
      mutatesData: false,
      hintsApplied: false,
      reason: applied.reason,
      document: applied.document,
      savedRemotely: false,
    };
  }
  return {
    triage: freshReport,
    mutatesData: false,
    hintsApplied: true,
    appliedFindingCount: applied.appliedFindingCount,
    appliedOperations: applied.appliedOperations,
    document: applied.document,
    savedRemotely: false,
  };
}
