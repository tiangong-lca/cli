import { isRecord, type JsonObject } from '../dataset/local.js';
import {
  collectFlowReferencePropertyIssues,
  flowPropertyFactor,
} from './flow-reference-properties.js';
import { collectUnitGroupContentIssues } from './unitgroup-content-validation.js';

export const ELEMENTARY_FLOW_DIRECTION_SCHEMA =
  'tiangong.cli.elementary-flow-direction.v1' as const;
export const ELEMENTARY_FLOW_DIRECTION_RULE_VERSION =
  'tiangong.elementary-flow-direction-rules.v1' as const;
export const WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION =
  'tiangong.worker-elementary-direction-qa-policy.v1' as const;

export const CANONICAL_UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
export const CANONICAL_VERSION_PATTERN = /^\d{2}\.\d{2}\.\d{3}$/u;

// Matches worker `tidas_process_semantics.rs` ALLOCATION_SUM_TOLERANCE (tidas-reference-allocation-v5).
const ALLOCATION_SUM_TOLERANCE = 0.000_010_000_001;

export type ExchangeDirection = 'Input' | 'Output';
export type CanonicalElementaryRole = 'emission' | 'resource_withdrawal' | 'unresolved';

export type CanonicalElementaryCategoryRule = {
  readonly level: '0' | '1' | '2';
  readonly label: string;
  readonly role: CanonicalElementaryRole;
  readonly expectedDirection: ExchangeDirection | null;
};

type CategoryTuple = readonly [string, '0' | '1' | '2', string, CanonicalElementaryRole];

