import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import {
  INVENTORY_TRIAGE_CONTRACT,
  analyzeInventoryTriage as sdkAnalyzeInventoryTriage,
  type InventoryFlowTriageInput,
  type InventoryProcessTriageInput,
} from '@tiangong-lca/tidas-sdk';
import { executeCli } from '../src/cli.js';
import { runDatasetValidate } from '../src/lib/dataset/validate.js';
import {
  analyzeInventoryTriage,
  applyInventoryTriageHints,
  extractTidasTriageRunOptions,
  runInventoryTriageOperation,
} from '../src/lib/validation/inventory-triage.js';
import { CliError } from '../src/shared/errors.js';
import { businessProcessReferenceFlow } from './helpers/cli-business-fixtures.js';

const UUID_PROC = '10000000-0000-4000-8000-000000000001';
const UUID_FLOW_FREIGHT = '20000000-0000-4000-8000-000000000001';
const UUID_FLOW_DIESEL = '20000000-0000-4000-8000-000000000002';
const UUID_FLOW_PM_UPPER = '20000000-0000-4000-8000-000000000003';
const UUID_FLOW_PM_STD = '20000000-0000-4000-8000-000000000004';
const UUID_FLOW_EQUIP = '20000000-0000-4000-8000-000000000005';
const UUID_FP_FREIGHT = '30000000-0000-4000-8000-000000000001';
const UUID_FP_MASS = '30000000-0000-4000-8000-000000000002';
const UUID_FP_TOX = '30000000-0000-4000-8000-000000000003';
const UUID_FP_COUNT = '30000000-0000-4000-8000-000000000004';
const UUID_UG_KGKM = '40000000-0000-4000-8000-000000000001';
const UUID_UG_KG = '40000000-0000-4000-8000-000000000002';

function makeTempDir(t: TestContext): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-inventory-triage-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function makeUnitGroupDoc(id: string, unitName: string) {
  return {
    unitGroupDataSet: {
      unitGroupInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: { referenceToReferenceUnit: '0' },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      units: {
        unit: [{ '@dataSetInternalID': '0', name: unitName, meanValue: '1' }],
      },
    },
  };
}

function makeFlowPropertyDoc(id: string, name: string, unitGroupId: string) {
  return {
    flowPropertyDataSet: {
      flowPropertiesInformation: {
        dataSetInformation: {
          'common:UUID': id,
          'common:name': [{ '@xml:lang': 'en', '#text': name }],
        },
        quantitativeReference: {
          referenceToReferenceUnitGroup: {
            '@type': 'unit group data set',
            '@refObjectId': unitGroupId,
            '@version': '01.00.000',
          },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
    },
  };
}

function makeFlowDoc(options: {
  id: string;
  baseName: string;
  typeOfDataSet: 'Product flow' | 'Waste flow' | 'Elementary flow';
  flowPropertyId: string;
  flowPropertyName: string;
  categories?: string[];
}) {
  return {
    flowDataSet: {
      flowInformation: {
        dataSetInformation: {
          'common:UUID': options.id,
          name: {
            baseName: [{ '@xml:lang': 'en', '#text': options.baseName }],
          },
          ...(options.categories
            ? {
                classificationInformation: {
                  'common:elementaryFlowCategorization': {
                    'common:category': options.categories.map((text, idx) => ({
                      '@level': String(idx),
                      '#text': text,
                    })),
                  },
                },
              }
            : {}),
        },
        quantitativeReference: { referenceToReferenceFlowProperty: '0' },
      },
      modellingAndValidation: {
        LCIMethod: { typeOfDataSet: options.typeOfDataSet },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      flowProperties: {
        flowProperty: [
          {
            '@dataSetInternalID': '0',
            meanValue: '1',
            referenceToFlowPropertyDataSet: {
              '@type': 'flow property data set',
              '@refObjectId': options.flowPropertyId,
              '@version': '01.00.000',
              '@uri': `../flowproperties/${options.flowPropertyId}_01.00.000.xml`,
              'common:shortDescription': [{ '@xml:lang': 'en', '#text': options.flowPropertyName }],
            },
          },
        ],
      },
    },
  };
}

function makeFreightProcessFixture() {
  const processDoc = {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': UUID_PROC,
          name: { baseName: [{ '@xml:lang': 'en', '#text': 'Road freight transport' }] },
        },
        quantitativeReference: {
          '@type': 'Reference flow(s)',
          referenceToReferenceFlow: '0',
          functionalUnitOrOther: [{ '@xml:lang': 'en', '#text': '1 t*km freight transport' }],
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      exchanges: {
        exchange: [
          {
            '@dataSetInternalID': '0',
            exchangeDirection: 'Output',
            resultingAmount: '1',
            referenceToFlowDataSet: {
              '@type': 'flow data set',
              '@refObjectId': UUID_FLOW_FREIGHT,
              '@version': '01.00.000',
              '@uri': `../flows/${UUID_FLOW_FREIGHT}_01.00.000.xml`,
              'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Freight transport' }],
            },
          },
          {
            '@dataSetInternalID': '1',
            exchangeDirection: 'Input',
            resultingAmount: '0.06',
            referenceToFlowDataSet: {
              '@type': 'flow data set',
              '@refObjectId': UUID_FLOW_DIESEL,
              '@version': '01.00.000',
              '@uri': `../flows/${UUID_FLOW_DIESEL}_01.00.000.xml`,
              'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Diesel' }],
            },
          },
        ],
      },
    },
  };
  const referenceDocuments = [
    makeUnitGroupDoc(UUID_UG_KGKM, 'kg*km'),
    makeUnitGroupDoc(UUID_UG_KG, 'kg'),
    makeFlowPropertyDoc(UUID_FP_FREIGHT, 'Goods transport (mass*distance)', UUID_UG_KGKM),
    makeFlowPropertyDoc(UUID_FP_MASS, 'Mass', UUID_UG_KG),
    makeFlowDoc({
      id: UUID_FLOW_FREIGHT,
      baseName: 'Freight transport',
      typeOfDataSet: 'Product flow',
      flowPropertyId: UUID_FP_FREIGHT,
      flowPropertyName: 'Goods transport (mass*distance)',
    }),
    makeFlowDoc({
      id: UUID_FLOW_DIESEL,
      baseName: 'Diesel',
      typeOfDataSet: 'Product flow',
      flowPropertyId: UUID_FP_MASS,
      flowPropertyName: 'Mass',
    }),
  ];
  return { processDoc, referenceDocuments };
}

