import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli } from '../src/cli.js';
import { sha256Json } from '../src/lib/platform/canonical-json-hash.js';
import { runDatasetValidate } from '../src/lib/dataset/validate.js';
import {
  ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
  ELEMENTARY_FLOW_DIRECTION_SCHEMA,
  WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
  analyzeElementaryFlowDirections,
  computeScopeManifestSha256,
  parseElementaryDirectionBindings,
  parseElementaryFlowDirectionScope,
  runElementaryFlowDirectionOperation,
  verifyElementaryFlowDirectionReportFreshness,
  type ElementaryFlowDirectionScopeInput,
} from '../src/lib/validation/elementary-flow-direction.js';
import {
  CANONICAL_ELEMENTARY_CATEGORIES,
  buildProcessAllocationContext,
  parseWorkerCalculationAmount,
  parseWorkerExchangeDirection,
  resolveCanonicalElementaryClassification,
  resolveFlowReferencePropertyUnit,
} from '../src/lib/validation/elementary-flow-direction-rules.js';
import { populateGeneratedProcessFlowNames } from '../src/lib/validation/process-flow-reference-names.js';
import { makeFlow } from './helpers/flow-content.js';
import { businessFixture, businessProcessReferenceFlow } from './helpers/cli-business-fixtures.js';

const ACTOR_A = '11111111-1111-4111-8111-111111111111';
const ACTOR_B = '22222222-2222-4222-8222-222222222222';
const FLOW_EMISSION = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const FLOW_RESOURCE = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const FLOW_WATER_RES = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb02';
const FLOW_PRODUCT = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const FLOW_WASTE = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';
const FLOW_LAND = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const PROC_1 = '10000000-0000-4000-8000-000000000001';
const PROC_2 = '10000000-0000-4000-8000-000000000002';
const PROC_3 = '10000000-0000-4000-8000-000000000003';
const PROC_BG_1 = '20000000-0000-4000-8000-000000000001';
const PROC_BG_2 = '20000000-0000-4000-8000-000000000002';
const FP_MASS = '55555555-5555-5555-5555-555555555555';
const FP_VERSION = '00.00.001';
const FP_BIZ = '93a60a56-a3c8-11da-a746-0800200b9a66';
const FP_BIZ_VER = '03.00.003';
const UG_MASS = '93a60a57-a3c8-11da-a746-0800200c9a66';
const EV_REF = 'source-doc:table-2#row-1';

type JsonObject = Record<string, unknown>;

function makeElementaryFlow(options: {
  id: string;
  version?: string;
  categories?: Array<{ '@level': string; '@catId': string; '#text'?: string }>;
  name?: string;
  typeOfDataSet?: string;
  includeReferenceProperty?: boolean;
}): JsonObject {
  const version = options.version ?? '01.00.000';
  const flow = makeFlow(options.typeOfDataSet ?? 'Elementary flow');
  const root = flow.flowDataSet as JsonObject;
  const info = (root.flowInformation as JsonObject).dataSetInformation as JsonObject;
  info['common:UUID'] = options.id;
  (info.name as JsonObject).baseName = { '@xml:lang': 'en', '#text': options.name ?? 'CO2' };
  if (options.categories) {
    info.classificationInformation = {
      'common:elementaryFlowCategorization': { 'common:category': options.categories },
    };
  }
  const pub = (root.administrativeInformation as JsonObject).publicationAndOwnership as JsonObject;
  pub['common:dataSetVersion'] = version;
  if (options.includeReferenceProperty === false) {
    delete root.flowProperties;
  }
  return flow;
}

function makeTypedFlow(
  id: string,
  version: string,
  type: 'Product flow' | 'Waste flow',
  name: string,
): JsonObject {
  const flow = makeFlow(type);
  const root = flow.flowDataSet as JsonObject;
  const info = (root.flowInformation as JsonObject).dataSetInformation as JsonObject;
  info['common:UUID'] = id;
  (info.name as JsonObject).baseName = { '@xml:lang': 'en', '#text': name };
  const pub = (root.administrativeInformation as JsonObject).publicationAndOwnership as JsonObject;
  pub['common:dataSetVersion'] = version;
  return flow;
}

