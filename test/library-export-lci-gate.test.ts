import assert from 'node:assert/strict';
import test from 'node:test';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { executeCli, type CliDeps } from '../src/cli.js';
import {
  loadTidasProcessesFromDir,
  UNRESOLVED_FLOW_TYPE,
  upsertLibraryProcesses,
} from '../src/lib/library/store.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const dotEnvStatus = { loaded: false, path: '/unused/.env', count: 0 };

const UG_MASS_ID = '93a60a56-a3c8-22da-a746-0800200c9a66';
const FP_MASS_ID = '93a60a56-a3c8-11da-a746-0800200b9a66';
const FLOW_PROD_ID = '11111111-1111-4111-8111-111111111111';
const FLOW_INPUT_PROD_ID = '22222222-2222-4222-8222-222222222222';
const FLOW_CO2_ID = '33333333-3333-4333-8333-333333333333';
const FLOW_UNKNOWN_ID = '44444444-4444-4444-8444-444444444444';
const PROC_UPR_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const PROC_MISSING_AMOUNT_ID = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const PROC_UNRESOLVED_ID = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const PROC_LCI_ID = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';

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
      modellingAndValidation: { LCIMethod: { typeOfDataSet: flowType } },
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

function makeProcess(id: string, typeOfDataSet: string, exchanges: Array<Record<string, unknown>>) {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: { baseName: [{ '@xml:lang': 'en', '#text': `Process ${id}` }] },
        },
        quantitativeReference: { referenceToReferenceFlow: '1' },
        geography: { locationOfOperationSupplyOrProduction: { '@location': 'CN' } },
      },
      modellingAndValidation: {
        LCIMethodAndAllocation: { typeOfDataSet },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      exchanges: { exchange: exchanges },
    },
  };
}

const REF_EXCHANGE = {
  '@dataSetInternalID': '1',
  referenceToFlowDataSet: { '@refObjectId': FLOW_PROD_ID, '@version': '01.00.000' },
  exchangeDirection: 'Output',
  meanAmount: '1',
  resultingAmount: '1',
};