test('AC1: same normalized Process and Flow inputs yield identical inventory_triage.v1 across SDK library, runDatasetValidate, and CLI entrypoint', async (t) => {
  const dir = makeTempDir(t);
  const normalizedProcess: InventoryProcessTriageInput = {
    subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
    referenceId: '0',
    authoredBasis: '1 t*km',
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Output',
        resultingAmount: '1',
        flowReference: { '@refObjectId': UUID_FLOW_FREIGHT, '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: UUID_FLOW_FREIGHT, version: '01.00.000' },
          type: 'Product',
          unit: 'kg*km',
          name: 'Freight transport',
        },
      },
      {
        id: '1',
        pointer: '/processDataSet/exchanges/exchange/1',
        direction: 'Input',
        resultingAmount: '0.06',
        flowReference: { '@refObjectId': UUID_FLOW_DIESEL, '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: UUID_FLOW_DIESEL, version: '01.00.000' },
          type: 'Product',
          unit: 'kg',
          name: 'Diesel',
        },
      },
    ],
  };

  const sdkReport = sdkAnalyzeInventoryTriage(normalizedProcess);
  assert.equal(sdkReport.contract, INVENTORY_TRIAGE_CONTRACT);
  assert.equal(sdkReport.state, 'deterministic_fix_hint');

  const reqFile = path.join(dir, 'norm-proc.json');
  writeFileSync(reqFile, JSON.stringify({ normalized: normalizedProcess }));
  const cliIo = await executeCli(['dataset', 'process', 'triage', '--input', reqFile, '--json'], {
    env: {},
    dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
    fetchImpl: async () => {
      throw new Error('offline triage must not call fetch');
    },
  });
  assert.equal(cliIo.exitCode, 0);
  const cliParsed = JSON.parse(cliIo.stdout);
  assert.equal(cliParsed.outcome, 'triage_completed');
  assert.equal(cliParsed.data.mutatesData, false);
  assert.equal(cliParsed.data.hintsApplied, false);
  assert.deepEqual(cliParsed.data.triage, sdkReport);

  // runDatasetValidate with exact row-keyed Map attaches identical report without changing validation status
  const { processDoc } = makeFreightProcessFixture();
  const baseValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: processDoc,
  });
  const mapValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: processDoc,
    inventoryTriage: new Map([[0, normalizedProcess]]),
  });
  assert.equal(mapValidate.rows[0]!.status, baseValidate.rows[0]!.status);
  assert.deepEqual(mapValidate.rows[0]!.issues, baseValidate.rows[0]!.issues);
  assert.deepEqual(mapValidate.rows[0]!.inventory_triage, sdkReport);

  // runDatasetValidate with mismatched Map subject or outer metadata conflict reports explicit review_required without changing validation status
  const mismatchMap = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: processDoc,
    inventoryTriage: new Map([
      [
        0,
        {
          ...normalizedProcess,
          subject: {
            kind: 'process',
            id: '00000000-0000-4000-8000-000000000000',
            version: '01.00.000',
          },
        },
      ],
    ]),
  });
  assert.equal(mismatchMap.rows[0]!.status, baseValidate.rows[0]!.status);
  assert.equal(mismatchMap.rows[0]!.inventory_triage?.state, 'review_required');
  assert.equal(
    mismatchMap.rows[0]!.inventory_triage?.findings[0]!.rule,
    'reference_evidence_unresolved',
  );

  // Outer row metadata conflicting with canonical payload UUID must NOT bind normalized evidence
  const outerConflictValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: {
      id: '99999999-9999-4999-8999-999999999999',
      version: '01.00.000',
      json_ordered: processDoc,
    },
    inventoryTriage: new Map([
      [
        0,
        {
          ...normalizedProcess,
          subject: {
            kind: 'process',
            id: '99999999-9999-4999-8999-999999999999',
            version: '01.00.000',
          },
        },
      ],
    ]),
  });
  assert.equal(outerConflictValidate.rows[0]!.status, baseValidate.rows[0]!.status);
  assert.equal(outerConflictValidate.rows[0]!.inventory_triage?.state, 'review_required');
  assert.equal(
    outerConflictValidate.rows[0]!.inventory_triage?.findings[0]!.evidence.structured
      ?.outer_identity_conflict,
    true,
  );

  // Outer row metadata version conflicting with canonical payload version also fails closed
  const outerVersionConflict = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: {
      id: UUID_PROC,
      version: '99.99.999',
      json_ordered: processDoc,
    },
    inventoryTriage: { normalized: normalizedProcess },
  });
  assert.equal(outerVersionConflict.rows[0]!.inventory_triage?.state, 'review_required');
  assert.equal(
    outerVersionConflict.rows[0]!.inventory_triage?.findings[0]!.evidence.structured
      ?.outer_identity_conflict,
    true,
  );

  // Missing Map entry for row index leaves inventory_triage omitted; payload lacking identity produces unknown fallback
  const emptyMapValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: processDoc,
    inventoryTriage: new Map(),
  });
  assert.equal(emptyMapValidate.rows[0]!.inventory_triage, undefined);

  const missingIdentityValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: { processDataSet: {} },
    inventoryTriage: { normalized: normalizedProcess },
  });
  assert.equal(missingIdentityValidate.rows[0]!.inventory_triage?.subject.id, 'unknown');
  assert.equal(missingIdentityValidate.rows[0]!.inventory_triage?.subject.version, 'unknown');

  const nonTriageRow = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'source',
    rawInput: { sourceDataSet: {} },
    inventoryTriage: true,
  });
  assert.equal(nonTriageRow.rows[0]!.inventory_triage, undefined);

  const objectOptionsValidate = await runDatasetValidate({
    inputPath: '<mem>',
    type: 'process',
    rawInput: processDoc,
    referenceDocuments: makeFreightProcessFixture().referenceDocuments,
    inventoryTriage: { activity: 'ground' },
  });
  assert.equal(objectOptionsValidate.rows[0]!.inventory_triage?.state, 'deterministic_fix_hint');

  // CLI validate --inventory-triage --inventory-triage-input yields exact normalized SDK parity on BOTH schema and business checks
  const procValidateFile = path.join(dir, 'norm-validate-proc.json');
  writeFileSync(procValidateFile, JSON.stringify(processDoc));
  const normSchemaIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procValidateFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--inventory-triage-input',
      reqFile,
      '--output',
      path.join(dir, 'norm-schema-out.json'),
      '--json',
    ],
    {
      env: {},
      dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
      fetchImpl: async () => {
        throw new Error('offline validate must not call fetch');
      },
    },
  );
  assert.deepEqual(
    JSON.parse(readFileSync(path.join(dir, 'norm-schema-out.json'), 'utf8')).inventory_triage,
    sdkReport,
  );
  assert.equal(JSON.parse(normSchemaIo.stdout).data.validation.inventory_triage.findingCount, 1);

  const normBusinessOut = path.join(dir, 'norm-business-out.json');
  await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procValidateFile,
      '--checks',
      'schema,business',
      '--inventory-triage',
      '--inventory-triage-input',
      reqFile,
      '--output',
      normBusinessOut,
      '--json',
    ],
    {
      env: {},
      dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
      fetchImpl: async () => {
        throw new Error('offline validate must not call fetch');
      },
    },
  );
  assert.deepEqual(JSON.parse(readFileSync(normBusinessOut, 'utf8')).inventory_triage, sdkReport);

  // Raw Flow triage without referenceDocuments executes cleanly with advisory unresolved evidence
  const rawFlowNoRefs = runInventoryTriageOperation('flow', {
    document: makeFlowDoc({
      id: UUID_FLOW_EQUIP,
      baseName: 'Pump assembly',
      typeOfDataSet: 'Product flow',
      flowPropertyId: UUID_FP_COUNT,
      flowPropertyName: 'Number of items',
    }),
  });
  assert.equal(rawFlowNoRefs.mutatesData, false);
  assert.equal(rawFlowNoRefs.hintsApplied, false);

  // Normalized Flow parity (CTUe toxicity impact property on Product flow)
  const numberOfItemsRef = {
    '@type': 'flow property data set',
    '@refObjectId': UUID_FP_COUNT,
    '@version': '01.00.000',
    '@uri': `../flowproperties/${UUID_FP_COUNT}_01.00.000.xml`,
    'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Number of items' }],
  };
  const normalizedFlow: InventoryFlowTriageInput = {
    subject: { kind: 'flow', id: UUID_FLOW_EQUIP, version: '01.00.000' },
    numberOfItems: numberOfItemsRef,
    flow: {
      subject: { kind: 'flow', id: UUID_FLOW_EQUIP, version: '01.00.000' },
      type: 'Product',
      unit: 'Item(s)',
      name: 'Pump assembly',
      property: {
        name: 'Freshwater ecotoxicity (CTUe)',
        unit: 'Item(s)',
        pointer: '/flowDataSet/flowProperties/flowProperty/0/referenceToFlowPropertyDataSet',
        value: { '@refObjectId': UUID_FP_TOX, '@version': '01.00.000' },
      },
    },
  };
  const sdkFlowReport = sdkAnalyzeInventoryTriage(normalizedFlow);
  const flowReqFile = path.join(dir, 'norm-flow.json');
  writeFileSync(flowReqFile, JSON.stringify({ normalized: normalizedFlow }));
  const flowCliIo = await executeCli(
    ['dataset', 'flow', 'triage', '--input', flowReqFile, '--json'],
    {
      env: {},
      dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
      fetchImpl: async () => {
        throw new Error('offline triage must not call fetch');
      },
    },
  );
  assert.equal(flowCliIo.exitCode, 0);
  assert.deepEqual(JSON.parse(flowCliIo.stdout).data.triage, sdkFlowReport);
});