const CATEGORY_TUPLES: readonly CategoryTuple[] = [
  ['1', '0', 'Emissions', 'emission'],
  ['1.1', '1', 'Emissions to water', 'emission'],
  ['1.1.1', '2', 'Emissions to fresh water', 'emission'],
  ['1.1.2', '2', 'Emissions to sea water', 'emission'],
  ['1.1.3', '2', 'Emissions to water, unspecified', 'emission'],
  ['1.1.4', '2', 'Emissions to water, unspecified (long-term)', 'emission'],
  ['1.2', '1', 'Emissions to soil', 'emission'],
  ['1.2.1', '2', 'Emissions to agricultural soil', 'emission'],
  ['1.2.2', '2', 'Emissions to non-agricultural soil', 'emission'],
  ['1.2.3', '2', 'Emissions to soil, unspecified', 'emission'],
  ['1.2.4', '2', 'Emissions to soil, unspecified (long-term)', 'emission'],
  ['1.3', '1', 'Emissions to air', 'emission'],
  ['1.3.1', '2', 'Emissions to urban air close to ground', 'emission'],
  ['1.3.2', '2', 'Emissions to non-urban air or from high stacks', 'emission'],
  ['1.3.3', '2', 'Emissions to lower stratosphere and upper troposphere', 'emission'],
  ['1.3.4', '2', 'Emissions to air, unspecified', 'emission'],
  ['1.3.5', '2', 'Emissions to air, unspecified (long-term)', 'emission'],
  ['1.3.6', '2', 'Emissions to air, indoor', 'emission'],
  ['1.3.7', '2', 'Emissions to urban air low stack', 'emission'],
  ['1.3.8', '2', 'Emissions to urban air high stack', 'emission'],
  ['1.3.9', '2', 'Emissions to urban air very high stack', 'emission'],
  ['1.3.10', '2', 'Emissions to non-urban air close to ground', 'emission'],
  ['1.3.11', '2', 'Emissions to non-urban air low stack', 'emission'],
  ['1.3.12', '2', 'Emissions to non-urban air high stack', 'emission'],
  ['1.3.13', '2', 'Emissions to non-urban air very high stack', 'emission'],
  ['1.4', '1', 'Emissions to industrial soil', 'emission'],
  ['1.4.1', '2', 'Other emissions to industrial soil', 'emission'],
  ['2', '0', 'Resources', 'resource_withdrawal'],
  ['2.1', '1', 'Resources from ground', 'resource_withdrawal'],
  ['2.1.1', '2', 'Non-renewable material resources from ground', 'resource_withdrawal'],
  ['2.1.2', '2', 'Non-renewable element resources from ground', 'resource_withdrawal'],
  ['2.1.3', '2', 'Non-renewable energy resources from ground', 'resource_withdrawal'],
  ['2.1.4', '2', 'Renewable element resources from ground', 'resource_withdrawal'],
  ['2.1.5', '2', 'Renewable energy resources from ground', 'resource_withdrawal'],
  ['2.1.6', '2', 'Renewable material resources from ground', 'resource_withdrawal'],
  ['2.1.7', '2', 'Renewable resources from ground, unspecified', 'resource_withdrawal'],
  ['2.1.8', '2', 'Non-renewable resources from ground, unspecified', 'resource_withdrawal'],
  ['2.2', '1', 'Resources from water', 'resource_withdrawal'],
  ['2.2.1', '2', 'Non-renewable material resources from water', 'resource_withdrawal'],
  ['2.2.2', '2', 'Non-renewable element resources from water', 'resource_withdrawal'],
  ['2.2.3', '2', 'Non-renewable energy resources from water', 'resource_withdrawal'],
  ['2.2.4', '2', 'Renewable element resources from water', 'resource_withdrawal'],
  ['2.2.5', '2', 'Renewable energy resources from water', 'resource_withdrawal'],
  ['2.2.6', '2', 'Renewable material resources from water', 'resource_withdrawal'],
  ['2.2.7', '2', 'Renewable resources from water, unspecified', 'resource_withdrawal'],
  ['2.2.8', '2', 'Non-renewable resources from water, unspecified', 'resource_withdrawal'],
  ['2.3', '1', 'Resources from air', 'resource_withdrawal'],
  ['2.3.1', '2', 'Non-renewable material resources from air', 'resource_withdrawal'],
  ['2.3.2', '2', 'Non-renewable element resources from air', 'resource_withdrawal'],
  ['2.3.3', '2', 'Non-renewable energy resources from air', 'resource_withdrawal'],
  ['2.3.4', '2', 'Renewable element resources from air', 'resource_withdrawal'],
  ['2.3.5', '2', 'Renewable energy resources from air', 'resource_withdrawal'],
  ['2.3.6', '2', 'Renewable material resources from air', 'resource_withdrawal'],
  ['2.3.7', '2', 'Renewable resources from air, unspecified', 'resource_withdrawal'],
  ['2.3.8', '2', 'Non-renewable resources from air, unspecified', 'resource_withdrawal'],
  ['2.4', '1', 'Resources from biosphere', 'resource_withdrawal'],
  ['2.4.1', '2', 'Renewable element resources from biosphere', 'resource_withdrawal'],
  ['2.4.2', '2', 'Renewable energy resources from biosphere', 'resource_withdrawal'],
  ['2.4.3', '2', 'Renewable material resources from biosphere', 'resource_withdrawal'],
  ['2.4.4', '2', 'Renewable genetic resources from biosphere', 'resource_withdrawal'],
  ['2.4.5', '2', 'Renewable resources from biosphere, unspecified', 'resource_withdrawal'],
  ['3', '0', 'Land use', 'unresolved'],
  ['3.1', '1', 'Land occupation', 'unresolved'],
  ['3.2', '1', 'Land transformation', 'unresolved'],
  ['4', '0', 'Other elementary flows', 'unresolved'],
];

export const CANONICAL_ELEMENTARY_CATEGORIES: Readonly<
  Record<string, CanonicalElementaryCategoryRule>
> = Object.freeze(
  Object.fromEntries(
    CATEGORY_TUPLES.map(([catId, level, label, role]) => [
      catId,
      Object.freeze({
        level,
        label,
        role,
        expectedDirection:
          role === 'emission' ? 'Output' : role === 'resource_withdrawal' ? 'Input' : null,
      }),
    ]),
  ),
);

const STRICT_NUMERIC_PATTERN = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/u;

function asArray<T>(value: T | readonly T[] | undefined): T[] {
  if (value === undefined) return [];
  return Array.isArray(value) ? [...value] : [value as T];
}

function trimmedString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function exactString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  return value.length > 0 && value === value.trim() ? value : null;
}

function parseStrictFiniteNumber(raw: unknown): number | null {
  if (typeof raw === 'number') {
    return Number.isFinite(raw) ? raw : null;
  }
  if (typeof raw === 'string') {
    const cleaned = raw.replaceAll(',', '');
    if (STRICT_NUMERIC_PATTERN.test(cleaned)) {
      const candidate = Number(cleaned);
      if (Number.isFinite(candidate)) return candidate;
    }
  }
  return null;
}