test('library export-lci fails closed on UPR technosphere, missing elementary amount, and unresolved flowType, and succeeds on qualified LCI', async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'cli-library-lci-gate-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));

  const tidasDir = path.join(root, 'tidas');
  for (const sub of ['unitgroups', 'flowproperties', 'flows', 'processes']) {
    mkdirSync(path.join(tidasDir, sub), { recursive: true });
  }
  writeFileSync(
    path.join(tidasDir, 'unitgroups', 'mass.json'),
    JSON.stringify(makeUnitGroup(UG_MASS_ID, 'kg')),
  );
  writeFileSync(
    path.join(tidasDir, 'flowproperties', 'mass.json'),
    JSON.stringify(makeFlowProperty(FP_MASS_ID, UG_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'prod.json'),
    JSON.stringify(makeFlow(FLOW_PROD_ID, 'Product flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'input-prod.json'),
    JSON.stringify(makeFlow(FLOW_INPUT_PROD_ID, 'Product flow', FP_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flows', 'co2.json'),
    JSON.stringify(makeFlow(FLOW_CO2_ID, 'Elementary flow', FP_MASS_ID)),
  );

  // 1. Ordinary UPR with technosphere Product flow input.
  writeFileSync(
    path.join(tidasDir, 'processes', '01-upr.json'),
    JSON.stringify(
      makeProcess(PROC_UPR_ID, 'Unit process, single operation', [
        REF_EXCHANGE,
        {
          '@dataSetInternalID': '2',
          referenceToFlowDataSet: { '@refObjectId': FLOW_INPUT_PROD_ID, '@version': '01.00.000' },
          exchangeDirection: 'Input',
          meanAmount: '0.5',
          resultingAmount: '0.5',
        },
        {
          '@dataSetInternalID': '3',
          referenceToFlowDataSet: { '@refObjectId': FLOW_CO2_ID, '@version': '01.00.000' },
          exchangeDirection: 'Output',
          meanAmount: '0.2',
          resultingAmount: '0.2',
        },
      ]),
    ),
  );
  // 2. Elementary exchange with missing/blank or non-numeric amount (must NOT coerce to 0 kg).
  writeFileSync(
    path.join(tidasDir, 'processes', '02-missing-amount.json'),
    JSON.stringify(
      makeProcess(PROC_MISSING_AMOUNT_ID, 'LCI result', [
        REF_EXCHANGE,
        {
          '@dataSetInternalID': '2',
          referenceToFlowDataSet: { '@refObjectId': FLOW_CO2_ID, '@version': '01.00.000' },
          exchangeDirection: 'Output',
          meanAmount: '',
        },
        {
          '@dataSetInternalID': '3',
          referenceToFlowDataSet: { '@refObjectId': FLOW_CO2_ID, '@version': '01.00.000' },
          exchangeDirection: 'Output',
          meanAmount: 'not-a-number',
        },
      ]),
    ),
  );
  // 3. Unresolved flowType (Flow file absent -> marked 'Unresolved', must NOT slip into elementary LCI).
  writeFileSync(
    path.join(tidasDir, 'processes', '03-unresolved.json'),
    JSON.stringify(
      makeProcess(PROC_UNRESOLVED_ID, 'LCI result', [
        REF_EXCHANGE,
        {
          '@dataSetInternalID': '2',
          referenceToFlowDataSet: { '@refObjectId': FLOW_UNKNOWN_ID, '@version': '01.00.000' },
          exchangeDirection: 'Input',
          meanAmount: '0.3',
          resultingAmount: '0.3',
        },
      ]),
    ),
  );
  // 4. Qualified LCI aggregate with resolved elementary flows and complete units.
  writeFileSync(
    path.join(tidasDir, 'processes', '04-qualified-lci.json'),
    JSON.stringify(
      makeProcess(PROC_LCI_ID, 'LCI result', [
        REF_EXCHANGE,
        {
          '@dataSetInternalID': '2',
          referenceToFlowDataSet: { '@refObjectId': FLOW_CO2_ID, '@version': '01.00.000' },
          exchangeDirection: 'Output',
          meanAmount: '1.25',
          resultingAmount: '1.25',
        },
      ]),
    ),
  );

  const libDir = path.join(root, 'lib');
  const processes = loadTidasProcessesFromDir(tidasDir);
  const missingProc = processes.find((p) => p.processId === PROC_MISSING_AMOUNT_ID)!;
  assert.equal(missingProc.exchanges[1]!.meanAmount, null);
  assert.equal(missingProc.exchanges[1]!.resultingAmount, null);
  assert.equal(missingProc.exchanges[2]!.meanAmount, null);
  assert.equal(missingProc.exchanges[2]!.resultingAmount, null);
  const unresolvedProc = processes.find((p) => p.processId === PROC_UNRESOLVED_ID)!;
  assert.equal(unresolvedProc.exchanges[1]!.flowType, UNRESOLVED_FLOW_TYPE);

  upsertLibraryProcesses(
    libDir,
    { name: 'gate-test', sourceFormat: 'tidas', license: 'CC-BY-4.0', allowExport: true },
    processes,
  );

  const noNetwork: FetchLike = async () => {
    throw new Error('offline');
  };
  const deps: CliDeps = { env: {}, dotEnvStatus, fetchImpl: noNetwork };

  // Case 1: Ordinary UPR fails closed with LIBRARY_UPR_REQUIRES_SOLVE.
  const uprOut = path.join(root, 'upr.json');
  const uprRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_UPR_ID,
      '--output',
      uprOut,
      '--json',
    ],
    deps,
  );
  assert.equal(uprRes.exitCode, 1);
  const uprBody = JSON.parse(uprRes.stdout);
  assert.equal(uprBody.error.code, 'LIBRARY_UPR_REQUIRES_SOLVE');
  assert.equal(uprBody.error.category, 'precondition');
  assert.match(uprBody.error.message, /model_calculate --library-compile/u);
  assert.equal(existsSync(uprOut), false);

  // Case 2: Elementary exchange with missing amount fails closed (never coerced to 0 kg).
  const missingOut = path.join(root, 'missing-amount.json');
  const missingRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_MISSING_AMOUNT_ID,
      '--output',
      missingOut,
      '--json',
    ],
    deps,
  );
  assert.equal(missingRes.exitCode, 1);
  assert.equal(JSON.parse(missingRes.stdout).error.code, 'LIBRARY_LCI_INCOMPLETE_EXCHANGES');
  assert.equal(existsSync(missingOut), false);

  // Case 3: Unresolved flowType fails closed (never slips into elementary LCI).
  const unresolvedOut = path.join(root, 'unresolved.json');
  const unresolvedRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_UNRESOLVED_ID,
      '--output',
      unresolvedOut,
      '--json',
    ],
    deps,
  );
  assert.equal(unresolvedRes.exitCode, 1);
  assert.equal(JSON.parse(unresolvedRes.stdout).error.code, 'LIBRARY_LCI_INCOMPLETE_EXCHANGES');
  assert.equal(existsSync(unresolvedOut), false);

  // Case 4: Qualified LCI aggregate succeeds with complete: true.
  const lciOut = path.join(root, 'qualified-lci.json');
  const lciRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      libDir,
      '--process-id',
      PROC_LCI_ID,
      '--output',
      lciOut,
      '--json',
    ],
    deps,
  );
  assert.equal(lciRes.exitCode, 0, lciRes.stdout);
  const artifact = JSON.parse(readFileSync(lciOut, 'utf8'));
  assert.equal(artifact.complete, true);
  assert.equal(artifact.data.nonzeroCount, 1);
  assert.equal(artifact.data.items[0].amount, 1.25);
});