function makeFlowPropertyDoc(
  id = FP_MASS,
  version = FP_VERSION,
  ugId = UG_MASS,
  ugVersion = '03.00.003',
): JsonObject {
  return {
    flowPropertyDataSet: {
      flowPropertiesInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: {
          referenceToReferenceUnitGroup: {
            '@type': 'unit group data set',
            '@refObjectId': ugId,
            '@version': ugVersion,
          },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
    },
  };
}

function makeUnitGroupDoc(id = UG_MASS, version = '03.00.003', unitName = 'kg'): JsonObject {
  return {
    unitGroupDataSet: {
      unitGroupInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: { referenceToReferenceUnit: '0' },
      },
      units: {
        unit: [{ '@dataSetInternalID': '0', name: unitName, meanValue: '1' }],
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
    },
  };
}

function makeExchange(options: {
  internalId: string;
  flowId?: string;
  flowVersion?: string;
  direction?: unknown;
  amount?: unknown;
  useMeanAmount?: boolean;
  useMeanValue?: boolean;
  comment?: string;
  allocations?: unknown;
}): JsonObject {
  const ref: JsonObject = { '@type': 'flow data set' };
  if (options.flowId !== undefined) ref['@refObjectId'] = options.flowId;
  if (options.flowVersion !== undefined) ref['@version'] = options.flowVersion;
  const exchange: JsonObject = {
    '@dataSetInternalID': options.internalId,
    referenceToFlowDataSet: ref,
    exchangeDirection: options.direction,
  };
  if (options.useMeanAmount) {
    exchange.meanAmount = options.amount;
  } else if (options.useMeanValue) {
    exchange.meanValue = options.amount;
  } else if (options.amount !== undefined) {
    exchange.resultingAmount = options.amount;
    exchange.meanAmount = options.amount;
  }
  if (options.comment) {
    exchange.generalComment = { '@xml:lang': 'en', '#text': options.comment };
  }
  if (options.allocations !== undefined) {
    exchange.allocations = options.allocations;
  }
  return exchange;
}

function makeDirectionProcess(id: string, version: string, exchanges: JsonObject[]): JsonObject {
  const process = businessFixture('process');
  const root = process.processDataSet as JsonObject;
  const info = (root.processInformation as JsonObject).dataSetInformation as JsonObject;
  info['common:UUID'] = id;
  const pub = (root.administrativeInformation as JsonObject).publicationAndOwnership as JsonObject;
  pub['common:dataSetVersion'] = version;
  root.exchanges = { exchange: exchanges };
  return process;
}

function makeScope(
  overrides: Partial<ElementaryFlowDirectionScopeInput> = {},
): ElementaryFlowDirectionScopeInput {
  const base: ElementaryFlowDirectionScopeInput = {
    scopeKind: 'public_release',
    projectRef: 'proj-lca-test',
    actorUserId: null,
    manifestId: 'manifest-001',
    scanComplete: true,
    entries: [],
    ...overrides,
  };
  return {
    ...base,
    ...(overrides.manifestSha256 === undefined
      ? { manifestSha256: computeScopeManifestSha256(base) }
      : {}),
  };
}

const fpMass = makeFlowPropertyDoc();
const fpBiz = makeFlowPropertyDoc(FP_BIZ, FP_BIZ_VER);
const ugMass = makeUnitGroupDoc();
const standardUnitChain = [fpMass, fpBiz, ugMass];

const co2EmissionV1 = makeElementaryFlow({
  id: FLOW_EMISSION,
  version: '01.00.000',
  name: 'Carbon dioxide',
  categories: [
    { '@level': '0', '@catId': '1', '#text': 'Emissions' },
    { '@level': '1', '@catId': '1.3', '#text': 'Emissions to air' },
    { '@level': '2', '@catId': '1.3.1', '#text': 'Emissions to urban air close to ground' },
  ],
});
const co2EmissionV2 = makeElementaryFlow({
  id: FLOW_EMISSION,
  version: '01.00.001',
  name: 'Carbon dioxide',
  categories: [
    { '@level': '0', '@catId': '1', '#text': 'Emissions' },
    { '@level': '1', '@catId': '1.3', '#text': 'Emissions to air' },
  ],
});
const co2AirResource = makeElementaryFlow({
  id: FLOW_RESOURCE,
  version: '01.00.000',
  name: 'Carbon dioxide, in air',
  categories: [
    { '@level': '0', '@catId': '2', '#text': 'Resources' },
    { '@level': '1', '@catId': '2.3', '#text': 'Resources from air' },
    { '@level': '2', '@catId': '2.3.1', '#text': 'Non-renewable material resources from air' },
  ],
});
const waterResource = makeElementaryFlow({
  id: FLOW_WATER_RES,
  version: '01.00.000',
  name: 'Water, fresh',
  categories: [
    { '@level': '0', '@catId': '2', '#text': 'Resources' },
    { '@level': '1', '@catId': '2.2', '#text': 'Resources from water' },
    { '@level': '2', '@catId': '2.2.1', '#text': 'Non-renewable material resources from water' },
  ],
});
const productSteel = makeTypedFlow(FLOW_PRODUCT, '01.00.000', 'Product flow', 'Steel');
const wasteSlag = makeTypedFlow(FLOW_WASTE, '01.00.000', 'Waste flow', 'Slag');
const landOccupation = makeElementaryFlow({
  id: FLOW_LAND,
  version: '01.00.000',
  name: 'Occupation, industrial area',
  categories: [
    { '@level': '0', '@catId': '3', '#text': 'Land use' },
    { '@level': '1', '@catId': '3.1', '#text': 'Land occupation' },
  ],
});

test('canonical rules, compartment completeness, complete unit chain, and Worker amount/allocation parsing', () => {
  assert.equal(CANONICAL_ELEMENTARY_CATEGORIES['1.3.1']?.expectedDirection, 'Output');
  assert.equal(CANONICAL_ELEMENTARY_CATEGORIES['2.3.1']?.expectedDirection, 'Input');
  assert.equal(CANONICAL_ELEMENTARY_CATEGORIES['3.1']?.expectedDirection, null);
  assert.equal(CANONICAL_ELEMENTARY_CATEGORIES['4']?.expectedDirection, null);

  assert.equal(parseWorkerExchangeDirection(' Input '), 'Input');
  assert.equal(parseWorkerExchangeDirection('Output'), 'Output');
  assert.equal(parseWorkerExchangeDirection('input'), null);
  assert.equal(parseWorkerExchangeDirection(''), null);
  assert.equal(parseWorkerExchangeDirection(123), null);

  assert.equal(parseWorkerCalculationAmount({ resultingAmount: '0.0' }).status, 'exact_zero');
  assert.equal(parseWorkerCalculationAmount({ resultingAmount: -0 }).status, 'exact_zero');
  assert.equal(parseWorkerCalculationAmount({ resultingAmount: 1e-30 }).value, 1e-30);
  assert.equal(parseWorkerCalculationAmount({ meanAmount: '-1,234.5' }).value, -1234.5);
  assert.equal(parseWorkerCalculationAmount({ meanValue: '2.5' }).value, 2.5);
  assert.equal(
    parseWorkerCalculationAmount({ resultingAmount: null, meanAmount: '10' }).status,
    'invalid',
  );
  assert.equal(parseWorkerCalculationAmount({ resultingAmount: Number.NaN }).status, 'invalid');
  assert.equal(parseWorkerCalculationAmount({ resultingAmount: '1e500' }).status, 'invalid');
  assert.equal(parseWorkerCalculationAmount({ resultingAmount: ' 1 ' }).status, 'invalid');
  assert.equal(parseWorkerCalculationAmount({}).status, 'invalid');

  // Worker tidas-reference-allocation-v5 parity & raw sign preservation (Codex R2 P1 #5 & P2 #10 + R3 P1 #3/#4 & P2 #7).
  const prodResolver = () => 'Product flow' as const;
  const twoTargetCtx = buildProcessAllocationContext(
    [
      {
        '@dataSetInternalID': '1',
        exchangeDirection: 'Output',
        referenceToFlowDataSet: {
          '@type': 'flow data set',
          '@refObjectId': FLOW_PRODUCT,
          '@version': '01.00.000',
        },
      },
      {
        '@dataSetInternalID': '2',
        exchangeDirection: 'Output',
        referenceToFlowDataSet: {
          '@type': 'flow data set',
          '@refObjectId': FLOW_PRODUCT,
          '@version': '01.00.000',
        },
      },
    ],
    '1',
    prodResolver,
  );
  const sparseZeroNeg = parseWorkerCalculationAmount(
    {
      '@dataSetInternalID': '3',
      resultingAmount: '-3',
      allocations: {
        allocation: [{ '@internalReferenceToCoProduct': '2', '@allocatedFraction': '100' }],
      },
    },
    twoTargetCtx,
  );
  assert.equal(sparseZeroNeg.status, 'exact_zero');
  assert.equal(sparseZeroNeg.allocationZero, true);
  assert.equal(sparseZeroNeg.value, -3);
  assert.equal(sparseZeroNeg.attributedValue, 0);
  assert.equal(sparseZeroNeg.isNegative, true);

  const explicitZero = parseWorkerCalculationAmount(
    {
      resultingAmount: '5',
      allocations: {
        allocation: [
          { '@internalReferenceToCoProduct': '1', '@allocatedFraction': 0 },
          { '@internalReferenceToCoProduct': '2', '@allocatedFraction': 100 },
        ],
      },
    },
    twoTargetCtx,
  );
  assert.equal(explicitZero.status, 'exact_zero');
  assert.equal(explicitZero.allocationZero, true);
  assert.equal(explicitZero.value, 5);
  assert.equal(explicitZero.isNegative, false);

  const halfAlloc = parseWorkerCalculationAmount(
    {
      resultingAmount: '10',
      allocations: {
        allocation: [
          { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '50' },
          { '@internalReferenceToCoProduct': '2', '@allocatedFraction': '50' },
        ],
      },
    },
    twoTargetCtx,
  );
  assert.equal(halfAlloc.status, 'finite_nonzero');
  assert.equal(halfAlloc.attributedValue, 5);

  // Supported Worker legacy shapes: empty scalar allocation: {} and single targetless 100%.
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: {} } },
      twoTargetCtx,
    ).attributedValue,
    5,
  );
  const legacyCtx = buildProcessAllocationContext(
    [
      { '@dataSetInternalID': '1', exchangeDirection: 'Output' },
      {
        '@dataSetInternalID': '2',
        exchangeDirection: 'Input',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      },
    ],
    '1',
    prodResolver,
  );
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: { '@allocatedFraction': '100%' } } },
      legacyCtx,
    ).attributedValue,
    5,
  );
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: { '@allocatedFraction': 100 } } },
      legacyCtx,
    ).attributedValue,
    5,
  );
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: { '@allocatedFraction': '80' } } },
      legacyCtx,
    ).status,
    'invalid',
  );

  // Invalid allocation vectors MUST fail as invalid (never suppress defects!).
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: [] } },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: 'bad' } },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount({
      resultingAmount: '5',
      allocations: {
        allocation: [{ '@internalReferenceToCoProduct': '2', '@allocatedFraction': '100' }],
      },
    }).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount({ resultingAmount: '5', allocations: 'bad' }, twoTargetCtx).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      { resultingAmount: '5', allocations: { allocation: ['bad'] } },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [
            { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '100' },
            { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '0' },
          ],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '9', '@allocatedFraction': '100' }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': '50' }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': '100%' }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': '150' }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': 150 }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': null }],
        },
      },
      twoTargetCtx,
    ).status,
    'invalid',
  );
  const mixedAllocCtx = buildProcessAllocationContext(
    [
      null,
      { '@dataSetInternalID': '1', exchangeDirection: 'Output', allocations: { allocation: {} } },
      {
        '@dataSetInternalID': '2',
        exchangeDirection: 'Input',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      },
      {
        '@dataSetInternalID': '3',
        exchangeDirection: 'Output',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': '100' }],
        },
      },
      {
        '@dataSetInternalID': '4',
        exchangeDirection: 'Output',
        allocations: { allocation: 'bad' },
      },
    ],
    '1',
    prodResolver,
  );
  assert.equal(
    parseWorkerCalculationAmount(
      {
        resultingAmount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '1', '@allocatedFraction': '100' }],
        },
      },
      mixedAllocCtx,
    ).status,
    'invalid',
  );

  // Classification edge cases including P1 #7 (root-only rejected, air vs water compartment conflict rejected).
  assert.equal(resolveCanonicalElementaryClassification(productSteel).status, 'non_elementary');
  assert.equal(resolveCanonicalElementaryClassification(co2EmissionV1).status, 'mapped');
  assert.equal(resolveCanonicalElementaryClassification(landOccupation).status, 'unresolved');
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({ id: FLOW_EMISSION, typeOfDataSet: 'Other flow' }),
    ).status,
    'unresolved',
  );
  assert.equal(resolveCanonicalElementaryClassification({}).status, 'unresolved');
  assert.equal(
    resolveCanonicalElementaryClassification({
      flowDataSet: { modellingAndValidation: { LCIMethod: { typeOfDataSet: 'Elementary flow' } } },
    }).status,
    'unresolved',
  );
  const rootOnly = makeElementaryFlow({
    id: FLOW_EMISSION,
    categories: [{ '@level': '0', '@catId': '1' }],
  });
  const rootOnlyRes = resolveCanonicalElementaryClassification(rootOnly);
  assert.equal(rootOnlyRes.status, 'unresolved');
  assert.equal(rootOnlyRes.unresolvedReason, 'elementary_classification_incomplete_compartment');

  const conflictingCompartment = structuredClone(co2EmissionV1);
  (
    ((conflictingCompartment.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = {
    'common:elementaryFlowCategorization': [
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.3', '#text': 'Emissions to air' },
        ],
      },
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.1', '#text': 'Emissions to water' },
        ],
      },
    ],
  };
  const compRes = resolveCanonicalElementaryClassification(conflictingCompartment);
  assert.equal(compRes.status, 'unresolved');
  assert.equal(compRes.unresolvedReason, 'elementary_classification_conflicting');

  // Codex R2 P2 #12: conflicting level-2 subcompartments (1.1.1 vs 1.1.2) rejected; compatible refinement picks deepest deterministically.
  const subConflict = structuredClone(co2EmissionV1);
  (
    ((subConflict.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = {
    'common:elementaryFlowCategorization': [
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.1', '#text': 'Emissions to water' },
          { '@level': '2', '@catId': '1.1.1', '#text': 'Emissions to fresh water' },
        ],
      },
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.1', '#text': 'Emissions to water' },
          { '@level': '2', '@catId': '1.1.2', '#text': 'Emissions to sea water' },
        ],
      },
    ],
  };
  assert.equal(resolveCanonicalElementaryClassification(subConflict).status, 'unresolved');
  const compatRefine = structuredClone(co2EmissionV1);
  (
    ((compatRefine.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = {
    'common:elementaryFlowCategorization': [
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.1', '#text': 'Emissions to water' },
        ],
      },
      {
        'common:category': [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '1.1', '#text': 'Emissions to water' },
          { '@level': '2', '@catId': '1.1.1', '#text': 'Emissions to fresh water' },
        ],
      },
    ],
  };
  const compatRes = resolveCanonicalElementaryClassification(compatRefine);
  assert.equal(compatRes.status, 'mapped');
  assert.equal(compatRes.leafCatId, '1.1.1');

  const noCat = structuredClone(co2EmissionV1);
  delete ((noCat.flowDataSet as JsonObject).flowInformation as JsonObject).dataSetInformation;
  assert.equal(resolveCanonicalElementaryClassification(noCat).status, 'unresolved');
  const malformedCat = structuredClone(co2EmissionV1);
  (
    ((malformedCat.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = { 'common:elementaryFlowCategorization': ['not-an-object'] };
  assert.equal(resolveCanonicalElementaryClassification(malformedCat).status, 'unresolved');
  const emptyCatArray = structuredClone(co2EmissionV1);
  (
    ((emptyCatArray.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = {
    'common:elementaryFlowCategorization': { 'common:category': [] },
  };
  assert.equal(resolveCanonicalElementaryClassification(emptyCatArray).status, 'unresolved');
  const nonObjNode = structuredClone(co2EmissionV1);
  (
    ((nonObjNode.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  ).classificationInformation = {
    'common:elementaryFlowCategorization': { 'common:category': ['bad'] },
  };
  assert.equal(resolveCanonicalElementaryClassification(nonObjNode).status, 'unresolved');
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({ id: FLOW_EMISSION, categories: [{ '@level': '0', '@catId': '' }] }),
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({
        id: FLOW_EMISSION,
        categories: [{ '@level': '0', '@catId': '9.9', '#text': 'Custom' }],
      }),
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({
        id: FLOW_EMISSION,
        categories: [{ '@level': '1', '@catId': '1.3', '#text': 'Emissions to air' }],
      }),
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({
        id: FLOW_EMISSION,
        categories: [{ '@level': '0', '@catId': '1', '#text': 'Resources' }],
      }),
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveCanonicalElementaryClassification(
      makeElementaryFlow({
        id: FLOW_EMISSION,
        categories: [
          { '@level': '0', '@catId': '1', '#text': 'Emissions' },
          { '@level': '1', '@catId': '2.1', '#text': 'Resources from ground' },
        ],
      }),
    ).status,
    'unresolved',
  );

  // Reference property / unit chain MUST require complete FlowProperty + UnitGroup docs (P1 #3).
  const fpMap = new Map([[`${FP_MASS}@${FP_VERSION}`, fpMass]]);
  const ugMap = new Map([[`${UG_MASS}@03.00.003`, ugMass]]);
  const unitResolved = resolveFlowReferencePropertyUnit(co2EmissionV1, fpMap, ugMap);
  assert.equal(unitResolved.status, 'resolved');
  assert.equal(unitResolved.referenceUnit, 'kg');
  const missingUg = resolveFlowReferencePropertyUnit(co2EmissionV1, fpMap, new Map());
  assert.equal(missingUg.status, 'unresolved');
  assert.equal(missingUg.reason, 'unit_group_document_missing');
  const missingFp = resolveFlowReferencePropertyUnit(co2EmissionV1, new Map(), new Map());
  assert.equal(missingFp.status, 'unresolved');
  assert.equal(missingFp.reason, 'flow_property_document_missing');
  assert.equal(
    resolveFlowReferencePropertyUnit(
      co2EmissionV1,
      fpMap,
      ugMap,
      new Set([`${FP_MASS}@${FP_VERSION}`]),
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveFlowReferencePropertyUnit(
      co2EmissionV1,
      fpMap,
      ugMap,
      new Set(),
      new Set([`${UG_MASS}@03.00.003`]),
    ).status,
    'unresolved',
  );
  // Codex R2 P1 #7: strict FlowProperty/UnitGroup ref @type, canonical UUID/version, and reference meanValue === 1 checks.
  const badFpType = structuredClone(co2EmissionV1);
  (
    ((badFpType.flowDataSet as JsonObject).flowProperties as JsonObject).flowProperty as JsonObject
  ).referenceToFlowPropertyDataSet = {
    '@type': 'source data set',
    '@refObjectId': FP_MASS,
    '@version': FP_VERSION,
  };
  const badFpTypeRes = resolveFlowReferencePropertyUnit(badFpType, fpMap, ugMap);
  assert.equal(badFpTypeRes.status, 'unresolved');
  assert.equal(badFpTypeRes.reason, 'flow_reference_property_ref_invalid');
  const badFpMean = structuredClone(co2EmissionV1);
  (
    ((badFpMean.flowDataSet as JsonObject).flowProperties as JsonObject).flowProperty as JsonObject
  ).meanValue = '2';
  const badFpMeanRes = resolveFlowReferencePropertyUnit(badFpMean, fpMap, ugMap);
  assert.equal(badFpMeanRes.status, 'unresolved');
  assert.equal(badFpMeanRes.reason, 'flow_reference_property_invalid');
  const badFpId = structuredClone(co2EmissionV1);
  (
    ((badFpId.flowDataSet as JsonObject).flowProperties as JsonObject).flowProperty as JsonObject
  ).referenceToFlowPropertyDataSet = {
    '@type': 'flow property data set',
    '@refObjectId': 'not-a-uuid',
    '@version': 'any',
  };
  assert.equal(resolveFlowReferencePropertyUnit(badFpId, fpMap, ugMap).status, 'unresolved');
  const missingFpRef = structuredClone(co2EmissionV1);
  (
    ((missingFpRef.flowDataSet as JsonObject).flowProperties as JsonObject)
      .flowProperty as JsonObject
  ).referenceToFlowPropertyDataSet = null;
  assert.equal(resolveFlowReferencePropertyUnit(missingFpRef, fpMap, ugMap).status, 'unresolved');
  assert.equal(
    resolveFlowReferencePropertyUnit(
      makeElementaryFlow({ id: FLOW_EMISSION, includeReferenceProperty: false }),
      fpMap,
      ugMap,
    ).status,
    'unresolved',
  );
  assert.equal(
    resolveFlowReferencePropertyUnit(
      co2EmissionV1,
      new Map([[`${FP_MASS}@${FP_VERSION}`, {}]]),
      ugMap,
    ).status,
    'unresolved',
  );
  const badUgRef = makeFlowPropertyDoc();
  (
    ((badUgRef.flowPropertyDataSet as JsonObject).flowPropertiesInformation as JsonObject)
      .quantitativeReference as JsonObject
  ).referenceToReferenceUnitGroup = {
    '@type': 'unit group data set',
    '@refObjectId': UG_MASS,
  };
  assert.equal(
    resolveFlowReferencePropertyUnit(
      co2EmissionV1,
      new Map([[`${FP_MASS}@${FP_VERSION}`, badUgRef]]),
      ugMap,
    ).status,
    'unresolved',
  );
  const badUgContentRes = resolveFlowReferencePropertyUnit(
    co2EmissionV1,
    fpMap,
    new Map([[`${UG_MASS}@03.00.003`, {}]]),
  );
  assert.equal(badUgContentRes.status, 'unresolved');
  assert.equal(badUgContentRes.reason, 'unit_group_content_invalid');
  const zeroUnitMean = makeUnitGroupDoc();
  (
    ((zeroUnitMean.unitGroupDataSet as JsonObject).units as JsonObject).unit as JsonObject[]
  )[0]!.meanValue = '0';
  const zeroUnitRes = resolveFlowReferencePropertyUnit(
    co2EmissionV1,
    fpMap,
    new Map([[`${UG_MASS}@03.00.003`, zeroUnitMean]]),
  );
  assert.equal(zeroUnitRes.status, 'unresolved');
  assert.equal(zeroUnitRes.reason, 'unit_group_reference_unit_invalid');
  assert.equal(resolveFlowReferencePropertyUnit({}, new Map(), new Map()).status, 'unresolved');
});

test('AC1 & Codex P1 #1/#2/#3/#6 + P2 #9/#10: valid reuse, conflicts, background semantics, unit conflicts, role confusion, and mixed revisions', () => {
  const validCandidate = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '5',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '3',
      flowId: FLOW_WASTE,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '0.2',
    }),
    makeExchange({
      internalId: '4',
      flowId: FLOW_WASTE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '0.1',
    }),
    makeExchange({
      internalId: '5',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '2.4',
    }),
    makeExchange({
      internalId: '6',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '0.5',
    }),
  ]);
  const bgConsistent = makeDirectionProcess(PROC_BG_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.001',
      direction: 'Output',
      amount: '8',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '3',
    }),
  ]);
  const candidateSnapshot = structuredClone(validCandidate);
  const validSha = sha256Json(validCandidate);
  const readyScope = makeScope({
    entries: [
      {
        processId: PROC_BG_1,
        processVersion: '01.00.000',
        stateCode: 100,
        payload: bgConsistent,
        payloadSha256: sha256Json(bgConsistent),
      },
      { processId: PROC_1, processVersion: '01.00.000', stateCode: 100, payload: validCandidate },
    ],
  });
  const readyReport = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: validCandidate,
        source: 'valid-proc.json',
        expectedSha256: validSha,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: validSha,
            sourceRole: 'purchased_product_or_service',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: validSha,
            sourceRole: 'co_product_or_reference_output',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '3',
            candidateSha256: validSha,
            sourceRole: 'waste_output',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '4',
            candidateSha256: validSha,
            sourceRole: 'waste_input',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '5',
            candidateSha256: validSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '6',
            candidateSha256: validSha,
            sourceRole: 'resource_withdrawal',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    referenceDocuments: [
      co2EmissionV1,
      co2EmissionV2,
      co2AirResource,
      productSteel,
      wasteSlag,
      ...standardUnitChain,
    ],
    scope: readyScope,
  });
  assert.deepEqual(validCandidate, candidateSnapshot);
  assert.equal(readyReport.schemaVersion, ELEMENTARY_FLOW_DIRECTION_SCHEMA);
  assert.equal(readyReport.ruleVersion, ELEMENTARY_FLOW_DIRECTION_RULE_VERSION);
  assert.equal(readyReport.workerContractVersion, WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION);
  assert.equal(readyReport.status, 'ready');
  assert.equal(readyReport.counts.findings, 0);
  assert.equal(readyReport.counts.nonElementaryFlowsExempt, 2);
  assert.equal(readyReport.counts.elementaryFlowsObserved, 2);
  assert.equal(readyReport.completeness.publicationReferenceClosure.checked, false);

  // P1 #1: Missing background Flow evidence & missing background UUID/version MUST block (never ready).
  const bgMissingFlow = makeDirectionProcess(PROC_BG_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: '99999999-9999-4999-8999-999999999999',
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({ internalId: '2', direction: 'Output', amount: '1' }),
  ]);
  const bgMissingReport = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: makeDirectionProcess(PROC_1, '01.00.000', [
          makeExchange({
            internalId: '1',
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            direction: 'Output',
            amount: '2',
          }),
        ]),
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(
              makeDirectionProcess(PROC_1, '01.00.000', [
                makeExchange({
                  internalId: '1',
                  flowId: FLOW_EMISSION,
                  flowVersion: '01.00.000',
                  direction: 'Output',
                  amount: '2',
                }),
              ]),
            ),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgMissingFlow,
        },
      ],
    }),
  });
  assert.equal(bgMissingReport.status, 'blocked');
  assert.ok(bgMissingReport.findings.some((f) => f.code === 'missing_exact_flow_evidence'));
  assert.ok(bgMissingReport.findings.some((f) => f.code === 'exchange_flow_reference_incomplete'));

  // P1 #2: Background-only semantic defects (Land use, missing ref property, resource used as Output) MUST block.
  const candClean = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
  ]);
  const bgBadResource = makeDirectionProcess(PROC_BG_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_LAND,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1',
    }),
  ]);
  const bgSemanticReport = analyzeElementaryFlowDirections({
    candidates: [{ payload: candClean }],
    flowDocuments: [productSteel, co2AirResource, landOccupation],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgBadResource,
        },
      ],
    }),
  });
  assert.equal(bgSemanticReport.status, 'blocked');
  assert.equal(bgSemanticReport.candidates[0]?.admissionStatus, 'admissible');
  assert.ok(
    bgSemanticReport.findings.some(
      (f) => f.code === 'elementary_direction_mismatch' && f.category === 'background_conflict',
    ),
  );
  assert.ok(
    bgSemanticReport.findings.some((f) => f.code === 'elementary_classification_unresolved'),
  );

  // P1 #3: Conflicting FlowProperty and UnitGroup documents block regardless of order.
  const ugAlt = makeUnitGroupDoc(UG_MASS, '03.00.003', 'm3');
  const fpAlt = makeFlowPropertyDoc(FP_MASS, FP_VERSION, UG_MASS, '04.00.000');
  const conflictRefReport = analyzeElementaryFlowDirections({
    candidates: [{ payload: candClean }],
    flowDocuments: [productSteel],
    referenceDocuments: [
      fpMass,
      fpAlt,
      ugMass,
      ugAlt,
      { flowPropertyDataSet: {} },
      { unitGroupDataSet: {} },
      { unknownDataSet: {} },
    ],
    scope: makeScope(),
  });
  assert.equal(conflictRefReport.status, 'blocked');
  assert.equal(
    conflictRefReport.findings.filter((f) => f.code === 'reference_evidence_conflict').length,
    2,
  );
  assert.ok(
    conflictRefReport.findings.some((f) => f.code === 'flow_reference_property_unresolved'),
  );

  // P1 #6: Missing intendedRole on active elementary exchange, duplicate bindings, and purchased_product_or_service Output rejected.
  const candMissingRole = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '2',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
  ]);
  const candMissingRoleSha = sha256Json(candMissingRole);
  const missingRoleRep = analyzeElementaryFlowDirections({
    candidates: [{ payload: candMissingRole }],
    flowDocuments: [co2EmissionV1, productSteel],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.ok(missingRoleRep.findings.some((f) => f.code === 'missing_intended_role_binding'));

  const dupBindingRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: candMissingRole,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: candMissingRoleSha,
            sourceRole: 'purchased_product_or_service',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '1',
            candidateSha256: candMissingRoleSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: candMissingRoleSha,
            sourceRole: 'purchased_product_or_service',
            sourceEvidenceRef: EV_REF,
          },
        ],
        reviewedDecisions: [
          {
            exchangeInternalId: '1',
            candidateSha256: candMissingRoleSha,
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            decision: 'd1',
            rationale: 'r1',
            reviewedBy: ACTOR_A,
          },
          {
            exchangeInternalId: '1',
            candidateSha256: candMissingRoleSha,
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            decision: 'd2',
            rationale: 'r2',
            reviewedBy: ACTOR_A,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1, productSteel],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.ok(dupBindingRep.findings.some((f) => f.code === 'duplicate_intended_role_binding'));
  assert.ok(dupBindingRep.findings.some((f) => f.code === 'duplicate_reviewed_decision'));
  assert.ok(dupBindingRep.findings.some((f) => f.code === 'resource_emission_product_confusion'));

  // P2 #9: Elementary v1 Output + Product v2 Input sharing UUID -> mixed_flow_type_across_revisions, NOT false ambiguous axis!
  const mixedProductV2 = makeTypedFlow(FLOW_EMISSION, '02.00.000', 'Product flow', 'Mixed');
  const mixedProc = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_EMISSION,
      flowVersion: '02.00.000',
      direction: 'Input',
      amount: '1',
    }),
  ]);
  const mixedSha = sha256Json(mixedProc);
  const mixedReport = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: mixedProc,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: mixedSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1, mixedProductV2],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgConsistent,
        },
      ],
    }),
  });
  assert.ok(mixedReport.findings.some((f) => f.code === 'mixed_flow_type_across_revisions'));
  assert.equal(
    mixedReport.findings.some((f) => f.code === 'ambiguous_elementary_flow_direction_axis'),
    false,
  );

  // P2 #10: Cross-candidate conflict + matching background NEVER downgrades candidate defects to admissible!
  const candOut = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '2',
    }),
  ]);
  const candIn = makeDirectionProcess(PROC_2, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.001',
      direction: 'Input',
      amount: '2',
    }),
  ]);
  const candUnrel = makeDirectionProcess(PROC_3, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '4',
    }),
  ]);
  const crossPlusBg = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: candOut,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(candOut),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
      {
        payload: candIn,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(candIn),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
      {
        payload: candUnrel,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(candUnrel),
            sourceRole: 'resource_withdrawal',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1, co2EmissionV2, co2AirResource],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgConsistent,
        },
      ],
    }),
  });
  assert.equal(crossPlusBg.candidates[0]?.admissionStatus, 'blocked_candidate_defect');
  assert.equal(crossPlusBg.candidates[1]?.admissionStatus, 'blocked_candidate_defect');
  assert.equal(crossPlusBg.candidates[2]?.admissionStatus, 'admissible');
  assert.ok(
    crossPlusBg.findings.some(
      (f) =>
        f.code === 'ambiguous_elementary_flow_direction_axis' &&
        f.category === 'candidate_semantic_defect',
    ),
  );
  assert.ok(
    crossPlusBg.findings.some(
      (f) =>
        f.code === 'ambiguous_elementary_flow_direction_axis' &&
        f.category === 'background_conflict',
    ),
  );

  // Same-process conflict, background-internal conflict, consistent-but-wrong, and missing/conflicting flow docs.
  const sameProcConflict = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '5',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1',
    }),
  ]);
  const sameProcRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: sameProcConflict,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(sameProcConflict),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: sha256Json(sameProcConflict),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.ok(
    sameProcRep.findings.some(
      (f) =>
        f.code === 'ambiguous_elementary_flow_direction_axis' &&
        f.details?.conflictScope === 'same_process',
    ),
  );

  const bgWrongInput2 = makeDirectionProcess(PROC_BG_2, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.001',
      direction: 'Input',
      amount: '3',
    }),
  ]);
  const bgInternalRep = analyzeElementaryFlowDirections({
    candidates: [{ payload: candClean }],
    flowDocuments: [productSteel, co2EmissionV1, co2EmissionV2],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgConsistent,
        },
        {
          processId: PROC_BG_2,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: bgWrongInput2,
        },
      ],
    }),
  });
  assert.equal(
    bgInternalRep.findings.find((f) => f.code === 'ambiguous_elementary_flow_direction_axis')
      ?.details?.conflictScope,
    'background_internal',
  );

  // Role confusion & unknown intended role & flow evidence conflicts.
  const confusionProc = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1',
    }),
    makeExchange({
      internalId: '3',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '4',
      flowId: FLOW_WASTE,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '5',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '6',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1',
    }),
    makeExchange({
      internalId: '7',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '8',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'bad',
      amount: '1',
    }),
    makeExchange({
      internalId: '9',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'bad',
      amount: '1',
    }),
  ]);
  const confusionSha = sha256Json(confusionProc);
  const conflictFlowCopy = structuredClone(co2EmissionV1);
  (
    ((conflictFlowCopy.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  )['common:synonyms'] = { '@xml:lang': 'en', '#text': 'altered' };
  const confRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: confusionProc,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: confusionSha,
            sourceRole: 'resource_withdrawal',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: confusionSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '3',
            candidateSha256: confusionSha,
            sourceRole: 'waste_output',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '4',
            candidateSha256: confusionSha,
            sourceRole: 'waste_input',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '5',
            candidateSha256: confusionSha,
            sourceRole: 'custom_unmapped',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '6',
            candidateSha256: confusionSha,
            sourceRole: 'co_product_or_reference_output',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '7',
            candidateSha256: confusionSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '8',
            candidateSha256: confusionSha,
            sourceRole: 'purchased_product_or_service',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '9',
            candidateSha256: confusionSha,
            sourceRole: 'co_product_or_reference_output',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [
      co2EmissionV1,
      conflictFlowCopy,
      co2AirResource,
      productSteel,
      wasteSlag,
      { flowDataSet: {} },
    ],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.ok(confRep.findings.some((f) => f.code === 'flow_evidence_conflict'));
  assert.ok(confRep.findings.some((f) => f.code === 'flow_evidence_identity_missing'));
  assert.ok(confRep.findings.some((f) => f.code === 'intended_role_unresolved'));
});