function parseTidasPerc(raw: unknown): number | null {
  if (typeof raw === 'string') {
    const token = raw.trim();
    if (!token || token.includes('%') || !STRICT_NUMERIC_PATTERN.test(token)) return null;
    const numeric = Number(token);
    if (!Number.isFinite(numeric) || numeric < 0 || numeric > 100) return null;
    return numeric / 100;
  }
  if (typeof raw === 'number') {
    if (!Number.isFinite(raw) || raw < 0 || raw > 100) return null;
    return raw / 100;
  }
  return null;
}

function parseLegacyPerc(raw: unknown): number | null {
  if (typeof raw === 'string') {
    const token = raw.trim();
    const stripped = token.endsWith('%') ? token.slice(0, -1).trim() : token;
    return parseTidasPerc(stripped);
  }
  return parseTidasPerc(raw);
}

function parseLegacyTargetlessFullFraction(raw: unknown): number | null {
  if (typeof raw === 'string' && raw.trim() === '100%') return 1;
  const fraction = parseTidasPerc(raw);
  return fraction === 1 ? 1 : null;
}

export function parseWorkerExchangeDirection(value: unknown): ExchangeDirection | null {
  const label = trimmedString(value);
  if (label === 'Input' || label === 'Output') return label;
  return null;
}

export type AllocationTargetFlowType =
  'Product flow' | 'Waste flow' | 'Elementary flow' | 'unresolved';

export type ProcessAllocationContext = {
  referenceInternalId: string | null;
  referenceExchangeCount: number;
  validExchangeInternalIds: ReadonlySet<string>;
  duplicateExchangeInternalIds: ReadonlySet<string>;
  exchangeDirectionsById: ReadonlyMap<string, ExchangeDirection | null>;
  exchangeFlowTypesById: ReadonlyMap<string, AllocationTargetFlowType>;
  hasTargetedAllocations: boolean;
  hasLegacyTargetlessAllocations: boolean;
  hasMalformedAllocation: boolean;
  legacyOutputMode: 'none' | 'valid' | 'invalid';
  legacyOutputFraction: number;
};

export function exchangeInternalIdToken(exchange: JsonObject): string | null {
  return exactString(exchange['@dataSetInternalID']);
}