test('library pull-tiangong resolves public Flow/FlowProperty/UnitGroup metadata and preserves fail-closed UPR/LCI gates', async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'cli-library-pull-flows-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));

  const uprProcess = makeProcess(PROC_UPR_ID, 'Unit process, single operation', [
    REF_EXCHANGE,
    {
      '@dataSetInternalID': '2',
      referenceToFlowDataSet: { '@refObjectId': FLOW_INPUT_PROD_ID, '@version': '01.00.000' },
      exchangeDirection: 'Input',
      meanAmount: '0.5',
      resultingAmount: '0.5',
    },
  ]);
  const lciProcess = makeProcess(PROC_LCI_ID, 'LCI result', [
    REF_EXCHANGE,
    {
      '@dataSetInternalID': '2',
      referenceToFlowDataSet: { '@refObjectId': FLOW_CO2_ID, '@version': '01.00.000' },
      exchangeDirection: 'Output',
      meanAmount: '2.5',
      resultingAmount: '2.5',
    },
  ]);
  const flowDocs: Record<string, unknown> = {
    [FLOW_PROD_ID]: makeFlow(FLOW_PROD_ID, 'Product flow', FP_MASS_ID),
    [FLOW_INPUT_PROD_ID]: makeFlow(FLOW_INPUT_PROD_ID, 'Product flow', FP_MASS_ID),
    [FLOW_CO2_ID]: makeFlow(FLOW_CO2_ID, 'Elementary flow', FP_MASS_ID),
  };

  const deps: CliDeps = {
    env: buildSupabaseTestEnv(),
    dotEnvStatus,
    fetchImpl: async (input) => {
      const url = String(input);
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      const parsed = new URL(url);
      assert.equal(parsed.searchParams.get('state_code'), 'eq.100');
      const id = parsed.searchParams.get('id')?.replace('eq.', '') ?? '';
      if (parsed.pathname.endsWith('/processes')) {
        if (id === PROC_LCI_ID)
          return new Response(JSON.stringify([{ id, version: '01.00.000', json: lciProcess }]), {
            headers: { 'content-type': 'application/json' },
          });
        if (id === PROC_UPR_ID)
          return new Response(JSON.stringify([{ id, version: '01.00.000', json: uprProcess }]), {
            headers: { 'content-type': 'application/json' },
          });
      }
      if (parsed.pathname.endsWith('/flows') && flowDocs[id])
        return new Response(JSON.stringify([{ id, version: '01.00.000', json: flowDocs[id] }]), {
          headers: { 'content-type': 'application/json' },
        });
      if (parsed.pathname.endsWith('/flowproperties') && id === FP_MASS_ID)
        return new Response(
          JSON.stringify([
            { id, version: '01.00.000', json: makeFlowProperty(FP_MASS_ID, UG_MASS_ID) },
          ]),
          { headers: { 'content-type': 'application/json' } },
        );
      if (parsed.pathname.endsWith('/unitgroups') && id === UG_MASS_ID)
        return new Response(
          JSON.stringify([{ id, version: '01.00.000', json: makeUnitGroup(UG_MASS_ID, 'kg') }]),
          { headers: { 'content-type': 'application/json' } },
        );
      return new Response(JSON.stringify([]), { headers: { 'content-type': 'application/json' } });
    },
  };

  const outDir = path.join(root, 'pulled-lib');
  const pullRes = await executeCli(
    [
      'library',
      'pull-tiangong',
      '--output-dir',
      outDir,
      '--process-id',
      `${PROC_LCI_ID},${PROC_UPR_ID}`,
      '--json',
    ],
    deps,
  );
  assert.equal(pullRes.exitCode, 0, pullRes.stdout);

  // Pulled qualified LCI exports with complete: true.
  const lciOut = path.join(root, 'pulled-lci.json');
  const lciRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      outDir,
      '--process-id',
      PROC_LCI_ID,
      '--output',
      lciOut,
      '--json',
    ],
    deps,
  );
  assert.equal(lciRes.exitCode, 0, lciRes.stdout);
  assert.equal(JSON.parse(readFileSync(lciOut, 'utf8')).complete, true);

  // Pulled UPR with resolved Product flow fails closed with LIBRARY_UPR_REQUIRES_SOLVE.
  const uprOut = path.join(root, 'pulled-upr.json');
  const uprRes = await executeCli(
    [
      '--offline',
      'library',
      'export-lci',
      '--library-dir',
      outDir,
      '--process-id',
      PROC_UPR_ID,
      '--output',
      uprOut,
      '--json',
    ],
    deps,
  );
  assert.equal(uprRes.exitCode, 1);
  assert.equal(JSON.parse(uprRes.stdout).error.code, 'LIBRARY_UPR_REQUIRES_SOLVE');
  assert.equal(existsSync(uprOut), false);
});