test('AC2 & Codex P1 #7: intentional CO2 capture/uptake enforces Resources-from-air (2.3.*), positive withdrawal, and non-empty boundary review', () => {
  // 1. Emission flow flipped to Input with capture comment -> candidate semantic defect.
  const flipped = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1.5',
      comment: 'Intentional CO2 capture / uptake',
    }),
  ]);
  const flippedRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: flipped,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(flipped),
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.equal(flippedRep.calculationReadiness, 'blocked_candidate_defect');
  assert.ok(flippedRep.findings.some((f) => f.code === 'elementary_direction_mismatch'));

  // 2. Emission flow Output with negative amount -> preserves Output/-1.5 and stays unresolved.
  const negOut = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '-1.5',
    }),
  ]);
  const negRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: negOut,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(negOut),
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.equal(negRep.calculationReadiness, 'blocked_unresolved_semantics');
  assert.equal(negRep.flows[0]?.occurrences[0]?.amount, -1.5);

  // 3. P1 #7: Resources from water (2.2.1), zero amount, blank reviewedBy/rationale, Resource Output, and non-elementary all fail!
  const waterProc = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_WATER_RES,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1.5',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '0',
    }),
    makeExchange({
      internalId: '3',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1.5',
    }),
    makeExchange({
      internalId: '4',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1.5',
    }),
  ]);
  const waterSha = sha256Json(waterProc);
  const badCaptureRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: waterProc,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: waterSha,
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: waterSha,
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '3',
            candidateSha256: waterSha,
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '4',
            candidateSha256: waterSha,
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
        ],
        reviewedDecisions: [
          {
            exchangeInternalId: '1',
            candidateSha256: waterSha,
            flowId: FLOW_WATER_RES,
            flowVersion: '01.00.000',
            decision: 'boundary_representation_confirmed',
            rationale: ' ',
            reviewedBy: ' ',
          },
          {
            exchangeInternalId: '2',
            candidateSha256: waterSha,
            flowId: FLOW_RESOURCE,
            flowVersion: '01.00.000',
            decision: 'boundary_representation_confirmed',
            rationale: 'zero',
            reviewedBy: ACTOR_A,
          },
        ],
      },
    ],
    flowDocuments: [waterResource, co2AirResource, productSteel],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.equal(
    badCaptureRep.findings.filter((f) => f.code === 'capture_uptake_representation_unresolved')
      .length,
    3,
  );
  assert.ok(badCaptureRep.findings.some((f) => f.code === 'elementary_direction_mismatch'));

  // 4. Positive Resources-from-air (2.3.1) Input with non-empty boundary review -> ready!
  const okCapture = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: '1.5',
    }),
  ]);
  const okSha = sha256Json(okCapture);
  const okRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: okCapture,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: okSha,
            sourceRole: 'co2_capture_uptake',
            sourceEvidenceRef: EV_REF,
          },
        ],
        reviewedDecisions: [
          {
            exchangeInternalId: '1',
            candidateSha256: okSha,
            flowId: FLOW_RESOURCE,
            flowVersion: '01.00.000',
            decision: 'boundary_representation_confirmed',
            rationale: 'Biogenic uptake from air modeled as positive 2.3.1 Input.',
            reviewedBy: ACTOR_A,
          },
        ],
      },
    ],
    flowDocuments: [co2AirResource],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.equal(okRep.status, 'ready');
});

test('AC3 & Codex P2 #11: exact-zero, allocation-zero, finite sub-epsilon/negative, malformed direction, and non-finite amount', () => {
  const zeroAndAllocProc = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '10',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '0.0',
    }),
    makeExchange({
      internalId: '3',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '-3',
      allocations: {
        allocation: [{ '@internalReferenceToCoProduct': '9', '@allocatedFraction': '100' }],
      },
    }),
    makeExchange({
      internalId: '9',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
  ]);
  const zeroOnlyProc = makeDirectionProcess(PROC_2, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_PRODUCT,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '1',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: 0,
    }),
  ]);
  const zeroRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: zeroAndAllocProc,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: sha256Json(zeroAndAllocProc),
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
      { payload: zeroOnlyProc },
    ],
    flowDocuments: [co2EmissionV1, co2AirResource, productSteel],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.equal(zeroRep.status, 'ready');
  const allocZeroOcc = zeroRep.flows
    .find((f) => f.flowId === FLOW_EMISSION)
    ?.occurrences.find((o) => o.observationInclusion === 'excluded_allocation_zero');
  assert.ok(allocZeroOcc);
  assert.equal(allocZeroOcc?.amount, -3);
  assert.equal(allocZeroOcc?.attributedAmount, 0);
  assert.equal(allocZeroOcc?.isNegativeAmount, true);
  assert.equal(
    zeroRep.flows.find((f) => f.flowId === FLOW_RESOURCE)?.directionAxisStatus,
    'no_active_observations',
  );

  // Finite sub-epsilon and negative retained without discarding or inverting.
  const subEps = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '-2.5',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Input',
      amount: 1e-30,
    }),
  ]);
  const subSha = sha256Json(subEps);
  const subRep = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: subEps,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: subSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '2',
            candidateSha256: subSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope(),
  });
  assert.ok(subRep.findings.some((f) => f.code === 'ambiguous_elementary_flow_direction_axis'));
  assert.equal(subRep.flows[0]?.occurrences[0]?.amount, -2.5);
  assert.equal(subRep.flows[0]?.occurrences[1]?.amount, 1e-30);

  // Malformed directions and non-finite amounts separated from ambiguous axis.
  const malformedCand = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'input',
      amount: '1',
    }),
    makeExchange({
      internalId: '2',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: 'NaN',
    }),
  ]);
  const malformedBg = makeDirectionProcess(PROC_BG_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 42,
      amount: 'abc',
    }),
  ]);
  const mRep = analyzeElementaryFlowDirections({
    candidates: [{ payload: malformedCand }],
    flowDocuments: [co2EmissionV1],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      entries: [
        { processId: PROC_BG_1, processVersion: '01.00.000', stateCode: 100, payload: malformedBg },
      ],
    }),
  });
  assert.ok(
    mRep.findings.some(
      (f) =>
        f.code === 'unsupported_exchange_direction' && f.category === 'candidate_semantic_defect',
    ),
  );
  assert.ok(
    mRep.findings.some(
      (f) => f.code === 'invalid_exchange_amount' && f.category === 'candidate_semantic_defect',
    ),
  );
  assert.ok(
    mRep.findings.some(
      (f) => f.code === 'unsupported_exchange_direction' && f.category === 'background_conflict',
    ),
  );
  assert.ok(
    mRep.findings.some(
      (f) => f.code === 'invalid_exchange_amount' && f.category === 'background_conflict',
    ),
  );
  assert.equal(
    mRep.findings.some((f) => f.code === 'ambiguous_elementary_flow_direction_axis'),
    false,
  );
});