export function buildProcessAllocationContext(
  rawExchanges: readonly unknown[],
  referenceInternalId: string | null,
  resolveFlowType?: (flowId: string, flowVersion: string) => AllocationTargetFlowType,
): ProcessAllocationContext {
  const idCounts = new Map<string, number>();
  const exchangeDirectionsById = new Map<string, ExchangeDirection | null>();
  const exchangeFlowTypesById = new Map<string, AllocationTargetFlowType>();
  let referenceExchangeCount = 0;
  let hasTargetedAllocations = false;
  let hasLegacyTargetlessAllocations = false;
  let hasMalformedAllocation = false;
  const legacyEntries: Array<{
    internalId: string | null;
    direction: ExchangeDirection | null;
    rawFraction: unknown;
  }> = [];

  for (const item of rawExchanges) {
    if (!isRecord(item)) continue;
    const id = exchangeInternalIdToken(item);
    const direction = parseWorkerExchangeDirection(item.exchangeDirection);
    if (id) {
      idCounts.set(id, (idCounts.get(id) ?? 0) + 1);
      exchangeDirectionsById.set(id, direction);
      if (resolveFlowType) {
        const ref = isRecord(item.referenceToFlowDataSet) ? item.referenceToFlowDataSet : {};
        const flowId = exactString(ref['@refObjectId']);
        const flowVersion = exactString(ref['@version']);
        const refType = exactString(ref['@type']);
        exchangeFlowTypesById.set(
          id,
          flowId && flowVersion && refType === 'flow data set'
            ? resolveFlowType(flowId, flowVersion)
            : 'unresolved',
        );
      }
      if (referenceInternalId !== null && id === referenceInternalId) {
        referenceExchangeCount += 1;
      }
    }
    if (item.allocations !== undefined) {
      if (!isRecord(item.allocations) || !Object.hasOwn(item.allocations, 'allocation')) {
        hasMalformedAllocation = true;
      } else {
        const alloc = item.allocations.allocation;
        if (isRecord(alloc) && Object.keys(alloc).length === 0) continue;
        const entries = Array.isArray(alloc) ? alloc : isRecord(alloc) ? [alloc] : null;
        if (!entries || entries.length === 0) {
          hasMalformedAllocation = true;
        } else if (
          entries.length === 1 &&
          isRecord(entries[0]) &&
          !Object.hasOwn(entries[0], '@internalReferenceToCoProduct')
        ) {
          hasLegacyTargetlessAllocations = true;
          legacyEntries.push({
            internalId: id,
            direction,
            rawFraction: entries[0]['@allocatedFraction'],
          });
        } else {
          hasTargetedAllocations = true;
        }
      }
    }
  }

  const validExchangeInternalIds = new Set<string>();
  const duplicateExchangeInternalIds = new Set<string>();
  for (const [id, count] of idCounts) {
    if (count > 1) {
      duplicateExchangeInternalIds.add(id);
    } else {
      validExchangeInternalIds.add(id);
    }
  }

  // Worker `tidas_process_semantics.rs:145-171`: process-wide legacy output shares.
  let legacyOutputMode: ProcessAllocationContext['legacyOutputMode'] = 'none';
  let legacyOutputFraction = 1;
  if (legacyEntries.some((entry) => entry.direction === 'Output')) {
    const allOutputs = legacyEntries.every((entry) => entry.direction === 'Output');
    const allHaveUniqueId = legacyEntries.every(
      (entry) => entry.internalId !== null && validExchangeInternalIds.has(entry.internalId),
    );
    const parsedFractions = legacyEntries.map((entry) => parseLegacyPerc(entry.rawFraction));
    const allValidFractions = parsedFractions.every((fraction) => fraction !== null);
    if (
      !allOutputs ||
      !allHaveUniqueId ||
      !allValidFractions ||
      hasTargetedAllocations ||
      hasMalformedAllocation
    ) {
      legacyOutputMode = 'invalid';
    } else {
      const sum = parsedFractions.reduce((acc, value) => acc + value!, 0);
      if (Math.abs(sum - 1) > ALLOCATION_SUM_TOLERANCE) {
        legacyOutputMode = 'invalid';
      } else {
        legacyOutputMode = 'valid';
        const refEntryIndex = legacyEntries.findIndex(
          (entry) => referenceInternalId !== null && entry.internalId === referenceInternalId,
        );
        legacyOutputFraction = refEntryIndex >= 0 ? parsedFractions[refEntryIndex]! : 1;
      }
    }
  }

  return {
    referenceInternalId,
    referenceExchangeCount,
    validExchangeInternalIds,
    duplicateExchangeInternalIds,
    exchangeDirectionsById,
    exchangeFlowTypesById,
    hasTargetedAllocations,
    hasLegacyTargetlessAllocations,
    hasMalformedAllocation,
    legacyOutputMode,
    legacyOutputFraction,
  };
}

export type WorkerCalculationAmount =
  | {
      status: 'exact_zero';
      value: number;
      attributedValue: 0;
      allocationZero: boolean;
      isNegative: boolean;
      raw: unknown;
    }
  | {
      status: 'finite_nonzero';
      value: number;
      attributedValue: number;
      allocationZero: false;
      isNegative: boolean;
      raw: unknown;
    }
  | {
      status: 'invalid';
      value: null;
      attributedValue: null;
      allocationZero: false;
      isNegative: false;
      raw: unknown;
    };

/**
 * Evaluates exchange allocation relative to the Process quantitative reference with parity to
 * Worker `tidas_process_semantics` (`tidas-reference-allocation-v5`) and `snapshot_builder`.
 */