test('AC1 & AC4: dataset process|flow validate --inventory-triage preserves schema/business status while exposing inventory_triage.v1', async (t) => {
  const dir = makeTempDir(t);
  const { processDoc, referenceDocuments } = makeFreightProcessFixture();
  const procFile = path.join(dir, 'process.json');
  const refsFile = path.join(dir, 'refs.json');
  const outFile = path.join(dir, 'validate-out.json');
  writeFileSync(procFile, JSON.stringify(processDoc));
  writeFileSync(refsFile, JSON.stringify({ documents: referenceDocuments, activity: 'ground' }));

  const deps = {
    env: {},
    dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
    fetchImpl: async () => {
      throw new Error('local validate must not call fetch');
    },
  };

  // Schema-only validate without vs with --inventory-triage
  const schemaOnly = JSON.parse(
    (
      await executeCli(
        ['dataset', 'process', 'validate', '--input', procFile, '--checks', 'schema', '--json'],
        deps,
      )
    ).stdout,
  );
  const schemaWithTriage = JSON.parse(
    (
      await executeCli(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          procFile,
          '--checks',
          'schema',
          '--reference-documents',
          refsFile,
          '--inventory-triage',
          '--output',
          outFile,
          '--json',
        ],
        deps,
      )
    ).stdout,
  );
  assert.equal(schemaWithTriage.data.validation.status, schemaOnly.data.validation.status);
  const savedSchemaReport = JSON.parse(readFileSync(outFile, 'utf8'));
  assert.equal(savedSchemaReport.inventory_triage.contract, INVENTORY_TRIAGE_CONTRACT);
  assert.equal(savedSchemaReport.inventory_triage.state, 'deterministic_fix_hint');
  assert.equal(savedSchemaReport.inventory_triage.findings[0].rule, 'freight_reference_scale');

  // Business validate with --inventory-triage (boolean true path when no extra options in refs)
  const simpleRefsFile = path.join(dir, 'simple-refs.json');
  writeFileSync(simpleRefsFile, JSON.stringify({ documents: referenceDocuments }));
  const businessWithTriage = JSON.parse(
    (
      await executeCli(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          procFile,
          '--checks',
          'schema,business',
          '--reference-documents',
          simpleRefsFile,
          '--inventory-triage',
          '--json',
        ],
        deps,
      )
    ).stdout,
  );
  assert.equal(businessWithTriage.data.validation.inventory_triage.state, 'deterministic_fix_hint');

  // Flow validate with --inventory-triage and --reference-documents
  const validFlow = businessProcessReferenceFlow();
  const validFlowFile = path.join(dir, 'flow.json');
  writeFileSync(validFlowFile, JSON.stringify(validFlow));
  const flowSchemaTriage = JSON.parse(
    (
      await executeCli(
        [
          'dataset',
          'flow',
          'validate',
          '--input',
          validFlowFile,
          '--checks',
          'schema',
          '--inventory-triage',
          '--json',
        ],
        deps,
      )
    ).stdout,
  );
  assert.equal(
    flowSchemaTriage.data.validation.inventory_triage.contract,
    INVENTORY_TRIAGE_CONTRACT,
  );

  // Unsupported dataset type rejects --inventory-triage
  const sourceFile = path.join(dir, 'source.json');
  writeFileSync(sourceFile, JSON.stringify({ sourceDataSet: {} }));
  const badType = await executeCli(
    [
      'dataset',
      'source',
      'validate',
      '--input',
      sourceFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--json',
    ],
    deps,
  );
  assert.equal(badType.exitCode, 2);
  assert.equal(JSON.parse(badType.stdout).error.code, 'CAPABILITY_UNSUPPORTED');
});