test('AC4 & Codex P1 #4/#5 + P2 #13: scopes, referenceDocuments visibility enforcement, binding/completeness freshness invalidation, and distinct baseline findingIds', () => {
  const validProc = makeDirectionProcess(PROC_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '2',
    }),
  ]);
  const validSha = sha256Json(validProc);
  const validRole = [
    {
      exchangeInternalId: '1',
      candidateSha256: validSha,
      sourceRole: 'emission',
      sourceEvidenceRef: EV_REF,
    },
  ];
  const actorDraftBg = makeDirectionProcess(PROC_BG_1, '01.00.000', [
    makeExchange({
      internalId: '1',
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      direction: 'Output',
      amount: '3',
    }),
  ]);

  // Editor scope accepts actor's own draft.
  const editorReady = analyzeElementaryFlowDirections({
    candidates: [{ payload: validProc, intendedRoles: validRole }],
    flowDocuments: [
      {
        payload: co2EmissionV1,
        stateCode: 0,
        ownerUserId: ACTOR_A,
        expectedSha256: sha256Json(co2EmissionV1),
      },
    ],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
  });
  assert.equal(editorReady.status, 'ready');

  // P1 #4: referenceDocuments CANNOT bypass scope visibility for Flow, FlowProperty, or UnitGroup (wrapped OR raw metadata)!
  const refBypassRep = analyzeElementaryFlowDirections({
    candidates: [{ payload: validProc, intendedRoles: validRole }],
    referenceDocuments: [
      { ...co2EmissionV1, state_code: 0, user_id: ACTOR_B },
      { payload: fpMass, stateCode: 0, ownerUserId: ACTOR_A },
      { payload: ugMass, stateCode: 100, expectedSha256: '0'.repeat(64) },
      { payload: co2EmissionV1, flowDataSet: co2EmissionV1.flowDataSet },
      { ...fpMass, state_code: 'bad' },
      { ...fpMass, owner: 123 },
      { ...fpMass, expectedSha256: 'bad' },
      { payload: { flowDataSet: {} }, expectedSha256: '0'.repeat(64) },
      { payload: { flowDataSet: {} }, stateCode: 0 },
    ],
    scope: makeScope({
      scopeKind: 'public_release',
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
  });
  const refCodes = new Set(refBypassRep.findings.map((f) => f.code));
  for (const code of [
    'out_of_scope_flow_reference',
    'out_of_scope_reference',
    'reference_evidence_stale',
    'evidence_envelope_ambiguous',
    'evidence_state_code_invalid',
    'evidence_owner_invalid',
    'evidence_expected_sha256_invalid',
    'public_scope_contains_non_published',
  ]) {
    assert.ok(refCodes.has(code), `expected ${code}`);
  }

  // P2 #13: Distinct manifestSha256 vs expectedBaselineSha256 failures produce distinct findingIds!
  const staleSha = '0'.repeat(64);
  const badEditor = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: validProc,
        expectedSha256: staleSha,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: staleSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
          {
            exchangeInternalId: '99',
            candidateSha256: validSha,
            sourceRole: 'emission',
            sourceEvidenceRef: EV_REF,
          },
        ],
        reviewedDecisions: [
          {
            exchangeInternalId: '1',
            candidateSha256: staleSha,
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            decision: 'ok',
            rationale: 'r',
            reviewedBy: ACTOR_A,
          },
          {
            exchangeInternalId: '99',
            candidateSha256: validSha,
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            decision: 'ok',
            rationale: 'r',
            reviewedBy: ACTOR_A,
          },
        ],
      },
    ],
    flowDocuments: [{ payload: co2EmissionV1, expectedSha256: staleSha }],
    referenceDocuments: standardUnitChain,
    expectedRuleVersion: 'old-rule.v0',
    expectedWorkerContractVersion: 'old-worker.v0',
    scope: {
      scopeKind: 'editor',
      projectRef: '',
      actorUserId: 'not-a-uuid',
      manifestId: '',
      manifestSha256: staleSha,
      expectedBaselineSha256: '1'.repeat(64),
      scanComplete: false,
      incompletenessReasons: ['pagination_limit_hit'],
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_B,
          payload: actorDraftBg,
        },
        {
          processId: PROC_BG_2,
          processVersion: '01.00.000',
          stateCode: 20,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: actorDraftBg,
          payloadSha256: staleSha,
        },
      ],
    },
  });
  const driftFindings = badEditor.findings.filter((f) => f.code === 'selected_baseline_drift');
  assert.equal(driftFindings.length, 3);
  assert.equal(new Set(driftFindings.map((f) => f.findingId)).size, 3);

  // P1 #5: Changing intendedRole, scanComplete, or adding conflicting Flow doc MUST invalidate priorReport!
  const reused = analyzeElementaryFlowDirections({
    candidates: [{ payload: validProc, intendedRoles: validRole }],
    flowDocuments: [
      {
        payload: co2EmissionV1,
        stateCode: 0,
        ownerUserId: ACTOR_A,
        expectedSha256: sha256Json(co2EmissionV1),
      },
    ],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
    priorReport: editorReady as unknown as JsonObject,
  });
  assert.equal(reused.status, 'ready');
  assert.equal(reused.freshness?.reusable, true);

  const roleChanged = analyzeElementaryFlowDirections({
    candidates: [
      {
        payload: validProc,
        intendedRoles: [
          {
            exchangeInternalId: '1',
            candidateSha256: validSha,
            sourceRole: 'purchased_product_or_service',
            sourceEvidenceRef: EV_REF,
          },
        ],
      },
    ],
    flowDocuments: [{ payload: co2EmissionV1, stateCode: 0, ownerUserId: ACTOR_A }],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
    priorReport: editorReady as unknown as JsonObject,
  });
  assert.equal(roleChanged.freshness?.reusable, false);

  const scanIncompleteNow = analyzeElementaryFlowDirections({
    candidates: [{ payload: validProc, intendedRoles: validRole }],
    flowDocuments: [{ payload: co2EmissionV1, stateCode: 0, ownerUserId: ACTOR_A }],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      scanComplete: false,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
    priorReport: editorReady as unknown as JsonObject,
  });
  assert.equal(scanIncompleteNow.freshness?.reusable, false);
  assert.ok(scanIncompleteNow.freshness?.staleReasons.includes('scope_completeness_drift'));

  const conflictFlowAdded = structuredClone(co2EmissionV1);
  (
    ((conflictFlowAdded.flowDataSet as JsonObject).flowInformation as JsonObject)
      .dataSetInformation as JsonObject
  )['common:synonyms'] = { '@xml:lang': 'en', '#text': 'conflict' };
  const conflictAdded = analyzeElementaryFlowDirections({
    candidates: [{ payload: validProc, intendedRoles: validRole }],
    flowDocuments: [
      { payload: co2EmissionV1, stateCode: 0, ownerUserId: ACTOR_A },
      { payload: conflictFlowAdded, stateCode: 0, ownerUserId: ACTOR_A },
    ],
    referenceDocuments: standardUnitChain,
    scope: makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payload: actorDraftBg,
        },
      ],
    }),
    priorReport: editorReady as unknown as JsonObject,
  });
  assert.equal(conflictAdded.freshness?.reusable, false);
  assert.ok(conflictAdded.freshness?.staleReasons.includes('reference_evidence_stale'));

  // Direct freshness checks for schema/rule/worker/scope/digest drift.
  assert.equal(verifyElementaryFlowDirectionReportFreshness({}, editorReady).reusable, false);
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        scopeIdentity: { ...editorReady.scopeIdentity, projectRef: 'other' },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        scopeIdentity: { ...editorReady.scopeIdentity, actorUserId: ACTOR_B },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        scopeIdentity: { ...editorReady.scopeIdentity, manifestId: 'other' },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: {
          ...editorReady.inputHashes,
          referenceDocuments: [],
        },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: {
          ...editorReady.inputHashes,
          referenceDocuments: undefined,
        },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: {
          ...editorReady.inputHashes,
          scopeDeclaredManifestSha256: undefined,
        },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: {
          ...editorReady.inputHashes,
          backgroundDeclaredPayloadHashes: undefined,
        },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: {
          ...editorReady.inputHashes,
          scopeIncompletenessReasons: undefined,
        },
      },
      editorReady,
    ).reusable,
    false,
  );
  assert.equal(
    verifyElementaryFlowDirectionReportFreshness(
      {
        ...(editorReady as unknown as JsonObject),
        inputHashes: { ...editorReady.inputHashes, reportInputDigest: staleSha },
      },
      editorReady,
    ).staleReasons[0],
    'report_input_digest_mismatch',
  );
});