function resolveExplicitAllocationFactor(
  exchange: JsonObject,
  context: ProcessAllocationContext | null,
): number | null | 'invalid' {
  const internalId = exchangeInternalIdToken(exchange);
  const isReferenceExchange =
    context !== null &&
    context.referenceInternalId !== null &&
    context.referenceExchangeCount === 1 &&
    internalId === context.referenceInternalId;

  if (context && context.legacyOutputMode === 'invalid') {
    return 'invalid';
  }
  if (context && context.legacyOutputMode === 'valid') {
    return isReferenceExchange ? 1 : context.legacyOutputFraction;
  }

  const allocations = exchange.allocations;
  if (allocations === undefined) return null;
  if (!isRecord(allocations) || !Object.hasOwn(allocations, 'allocation')) return 'invalid';
  const rawAllocation = allocations.allocation;
  if (isRecord(rawAllocation) && Object.keys(rawAllocation).length === 0) {
    return null;
  }
  const entries = Array.isArray(rawAllocation)
    ? rawAllocation
    : isRecord(rawAllocation)
      ? [rawAllocation]
      : null;
  if (!entries || entries.length === 0) return 'invalid';
  if (
    !context ||
    !context.referenceInternalId ||
    context.referenceExchangeCount !== 1 ||
    !context.validExchangeInternalIds.has(context.referenceInternalId)
  ) {
    return 'invalid';
  }
  if (context.hasTargetedAllocations && context.hasLegacyTargetlessAllocations) {
    return 'invalid';
  }
  if (
    entries.length === 1 &&
    isRecord(entries[0]) &&
    !Object.hasOwn(entries[0], '@internalReferenceToCoProduct')
  ) {
    const legacyFraction = parseLegacyTargetlessFullFraction(entries[0]['@allocatedFraction']);
    return legacyFraction ?? 'invalid';
  }

  const seenTargets = new Set<string>();
  let matchedFraction: number | null = null;
  let fractionSum = 0;
  for (const entry of entries) {
    if (!isRecord(entry)) return 'invalid';
    const targetRef = exactString(entry['@internalReferenceToCoProduct']);
    if (
      !targetRef ||
      !context.validExchangeInternalIds.has(targetRef) ||
      context.exchangeDirectionsById.get(targetRef) === null ||
      seenTargets.has(targetRef)
    ) {
      return 'invalid';
    }
    // Worker `snapshot_builder.rs:5060-5085`: allocation targets must resolve to Product or Waste Flow.
    const targetFlowType = context.exchangeFlowTypesById.get(targetRef);
    if (targetFlowType !== 'Product flow' && targetFlowType !== 'Waste flow') {
      return 'invalid';
    }
    seenTargets.add(targetRef);
    const fraction = parseTidasPerc(entry['@allocatedFraction']);
    if (fraction === null) return 'invalid';
    fractionSum += fraction;
    if (targetRef === context.referenceInternalId) {
      matchedFraction = fraction;
    }
  }
  if (Math.abs(fractionSum - 1) > ALLOCATION_SUM_TOLERANCE) {
    return 'invalid';
  }
  // Worker `snapshot_builder.rs:5188-5196`: reference exchange retains factor 1.0 even when allocation targets another co-product.
  if (isReferenceExchange) return 1;
  return matchedFraction ?? 0;
}

export function parseWorkerCalculationAmount(
  exchange: JsonObject,
  allocationContext: ProcessAllocationContext | null = null,
): WorkerCalculationAmount {
  const raw = Object.hasOwn(exchange, 'resultingAmount')
    ? exchange.resultingAmount
    : Object.hasOwn(exchange, 'meanAmount')
      ? exchange.meanAmount
      : Object.hasOwn(exchange, 'meanValue')
        ? exchange.meanValue
        : undefined;
  const parsed = parseStrictFiniteNumber(raw);
  if (parsed === null) {
    return {
      status: 'invalid',
      value: null,
      attributedValue: null,
      allocationZero: false,
      isNegative: false,
      raw,
    };
  }
  const factor = resolveExplicitAllocationFactor(exchange, allocationContext);
  if (factor === 'invalid') {
    return {
      status: 'invalid',
      value: null,
      attributedValue: null,
      allocationZero: false,
      isNegative: false,
      raw,
    };
  }
  if (parsed === 0) {
    return {
      status: 'exact_zero',
      value: 0,
      attributedValue: 0,
      allocationZero: false,
      isNegative: false,
      raw,
    };
  }
  const attributed = factor === null ? parsed : parsed * factor;
  if (attributed === 0) {
    return {
      status: 'exact_zero',
      value: parsed,
      attributedValue: 0,
      allocationZero: true,
      isNegative: parsed < 0,
      raw,
    };
  }
  return {
    status: 'finite_nonzero',
    value: parsed,
    attributedValue: attributed,
    allocationZero: false,
    isNegative: attributed < 0,
    raw,
  };
}

export type CanonicalCategoryNode = {
  level: string;
  catId: string;
  label: string;
};

export type CanonicalFlowClassification =
  | {
      status: 'non_elementary';
      flowType: 'Product flow' | 'Waste flow';
      canonicalRole: null;
      expectedDirection: null;
      compartmentCatId: null;
      categoryPath: [];
    }
  | {
      status: 'mapped';
      flowType: 'Elementary flow';
      canonicalRole: 'emission' | 'resource_withdrawal';
      expectedDirection: ExchangeDirection;
      rootCatId: string;
      compartmentCatId: string;
      leafCatId: string;
      categoryPath: CanonicalCategoryNode[];
    }
  | {
      status: 'unresolved';
      flowType: string | null;
      canonicalRole: null;
      expectedDirection: null;
      compartmentCatId: null;
      categoryPath: CanonicalCategoryNode[];
      unresolvedReason: string;
    };

