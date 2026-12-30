import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { CliError } from '../../shared/errors.js';

export type JsonRecord = Record<string, unknown>;

export const UNRESOLVED_FLOW_TYPE = 'Unresolved';

export type IndexedExchange = {
  internalId: string;
  flowId: string;
  flowVersion: string;
  flowName: string;
  flowType: string;
  direction: string;
  meanAmount: number | null;
  resultingAmount: number | null;
  unitName: string;
  flowPropertyId: string;
  flowPropertyVersion: string;
  unitGroupId: string;
  unitGroupVersion: string;
  unitInternalId: string;
  location: string;
  isReference: boolean;
};

export type IndexedProcess = {
  processId: string;
  version: string;
  name: string;
  nameZh: string;
  location: string;
  referenceYear: number | null;
  referenceFlowId: string;
  referenceFlowVersion: string;
  referenceFlowName: string;
  referenceDirection: string;
  referenceAmount: number | null;
  referenceUnit: string;
  referenceFlowPropertyId: string;
  referenceFlowPropertyVersion: string;
  referenceUnitGroupId: string;
  referenceUnitGroupVersion: string;
  referenceUnitInternalId: string;
  typeOfDataset: string;
  classification: string;
  generalComment: string;
  exchanges: IndexedExchange[];
};

export type FlowUnitContext = {
  flowType: string;
  flowPropertyId: string;
  flowPropertyVersion: string;
  unitGroupId: string;
  unitGroupVersion: string;
  unitInternalId: string;
  unitName: string;
};

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function toList(value: unknown): unknown[] {
  if (value === undefined || value === null) return [];
  return Array.isArray(value) ? value : [value];
}

function field(value: unknown, ...keys: string[]): unknown {
  let cursor: unknown = value;
  for (const key of keys) {
    if (!isRecord(cursor)) return undefined;
    cursor = cursor[key];
  }
  return cursor;
}

function trimString(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}

