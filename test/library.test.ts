import assert from 'node:assert/strict';
import test from 'node:test';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { executeCli, type CliDeps } from '../src/cli.js';
import { prepareModel } from '../src/application/model-calculation.js';
import type { DatasetImportLcaReport } from '../src/lib/dataset/import-lca.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const dotEnvStatus = { loaded: false, path: '/unused/.env', count: 0 };

const UG_MASS_ID = '93a60a56-a3c8-22da-a746-0800200c9a66';
const UG_ENERGY_ID = '93a60a56-a3c8-11da-a746-0800200c9a66';
const FP_MASS_ID = '93a60a56-a3c8-11da-a746-0800200b9a66';
const FP_ENERGY_ID = '93a60a56-a3c8-11da-a746-0800200c9a67';
const FLOW_ELEC_ID = '11111111-1111-4111-8111-111111111111';
const FLOW_CO2_ID = '22222222-2222-4222-8222-222222222222';
const FLOW_CH4_ID = '33333333-3333-4333-8333-333333333333';
const FLOW_STEEL_ID = '44444444-4444-4444-8444-444444444444';
const FLOW_WASTE_ID = '55555555-5555-4555-8555-555555555555';
const PROC_ELEC_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const PROC_STEEL_ID = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const PROC_MULTI_ID = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';

function makeUnitGroup(id: string, name: string) {
  return {
    unitGroupDataSet: {
      unitGroupInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: { referenceToReferenceUnit: '0' },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      units: { unit: [{ '@dataSetInternalID': '0', name }] },
    },
  };
}

function makeFlowProperty(id: string, unitGroupId: string) {
  return {
    flowPropertyDataSet: {
      flowPropertiesInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: {
          referenceToReferenceUnitGroup: { '@refObjectId': unitGroupId, '@version': '01.00.000' },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
    },
  };
}

function makeFlow(id: string, flowType: string, fpId: string) {
  return {
    flowDataSet: {
      flowInformation: {
        dataSetInformation: { 'common:UUID': id },
        quantitativeReference: { referenceToReferenceFlowProperty: '0' },
      },
      modellingAndValidation: {
        LCIMethod: { typeOfDataSet: flowType },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      flowProperties: {
        flowProperty: {
          '@dataSetInternalID': '0',
          referenceToFlowPropertyDataSet: { '@refObjectId': fpId, '@version': '01.00.000' },
        },
      },
    },
  };
}

function makeElectricityProcess(version = '01.00.000') {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': PROC_ELEC_ID,
          name: {
            baseName: [
              { '@xml:lang': 'en', '#text': 'Electricity, high voltage' },
              { '@xml:lang': 'zh', '#text': '高压电力' },
            ],
            treatmentStandardsRoutes: [
              { '@xml:lang': 'en', '#text': 'grid mix' },
              { '@xml:lang': 'zh', '#text': '电网组合' },
            ],
            mixAndLocationTypes: [
              { '@xml:lang': 'en', '#text': 'production mix' },
              { '@xml:lang': 'zh', '#text': '生产组合' },
            ],
            functionalUnitFlowProperties: [{ '@xml:lang': 'en', '#text': 'kWh' }],
          },
          classificationInformation: {
            'common:classification': {
              'common:class': [
                { '@level': '0', '#text': 'Energy' },
                { '@level': '1', '#text': 'Electric power generation' },
              ],
            },
          },
          'common:generalComment': { '@xml:lang': 'en', '#text': 'Chinese grid mix LCI process.' },
        },
        quantitativeReference: { referenceToReferenceFlow: '1' },
        time: { 'common:referenceYear': 2025 },
        geography: { locationOfOperationSupplyOrProduction: { '@location': 'CN' } },
      },
      modellingAndValidation: {
        LCIMethodAndAllocation: { typeOfDataSet: 'LCI result' },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
      exchanges: {
        exchange: [
          {
            '@dataSetInternalID': '1',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_ELEC_ID,
              '@version': '01.00.000',
              'common:shortDescription': {
                '@xml:lang': 'en',
                '#text': 'Electricity, high voltage',
              },
            },
            exchangeDirection: 'Output',
            meanAmount: '1',
            resultingAmount: '1',
            quantitativeReference: true,
          },
          {
            '@dataSetInternalID': '2',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_CO2_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Carbon dioxide, fossil' },
            },
            exchangeDirection: 'Output',
            meanAmount: '0.4',
            resultingAmount: '0.4',
          },
          {
            '@dataSetInternalID': '3',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_CO2_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Carbon dioxide, fossil' },
            },
            exchangeDirection: 'Output',
            meanAmount: '0.25',
            resultingAmount: '0.25',
          },
          {
            '@dataSetInternalID': '4',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_CH4_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Methane' },
            },
            exchangeDirection: 'Output',
            meanAmount: 0.5,
            resultingAmount: 0.5,
          },
          {
            '@dataSetInternalID': '5',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_CH4_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Methane' },
            },
            exchangeDirection: 'Output',
            meanAmount: -0.5,
            resultingAmount: -0.5,
          },
          {
            '@dataSetInternalID': '6',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_STEEL_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Steel' },
            },
            exchangeDirection: 'Input',
            meanAmount: '0.1',
            resultingAmount: '0.1',
          },
          {
            '@dataSetInternalID': '7',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_WASTE_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Ash waste' },
            },
            exchangeDirection: 'Output',
            meanAmount: '0.02',
            resultingAmount: '0.02',
          },
        ],
      },
    },
  };
}