function evaluateSingleCategorization(entry: unknown):
  | {
      ok: true;
      role: CanonicalElementaryRole;
      expectedDirection: ExchangeDirection | null;
      rootCatId: string;
      compartmentCatId: string | null;
      leafCatId: string;
      categoryPath: CanonicalCategoryNode[];
    }
  | { ok: false; reason: string; categoryPath: CanonicalCategoryNode[] } {
  if (!isRecord(entry)) {
    return { ok: false, reason: 'elementary_classification_malformed', categoryPath: [] };
  }
  const categories = asArray(entry['common:category']);
  if (categories.length === 0) {
    return { ok: false, reason: 'elementary_classification_missing', categoryPath: [] };
  }
  const pathNodes: CanonicalCategoryNode[] = [];
  let leafRule: CanonicalElementaryCategoryRule | null = null;
  let prevCatId: string | null = null;
  for (const [index, node] of categories.entries()) {
    if (!isRecord(node)) {
      return { ok: false, reason: 'elementary_classification_malformed', categoryPath: pathNodes };
    }
    const catId = exactString(node['@catId']);
    const level = exactString(node['@level']);
    if (!catId || !level) {
      return { ok: false, reason: 'elementary_classification_malformed', categoryPath: pathNodes };
    }
    const rule = CANONICAL_ELEMENTARY_CATEGORIES[catId];
    if (!rule) {
      return { ok: false, reason: 'elementary_category_unrecognized', categoryPath: pathNodes };
    }
    if (level !== String(index) || level !== rule.level) {
      return {
        ok: false,
        reason: 'elementary_classification_level_invalid',
        categoryPath: pathNodes,
      };
    }
    if (node['#text'] !== undefined) {
      const textValue = trimmedString(node['#text']);
      if (textValue !== rule.label) {
        return {
          ok: false,
          reason: 'elementary_classification_text_mismatch',
          categoryPath: pathNodes,
        };
      }
    }
    if (prevCatId !== null && !catId.startsWith(`${prevCatId}.`)) {
      return {
        ok: false,
        reason: 'elementary_classification_hierarchy_invalid',
        categoryPath: pathNodes,
      };
    }
    pathNodes.push({ level: rule.level, catId, label: rule.label });
    leafRule = rule;
    prevCatId = catId;
  }
  const resolvedLeaf = leafRule!;
  return {
    ok: true,
    role: resolvedLeaf.role,
    expectedDirection: resolvedLeaf.expectedDirection,
    rootCatId: pathNodes[0]!.catId,
    compartmentCatId: pathNodes[1]?.catId ?? null,
    leafCatId: pathNodes[pathNodes.length - 1]!.catId,
    categoryPath: pathNodes,
  };
}

function areCategoryLeavesCompatible(left: string, right: string): boolean {
  return left === right || left.startsWith(`${right}.`) || right.startsWith(`${left}.`);
}