export function parseFiniteNumber(value: unknown): number | null {
  if (typeof value === 'number') return Number.isFinite(value) ? value : null;
  if (typeof value === 'string' && value.trim()) {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function extractLocalized(value: unknown): { en: string; zh: string } {
  let fallback = '';
  let en = '';
  let zh = '';
  for (const item of toList(value)) {
    if (typeof item === 'string') {
      const text = item.trim();
      if (text && !fallback) fallback = text;
      continue;
    }
    if (!isRecord(item)) continue;
    const text = trimString(item['#text']);
    if (!text) continue;
    if (!fallback) fallback = text;
    const lang = trimString(item['@xml:lang']).toLowerCase();
    if (lang.startsWith('en') && !en) en = text;
    if (lang.startsWith('zh') && !zh) zh = text;
  }
  return { en: en || fallback, zh };
}

function readJsonDir(directory: string): JsonRecord[] {
  if (!existsSync(directory)) return [];
  const entries = readdirSync(directory)
    .filter((entry) => entry.endsWith('.json'))
    .sort((a, b) => a.localeCompare(b));
  return entries.map((entry) => {
    const fullPath = path.join(directory, entry);
    let parsed: unknown;
    try {
      parsed = JSON.parse(readFileSync(fullPath, 'utf8'));
    } catch {
      throw new CliError(`Invalid JSON file in TIDAS directory: ${entry}`, {
        code: 'LIBRARY_PROCESS_INVALID',
        exitCode: 2,
      });
    }
    if (!isRecord(parsed)) {
      throw new CliError(`Expected JSON object in TIDAS file: ${entry}`, {
        code: 'LIBRARY_PROCESS_INVALID',
        exitCode: 2,
      });
    }
    return parsed;
  });
}

export function extractFlowPropertyUnitGroupRef(
  document: JsonRecord,
): { id: string; version: string } | null {
  const ref = field(
    document.flowPropertyDataSet,
    'flowPropertiesInformation',
    'quantitativeReference',
    'referenceToReferenceUnitGroup',
  );
  const id = trimString(field(ref, '@refObjectId'));
  const version = trimString(field(ref, '@version'));
  return id && version ? { id, version } : null;
}

export function buildTidasFlowContext(documents: {
  flows: readonly JsonRecord[];
  flowProperties: readonly JsonRecord[];
  unitGroups: readonly JsonRecord[];
}): Map<string, FlowUnitContext> {
  const unitGroups = new Map<string, { internalId: string; name: string }>();
  for (const doc of documents.unitGroups) {
    const root = doc.unitGroupDataSet;
    const id = trimString(field(root, 'unitGroupInformation', 'dataSetInformation', 'common:UUID'));
    const version = trimString(
      field(root, 'administrativeInformation', 'publicationAndOwnership', 'common:dataSetVersion'),
    );
    const refId = String(
      field(root, 'unitGroupInformation', 'quantitativeReference', 'referenceToReferenceUnit') ??
        '',
    );
    const match = toList(field(root, 'units', 'unit')).find(
      (unit) => isRecord(unit) && String(unit['@dataSetInternalID']) === refId,
    );
    const name = isRecord(match) ? trimString(match.name) : '';
    if (id && version && name) {
      unitGroups.set(`${id}@${version}`, { internalId: refId, name });
    }
  }

  const flowProperties = new Map<string, { unitGroupId: string; unitGroupVersion: string }>();
  for (const doc of documents.flowProperties) {
    const root = doc.flowPropertyDataSet;
    const id = trimString(
      field(root, 'flowPropertiesInformation', 'dataSetInformation', 'common:UUID'),
    );
    const version = trimString(
      field(root, 'administrativeInformation', 'publicationAndOwnership', 'common:dataSetVersion'),
    );
    const unitGroupRef = extractFlowPropertyUnitGroupRef(doc);
    if (id && version && unitGroupRef) {
      flowProperties.set(`${id}@${version}`, {
        unitGroupId: unitGroupRef.id,
        unitGroupVersion: unitGroupRef.version,
      });
    }
  }

  const flows = new Map<string, FlowUnitContext>();
  for (const doc of documents.flows) {
    const root = doc.flowDataSet;
    const id = trimString(field(root, 'flowInformation', 'dataSetInformation', 'common:UUID'));
    const version = trimString(
      field(root, 'administrativeInformation', 'publicationAndOwnership', 'common:dataSetVersion'),
    );
    if (!id || !version) continue;
    const flowType =
      trimString(field(root, 'modellingAndValidation', 'LCIMethod', 'typeOfDataSet')) ||
      UNRESOLVED_FLOW_TYPE;
    const refFpInternalId = String(
      field(root, 'flowInformation', 'quantitativeReference', 'referenceToReferenceFlowProperty') ??
        '',
    );
    const fpEntry = toList(field(root, 'flowProperties', 'flowProperty')).find(
      (entry) => isRecord(entry) && String(entry['@dataSetInternalID']) === refFpInternalId,
    );
    const fpRef = field(fpEntry, 'referenceToFlowPropertyDataSet');
    const flowPropertyId = trimString(field(fpRef, '@refObjectId'));
    const flowPropertyVersion = trimString(field(fpRef, '@version'));
    const fpInfo = flowProperties.get(`${flowPropertyId}@${flowPropertyVersion}`);
    const unitGroupId = fpInfo?.unitGroupId ?? '';
    const unitGroupVersion = fpInfo?.unitGroupVersion ?? '';
    const unitInfo = unitGroups.get(`${unitGroupId}@${unitGroupVersion}`);
    flows.set(`${id}@${version}`, {
      flowType,
      flowPropertyId,
      flowPropertyVersion,
      unitGroupId,
      unitGroupVersion,
      unitInternalId: unitInfo?.internalId ?? '0',
      unitName: unitInfo?.name ?? '',
    });
  }
  return flows;
}

export function loadTidasFlowContext(tidasDir: string): Map<string, FlowUnitContext> {
  return buildTidasFlowContext({
    unitGroups: readJsonDir(path.join(tidasDir, 'unitgroups')),
    flowProperties: readJsonDir(path.join(tidasDir, 'flowproperties')),
    flows: readJsonDir(path.join(tidasDir, 'flows')),
  });
}

export function parseTidasProcessDocument(
  document: JsonRecord,
  flowContext?: ReadonlyMap<string, FlowUnitContext>,
): IndexedProcess {
  const root = document.processDataSet;
  if (!isRecord(root)) {
    throw new CliError('Document is missing canonical processDataSet.', {
      code: 'LIBRARY_PROCESS_INVALID',
      exitCode: 2,
    });
  }
  const info = field(root, 'processInformation');
  const dataInfo = field(info, 'dataSetInformation');
  const processId = trimString(field(dataInfo, 'common:UUID'));
  const version = trimString(
    field(root, 'administrativeInformation', 'publicationAndOwnership', 'common:dataSetVersion'),
  );
  if (!processId || !version) {
    throw new CliError('Process dataset is missing UUID or version.', {
      code: 'LIBRARY_PROCESS_INVALID',
      exitCode: 2,
    });
  }

  const nameParts = ['baseName', 'treatmentStandardsRoutes', 'mixAndLocationTypes'].map((part) =>
    extractLocalized(field(dataInfo, 'name', part)),
  );
  const name = nameParts
    .map((part) => part.en)
    .filter(Boolean)
    .join('; ');
  const nameZh = nameParts
    .map((part) => part.zh)
    .filter(Boolean)
    .join('；');
  const functionalUnitText = extractLocalized(
    field(dataInfo, 'name', 'functionalUnitFlowProperties'),
  ).en;
  const location = trimString(
    field(info, 'geography', 'locationOfOperationSupplyOrProduction', '@location'),
  );
  const referenceYear = parseFiniteNumber(field(info, 'time', 'common:referenceYear'));
  const typeOfDataset = trimString(
    field(root, 'modellingAndValidation', 'LCIMethodAndAllocation', 'typeOfDataSet'),
  );
  const classes = toList(
    field(dataInfo, 'classificationInformation', 'common:classification', 'common:class'),
  )
    .map((item) => (isRecord(item) ? trimString(item['#text']) : ''))
    .filter(Boolean);
  const classification = classes.at(-1) ?? '';
  const generalComment = extractLocalized(field(dataInfo, 'common:generalComment')).en;

  const refFlowInternalIds = new Set(
    toList(field(info, 'quantitativeReference', 'referenceToReferenceFlow')).map((value) =>
      String(value),
    ),
  );
  const exchanges: IndexedExchange[] = [];
  for (const raw of toList(field(root, 'exchanges', 'exchange'))) {
    if (!isRecord(raw)) continue;
    const internalId = String(raw['@dataSetInternalID'] ?? '');
    const flowRef = field(raw, 'referenceToFlowDataSet');
    const flowId = trimString(field(flowRef, '@refObjectId'));
    const flowVersion = trimString(field(flowRef, '@version'));
    const flowName = extractLocalized(field(flowRef, 'common:shortDescription')).en;
    const direction = trimString(raw.exchangeDirection);
    const meanAmount = parseFiniteNumber(raw.meanAmount);
    const resultingAmount = parseFiniteNumber(raw.resultingAmount);
    const isReference = refFlowInternalIds.has(internalId) || raw.quantitativeReference === true;
    const resolved = flowContext?.get(`${flowId}@${flowVersion}`);
    exchanges.push({
      internalId,
      flowId,
      flowVersion,
      flowName,
      flowType: resolved?.flowType || UNRESOLVED_FLOW_TYPE,
      direction,
      meanAmount,
      resultingAmount,
      unitName: resolved?.unitName ?? (isReference ? functionalUnitText : ''),
      flowPropertyId: resolved?.flowPropertyId ?? '',
      flowPropertyVersion: resolved?.flowPropertyVersion ?? '',
      unitGroupId: resolved?.unitGroupId ?? '',
      unitGroupVersion: resolved?.unitGroupVersion ?? '',
      unitInternalId: resolved?.unitInternalId ?? '0',
      location: trimString(raw.location) || location,
      isReference,
    });
  }

  const refExchange = exchanges.find((exchange) => exchange.isReference);
  return {
    processId,
    version,
    name: name || processId,
    nameZh,
    location,
    referenceYear: referenceYear !== null ? Math.trunc(referenceYear) : null,
    referenceFlowId: refExchange?.flowId ?? '',
    referenceFlowVersion: refExchange?.flowVersion ?? '',
    referenceFlowName: refExchange?.flowName ?? '',
    referenceDirection: refExchange?.direction ?? '',
    referenceAmount: refExchange ? (refExchange.resultingAmount ?? refExchange.meanAmount) : null,
    referenceUnit: refExchange?.unitName ?? functionalUnitText,
    referenceFlowPropertyId: refExchange?.flowPropertyId ?? '',
    referenceFlowPropertyVersion: refExchange?.flowPropertyVersion ?? '',
    referenceUnitGroupId: refExchange?.unitGroupId ?? '',
    referenceUnitGroupVersion: refExchange?.unitGroupVersion ?? '',
    referenceUnitInternalId: refExchange?.unitInternalId ?? '0',
    typeOfDataset,
    classification,
    generalComment,
    exchanges,
  };
}

export function loadTidasProcessesFromDir(tidasDir: string): IndexedProcess[] {
  const processDocs = readJsonDir(path.join(tidasDir, 'processes'));
  if (processDocs.length === 0) {
    throw new CliError(
      `No TIDAS process JSON files found under ${path.join(tidasDir, 'processes')}.`,
      {
        code: 'LIBRARY_IMPORT_EMPTY',
        exitCode: 2,
      },
    );
  }
  const flowContext = loadTidasFlowContext(tidasDir);
  return processDocs.map((doc) => parseTidasProcessDocument(doc, flowContext));
}