test('AC5 & Codex P1 #8 + P2 #12: determinism, strict input rejection (exit 2), scope-qualified validation paths, and CLI commands', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tiangong-efd-'));
  try {
    const refProductFlow = businessProcessReferenceFlow();
    const baseProc = businessFixture('process');
    const baseRoot = baseProc.processDataSet as JsonObject;
    ((baseRoot.processInformation as JsonObject).dataSetInformation as JsonObject)['common:UUID'] =
      PROC_1;
    ((baseRoot.administrativeInformation as JsonObject).publicationAndOwnership as JsonObject)[
      'common:dataSetVersion'
    ] = '01.00.000';
    const refExchange = ((baseRoot.exchanges as JsonObject).exchange as JsonObject[])[0]!;
    const validProc = structuredClone(baseProc);
    ((validProc.processDataSet as JsonObject).exchanges as JsonObject).exchange = [
      refExchange,
      {
        ...structuredClone(refExchange),
        '@dataSetInternalID': '2',
        quantitativeReference: false,
        referenceToFlowDataSet: {
          '@type': 'flow data set',
          '@refObjectId': FLOW_EMISSION,
          '@version': '01.00.000',
          '@uri': `../flow-data-set/${FLOW_EMISSION}.xml`,
          'common:shortDescription': { '@xml:lang': 'en', '#text': 'Carbon dioxide' },
        },
        exchangeDirection: 'Output',
        meanAmount: '2.4',
        resultingAmount: '2.4',
      },
    ];
    populateGeneratedProcessFlowNames(validProc, [
      {
        uuid: '22222222-2222-4222-8222-222222222222',
        version: '01.00.000',
        document: refProductFlow,
      },
      { uuid: FLOW_EMISSION, version: '01.00.000', document: co2EmissionV1 },
    ]);
    const validSha = sha256Json(validProc);
    const validRoles = [
      {
        exchangeInternalId: '2',
        candidateSha256: validSha,
        sourceRole: 'emission',
        sourceEvidenceRef: EV_REF,
      },
    ];
    const badProc = makeDirectionProcess(PROC_2, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '1.2',
      }),
    ]);
    const scope = makeScope();
    const runA = analyzeElementaryFlowDirections({
      candidates: [{ payload: badProc }, { payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const runB = analyzeElementaryFlowDirections({
      candidates: [{ payload: badProc }, { payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [refProductFlow, co2EmissionV1],
      referenceDocuments: [...standardUnitChain].reverse(),
      scope,
    });
    assert.deepEqual(runA, runB);

    // P2 #12: Integrated validation qualifies background conflict path instead of blaming candidate exchange /0!
    const bgBadAmt = makeDirectionProcess(PROC_BG_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: 'bad',
      }),
    ]);
    const valBgErr = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: validProc,
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: [co2EmissionV1, refProductFlow, ...standardUnitChain],
      elementaryDirections: {
        enabled: true,
        intended_roles: validRoles,
        scope: makeScope({
          entries: [
            {
              processId: PROC_BG_1,
              processVersion: '01.00.000',
              stateCode: 100,
              payload: bgBadAmt,
            },
          ],
        }),
      },
    });
    assert.equal(valBgErr.rows[0]?.status, 'invalid');
    const bgIssue = valBgErr.rows[0]?.issues.find((i) => i.code === 'invalid_exchange_amount');
    assert.equal(
      bgIssue?.path,
      `scope:background/${PROC_BG_1}@01.00.000/processDataSet/exchanges/exchange/0`,
    );

    // Candidate defect without exchangePath falls back cleanly to processDataSet (duplicate intendedRole binding).
    const valCandDup = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: validProc,
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: [co2EmissionV1, refProductFlow, ...standardUnitChain],
      elementaryDirections: {
        enabled: true,
        intended_roles: [...validRoles, ...validRoles],
        scope,
      },
    });
    assert.ok(
      valCandDup.rows[0]?.issues.some(
        (i) => i.code === 'duplicate_intended_role_binding' && i.path === 'processDataSet',
      ),
    );

    // CLI dataset process check-elementary-directions & validate --elementary-directions.
    const readyReqPath = path.join(dir, 'ready-req.json');
    const readyOutPath = path.join(dir, 'ready-out.json');
    fs.writeFileSync(
      readyReqPath,
      JSON.stringify({
        candidates: [{ payload: validProc, intendedRoles: validRoles }],
        flowDocuments: [co2EmissionV1, refProductFlow],
        referenceDocuments: standardUnitChain,
        scope,
        expectedRuleVersion: ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
        expectedWorkerContractVersion: WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
      }),
    );
    const deps = {
      env: {},
      dotEnvStatus: { loaded: false, path: '', count: 0 },
      fetchImpl: async () => new Response('{}', { status: 200 }),
    };
    const cliReady = await executeCli(
      [
        'dataset',
        'process',
        'check-elementary-directions',
        '--input',
        readyReqPath,
        '--output',
        readyOutPath,
        '--json',
      ],
      deps,
    );
    assert.equal(cliReady.exitCode, 0);
    assert.equal(JSON.parse(cliReady.stdout).outcome, 'elementary_directions_ready');
    assert.equal(JSON.parse(fs.readFileSync(readyOutPath, 'utf8')).status, 'ready');

    const failReqPath = path.join(dir, 'fail-req.json');
    fs.writeFileSync(
      failReqPath,
      JSON.stringify({
        candidates: [{ payload: badProc, source: 'bad.json' }],
        flowDocuments: [co2EmissionV1],
        referenceDocuments: standardUnitChain,
        scope,
      }),
    );
    const cliFail = await executeCli(
      ['dataset', 'process', 'check-elementary-directions', '--input', failReqPath, '--json'],
      deps,
    );
    assert.equal(cliFail.exitCode, 1);
    assert.equal(JSON.parse(cliFail.stdout).error.code, 'ELEMENTARY_FLOW_DIRECTION_BLOCKED');

    const partialReqPath = path.join(dir, 'partial-req.json');
    fs.writeFileSync(
      partialReqPath,
      JSON.stringify({
        candidates: [validProc],
        flowDocuments: [co2EmissionV1, refProductFlow],
        referenceDocuments: standardUnitChain,
      }),
    );
    const cliPartial = await executeCli(
      ['dataset', 'process', 'check-elementary-directions', '--input', partialReqPath, '--json'],
      deps,
    );
    assert.equal(cliPartial.exitCode, 1);
    assert.equal(JSON.parse(cliPartial.stdout).status, 'partial');

    const helpIo = await executeCli(
      ['dataset', 'process', 'check-elementary-directions', '--help', '--json'],
      deps,
    );
    assert.equal(helpIo.exitCode, 0);

    const procPath = path.join(dir, 'proc.json');
    const refsPath = path.join(dir, 'refs.json');
    const scopePath = path.join(dir, 'scope.json');
    const bindingsPath = path.join(dir, 'bindings.json');
    const valOutPath = path.join(dir, 'val-out.json');
    fs.writeFileSync(procPath, JSON.stringify(validProc));
    fs.writeFileSync(
      refsPath,
      JSON.stringify({ documents: [co2EmissionV1, refProductFlow, ...standardUnitChain] }),
    );
    fs.writeFileSync(scopePath, JSON.stringify(scope));
    fs.writeFileSync(
      bindingsPath,
      JSON.stringify({
        expectedSha256: validSha,
        intendedRoles: validRoles,
        reviewedDecisions: [
          {
            exchangeInternalId: '2',
            candidateSha256: validSha,
            flowId: FLOW_EMISSION,
            flowVersion: '01.00.000',
            decision: 'verified',
            rationale: 'checked',
            reviewedBy: ACTOR_A,
          },
        ],
        expectedRuleVersion: ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
        expectedWorkerContractVersion: WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
      }),
    );
    const cliVal = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        procPath,
        '--reference-documents',
        refsPath,
        '--elementary-directions',
        '--elementary-direction-scope',
        scopePath,
        '--elementary-direction-bindings',
        bindingsPath,
        '--output',
        valOutPath,
        '--json',
      ],
      deps,
    );
    assert.equal(cliVal.exitCode, 0);
    assert.equal(JSON.parse(cliVal.stdout).data.validation.status, 'passed');

    const bindingsPriorPath = path.join(dir, 'bindings-prior.json');
    fs.writeFileSync(
      bindingsPriorPath,
      JSON.stringify({
        expectedSha256: validSha,
        intendedRoles: validRoles,
        priorReport: JSON.parse(fs.readFileSync(readyOutPath, 'utf8')),
      }),
    );
    const cliValPrior = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        procPath,
        '--reference-documents',
        refsPath,
        '--elementary-directions',
        '--elementary-direction-scope',
        scopePath,
        '--elementary-direction-bindings',
        bindingsPriorPath,
        '--json',
      ],
      deps,
    );
    assert.equal(cliValPrior.exitCode, 1);
    assert.equal(
      JSON.parse(cliValPrior.stdout).data.validation.elementary_flow_directions.freshness.reusable,
      false,
    );

    const cliValIncomplete = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        procPath,
        '--reference-documents',
        refsPath,
        '--elementary-directions',
        '--json',
      ],
      deps,
    );
    assert.equal(cliValIncomplete.exitCode, 1);
    assert.equal(JSON.parse(cliValIncomplete.stdout).data.validation.status, 'incomplete');

    // Option guards (exit 2).
    assert.equal(
      (
        await executeCli(
          [
            'dataset',
            'process',
            'validate',
            '--input',
            procPath,
            '--elementary-direction-scope',
            scopePath,
            '--json',
          ],
          deps,
        )
      ).exitCode,
      2,
    );
    assert.equal(
      (
        await executeCli(
          ['dataset', 'flow', 'validate', '--input', procPath, '--elementary-directions', '--json'],
          deps,
        )
      ).exitCode,
      2,
    );
    assert.equal(
      (
        await executeCli(
          [
            'dataset',
            'process',
            'validate',
            '--input',
            procPath,
            '--checks',
            'schema',
            '--elementary-directions',
            '--json',
          ],
          deps,
        )
      ).exitCode,
      2,
    );

    // P1 #8: Malformed standalone requests MUST fail with exit 2 (never ready/admissible!).
    const malformedEmptyPath = path.join(dir, 'malformed-empty.json');
    fs.writeFileSync(malformedEmptyPath, JSON.stringify({ candidates: [{ payload: {} }], scope }));
    assert.equal(
      (
        await executeCli(
          [
            'dataset',
            'process',
            'check-elementary-directions',
            '--input',
            malformedEmptyPath,
            '--json',
          ],
          deps,
        )
      ).exitCode,
      2,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [{ ...validProc, expectedSha256: '0'.repeat(64) }],
          scope,
        }),
      /sibling wrapper/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [{ payload: validProc, extra: 1 }],
          scope,
        }),
      /unsupported field/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [{ payload: validProc, source: '' }],
          scope,
        }),
      /source/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [validProc],
          expectedRuleVersion: 123 as unknown as string,
          scope,
        }),
      /expectedRuleVersion/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [validProc],
          expectedWorkerContractVersion: 123 as unknown as string,
          scope,
        }),
      /expectedWorkerContractVersion/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [{ payload: { processDataSet: { exchanges: 'bad' } } }],
        }),
      /canonical UUID/,
    );
    const badExchanges = structuredClone(validProc);
    (badExchanges.processDataSet as JsonObject).exchanges = 'bad';
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [badExchanges] }),
      /exchanges/,
    );
    const badExchangeList = structuredClone(validProc);
    ((badExchangeList.processDataSet as JsonObject).exchanges as JsonObject).exchange = ['bad'];
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [badExchangeList] }),
      /exchange/,
    );
    const noExchanges = structuredClone(validProc);
    delete (noExchanges.processDataSet as JsonObject).exchanges;
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [noExchanges], scope }),
      /exchanges/,
    );
    const emptyExchangesObj = structuredClone(validProc);
    (emptyExchangesObj.processDataSet as JsonObject).exchanges = {};
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [emptyExchangesObj], scope }),
      /exchange/,
    );

    // Remaining parser guards & full optional paths.
    assert.throws(() => runElementaryFlowDirectionOperation({ unknown: 1 }), /Unsupported/);
    assert.throws(() => runElementaryFlowDirectionOperation({ candidates: [] }), /non-empty/);
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: ['bad'] }),
      /JSON object/,
    );
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [{}] }),
      /processDataSet/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [{ payload: validProc, expectedSha256: 'bad' }],
        }),
      /SHA-256/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({ candidates: [validProc], flowDocuments: ['bad'] }),
      /flowDocuments/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [validProc],
          referenceDocuments: ['bad'],
        }),
      /referenceDocuments/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [validProc],
          priorReport: 'bad' as unknown as JsonObject,
        }),
      /priorReport/,
    );
    assert.throws(() => parseElementaryFlowDirectionScope('bad'), /JSON object/);
    assert.throws(() => parseElementaryFlowDirectionScope({ extra: 1 }), /Unsupported scope/);
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'invalid',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          entries: [],
        }),
      /scopeKind/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          actorUserId: 123,
          entries: [],
        }),
      /actorUserId/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          manifestSha256: 'bad',
          entries: [],
        }),
      /manifestSha256/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          expectedBaselineSha256: 'bad',
          entries: [],
        }),
      /expectedBaselineSha256/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          incompletenessReasons: [123],
          entries: [],
        }),
      /incompletenessReasons/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          entries: [{}],
        }),
      /scope\.entries/,
    );
    const parsedMinimalScope = parseElementaryFlowDirectionScope({
      scopeKind: 'public_release',
      projectRef: 'p',
      manifestId: 'm',
      scanComplete: true,
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payload: validProc,
        },
        {
          processId: PROC_BG_2,
          processVersion: '01.00.000',
          stateCode: 0,
          ownerUserId: ACTOR_A,
          payloadSha256: validSha,
          payload: validProc,
        },
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          ownerUserId: null,
          payload: validProc,
        },
      ],
    });
    assert.equal(parsedMinimalScope.entries.length, 3);
    assert.throws(() => parseElementaryDirectionBindings('bad'), /JSON object/);
    assert.throws(() => parseElementaryDirectionBindings({ extra: 1 }), /Unsupported/);
    assert.throws(() => parseElementaryDirectionBindings({ expectedSha256: 'bad' }), /SHA-256/);
    assert.throws(() => parseElementaryDirectionBindings({ intendedRoles: [{}] }), /intendedRoles/);
    assert.throws(
      () => parseElementaryDirectionBindings({ reviewedDecisions: [{}] }),
      /reviewedDecisions/,
    );
    assert.throws(
      () => parseElementaryDirectionBindings({ expectedRuleVersion: '' }),
      /expectedRuleVersion/,
    );
    assert.throws(
      () => parseElementaryDirectionBindings({ expectedWorkerContractVersion: '' }),
      /expectedWorkerContractVersion/,
    );
    assert.throws(() => parseElementaryDirectionBindings({ priorReport: 'bad' }), /priorReport/);
    assert.ok(parseElementaryDirectionBindings({ priorReport: {} }).prior_report);

    // Full optional fields through runElementaryFlowDirectionOperation + edge cases (numeric QR/ID, single exchange, Other flow, stale+conflict).
    const fullScope = makeScope({
      scopeKind: 'editor',
      actorUserId: ACTOR_A,
      expectedBaselineSha256: computeScopeManifestSha256({
        scopeKind: 'editor',
        projectRef: 'proj-lca-test',
        actorUserId: ACTOR_A,
        manifestId: 'manifest-001',
        scanComplete: true,
        entries: [],
      }),
      incompletenessReasons: [],
      entries: [],
    });
    const fullOp = runElementaryFlowDirectionOperation({
      candidates: [
        {
          payload: validProc,
          source: 'full.json',
          expectedSha256: validSha,
          intendedRoles: validRoles,
          reviewedDecisions: [
            {
              exchangeInternalId: '2',
              candidateSha256: validSha,
              flowId: FLOW_EMISSION,
              flowVersion: '01.00.000',
              decision: 'verified',
              rationale: 'checked',
              reviewedBy: ACTOR_A,
            },
          ],
        },
      ],
      referenceDocuments: [co2EmissionV1, refProductFlow, ...standardUnitChain],
      scope: fullScope,
      priorReport: JSON.parse(fs.readFileSync(readyOutPath, 'utf8')),
    });
    assert.equal(fullOp.freshness?.reusable, false);

    // Numeric QR, single-object exchange, missing ref, Other flow, stale+conflict, scanComplete=false without reasons.
    const singleExch = makeDirectionProcess(PROC_1, '01.00.000', []);
    (
      (singleExch.processDataSet as JsonObject).processInformation as JsonObject
    ).quantitativeReference = {
      '@type': 'Reference flow(s)',
      referenceToReferenceFlow: 1,
    };
    ((singleExch.processDataSet as JsonObject).exchanges as JsonObject).exchange = {
      '@dataSetInternalID': 1,
      referenceToFlowDataSet: {
        '@type': 'flow data set',
        '@refObjectId': 'ffffffff-ffff-4fff-8fff-ffffffffffff',
        '@version': '01.00.000',
      },
      exchangeDirection: 123,
      resultingAmount: '1',
    };
    const otherFlow = makeElementaryFlow({
      id: 'ffffffff-ffff-4fff-8fff-ffffffffffff',
      version: '01.00.000',
      typeOfDataSet: 'Other flow',
    });
    const staleConflict = makeDirectionProcess(PROC_2, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '1',
      }),
    ]);
    const edgeRep = analyzeElementaryFlowDirections({
      candidates: [
        { payload: {} },
        { payload: makeDirectionProcess(PROC_1, '01.00.000', [{}]) },
        { payload: { processDataSet: { exchanges: { exchange: [{}] } } } },
        { payload: singleExch },
        { payload: staleConflict, expectedSha256: '0'.repeat(64) },
      ],
      flowDocuments: [co2EmissionV1, otherFlow],
      referenceDocuments: standardUnitChain,
      scope: {
        scopeKind: 'public_release',
        projectRef: 'p',
        manifestId: 'm',
        scanComplete: false,
        entries: [],
      },
    });
    assert.equal(edgeRep.candidates[4]?.admissionStatus, 'blocked_stale_input');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('Codex Round 2 regressions (7 P1 + 5 P2 + 1 P3): nested visibility, competing wrappers, malformed background, zero-amount capture, allocation attacks, freshness drift, exact ref chains, offline guard, duplicate IDs, subcompartments, and diagnostic ordering', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tiangong-efd-r2-'));
  try {
    const validProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '2',
      }),
    ]);
    const validSha = sha256Json(validProc);
    const validRole = [
      {
        exchangeInternalId: '1',
        candidateSha256: validSha,
        sourceRole: 'emission',
        sourceEvidenceRef: EV_REF,
      },
    ];
    const defectiveProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '2',
      }),
    ]);

    // P1 #1: Nested evidence envelopes (state_code=0 inside payload) and conflicting aliases MUST block!
    const nestedDraftFlowRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRole }],
      flowDocuments: [
        {
          payload: {
            state_code: 0,
            user_id: ACTOR_B,
            json_ordered: co2EmissionV1,
          },
        },
      ],
      referenceDocuments: [
        { payload: { state_code: 0, user_id: ACTOR_B, json_ordered: fpMass } },
        { payload: { stateCode: 100, state_code: 0, json_ordered: ugMass } },
        { payload: { ownerUserId: ACTOR_A, user_id: ACTOR_B, json_ordered: ugMass } },
        {
          payload: { expectedSha256: '0'.repeat(64), json_ordered: ugMass },
          expectedSha256: '1'.repeat(64),
        },
        { payload: { payload: { payload: { payload: ugMass } } } },
      ],
      scope: makeScope({
        scopeKind: 'public_release',
        entries: [
          {
            processId: PROC_BG_1,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: {
              state_code: 0,
              user_id: ACTOR_B,
              json_ordered: makeDirectionProcess(PROC_BG_1, '01.00.000', []),
            },
          },
          {
            processId: PROC_BG_2,
            processVersion: '01.00.000',
            stateCode: 100,
            ownerUserId: ACTOR_A,
            payload: {
              user_id: ACTOR_B,
              json_ordered: makeDirectionProcess(PROC_BG_2, '01.00.000', []),
            },
          },
        ],
      }),
    });
    assert.equal(nestedDraftFlowRep.status, 'blocked');
    const nestedCodes = new Set(nestedDraftFlowRep.findings.map((f) => f.code));
    assert.ok(nestedCodes.has('out_of_scope_flow_reference'));
    assert.ok(nestedCodes.has('out_of_scope_reference'));
    assert.ok(nestedCodes.has('evidence_state_code_conflict'));
    assert.ok(nestedCodes.has('evidence_owner_conflict'));
    assert.ok(nestedCodes.has('evidence_expected_sha256_invalid'));
    assert.ok(nestedCodes.has('evidence_envelope_ambiguous'));
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'public_release',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          entries: [
            {
              processId: PROC_BG_1,
              processVersion: '01.00.000',
              stateCode: 100,
              payload: { state_code: 0, json_ordered: validProc },
            },
          ],
        }),
      /state_code/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          actorUserId: ACTOR_A,
          manifestId: 'm',
          scanComplete: true,
          entries: [
            {
              processId: PROC_BG_1,
              processVersion: '01.00.000',
              stateCode: 0,
              ownerUserId: ACTOR_A,
              payload: { user_id: ACTOR_B, json_ordered: validProc },
            },
          ],
        }),
      /owner/,
    );

    // P1 #2: Competing payload representations ({ processDataSet, json_ordered }) rejected with exit 2 AND blocked in analyzer!
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [
            {
              payload: {
                processDataSet: defectiveProc.processDataSet,
                json_ordered: {},
              },
            },
          ],
          scope: makeScope(),
        }),
      /ambiguous/,
    );
    const competingDirect = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: {
            processDataSet: defectiveProc.processDataSet,
            json_ordered: {},
          },
        },
      ],
      flowDocuments: [co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope: makeScope(),
    });
    assert.equal(competingDirect.status, 'blocked');
    assert.equal(competingDirect.candidates[0]?.admissionStatus, 'blocked_candidate_defect');
    assert.ok(competingDirect.findings.some((f) => f.code === 'process_structure_malformed'));

    // P1 #3: Malformed background exchanges ([null]) rejected with exit 2 in scope parser AND blocked preserving index in analyzer!
    const bgWithNullExchange = makeDirectionProcess(PROC_BG_1, '01.00.000', [
      null as unknown as JsonObject,
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '1',
      }),
    ]);
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'public_release',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          entries: [
            {
              processId: PROC_BG_1,
              processVersion: '01.00.000',
              stateCode: 100,
              payload: bgWithNullExchange,
            },
          ],
        }),
      /exchange/,
    );
    const bgBadStruct = makeDirectionProcess(PROC_BG_2, '01.00.000', []);
    (bgBadStruct.processDataSet as JsonObject).exchanges = 'bad';
    const bgBadExchScalar = makeDirectionProcess(PROC_3, '01.00.000', []);
    (bgBadExchScalar.processDataSet as JsonObject).exchanges = { exchange: 'bad' };
    const bgNumericId = makeDirectionProcess(PROC_2, '01.00.000', [
      {
        ...makeExchange({
          internalId: '1',
          flowId: FLOW_EMISSION,
          flowVersion: '01.00.000',
          direction: 'Output',
          amount: '1',
        }),
        '@dataSetInternalID': 1,
      },
    ]);
    const bgNullDirect = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRole }],
      flowDocuments: [co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope: makeScope({
        entries: [
          {
            processId: PROC_BG_1,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: bgWithNullExchange,
          },
          {
            processId: PROC_BG_2,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: bgBadStruct,
          },
          {
            processId: PROC_3,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: bgBadExchScalar,
          },
          {
            processId: PROC_2,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: bgNumericId,
          },
        ],
      }),
    });
    assert.equal(bgNullDirect.status, 'blocked');
    assert.ok(
      bgNullDirect.findings.some(
        (f) =>
          f.code === 'exchange_entry_malformed' &&
          f.locators[0]?.exchangePath === '/processDataSet/exchanges/exchange/0',
      ),
    );
    assert.ok(
      bgNullDirect.findings.some(
        (f) =>
          f.code === 'elementary_direction_mismatch' &&
          f.locators[0]?.exchangePath === '/processDataSet/exchanges/exchange/1',
      ),
    );
    assert.ok(
      bgNullDirect.findings.some(
        (f) => f.code === 'process_structure_malformed' && f.category === 'background_conflict',
      ),
    );

    // P1 #4: Zero-amount CO2 capture with wrong direction (Emission Input 0 or Resource Output 0) MUST block as elementary_direction_mismatch!
    const zeroCaptureWrongDir = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '0',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_RESOURCE,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '0',
      }),
    ]);
    const zeroCapSha = sha256Json(zeroCaptureWrongDir);
    const zeroCapRep = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: zeroCaptureWrongDir,
          intendedRoles: [
            {
              exchangeInternalId: '1',
              candidateSha256: zeroCapSha,
              sourceRole: 'co2_capture_uptake',
              sourceEvidenceRef: EV_REF,
            },
            {
              exchangeInternalId: '2',
              candidateSha256: zeroCapSha,
              sourceRole: 'co2_capture_uptake',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, co2AirResource],
      referenceDocuments: standardUnitChain,
      scope: makeScope(),
    });
    assert.equal(zeroCapRep.status, 'blocked');
    assert.equal(
      zeroCapRep.findings.filter((f) => f.code === 'elementary_direction_mismatch').length,
      2,
    );

    // P1 #5: Duplicate allocation targets cannot suppress an active Emission Input defect!
    const dupAllocAttack = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '5',
        allocations: {
          allocation: [
            { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '100' },
            { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '0' },
          ],
        },
      }),
    ]);
    const dupAllocRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: dupAllocAttack }],
      flowDocuments: [co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope: makeScope(),
    });
    assert.equal(dupAllocRep.status, 'blocked');
    assert.ok(dupAllocRep.findings.some((f) => f.code === 'invalid_exchange_amount'));

    // P1 #6: Freshness MUST invalidate on scope.manifestSha256, scope.expectedBaselineSha256, bg payloadSha256, wrapped expectedSha256, or scanComplete=true + incompletenessReasons!
    const bgClean = makeDirectionProcess(PROC_BG_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    const bgCleanSha = sha256Json(bgClean);
    const baseScope = makeScope({
      entries: [
        {
          processId: PROC_BG_1,
          processVersion: '01.00.000',
          stateCode: 100,
          payloadSha256: bgCleanSha,
          payload: bgClean,
        },
      ],
    });
    const priorReady = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRole }],
      flowDocuments: [{ payload: co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) }],
      referenceDocuments: standardUnitChain,
      scope: baseScope,
    });
    assert.equal(priorReady.status, 'ready');
    const badSha = 'f'.repeat(64);
    const driftCases = [
      analyzeElementaryFlowDirections({
        candidates: [{ payload: validProc, intendedRoles: validRole }],
        flowDocuments: [{ payload: co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) }],
        referenceDocuments: standardUnitChain,
        scope: { ...baseScope, manifestSha256: badSha },
        priorReport: priorReady as unknown as JsonObject,
      }),
      analyzeElementaryFlowDirections({
        candidates: [{ payload: validProc, intendedRoles: validRole }],
        flowDocuments: [{ payload: co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) }],
        referenceDocuments: standardUnitChain,
        scope: { ...baseScope, expectedBaselineSha256: badSha },
        priorReport: priorReady as unknown as JsonObject,
      }),
      analyzeElementaryFlowDirections({
        candidates: [{ payload: validProc, intendedRoles: validRole }],
        flowDocuments: [{ payload: co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) }],
        referenceDocuments: standardUnitChain,
        scope: {
          ...baseScope,
          entries: [{ ...baseScope.entries[0]!, payloadSha256: badSha }],
        },
        priorReport: priorReady as unknown as JsonObject,
      }),
      analyzeElementaryFlowDirections({
        candidates: [{ payload: validProc, intendedRoles: validRole }],
        flowDocuments: [{ payload: co2EmissionV1, expectedSha256: badSha }],
        referenceDocuments: standardUnitChain,
        scope: baseScope,
        priorReport: priorReady as unknown as JsonObject,
      }),
      analyzeElementaryFlowDirections({
        candidates: [{ payload: validProc, intendedRoles: validRole }],
        flowDocuments: [{ payload: co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) }],
        referenceDocuments: standardUnitChain,
        scope: { ...baseScope, scanComplete: true, incompletenessReasons: ['partial_page'] },
        priorReport: priorReady as unknown as JsonObject,
      }),
    ];
    for (const drift of driftCases) {
      assert.equal(drift.status, 'blocked');
      assert.notEqual(
        drift.inputHashes.reportInputDigest,
        priorReady.inputHashes.reportInputDigest,
      );
      assert.equal(drift.freshness?.reusable, false);
    }

    // P1 #7 + P3 #13: Non-UUID/non-version Flow ref & missing version with invalid direction/amount emits ALL diagnostics!
    const badRefAndObs = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: 'not-a-uuid',
        flowVersion: 'any',
        direction: 'bad_dir',
        amount: 'NaN',
      }),
    ]);
    const badRefRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: badRefAndObs }],
      flowDocuments: [makeElementaryFlow({ id: 'not-a-uuid', version: 'any' })],
      referenceDocuments: standardUnitChain,
      scope: makeScope(),
    });
    const badRefCodes = new Set(badRefRep.findings.map((f) => f.code));
    assert.ok(badRefCodes.has('unsupported_exchange_direction'));
    assert.ok(badRefCodes.has('invalid_exchange_amount'));
    assert.ok(badRefCodes.has('exchange_flow_reference_incomplete'));
    assert.ok(badRefCodes.has('flow_evidence_identity_missing'));

    // P2 #9: Duplicate exchange @dataSetInternalID blocks both candidate and background!
    const dupIdCand = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '2',
      }),
    ]);
    const dupIdBg = makeDirectionProcess(PROC_BG_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '2',
      }),
    ]);
    const dupIdRep = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: dupIdCand,
          intendedRoles: [
            {
              exchangeInternalId: '2',
              candidateSha256: sha256Json(dupIdCand),
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, productSteel],
      referenceDocuments: standardUnitChain,
      scope: makeScope({
        entries: [
          {
            processId: PROC_BG_1,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: dupIdBg,
          },
        ],
      }),
    });
    assert.equal(dupIdRep.status, 'blocked');
    assert.ok(
      dupIdRep.findings.some(
        (f) =>
          f.code === 'duplicate_exchange_internal_id' && f.category === 'candidate_semantic_defect',
      ),
    );
    assert.ok(
      dupIdRep.findings.some(
        (f) => f.code === 'duplicate_exchange_internal_id' && f.category === 'background_conflict',
      ),
    );

    // P2 #8 + P2 #11: Offline guard (--checks business,references --elementary-directions -> exit 2, 0 fetch calls), malformed evidence ({ payload: "bad" } -> exit 2), and integrated { processDataSet: {} } / exchange: [null] NEVER return ready/admissible!
    let fetchCalls = 0;
    const offlineDeps = {
      env: {},
      dotEnvStatus: { loaded: false, path: '', count: 0 },
      fetchImpl: async () => {
        fetchCalls += 1;
        return new Response('{}', { status: 200 });
      },
    };
    const procFile = path.join(dir, 'proc.json');
    const badRefFile = path.join(dir, 'bad-refs.json');
    const competingProcFile = path.join(dir, 'competing-proc.json');
    const emptyProcFile = path.join(dir, 'empty-proc.json');
    const badExchFile = path.join(dir, 'bad-exch.json');
    fs.writeFileSync(procFile, JSON.stringify(validProc));
    fs.writeFileSync(badRefFile, JSON.stringify({ documents: [{ payload: 'bad' }] }));
    fs.writeFileSync(
      competingProcFile,
      JSON.stringify({ processDataSet: defectiveProc.processDataSet, json_ordered: validProc }),
    );
    fs.writeFileSync(emptyProcFile, JSON.stringify({ processDataSet: {} }));
    fs.writeFileSync(
      badExchFile,
      JSON.stringify(makeDirectionProcess(PROC_1, '01.00.000', [null as unknown as JsonObject])),
    );

    const offlineReject = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        procFile,
        '--checks',
        'business,references',
        '--elementary-directions',
        '--json',
      ],
      offlineDeps,
    );
    assert.equal(offlineReject.exitCode, 2);
    assert.equal(fetchCalls, 0);

    const badRefCli = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        procFile,
        '--reference-documents',
        badRefFile,
        '--elementary-directions',
        '--json',
      ],
      offlineDeps,
    );
    assert.equal(badRefCli.exitCode, 2);

    const competingCli = await executeCli(
      [
        'dataset',
        'process',
        'validate',
        '--input',
        competingProcFile,
        '--elementary-directions',
        '--json',
      ],
      offlineDeps,
    );
    assert.equal(competingCli.exitCode, 2);

    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [validProc],
          flowDocuments: [{ payload: 'bad' as unknown as JsonObject }],
        }),
      /malformed/,
    );

    const integratedEmpty = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: { processDataSet: {} },
      elementaryDirections: { enabled: true, scope: makeScope() },
    });
    assert.equal(integratedEmpty.rows[0]?.status, 'invalid');
    assert.equal(
      (integratedEmpty.rows[0]?.elementary_flow_directions as JsonObject)?.status,
      'blocked',
    );
    const integratedNullExch = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: makeDirectionProcess(PROC_1, '01.00.000', [null as unknown as JsonObject]),
      elementaryDirections: { enabled: true, scope: makeScope() },
    });
    assert.equal(integratedNullExch.rows[0]?.status, 'invalid');
    assert.equal(
      (integratedNullExch.rows[0]?.elementary_flow_directions as JsonObject)?.status,
      'blocked',
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('Codex Round 3 regressions (6 P1 + 6 P2): competing rows/wrappers, candidate visibility & nested sha256, elementary allocation target, hex perc, empty inventory, zero wrong-dir, legacy output shares & ref factor, blank IDs, integrated ok/counts, mixed-type propagation, duplicate order & freshness, exact tokens', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tiangong-efd-r3-'));
  try {
    const refProductFlow = businessProcessReferenceFlow();
    const baseProc = businessFixture('process');
    const baseRoot = baseProc.processDataSet as JsonObject;
    ((baseRoot.processInformation as JsonObject).dataSetInformation as JsonObject)['common:UUID'] =
      PROC_1;
    ((baseRoot.administrativeInformation as JsonObject).publicationAndOwnership as JsonObject)[
      'common:dataSetVersion'
    ] = '01.00.000';
    const refExchange = ((baseRoot.exchanges as JsonObject).exchange as JsonObject[])[0]!;
    const validProc = structuredClone(baseProc);
    ((validProc.processDataSet as JsonObject).exchanges as JsonObject).exchange = [
      refExchange,
      {
        ...structuredClone(refExchange),
        '@dataSetInternalID': '2',
        quantitativeReference: false,
        referenceToFlowDataSet: {
          '@type': 'flow data set',
          '@refObjectId': FLOW_EMISSION,
          '@version': '01.00.000',
          '@uri': `../flow-data-set/${FLOW_EMISSION}.xml`,
          'common:shortDescription': { '@xml:lang': 'en', '#text': 'Carbon dioxide' },
        },
        exchangeDirection: 'Output',
        meanAmount: '2.4',
        resultingAmount: '2.4',
      },
    ];
    populateGeneratedProcessFlowNames(validProc, [
      {
        uuid: '22222222-2222-4222-8222-222222222222',
        version: '01.00.000',
        document: refProductFlow,
      },
      { uuid: FLOW_EMISSION, version: '01.00.000', document: co2EmissionV1 },
    ]);
    const validSha = sha256Json(validProc);
    const validRoles = [
      {
        exchangeInternalId: '2',
        candidateSha256: validSha,
        sourceRole: 'emission',
        sourceEvidenceRef: EV_REF,
      },
    ];
    const defectiveProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '2',
      }),
    ]);
    const scope = makeScope();
    const offlineDeps = {
      env: {},
      dotEnvStatus: { loaded: false, path: '', count: 0 },
      fetchImpl: async () => new Response('{}', { status: 200 }),
    };

    // P1 #1: Competing `rows`, `contact`, `source`, `lifecyclemodel`, `flowDataSet` MUST be rejected with exit 2 before row materialization!
    for (const extraKey of [
      'rows',
      'contact',
      'source',
      'lifecyclemodel',
      'flowDataSet',
    ] as const) {
      const competing = {
        processDataSet: defectiveProc.processDataSet,
        [extraKey]: extraKey === 'rows' ? [validProc] : validProc,
      };
      const file = path.join(dir, `competing-${extraKey}.json`);
      fs.writeFileSync(file, JSON.stringify(competing));
      const res = await executeCli(
        ['dataset', 'process', 'validate', '--input', file, '--elementary-directions', '--json'],
        offlineDeps,
      );
      assert.equal(res.exitCode, 2, `expected exit 2 for competing key ${extraKey}`);
      await assert.rejects(
        () =>
          runDatasetValidate({
            inputPath: '<mem>',
            type: 'process',
            rawInput: competing,
            elementaryDirections: { enabled: true, scope },
          }),
        /competing/,
      );
    }

    // P1 #2: Candidate visibility & nested Process expectedSha256 preserved, reconciled, and enforced!
    const wrappedDraftCand = {
      state_code: 0,
      user_id: ACTOR_B,
      json_ordered: validProc,
    };
    const candVisRep = runElementaryFlowDirectionOperation({
      candidates: [{ payload: wrappedDraftCand, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(candVisRep.status, 'blocked');
    assert.equal(candVisRep.candidates[0]?.admissionStatus, 'blocked_stale_input');
    assert.ok(candVisRep.findings.some((f) => f.code === 'public_scope_contains_non_published'));
    const candMatchingMeta = runElementaryFlowDirectionOperation({
      candidates: [
        {
          payload: {
            state_code: 100,
            user_id: ACTOR_A,
            expectedSha256: validSha,
            json_ordered: validProc,
          },
          stateCode: 100,
          ownerUserId: ACTOR_A,
          expectedSha256: validSha,
          intendedRoles: validRoles,
        },
      ],
      referenceDocuments: [co2EmissionV1, refProductFlow, ...standardUnitChain],
      scope,
      expectedRuleVersion: ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
      expectedWorkerContractVersion: WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
    });
    assert.equal(candMatchingMeta.status, 'ready');
    const singleObjProc = structuredClone(baseProc);
    ((singleObjProc.processDataSet as JsonObject).exchanges as JsonObject).exchange = refExchange;
    assert.equal(
      runElementaryFlowDirectionOperation({
        candidates: [singleObjProc],
        flowDocuments: [refProductFlow],
        referenceDocuments: standardUnitChain,
        scope,
      }).status,
      'ready',
    );
    assert.equal(
      runElementaryFlowDirectionOperation({
        candidates: [
          { payload: validProc, stateCode: 100, ownerUserId: ACTOR_A, intendedRoles: validRoles },
        ],
        flowDocuments: [co2EmissionV1, refProductFlow],
        scope,
      }).status,
      'blocked',
    );

    const nestedZeroShaCand = {
      expectedSha256: '0'.repeat(64),
      json_ordered: validProc,
    };
    const nestedZeroRep = runElementaryFlowDirectionOperation({
      candidates: [{ payload: nestedZeroShaCand, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(nestedZeroRep.status, 'blocked');
    assert.ok(nestedZeroRep.findings.some((f) => f.code === 'candidate_hash_stale'));

    const nestedOneShaCand = {
      expectedSha256: '1'.repeat(64),
      json_ordered: validProc,
    };
    const nestedOneRep = runElementaryFlowDirectionOperation({
      candidates: [{ payload: nestedOneShaCand, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
      priorReport: nestedZeroRep as unknown as JsonObject,
    });
    assert.notEqual(
      nestedOneRep.inputHashes.reportInputDigest,
      nestedZeroRep.inputHashes.reportInputDigest,
    );
    assert.equal(nestedOneRep.freshness?.reusable, false);

    // Background nested expectedSha256 preserved & enforced.
    const bgValid = makeDirectionProcess(PROC_BG_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    const bgNestedBadSha = runElementaryFlowDirectionOperation({
      candidates: [{ payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow, productSteel],
      referenceDocuments: standardUnitChain,
      scope: {
        ...makeScope(),
        entries: [
          {
            processId: PROC_BG_1,
            processVersion: '01.00.000',
            stateCode: 100,
            payload: { expectedSha256: '0'.repeat(64), json_ordered: bgValid },
          },
        ],
      },
    });
    assert.equal(bgNestedBadSha.status, 'blocked');
    assert.ok(bgNestedBadSha.findings.some((f) => f.code === 'selected_baseline_drift'));

    // Conflict between outer & nested candidate metadata (parser exit 2 + analyzer conflict).
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [
            {
              payload: { expectedSha256: '0'.repeat(64), json_ordered: validProc },
              expectedSha256: '1'.repeat(64),
            },
          ],
          scope,
        }),
      /expectedSha256/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [
            {
              payload: { state_code: 0, json_ordered: validProc },
              stateCode: 100,
            },
          ],
          scope,
        }),
      /state_code/,
    );
    assert.throws(
      () =>
        runElementaryFlowDirectionOperation({
          candidates: [
            {
              payload: { user_id: ACTOR_B, json_ordered: validProc },
              ownerUserId: ACTOR_A,
            },
          ],
          scope,
        }),
      /owner/,
    );
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'public_release',
          projectRef: 'p',
          manifestId: 'm',
          scanComplete: true,
          entries: [
            {
              processId: PROC_BG_1,
              processVersion: '01.00.000',
              stateCode: 100,
              payloadSha256: '1'.repeat(64),
              payload: { expectedSha256: '0'.repeat(64), json_ordered: bgValid },
            },
          ],
        }),
      /expectedSha256/,
    );
    const directCandConflicts = analyzeElementaryFlowDirections({
      candidates: [
        { payload: { state_code: 0, json_ordered: validProc }, stateCode: 100 },
        { payload: { user_id: ACTOR_B, json_ordered: validProc }, ownerUserId: ACTOR_A },
        {
          payload: { expectedSha256: '0'.repeat(64), json_ordered: validProc },
          expectedSha256: '1'.repeat(64),
        },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope: makeScope({
        entries: [
          {
            processId: PROC_BG_1,
            processVersion: '01.00.000',
            stateCode: 100,
            payloadSha256: '1'.repeat(64),
            payload: { expectedSha256: '0'.repeat(64), json_ordered: bgValid },
          },
        ],
      }),
    });
    const conflictCodes = new Set(directCandConflicts.findings.map((f) => f.code));
    assert.ok(conflictCodes.has('evidence_state_code_conflict'));
    assert.ok(conflictCodes.has('evidence_owner_conflict'));
    assert.ok(conflictCodes.has('evidence_expected_sha256_invalid'));

    // P1 #3: Elementary exchange CANNOT masquerade as allocation target!
    const elemTargetProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '10',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '3', '@allocatedFraction': '100' }],
        },
      }),
      makeExchange({
        internalId: '3',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '0',
      }),
    ]);
    const elemTargetRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: elemTargetProc }],
      flowDocuments: [productSteel, co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(elemTargetRep.status, 'blocked');
    assert.ok(elemTargetRep.findings.some((f) => f.code === 'invalid_exchange_amount'));

    // P1 #4: Non-decimal percentage strings ("0x64", "0b1100100") rejected!
    const hexAllocProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '10',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '3', '@allocatedFraction': '0x64' }],
        },
      }),
      makeExchange({
        internalId: '3',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    const hexAllocRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: hexAllocProc }],
      flowDocuments: [productSteel, co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(hexAllocRep.status, 'blocked');
    assert.ok(hexAllocRep.findings.some((f) => f.code === 'invalid_exchange_amount'));

    // P1 #5: Empty exchanges array & unresolvable quantitativeReference MUST block!
    const emptyArrProc = makeDirectionProcess(PROC_1, '01.00.000', []);
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [emptyArrProc], scope }),
      /exchange/,
    );
    const unrefProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '99',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [unrefProc], scope }),
      /quantitativeReference/,
    );
    const directEmptyRep = analyzeElementaryFlowDirections({
      candidates: [
        { payload: emptyArrProc },
        { payload: unrefProc },
        {
          payload: {
            processDataSet: {
              ...(unrefProc.processDataSet as JsonObject),
              exchanges: undefined,
            },
          },
        },
        {
          payload: {
            processDataSet: {
              ...(unrefProc.processDataSet as JsonObject),
              exchanges: {},
            },
          },
        },
      ],
      flowDocuments: [productSteel],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(directEmptyRep.candidates[0]?.admissionStatus, 'blocked_candidate_defect');
    assert.equal(directEmptyRep.candidates[1]?.admissionStatus, 'blocked_candidate_defect');
    assert.equal(directEmptyRep.candidates[2]?.admissionStatus, 'blocked_candidate_defect');
    assert.equal(directEmptyRep.candidates[3]?.admissionStatus, 'blocked_candidate_defect');

    // P1 #6: Zero-amount wrong-direction Emission Input blocks on elementary_direction_mismatch even while staying excluded from Worker direction axis!
    const zeroWrongDir = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '10',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '0',
      }),
    ]);
    const zeroWrongSha = sha256Json(zeroWrongDir);
    const zeroWrongRep = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: zeroWrongDir,
          intendedRoles: [
            {
              exchangeInternalId: '1',
              candidateSha256: zeroWrongSha,
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
            {
              exchangeInternalId: '2',
              candidateSha256: zeroWrongSha,
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(zeroWrongRep.status, 'blocked');
    assert.ok(zeroWrongRep.findings.some((f) => f.code === 'elementary_direction_mismatch'));
    assert.equal(zeroWrongRep.flows[0]?.directionAxisStatus, 'consistent');

    // P2 #7: Worker v5 legacy output shares (25% + 75% valid, 100% + 100% rejected), reference exchange retains factor 1, single-element ref array ['1'] resolves!
    const legacyShareProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '25%' } },
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '75' } },
      }),
      makeExchange({
        internalId: '3',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '8',
      }),
    ]);
    (
      (legacyShareProc.processDataSet as JsonObject).processInformation as JsonObject
    ).quantitativeReference = {
      '@type': 'Reference flow(s)',
      referenceToReferenceFlow: ['1'],
    };
    const legacyShareRep = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: legacyShareProc,
          intendedRoles: [
            {
              exchangeInternalId: '3',
              candidateSha256: sha256Json(legacyShareProc),
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [productSteel, co2EmissionV1],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(legacyShareRep.status, 'ready');
    assert.equal(
      legacyShareRep.flows.find((f) => f.flowId === FLOW_EMISSION)?.occurrences[0]
        ?.attributedAmount,
      2,
    );
    assert.equal(
      legacyShareRep.flows.find((f) => f.flowId === FLOW_PRODUCT)?.occurrences[0]?.attributedAmount,
      1,
    );

    const legacyUnbalanced = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      }),
    ]);
    assert.ok(
      analyzeElementaryFlowDirections({
        candidates: [{ payload: legacyUnbalanced }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      }).findings.some((f) => f.code === 'invalid_exchange_amount'),
    );
    const legacyMixedDir = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '50%' } },
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': 50 } },
      }),
    ]);
    assert.ok(
      analyzeElementaryFlowDirections({
        candidates: [{ payload: legacyMixedDir }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      }).findings.some((f) => f.code === 'invalid_exchange_amount'),
    );
    const legacyRefUnlisted = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      }),
      makeExchange({
        internalId: '3',
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '4',
        allocations: 'bad',
      }),
    ]);
    assert.ok(
      analyzeElementaryFlowDirections({
        candidates: [{ payload: legacyRefUnlisted }],
        flowDocuments: [productSteel, co2EmissionV1],
        referenceDocuments: standardUnitChain,
        scope,
      }).findings.some((f) => f.code === 'invalid_exchange_amount'),
    );
    const legacyRefUnlistedValid = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
        allocations: { allocation: { '@allocatedFraction': '100%' } },
      }),
    ]);
    assert.equal(
      analyzeElementaryFlowDirections({
        candidates: [{ payload: legacyRefUnlistedValid }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      }).status,
      'ready',
    );
    const multiRefProc = structuredClone(validProc);
    (
      (multiRefProc.processDataSet as JsonObject).processInformation as JsonObject
    ).quantitativeReference = {
      '@type': 'Reference flow(s)',
      referenceToReferenceFlow: ['1', '2'],
    };
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [multiRefProc], scope }),
      /quantitativeReference/,
    );
    const floatRefProc = structuredClone(validProc);
    (
      (floatRefProc.processDataSet as JsonObject).processInformation as JsonObject
    ).quantitativeReference = {
      '@type': 'Reference flow(s)',
      referenceToReferenceFlow: 1.5,
    };
    assert.throws(
      () => runElementaryFlowDirectionOperation({ candidates: [floatRefProc], scope }),
      /quantitativeReference/,
    );

    // Reference exchange allocated 100% elsewhere retains factor 1.0 (Worker snapshot_builder parity).
    const refAllocatedElsewhere = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '5',
        allocations: {
          allocation: [{ '@internalReferenceToCoProduct': '2', '@allocatedFraction': '100' }],
        },
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    const refAllocRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: refAllocatedElsewhere }],
      flowDocuments: [productSteel],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(refAllocRep.status, 'ready');
    assert.equal(refAllocRep.flows[0]?.occurrences[0]?.attributedAmount, 5);

    // P2 #8: Blank / missing exchange @dataSetInternalID rejected!
    const blankIdsProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '   ',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Input',
        amount: '1',
      }),
      {
        ...makeExchange({
          internalId: '2',
          flowId: FLOW_PRODUCT,
          flowVersion: '01.00.000',
          direction: 'Input',
          amount: '1',
        }),
        '@dataSetInternalID': 2.5,
      },
    ]);
    assert.ok(
      analyzeElementaryFlowDirections({
        candidates: [{ payload: blankIdsProc }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      }).findings.some((f) => f.code === 'exchange_internal_id_missing'),
    );

    // P2 #9: Integrated validation sets ok=false and invalid count when direction report is blocked (both defect AND unresolved)!
    const valDefect = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: defectiveProc,
      flowDocuments: [co2EmissionV1],
      referenceDocuments: standardUnitChain,
      elementaryDirections: { enabled: true, scope },
    });
    assert.equal(valDefect.counts.valid, 0);
    assert.equal(valDefect.counts.invalid, 1);
    assert.equal((valDefect.rows[0] as unknown as JsonObject).ok, false);

    const valMissingRole = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: validProc,
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      elementaryDirections: { enabled: true, scope },
    });
    assert.equal(valMissingRole.counts.valid, 0);
    assert.equal(valMissingRole.counts.invalid, 1);
    assert.equal((valMissingRole.rows[0] as unknown as JsonObject).ok, false);

    // P2 #10: Mixed flow type across revisions propagates to affected candidate AND catches Product+Waste mixed UUID!
    const mixedPwFlow = makeTypedFlow(FLOW_PRODUCT, '02.00.000', 'Waste flow', 'Mixed PW');
    const mixedPwProc = makeDirectionProcess(PROC_1, '01.00.000', [
      makeExchange({
        internalId: '1',
        flowId: FLOW_PRODUCT,
        flowVersion: '01.00.000',
        direction: 'Output',
        amount: '1',
      }),
      makeExchange({
        internalId: '2',
        flowId: FLOW_PRODUCT,
        flowVersion: '02.00.000',
        direction: 'Output',
        amount: '1',
      }),
    ]);
    const mixedPwRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: mixedPwProc }],
      flowDocuments: [productSteel, mixedPwFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(mixedPwRep.status, 'blocked');
    assert.equal(mixedPwRep.candidates[0]?.admissionStatus, 'blocked_unresolved_semantics');
    assert.ok(mixedPwRep.findings.some((f) => f.code === 'mixed_flow_type_across_revisions'));

    // P2 #11: Reversing conflicting duplicate bindings gives identical findings; missing exchange binding forces reusable=false; changing source invalidates digest!
    const dupOrderA = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: validProc,
          source: 'cand-a.json',
          intendedRoles: [
            {
              exchangeInternalId: '2',
              candidateSha256: validSha,
              sourceRole: 'emission',
              sourceEvidenceRef: 'ref-a',
            },
            {
              exchangeInternalId: '2',
              candidateSha256: validSha,
              sourceRole: 'resource_withdrawal',
              sourceEvidenceRef: 'ref-b',
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const dupOrderB = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: validProc,
          source: 'cand-a.json',
          intendedRoles: [
            {
              exchangeInternalId: '2',
              candidateSha256: validSha,
              sourceRole: 'resource_withdrawal',
              sourceEvidenceRef: 'ref-b',
            },
            {
              exchangeInternalId: '2',
              candidateSha256: validSha,
              sourceRole: 'emission',
              sourceEvidenceRef: 'ref-a',
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.deepEqual(dupOrderA.findings, dupOrderB.findings);

    const missingTarget1 = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: validProc,
          intendedRoles: [
            {
              exchangeInternalId: '999',
              candidateSha256: validSha,
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const missingTarget2 = analyzeElementaryFlowDirections({
      candidates: [
        {
          payload: validProc,
          intendedRoles: [
            {
              exchangeInternalId: '999',
              candidateSha256: validSha,
              sourceRole: 'emission',
              sourceEvidenceRef: EV_REF,
            },
          ],
        },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
      priorReport: missingTarget1 as unknown as JsonObject,
    });
    assert.equal(missingTarget2.freshness?.reusable, false);

    const srcA = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, source: 'a.json', intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const srcB = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, source: 'b.json', intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
      priorReport: srcA as unknown as JsonObject,
    });
    assert.equal(srcB.freshness?.reusable, false);

    // P2 #12: Raw evidence with sibling expectedSha256 strips metadata before hashing; whitespace-padded UnitGroup UUID rejected; wrapped json_ordered Flows work in integrated Flow-name validation!
    const rawSiblingShaRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [
        { ...co2EmissionV1, expectedSha256: sha256Json(co2EmissionV1) },
        refProductFlow,
      ],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(rawSiblingShaRep.status, 'ready');

    const paddedUg = makeUnitGroupDoc(` ${UG_MASS} `);
    const paddedUgRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: [fpMass, fpBiz, paddedUg],
      scope,
    });
    assert.equal(paddedUgRep.status, 'blocked');
    assert.ok(paddedUgRep.findings.some((f) => f.code === 'reference_evidence_identity_invalid'));

    const wrappedRefVal = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: validProc,
      referenceDocuments: [
        { json_ordered: co2EmissionV1, state_code: 100 },
        { json_ordered: refProductFlow, state_code: 100 },
        ...standardUnitChain,
      ],
      elementaryDirections: {
        enabled: true,
        intended_roles: validRoles,
        scope,
      },
    });
    assert.equal(wrappedRefVal.rows[0]?.status, 'valid');
    assert.equal(wrappedRefVal.rows[0]?.flow_reference_names?.status, 'passed');

    const ambigRefVal = await runDatasetValidate({
      inputPath: '<mem>',
      type: 'process',
      rawInput: validProc,
      referenceDocuments: [{ payload: 'bad' }],
      elementaryDirections: { enabled: true, scope },
    });
    assert.equal(ambigRefVal.rows[0]?.status, 'invalid');

    // Codex Round 4 regressions (2 P1 + 6 P2):
    // R4 P1 #1: Malformed sibling allocation (allocation: [], allocations: {}, allocation: 7) cannot bypass via legacyOutputMode === 'valid'!
    for (const badAlloc of [{ allocation: [] }, {}, { allocation: 7 }]) {
      const legacyPlusBad = makeDirectionProcess(PROC_1, '01.00.000', [
        makeExchange({
          internalId: '1',
          flowId: FLOW_PRODUCT,
          flowVersion: '01.00.000',
          direction: 'Output',
          amount: '1',
          allocations: { allocation: { '@allocatedFraction': 100 } },
        }),
        makeExchange({
          internalId: '2',
          flowId: FLOW_PRODUCT,
          flowVersion: '01.00.000',
          direction: 'Output',
          amount: '1',
          allocations: badAlloc,
        }),
      ]);
      const rep = analyzeElementaryFlowDirections({
        candidates: [{ payload: legacyPlusBad }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      });
      assert.equal(rep.status, 'blocked');
      assert.ok(rep.findings.some((f) => f.code === 'invalid_exchange_amount'));
    }

    // R4 P1 #2 & P2 #7: Numeric quantitativeReference/exchange IDs and padded/missing @type or padded actor/owner UUIDs MUST fail!
    for (const mutateRef of [
      (p: JsonObject) => {
        (
          ((p.processDataSet as JsonObject).processInformation as JsonObject)
            .quantitativeReference as JsonObject
        ).referenceToReferenceFlow = 1;
      },
      (p: JsonObject) => {
        (
          ((p.processDataSet as JsonObject).processInformation as JsonObject)
            .quantitativeReference as JsonObject
        ).referenceToReferenceFlow = [1];
      },
      (p: JsonObject) => {
        (((p.processDataSet as JsonObject).exchanges as JsonObject).exchange as JsonObject[])[0]![
          '@dataSetInternalID'
        ] = 1;
      },
      (p: JsonObject) => {
        (
          ((p.processDataSet as JsonObject).processInformation as JsonObject)
            .quantitativeReference as JsonObject
        )['@type'] = ' Reference flow(s) ';
      },
    ]) {
      const p = structuredClone(validProc);
      mutateRef(p);
      assert.throws(
        () => runElementaryFlowDirectionOperation({ candidates: [p], scope }),
        /quantitativeReference/,
      );
    }
    const paddedOwnerRep = analyzeElementaryFlowDirections({
      candidates: [{ payload: validProc, intendedRoles: validRoles }],
      flowDocuments: [
        { payload: co2EmissionV1, stateCode: 0, ownerUserId: ` ${ACTOR_A} ` },
        refProductFlow,
      ],
      referenceDocuments: standardUnitChain,
      scope: makeScope({ scopeKind: 'editor', actorUserId: ACTOR_A }),
    });
    assert.equal(paddedOwnerRep.status, 'blocked');
    assert.ok(paddedOwnerRep.findings.some((f) => f.code === 'evidence_owner_invalid'));
    assert.throws(
      () =>
        parseElementaryFlowDirectionScope({
          scopeKind: 'editor',
          projectRef: 'p',
          actorUserId: ` ${ACTOR_A} `,
          manifestId: 'm',
          scanComplete: true,
          entries: [],
        }),
      /actorUserId/,
    );

    // R4 P2 #3: Zero or non-invertible (1e-320) quantitative reference pivot amount blocks readiness!
    for (const badPivotAmount of ['0', '1e-320']) {
      const badPivot = makeDirectionProcess(PROC_1, '01.00.000', [
        makeExchange({
          internalId: '1',
          flowId: FLOW_PRODUCT,
          flowVersion: '01.00.000',
          direction: 'Output',
          amount: badPivotAmount,
        }),
      ]);
      const rep = analyzeElementaryFlowDirections({
        candidates: [{ payload: badPivot }],
        flowDocuments: [productSteel],
        referenceDocuments: standardUnitChain,
        scope,
      });
      assert.equal(rep.status, 'blocked');
      assert.ok(rep.findings.some((f) => f.code === 'invalid_exchange_amount'));
    }

    // R4 P2 #4: Reviewed decision with wrong exact Flow revision fails as reviewed_decision_flow_mismatch and invalidates freshness!
    const wrongRevDecision = [
      {
        exchangeInternalId: '2',
        candidateSha256: validSha,
        flowId: FLOW_EMISSION,
        flowVersion: '01.00.001',
        decision: 'verified',
        rationale: 'checked',
        reviewedBy: ACTOR_A,
      },
    ];
    const wrongRevRep1 = analyzeElementaryFlowDirections({
      candidates: [
        { payload: validProc, intendedRoles: validRoles, reviewedDecisions: wrongRevDecision },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.equal(wrongRevRep1.status, 'blocked');
    assert.equal(wrongRevRep1.candidates[0]?.admissionStatus, 'blocked_stale_input');
    assert.ok(wrongRevRep1.findings.some((f) => f.code === 'reviewed_decision_flow_mismatch'));
    assert.equal(
      wrongRevRep1.flows.find((f) => f.flowId === FLOW_EMISSION)?.occurrences[0]?.reviewedDecision,
      null,
    );
    const wrongRevRep2 = analyzeElementaryFlowDirections({
      candidates: [
        { payload: validProc, intendedRoles: validRoles, reviewedDecisions: wrongRevDecision },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
      priorReport: wrongRevRep1 as unknown as JsonObject,
    });
    assert.equal(wrongRevRep2.freshness?.reusable, false);

    // R4 P2 #5: Reversing duplicate reviewedDecisions with different Flow UUIDs produces identical deterministic findingId!
    const decA = {
      exchangeInternalId: '2',
      candidateSha256: validSha,
      flowId: FLOW_EMISSION,
      flowVersion: '01.00.000',
      decision: 'd1',
      rationale: 'r1',
      reviewedBy: ACTOR_A,
    };
    const decB = {
      exchangeInternalId: '2',
      candidateSha256: validSha,
      flowId: FLOW_RESOURCE,
      flowVersion: '01.00.000',
      decision: 'd2',
      rationale: 'r2',
      reviewedBy: ACTOR_A,
    };
    const dupDecAB = analyzeElementaryFlowDirections({
      candidates: [
        { payload: validProc, intendedRoles: validRoles, reviewedDecisions: [decA, decB] },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const dupDecBA = analyzeElementaryFlowDirections({
      candidates: [
        { payload: validProc, intendedRoles: validRoles, reviewedDecisions: [decB, decA] },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    assert.deepEqual(dupDecAB.findings, dupDecBA.findings);

    // R4 P2 #6: Conflicting candidate visibility metadata registers integrityFailures -> freshness.reusable === false!
    const candConflict1 = analyzeElementaryFlowDirections({
      candidates: [
        { payload: { ...validProc, stateCode: 100, state_code: 0 }, intendedRoles: validRoles },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
    });
    const candConflict2 = analyzeElementaryFlowDirections({
      candidates: [
        { payload: { ...validProc, stateCode: 100, state_code: 0 }, intendedRoles: validRoles },
      ],
      flowDocuments: [co2EmissionV1, refProductFlow],
      referenceDocuments: standardUnitChain,
      scope,
      priorReport: candConflict1 as unknown as JsonObject,
    });
    assert.equal(candConflict2.freshness?.reusable, false);

    // R4 P2 #8: Array rows in runDatasetValidate inspect original row envelopes (competing wrappers, draft visibility, stale expectedSha256)!
    for (const badRow of [
      { processDataSet: {}, json_ordered: validProc },
      { state_code: 0, user_id: ACTOR_B, json_ordered: validProc },
      { expectedSha256: '0'.repeat(64), json_ordered: validProc },
    ]) {
      const rowVal = await runDatasetValidate({
        inputPath: '<mem>',
        type: 'process',
        rawInput: [badRow],
        flowDocuments: [co2EmissionV1, refProductFlow],
        referenceDocuments: standardUnitChain,
        elementaryDirections: { enabled: true, intended_roles: validRoles, scope },
      });
      assert.equal(rowVal.counts.valid, 0);
      assert.equal(rowVal.rows[0]?.status, 'invalid');
      assert.equal((rowVal.rows[0]?.elementary_flow_directions as JsonObject)?.status, 'blocked');
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
