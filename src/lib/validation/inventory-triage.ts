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

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

/**
 * Explicitly applies deterministic fix hints from an `inventory_triage.v1` report
 * to a cloned document only after every preimage verifies atomically.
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

const ALLOWED_WATER_BOUNDARIES = new Set<InventoryTriageBoundary>([
  'seawater',
  'biological_growth',
  'brine',
  'concentration',
  'refining',
  'high_purity',
  'high_energy',
]);

export function extractTidasTriageRunOptions(
  source: Record<string, unknown>,
): TidasInventoryTriageRunOptions {
  const options: TidasInventoryTriageRunOptions = {};
  if (source.activity !== undefined) {
    if (source.activity !== 'ground' && source.activity !== 'aviation') {
      throw new CliError('activity must be "ground" or "aviation".', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    options.activity = source.activity;
  }
  if (source.boundary !== undefined) {
    if (
      typeof source.boundary !== 'string' ||
      !ALLOWED_WATER_BOUNDARIES.has(source.boundary as InventoryTriageBoundary)
    ) {
      throw new CliError(
        'boundary must be one of seawater, biological_growth, brine, concentration, refining, high_purity, high_energy.',
        {
          code: 'TRIAGE_INPUT_INVALID',
          exitCode: 2,
        },
      );
    }
    options.boundary = source.boundary as InventoryTriageBoundary;
  }
  if (source.numberOfItemsReference !== undefined) {
    if (!isPlainRecord(source.numberOfItemsReference)) {
      throw new CliError('numberOfItemsReference must be a JSON object.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    options.numberOfItemsReference = source.numberOfItemsReference;
  }
  if (source.standardAirFlowDocuments !== undefined) {
    if (
      !Array.isArray(source.standardAirFlowDocuments) ||
      source.standardAirFlowDocuments.some((entry) => !isPlainRecord(entry))
    ) {
      throw new CliError('standardAirFlowDocuments must be an array of Flow objects.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    options.standardAirFlowDocuments = source.standardAirFlowDocuments;
  }
  if (source.characterizedDirections !== undefined) {
    if (!isPlainRecord(source.characterizedDirections)) {
      throw new CliError('characterizedDirections must be a map of uuid@version to direction.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    const entries = Object.entries(source.characterizedDirections);
    for (const [, direction] of entries) {
      if (direction !== 'Input' && direction !== 'Output') {
        throw new CliError('characterizedDirections values must be "Input" or "Output".', {
          code: 'TRIAGE_INPUT_INVALID',
          exitCode: 2,
        });
      }
    }
    options.characterizedDirections = source.characterizedDirections as Record<
      string,
      InventoryTriageDirection
    >;
  }
  if (source.otherFlowUses !== undefined) {
    if (
      !Array.isArray(source.otherFlowUses) ||
      source.otherFlowUses.some((entry) => !isPlainRecord(entry))
    ) {
      throw new CliError('otherFlowUses must be an array of exchange evidence objects.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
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
      throw new CliError(`Unsupported triage request field "${key}".`, {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
  }
  const apply = request.apply === true;
  const hasNormalized = request.normalized !== undefined;
  const hasDocument = request.document !== undefined;
  if (hasNormalized === hasDocument) {
    throw new CliError('Specify exactly one of "normalized" or "document" in the triage request.', {
      code: 'TRIAGE_INPUT_INVALID',
      exitCode: 2,
    });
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
        throw new CliError(`"${key}" cannot be combined with "normalized" triage input.`, {
          code: 'TRIAGE_INPUT_INVALID',
          exitCode: 2,
        });
      }
    }
    if (!isPlainRecord(request.normalized) || !isPlainRecord(request.normalized.subject)) {
      throw new CliError('normalized must be an InventoryTriageInput object with a subject.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    if (request.normalized.subject.kind !== type) {
      throw new CliError(`normalized.subject.kind must match dataset type "${type}".`, {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    const triage = analyzeInventoryTriage(request.normalized as unknown as InventoryTriageInput);
    return {
      triage,
      mutatesData: false,
      hintsApplied: false,
      savedRemotely: false,
    };
  }

  if (!isPlainRecord(request.document)) {
    throw new CliError('document must be a canonical TIDAS JSON object.', {
      code: 'TRIAGE_INPUT_INVALID',
      exitCode: 2,
    });
  }
  const wrapper = type === 'process' ? 'processDataSet' : 'flowDataSet';
  if (!isPlainRecord(request.document[wrapper])) {
    throw new CliError(`document must contain a ${wrapper} object.`, {
      code: 'TRIAGE_INPUT_INVALID',
      exitCode: 2,
    });
  }
  let referenceDocuments: Record<string, unknown>[] | undefined;
  if (request.referenceDocuments !== undefined) {
    if (
      !Array.isArray(request.referenceDocuments) ||
      request.referenceDocuments.some((entry) => !isPlainRecord(entry))
    ) {
      throw new CliError('referenceDocuments must be an array of dataset objects.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    referenceDocuments = request.referenceDocuments;
  }

  const runOptions = extractTidasTriageRunOptions(request);
  let triage: InventoryTriageReport;
  if (request.report !== undefined) {
    if (!apply) {
      throw new CliError(
        '"report" is accepted only with --apply to verify and apply prior hints.',
        {
          code: 'TRIAGE_INPUT_INVALID',
          exitCode: 2,
        },
      );
    }
    if (
      !isPlainRecord(request.report) ||
      request.report.contract !== INVENTORY_TRIAGE_CONTRACT ||
      !isPlainRecord(request.report.subject) ||
      request.report.subject.kind !== type ||
      !Array.isArray(request.report.findings) ||
      request.report.findings.some(
        (entry) => !isPlainRecord(entry) || !Array.isArray(entry.operations),
      )
    ) {
      throw new CliError('report must be a valid inventory_triage.v1 report object.', {
        code: 'TRIAGE_INPUT_INVALID',
        exitCode: 2,
      });
    }
    triage = request.report as unknown as InventoryTriageReport;
  } else {
    triage = analyzeTidasInventoryTriage({
      document: request.document,
      ...(referenceDocuments !== undefined ? { referenceDocuments } : {}),
      ...runOptions,
    });
  }

  if (!apply) {
    return {
      triage,
      mutatesData: false,
      hintsApplied: false,
      savedRemotely: false,
    };
  }

  const applied = applyInventoryTriageHints(request.document, triage);
  if (applied.applied) {
    return {
      triage,
      mutatesData: false,
      hintsApplied: true,
      appliedFindingCount: applied.appliedFindingCount,
      appliedOperations: applied.appliedOperations,
      document: applied.document,
      savedRemotely: false,
    };
  }
  if (applied.reason === 'no_deterministic_hints') {
    return {
      triage,
      mutatesData: false,
      hintsApplied: false,
      reason: applied.reason,
      document: applied.document,
      savedRemotely: false,
    };
  }
  return {
    triage,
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