function makeSteelProcess(id = PROC_STEEL_ID, version = '01.00.000') {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: [
              'Hot rolled steel',
              { '@xml:lang': 'zh-CN', '#text': '热轧钢生产' },
              { '@xml:lang': 'de', '#text': '' },
              null,
            ],
          },
          classificationInformation: {
            'common:classification': {
              'common:class': ['not-an-object', { '@level': '0', '#text': 'Metals' }],
            },
          },
        },
        quantitativeReference: { referenceToReferenceFlow: ['10'] },
        geography: { locationOfOperationSupplyOrProduction: { '@location': 'GLO' } },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
      exchanges: {
        exchange: {
          '@dataSetInternalID': '10',
          referenceToFlowDataSet: {
            '@refObjectId': FLOW_STEEL_ID,
            '@version': '01.00.000',
            'common:shortDescription': 'Steel coil',
          },
          exchangeDirection: 'Output',
          meanAmount: 2,
          location: 'GLO',
        },
      },
    },
  };
}

function writeTidasTree(tidasDir: string) {
  for (const sub of ['unitgroups', 'flowproperties', 'flows', 'processes']) {
    mkdirSync(path.join(tidasDir, sub), { recursive: true });
  }
  writeFileSync(
    path.join(tidasDir, 'unitgroups', 'mass.json'),
    JSON.stringify(makeUnitGroup(UG_MASS_ID, 'kg')),
  );
  writeFileSync(
    path.join(tidasDir, 'unitgroups', 'energy.json'),
    JSON.stringify(makeUnitGroup(UG_ENERGY_ID, 'kWh')),
  );
  writeFileSync(
    path.join(tidasDir, 'unitgroups', 'incomplete.json'),
    JSON.stringify({ unitGroupDataSet: {} }),
  );
  writeFileSync(
    path.join(tidasDir, 'flowproperties', 'mass.json'),
    JSON.stringify(makeFlowProperty(FP_MASS_ID, UG_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flowproperties', 'energy.json'),
    JSON.stringify(makeFlowProperty(FP_ENERGY_ID, UG_ENERGY_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flowproperties', 'incomplete.json'),
    JSON.stringify({ flowPropertyDataSet: {} }),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'elec.json'),
    JSON.stringify(makeFlow(FLOW_ELEC_ID, 'Product flow', FP_ENERGY_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'co2.json'),
    JSON.stringify(makeFlow(FLOW_CO2_ID, 'Elementary flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'ch4.json'),
    JSON.stringify(makeFlow(FLOW_CH4_ID, 'Elementary flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'steel.json'),
    JSON.stringify(makeFlow(FLOW_STEEL_ID, 'Product flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'waste.json'),
    JSON.stringify(makeFlow(FLOW_WASTE_ID, 'Waste flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'incomplete.json'),
    JSON.stringify({ flowDataSet: {} }),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'unmapped-unit.json'),
    JSON.stringify(
      makeFlow('99999999-9999-4999-8999-999999999999', 'Elementary flow', 'missing-fp'),
    ),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '01-elec.json'),
    JSON.stringify(makeElectricityProcess('01.00.000')),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '02-steel.json'),
    JSON.stringify(makeSteelProcess(PROC_STEEL_ID, '01.00.000')),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '03-multi-v1.json'),
    JSON.stringify(makeSteelProcess(PROC_MULTI_ID, '01.00.000')),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '04-multi-v2.json'),
    JSON.stringify(makeSteelProcess(PROC_MULTI_ID, '01.00.001')),
  );
}

function makeFakeImportReport(outputDir: string, complete = true): DatasetImportLcaReport {
  const tidasDir = path.join(outputDir, 'tidas');
  if (complete) writeTidasTree(tidasDir);
  return {
    schema_version: 'tiangong-lca.dataset-import-lca-report.v2',
    status: complete ? 'succeeded' : 'failed',
    exit_class: complete ? 'success' : 'data-issues',
    exit_code: complete ? 0 : 2,
    generated_at_utc: '2026-12-30T00:00:00.000Z',
    input_path: '/tmp/source.zip',
    output_dir: outputDir,
    from_format: 'ecospold2',
    target: 'tidas',
    tidas: {
      executable: 'tidas',
      version: '0.3.0',
      operation_report_schema: 'tidas.operation-report.v1',
      import_report_schema: 'tidas.import-execution-report.v1',
    },
    command: { args: [], cwd: outputDir, stderr: '' },
    operation_report: {
      schema_version: 'tidas.operation-report.v1',
      command: 'import',
      status: complete ? 'succeeded' : 'failed',
      exit_class: complete ? 'success' : 'data-issues',
      completeness: complete ? 'complete' : 'partial',
      invocation: {
        schema_version: 'tidas.invocation-context.v1',
        input_policy: 'explicit-path-or-dash',
        report_destination: 'stdout',
        diagnostic_destination: 'stderr',
      },
      summary: {},
      diagnostics: [],
      artifacts: [],
      next_actions: [],
    },
    files: {
      report: null,
      native_import_report: path.join(outputDir, 'import-report.json'),
      issues: path.join(outputDir, 'issues.jsonl'),
      tidas_dir: complete ? tidasDir : null,
      ilcd_dir: null,
      mapping_csv: null,
      process_bundles_dir: null,
    },
  };
}

test('library import, offline EN/CJK search, inspect, and license-guarded export-lci work end to end', async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'cli-library-e2e-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const sourceZip = path.join(root, 'ecoinvent-demo.zip');
  writeFileSync(sourceZip, 'placeholder');
  const libDir = path.join(root, 'lib');

  const noNetwork: FetchLike = async () => {
    throw new Error('offline library commands must not fetch');
  };
  const makeDeps = (complete = true): CliDeps => ({
    env: {},
    dotEnvStatus,
    fetchImpl: noNetwork,
    runDatasetImportLcaConvertImpl: async (options) =>
      makeFakeImportReport(options.outputDir, complete),
  });

  // 1. Import with default license (allowExport: false).
  const restrictedImport = await executeCli(
    ['--offline', 'library', 'import', '--input', sourceZip, '--library-dir', libDir, '--json'],
    makeDeps(),
  );
  assert.equal(restrictedImport.exitCode, 0, restrictedImport.stdout);
  const restrictedBody = JSON.parse(restrictedImport.stdout);
  assert.equal(restrictedBody.outcome, 'library_imported');
  assert.equal(restrictedBody.data.library.name, 'ecoinvent-demo');
  assert.equal(restrictedBody.data.library.license, 'unspecified');
  assert.equal(restrictedBody.data.library.allowExport, false);
  assert.equal(restrictedBody.data.library.processCount, 4);
  assert.ok(existsSync(path.join(libDir, 'library.sqlite')));
  assert.ok(existsSync(path.join(libDir, 'manifest.json')));

  // Export blocked when library does not permit export.
  const blockedExportPath = path.join(root, 'blocked-lci.json');
  const blockedExport = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_ELEC_ID,
      '--output',
      blockedExportPath,
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(blockedExport.exitCode, 1);
  assert.equal(JSON.parse(blockedExport.stdout).error.code, 'LIBRARY_EXPORT_FORBIDDEN');
  assert.equal(existsSync(blockedExportPath), false);

  // 2. Re-import same library name with --allow-export and explicit license.
  const allowedImport = await executeCli(
    [
      '--offline',
      'library',
      'import',
      '--input',
      sourceZip,
      '--library-dir',
      libDir,
      '--name',
      'ecoinvent-demo',
      '--license',
      'CC-BY-4.0',
      '--allow-export',
      '--from-format',
      'ecospold2',
      '--tidas-bin',
      'tidas',
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(allowedImport.exitCode, 0, allowedImport.stdout);
  assert.equal(JSON.parse(allowedImport.stdout).data.library.allowExport, true);
  const manifest = JSON.parse(readFileSync(path.join(libDir, 'manifest.json'), 'utf8'));
  assert.equal(manifest.libraries.length, 1);

  // 3. Search: English FTS (unicode61), 3+ char CJK & English substring (trigram), 1-2 char CJK (INSTR fallback), location, limit, punctuation.
  const enSearch = await executeCli(
    ['--offline', 'library', 'search', '--library-dir', libDir, '--query', 'electricity', '--json'],
    makeDeps(),
  );
  assert.equal(enSearch.exitCode, 0);
  const enItems = JSON.parse(enSearch.stdout).data.items;
  assert.equal(enItems.length, 1);
  assert.equal(enItems[0].processId, PROC_ELEC_ID);
  assert.equal(enItems[0].matchSource, 'fts');

  const cjkTrigram = await executeCli(
    ['--offline', 'library', 'search', '--library-dir', libDir, '--query', '热轧钢', '--json'],
    makeDeps(),
  );
  assert.equal(cjkTrigram.exitCode, 0);
  const cjkTriItems = JSON.parse(cjkTrigram.stdout).data.items;
  assert.ok(cjkTriItems.some((item: { processId: string }) => item.processId === PROC_STEEL_ID));
  assert.equal(cjkTriItems[0].matchSource, 'trigram');

  const enSubstring = await executeCli(
    ['--offline', 'library', 'search', '--library-dir', libDir, '--query', 'electr', '--json'],
    makeDeps(),
  );
  assert.equal(enSubstring.exitCode, 0);
  assert.equal(JSON.parse(enSubstring.stdout).data.items[0].matchSource, 'trigram');

  const cjkShort = await executeCli(
    ['--offline', 'library', 'search', '--library-dir', libDir, '--query', '电力', '--json'],
    makeDeps(),
  );
  assert.equal(cjkShort.exitCode, 0);
  const cjkShortItems = JSON.parse(cjkShort.stdout).data.items;
  assert.equal(cjkShortItems.length, 1);
  assert.equal(cjkShortItems[0].processId, PROC_ELEC_ID);
  assert.equal(cjkShortItems[0].matchSource, 'substring');

  const locationHit = await executeCli(
    [
      '--offline',
      'library',
      'search',
      '--library-dir',
      libDir,
      '--query',
      'steel',
      '--location',
      'glo',
      '--limit',
      '1',
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(locationHit.exitCode, 0);
  assert.equal(JSON.parse(locationHit.stdout).data.items.length, 1);

  const punctuationSearch = await executeCli(
    [
      '--offline',
      'library',
      'search',
      '--library-dir',
      libDir,
      '--query',
      'CO2 (fossil) / "100%"',
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(punctuationSearch.exitCode, 0);
  assert.equal(JSON.parse(punctuationSearch.stdout).data.count, 0);

  // 4. Inspect single version, ambiguous multi-version, and disambiguated version.
  const inspected = await executeCli(
    [
      '--offline',
      'library',
      'inspect',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_ELEC_ID,
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(inspected.exitCode, 0);
  const inspectedBody = JSON.parse(inspected.stdout);
  assert.equal(inspectedBody.data.process.nameZh, '高压电力；电网组合；生产组合');
  assert.equal(inspectedBody.data.exchanges.length, 7);
  assert.equal(inspectedBody.data.exchanges[0].isReference, true);

  const ambiguous = await executeCli(
    [
      '--offline',
      'library',
      'inspect',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_MULTI_ID,
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(ambiguous.exitCode, 1);
  assert.equal(JSON.parse(ambiguous.stdout).error.code, 'LIBRARY_PROCESS_AMBIGUOUS');

  const disambiguated = await executeCli(
    [
      '--offline',
      'library',
      'inspect',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_MULTI_ID,
      '--version',
      '01.00.001',
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(disambiguated.exitCode, 0);
  assert.equal(JSON.parse(disambiguated.stdout).data.process.version, '01.00.001');

  // 5. Export LCI and verify exact model_calculate + prepareModel compatibility.
  const lciOutputPath = path.join(root, 'bg-elec.json');
  const exported = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_ELEC_ID,
      '--output',
      lciOutputPath,
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(exported.exitCode, 0, exported.stdout);
  const exportedBody = JSON.parse(exported.stdout);
  assert.equal(exportedBody.data.nonzeroCount, 1);
  assert.equal(exportedBody.data.skippedNonElementaryCount, 2);
  assert.equal(exportedBody.completeness.unitResolutionComplete, true);
  assert.equal(exportedBody.warnings[0].code, 'NON_ELEMENTARY_EXCHANGES_SKIPPED');

  const artifact = JSON.parse(readFileSync(lciOutputPath, 'utf8'));
  assert.equal(artifact.schemaVersion, 1);
  assert.equal(artifact.kind, 'lci');
  assert.equal(artifact.complete, true);
  assert.deepEqual(artifact.source, { id: PROC_ELEC_ID, version: '01.00.000' });
  assert.equal(artifact.result.quantitativeReference.value, 1);
  assert.equal(artifact.result.quantitativeReference.amountField, 'resultingAmount');
  assert.equal(artifact.result.quantitativeReference.unit.name, 'kWh');
  assert.equal(artifact.data.nonzeroCount, 1);
  assert.equal(artifact.data.items[0].amount, 0.65);
  assert.equal(artifact.data.items[0].key.unit.name, 'kg');

  // Verify overwrite protection and --force.
  const noOverwrite = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_ELEC_ID,
      '--output',
      lciOutputPath,
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(noOverwrite.exitCode, 2);
  assert.equal(JSON.parse(noOverwrite.stdout).error.code, 'OUTPUT_UNAVAILABLE');

  const forcedExport = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_ELEC_ID,
      '--output',
      lciOutputPath,
      '--force',
      '--json',
    ],
    makeDeps(),
  );
  assert.equal(forcedExport.exitCode, 0);

  // Verify prepareModel accepts the exported LCI background artifact directly.
  const modelDoc = {
    lifeCycleModelDataSet: {
      lifeCycleModelInformation: {
        dataSetInformation: { 'common:UUID': 'dddddddd-dddd-4ddd-8ddd-dddddddddddd' },
        technology: {
          processes: {
            processInstance: [
              { referenceToProcess: { '@refObjectId': PROC_ELEC_ID, '@version': '01.00.000' } },
            ],
          },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
    },
  };
  const prepared = await prepareModel(
    {
      model: { content: modelDoc },
      datasets: [{ content: makeElectricityProcess('01.00.000') }],
      backgrounds: [{ content: artifact }],
      methods: [{ id: 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee', version: '01.00.000' }],
    },
    {
      load: async (selection) => selection.content as Record<string, unknown>,
      read: async () => {
        throw new Error('no remote lookup');
      },
    },
  );
  assert.equal(prepared.schemaVersion, 'lca.model-input.v1');
  assert.equal((prepared.backgrounds as unknown[]).length, 1);

  // Incomplete import fails closed.
  const incomplete = await executeCli(
    [
      'library',
      'import',
      '--input',
      sourceZip,
      '--library-dir',
      path.join(root, 'bad-lib'),
      '--json',
    ],
    makeDeps(false),
  );
  assert.equal(incomplete.exitCode, 1);
  assert.equal(JSON.parse(incomplete.stdout).error.code, 'LIBRARY_IMPORT_INCOMPLETE');
});

test('library pull-tiangong fetches explicit public processes and indexes them for offline use', async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'cli-library-pull-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const outDir = path.join(root, 'tiangong-lib');
  const seenUrls: string[] = [];

  const fetchImpl: FetchLike = async (input) => {
    const url = String(input);
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    seenUrls.push(url);
    const parsed = new URL(url);
    assert.equal(parsed.searchParams.get('state_code'), 'eq.100');
    const id = parsed.searchParams.get('id')?.replace('eq.', '');
    if (id === PROC_ELEC_ID) {
      return new Response(
        JSON.stringify([
          { id: PROC_ELEC_ID, version: '01.00.000', json: makeElectricityProcess() },
        ]),
        { headers: { 'content-type': 'application/json' } },
      );
    }
    if (id === PROC_STEEL_ID) {
      return new Response(
        JSON.stringify([{ id: PROC_STEEL_ID, version: '01.00.000', json: makeSteelProcess() }]),
        { headers: { 'content-type': 'application/json' } },
      );
    }
    return new Response(JSON.stringify([]), { headers: { 'content-type': 'application/json' } });
  };

  const deps: CliDeps = {
    env: buildSupabaseTestEnv(),
    dotEnvStatus,
    fetchImpl,
  };

  // Single pull with explicit --version and --name.
  const singlePull = await executeCli(
    [
      'library',
      'pull-tiangong',
      '--output-dir',
      outDir,
      '--process-id',
      PROC_ELEC_ID,
      '--version',
      '01.00.000',
      '--name',
      'tg-custom',
      '--json',
    ],
    deps,
  );
  assert.equal(singlePull.exitCode, 0, singlePull.stdout);
  const singleBody = JSON.parse(singlePull.stdout);
  assert.equal(singleBody.outcome, 'library_tiangong_pulled');
  assert.equal(singleBody.data.library.allowExport, true);
  assert.equal(singleBody.data.library.license, 'public-tiangong');
  assert.equal(singleBody.data.fetchedProcesses.length, 1);

  // Multi-ID pull (both repeated and comma-separated) with default name & latest version.
  const multiPull = await executeCli(
    [
      'library',
      'pull-tiangong',
      '--output-dir',
      outDir,
      '--process-id',
      `${PROC_ELEC_ID},${PROC_STEEL_ID}`,
      '--process-id',
      PROC_STEEL_ID,
      '--json',
    ],
    deps,
  );
  assert.equal(multiPull.exitCode, 0, multiPull.stdout);
  assert.equal(JSON.parse(multiPull.stdout).data.fetchedProcesses.length, 2);

  // Without companion Flow/FlowProperty/UnitGroup metadata, pulled exchanges stay Unresolved and export-lci fails closed.
  const inspectUnresolved = await executeCli(
    [
      '--offline',
      'library',
      'inspect',
      '--library-dir',
      outDir,
      '--process-id',
      PROC_STEEL_ID,
      '--json',
    ],
    deps,
  );
  assert.equal(inspectUnresolved.exitCode, 0, inspectUnresolved.stdout);
  assert.equal(JSON.parse(inspectUnresolved.stdout).data.exchanges[0].flowType, 'Unresolved');

  const pulledLci = path.join(root, 'pulled-lci.json');
  const exportPulledUnresolved = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      outDir,
      '--process-id',
      PROC_STEEL_ID,
      '--output',
      pulledLci,
      '--json',
    ],
    deps,
  );
  assert.equal(exportPulledUnresolved.exitCode, 1);
  assert.equal(
    JSON.parse(exportPulledUnresolved.stdout).error.code,
    'LIBRARY_LCI_INCOMPLETE_EXCHANGES',
  );
  assert.equal(existsSync(pulledLci), false);

  // Missing remote process fails cleanly.
  const missingPull = await executeCli(
    [
      'library',
      'pull-tiangong',
      '--output-dir',
      outDir,
      '--process-id',
      '99999999-9999-4999-8999-999999999999',
      '--json',
    ],
    deps,
  );
  assert.equal(missingPull.exitCode, 1);
  assert.equal(JSON.parse(missingPull.stdout).error.code, 'LIBRARY_PROCESS_NOT_FOUND');

  // --version with multiple --process-id fails with exit 2.
  const badMultiVersion = await executeCli(
    [
      'library',
      'pull-tiangong',
      '--output-dir',
      outDir,
      '--process-id',
      `${PROC_ELEC_ID},${PROC_STEEL_ID}`,
      '--version',
      '01.00.000',
      '--json',
    ],
    deps,
  );
  assert.equal(badMultiVersion.exitCode, 2);
  assert.ok(seenUrls.length >= 3);
});