test('AC2 & AC3: covers water closure/controls, impact properties, reference signs, elementary policy, PM compartments, reagents, isotopes, and land pairing', () => {
  // 1. Water closure: 1,000-fold apparent volume error vs unclosed high intake vs boundary controls
  const productWaterFlow = {
    subject: { kind: 'flow' as const, id: 'flow-out', version: '01.00.000' },
    type: 'Product' as const,
    unit: 'kg',
    name: 'Aqueous solution product',
  };
  const freshwaterFlow = {
    subject: { kind: 'flow' as const, id: 'flow-water', version: '01.00.000' },
    type: 'Elementary' as const,
    unit: 'm3',
    name: 'Water, river',
    liquid: 'freshwater' as const,
  };
  const effluentFlow = {
    subject: { kind: 'flow' as const, id: 'flow-effluent', version: '01.00.000' },
    type: 'Waste' as const,
    unit: 'kg',
    name: 'Wastewater, average',
    liquid: 'effluent' as const,
  };

  const waterScale = analyzeInventoryTriage({
    subject: { kind: 'process', id: 'proc-water-scale', version: '01.00.000' },
    referenceId: '0',
    contextPreimages: [
      {
        op: 'test',
        path: '/processDataSet/processInformation/dataSetInformation/common:UUID',
        value: 'proc-water-scale',
      },
      {
        op: 'test',
        path: '/processDataSet/administrativeInformation/publicationAndOwnership/common:dataSetVersion',
        value: '01.00.000',
      },
      {
        op: 'test',
        path: '/processDataSet/processInformation/quantitativeReference',
        value: { '@type': 'Reference flow(s)', referenceToReferenceFlow: '0' },
      },
    ],
    waterClosurePreimages: [
      {
        op: 'test',
        path: '/processDataSet/exchanges/exchange',
        value: [
          { '@dataSetInternalID': '0', exchangeDirection: 'Output', resultingAmount: '1' },
          { '@dataSetInternalID': '1', exchangeDirection: 'Input', resultingAmount: '1.5' },
          { '@dataSetInternalID': '2', exchangeDirection: 'Output', resultingAmount: '0.5' },
        ],
      },
    ],
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Output',
        resultingAmount: '1',
        flowReference: { '@refObjectId': 'flow-out', '@version': '01.00.000' },
        flow: productWaterFlow,
      },
      {
        id: '1',
        pointer: '/processDataSet/exchanges/exchange/1',
        direction: 'Input',
        resultingAmount: '1.5',
        flowReference: { '@refObjectId': 'flow-water', '@version': '01.00.000' },
        flow: freshwaterFlow,
      },
      {
        id: '2',
        pointer: '/processDataSet/exchanges/exchange/2',
        direction: 'Output',
        resultingAmount: '0.5',
        flowReference: { '@refObjectId': 'flow-effluent', '@version': '01.00.000' },
        flow: effluentFlow,
      },
    ],
  });
  assert.equal(waterScale.state, 'deterministic_fix_hint');
  assert.equal(waterScale.findings[0]!.rule, 'water_intake_scale');
  assert.equal(waterScale.findings[0]!.evidence.structured?.proposed_freshwater_m3, '0.0015');

  const unclosedWater = analyzeInventoryTriage({
    subject: { kind: 'process', id: 'proc-water-unclosed', version: '01.00.000' },
    referenceId: '0',
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Output',
        resultingAmount: '1',
        flowReference: { '@refObjectId': 'flow-out', '@version': '01.00.000' },
        flow: productWaterFlow,
      },
      {
        id: '1',
        pointer: '/processDataSet/exchanges/exchange/1',
        direction: 'Input',
        resultingAmount: '5',
        flowReference: { '@refObjectId': 'flow-water', '@version': '01.00.000' },
        flow: freshwaterFlow,
      },
    ],
  });
  assert.equal(unclosedWater.state, 'review_required');
  assert.equal(unclosedWater.findings[0]!.rule, 'water_intake_unclosed');

  for (const boundary of [
    'seawater',
    'biological_growth',
    'brine',
    'high_purity',
    'high_energy',
  ] as const) {
    const control = analyzeInventoryTriage({
      subject: { kind: 'process', id: `proc-control-${boundary}`, version: '01.00.000' },
      referenceId: '0',
      boundary,
      exchanges: [
        {
          id: '0',
          pointer: '/processDataSet/exchanges/exchange/0',
          direction: 'Output',
          resultingAmount: '1',
          flowReference: { '@refObjectId': 'flow-out', '@version': '01.00.000' },
          flow: productWaterFlow,
        },
        {
          id: '1',
          pointer: '/processDataSet/exchanges/exchange/1',
          direction: 'Input',
          resultingAmount: '2500',
          flowReference: { '@refObjectId': 'flow-water', '@version': '01.00.000' },
          flow: freshwaterFlow,
        },
      ],
    });
    assert.equal(control.state, 'pass', `boundary=${boundary} should pass`);
  }

  // 2. Incompatible reference sign (Product/Input) & Elementary reference policy
  const badSign = analyzeInventoryTriage({
    subject: { kind: 'process', id: 'proc-sign', version: '01.00.000' },
    referenceId: '0',
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Input',
        resultingAmount: '1',
        flowReference: { '@refObjectId': 'f1', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f1', version: '01.00.000' },
          type: 'Product',
          unit: 'kg',
        },
      },
    ],
  });
  assert.ok(badSign.findings.some((f) => f.rule === 'reference_direction_conflict'));

  const elemPolicy = analyzeInventoryTriage({
    subject: { kind: 'process', id: 'proc-elem', version: '01.00.000' },
    referenceId: '0',
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Output',
        resultingAmount: '1',
        flowReference: { '@refObjectId': 'f-co2', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-co2', version: '01.00.000' },
          type: 'Elementary',
          unit: 'kg',
        },
      },
    ],
  });
  assert.ok(elemPolicy.findings.some((f) => f.rule === 'elementary_reference_policy'));

  // 3. Reagent on emission interface, PM compartment remap + duplicate target, isotope mass mismatch, land pairing
  const pmStdRef = {
    '@type': 'flow data set',
    '@refObjectId': UUID_FLOW_PM_STD,
    '@version': '01.00.000',
    '@uri': `../flows/${UUID_FLOW_PM_STD}_01.00.000.xml`,
    'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'PM2.5 standard air' }],
  };
  const multiDefect = analyzeInventoryTriage({
    subject: { kind: 'process', id: 'proc-multi', version: '01.00.000' },
    referenceId: '0',
    activity: 'ground',
    standardAir: [
      {
        flow: {
          subject: { kind: 'flow', id: UUID_FLOW_PM_STD, version: '01.00.000' },
          type: 'Elementary',
          unit: 'kg',
          compartment: 'standard_air',
          particle: 'PM2.5',
        },
        reference: pmStdRef,
      },
    ],
    exchanges: [
      {
        id: '0',
        pointer: '/processDataSet/exchanges/exchange/0',
        direction: 'Output',
        resultingAmount: '1',
        flowReference: { '@refObjectId': 'f-main', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-main', version: '01.00.000' },
          type: 'Product',
          unit: 'kg',
        },
      },
      {
        id: '1',
        pointer: '/processDataSet/exchanges/exchange/1',
        direction: 'Input',
        resultingAmount: '0.02',
        comment: 'Consumed as solvent',
        flowReference: { '@refObjectId': 'f-acetone', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-acetone', version: '01.00.000' },
          type: 'Elementary',
          unit: 'kg',
          compartment: 'standard_air',
        },
      },
      {
        id: '2',
        pointer: '/processDataSet/exchanges/exchange/2',
        direction: 'Output',
        resultingAmount: '0.001',
        comment: 'Ground-level stack emission',
        flowReference: { '@refObjectId': UUID_FLOW_PM_UPPER, '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: UUID_FLOW_PM_UPPER, version: '01.00.000' },
          type: 'Elementary',
          unit: 'kg',
          compartment: 'upper_air',
          particle: 'PM2.5',
        },
      },
      {
        id: '3',
        pointer: '/processDataSet/exchanges/exchange/3',
        direction: 'Output',
        resultingAmount: '1e-6',
        flowReference: { '@refObjectId': 'f-cs137', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-cs137', version: '01.00.000' },
          type: 'Elementary',
          unit: 'kg',
          name: 'Cesium-137',
          property: { name: 'Radioactivity', unit: 'kBq' },
        },
      },
      {
        id: '4',
        pointer: '/processDataSet/exchanges/exchange/4',
        direction: 'Input',
        resultingAmount: '10',
        flowReference: { '@refObjectId': 'f-land-from', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-land-from', version: '01.00.000' },
          type: 'Elementary',
          unit: 'm2',
          compartment: 'land_transformation',
          land: 'From',
        },
      },
      {
        id: '5',
        pointer: '/processDataSet/exchanges/exchange/5',
        direction: 'Input',
        resultingAmount: '10.0',
        flowReference: { '@refObjectId': 'f-land-to', '@version': '01.00.000' },
        flow: {
          subject: { kind: 'flow', id: 'f-land-to', version: '01.00.000' },
          type: 'Elementary',
          unit: 'm2',
          compartment: 'land_transformation',
          land: 'To',
          characterizedDirection: 'Output',
        },
      },
    ],
  });
  const rules = new Set(multiDefect.findings.map((f) => f.rule));
  assert.ok(rules.has('reagent_on_emission_interface'));
  assert.ok(rules.has('ground_particulate_compartment'));
  assert.ok(rules.has('isotope_mass_mismatch'));
  assert.ok(rules.has('land_destination_direction'));
});