export function resolveCanonicalElementaryClassification(
  flowDocument: JsonObject,
): CanonicalFlowClassification {
  const root = isRecord(flowDocument.flowDataSet) ? flowDocument.flowDataSet : {};
  const modelling = isRecord(root.modellingAndValidation) ? root.modellingAndValidation : {};
  const lciMethod = isRecord(modelling.LCIMethod) ? modelling.LCIMethod : {};
  const rawType = exactString(lciMethod.typeOfDataSet);
  if (rawType === 'Product flow' || rawType === 'Waste flow') {
    return {
      status: 'non_elementary',
      flowType: rawType,
      canonicalRole: null,
      expectedDirection: null,
      compartmentCatId: null,
      categoryPath: [],
    };
  }
  if (rawType !== 'Elementary flow') {
    return {
      status: 'unresolved',
      flowType: rawType,
      canonicalRole: null,
      expectedDirection: null,
      compartmentCatId: null,
      categoryPath: [],
      unresolvedReason: 'flow_type_unrecognized',
    };
  }

  const flowInfo = isRecord(root.flowInformation) ? root.flowInformation : {};
  const dataSetInfo = isRecord(flowInfo.dataSetInformation) ? flowInfo.dataSetInformation : {};
  const classInfo = isRecord(dataSetInfo.classificationInformation)
    ? dataSetInfo.classificationInformation
    : {};
  const categorizations = asArray(classInfo['common:elementaryFlowCategorization']);
  if (categorizations.length === 0) {
    return {
      status: 'unresolved',
      flowType: 'Elementary flow',
      canonicalRole: null,
      expectedDirection: null,
      compartmentCatId: null,
      categoryPath: [],
      unresolvedReason: 'elementary_classification_missing',
    };
  }

  const valid: Array<Extract<ReturnType<typeof evaluateSingleCategorization>, { ok: true }>> = [];
  for (const entry of categorizations) {
    const item = evaluateSingleCategorization(entry);
    if (!item.ok) {
      return {
        status: 'unresolved',
        flowType: 'Elementary flow',
        canonicalRole: null,
        expectedDirection: null,
        compartmentCatId: null,
        categoryPath: item.categoryPath,
        unresolvedReason: item.reason,
      };
    }
    valid.push(item);
  }

  for (let i = 0; i < valid.length; i += 1) {
    for (let j = i + 1; j < valid.length; j += 1) {
      if (!areCategoryLeavesCompatible(valid[i]!.leafCatId, valid[j]!.leafCatId)) {
        return {
          status: 'unresolved',
          flowType: 'Elementary flow',
          canonicalRole: null,
          expectedDirection: null,
          compartmentCatId: null,
          categoryPath: valid[0]!.categoryPath,
          unresolvedReason: 'elementary_classification_conflicting',
        };
      }
    }
  }
  const primary = [...valid].sort(
    (left, right) => right.categoryPath.length - left.categoryPath.length,
  )[0]!;
  if (primary.role === 'unresolved' || primary.expectedDirection === null) {
    return {
      status: 'unresolved',
      flowType: 'Elementary flow',
      canonicalRole: null,
      expectedDirection: null,
      compartmentCatId: null,
      categoryPath: primary.categoryPath,
      unresolvedReason: 'canonical_category_direction_unmapped',
    };
  }
  if (!primary.compartmentCatId) {
    return {
      status: 'unresolved',
      flowType: 'Elementary flow',
      canonicalRole: null,
      expectedDirection: null,
      compartmentCatId: null,
      categoryPath: primary.categoryPath,
      unresolvedReason: 'elementary_classification_incomplete_compartment',
    };
  }
  return {
    status: 'mapped',
    flowType: 'Elementary flow',
    canonicalRole: primary.role,
    expectedDirection: primary.expectedDirection,
    rootCatId: primary.rootCatId,
    compartmentCatId: primary.compartmentCatId,
    leafCatId: primary.leafCatId,
    categoryPath: primary.categoryPath,
  };
}

export type FlowReferencePropertyResolution =
  | {
      status: 'resolved';
      flowPropertyId: string;
      flowPropertyVersion: string;
      unitGroupId: string;
      unitGroupVersion: string;
      referenceUnit: string;
    }
  | {
      status: 'unresolved';
      reason: string;
      flowPropertyId: string | null;
      flowPropertyVersion: string | null;
      unitGroupId: string | null;
      unitGroupVersion: string | null;
      referenceUnit: null;
    };

export function identityKey(id: string, version: string): string {
  return `${id.toLowerCase()}@${version}`;
}

function exactTypedReference(
  ref: unknown,
  expectedType: 'flow property data set' | 'unit group data set',
): { id: string; version: string } | null {
  if (!isRecord(ref)) return null;
  if (exactString(ref['@type']) !== expectedType) return null;
  const id = exactString(ref['@refObjectId']);
  const version = exactString(ref['@version']);
  if (!id || !version) return null;
  if (!CANONICAL_UUID_PATTERN.test(id) || !CANONICAL_VERSION_PATTERN.test(version)) return null;
  return { id, version };
}