test('AC4: explicit --apply mutates cloned candidate only when all preimages match, and rejects stale preimages without writes', async (t) => {
  const dir = makeTempDir(t);
  const { processDoc, referenceDocuments } = makeFreightProcessFixture();
  const reqFile = path.join(dir, 'triage-apply.json');
  const outFile = path.join(dir, 'triage-applied.json');
  const reqSnapshot = JSON.stringify({ document: processDoc, referenceDocuments });
  writeFileSync(reqFile, reqSnapshot);

  const deps = {
    env: {},
    dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
    fetchImpl: async () => {
      throw new Error('offline triage must not call fetch');
    },
  };

  // 1. Read-only diagnostic leaves input untouched and does not apply hints
  const dryTriage = await executeCli(
    ['dataset', 'process', 'triage', '--input', reqFile, '--json'],
    deps,
  );
  assert.equal(dryTriage.exitCode, 0);
  const dryBody = JSON.parse(dryTriage.stdout);
  assert.equal(dryBody.outcome, 'triage_completed');
  assert.equal(dryBody.data.hintsApplied, false);
  assert.equal(readFileSync(reqFile, 'utf8'), reqSnapshot);

  // 2. Explicit --apply applies freight 1 -> 1000 locally and writes --output without mutating --input
  const appliedIo = await executeCli(
    ['dataset', 'process', 'triage', '--input', reqFile, '--apply', '--output', outFile, '--json'],
    deps,
  );
  assert.equal(appliedIo.exitCode, 0);
  const appliedBody = JSON.parse(appliedIo.stdout);
  assert.equal(appliedBody.outcome, 'triage_hints_applied');
  assert.equal(appliedBody.data.appliedFindingCount, 1);
  assert.equal(appliedBody.data.savedRemotely, false);
  assert.equal(readFileSync(reqFile, 'utf8'), reqSnapshot);
  const savedApplied = JSON.parse(readFileSync(outFile, 'utf8'));
  assert.equal(savedApplied.document.processDataSet.exchanges.exchange[0].resultingAmount, '1000');

  // 3. Stale preimage report with --apply fails closed with exit 1 and zero writes
  const staleDoc = structuredClone(processDoc);
  staleDoc.processDataSet.exchanges.exchange[0]!.resultingAmount = '2';
  const staleReqFile = path.join(dir, 'triage-stale.json');
  const staleOutFile = path.join(dir, 'triage-stale-out.json');
  writeFileSync(
    staleReqFile,
    JSON.stringify({ document: staleDoc, referenceDocuments, report: dryBody.data.triage }),
  );
  const staleIo = await executeCli(
    [
      'dataset',
      'process',
      'triage',
      '--input',
      staleReqFile,
      '--apply',
      '--output',
      staleOutFile,
      '--force',
      '--json',
    ],
    deps,
  );
  assert.equal(staleIo.exitCode, 1);
  const staleBody = JSON.parse(staleIo.stdout);
  assert.equal(staleBody.outcome, 'triage_apply_rejected');
  assert.equal(staleBody.error.code, 'TRIAGE_PREIMAGE_FAILED');
  assert.equal(staleBody.data.reason, 'preimage_mismatch');
  assert.equal(existsSync(staleOutFile), false);

  // 3b. Stale external reference evidence (freight Flow unit changed kg*km -> t*km) rejects prior report!
  const changedUnitRefs = structuredClone(referenceDocuments);
  (
    changedUnitRefs[0] as {
      unitGroupDataSet: { units: { unit: Array<{ name: string }> } };
    }
  ).unitGroupDataSet.units.unit[0]!.name = 't*km';
  const staleRefReqFile = path.join(dir, 'triage-stale-ref.json');
  const staleRefOutFile = path.join(dir, 'triage-stale-ref-out.json');
  writeFileSync(
    staleRefReqFile,
    JSON.stringify({
      document: processDoc,
      referenceDocuments: changedUnitRefs,
      report: dryBody.data.triage,
    }),
  );
  const staleRefIo = await executeCli(
    [
      'dataset',
      'process',
      'triage',
      '--input',
      staleRefReqFile,
      '--apply',
      '--output',
      staleRefOutFile,
      '--json',
    ],
    deps,
  );
  assert.equal(staleRefIo.exitCode, 1);
  const staleRefBody = JSON.parse(staleRefIo.stdout);
  assert.equal(staleRefBody.outcome, 'triage_apply_rejected');
  assert.equal(staleRefBody.data.reason, 'report_stale');
  assert.equal(existsSync(staleRefOutFile), false);

  // 3c. Fresh matching prior report succeeds cleanly (both with hints and with zero hints)
  const freshPriorFile = path.join(dir, 'triage-fresh-prior.json');
  writeFileSync(
    freshPriorFile,
    JSON.stringify({ document: processDoc, referenceDocuments, report: dryBody.data.triage }),
  );
  const freshPriorIo = await executeCli(
    ['dataset', 'process', 'triage', '--input', freshPriorFile, '--apply', '--json'],
    deps,
  );
  assert.equal(freshPriorIo.exitCode, 0);
  assert.equal(JSON.parse(freshPriorIo.stdout).outcome, 'triage_hints_applied');

  // 4. --apply on document with no deterministic hints returns triage_no_deterministic_hints
  const cleanDoc = structuredClone(processDoc);
  cleanDoc.processDataSet.exchanges.exchange[0]!.resultingAmount = '1000';
  const cleanReqFile = path.join(dir, 'triage-clean.json');
  writeFileSync(cleanReqFile, JSON.stringify({ document: cleanDoc, referenceDocuments }));
  const cleanIo = await executeCli(
    ['dataset', 'process', 'triage', '--input', cleanReqFile, '--apply', '--json'],
    deps,
  );
  assert.equal(cleanIo.exitCode, 0);
  assert.equal(JSON.parse(cleanIo.stdout).outcome, 'triage_no_deterministic_hints');

  // 4b. Waste flow carrying toxicity CTUe property repaired safely with complete schema-valid Number of items GlobalReference
  const wasteToxFlow = makeFlowDoc({
    id: UUID_FLOW_EQUIP,
    baseName: 'Used filter cartridge',
    typeOfDataSet: 'Waste flow',
    flowPropertyId: UUID_FP_TOX,
    flowPropertyName: 'Freshwater ecotoxicity (CTUe)',
  });
  const countUgId = '40000000-0000-4000-8000-000000000099';
  const validNumberOfItemsRef = {
    '@type': 'flow property data set',
    '@refObjectId': UUID_FP_COUNT,
    '@version': '01.00.000',
    '@uri': `../flowproperties/${UUID_FP_COUNT}_01.00.000.xml`,
    'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Number of items' }],
  };
  const wasteRefs = [
    makeUnitGroupDoc(countUgId, 'Item(s)'),
    makeFlowPropertyDoc(UUID_FP_TOX, 'Freshwater ecotoxicity (CTUe)', countUgId),
  ];
  const wasteRepair = runInventoryTriageOperation('flow', {
    document: wasteToxFlow,
    referenceDocuments: wasteRefs,
    numberOfItemsReference: validNumberOfItemsRef,
    apply: true,
  });
  assert.equal(wasteRepair.hintsApplied, true);

  // 5. Report-wide atomic preimage & duplicate/overlapping target guards
  const directFail = applyInventoryTriageHints(staleDoc, dryBody.data.triage);
  assert.equal(directFail.applied, false);
  assert.equal(directFail.document.processDataSet.exchanges.exchange[0]!.resultingAmount, '2');

  // Chained second finding testing mutated value 1000 against original doc (value 1) fails Phase 1 preimage
  const chainedReport = {
    contract: INVENTORY_TRIAGE_CONTRACT,
    subject: { kind: 'process' as const, id: UUID_PROC, version: '01.00.000' },
    state: 'deterministic_fix_hint' as const,
    findings: [
      {
        rule: 'freight_reference_scale' as const,
        state: 'deterministic_fix_hint' as const,
        subject: { kind: 'process' as const, id: UUID_PROC, version: '01.00.000' },
        evidence: { exchange_ids: ['0'], detail: 'first' },
        operations: [
          {
            op: 'test' as const,
            path: '/processDataSet/exchanges/exchange/0/resultingAmount',
            value: '1',
          },
          {
            op: 'replace' as const,
            path: '/processDataSet/exchanges/exchange/0/resultingAmount',
            value: '1000',
          },
        ],
      },
      {
        rule: 'freight_reference_scale' as const,
        state: 'deterministic_fix_hint' as const,
        subject: { kind: 'process' as const, id: UUID_PROC, version: '01.00.000' },
        evidence: { exchange_ids: ['0'], detail: 'chained' },
        operations: [
          {
            op: 'test' as const,
            path: '/processDataSet/exchanges/exchange/0/resultingAmount',
            value: '1000',
          },
          {
            op: 'replace' as const,
            path: '/processDataSet/exchanges/exchange/0/resultingAmount',
            value: '1000000',
          },
        ],
      },
    ],
  };
  const chainedRes = applyInventoryTriageHints(processDoc, chainedReport);
  assert.equal(chainedRes.applied, false);
  assert.equal(chainedRes.reason, 'preimage_mismatch');

  // Duplicate replace target within a finding and across findings -> duplicate_target
  const dupTargetRes = applyInventoryTriageHints(
    { a: { b: '1', c: '2' } },
    {
      contract: INVENTORY_TRIAGE_CONTRACT,
      subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
      state: 'deterministic_fix_hint',
      findings: [
        {
          rule: 'freight_reference_scale',
          state: 'deterministic_fix_hint',
          subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
          evidence: { exchange_ids: ['0'], detail: 'dup' },
          operations: [
            { op: 'test', path: '/a/b', value: '1' },
            { op: 'replace', path: '/a/b', value: '2' },
            { op: 'replace', path: '/a/b', value: '3' },
          ],
        },
      ],
    },
  );
  assert.equal(dupTargetRes.applied, false);
  assert.equal(dupTargetRes.reason, 'duplicate_target');

  // Overlapping ancestor/descendant replace targets -> duplicate_target
  const overlapRes = applyInventoryTriageHints(
    { a: { b: '1' } },
    {
      contract: INVENTORY_TRIAGE_CONTRACT,
      subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
      state: 'deterministic_fix_hint',
      findings: [
        {
          rule: 'freight_reference_scale',
          state: 'deterministic_fix_hint',
          subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
          evidence: { exchange_ids: ['0'], detail: 'child' },
          operations: [
            { op: 'test', path: '/a/b', value: '1' },
            { op: 'replace', path: '/a/b', value: '2' },
          ],
        },
        {
          rule: 'freight_reference_scale',
          state: 'deterministic_fix_hint',
          subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
          evidence: { exchange_ids: ['0'], detail: 'parent' },
          operations: [
            { op: 'test', path: '/a', value: { b: '1' } },
            { op: 'replace', path: '/a', value: { b: '3' } },
          ],
        },
      ],
    },
  );
  assert.equal(overlapRes.applied, false);
  assert.equal(overlapRes.reason, 'duplicate_target');

  // Cross-finding Phase 2 container preimage conflict rolls back atomically to original snapshot
  const phase2Conflict = applyInventoryTriageHints(
    { a: { x: '1', y: '1' } },
    {
      contract: INVENTORY_TRIAGE_CONTRACT,
      subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
      state: 'deterministic_fix_hint',
      findings: [
        {
          rule: 'freight_reference_scale',
          state: 'deterministic_fix_hint',
          subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
          evidence: { exchange_ids: ['0'], detail: 'mutate x' },
          operations: [
            { op: 'test', path: '/a/x', value: '1' },
            { op: 'replace', path: '/a/x', value: '2' },
          ],
        },
        {
          rule: 'ground_particulate_compartment',
          state: 'deterministic_fix_hint',
          subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
          evidence: { exchange_ids: ['1'], detail: 'guard whole /a and mutate y' },
          operations: [
            { op: 'test', path: '/a', value: { x: '1', y: '1' } },
            { op: 'replace', path: '/a/y', value: '2' },
          ],
        },
      ],
    },
  );
  assert.equal(phase2Conflict.applied, false);
  assert.equal(phase2Conflict.reason, 'preimage_mismatch');
  assert.deepEqual(phase2Conflict.document, { a: { x: '1', y: '1' } });

  // 6. Bounded triage_summary stdout projection vs complete --output artifact (10 unresolved exchanges)
  const manyUnresolvedDoc = structuredClone(processDoc);
  manyUnresolvedDoc.processDataSet.exchanges.exchange = Array.from({ length: 10 }, (_, idx) => ({
    '@dataSetInternalID': String(idx),
    exchangeDirection: 'Output',
    resultingAmount: '1',
    referenceToFlowDataSet: {
      '@type': 'flow data set',
      '@refObjectId': `20000000-0000-4000-8000-0000000000${String(10 + idx)}`,
      '@version': '01.00.000',
      '@uri': `../flows/missing-${idx}.xml`,
      'common:shortDescription': [{ '@xml:lang': 'en', '#text': `Missing ${idx}` }],
    },
  }));
  const manyReqFile = path.join(dir, 'many-triage.json');
  const manyOutFile = path.join(dir, 'many-triage-out.json');
  writeFileSync(manyReqFile, JSON.stringify({ document: manyUnresolvedDoc }));
  const manyIo = await executeCli(
    ['dataset', 'process', 'triage', '--input', manyReqFile, '--output', manyOutFile, '--json'],
    deps,
  );
  assert.equal(manyIo.exitCode, 0);
  const manyStdout = JSON.parse(manyIo.stdout);
  assert.equal(manyStdout.completeness.stdoutProjection, 'triage_summary');
  assert.equal(manyStdout.completeness.truncated, true);
  assert.equal(manyStdout.data.triage.findings.length, 5);
  assert.ok(manyStdout.data.triage.findingCount >= 10);
  const manyArtifact = JSON.parse(readFileSync(manyOutFile, 'utf8'));
  assert.equal(manyArtifact.triage.findings.length, manyStdout.data.triage.findingCount);

  // 7. Help surface for dataset process triage
  const helpIo = await executeCli(['dataset', 'process', 'triage', '--help', '--json'], deps);
  assert.equal(helpIo.exitCode, 0);
  assert.equal(JSON.parse(helpIo.stdout).command, 'dataset process triage');
});