export function resolveFlowReferencePropertyUnit(
  flowDocument: JsonObject,
  flowPropertiesByKey: ReadonlyMap<string, JsonObject>,
  unitGroupsByKey: ReadonlyMap<string, JsonObject>,
  conflictingFlowPropertyKeys: ReadonlySet<string> = new Set(),
  conflictingUnitGroupKeys: ReadonlySet<string> = new Set(),
): FlowReferencePropertyResolution {
  if (collectFlowReferencePropertyIssues(flowDocument).length > 0) {
    return {
      status: 'unresolved',
      reason: 'flow_reference_property_invalid',
      flowPropertyId: null,
      flowPropertyVersion: null,
      unitGroupId: null,
      unitGroupVersion: null,
      referenceUnit: null,
    };
  }
  const root = flowDocument.flowDataSet as JsonObject;
  const flowInfo = root.flowInformation as JsonObject;
  const qr = flowInfo.quantitativeReference as JsonObject;
  const refInternalId = qr.referenceToReferenceFlowProperty as string;
  const flowPropsContainer = root.flowProperties as JsonObject;
  const flowProps = asArray(flowPropsContainer.flowProperty) as JsonObject[];
  const refProp = flowProps.find((entry) => entry['@dataSetInternalID'] === refInternalId)!;
  const fpRef = exactTypedReference(
    refProp.referenceToFlowPropertyDataSet,
    'flow property data set',
  );
  if (!fpRef) {
    return {
      status: 'unresolved',
      reason: 'flow_reference_property_ref_invalid',
      flowPropertyId: null,
      flowPropertyVersion: null,
      unitGroupId: null,
      unitGroupVersion: null,
      referenceUnit: null,
    };
  }
  const fpKey = identityKey(fpRef.id, fpRef.version);
  if (conflictingFlowPropertyKeys.has(fpKey)) {
    return {
      status: 'unresolved',
      reason: 'flow_property_evidence_conflict',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: null,
      unitGroupVersion: null,
      referenceUnit: null,
    };
  }
  const flowPropertyDoc = flowPropertiesByKey.get(fpKey);
  if (!flowPropertyDoc) {
    return {
      status: 'unresolved',
      reason: 'flow_property_document_missing',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: null,
      unitGroupVersion: null,
      referenceUnit: null,
    };
  }
  const fpRoot = isRecord(flowPropertyDoc.flowPropertyDataSet)
    ? flowPropertyDoc.flowPropertyDataSet
    : {};
  const fpInfo = isRecord(fpRoot.flowPropertiesInformation) ? fpRoot.flowPropertiesInformation : {};
  const fpQr = isRecord(fpInfo.quantitativeReference) ? fpInfo.quantitativeReference : {};
  const ugRef = exactTypedReference(fpQr.referenceToReferenceUnitGroup, 'unit group data set');
  if (!ugRef) {
    return {
      status: 'unresolved',
      reason: 'flow_property_unit_group_ref_invalid',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: null,
      unitGroupVersion: null,
      referenceUnit: null,
    };
  }
  const ugKey = identityKey(ugRef.id, ugRef.version);
  if (conflictingUnitGroupKeys.has(ugKey)) {
    return {
      status: 'unresolved',
      reason: 'unit_group_evidence_conflict',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: ugRef.id,
      unitGroupVersion: ugRef.version,
      referenceUnit: null,
    };
  }
  const unitGroupDoc = unitGroupsByKey.get(ugKey);
  if (!unitGroupDoc) {
    return {
      status: 'unresolved',
      reason: 'unit_group_document_missing',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: ugRef.id,
      unitGroupVersion: ugRef.version,
      referenceUnit: null,
    };
  }
  if (collectUnitGroupContentIssues(unitGroupDoc).length > 0) {
    return {
      status: 'unresolved',
      reason: 'unit_group_content_invalid',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: ugRef.id,
      unitGroupVersion: ugRef.version,
      referenceUnit: null,
    };
  }
  const ugRoot = unitGroupDoc.unitGroupDataSet as JsonObject;
  const ugInfo = ugRoot.unitGroupInformation as JsonObject;
  const ugQr = ugInfo.quantitativeReference as JsonObject;
  const refUnitId = ugQr.referenceToReferenceUnit as string;
  const unitsContainer = ugRoot.units as JsonObject;
  const units = asArray(unitsContainer.unit) as JsonObject[];
  const refUnit = units.find((entry) => entry['@dataSetInternalID'] === refUnitId)!;
  const unitName = trimmedString(refUnit.name);
  if (
    units.some((entry) => flowPropertyFactor(entry.meanValue) === 'invalid') ||
    flowPropertyFactor(refUnit.meanValue) !== 'one' ||
    !unitName
  ) {
    return {
      status: 'unresolved',
      reason: 'unit_group_reference_unit_invalid',
      flowPropertyId: fpRef.id,
      flowPropertyVersion: fpRef.version,
      unitGroupId: ugRef.id,
      unitGroupVersion: ugRef.version,
      referenceUnit: null,
    };
  }
  return {
    status: 'resolved',
    flowPropertyId: fpRef.id,
    flowPropertyVersion: fpRef.version,
    unitGroupId: ugRef.id,
    unitGroupVersion: ugRef.version,
    referenceUnit: unitName,
  };
}