test('rejects invalid triage inputs, references-only validate, and run options fail-closed with safe exit-2 messages', async (t) => {
  const dir = makeTempDir(t);
  const { processDoc } = makeFreightProcessFixture();
  const validFlow = makeFlowDoc({
    id: UUID_FLOW_EQUIP,
    baseName: 'Pump',
    typeOfDataSet: 'Product flow',
    flowPropertyId: UUID_FP_COUNT,
    flowPropertyName: 'Number of items',
  });
  const validNumberOfItemsRef = {
    '@type': 'flow property data set',
    '@refObjectId': UUID_FP_COUNT,
    '@version': '01.00.000',
    '@uri': `../flowproperties/${UUID_FP_COUNT}_01.00.000.xml`,
    'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Number of items' }],
  };
  const validExchangeUse = {
    id: '9',
    pointer: '/processDataSet/exchanges/exchange/9',
    direction: 'Input' as const,
    flowReference: { '@refObjectId': UUID_FLOW_EQUIP, '@version': '01.00.000' },
    flow: {
      subject: { kind: 'flow' as const, id: UUID_FLOW_EQUIP, version: '01.00.000' },
      type: 'Product' as const,
      unit: 'Item(s)',
    },
  };

  // Valid extractTidasTriageRunOptions with complete schema-valid GlobalReference & valid exchange uses
  const parsedOpts = extractTidasTriageRunOptions({
    activity: 'aviation',
    boundary: 'high_purity',
    numberOfItemsReference: validNumberOfItemsRef,
    standardAirFlowDocuments: [validFlow],
    characterizedDirections: { [`${UUID_FLOW_PM_STD}@01.00.000`]: 'Output' },
    otherFlowUses: [validExchangeUse],
  });
  assert.equal(parsedOpts.activity, 'aviation');
  assert.equal(parsedOpts.boundary, 'high_purity');

  const parsedOptsSingletonDesc = extractTidasTriageRunOptions({
    numberOfItemsReference: {
      ...validNumberOfItemsRef,
      'common:shortDescription': { '@xml:lang': 'en', '#text': 'Number of items' },
    },
  });
  assert.ok(parsedOptsSingletonDesc.numberOfItemsReference);

  const invalidOptionInputs: Record<string, unknown>[] = [
    { activity: 'sea' },
    { boundary: 'unknown_boundary' },
    { boundary: 123 },
    { numberOfItemsReference: 'bad' },
    { numberOfItemsReference: {} },
    { numberOfItemsReference: { ...validNumberOfItemsRef, '@type': 'flow data set' } },
    { numberOfItemsReference: { ...validNumberOfItemsRef, '@version': 'latest' } },
    { numberOfItemsReference: { ...validNumberOfItemsRef, 'common:shortDescription': [] } },
    { numberOfItemsReference: { ...validNumberOfItemsRef, 'common:shortDescription': {} } },
    { standardAirFlowDocuments: ['bad'] },
    { characterizedDirections: 'bad' },
    { characterizedDirections: { a: 'Sideways' } },
    { otherFlowUses: 'bad' },
    { otherFlowUses: ['bad'] },
    { otherFlowUses: [{ id: '9' }] },
    { otherFlowUses: [{ ...validExchangeUse, id: '' }] },
    { otherFlowUses: [{ ...validExchangeUse, pointer: 'relative' }] },
    { otherFlowUses: [{ ...validExchangeUse, direction: 'Sideways' }] },
    { otherFlowUses: [{ ...validExchangeUse, flowReference: 'bad' }] },
    { otherFlowUses: [{ ...validExchangeUse, flow: 'bad' }] },
    { otherFlowUses: [{ ...validExchangeUse, flow: { ...validExchangeUse.flow, type: 'Bogus' } }] },
    { otherFlowUses: [{ ...validExchangeUse, flow: { ...validExchangeUse.flow, unit: 42 } }] },
  ];
  for (const input of invalidOptionInputs) {
    assert.throws(
      () => extractTidasTriageRunOptions(input),
      (error: unknown) => error instanceof CliError && error.code === 'TRIAGE_INPUT_INVALID',
    );
  }

  const invalidRequests: Array<['process' | 'flow', Record<string, unknown>, string]> = [
    ['process', { bogus: true }, 'TRIAGE_INPUT_INVALID'],
    ['process', {}, 'TRIAGE_INPUT_INVALID'],
    ['process', { normalized: {}, document: processDoc }, 'TRIAGE_INPUT_INVALID'],
    ['process', { normalized: {}, apply: true }, 'TRIAGE_APPLY_DOCUMENT_REQUIRED'],
    ['process', { normalized: {}, activity: 'ground' }, 'TRIAGE_INPUT_INVALID'],
    ['process', { normalized: 'bad' }, 'TRIAGE_INPUT_INVALID'],
    [
      'process',
      { normalized: { subject: { kind: 'flow', id: 'a', version: '01.00.000' } } },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        normalized: {
          subject: { kind: 'process', id: 'a', version: '01.00.000' },
          otherFlowUses: 'bad',
        },
      },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        normalized: {
          subject: { kind: 'process', id: 'a', version: '01.00.000' },
          referenceId: 123,
          exchanges: [],
        },
      },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        normalized: {
          subject: { kind: 'process', id: 'a', version: '01.00.000' },
          referenceId: null,
        },
      },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        normalized: {
          subject: { kind: 'process', id: 'a', version: '01.00.000' },
          referenceId: '0',
          otherFlowUses: [validExchangeUse],
          exchanges: [{ ...validExchangeUse, direction: 'Sideways' }],
        },
      },
      'TRIAGE_INPUT_INVALID',
    ],
    ['process', { document: 'bad' }, 'TRIAGE_INPUT_INVALID'],
    ['process', { document: validFlow }, 'TRIAGE_INPUT_INVALID'],
    ['process', { document: { ...processDoc, ...validFlow } }, 'TRIAGE_INPUT_INVALID'],
    ['flow', { document: processDoc }, 'TRIAGE_INPUT_INVALID'],
    ['process', { document: processDoc, referenceDocuments: ['bad'] }, 'TRIAGE_INPUT_INVALID'],
    ['process', { document: processDoc, report: {} }, 'TRIAGE_INPUT_INVALID'],
    [
      'process',
      { document: processDoc, report: { contract: 'wrong' }, apply: true },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        document: processDoc,
        report: {
          contract: INVENTORY_TRIAGE_CONTRACT,
          state: 'pass',
          subject: { kind: 'flow', id: 'a', version: '01.00.000' },
          findings: [],
        },
        apply: true,
      },
      'TRIAGE_INPUT_INVALID',
    ],
    [
      'process',
      {
        document: processDoc,
        report: {
          contract: INVENTORY_TRIAGE_CONTRACT,
          state: 'review_required',
          subject: { kind: 'process', id: 'a', version: '01.00.000' },
          findings: [{ rule: 'freight_reference_scale', state: 'bogus' }],
        },
        apply: true,
      },
      'TRIAGE_INPUT_INVALID',
    ],
  ];

  for (const [type, req, code] of invalidRequests) {
    assert.throws(
      () => runInventoryTriageOperation(type, req),
      (error: unknown) => error instanceof CliError && error.code === code,
      `${type}:${code}`,
    );
  }

  // CLI command-level exit-2 validation guards preserve field-specific messages
  const deps = {
    env: {},
    dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
    fetchImpl: async () => {
      throw new Error('offline guard must reject before network');
    },
  };
  const procFile = path.join(dir, 'guard-proc.json');
  const badInputFile = path.join(dir, 'guard-bad-triage.json');
  const badRefsFile = path.join(dir, 'guard-bad-refs.json');
  const goodRefsWithOptFile = path.join(dir, 'guard-opt-refs.json');
  const mismatchedNormFile = path.join(dir, 'guard-mismatch-norm.json');
  const validNormFile = path.join(dir, 'guard-valid-norm.json');
  writeFileSync(procFile, JSON.stringify(processDoc));
  writeFileSync(badInputFile, JSON.stringify({ extra: 1 }));
  writeFileSync(badRefsFile, JSON.stringify({ documents: [], unknownOption: true }));
  writeFileSync(goodRefsWithOptFile, JSON.stringify({ documents: [], activity: 'ground' }));
  writeFileSync(
    mismatchedNormFile,
    JSON.stringify({
      normalized: {
        subject: {
          kind: 'process',
          id: '00000000-0000-4000-8000-000000000000',
          version: '01.00.000',
        },
        referenceId: null,
        exchanges: [],
      },
    }),
  );
  writeFileSync(
    validNormFile,
    JSON.stringify({
      normalized: {
        subject: { kind: 'process', id: UUID_PROC, version: '01.00.000' },
        referenceId: null,
        exchanges: [],
      },
    }),
  );

  // --checks references --inventory-triage rejected fail-closed before remote dispatch
  const refsOnlyIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'references',
      '--inventory-triage',
      '--json',
    ],
    deps,
  );
  assert.equal(refsOnlyIo.exitCode, 2);
  assert.equal(JSON.parse(refsOnlyIo.stdout).error.code, 'CHECKS_UNSUPPORTED');

  // --inventory-triage-input without --inventory-triage
  const noFlagIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'schema',
      '--inventory-triage-input',
      validNormFile,
      '--json',
    ],
    deps,
  );
  assert.equal(noFlagIo.exitCode, 2);
  assert.equal(JSON.parse(noFlagIo.stdout).error.code, 'TRIAGE_INPUT_INVALID');

  // Bad --inventory-triage-input shape & mismatched subject identity
  const badShapeIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--inventory-triage-input',
      badInputFile,
      '--json',
    ],
    deps,
  );
  assert.equal(badShapeIo.exitCode, 2);
  assert.equal(JSON.parse(badShapeIo.stdout).error.code, 'TRIAGE_INPUT_INVALID');

  const mismatchIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--inventory-triage-input',
      mismatchedNormFile,
      '--json',
    ],
    deps,
  );
  assert.equal(mismatchIo.exitCode, 2);
  assert.match(JSON.parse(mismatchIo.stdout).error.message, /canonical candidate dataset/u);

  // Unknown key in --reference-documents under --inventory-triage & combining raw options with --inventory-triage-input
  const unknownRefOptIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--reference-documents',
      badRefsFile,
      '--json',
    ],
    deps,
  );
  assert.equal(unknownRefOptIo.exitCode, 2);
  assert.match(JSON.parse(unknownRefOptIo.stdout).error.message, /unknownOption/u);

  const conflictOptIo = await executeCli(
    [
      'dataset',
      'process',
      'validate',
      '--input',
      procFile,
      '--checks',
      'schema',
      '--inventory-triage',
      '--inventory-triage-input',
      validNormFile,
      '--reference-documents',
      goodRefsWithOptFile,
      '--json',
    ],
    deps,
  );
  assert.equal(conflictOptIo.exitCode, 2);
  assert.match(JSON.parse(conflictOptIo.stdout).error.message, /cannot be combined/u);

  // Safe field-specific exit-2 message preserved on standalone triage failure
  const badStandaloneIo = await executeCli(
    ['dataset', 'process', 'triage', '--input', badInputFile, '--json'],
    deps,
  );
  assert.equal(badStandaloneIo.exitCode, 2);
  assert.match(JSON.parse(badStandaloneIo.stdout).error.message, /Unsupported triage request/u);

  assert.equal(typeof analyzeInventoryTriage, 'function');
});
