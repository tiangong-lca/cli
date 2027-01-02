import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { loadTidasProcessesFromDir, upsertLibraryProcesses } from '../src/lib/library/store.js';
import {
  businessEdit,
  businessFixture,
  businessIdentity,
} from './helpers/cli-business-fixtures.js';
import {
  signedAdvancedExportFixture,
  signedExportFixture,
  signedMethodExportFixture,
} from './helpers/study-export-fixture.js';
import { allocationFixture } from './helpers/process-allocation-fixture.js';

const root = fileURLToPath(new URL('../', import.meta.url));
const tsBin = path.join(root, 'bin', 'tiangong-lca.js');
const rustExe = process.platform === 'win32' ? 'tiangong-lca.exe' : 'tiangong-lca';
const rustBin = existsSync(path.join(root, 'target', 'release', rustExe))
  ? path.join(root, 'target', 'release', rustExe)
  : path.join(root, 'target', 'debug', rustExe);

const parityTest = process.env.TIANGONG_LCA_COVERAGE === '1' ? test.skip : test;

function runProcess(executable, args, cwd, env = {}) {
  const result = spawnSync(executable, args, {
    cwd,
    encoding: 'utf8',
    shell: false,
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      USERPROFILE: process.env.USERPROFILE,
      SYSTEMROOT: process.env.SYSTEMROOT,
      ...env,
    },
  });
  assert.equal(result.error, undefined, `${executable} failed to spawn: ${String(result.error)}`);
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
  };
}

function runProcessAsync(executable, args, cwd, env = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(executable, args, {
      cwd,
      shell: false,
      env: {
        PATH: process.env.PATH,
        HOME: process.env.HOME,
        USERPROFILE: process.env.USERPROFILE,
        SYSTEMROOT: process.env.SYSTEMROOT,
        ...env,
      },
    });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('error', reject);
    child.on('close', (status) => {
      resolve({ status, stdout, stderr });
    });
  });
}

function assertParity(args, cwd, env = {}) {
  const tsResult = runProcess(process.execPath, [tsBin, ...args], cwd, env);
  const rustResult = runProcess(rustBin, args, cwd, env);
  assert.equal(rustResult.status, tsResult.status, `exitCode mismatch for ${args.join(' ')}`);
  assert.equal(rustResult.stdout, tsResult.stdout, `stdout mismatch for ${args.join(' ')}`);
  assert.equal(rustResult.stderr, tsResult.stderr, `stderr mismatch for ${args.join(' ')}`);
}

const UG_MASS_ID = '93a60a56-a3c8-22da-a746-0800200c9a66';
const UG_ENERGY_ID = '93a60a56-a3c8-11da-a746-0800200c9a66';
const FP_MASS_ID = '93a60a56-a3c8-11da-a746-0800200b9a66';
const FP_ENERGY_ID = '93a60a56-a3c8-11da-a746-0800200c9a67';
const FLOW_ELEC_ID = '11111111-1111-4111-8111-111111111111';
const FLOW_CO2_ID = '22222222-2222-4222-8222-222222222222';
const FLOW_STEEL_ID = '44444444-4444-4444-8444-444444444444';
const PROC_ELEC_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const PROC_STEEL_ID = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const PROC_UPR_ID = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const PROC_MULTI_ID = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';

function makeUnitGroup(id, name) {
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

function makeFlowProperty(id, unitGroupId) {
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

function makeFlow(id, flowType, fpId) {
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
            functionalUnitFlowProperties: [{ '@xml:lang': 'en', '#text': 'kWh' }],
          },
          classificationInformation: {
            'common:classification': {
              'common:class': [{ '@level': '0', '#text': 'Energy' }],
            },
          },
          'common:generalComment': { '@xml:lang': 'en', '#text': 'Chinese grid mix LCI process.' },
        },
        quantitativeReference: { referenceToReferenceFlow: '1' },
        time: { 'common:referenceYear': 2025 },
        geography: { locationOfOperationSupplyOrProduction: { '@location': 'CN' } },
      },
      modellingAndValidation: { LCIMethodAndAllocation: { typeOfDataSet: 'LCI result' } },
      administrativeInformation: { publicationAndOwnership: { 'common:dataSetVersion': version } },
      exchanges: {
        exchange: [
          {
            '@dataSetInternalID': '1',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_ELEC_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Electricity' },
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
              '@refObjectId': FLOW_STEEL_ID,
              '@version': '01.00.000',
              'common:shortDescription': { '@xml:lang': 'en', '#text': 'Steel' },
            },
            exchangeDirection: 'Input',
            meanAmount: '0.1',
            resultingAmount: '0.1',
          },
        ],
      },
    },
  };
}

function makeSteelProcess(id = PROC_STEEL_ID, version = '01.00.000', typeOfDataSet = 'LCI result') {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: ['Hot rolled steel', { '@xml:lang': 'zh-CN', '#text': '热轧钢生产' }],
          },
        },
        quantitativeReference: { referenceToReferenceFlow: '10' },
        geography: { locationOfOperationSupplyOrProduction: { '@location': 'GLO' } },
      },
      modellingAndValidation: { LCIMethodAndAllocation: { typeOfDataSet } },
      administrativeInformation: { publicationAndOwnership: { 'common:dataSetVersion': version } },
      exchanges: {
        exchange: [
          {
            '@dataSetInternalID': '10',
            referenceToFlowDataSet: {
              '@refObjectId': FLOW_STEEL_ID,
              '@version': '01.00.000',
              'common:shortDescription': 'Steel coil',
            },
            exchangeDirection: 'Output',
            meanAmount: 2,
          },
          ...(typeOfDataSet === 'Unit process, single operation'
            ? [
                {
                  '@dataSetInternalID': '11',
                  referenceToFlowDataSet: {
                    '@refObjectId': FLOW_ELEC_ID,
                    '@version': '01.00.000',
                    'common:shortDescription': 'Electricity',
                  },
                  exchangeDirection: 'Input',
                  meanAmount: 0.5,
                },
              ]
            : []),
        ],
      },
    },
  };
}

function writeSampleTidasDir(tidasDir) {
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
    path.join(tidasDir, 'flowproperties', 'mass.json'),
    JSON.stringify(makeFlowProperty(FP_MASS_ID, UG_MASS_ID)),
  );
  writeFileSync(
    path.join(tidasDir, 'flowproperties', 'energy.json'),
    JSON.stringify(makeFlowProperty(FP_ENERGY_ID, UG_ENERGY_ID)),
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
    path.join(tidasDir, 'flows', 'steel.json'),
    JSON.stringify(makeFlow(FLOW_STEEL_ID, 'Product flow', FP_MASS_ID)),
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
    path.join(tidasDir, 'processes', '03-upr.json'),
    JSON.stringify(makeSteelProcess(PROC_UPR_ID, '01.00.000', 'Unit process, single operation')),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '04-multi-v1.json'),
    JSON.stringify(makeSteelProcess(PROC_MULTI_ID, '01.00.000')),
  );
  writeFileSync(
    path.join(tidasDir, 'processes', '05-multi-v2.json'),
    JSON.stringify(makeSteelProcess(PROC_MULTI_ID, '01.00.001')),
  );
}

function createMockTidasBin(dir, tidasSourceDir) {
  const scriptPath = path.join(dir, 'mock-tidas.cjs');
  const script = `
const fs = require('node:fs');
const path = require('node:path');
const args = process.argv.slice(2);
const base = {
  schema_version: 'tidas.operation-report.v1',
  status: 'succeeded',
  exit_class: 'success',
  completeness: 'complete',
  invocation: {
    schema_version: 'tidas.invocation-context.v1',
    input_policy: 'explicit-path-or-dash',
    report_destination: 'stdout',
    diagnostic_destination: 'stderr',
  },
  diagnostics: [],
  artifacts: [],
  next_actions: [],
};
if (args[0] === 'version') {
  console.log(JSON.stringify({
    ...base,
    command: 'version',
    summary: { operation_report_schema: 'tidas.operation-report.v1', binary_version: '0.3.10' },
  }));
  process.exit(0);
}
const outIdx = args.indexOf('--output');
const outDir = args[outIdx + 1];
fs.cpSync(${JSON.stringify(tidasSourceDir)}, path.join(outDir, 'tidas'), { recursive: true });
console.log(JSON.stringify({
  ...base,
  command: 'import',
  summary: { import: { schema_version: 'tidas.import-execution-report.v1' } },
}));
`;
  writeFileSync(scriptPath, script, 'utf8');
  if (process.platform === 'win32') {
    const cmdPath = path.join(dir, 'mock-tidas.cmd');
    writeFileSync(cmdPath, `@echo off\r\n"${process.execPath}" "${scriptPath}" %*\r\n`, 'utf8');
    return cmdPath;
  }
  const shPath = path.join(dir, 'mock-tidas.sh');
  writeFileSync(shPath, `#!/bin/sh\nexec "${process.execPath}" "${scriptPath}" "$@"\n`, 'utf8');
  chmodSync(shPath, 0o755);
  return shPath;
}

parityTest('Rust CLI binary matches TS CLI byte-for-byte on version, help, and help --json', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-'));
  try {
    for (const args of [
      ['--version'],
      ['-v'],
      ['--offline', '--version'],
      ['--help'],
      ['-h'],
      ['help'],
      [],
      ['--help', '--json'],
      ['help', '--json'],
      ['--json', '--help'],
      ['--offline', '--help', '--json'],
    ]) {
      assertParity(args, dir);
    }

    writeFileSync(path.join(dir, '.env'), 'EXAMPLE_KEY=hello\n# comment\nQUOTED="world"\n', 'utf8');
    assertParity(['--help'], dir);
    assertParity(['--help', '--json'], dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

parityTest(
  'Rust CLI binary matches TS CLI on root options, retired commands, and suggestions',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-err-'));
    try {
      for (const args of [
        ['--bogus'],
        ['--bogus', '--json'],
        ['search'],
        ['search', '--json'],
        ['flow', '--json'],
        ['process'],
        ['qa', '--json'],
        ['publish'],
        ['dataset', 'validate'],
        ['dataset', 'save-draft', '--json'],
        ['datset', '--json'],
        ['stud', '--json'],
        ['zzzzz'],
        ['dataset', 'maintenanc', '--json'],
        ['dataset', 'proces', '--json'],
      ]) {
        assertParity(args, dir);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI library commands match TS CLI byte-for-byte with bidirectional SQLite compatibility',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-lib-'));
    try {
      // 1. Help manifests & CLI error cases.
      for (const args of [
        ['library'],
        ['library', '--help'],
        ['library', '--help', '--json'],
        ['library', 'import', '--help'],
        ['library', 'import', '--help', '--json'],
        ['library', 'search', '--help', '--json'],
        ['library', 'inspect', '--help', '--json'],
        ['library', 'export-lci', '--help', '--json'],
        ['library', 'pull-tiangong', '--help', '--json'],
        ['library', 'serch', '--json'],
        ['library', 'search', '--unknown-flag', '--json'],
        ['library', 'search', '--library-dir', dir, '--query', 'a', '--limit', '0', '--json'],
        ['library', 'search', '--library-dir', dir, '--query', 'a', '--limit', '101', '--json'],
        ['library', 'pull-tiangong', '--output-dir', dir, '--json'],
        [
          '--offline',
          'library',
          'pull-tiangong',
          '--output-dir',
          dir,
          '--process-id',
          PROC_ELEC_ID,
          '--json',
        ],
      ]) {
        assertParity(args, dir);
      }

      // 2. TS-created library.sqlite queried by BOTH TS CLI and Rust CLI.
      const tidasDir = path.join(dir, 'tidas-src');
      writeSampleTidasDir(tidasDir);
      const tsLibDir = path.join(dir, 'ts-lib');
      const processes = loadTidasProcessesFromDir(tidasDir);
      upsertLibraryProcesses(
        tsLibDir,
        {
          name: 'parity-lib',
          sourceFormat: 'ecospold2',
          license: 'CC-BY-4.0',
          allowExport: true,
          importedAt: '2026-12-30T00:00:00.000Z',
        },
        processes,
      );

      for (const args of [
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          tsLibDir,
          '--query',
          'electricity',
          '--json',
        ],
        ['--offline', 'library', 'search', '--library-dir', tsLibDir, '--query', 'electricity'],
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          tsLibDir,
          '--query',
          '热轧钢',
          '--json',
        ],
        ['--offline', 'library', 'search', '--library-dir', tsLibDir, '--query', '电力', '--json'],
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          tsLibDir,
          '--query',
          'electr',
          '--json',
        ],
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          tsLibDir,
          '--query',
          'steel',
          '--location',
          'glo',
          '--limit',
          '1',
          '--json',
        ],
        [
          '--offline',
          'library',
          'inspect',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_ELEC_ID,
          '--json',
        ],
        [
          '--offline',
          'library',
          'inspect',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_MULTI_ID,
          '--json',
        ],
        [
          '--offline',
          'library',
          'inspect',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_MULTI_ID,
          '--version',
          '01.00.001',
          '--json',
        ],
        [
          '--offline',
          'library',
          'inspect',
          '--library-dir',
          tsLibDir,
          '--process-id',
          'missing-id',
          '--json',
        ],
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          path.join(dir, 'absent'),
          '--query',
          'a',
          '--json',
        ],
      ]) {
        assertParity(args, dir);
      }

      // 3. export-lci parity (qualified LCI + UPR gate + forbidden export + overwrite protection).
      const tsOut = path.join(dir, 'ts-lci.json');
      const rsOut = path.join(dir, 'rs-lci.json');
      const tsExport = runProcess(
        process.execPath,
        [
          tsBin,
          '--offline',
          'library',
          'export-lci',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_ELEC_ID,
          '--output',
          tsOut,
          '--json',
        ],
        dir,
      );
      const rsExport = runProcess(
        rustBin,
        [
          '--offline',
          'library',
          'export-lci',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_ELEC_ID,
          '--output',
          rsOut,
          '--json',
        ],
        dir,
      );
      assert.equal(rsExport.status, 0);
      assert.equal(tsExport.status, 0);
      assert.equal(readFileSync(rsOut, 'utf8'), readFileSync(tsOut, 'utf8'));
      const tsExportJson = JSON.parse(tsExport.stdout);
      const rsExportJson = JSON.parse(rsExport.stdout);
      tsExportJson.data.outputPath = '<out>';
      rsExportJson.data.outputPath = '<out>';
      tsExportJson.artifacts[0].path = '<out>';
      rsExportJson.artifacts[0].path = '<out>';
      assert.deepEqual(rsExportJson, tsExportJson);

      assertParity(
        [
          '--offline',
          'library',
          'export-lci',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_UPR_ID,
          '--output',
          path.join(dir, 'upr.json'),
          '--json',
        ],
        dir,
      );
      assertParity(
        [
          '--offline',
          'library',
          'export-lci',
          '--library-dir',
          tsLibDir,
          '--process-id',
          PROC_ELEC_ID,
          '--output',
          rsOut,
          '--json',
        ],
        dir,
      );

      // 4. Rust-created library.sqlite via `library import` queried by BOTH TS CLI and Rust CLI.
      const sourceZip = path.join(dir, 'rust-demo.zip');
      writeFileSync(sourceZip, 'placeholder');
      const mockTidas = createMockTidasBin(dir, tidasDir);
      const rsLibDir = path.join(dir, 'rs-lib');
      const rsImport = runProcess(
        rustBin,
        [
          '--offline',
          'library',
          'import',
          '--input',
          sourceZip,
          '--library-dir',
          rsLibDir,
          '--license',
          'CC-BY-4.0',
          '--allow-export',
          '--from-format',
          'ecospold2',
          '--tidas-bin',
          mockTidas,
          '--json',
        ],
        dir,
      );
      assert.equal(rsImport.status, 0, rsImport.stdout + rsImport.stderr);
      const rsImportJson = JSON.parse(rsImport.stdout);
      assert.equal(rsImportJson.outcome, 'library_imported');
      assert.equal(rsImportJson.data.library.processCount, 5);
      assert.equal(rsImportJson.data.tidasVersion, '0.3.10');

      // Now query the Rust-created SQLite database using BOTH TS CLI and Rust CLI!
      assertParity(
        ['--offline', 'library', 'search', '--library-dir', rsLibDir, '--query', '电力', '--json'],
        dir,
      );
      assertParity(
        [
          '--offline',
          'library',
          'search',
          '--library-dir',
          rsLibDir,
          '--query',
          '热轧钢',
          '--json',
        ],
        dir,
      );
      assertParity(
        [
          '--offline',
          'library',
          'inspect',
          '--library-dir',
          rsLibDir,
          '--process-id',
          PROC_ELEC_ID,
          '--json',
        ],
        dir,
      );

      // 5. library pull-tiangong parity against a local loopback mock Supabase server.
      const server = http.createServer((req, res) => {
        const parsed = new URL(req.url ?? '/', 'http://127.0.0.1');
        res.setHeader('content-type', 'application/json');
        if (parsed.pathname === '/auth/v1/user') {
          res.end(
            JSON.stringify({ id: 'user-1', role: 'authenticated', email: 'test@example.com' }),
          );
          return;
        }
        const id = parsed.searchParams.get('id')?.replace('eq.', '') ?? '';
        if (parsed.pathname.endsWith('/processes') && id === PROC_ELEC_ID) {
          res.end(JSON.stringify([{ id, version: '01.00.000', json: makeElectricityProcess() }]));
          return;
        }
        if (parsed.pathname.endsWith('/flows')) {
          const map = {
            [FLOW_ELEC_ID]: makeFlow(FLOW_ELEC_ID, 'Product flow', FP_ENERGY_ID),
            [FLOW_CO2_ID]: makeFlow(FLOW_CO2_ID, 'Elementary flow', FP_MASS_ID),
            [FLOW_STEEL_ID]: makeFlow(FLOW_STEEL_ID, 'Product flow', FP_MASS_ID),
          };
          res.end(JSON.stringify(map[id] ? [{ id, version: '01.00.000', json: map[id] }] : []));
          return;
        }
        if (parsed.pathname.endsWith('/flowproperties')) {
          const map = {
            [FP_MASS_ID]: makeFlowProperty(FP_MASS_ID, UG_MASS_ID),
            [FP_ENERGY_ID]: makeFlowProperty(FP_ENERGY_ID, UG_ENERGY_ID),
          };
          res.end(JSON.stringify(map[id] ? [{ id, version: '01.00.000', json: map[id] }] : []));
          return;
        }
        if (parsed.pathname.endsWith('/unitgroups')) {
          const map = {
            [UG_MASS_ID]: makeUnitGroup(UG_MASS_ID, 'kg'),
            [UG_ENERGY_ID]: makeUnitGroup(UG_ENERGY_ID, 'kWh'),
          };
          res.end(JSON.stringify(map[id] ? [{ id, version: '01.00.000', json: map[id] }] : []));
          return;
        }
        res.end(JSON.stringify([]));
      });
      await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
      try {
        const address = server.address();
        const baseUrl = `http://127.0.0.1:${address.port}`;
        const pullEnv = {
          TIANGONG_LCA_API_BASE_URL: `${baseUrl}/functions/v1`,
          TIANGONG_LCA_AUTH_MODE: 'access-token',
          TIANGONG_LCA_ACCESS_TOKEN: 'tok-local-test',
          TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb_publishable_test',
        };
        const tsPullDir = path.join(dir, 'ts-pull');
        const rsPullDir = path.join(dir, 'rs-pull');
        const tsPull = await runProcessAsync(
          process.execPath,
          [
            tsBin,
            'library',
            'pull-tiangong',
            '--output-dir',
            tsPullDir,
            '--process-id',
            PROC_ELEC_ID,
            '--json',
          ],
          dir,
          pullEnv,
        );
        const rsPull = await runProcessAsync(
          rustBin,
          [
            'library',
            'pull-tiangong',
            '--output-dir',
            rsPullDir,
            '--process-id',
            PROC_ELEC_ID,
            '--json',
          ],
          dir,
          pullEnv,
        );
        assert.equal(tsPull.status, 0, tsPull.stdout + tsPull.stderr);
        assert.equal(rsPull.status, 0, rsPull.stdout + rsPull.stderr);
        const tsBody = JSON.parse(tsPull.stdout);
        const rsBody = JSON.parse(rsPull.stdout);
        tsBody.data.library.importedAt = '<ts>';
        rsBody.data.library.importedAt = '<ts>';
        for (const key of ['outputDir', 'databasePath', 'manifestPath']) {
          tsBody.data[key] = tsBody.data[key].replace(tsPullDir, '<dir>');
          rsBody.data[key] = rsBody.data[key].replace(rsPullDir, '<dir>');
        }
        tsBody.summary = tsBody.summary.replace(tsPullDir, '<dir>');
        rsBody.summary = rsBody.summary.replace(rsPullDir, '<dir>');
        tsBody.context.outputDir = '<dir>';
        rsBody.context.outputDir = '<dir>';
        tsBody.nextActions[0].command = tsBody.nextActions[0].command.replace(tsPullDir, '<dir>');
        rsBody.nextActions[0].command = rsBody.nextActions[0].command.replace(rsPullDir, '<dir>');
        assert.deepEqual(rsBody, tsBody);
        assertParity(
          [
            '--offline',
            'library',
            'inspect',
            '--library-dir',
            rsPullDir,
            '--process-id',
            PROC_ELEC_ID,
            '--json',
          ],
          dir,
        );
      } finally {
        await new Promise((resolve) => server.close(resolve));
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

function replacePathInJsonText(text, targetPath, token) {
  const escaped = JSON.stringify(targetPath).slice(1, -1);
  return text.split(escaped).join(token).split(targetPath).join(token);
}

parityTest('Rust CLI matches TS CLI on dataset import-lca help and convert', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-import-lca-'));
  try {
    assertParity(['dataset', 'import-lca', '--help'], dir);
    assertParity(['dataset', 'import-lca', 'convert', '--help'], dir);

    const tidasDir = path.join(dir, 'tidas-src');
    writeSampleTidasDir(tidasDir);
    const mockTidas = createMockTidasBin(dir, tidasDir);
    const srcZip = path.join(dir, 'source.zip');
    writeFileSync(srcZip, 'placeholder');
    const rsOut = path.join(dir, 'rs-import-out');
    const rsRes = runProcess(
      rustBin,
      [
        'dataset',
        'import-lca',
        'convert',
        '--input',
        srcZip,
        '--output-dir',
        rsOut,
        '--from-format',
        'ecospold2',
        '--tidas-bin',
        mockTidas,
        '--json',
      ],
      dir,
    );
    assert.equal(rsRes.status, 0, rsRes.stdout + rsRes.stderr);
    const rsParsed = JSON.parse(rsRes.stdout);
    assert.equal(rsParsed.status, 'succeeded');
    assert.equal(rsParsed.tidas.version, '0.3.10');
    if (process.platform !== 'win32') {
      const tsOut = path.join(dir, 'ts-import-out');
      const tsRes = runProcess(
        process.execPath,
        [
          tsBin,
          'dataset',
          'import-lca',
          'convert',
          '--input',
          srcZip,
          '--output-dir',
          tsOut,
          '--from-format',
          'ecospold2',
          '--tidas-bin',
          mockTidas,
          '--json',
        ],
        dir,
      );
      assert.equal(rsRes.status, tsRes.status, rsRes.stdout + rsRes.stderr);
      const normImport = (txt, outPath) => {
        const obj = JSON.parse(replacePathInJsonText(txt, outPath, '<out>'));
        obj.generated_at_utc = '<ts>';
        return obj;
      };
      assert.deepEqual(normImport(rsRes.stdout, rsOut), normImport(tsRes.stdout, tsOut));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

parityTest(
  'Rust CLI matches TS CLI on dataset classification children, path, audit, and apply',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-class-'));
    try {
      for (const args of [
        ['dataset', 'classification', '--help'],
        ['dataset', 'classification', '--help', '--json'],
        ['dataset', 'classification', 'children', '--help'],
        ['dataset', 'classification', 'children', '--help', '--json'],
        ['dataset', 'classification', 'path', '--help'],
        ['dataset', 'classification', 'audit', '--help'],
        ['dataset', 'classification', 'apply', '--help'],
      ]) {
        assertParity(args, dir);
      }

      // Normalize timestamp for children & path envelopes.
      const assertEnvelopeParity = (args, cwd) => {
        const tsRes = runProcess(process.execPath, [tsBin, ...args], cwd);
        const rsRes = runProcess(rustBin, args, cwd);
        assert.equal(rsRes.status, tsRes.status, `exitCode mismatch for ${args.join(' ')}`);
        assert.equal(rsRes.stderr, tsRes.stderr, `stderr mismatch for ${args.join(' ')}`);
        const tsJson = JSON.parse(tsRes.stdout);
        const rsJson = JSON.parse(rsRes.stdout);
        if (tsJson.data?.generated_at_utc) tsJson.data.generated_at_utc = '<ts>';
        if (rsJson.data?.generated_at_utc) rsJson.data.generated_at_utc = '<ts>';
        if (tsJson.context?.observation?.time) tsJson.context.observation.time = '<ts>';
        if (rsJson.context?.observation?.time) rsJson.context.observation.time = '<ts>';
        assert.deepEqual(rsJson, tsJson, `JSON mismatch for ${args.join(' ')}`);
        return rsJson;
      };

      const page1 = assertEnvelopeParity(
        ['dataset', 'classification', 'children', '--type', 'process', '--limit', '2', '--json'],
        dir,
      );
      const cursor = page1.completeness.nextCursor;
      assert.ok(typeof cursor === 'string' && cursor.length > 0);
      assertEnvelopeParity(
        [
          'dataset',
          'classification',
          'children',
          '--type',
          'process',
          '--limit',
          '2',
          '--cursor',
          cursor,
          '--json',
        ],
        dir,
      );
      assertEnvelopeParity(
        [
          'dataset',
          'classification',
          'children',
          '--type',
          'process',
          '--parent',
          'A',
          '--query',
          'crop',
          '--json',
        ],
        dir,
      );
      assertEnvelopeParity(
        ['dataset', 'classification', 'path', '--type', 'process', '--code', '0111', '--json'],
        dir,
      );
      assertEnvelopeParity(
        ['dataset', 'classification', 'path', '--type', 'process', '--code', 'NO_SUCH', '--json'],
        dir,
      );

      // audit & apply on JSONL
      const rowsPath = path.join(dir, 'rows.jsonl');
      const procGood = makeElectricityProcess('01.00.000');
      const procBad = makeSteelProcess(PROC_STEEL_ID, '01.00.000');
      procBad.processDataSet.processInformation.geography.locationOfOperationSupplyOrProduction[
        '@location'
      ] = 'INVALID_LOC';
      writeFileSync(rowsPath, `${JSON.stringify(procGood)}\n${JSON.stringify(procBad)}\n`, 'utf8');

      const tsAuditDir = path.join(dir, 'ts-audit');
      const rsAuditDir = path.join(dir, 'rs-audit');
      const tsAudit = runProcess(
        process.execPath,
        [
          tsBin,
          'dataset',
          'classification',
          'audit',
          '--type',
          'location',
          '--input',
          rowsPath,
          '--out-dir',
          tsAuditDir,
          '--json',
        ],
        dir,
      );
      const rsAudit = runProcess(
        rustBin,
        [
          'dataset',
          'classification',
          'audit',
          '--type',
          'location',
          '--input',
          rowsPath,
          '--out-dir',
          rsAuditDir,
          '--json',
        ],
        dir,
      );
      assert.equal(rsAudit.status, tsAudit.status, rsAudit.stdout + rsAudit.stderr);
      const tsAuditJson = JSON.parse(tsAudit.stdout);
      const rsAuditJson = JSON.parse(rsAudit.stdout);
      tsAuditJson.generated_at_utc = '<ts>';
      rsAuditJson.generated_at_utc = '<ts>';
      tsAuditJson.files.findings = tsAuditJson.files.findings.replace(tsAuditDir, '<dir>');
      rsAuditJson.files.findings = rsAuditJson.files.findings.replace(rsAuditDir, '<dir>');
      tsAuditJson.files.report = tsAuditJson.files.report.replace(tsAuditDir, '<dir>');
      rsAuditJson.files.report = rsAuditJson.files.report.replace(rsAuditDir, '<dir>');
      assert.deepEqual(rsAuditJson, tsAuditJson);
      assert.equal(
        readFileSync(path.join(rsAuditDir, 'outputs', 'location-audit-findings.jsonl'), 'utf8'),
        readFileSync(path.join(tsAuditDir, 'outputs', 'location-audit-findings.jsonl'), 'utf8'),
      );

      // apply decisions
      const decPath = path.join(dir, 'decisions.json');
      writeFileSync(
        decPath,
        JSON.stringify([
          { row_index: 1, category_type: 'location', code: 'CN', basis: 'audit fix' },
          { row_index: 0, category_type: 'process', code: '0111', basis: 'classification update' },
        ]),
        'utf8',
      );
      const tsApplied = path.join(dir, 'ts-applied.jsonl');
      const rsApplied = path.join(dir, 'rs-applied.jsonl');
      const tsApplyDir = path.join(dir, 'ts-apply-dir');
      const rsApplyDir = path.join(dir, 'rs-apply-dir');
      const tsApply = runProcess(
        process.execPath,
        [
          tsBin,
          'dataset',
          'classification',
          'apply',
          '--input',
          rowsPath,
          '--decisions',
          decPath,
          '--out',
          tsApplied,
          '--out-dir',
          tsApplyDir,
          '--json',
        ],
        dir,
      );
      const rsApply = runProcess(
        rustBin,
        [
          'dataset',
          'classification',
          'apply',
          '--input',
          rowsPath,
          '--decisions',
          decPath,
          '--out',
          rsApplied,
          '--out-dir',
          rsApplyDir,
          '--json',
        ],
        dir,
      );
      assert.equal(rsApply.status, tsApply.status, rsApply.stdout + rsApply.stderr);
      const tsApplyJson = JSON.parse(tsApply.stdout);
      const rsApplyJson = JSON.parse(rsApply.stdout);
      tsApplyJson.generated_at_utc = '<ts>';
      rsApplyJson.generated_at_utc = '<ts>';
      tsApplyJson.out_path = tsApplyJson.out_path.replace(tsApplied, '<out>');
      rsApplyJson.out_path = rsApplyJson.out_path.replace(rsApplied, '<out>');
      for (const k of ['classified_rows', 'evidence', 'report']) {
        tsApplyJson.files[k] = tsApplyJson.files[k]
          .replace(tsApplied, '<out>')
          .replace(tsApplyDir, '<dir>');
        rsApplyJson.files[k] = rsApplyJson.files[k]
          .replace(rsApplied, '<out>')
          .replace(rsApplyDir, '<dir>');
      }
      assert.deepEqual(rsApplyJson, tsApplyJson);
      assert.equal(readFileSync(rsApplied, 'utf8'), readFileSync(tsApplied, 'utf8'));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS CLI on dataset local tools (help, list-references, diff, patch, translations, model graph)',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-ds-local-'));
    try {
      for (const args of [
        ['dataset', '--help'],
        ['dataset', '--help', '--json'],
        ['dataset', 'process', '--help'],
        ['dataset', 'process', '--help', '--json'],
        ['dataset', 'process', 'diff', '--help'],
        ['dataset', 'process', 'diff', '--help', '--json'],
        ['dataset', 'process', 'translations', '--help'],
        ['dataset', 'process', 'translations', '--help', '--json'],
        ['dataset', 'model', '--help', '--json'],
        ['dataset', 'model', 'graph', '--help', '--json'],
      ]) {
        assertParity(args, dir);
      }

      const assertDatasetEnvelopeParity = (args, cwd) => {
        const tsRes = runProcess(process.execPath, [tsBin, ...args], cwd);
        const rsRes = runProcess(rustBin, args, cwd);
        assert.equal(rsRes.status, tsRes.status, `exitCode mismatch for ${args.join(' ')}`);
        assert.equal(rsRes.stderr, tsRes.stderr, `stderr mismatch for ${args.join(' ')}`);
        const tsJson = JSON.parse(tsRes.stdout);
        const rsJson = JSON.parse(rsRes.stdout);
        if (tsJson.context?.observation?.time) tsJson.context.observation.time = '<ts>';
        if (rsJson.context?.observation?.time) rsJson.context.observation.time = '<ts>';
        assert.deepEqual(rsJson, tsJson, `JSON mismatch for ${args.join(' ')}`);
        return rsJson;
      };

      const procBefore = makeElectricityProcess('01.00.000');
      const procAfter = makeElectricityProcess('01.00.001');
      const procFile = path.join(dir, 'proc.json');
      writeFileSync(procFile, JSON.stringify(procBefore), 'utf8');

      // list-references + pagination cursor
      const lr1 = assertDatasetEnvelopeParity(
        ['dataset', 'process', 'list-references', '--input', procFile, '--limit', '2', '--json'],
        dir,
      );
      const nextCur = lr1.completeness.nextCursor;
      assert.ok(typeof nextCur === 'string' && nextCur.length > 0);
      assertDatasetEnvelopeParity(
        [
          'dataset',
          'process',
          'list-references',
          '--input',
          procFile,
          '--limit',
          '2',
          '--cursor',
          nextCur,
          '--json',
        ],
        dir,
      );

      // diff
      const diffInput = path.join(dir, 'diff.json');
      writeFileSync(diffInput, JSON.stringify({ before: procBefore, after: procAfter }), 'utf8');
      const diffRes = assertDatasetEnvelopeParity(
        ['dataset', 'process', 'diff', '--input', diffInput, '--json'],
        dir,
      );
      const diffDigest = diffRes.data.beforeDigest;

      // patch
      const patchInput = path.join(dir, 'patch.json');
      writeFileSync(
        patchInput,
        JSON.stringify({
          content: procBefore,
          expectedDigest: diffDigest,
          operations: [
            {
              op: 'replace',
              path: '/processDataSet/administrativeInformation/publicationAndOwnership/common:dataSetVersion',
              value: '01.00.002',
            },
          ],
        }),
        'utf8',
      );
      assertDatasetEnvelopeParity(
        ['dataset', 'process', 'patch', '--input', patchInput, '--json'],
        dir,
      );

      // translations extract + apply
      const trExtractIn = path.join(dir, 'tr-extract.json');
      writeFileSync(
        trExtractIn,
        JSON.stringify({ content: procBefore, sourceLanguage: 'en', targetLanguage: 'zh' }),
        'utf8',
      );
      const extracted = assertDatasetEnvelopeParity(
        ['dataset', 'process', 'translations', 'extract', '--input', trExtractIn, '--json'],
        dir,
      ).data;
      const trApplyIn = path.join(dir, 'tr-apply.json');
      writeFileSync(
        trApplyIn,
        JSON.stringify({
          content: procBefore,
          expectedSourceDigest: extracted.sourceDigest,
          sourceLanguage: 'en',
          targetLanguage: 'zh',
          translations: [{ path: extracted.units[0].path, targetText: '高压电力（更新）' }],
        }),
        'utf8',
      );
      assertDatasetEnvelopeParity(
        ['dataset', 'process', 'translations', 'apply', '--input', trApplyIn, '--json'],
        dir,
      );

      // model graph
      const modelDoc = {
        lifeCycleModelDataSet: {
          lifeCycleModelInformation: {
            dataSetInformation: { 'common:UUID': '10000000-0000-4000-8000-000000000001' },
            quantitativeReference: { referenceToReferenceProcess: '1' },
            technology: {
              processes: {
                processInstance: [
                  {
                    '@dataSetInternalID': '1',
                    referenceToProcess: {
                      '@refObjectId': PROC_ELEC_ID,
                      '@version': '01.00.000',
                    },
                  },
                ],
              },
            },
          },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
        },
      };
      const graphIn = path.join(dir, 'graph.json');
      writeFileSync(graphIn, JSON.stringify({ content: modelDoc }), 'utf8');
      assertDatasetEnvelopeParity(['dataset', 'model', 'graph', '--input', graphIn, '--json'], dir);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

function createMockModelEngineBin(dir) {
  const scriptPath = path.join(dir, 'mock-model-calc.cjs');
  const script = `
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const args = process.argv.slice(2);
const flag = (name) => {
  const idx = args.indexOf(name);
  return idx >= 0 ? args[idx + 1] : undefined;
};
function writeRun(outDir, amount, lciaFactor = 1.5) {
  fs.mkdirSync(outDir, { recursive: true });
  const prepared = {
    profileId: 'lca.model-local.v1',
    modelHash: 'hash-1',
    numeric: {
      views: [{ port: { processId: 'p1', processVersion: '01.00.000', flowId: 'f1', flowVersion: '01.00.000' } }],
      inventoryAxes: [{ flowId: 'f-co2', flowVersion: '01.00.000', direction: 'Output', unit: 'kg' }],
      methodAxes: [{ id: 'm1', version: '01.00.000', unit: 'kg CO2-eq' }],
      b: [[2.0]],
      c: [[lciaFactor]],
      reference: { flow: { id: 'f1', version: '01.00.000' }, unit: 'kWh', pivot: 1.0 },
    },
  };
  const prepText = JSON.stringify(prepared);
  const prepSha = crypto.createHash('sha256').update(prepText).digest('hex');
  const result = {
    profileId: 'lca.model-local.v1',
    modelHash: 'hash-1',
    preparedArtifactSha256: prepSha,
    completeLciaScores: true,
    maxResidual: 0,
    x: [amount],
    g: [2.0 * amount],
    h: [2.0 * lciaFactor * amount],
  };
  const summary = {
    schemaVersion: 1,
    status: 'completed',
    profile: 'lca.model-local.v1',
    engine: 'mock-engine',
    engineVersion: '1.0.0',
    amount,
  };
  fs.writeFileSync(path.join(outDir, 'input.json'), '{}');
  fs.writeFileSync(path.join(outDir, 'prepared.json'), prepText);
  fs.writeFileSync(path.join(outDir, 'result.json'), JSON.stringify(result));
  fs.writeFileSync(path.join(outDir, 'summary.json'), JSON.stringify(summary));
  return summary;
}
if (args.includes('--check')) {
  console.log(JSON.stringify({
    status: 'ready',
    profile: 'lca.model-local.v1',
    inputSchema: 'lca.model-input.v1',
    characterization: 'method-defined-sparse',
    methodCount: 3,
    engineVersion: '1.0.0',
  }));
  process.exit(0);
}
if (args.includes('--describe')) {
  console.log(JSON.stringify({ capabilities: { batch: true } }));
  process.exit(0);
}
if (args.includes('--preflight')) {
  console.log(JSON.stringify({
    status: 'ready',
    engine: 'mock-engine',
    engineVersion: '1.0.0',
    report: { processCount: 1 },
    blockers: [],
  }));
  process.exit(0);
}
if (args.includes('--batch')) {
  const manifest = JSON.parse(fs.readFileSync(flag('--batch'), 'utf8'));
  const items = manifest.items.map((item, idx) => {
    const summary = writeRun(item.outputDir, 1, 1.5 + idx);
    return { id: item.id, status: 'completed', outputDirectory: item.outputDir, summary };
  });
  console.log(JSON.stringify({
    profile: 'lca.model-local.v1',
    engine: 'mock-engine',
    engineVersion: '1.0.0',
    totalCount: items.length,
    completedCount: items.length,
    failedCount: 0,
    items,
  }));
  process.exit(0);
}
const outDir = flag('--output-dir');
const rawInput = JSON.parse(fs.readFileSync(flag('--input'), 'utf8'));
writeRun(outDir, rawInput.amount ?? 1);
`;
  writeFileSync(scriptPath, script, 'utf8');
  if (process.platform === 'win32') {
    const cmdPath = path.join(dir, 'mock-model-calc.cmd');
    writeFileSync(cmdPath, `@echo off\r\n"${process.execPath}" "${scriptPath}" %*\r\n`, 'utf8');
    return cmdPath;
  }
  const shPath = path.join(dir, 'mock-model-calc.sh');
  writeFileSync(shPath, `#!/bin/sh\nexec "${process.execPath}" "${scriptPath}" "$@"\n`, 'utf8');
  chmodSync(shPath, 0o755);
  return shPath;
}

parityTest(
  'Rust CLI matches TS CLI on setup model-calculation, model prepare/preflight/calculate, and calculation commands',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-mcalc-'));
    try {
      const mockEngine = createMockModelEngineBin(dir);
      const staticCache = path.join(dir, 'static-cache');
      mkdirSync(staticCache, { recursive: true });
      const tsState = path.join(dir, 'ts-state');
      const rsState = path.join(dir, 'rs-state');
      const tsEnv = { XDG_STATE_HOME: tsState };
      const rsEnv = { XDG_STATE_HOME: rsState };

      for (const args of [
        ['setup', 'model-calculation', '--help'],
        ['setup', 'model-calculation', '--help', '--json'],
        ['calculation', '--help'],
        ['calculation', '--help', '--json'],
        ['calculation', 'get', '--help', '--json'],
        ['calculation', 'result', '--help', '--json'],
        ['calculation', 'compare', '--help', '--json'],
      ]) {
        assertParity(args, dir, tsEnv);
      }

      // setup model-calculation --check and save
      const rsSetup = runProcess(
        rustBin,
        [
          'setup',
          'model-calculation',
          '--engine',
          mockEngine,
          '--static-cache',
          staticCache,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsSetup.status, 0, rsSetup.stdout + rsSetup.stderr);
      if (process.platform !== 'win32') {
        const tsSetup = runProcess(
          process.execPath,
          [
            tsBin,
            'setup',
            'model-calculation',
            '--engine',
            mockEngine,
            '--static-cache',
            staticCache,
            '--json',
          ],
          dir,
          tsEnv,
        );
        assert.equal(rsSetup.status, tsSetup.status, rsSetup.stdout + rsSetup.stderr);
        const tsSetupJson = JSON.parse(tsSetup.stdout);
        const rsSetupJson = JSON.parse(rsSetup.stdout);
        tsSetupJson.data.configurationFile = tsSetupJson.data.configurationFile.replace(
          tsState,
          '<state>',
        );
        rsSetupJson.data.configurationFile = rsSetupJson.data.configurationFile.replace(
          rsState,
          '<state>',
        );
        assert.deepEqual(rsSetupJson, tsSetupJson);
      }

      // dataset model prepare
      const prepIn = path.join(dir, 'prep-in.json');
      const modelDoc = {
        lifeCycleModelDataSet: {
          lifeCycleModelInformation: {
            dataSetInformation: { 'common:UUID': '10000000-0000-4000-8000-000000000001' },
            technology: {
              processes: {
                processInstance: [
                  {
                    referenceToProcess: {
                      '@refObjectId': PROC_ELEC_ID,
                      '@version': '01.00.000',
                    },
                  },
                ],
              },
            },
          },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
        },
      };
      writeFileSync(
        prepIn,
        JSON.stringify({
          model: { content: modelDoc },
          datasets: [
            { content: makeElectricityProcess('01.00.000') },
            { content: makeFlow(FLOW_ELEC_ID, 'Product flow', FP_ENERGY_ID) },
            { content: makeFlow(FLOW_CO2_ID, 'Elementary flow', FP_MASS_ID) },
            { content: makeFlow(FLOW_STEEL_ID, 'Product flow', FP_MASS_ID) },
            { content: makeFlowProperty(FP_MASS_ID, UG_MASS_ID) },
            { content: makeFlowProperty(FP_ENERGY_ID, UG_ENERGY_ID) },
            { content: makeUnitGroup(UG_MASS_ID, 'kg') },
            { content: makeUnitGroup(UG_ENERGY_ID, 'kWh') },
          ],
          methods: [{ id: 'm1', version: '01.00.000' }],
          amount: 1,
        }),
        'utf8',
      );
      const tsPrepOut = path.join(dir, 'ts-prepared.json');
      const rsPrepOut = path.join(dir, 'rs-prepared.json');
      const tsPrep = runProcess(
        process.execPath,
        [tsBin, 'dataset', 'model', 'prepare', '--input', prepIn, '--output', tsPrepOut, '--json'],
        dir,
        tsEnv,
      );
      const rsPrep = runProcess(
        rustBin,
        ['dataset', 'model', 'prepare', '--input', prepIn, '--output', rsPrepOut, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsPrep.status, tsPrep.status, rsPrep.stdout + rsPrep.stderr);
      assert.equal(readFileSync(rsPrepOut, 'utf8'), readFileSync(tsPrepOut, 'utf8'));
      const tsPrepJson = JSON.parse(tsPrep.stdout);
      const rsPrepJson = JSON.parse(rsPrep.stdout);
      tsPrepJson.artifacts[0].path = '<out>';
      rsPrepJson.artifacts[0].path = '<out>';
      tsPrepJson.context.observation.time = '<ts>';
      rsPrepJson.context.observation.time = '<ts>';
      assert.deepEqual(rsPrepJson, tsPrepJson);

      // dataset model preflight
      const pfArgs = [
        'dataset',
        'model',
        'preflight',
        '--input',
        rsPrepOut,
        '--engine',
        mockEngine,
        '--static-cache',
        staticCache,
        '--json',
      ];
      const rsPf = runProcess(rustBin, pfArgs, dir, rsEnv);
      assert.equal(rsPf.status, 0, rsPf.stdout + rsPf.stderr);
      if (process.platform !== 'win32') {
        const tsPf = runProcess(process.execPath, [tsBin, ...pfArgs], dir, tsEnv);
        assert.equal(rsPf.status, tsPf.status, rsPf.stdout + rsPf.stderr);
        const tsPfJson = JSON.parse(tsPf.stdout);
        const rsPfJson = JSON.parse(rsPf.stdout);
        tsPfJson.context.observation.time = '<ts>';
        rsPfJson.context.observation.time = '<ts>';
        assert.deepEqual(rsPfJson, tsPfJson);
      }

      // dataset model calculate (single + batch)
      const rsRun1 = path.join(dir, 'rs-run-1');
      const rsCalc1 = runProcess(
        rustBin,
        ['dataset', 'model', 'calculate', '--file', rsPrepOut, '--output-dir', rsRun1, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsCalc1.status, 0, rsCalc1.stdout + rsCalc1.stderr);
      const normRun = (txt, runPath) => {
        const obj = JSON.parse(replacePathInJsonText(txt, runPath, '<run>'));
        if (obj.context?.observation?.time) obj.context.observation.time = '<ts>';
        return obj;
      };
      if (process.platform !== 'win32') {
        const tsRun1 = path.join(dir, 'ts-run-1');
        const tsCalc1 = runProcess(
          process.execPath,
          [
            tsBin,
            'dataset',
            'model',
            'calculate',
            '--file',
            rsPrepOut,
            '--output-dir',
            tsRun1,
            '--json',
          ],
          dir,
          tsEnv,
        );
        assert.equal(rsCalc1.status, tsCalc1.status, rsCalc1.stdout + rsCalc1.stderr);
        assert.deepEqual(normRun(rsCalc1.stdout, rsRun1), normRun(tsCalc1.stdout, tsRun1));
      }

      // batch calculate
      const prep2 = path.join(dir, 'prepared-2.json');
      const prep2Data = JSON.parse(readFileSync(rsPrepOut, 'utf8'));
      prep2Data.amount = 2;
      writeFileSync(prep2, JSON.stringify(prep2Data), 'utf8');
      const rsBatchIn = path.join(dir, 'rs-batch.json');
      const rsB1 = path.join(dir, 'rs-b-1');
      const rsB2 = path.join(dir, 'rs-b-2');
      writeFileSync(
        rsBatchIn,
        JSON.stringify({
          schemaVersion: 'lca.model-batch-input.v1',
          items: [
            { id: 'base', file: rsPrepOut, outputDir: rsB1 },
            { id: 'alt', file: prep2, outputDir: rsB2 },
          ],
        }),
        'utf8',
      );
      const rsBatch = runProcess(
        rustBin,
        ['dataset', 'model', 'calculate', '--batch', rsBatchIn, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsBatch.status, 0, rsBatch.stdout + rsBatch.stderr);
      if (process.platform !== 'win32') {
        const tsBatchIn = path.join(dir, 'ts-batch.json');
        const tsB1 = path.join(dir, 'ts-b-1');
        const tsB2 = path.join(dir, 'ts-b-2');
        writeFileSync(
          tsBatchIn,
          JSON.stringify({
            schemaVersion: 'lca.model-batch-input.v1',
            items: [
              { id: 'base', file: rsPrepOut, outputDir: tsB1 },
              { id: 'alt', file: prep2, outputDir: tsB2 },
            ],
          }),
          'utf8',
        );
        const tsBatch = runProcess(
          process.execPath,
          [tsBin, 'dataset', 'model', 'calculate', '--batch', tsBatchIn, '--json'],
          dir,
          tsEnv,
        );
        assert.equal(rsBatch.status, tsBatch.status, rsBatch.stdout + rsBatch.stderr);
        const normBatch = (txt, b1, b2) => {
          const obj = JSON.parse(
            replacePathInJsonText(replacePathInJsonText(txt, b1, '<b1>'), b2, '<b2>'),
          );
          if (obj.context?.observation?.time) obj.context.observation.time = '<ts>';
          return obj;
        };
        assert.deepEqual(
          normBatch(rsBatch.stdout, rsB1, rsB2),
          normBatch(tsBatch.stdout, tsB1, tsB2),
        );
      }

      // calculation get | result (all kinds + multi-kind + --output + --output-dir) | compare
      for (const args of [
        ['calculation', 'get', '--dir', rsB1, '--json'],
        ['calculation', 'result', '--dir', rsB1, '--kind', 'lcia', '--json'],
        ['calculation', 'result', '--dir', rsB1, '--kind', 'lci', '--json'],
        ['calculation', 'result', '--dir', rsB1, '--kind', 'activities', '--json'],
        ['calculation', 'result', '--dir', rsB1, '--kind', 'contributions', '--json'],
        ['calculation', 'result', '--dir', rsB1, '--kind', 'all', '--json'],
        ['calculation', 'compare', '--dir', rsB1, '--scenario', rsB2, '--json'],
      ]) {
        assertParity(args, dir, rsEnv);
      }

      const tsExpDir = path.join(dir, 'ts-exp');
      const rsExpDir = path.join(dir, 'rs-exp');
      const tsExp = runProcess(
        process.execPath,
        [
          tsBin,
          'calculation',
          'result',
          '--dir',
          rsB1,
          '--kind',
          'all',
          '--output-dir',
          tsExpDir,
          '--json',
        ],
        dir,
        tsEnv,
      );
      const rsExp = runProcess(
        rustBin,
        [
          'calculation',
          'result',
          '--dir',
          rsB1,
          '--kind',
          'all',
          '--output-dir',
          rsExpDir,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsExp.status, tsExp.status, rsExp.stdout + rsExp.stderr);
      assert.deepEqual(normRun(rsExp.stdout, rsExpDir), normRun(tsExp.stdout, tsExpDir));
      for (const k of ['lcia', 'lci', 'activities', 'contributions']) {
        assert.equal(
          readFileSync(path.join(rsExpDir, `${k}.json`), 'utf8'),
          readFileSync(path.join(tsExpDir, `${k}.json`), 'utf8'),
        );
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

function createMockTidasAnalysisBin(dir) {
  const scriptPath = path.join(dir, 'mock-tidas-analysis.cjs');
  const script = `
const fs = require('node:fs');
const path = require('node:path');
const sdk = require(${JSON.stringify(path.join(root, 'node_modules', '@tiangong-lca', 'tidas-sdk'))});
const req = JSON.parse(fs.readFileSync(0, 'utf8'));
const schemas = {
  contacts: [sdk.ContactSchema, sdk.createContact],
  flowproperties: [sdk.FlowPropertySchema, sdk.createFlowProperty],
  flows: [sdk.FlowSchema, sdk.createFlow],
  lciamethods: [sdk.LCIAMethodSchema, sdk.createLCIAMethod],
  lifecyclemodels: [sdk.LifeCycleModelSchema, sdk.createLifeCycleModel],
  processes: [sdk.ProcessSchema, sdk.createProcess],
  sources: [sdk.SourceSchema, sdk.createSource],
  unitgroups: [sdk.UnitGroupSchema, sdk.createUnitGroup],
};
const catToKind = {
  contacts: 'contact',
  flowproperties: 'flowproperty',
  flows: 'flow',
  lciamethods: 'lciamethod',
  lifecyclemodels: 'lifecyclemodel',
  processes: 'process',
  sources: 'source',
  unitgroups: 'unitgroup',
};
function validateOne(cat, doc) {
  const [schema] = schemas[cat];
  const parsed = schema.safeParse(structuredClone(doc));
  return parsed.success
    ? { ok: true, issues: [] }
    : { ok: false, issues: parsed.error.issues };
}
function toFlowEvidence(docs) {
  return (docs || []).flatMap((item) => {
    if (item && typeof item.uuid === 'string' && typeof item.version === 'string' && typeof item.type === 'string') {
      return [item];
    }
    const r = item && item.flowDataSet;
    if (!r) return [];
    const uuid = r.flowInformation && r.flowInformation.dataSetInformation && r.flowInformation.dataSetInformation['common:UUID'];
    const version = r.administrativeInformation && r.administrativeInformation.publicationAndOwnership && r.administrativeInformation.publicationAndOwnership['common:dataSetVersion'];
    const type = r.modellingAndValidation && r.modellingAndValidation.LCIMethod && r.modellingAndValidation.LCIMethod.typeOfDataSet;
    return typeof uuid === 'string' && typeof version === 'string' && typeof type === 'string' ? [{ uuid, version, type }] : [];
  });
}
function toFlowNameEvidence(docs) {
  return (docs || []).flatMap((item) => {
    if (item && item.document && typeof item.uuid === 'string' && typeof item.version === 'string') return [item];
    const r = item && item.flowDataSet;
    if (!r) return [];
    const uuid = r.flowInformation && r.flowInformation.dataSetInformation && r.flowInformation.dataSetInformation['common:UUID'];
    const version = r.administrativeInformation && r.administrativeInformation.publicationAndOwnership && r.administrativeInformation.publicationAndOwnership['common:dataSetVersion'];
    return typeof uuid === 'string' && typeof version === 'string' ? [{ uuid, version, document: item }] : [];
  });
}
let analysis;
if (req.operation === 'contract_pack') {
  const pack = sdk.getTidasContractPack(catToKind[req.category], {
    include: req.include || ['schema', 'methodology'],
    profile: 'default',
    includeAiContext: false,
  });
  analysis = {
    protocol: 'document-analysis.v1',
    operation: 'contract_pack',
    result: {
      category: req.category,
      assetFingerprint: 'mock',
      schemaText: pack.schemaText ?? null,
      methodologyText: pack.methodologyText ?? null,
    },
  };
} else if (req.operation === 'validate_schema') {
  analysis = {
    protocol: 'document-analysis.v1',
    operation: 'validate_schema',
    results: req.items.map((it) => validateOne(it.category, it.document)),
  };
} else if (req.operation === 'process_semantics') {
  analysis = {
    protocol: 'document-analysis.v1',
    operation: 'process_semantics',
    result: sdk.analyzeProcessSemantics(structuredClone(req.document), { flows: toFlowEvidence(req.flowDocuments) }),
  };
} else if (req.operation === 'process_flow_references') {
  analysis = {
    protocol: 'document-analysis.v1',
    operation: 'process_flow_references',
    result: sdk.analyzeProcessFlowReferences(structuredClone(req.document), { flows: toFlowNameEvidence(req.flowDocuments) }),
  };
} else if (req.operation === 'inventory_triage') {
  const result = req.mode === 'normalized'
    ? sdk.analyzeInventoryTriage(req.input)
    : req.mode === 'tidas'
      ? sdk.analyzeTidasInventoryTriage(req.options)
      : sdk.applyInventoryTriageOperations(req.document, req.operations);
  analysis = { protocol: 'document-analysis.v1', operation: 'inventory_triage', mode: req.mode, result };
} else if (req.operation === 'validate_document_bundle') {
  const sharedFlows = req.flowDocuments && req.flowDocuments.length ? req.flowDocuments : (req.referenceDocuments || []);
  const fEv = toFlowEvidence(sharedFlows);
  const fNameEv = toFlowNameEvidence(sharedFlows);
  const results = req.items.map((it) => {
    const out = { schema: validateOne(it.category, it.document) };
    if (it.runProcessSemantics && it.category === 'processes') {
      out.processSemantics = sdk.analyzeProcessSemantics(structuredClone(it.document), { flows: fEv });
    }
    if (it.runProcessFlowReferences && it.category === 'processes') {
      out.processFlowReferences = sdk.analyzeProcessFlowReferences(structuredClone(it.document), { flows: fNameEv });
    }
    if (it.inventoryTriage) {
      out.inventoryTriage = it.inventoryTriage.mode === 'normalized'
        ? sdk.analyzeInventoryTriage(it.inventoryTriage.payload)
        : sdk.analyzeTidasInventoryTriage({ document: it.document, referenceDocuments: req.referenceDocuments, ...(it.inventoryTriage.payload || {}) });
    }
    return out;
  });
  analysis = { protocol: 'document-analysis.v1', operation: 'validate_document_bundle', results };
}
console.log(JSON.stringify({
  schema_version: 'tidas.operation-report.v1',
  command: 'validate',
  status: 'succeeded',
  exit_class: 'success',
  completeness: 'complete',
  invocation: {
    schema_version: 'tidas.invocation-context.v1',
    input_policy: 'explicit-path-or-dash',
    report_destination: 'stdout',
    diagnostic_destination: 'stderr',
  },
  summary: { analysis },
  diagnostics: [],
  artifacts: [],
  next_actions: [],
}));
`;
  writeFileSync(scriptPath, script, 'utf8');
  if (process.platform === 'win32') {
    const cmdPath = path.join(dir, 'mock-tidas-analysis.cmd');
    writeFileSync(cmdPath, `@echo off\r\n"${process.execPath}" "${scriptPath}" %*\r\n`, 'utf8');
    return cmdPath;
  }
  const shPath = path.join(dir, 'mock-tidas-analysis.sh');
  writeFileSync(shPath, `#!/bin/sh\nexec "${process.execPath}" "${scriptPath}" "$@"\n`, 'utf8');
  chmodSync(shPath, 0o755);
  return shPath;
}

parityTest(
  'Rust CLI matches TS CLI on B4 Part 2 dataset contract, compare, identity, elementary directions, validate, triage, admit, and validation run',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b4p2-'));
    try {
      const usingRealTidas = Boolean(process.env.TIDAS_BIN);
      const tidasBin = process.env.TIDAS_BIN || createMockTidasAnalysisBin(dir);
      const env = { TIDAS_BIN: tidasBin };
      const norm = (text) => {
        const obj = JSON.parse(text);
        if (obj?.context?.observation?.time) obj.context.observation.time = '<ts>';
        if (obj?.reports?.[0]) obj.reports[0].duration_ms = 0;
        return obj;
      };
      const assertDeepParity = (args, label) => {
        const ts = runProcess(process.execPath, [tsBin, ...args], dir, env);
        const rs = runProcess(rustBin, args, dir, env);
        assert.equal(
          rs.status,
          ts.status,
          `${label} status mismatch\nTS:${ts.stdout}${ts.stderr}\nRS:${rs.stdout}${rs.stderr}`,
        );
        assert.deepEqual(norm(rs.stdout), norm(ts.stdout), `${label} stdout mismatch`);
        assert.equal(rs.stderr, ts.stderr, `${label} stderr mismatch`);
        return norm(rs.stdout);
      };

      // 1. Help & ruleset-only contract
      assertParity(['validation', '--help'], dir, env);
      assertDeepParity(
        ['dataset', 'process', 'contract', '--include', 'ruleset', '--json'],
        'process contract ruleset',
      );
      if (usingRealTidas) {
        const rsC = runProcess(rustBin, ['dataset', 'process', 'contract', '--json'], dir, env);
        assert.equal(rsC.status, 0, rsC.stdout + rsC.stderr);
        const rsCJ = JSON.parse(rsC.stdout);
        assert.equal(rsCJ.outcome, 'contract_read');
        assert.equal(rsCJ.data.components.schema.available, true);
        assert.equal(rsCJ.data.components.methodology.available, true);
        assert.equal(rsCJ.data.components.ruleset.available, true);
      } else {
        assertDeepParity(['dataset', 'process', 'contract', '--json'], 'process contract full');
        assertDeepParity(['dataset', 'flow', 'contract', '--json'], 'flow contract full');
        assertDeepParity(['dataset', 'contact', 'contract', '--json'], 'contact contract full');
      }

      // 2. dataset source compare
      const srcA = {
        sourceDataSet: {
          sourceInformation: {
            dataSetInformation: {
              'common:UUID': '11111111-1111-4111-8111-111111111111',
              'common:shortName': [{ '@xml:lang': 'en', '#text': 'ISO 14040' }],
              sourceCitation: 'ISO 14040:2006 DOI: 10.1000/xyz123',
            },
          },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
        },
      };
      const cmpIn = path.join(dir, 'cmp.json');
      writeFileSync(cmpIn, JSON.stringify({ proposed: srcA, candidates: [srcA] }));
      assertDeepParity(
        ['dataset', 'source', 'compare', '--input', cmpIn, '--json'],
        'source compare',
      );

      // 3. dataset flow identity-preflight + identity-verdict
      const mkSimpleFlow = (uuid) => ({
        flowDataSet: {
          flowInformation: {
            dataSetInformation: {
              'common:UUID': uuid,
              name: { baseName: [{ '@xml:lang': 'en', '#text': 'Steel coil' }] },
            },
          },
          modellingAndValidation: { LCIMethod: { typeOfDataSet: 'Product flow' } },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
        },
      });
      const pfIn = path.join(dir, 'pf.json');
      writeFileSync(
        pfIn,
        JSON.stringify({
          target: mkSimpleFlow('11111111-1111-4111-8111-111111111111'),
          expectedActor: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
          expectedEnvironment: 'https://lca.tiangong.earth',
          candidates: [
            {
              id: '22222222-2222-4222-8222-222222222222',
              version: '01.00.000',
              stateCode: 100,
              summary: 'Existing steel',
              content: mkSimpleFlow('22222222-2222-4222-8222-222222222222'),
            },
          ],
          searchCoverage: {
            scope: 'combined',
            queries: ['steel'],
            returned: 1,
            total: 1,
            truncated: false,
            candidateBudget: 10,
            sufficientForAdmission: true,
            unsearchedNote: 'Top 10 checked',
          },
          issuedAt: new Date(Date.now() - 60_000).toISOString(),
          freshnessWindowSeconds: 3600,
        }),
      );
      const pfRes = assertDeepParity(
        ['dataset', 'flow', 'identity-preflight', '--input', pfIn, '--json'],
        'identity-preflight',
      );
      const vdIn = path.join(dir, 'vd.json');
      writeFileSync(
        vdIn,
        JSON.stringify({
          preflight: pfRes.data,
          decision: 'distinct',
          reviewer: {
            kind: 'human',
            reviewerId: 'rev-1',
            reviewedAt: new Date(Date.now() - 5_000).toISOString(),
          },
          candidateDispositions: [
            {
              id: '22222222-2222-4222-8222-222222222222',
              version: '01.00.000',
              disposition: 'distinct',
              reason: 'Different alloy grade',
            },
          ],
          partialSearchAcknowledgment: 'Bounded search checked top 10 candidates only.',
        }),
      );
      assertDeepParity(
        ['dataset', 'flow', 'identity-verdict', '--input', vdIn, '--json'],
        'identity-verdict',
      );

      // 4. Valid TIDAS Process fixture: validate, triage, admit, check-elementary-directions, validation run
      const { payload: validProc, context } = allocationFixture();
      const validFlow = context.flow_documents[0];
      const procIn = path.join(dir, 'valid-proc.json');
      const flowIn = path.join(dir, 'valid-flow.json');
      const refsIn = path.join(dir, 'refs.json');
      writeFileSync(procIn, JSON.stringify(validProc));
      writeFileSync(flowIn, JSON.stringify(validFlow));
      writeFileSync(refsIn, JSON.stringify({ documents: context.flow_documents }));

      assertDeepParity(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          procIn,
          '--reference-documents',
          refsIn,
          '--inventory-triage',
          '--json',
        ],
        'process validate valid + triage',
      );
      assertDeepParity(
        ['dataset', 'process', 'validate', '--input', procIn, '--checks', 'schema', '--json'],
        'process validate schema-only',
      );
      assertDeepParity(
        ['dataset', 'flow', 'validate', '--input', flowIn, '--inventory-triage', '--json'],
        'flow validate valid + triage',
      );

      const edIn = path.join(dir, 'ed.json');
      writeFileSync(
        edIn,
        JSON.stringify({
          candidates: [validProc],
          flowDocuments: context.flow_documents,
          scope: {
            scopeKind: 'public_release',
            projectRef: 'proj-test',
            manifestId: 'm-1',
            scanComplete: true,
            entries: [],
          },
        }),
      );
      assertDeepParity(
        ['dataset', 'process', 'check-elementary-directions', '--input', edIn, '--json'],
        'check-elementary-directions',
      );

      const triageIn = path.join(dir, 'triage.json');
      writeFileSync(
        triageIn,
        JSON.stringify({ document: validProc, referenceDocuments: context.flow_documents }),
      );
      assertDeepParity(
        ['dataset', 'process', 'triage', '--input', triageIn, '--json'],
        'process triage',
      );
      assertDeepParity(
        ['dataset', 'process', 'triage', '--input', triageIn, '--apply', '--json'],
        'process triage --apply',
      );

      // Process admit (dir with valid + unknown annual + duplicate)
      const admitDir = path.join(dir, 'admit-in');
      mkdirSync(admitDir, { recursive: true });
      const unknownAnnual = structuredClone(validProc);
      unknownAnnual.processDataSet.processInformation.dataSetInformation['common:UUID'] =
        '22222222-2222-4222-8222-222222222222';
      unknownAnnual.processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness.annualSupplyOrProductionVolume =
        [];
      writeFileSync(path.join(admitDir, '01-valid.json'), JSON.stringify(validProc));
      writeFileSync(path.join(admitDir, '02-unknown.json'), JSON.stringify(unknownAnnual));
      assertDeepParity(
        [
          'dataset',
          'process',
          'admit',
          '--input',
          admitDir,
          '--reference-documents',
          refsIn,
          '--allow-unknown-annual',
          '--json',
        ],
        'process admit valid + unknown-annual',
      );

      // validation run on valid package dir
      const pkgDir = path.join(dir, 'pkg');
      mkdirSync(path.join(pkgDir, 'processes'), { recursive: true });
      mkdirSync(path.join(pkgDir, 'flows'), { recursive: true });
      writeFileSync(path.join(pkgDir, 'processes', 'p1.json'), JSON.stringify(validProc));
      writeFileSync(path.join(pkgDir, 'flows', 'f1.json'), JSON.stringify(validFlow));
      assertDeepParity(
        ['validation', 'run', '--input-dir', pkgDir, '--json'],
        'validation run valid pkg',
      );

      // 5. Differential regression suite covering all Codex P1 findings (#1-#8):
      // P1 #1: validate --elementary-directions must reject unpublished state_code:0 & stale expectedSha256.
      const pubScopeFile = path.join(dir, 'pub-scope.json');
      writeFileSync(
        pubScopeFile,
        JSON.stringify({
          scopeKind: 'public_release',
          projectRef: 'proj-test',
          manifestId: 'm-pub',
          scanComplete: true,
          entries: [],
        }),
      );
      const draftProcFile = path.join(dir, 'draft-proc.json');
      writeFileSync(draftProcFile, JSON.stringify({ ...validProc, state_code: 0 }));
      assertDeepParity(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          draftProcFile,
          '--reference-documents',
          refsIn,
          '--elementary-directions',
          '--elementary-direction-scope',
          pubScopeFile,
          '--json',
        ],
        'validate --elementary-directions rejects state_code:0 in public_release scope',
      );
      const staleProcFile = path.join(dir, 'stale-proc.json');
      writeFileSync(
        staleProcFile,
        JSON.stringify({ ...validProc, expectedSha256: '0'.repeat(64) }),
      );
      assertDeepParity(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          staleProcFile,
          '--reference-documents',
          refsIn,
          '--elementary-directions',
          '--elementary-direction-scope',
          pubScopeFile,
          '--json',
        ],
        'validate --elementary-directions rejects stale expectedSha256',
      );

      // P1 #2: Conflicting duplicate @xml:lang in functionalUnitOrOther must fail validate & admit.
      const dupFuProc = structuredClone(validProc);
      dupFuProc.processDataSet.processInformation.quantitativeReference.functionalUnitOrOther = [
        { '@xml:lang': 'en', '#text': '1 kg aluminum' },
        { '@xml:lang': 'en', '#text': '1 kg steel' },
      ];
      const dupFuFile = path.join(dir, 'dup-fu.json');
      writeFileSync(dupFuFile, JSON.stringify(dupFuProc));
      const rsDupFu = runProcess(
        rustBin,
        [
          'dataset',
          'process',
          'validate',
          '--input',
          dupFuFile,
          '--reference-documents',
          refsIn,
          '--json',
        ],
        dir,
        env,
      );
      assert.equal(rsDupFu.status, 1, rsDupFu.stdout + rsDupFu.stderr);
      assert.ok(
        JSON.parse(rsDupFu.stdout).data.validation.issues.some(
          (i) => i.code === 'duplicate_language_entry',
        ),
      );
      const rsDupAdmit = runProcess(
        rustBin,
        [
          'dataset',
          'process',
          'admit',
          '--input',
          dupFuFile,
          '--reference-documents',
          refsIn,
          '--json',
        ],
        dir,
        env,
      );
      assert.equal(rsDupAdmit.status, 1, rsDupAdmit.stdout + rsDupAdmit.stderr);
      assert.equal(JSON.parse(rsDupAdmit.stdout).data.admission.items[0].status, 'rejected');

      // P1 #3: Malformed process ({processDataSet:{}} and exchanges.exchange:[null]) must fail structured, never panic or report admissible.
      const emptyProcFile = path.join(dir, 'empty-proc.json');
      writeFileSync(emptyProcFile, JSON.stringify({ processDataSet: {} }));
      const rsEmptyEd = runProcess(
        rustBin,
        [
          'dataset',
          'process',
          'validate',
          '--input',
          emptyProcFile,
          '--elementary-directions',
          '--json',
        ],
        dir,
        env,
      );
      assert.equal(rsEmptyEd.status, 1);
      assert.equal(
        JSON.parse(rsEmptyEd.stdout).data.validation.elementary_flow_directions.candidates[0]
          .admissionStatus,
        'blocked_candidate_defect',
      );
      const nullExchProc = structuredClone(validProc);
      nullExchProc.processDataSet.exchanges.exchange = [null];
      const nullExchFile = path.join(dir, 'null-exch.json');
      writeFileSync(nullExchFile, JSON.stringify(nullExchProc));
      const rsNullExch = runProcess(
        rustBin,
        [
          'dataset',
          'process',
          'validate',
          '--input',
          nullExchFile,
          '--elementary-directions',
          '--json',
        ],
        dir,
        env,
      );
      assert.equal(rsNullExch.status, 1);
      assert.ok(
        JSON.parse(rsNullExch.stdout).data.validation.elementary_flow_directions.findings.some(
          (f) => f.code === 'exchange_entry_malformed',
        ),
      );

      // P1 #4: Malformed numeric inputs ("e1" and fullwidth "１０００ kg/年") fail structured, never panic.
      const fwAnnualProc = structuredClone(validProc);
      fwAnnualProc.processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness.annualSupplyOrProductionVolume =
        [{ '@xml:lang': 'zh', '#text': '１０００ kg/年' }];
      const fwFile = path.join(dir, 'fw-annual.json');
      writeFileSync(fwFile, JSON.stringify(fwAnnualProc));
      if (usingRealTidas) {
        const rsFw = runProcess(
          rustBin,
          [
            'dataset',
            'process',
            'validate',
            '--input',
            fwFile,
            '--reference-documents',
            refsIn,
            '--json',
          ],
          dir,
          env,
        );
        assert.equal(rsFw.status, 1);
        const rsFwJson = JSON.parse(rsFw.stdout);
        assert.equal(rsFwJson.outcome, 'validation_failed');
        assert.ok(
          rsFwJson.data.validation.issues.some(
            (i) => i.code === 'annual_supply_or_production_volume_invalid',
          ),
        );
      } else {
        assertDeepParity(
          [
            'dataset',
            'process',
            'validate',
            '--input',
            fwFile,
            '--reference-documents',
            refsIn,
            '--json',
          ],
          'fullwidth annual digits fail cleanly without panic',
        );
      }

      // P1 #5: ECMAScript float serialization parity (2025.0 integral float, 0.000001 micro-quantity,
      // and IEEE-754 Schubfach midpoint tie-breaking 1000000000000000.2).
      const floatYearRaw = JSON.stringify(validProc).replace(':2025', ':2025.0');
      assert.ok(floatYearRaw.includes(':2025.0'), 'fixture must contain replaced 2025.0 token');
      const floatYearFile = path.join(dir, 'float-year.json');
      writeFileSync(floatYearFile, floatYearRaw);
      const fyRes = assertDeepParity(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          floatYearFile,
          '--reference-documents',
          refsIn,
          '--json',
        ],
        'float year 2025.0 payload_sha256 and contentDigest parity',
      );
      assert.ok(fyRes.data.validation.payload_sha256);

      const microProc = structuredClone(validProc);
      microProc.processDataSet.exchanges.exchange[0].meanAmount = '0.000001';
      microProc.processDataSet.exchanges.exchange[0].resultingAmount = '0.000001';
      const microEdIn = path.join(dir, 'micro-ed.json');
      writeFileSync(
        microEdIn,
        JSON.stringify({ candidates: [microProc], flowDocuments: context.flow_documents }),
      );
      assertDeepParity(
        ['dataset', 'process', 'check-elementary-directions', '--input', microEdIn, '--json'],
        'micro-quantity 0.000001 findingId & reportInputDigest parity',
      );

      const tieProc = structuredClone(validProc);
      tieProc.processDataSet.exchanges.exchange[0].meanAmount = '1000000000000000.2';
      tieProc.processDataSet.exchanges.exchange[0].resultingAmount = '1000000000000000.2';
      const tieEdIn = path.join(dir, 'tie-ed.json');
      writeFileSync(
        tieEdIn,
        JSON.stringify({ candidates: [tieProc], flowDocuments: context.flow_documents }),
      );
      assertDeepParity(
        ['dataset', 'process', 'check-elementary-directions', '--input', tieEdIn, '--json'],
        'IEEE-754 midpoint tie 1000000000000000.2 findingId & contentDigest parity',
      );

      // P1 #6: Chinese-adjacent standard identifiers in source compare.
      const mkSrcCit = (uuid, citation) => ({
        sourceDataSet: {
          sourceInformation: {
            dataSetInformation: {
              'common:UUID': uuid,
              'common:shortName': [{ '@xml:lang': 'en', '#text': 'Std' }],
              sourceCitation: citation,
            },
          },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
        },
      });
      const zhCmpIn = path.join(dir, 'zh-cmp.json');
      writeFileSync(
        zhCmpIn,
        JSON.stringify({
          proposed: mkSrcCit(
            '11111111-1111-4111-8111-111111111111',
            '标准ISO 14040:2006；依据GB/T 24040-2008',
          ),
          candidates: [
            mkSrcCit('22222222-2222-4222-8222-222222222222', 'ISO 14040:2006标准'),
            mkSrcCit('33333333-3333-4333-8333-333333333333', 'GB/T 24040-2008'),
          ],
        }),
      );
      assertDeepParity(
        ['dataset', 'source', 'compare', '--input', zhCmpIn, '--json'],
        'source compare Chinese-adjacent ISO/GB standards',
      );

      // P1 #7: Flow name mismatch preserves params/severity/rawCode, meanAmount:2 emits invalid_type+expected, bad admit refs returns INPUT_INVALID_JSON.
      const badNameProc = structuredClone(validProc);
      badNameProc.processDataSet.exchanges.exchange[0].referenceToFlowDataSet[
        'common:shortDescription'
      ] = [{ '@xml:lang': 'en', '#text': 'Wrong name' }];
      const badNameFile = path.join(dir, 'bad-name.json');
      writeFileSync(badNameFile, JSON.stringify(badNameProc));
      assertDeepParity(
        [
          'dataset',
          'process',
          'validate',
          '--input',
          badNameFile,
          '--reference-documents',
          refsIn,
          '--json',
        ],
        'flow reference name mismatch preserves full issue params/severity/rawCode',
      );
      const badTypeProc = structuredClone(validProc);
      badTypeProc.processDataSet.exchanges.exchange[0].meanAmount = 2;
      const badTypeFile = path.join(dir, 'bad-type.json');
      writeFileSync(badTypeFile, JSON.stringify(badTypeProc));
      const rsBadType = runProcess(
        rustBin,
        ['dataset', 'process', 'validate', '--input', badTypeFile, '--checks', 'schema', '--json'],
        dir,
        env,
      );
      assert.equal(rsBadType.status, 1);
      assert.ok(
        JSON.parse(rsBadType.stdout).data.validation.issues.some(
          (i) => i.code === 'invalid_type' && i.expected === 'string',
        ),
      );
      const badRefJson = path.join(dir, 'bad-ref.json');
      writeFileSync(badRefJson, '{');
      assertDeepParity(
        [
          'dataset',
          'process',
          'admit',
          '--input',
          procIn,
          '--reference-documents',
          badRefJson,
          '--json',
        ],
        'malformed admission reference JSON returns INPUT_INVALID_JSON',
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS CLI on Track B5 doctor, auth, and remote dataset reads (loopback-mocked)',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b5-'));
    const uid = '11111111-1111-4111-8111-111111111111';
    const clientId = '22222222-2222-4222-8222-222222222222';
    const sid = '33333333-3333-4333-8333-333333333333';
    const mid = '55555555-5555-4555-8555-555555555555';
    const rid = '66666666-6666-4666-8666-666666666666';
    const pubId = '77777777-7777-4777-8777-777777777777';
    const revId = '88888888-8888-4888-8888-888888888888';

    const mkJwt = (sub, cid) => {
      const h = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url');
      const p = Buffer.from(JSON.stringify({ sub, client_id: cid, exp: 4102444800 })).toString(
        'base64url',
      );
      return `${h}.${p}.sig123456`;
    };
    const accessToken = mkJwt(uid, clientId);

    const procDoc = makeElectricityProcess('01.00.000');
    const procDoc2 = makeSteelProcess(PROC_STEEL_ID, '01.00.000');
    const flowDoc = makeFlow(FLOW_ELEC_ID, 'Electricity', FP_ENERGY_ID);
    const flowCo2Doc = makeFlow(FLOW_CO2_ID, 'CO2', FP_MASS_ID);
    const fpEnergyDoc = makeFlowProperty(FP_ENERGY_ID, UG_ENERGY_ID);
    const fpMassDoc = makeFlowProperty(FP_MASS_ID, UG_MASS_ID);
    const ugEnergyDoc = makeUnitGroup(UG_ENERGY_ID, 'kWh');
    const ugMassDoc = makeUnitGroup(UG_MASS_ID, 'kg');
    const srcDoc = {
      sourceDataSet: {
        sourceInformation: {
          dataSetInformation: {
            'common:UUID': sid,
            'common:shortName': [{ '@xml:lang': 'en', '#text': 'Source A' }],
            referenceToDigitalFile: { '@uri': '../external_docs/spec.pdf' },
          },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
        },
      },
    };
    const modelDoc = {
      lifeCycleModelDataSet: {
        lifeCycleModelInformation: {
          dataSetInformation: {
            'common:UUID': mid,
            name: { baseName: [{ '@xml:lang': 'en', '#text': 'Model A' }] },
          },
          technology: {
            processes: {
              processInstance: [
                {
                  '@dataSetInternalID': '0',
                  referenceToProcess: {
                    '@type': 'process data set',
                    '@refObjectId': PROC_ELEC_ID,
                    '@version': '01.00.000',
                  },
                  scalingFactor: '1',
                },
              ],
            },
          },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
        },
      },
    };
    const qref = {
      flowId: FLOW_ELEC_ID,
      flowVersion: '01.00.000',
      direction: 'Output',
      value: 1,
      amountField: 'resultingAmount',
      unit: {
        flowPropertyId: FP_ENERGY_ID,
        flowPropertyVersion: '01.00.000',
        unitGroupId: UG_ENERGY_ID,
        unitGroupVersion: '01.00.000',
        internalId: '0',
        name: 'kWh',
      },
    };
    const directRow = {
      uuid: rid,
      version: '01.00.000',
      relationKind: 'direct',
      lciAvailable: true,
      lciaAvailable: true,
      quantitativeReference: qref,
    };

    let healthStatus = 200;
    let forceListTimeout = false;
    let searchCandidateCount = 2;

    const server = http.createServer(async (req, res) => {
      const url = new URL(req.url, 'http://127.0.0.1');
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const rawBody = Buffer.concat(chunks).toString('utf8');
      const sendJson = (status, body, extraHeaders = {}) => {
        res.writeHead(status, { 'content-type': 'application/json', ...extraHeaders });
        res.end(JSON.stringify(body));
      };

      if (url.pathname === '/auth/v1/health') {
        return sendJson(healthStatus, { status: healthStatus === 200 ? 'ok' : 'down' });
      }
      if (url.pathname === '/auth/v1/user') {
        return sendJson(200, { id: uid, role: 'authenticated', email: 'alice@example.com' });
      }
      if (url.pathname === '/auth/v1/oauth/token') {
        return sendJson(200, {
          access_token: accessToken,
          refresh_token: 'ref-loopback-1',
          token_type: 'bearer',
          expires_in: 3600,
          scope: 'openid email',
        });
      }
      if (url.pathname === '/auth/v1/oauth/userinfo') {
        return sendJson(200, { sub: uid, email: 'alice@example.com' });
      }
      if (url.pathname === '/storage/v1/object/external_docs/spec.pdf') {
        res.writeHead(200, {
          'content-type': 'application/pdf',
          'content-length': '8',
        });
        return res.end(Buffer.from('%PDF-1.4'));
      }
      if (url.pathname === '/functions/v1/process_hybrid_search') {
        const candidates = [
          { id: PROC_ELEC_ID, version: '01.00.000', json: procDoc, state_code: 100 },
          ...(searchCandidateCount > 1
            ? [{ id: PROC_STEEL_ID, version: '01.00.000', json: procDoc2, state_code: 100 }]
            : []),
        ];
        return sendJson(200, { data: candidates });
      }
      if (url.pathname === '/functions/v1/lca_release_results') {
        const body = JSON.parse(rawBody || '{}');
        if (body.mode === 'source_results') {
          return sendJson(200, {
            ok: true,
            data: {
              publication: { publicationId: pubId },
              results: [directRow],
              nextResultKey: null,
            },
          });
        }
        const kind = body.query?.kind;
        const inner =
          kind === 'overview'
            ? { result: directRow, lciAvailable: true, lciaAvailable: true }
            : kind === 'lcia'
              ? {
                  result: directRow,
                  impacts: [
                    {
                      amount: 3.25,
                      method: {
                        id: FLOW_CO2_ID,
                        version: '01.00.000',
                        unit: 'kg CO2 eq',
                      },
                    },
                  ],
                }
              : {
                  result: directRow,
                  nonzeroCount: 1,
                  items: [{ key: qref, amount: 1.5 }],
                  nextCursor: null,
                };
        return sendJson(200, {
          ok: true,
          data: {
            schemaVersion: 'result.query.response.v2',
            publicationId: pubId,
            runtimeRevision: revId,
            result: { uuid: rid, version: '01.00.000' },
            data: inner,
          },
        });
      }
      if (url.pathname.startsWith('/rest/v1/')) {
        const table = url.pathname.slice('/rest/v1/'.length);
        const idEq = url.searchParams.get('id')?.replace(/^eq\./, '') ?? null;
        const verEq = url.searchParams.get('version')?.replace(/^eq\./, '') ?? null;
        if (table === 'processes' && forceListTimeout && !idEq) {
          return sendJson(504, { code: '57014', message: 'statement timeout' });
        }
        const allByTable = {
          processes: [
            {
              id: PROC_ELEC_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: '2026-01-01T00:00:00.000Z',
              json: procDoc,
              json_ordered: procDoc,
            },
            {
              id: PROC_STEEL_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: '2026-01-02T00:00:00.000Z',
              json: procDoc2,
              json_ordered: procDoc2,
            },
          ],
          flows: [
            {
              id: FLOW_ELEC_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: '2026-01-01T00:00:00.000Z',
              json: flowDoc,
              json_ordered: flowDoc,
            },
            {
              id: FLOW_CO2_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: '2026-01-01T00:00:00.000Z',
              json: flowCo2Doc,
              json_ordered: flowCo2Doc,
            },
          ],
          flowproperties: [
            {
              id: FP_ENERGY_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: fpEnergyDoc,
            },
            {
              id: FP_MASS_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: fpMassDoc,
            },
          ],
          unitgroups: [
            {
              id: UG_ENERGY_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: ugEnergyDoc,
            },
            {
              id: UG_MASS_ID,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: ugMassDoc,
            },
          ],
          sources: [
            {
              id: sid,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: srcDoc,
            },
          ],
          lifecyclemodels: [
            {
              id: mid,
              version: '01.00.000',
              user_id: uid,
              state_code: 100,
              modified_at: null,
              json: modelDoc,
            },
          ],
        };
        let rows = (allByTable[table] ?? []).filter(
          (r) => (!idEq || r.id === idEq) && (!verEq || r.version === verEq),
        );
        const total = rows.length;
        const rangeHeader = req.headers.range;
        const offsetParam = url.searchParams.get('offset');
        const limitParam = url.searchParams.get('limit');
        let start = 0;
        let end = rows.length > 0 ? rows.length - 1 : 0;
        if (typeof rangeHeader === 'string' && /^\d+-\d+$/.test(rangeHeader)) {
          const [a, b] = rangeHeader.split('-').map(Number);
          start = a;
          rows = rows.slice(a, b + 1);
          end = start + rows.length - 1;
        } else if (offsetParam !== null || limitParam !== null) {
          start = offsetParam !== null ? Number(offsetParam) : 0;
          const lim = limitParam !== null ? Number(limitParam) : rows.length;
          rows = rows.slice(start, start + lim);
          end = start + rows.length - 1;
        }
        const prefer = String(req.headers.prefer || '');
        const extra = prefer.includes('count=exact')
          ? { 'content-range': rows.length > 0 ? `${start}-${end}/${total}` : `*/${total}` }
          : {};
        return sendJson(200, rows, extra);
      }
      return sendJson(404, { error: 'not_found' });
    });

    try {
      await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
      const port = server.address().port;
      const baseEnv = {
        TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${port}/functions/v1`,
        TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'pk_loopback_test',
        TIANGONG_LCA_ACCESS_TOKEN: accessToken,
      };

      const normalizeB5 = (obj) => {
        const clone = structuredClone(obj);
        if (clone?.context?.observation?.time) clone.context.observation.time = '<ts>';
        if (clone?.data?.generated_at_utc) clone.data.generated_at_utc = '<ts>';
        if (clone?.data?.summary?.generated_at_utc) clone.data.summary.generated_at_utc = '<ts>';
        if (clone?.data?.runtime?.nodeVersion) {
          clone.data.runtime.nodeVersion = '<runtime>';
        }
        if (clone?.data?.validation?.references?.observedAt) {
          clone.data.validation.references.observedAt = '<ts>';
        }
        if (clone?.data?.receipt?.captured_at_utc) clone.data.receipt.captured_at_utc = '<ts>';
        if (clone?.data?.receipt?.expiresAt && typeof clone.data.receipt.expiresAt === 'number') {
          clone.data.receipt.expiresAt = '<exp>';
        }
        return clone;
      };

      const assertB5JsonParity = async (args, env = baseEnv, label = args.join(' ')) => {
        const tsRes = await runProcessAsync(process.execPath, [tsBin, ...args], dir, env);
        const rsRes = await runProcessAsync(rustBin, args, dir, env);
        assert.equal(
          rsRes.status,
          tsRes.status,
          `exitCode mismatch for ${label}: rs=${rsRes.status} ts=${tsRes.status}\nrs=${rsRes.stdout}\nts=${tsRes.stdout}`,
        );
        const tsObj = normalizeB5(JSON.parse(tsRes.stdout));
        const rsObj = normalizeB5(JSON.parse(rsRes.stdout));
        assert.deepEqual(rsObj, tsObj, `JSON mismatch for ${label}`);
        return rsObj;
      };

      // 1. Help surfaces for doctor & auth.
      for (const args of [
        ['doctor', '--help'],
        ['doctor', '--help', '--json'],
        ['auth', '--help'],
        ['auth', '--help', '--json'],
        ['auth', 'status', '--help', '--json'],
        ['auth', 'logout', '--help', '--json'],
        ['auth', 'whoami', '--help', '--json'],
        ['auth', 'identity-receipt', '--help', '--json'],
        ['auth', 'doctor-auth', '--help', '--json'],
        ['auth', 'login', '--help', '--json'],
      ]) {
        assertParity(args, dir, baseEnv);
      }

      // 2. Doctor local, conflict, --online (200 & 503), and --offline (exit 69).
      await assertB5JsonParity(['doctor', '--json'], baseEnv, 'doctor local');
      await assertB5JsonParity(['doctor', '--online', '--json'], baseEnv, 'doctor online 200');
      healthStatus = 503;
      await assertB5JsonParity(['doctor', '--online', '--json'], baseEnv, 'doctor online 503');
      healthStatus = 200;
      await assertB5JsonParity(
        ['--offline', 'doctor', '--online', '--json'],
        baseEnv,
        'doctor offline',
      );
      await assertB5JsonParity(
        ['doctor', '--json'],
        {
          TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${port}/functions/v1`,
          TIANGONG_LCA_OAUTH_CLIENT_ID: '637c1f2e-c756-4847-b570-e6469492c080',
        },
        'doctor production_profile_mismatch',
      );

      // 3. Auth status, logout, loopback doctor-auth, identity-receipt errors, --offline.
      await assertB5JsonParity(['auth', 'status', '--json'], baseEnv, 'auth status access_token');
      await assertB5JsonParity(
        ['auth', 'doctor-auth', '--json'],
        baseEnv,
        'auth doctor-auth loopback',
      );
      await assertB5JsonParity(
        ['auth', 'identity-receipt', '--expected-project-ref', ' ', '--json'],
        baseEnv,
        'auth identity-receipt invalid expectation',
      );
      await assertB5JsonParity(
        ['auth', 'whoami', '--json'],
        baseEnv,
        'auth whoami rejects loopback project identity',
      );
      const oauthSessTs = path.join(dir, 'oauth-ts.json');
      const oauthSessRs = path.join(dir, 'oauth-rs.json');
      const oauthEnvMissing = {
        TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${port}/functions/v1`,
        TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'pk_loopback_test',
        TIANGONG_LCA_OAUTH_CLIENT_ID: clientId,
        TIANGONG_LCA_SESSION_FILE: oauthSessRs,
      };
      await assertB5JsonParity(
        ['auth', 'status', '--json'],
        oauthEnvMissing,
        'auth status missing oauth session',
      );
      await assertB5JsonParity(
        ['auth', 'logout', '--json'],
        oauthEnvMissing,
        'auth logout absent session',
      );
      await assertB5JsonParity(
        ['--offline', 'auth', 'doctor-auth', '--json'],
        baseEnv,
        'auth doctor-auth offline',
      );

      // End-to-end auth login parity using a local mock browser launcher in PATH (Unix).
      if (process.platform !== 'win32') {
        const fakeBin = path.join(dir, 'fake-browser-bin');
        mkdirSync(fakeBin, { recursive: true });
        const launcher = `#!/usr/bin/env node
const url = new URL(process.argv[2]);
const redirectUri = url.searchParams.get('redirect_uri');
const state = url.searchParams.get('state');
fetch(redirectUri + '?code=parity-auth-code&state=' + encodeURIComponent(state)).catch(() => {});
`;
        for (const name of ['open', 'xdg-open']) {
          const p = path.join(fakeBin, name);
          writeFileSync(p, launcher, 'utf8');
          chmodSync(p, 0o755);
        }
        const freePort = async () => {
          const srv = http.createServer();
          await new Promise((r) => srv.listen(0, '127.0.0.1', r));
          const p = srv.address().port;
          await new Promise((r) => srv.close(r));
          return p;
        };
        const cbPortTs = await freePort();
        const cbPortRs = await freePort();
        const loginEnvTs = {
          PATH: `${fakeBin}:${process.env.PATH}`,
          TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${port}/functions/v1`,
          TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'pk_loopback_test',
          TIANGONG_LCA_OAUTH_CLIENT_ID: clientId,
          TIANGONG_LCA_OAUTH_REDIRECT_URI: `http://127.0.0.1:${cbPortTs}/oauth/callback`,
          TIANGONG_LCA_SESSION_FILE: oauthSessTs,
        };
        const loginEnvRs = {
          PATH: `${fakeBin}:${process.env.PATH}`,
          TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${port}/functions/v1`,
          TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'pk_loopback_test',
          TIANGONG_LCA_OAUTH_CLIENT_ID: clientId,
          TIANGONG_LCA_OAUTH_REDIRECT_URI: `http://127.0.0.1:${cbPortRs}/oauth/callback`,
          TIANGONG_LCA_SESSION_FILE: oauthSessRs,
        };
        const tsLogin = await runProcessAsync(
          process.execPath,
          [tsBin, 'auth', 'login', '--timeout-ms', '10000', '--json'],
          dir,
          loginEnvTs,
        );
        const rsLogin = await runProcessAsync(
          rustBin,
          ['auth', 'login', '--timeout-ms', '10000', '--json'],
          dir,
          loginEnvRs,
        );
        assert.equal(tsLogin.status, 0, tsLogin.stdout + tsLogin.stderr);
        assert.equal(rsLogin.status, 0, rsLogin.stdout + rsLogin.stderr);
        assert.deepEqual(
          normalizeB5(JSON.parse(rsLogin.stdout)),
          normalizeB5(JSON.parse(tsLogin.stdout)),
        );
        // After login, status is ready and logout removes the session.
        await assertB5JsonParity(['auth', 'status', '--json'], loginEnvRs, 'auth status ready');
        const tsLogout = await runProcessAsync(
          process.execPath,
          [tsBin, 'auth', 'logout', '--json'],
          dir,
          loginEnvTs,
        );
        const rsLogout = await runProcessAsync(
          rustBin,
          ['auth', 'logout', '--json'],
          dir,
          loginEnvRs,
        );
        assert.equal(rsLogout.status, tsLogout.status);
        assert.deepEqual(
          normalizeB5(JSON.parse(rsLogout.stdout)),
          normalizeB5(JSON.parse(tsLogout.stdout)),
        );
      }

      // 4. Remote dataset discover (get, list + cursor + timeout, versions), search, list-references.
      await assertB5JsonParity(
        ['dataset', 'process', 'get', '--id', PROC_ELEC_ID, '--version', '01.00.000', '--json'],
        baseEnv,
        'dataset process get',
      );
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'get',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--fields',
          'id,version,exchanges',
          '--json',
        ],
        baseEnv,
        'dataset process get --fields',
      );
      const listPage1 = await assertB5JsonParity(
        ['dataset', 'process', 'list', '--limit', '1', '--json'],
        baseEnv,
        'dataset process list page 1',
      );
      assert.ok(listPage1.completeness.nextCursor);
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'list',
          '--limit',
          '1',
          '--cursor',
          listPage1.completeness.nextCursor,
          '--json',
        ],
        baseEnv,
        'dataset process list page 2',
      );
      forceListTimeout = true;
      await assertB5JsonParity(
        ['dataset', 'process', 'list', '--owner', uid, '--json'],
        baseEnv,
        'dataset process list timeout guidance',
      );
      forceListTimeout = false;
      await assertB5JsonParity(
        ['dataset', 'process', 'versions', '--id', PROC_ELEC_ID, '--limit', '1', '--json'],
        baseEnv,
        'dataset process versions',
      );
      await assertB5JsonParity(
        ['dataset', 'process', 'search', '--query', 'electricity', '--json'],
        baseEnv,
        'dataset process search decision-required',
      );
      searchCandidateCount = 1;
      await assertB5JsonParity(
        ['dataset', 'process', 'search', '--query', 'electricity', '--json'],
        baseEnv,
        'dataset process search single',
      );
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'list-references',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--limit',
          '1',
          '--json',
        ],
        baseEnv,
        'dataset process list-references remote',
      );

      // 5. Process published results (results + get-result overview/lcia/lci --output).
      await assertB5JsonParity(
        ['dataset', 'process', 'results', '--id', PROC_ELEC_ID, '--version', '01.00.000', '--json'],
        baseEnv,
        'dataset process results',
      );
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'get-result',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--result-id',
          rid,
          '--kind',
          'overview',
          '--json',
        ],
        baseEnv,
        'dataset process get-result overview',
      );
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'get-result',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--result-id',
          rid,
          '--kind',
          'lcia',
          '--json',
        ],
        baseEnv,
        'dataset process get-result lcia',
      );
      const lciOutTs = path.join(dir, 'lci-ts.json');
      const lciOutRs = path.join(dir, 'lci-rs.json');
      const tsLci = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'process',
          'get-result',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--result-id',
          rid,
          '--kind',
          'lci',
          '--output',
          lciOutTs,
          '--json',
        ],
        dir,
        baseEnv,
      );
      const rsLci = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'process',
          'get-result',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--result-id',
          rid,
          '--kind',
          'lci',
          '--output',
          lciOutRs,
          '--json',
        ],
        dir,
        baseEnv,
      );
      assert.equal(rsLci.status, 0, rsLci.stdout + rsLci.stderr);
      assert.equal(tsLci.status, 0, tsLci.stdout + tsLci.stderr);
      assert.deepEqual(
        JSON.parse(readFileSync(lciOutRs, 'utf8')),
        JSON.parse(readFileSync(lciOutTs, 'utf8')),
      );

      // 6. Process statistics (visible & current-user).
      await assertB5JsonParity(
        [
          'dataset',
          'process',
          'statistics',
          '--scope',
          'visible',
          '--group-by',
          'state,classification',
          '--json',
        ],
        baseEnv,
        'dataset process statistics visible',
      );
      await assertB5JsonParity(
        ['dataset', 'process', 'statistics', '--scope', 'current-user', '--json'],
        baseEnv,
        'dataset process statistics current-user',
      );

      // 7. Source download-attachments.
      const attTsDir = path.join(dir, 'att-ts');
      const attRsDir = path.join(dir, 'att-rs');
      const tsAtt = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'source',
          'download-attachments',
          '--id',
          sid,
          '--version',
          '01.00.000',
          '--output',
          attTsDir,
          '--json',
        ],
        dir,
        baseEnv,
      );
      const rsAtt = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'source',
          'download-attachments',
          '--id',
          sid,
          '--version',
          '01.00.000',
          '--output',
          attRsDir,
          '--json',
        ],
        dir,
        baseEnv,
      );
      assert.equal(rsAtt.status, 0, rsAtt.stdout + rsAtt.stderr);
      assert.equal(tsAtt.status, 0, tsAtt.stdout + tsAtt.stderr);
      assert.deepEqual(
        readFileSync(path.join(attRsDir, '0001.pdf')),
        readFileSync(path.join(attTsDir, '0001.pdf')),
      );
      const normAtt = (txt, d) => normalizeB5(JSON.parse(replacePathInJsonText(txt, d, '<out>')));
      assert.deepEqual(normAtt(rsAtt.stdout, attRsDir), normAtt(tsAtt.stdout, attTsDir));

      // 8. Remote model graph + remote model prepare with allowRemoteLookup.
      const graphReq = path.join(dir, 'graph-remote.json');
      writeFileSync(graphReq, JSON.stringify({ remote: { id: mid, version: '01.00.000' } }));
      await assertB5JsonParity(
        ['dataset', 'model', 'graph', '--input', graphReq, '--json'],
        baseEnv,
        'dataset model graph remote',
      );
      const prepReq = path.join(dir, 'prep-remote.json');
      writeFileSync(
        prepReq,
        JSON.stringify({
          model: { remote: { id: mid, version: '01.00.000' } },
          methods: [{ id: '99999999-9999-4999-8999-999999999999', version: '01.00.000' }],
          allowRemoteLookup: true,
        }),
      );
      await assertB5JsonParity(
        ['dataset', 'model', 'prepare', '--input', prepReq, '--json'],
        baseEnv,
        'dataset model prepare remote + allowRemoteLookup',
      );

      // 9. Online dataset flow validate --checks references + --offline exit 69 parity.
      const flowIn = path.join(dir, 'flow-online.json');
      writeFileSync(flowIn, JSON.stringify(flowDoc));
      await assertB5JsonParity(
        ['dataset', 'flow', 'validate', '--input', flowIn, '--checks', 'references', '--json'],
        baseEnv,
        'dataset flow validate --checks references',
      );
      // Verify --offline blocks every remote command with exit 69 CLI_OFFLINE_NETWORK_BLOCKED.
      // Note: TS's access-token verifier catches fetch throws in search/results/download-attachments;
      // verify Rust fails closed with exit 69 across every mode, and compare TS-vs-Rust directly
      // on dataset-read/validate commands.
      for (const offlineParityArgs of [
        [
          '--offline',
          'dataset',
          'process',
          'get',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--json',
        ],
        ['--offline', 'dataset', 'process', 'statistics', '--json'],
      ]) {
        const res = await assertB5JsonParity(
          offlineParityArgs,
          baseEnv,
          offlineParityArgs.join(' '),
        );
        assert.equal(res.error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');
      }
      for (const rsOfflineArgs of [
        ['--offline', 'dataset', 'process', 'search', '--query', 'steel', '--json'],
        [
          '--offline',
          'dataset',
          'process',
          'results',
          '--id',
          PROC_ELEC_ID,
          '--version',
          '01.00.000',
          '--json',
        ],
        [
          '--offline',
          'dataset',
          'source',
          'download-attachments',
          '--id',
          sid,
          '--version',
          '01.00.000',
          '--output',
          path.join(dir, 'att-off'),
          '--json',
        ],
        [
          '--offline',
          'dataset',
          'flow',
          'validate',
          '--input',
          flowIn,
          '--checks',
          'references',
          '--json',
        ],
      ]) {
        const rsOff = await runProcessAsync(rustBin, rsOfflineArgs, dir, baseEnv);
        assert.equal(rsOff.status, 69, rsOff.stdout);
        assert.equal(JSON.parse(rsOff.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');
      }
    } finally {
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS CLI on Track B6-A dataset writes, source upload-attachments, batch-apply, and admin embedding-run (loopback-mocked)',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const crypto = await import('node:crypto');
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b6a-'));
    const uid = '11111111-1111-4111-8111-111111111111';
    const clientId = '22222222-2222-4222-8222-222222222222';
    const flowId = '31111111-1111-4111-8111-111111111111';
    const flowId2 = '32222222-2222-4222-8222-222222222222';
    const srcId = '33333333-3333-4333-8333-333333333333';
    const batchId1 = '61111111-1111-4111-8111-111111111111';
    const batchId2 = '62222222-2222-4222-8222-222222222222';

    const mkJwt = (sub, cid) => {
      const h = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url');
      const p = Buffer.from(JSON.stringify({ sub, client_id: cid, exp: 4102444800 })).toString(
        'base64url',
      );
      return `${h}.${p}.sig123456`;
    };
    const accessToken = mkJwt(uid, clientId);

    // Per-runner stateful mock store keyed by header or reset between TS and Rust runs.
    let db = new Map();
    let storage = new Map();
    let writeMode = 'ok';
    let uploadFailName = null;
    let embeddingStatus = 200;
    let writeCalls = 0;

    const resetMock = (initialEntries = []) => {
      db = new Map();
      storage = new Map();
      writeMode = 'ok';
      uploadFailName = null;
      embeddingStatus = 200;
      writeCalls = 0;
      for (const row of initialEntries) {
        db.set(`${row.table}:${row.id}:${row.version}`, structuredClone(row));
      }
    };

    const server = http.createServer(async (req, res) => {
      const url = new URL(req.url, 'http://127.0.0.1');
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const rawBuf = Buffer.concat(chunks);
      const rawBody = rawBuf.toString('utf8');
      const sendJson = (status, body, extraHeaders = {}) => {
        res.writeHead(status, { 'content-type': 'application/json', ...extraHeaders });
        res.end(JSON.stringify(body));
      };

      if (url.pathname === '/auth/v1/user') {
        return sendJson(200, { id: uid, role: 'authenticated', email: 'alice@example.com' });
      }
      if (
        url.pathname === '/functions/v1/app_dataset_create' ||
        url.pathname === '/functions/v1/app_dataset_save_draft'
      ) {
        writeCalls += 1;
        const body = JSON.parse(rawBody);
        const table = body.table;
        const id = body.id;
        const rootDoc = body.jsonOrdered ? Object.values(body.jsonOrdered)[0] : null;
        const ver =
          body.version ??
          rootDoc?.administrativeInformation?.publicationAndOwnership?.['common:dataSetVersion'];
        if (writeMode === 'reject') {
          return sendJson(403, { code: 'FORBIDDEN', message: 'Denied by policy' });
        }
        if (writeMode === 'http500') {
          return sendJson(500, { message: 'backend exploded' });
        }
        const key = `${table}:${id}:${ver}`;
        const contentToStore =
          writeMode === 'mismatch' ? { ...body.jsonOrdered, _tampered: true } : body.jsonOrdered;
        db.set(key, {
          table,
          id,
          version: ver,
          user_id: uid,
          state_code: 0,
          modified_at: '2026-06-01T00:00:00.000Z',
          json: contentToStore,
        });
        return sendJson(200, { ok: true, id, version: ver });
      }
      if (url.pathname === '/functions/v1/app_dataset_delete') {
        writeCalls += 1;
        const body = JSON.parse(rawBody);
        const key = `${body.table}:${body.id}:${body.version}`;
        db.delete(key);
        return sendJson(200, { ok: true, id: body.id, version: body.version });
      }
      if (url.pathname === '/functions/v1/save_lifecycle_model_bundle') {
        writeCalls += 1;
        const body = JSON.parse(rawBody);
        const ver =
          body.version ??
          body.parent?.jsonOrdered?.lifeCycleModelDataSet?.administrativeInformation
            ?.publicationAndOwnership?.['common:dataSetVersion'];
        const key = `lifecyclemodels:${body.modelId}:${ver}`;
        db.set(key, {
          table: 'lifecyclemodels',
          id: body.modelId,
          version: ver,
          user_id: uid,
          state_code: 0,
          modified_at: '2026-06-01T00:00:00.000Z',
          json: body.parent.jsonOrdered,
          json_tg: body.parent.jsonTg,
        });
        return sendJson(200, { ok: true, modelId: body.modelId, version: ver });
      }
      if (url.pathname === '/functions/v1/embedding_ft') {
        const body = JSON.parse(rawBody);
        if (embeddingStatus !== 200) {
          return sendJson(embeddingStatus, { error: 'embedding_unavailable' });
        }
        return sendJson(200, { ok: true, accepted: body.jobs?.length ?? 0 });
      }
      if (url.pathname.startsWith('/storage/v1/object/sign/')) {
        const rel = url.pathname.slice('/storage/v1/object/sign/'.length);
        return sendJson(200, { signedURL: `/object/download/${rel}?token=abc` });
      }
      if (url.pathname.startsWith('/storage/v1/object/download/')) {
        const rel = url.pathname.slice('/storage/v1/object/download/'.length);
        const data = storage.get(rel);
        if (!data) return sendJson(404, { error: 'not_found' });
        res.writeHead(200, { 'content-type': 'application/octet-stream' });
        return res.end(data);
      }
      if (url.pathname.startsWith('/storage/v1/object/') && req.method === 'POST') {
        const rel = url.pathname.slice('/storage/v1/object/'.length);
        if (uploadFailName && rel.endsWith(uploadFailName)) {
          return sendJson(500, { error: 'upload_failed' });
        }
        storage.set(rel, rawBuf);
        return sendJson(200, { Key: rel });
      }
      if (url.pathname.startsWith('/rest/v1/')) {
        const table = url.pathname.slice('/rest/v1/'.length);
        const idEq = url.searchParams.get('id')?.replace(/^eq\./, '') ?? null;
        const verEq = url.searchParams.get('version')?.replace(/^eq\./, '') ?? null;
        const rows = [];
        for (const row of db.values()) {
          if (row.table !== table) continue;
          if (idEq && row.id !== idEq) continue;
          if (verEq && row.version !== verEq) continue;
          rows.push(row);
        }
        const total = rows.length;
        const range = total === 0 ? '*/0' : `0-${total - 1}/${total}`;
        return sendJson(200, rows, { 'content-range': range });
      }
      return sendJson(404, { error: 'unhandled', path: url.pathname });
    });

    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const { port } = server.address();
    const origin = `http://127.0.0.1:${port}`;

    try {
      const tidasBin = process.env.TIDAS_BIN || createMockTidasAnalysisBin(dir);
      const makeRunnerEnv = (tag) => {
        const home = path.join(dir, `home-${tag}`);
        mkdirSync(home, { recursive: true });
        return {
          HOME: home,
          USERPROFILE: home,
          XDG_STATE_HOME: path.join(home, '.local', 'state'),
          TIDAS_BIN: tidasBin,
          TIANGONG_LCA_API_BASE_URL: `${origin}/functions/v1`,
          TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'pk-b6a-test',
          TIANGONG_LCA_ACCESS_TOKEN: accessToken,
        };
      };

      const normalizeB6 = (obj, homeDir) => {
        const clone = JSON.parse(
          JSON.stringify(obj)
            .replaceAll(homeDir, '<home>')
            .replaceAll(homeDir.replaceAll('\\', '\\\\'), '<home>'),
        );
        if (clone.context?.observation?.time) clone.context.observation.time = '<ts>';
        if (clone.data?.journal) {
          clone.data.journal = clone.data.journal.replace(/[0-9a-f]{64}/g, '<hash>');
        }
        if (clone.data?.checkpointPath) {
          clone.data.checkpointPath = '<checkpoint>';
        }
        if (clone.data?.batch?.checkpointPath) {
          clone.data.batch.checkpointPath = '<checkpoint>';
        }
        if (clone.context?.effectiveInput?.checkpointPath) {
          clone.context.effectiveInput.checkpointPath = '<checkpoint>';
        }
        if (Array.isArray(clone.data?.attachments)) {
          for (const a of clone.data.attachments) {
            if (typeof a.storageKey === 'string') {
              a.storageKey = a.storageKey.replace(/[0-9a-f-]{36}/gi, '<uuid>');
            }
            if (typeof a.uri === 'string') {
              a.uri = a.uri.replace(/[0-9a-f-]{36}/gi, '<uuid>');
            }
          }
        }
        if (clone.data?.content?.sourceDataSet?.sourceInformation?.dataSetInformation) {
          const dsi = clone.data.content.sourceDataSet.sourceInformation.dataSetInformation;
          const refs = dsi.referenceToDigitalFile;
          if (Array.isArray(refs)) {
            for (const r of refs) {
              if (typeof r['@uri'] === 'string') {
                r['@uri'] = r['@uri'].replace(/[0-9a-f-]{36}/gi, '<uuid>');
              }
            }
          } else if (refs && typeof refs['@uri'] === 'string') {
            refs['@uri'] = refs['@uri'].replace(/[0-9a-f-]{36}/gi, '<uuid>');
          }
        }
        return clone;
      };

      const baseFlowFixture = businessFixture('flow');
      const fpRefObj =
        baseFlowFixture.flowDataSet.flowProperties.flowProperty.referenceToFlowPropertyDataSet;
      const fpFixture = businessFixture('flowproperty');
      fpFixture.flowPropertyDataSet.flowPropertiesInformation.dataSetInformation['common:UUID'] =
        fpRefObj['@refObjectId'];
      fpFixture.flowPropertyDataSet.administrativeInformation.publicationAndOwnership[
        'common:dataSetVersion'
      ] = fpRefObj['@version'];
      const ugFixture = businessFixture('unitgroup');
      const ugRefObj =
        fpFixture.flowPropertyDataSet.flowPropertiesInformation.quantitativeReference
          .referenceToReferenceUnitGroup;
      ugFixture.unitGroupDataSet.unitGroupInformation.dataSetInformation['common:UUID'] =
        ugRefObj['@refObjectId'];
      ugFixture.unitGroupDataSet.administrativeInformation.publicationAndOwnership[
        'common:dataSetVersion'
      ] = ugRefObj['@version'];

      const makeFlowDoc = (id, name, version = '01.00.000') => {
        const doc = structuredClone(baseFlowFixture);
        doc.flowDataSet.flowInformation.dataSetInformation['common:UUID'] = id;
        doc.flowDataSet.flowInformation.dataSetInformation.name.baseName = {
          '@xml:lang': 'en',
          '#text': name,
        };
        doc.flowDataSet.administrativeInformation.publicationAndOwnership['common:dataSetVersion'] =
          version;
        return doc;
      };
      const mkRefRow = (table, id, version = '00.00.001', json = {}) => ({
        table,
        id,
        version,
        user_id: uid,
        state_code: 100,
        modified_at: '2026-01-01T00:00:00.000Z',
        json,
      });
      const baseRefRows = [
        mkRefRow('sources', '22222222-2222-2222-2222-222222222222', '00.00.001', {
          sourceDataSet: {},
        }),
        mkRefRow('sources', '33333333-3333-3333-3333-333333333333', '00.00.001', {
          sourceDataSet: {},
        }),
        mkRefRow('sources', '22222222-2222-4222-8222-222222222222', '00.00.001', {
          sourceDataSet: {},
        }),
        mkRefRow('contacts', '44444444-4444-4444-4444-444444444444', '00.00.001', {
          contactDataSet: {},
        }),
        mkRefRow('contacts', '44444444-4444-4444-8444-444444444444', '00.00.001', {
          contactDataSet: {},
        }),
        mkRefRow('flowproperties', '55555555-5555-5555-5555-555555555555', '00.00.001', fpFixture),
        mkRefRow('processes', '66666666-6666-4666-8666-666666666666', '00.00.001', {
          processDataSet: {},
        }),
        mkRefRow('unitgroups', ugRefObj['@refObjectId'], ugRefObj['@version'], ugFixture),
      ];
      const flowDocV1 = makeFlowDoc(flowId, 'Copper wire');
      const flowDocV2 = makeFlowDoc(flowId, 'Copper wire updated');

      const tsEnv = makeRunnerEnv('ts');
      const rsEnv = makeRunnerEnv('rs');

      // 1. Admin help + dry-run + live + HTTP error + offline
      for (const args of [
        ['admin', '--help'],
        ['admin', 'embedding-run', '--help'],
        ['dataset', 'batch-apply', '--help'],
        ['dataset', 'batch-apply', '--help', '--json'],
      ]) {
        assertParity(args, dir, tsEnv);
      }
      const embIn = path.join(dir, 'emb.json');
      writeFileSync(embIn, JSON.stringify({ jobs: [{ id: 'j1' }, { id: 'j2' }] }));
      for (const extra of [['--dry-run', '--json'], ['--dry-run'], ['--json']]) {
        const tsRes = await runProcessAsync(
          process.execPath,
          [tsBin, 'admin', 'embedding-run', '--input', embIn, ...extra],
          dir,
          tsEnv,
        );
        const rsRes = await runProcessAsync(
          rustBin,
          ['admin', 'embedding-run', '--input', embIn, ...extra],
          dir,
          rsEnv,
        );
        assert.equal(rsRes.status, tsRes.status, `admin ${extra.join(' ')}: ${rsRes.stderr}`);
        assert.equal(rsRes.stdout, tsRes.stdout, `admin stdout ${extra.join(' ')}`);
        assert.equal(rsRes.stderr, tsRes.stderr, `admin stderr ${extra.join(' ')}`);
      }
      embeddingStatus = 500;
      const tsEmbErr = await runProcessAsync(
        process.execPath,
        [tsBin, 'admin', 'embedding-run', '--input', embIn, '--json'],
        dir,
        tsEnv,
      );
      const rsEmbErr = await runProcessAsync(
        rustBin,
        ['admin', 'embedding-run', '--input', embIn, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsEmbErr.status, tsEmbErr.status);
      assert.deepEqual(JSON.parse(rsEmbErr.stdout), JSON.parse(tsEmbErr.stdout));
      embeddingStatus = 200;
      const rsEmbOff = await runProcessAsync(
        rustBin,
        ['--offline', 'admin', 'embedding-run', '--input', embIn, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsEmbOff.status, 69);
      assert.equal(JSON.parse(rsEmbOff.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');

      // 2. dataset flow create: --dry-run, live create, idempotent replay, REQUEST_CONFLICT,
      //    SAVE_CONFLICT, save, delete, ServiceRejectedError, unknown no-replay + target lock
      const createReqPath = path.join(dir, 'create-flow.json');
      writeFileSync(
        createReqPath,
        JSON.stringify({
          id: flowId,
          version: '01.00.000',
          content: flowDocV1,
          requestId: 'req-flow-create-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      const runPaired = async (args, setupFn, label) => {
        if (setupFn) setupFn();
        const tsRes = await runProcessAsync(process.execPath, [tsBin, ...args], dir, tsEnv);
        const tsCalls = writeCalls;
        if (setupFn) setupFn();
        const rsRes = await runProcessAsync(rustBin, args, dir, rsEnv);
        const rsCalls = writeCalls;
        assert.equal(
          rsRes.status,
          tsRes.status,
          `${label} status mismatch:\nTS: ${tsRes.stdout}\n${tsRes.stderr}\nRS: ${rsRes.stdout}\n${rsRes.stderr}`,
        );
        assert.equal(rsCalls, tsCalls, `${label} remote writeCalls mismatch`);
        const tsObj = normalizeB6(JSON.parse(tsRes.stdout), tsEnv.HOME);
        const rsObj = normalizeB6(JSON.parse(rsRes.stdout), rsEnv.HOME);
        assert.deepEqual(rsObj, tsObj, `${label} JSON mismatch`);
        return { tsObj, rsObj, calls: rsCalls };
      };

      const dryRes = await runPaired(
        ['dataset', 'flow', 'create', '--input', createReqPath, '--dry-run', '--json'],
        () => resetMock(baseRefRows),
        'dataset flow create --dry-run',
      );
      assert.equal(dryRes.rsObj.outcome, 'preview_completed');
      const liveCreateRes = await runPaired(
        ['dataset', 'flow', 'create', '--input', createReqPath, '--json'],
        () => resetMock(baseRefRows),
        'dataset flow create live',
      );
      assert.equal(liveCreateRes.rsObj.outcome, 'dataset_written');
      assert.equal(liveCreateRes.calls, 1);
      // Idempotent replay: zero remote writes!
      const replayRes = await runPaired(
        ['dataset', 'flow', 'create', '--input', createReqPath, '--json'],
        () => {
          writeCalls = 0;
        },
        'dataset flow create idempotent replay',
      );
      assert.equal(replayRes.calls, 0);
      assert.equal(replayRes.rsObj.outcome, 'original_result_returned');

      // REQUEST_CONFLICT: same requestId, different content
      const conflictReqPath = path.join(dir, 'create-flow-conflict.json');
      writeFileSync(
        conflictReqPath,
        JSON.stringify({
          id: flowId,
          version: '01.00.000',
          content: flowDocV2,
          requestId: 'req-flow-create-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'create', '--input', conflictReqPath, '--json'],
        () => {
          writeCalls = 0;
        },
        'dataset flow create REQUEST_CONFLICT',
      );

      // save with wrong CAS -> SAVE_CONFLICT; save with matching CAS -> dataset_written; delete -> dataset_deleted
      const saveBadCasPath = path.join(dir, 'save-bad-cas.json');
      writeFileSync(
        saveBadCasPath,
        JSON.stringify({
          id: flowId,
          version: '01.00.000',
          content: flowDocV2,
          expectedContent: makeFlowDoc(flowId, 'Stale'),
          requestId: 'req-flow-save-bad',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'save', '--input', saveBadCasPath, '--json'],
        () =>
          resetMock([
            ...baseRefRows,
            {
              table: 'flows',
              id: flowId,
              version: '01.00.000',
              user_id: uid,
              state_code: 0,
              modified_at: '2026-06-01T00:00:00.000Z',
              json: flowDocV1,
            },
          ]),
        'dataset flow save SAVE_CONFLICT',
      );
      const saveOkPath = path.join(dir, 'save-ok.json');
      writeFileSync(
        saveOkPath,
        JSON.stringify({
          id: flowId,
          version: '01.00.000',
          content: flowDocV2,
          expectedContent: flowDocV1,
          requestId: 'req-flow-save-ok',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'save', '--input', saveOkPath, '--json'],
        () =>
          resetMock([
            ...baseRefRows,
            {
              table: 'flows',
              id: flowId,
              version: '01.00.000',
              user_id: uid,
              state_code: 0,
              modified_at: '2026-06-01T00:00:00.000Z',
              json: flowDocV1,
            },
          ]),
        'dataset flow save ok',
      );
      const deleteOkPath = path.join(dir, 'delete-ok.json');
      writeFileSync(
        deleteOkPath,
        JSON.stringify({
          id: flowId,
          version: '01.00.000',
          expectedContent: flowDocV2,
          requestId: 'req-flow-delete-ok',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'delete', '--input', deleteOkPath, '--json'],
        () =>
          resetMock([
            ...baseRefRows,
            {
              table: 'flows',
              id: flowId,
              version: '01.00.000',
              user_id: uid,
              state_code: 0,
              modified_at: '2026-06-01T00:00:00.000Z',
              json: flowDocV2,
            },
          ]),
        'dataset flow delete ok',
      );

      // ServiceRejectedError (403) persisted & returned without replay; HTTP 500 -> unknown + no-replay
      const rejReqPath = path.join(dir, 'create-rejected.json');
      writeFileSync(
        rejReqPath,
        JSON.stringify({
          id: flowId2,
          version: '01.00.000',
          content: makeFlowDoc(flowId2, 'Rejected flow'),
          requestId: 'req-flow-rejected',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'create', '--input', rejReqPath, '--json'],
        () => {
          resetMock(baseRefRows);
          writeMode = 'reject';
        },
        'dataset flow create service rejected',
      );
      const rejReplay = await runPaired(
        ['dataset', 'flow', 'create', '--input', rejReqPath, '--json'],
        () => {
          writeCalls = 0;
        },
        'dataset flow create rejected no-replay',
      );
      assert.equal(rejReplay.calls, 0);

      const unkReqPath = path.join(dir, 'create-unknown.json');
      writeFileSync(
        unkReqPath,
        JSON.stringify({
          id: flowId2,
          version: '02.00.000',
          content: (() => {
            const d = makeFlowDoc(flowId2, 'Unknown flow');
            d.flowDataSet.administrativeInformation.publicationAndOwnership[
              'common:dataSetVersion'
            ] = '02.00.000';
            return d;
          })(),
          requestId: 'req-flow-unknown-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'flow', 'create', '--input', unkReqPath, '--json'],
        () => {
          resetMock(baseRefRows);
          writeMode = 'http500';
        },
        'dataset flow create HTTP 500 -> unknown',
      );
      // Retrying same requestId or new requestId on same target MUST NOT replay
      const unkRetry = await runPaired(
        ['dataset', 'flow', 'create', '--input', unkReqPath, '--json'],
        () => {
          writeCalls = 0;
          writeMode = 'ok';
        },
        'dataset flow create unknown retry blocked',
      );
      assert.equal(unkRetry.calls, 0);
      assert.equal(unkRetry.rsObj.status, 'unknown');
      assert.equal(unkRetry.rsObj.data.recovery.replayAllowed, false);

      const unkNewReqPath = path.join(dir, 'create-unknown-newreq.json');
      const unkBody = JSON.parse(readFileSync(unkReqPath, 'utf8'));
      unkBody.requestId = 'req-flow-unknown-2';
      writeFileSync(unkNewReqPath, JSON.stringify(unkBody));
      const unkNewRes = await runPaired(
        ['dataset', 'flow', 'create', '--input', unkNewReqPath, '--json'],
        () => {
          writeCalls = 0;
          writeMode = 'ok';
        },
        'dataset flow create new requestId on unresolved target blocked',
      );
      assert.equal(unkNewRes.calls, 0);
      assert.equal(unkNewRes.rsObj.error.code, 'WRITE_OUTCOME_UNKNOWN');

      // Model create + save (preserving previousGraph submodels) + lciamethod read-only + model delete unsupported
      const modelDocV1 = businessFixture('model');
      const modelIdent = businessIdentity('model', modelDocV1);
      const modelDocV2 = businessEdit('model', modelDocV1, 'Model B6A updated');
      const modelCreatePath = path.join(dir, 'model-create.json');
      writeFileSync(
        modelCreatePath,
        JSON.stringify({
          id: modelIdent.id,
          version: modelIdent.version,
          content: modelDocV1,
          requestId: 'req-model-create-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      const modelCreateRes = await runPaired(
        ['dataset', 'model', 'create', '--input', modelCreatePath, '--json'],
        () => resetMock(baseRefRows),
        'dataset model create live',
      );
      assert.equal(modelCreateRes.rsObj.outcome, 'dataset_written');
      const modelSavePath = path.join(dir, 'model-save.json');
      writeFileSync(
        modelSavePath,
        JSON.stringify({
          id: modelIdent.id,
          version: modelIdent.version,
          content: modelDocV2,
          expectedContent: modelDocV1,
          requestId: 'req-model-save-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      const modelSaveRes = await runPaired(
        ['dataset', 'model', 'save', '--input', modelSavePath, '--json'],
        () =>
          resetMock([
            ...baseRefRows,
            {
              table: 'lifecyclemodels',
              id: modelIdent.id,
              version: modelIdent.version,
              user_id: uid,
              state_code: 0,
              modified_at: '2026-06-01T00:00:00.000Z',
              json: modelDocV1,
              json_tg: {
                submodels: [
                  {
                    id: '88888888-8888-4888-8888-888888888888',
                    version: '00.00.001',
                    type: 'primary',
                  },
                ],
              },
            },
          ]),
        'dataset model save live with previousGraph',
      );
      assert.equal(modelSaveRes.rsObj.outcome, 'dataset_written');
      assert.deepEqual(
        db.get(`lifecyclemodels:${modelIdent.id}:${modelIdent.version}`)?.json_tg?.submodels,
        [
          {
            id: '88888888-8888-4888-8888-888888888888',
            version: '00.00.001',
            type: 'primary',
          },
        ],
      );
      const modelDelPath = path.join(dir, 'model-del.json');
      writeFileSync(
        modelDelPath,
        JSON.stringify({
          id: modelIdent.id,
          version: modelIdent.version,
          expectedContent: modelDocV1,
          requestId: 'req-model-del-1',
          expectedActor: uid,
          expectedEnvironment: origin,
        }),
      );
      await runPaired(
        ['dataset', 'model', 'delete', '--input', modelDelPath, '--json'],
        () => resetMock(),
        'dataset model delete unsupported',
      );

      // 3. dataset source upload-attachments (--dry-run, live commit with SHA-256 readback, partial failure)
      const attFile1 = path.join(dir, 'report.pdf');
      const attFile2 = path.join(dir, 'appendix.pdf');
      const attBytes1 = Buffer.from('%PDF-1.4 sample report');
      const attBytes2 = Buffer.from('%PDF-1.4 appendix');
      writeFileSync(attFile1, attBytes1);
      writeFileSync(attFile2, attBytes2);
      const sha1 = crypto.createHash('sha256').update(attBytes1).digest('hex');
      const sha2 = crypto.createHash('sha256').update(attBytes2).digest('hex');
      const srcUploadReqPath = path.join(dir, 'upload-att.json');
      writeFileSync(
        srcUploadReqPath,
        JSON.stringify({
          content: {
            sourceDataSet: {
              sourceInformation: {
                dataSetInformation: {
                  'common:UUID': srcId,
                  'common:shortName': [{ '@xml:lang': 'en', '#text': 'Source Upload' }],
                  referenceToDigitalFile: [{ '@uri': 'report.pdf' }, { '@uri': 'appendix.pdf' }],
                },
              },
              administrativeInformation: {
                publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
              },
            },
          },
          bucket: 'external_docs',
          attachments: [
            { name: 'report.pdf', path: 'report.pdf', size: attBytes1.length, sha256: sha1 },
            { name: 'appendix.pdf', path: 'appendix.pdf', size: attBytes2.length, sha256: sha2 },
          ],
        }),
      );
      await runPaired(
        [
          'dataset',
          'source',
          'upload-attachments',
          '--input',
          srcUploadReqPath,
          '--dry-run',
          '--json',
        ],
        () => resetMock(),
        'dataset source upload-attachments --dry-run',
      );
      await runPaired(
        ['dataset', 'source', 'upload-attachments', '--input', srcUploadReqPath, '--json'],
        () => resetMock(),
        'dataset source upload-attachments commit',
      );
      await runPaired(
        ['dataset', 'source', 'upload-attachments', '--input', srcUploadReqPath, '--json'],
        () => {
          resetMock();
          uploadFailName = 'appendix.pdf';
        },
        'dataset source upload-attachments partial failure',
      );

      // 4. dataset batch-apply (--dry-run, live concurrent + same-resource serialization + checkpoint resume + unknown block)
      const bFlow1V1 = makeFlowDoc(batchId1, 'Batch Flow 1');
      const bFlow1V2 = makeFlowDoc(batchId1, 'Batch Flow 1 Saved');
      const bFlow2V1 = makeFlowDoc(batchId2, 'Batch Flow 2');
      const batchManifestPath = path.join(dir, 'batch-manifest.json');
      writeFileSync(
        batchManifestPath,
        JSON.stringify({
          operations: [
            {
              key: 'create-1',
              type: 'flow',
              operation: 'create',
              id: batchId1,
              version: '01.00.000',
              content: bFlow1V1,
              requestId: 'batch-req-1',
              expectedActor: uid,
              expectedEnvironment: origin,
            },
            {
              key: 'save-1',
              type: 'flow',
              operation: 'save',
              id: batchId1,
              version: '01.00.000',
              content: bFlow1V2,
              expectedJsonOrdered: bFlow1V1,
              requestId: 'batch-req-2',
              expectedActor: uid,
              expectedEnvironment: origin,
            },
            {
              key: 'create-2',
              type: 'flow',
              operation: 'create',
              id: batchId2,
              version: '01.00.000',
              content: bFlow2V1,
              requestId: 'batch-req-3',
              expectedActor: uid,
              expectedEnvironment: origin,
            },
          ],
        }),
      );
      const batchDryRes = await runPaired(
        ['dataset', 'batch-apply', '--manifest', batchManifestPath, '--dry-run', '--json'],
        () => resetMock(baseRefRows),
        'dataset batch-apply --dry-run',
      );
      assert.equal(batchDryRes.rsObj.outcome, 'batch_preview_completed');

      const tsCp = path.join(dir, 'cp-ts.json');
      const rsCp = path.join(dir, 'cp-rs.json');
      resetMock(baseRefRows);
      const tsBatch = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'batch-apply',
          '--manifest',
          batchManifestPath,
          '--concurrency',
          '2',
          '--checkpoint',
          tsCp,
          '--readback',
          '--json',
        ],
        dir,
        tsEnv,
      );
      const tsBatchCalls = writeCalls;
      resetMock(baseRefRows);
      const rsBatch = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'batch-apply',
          '--manifest',
          batchManifestPath,
          '--concurrency',
          '2',
          '--checkpoint',
          rsCp,
          '--readback',
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsBatch.status, tsBatch.status, rsBatch.stdout + rsBatch.stderr);
      assert.equal(rsBatch.status, 0, rsBatch.stdout + rsBatch.stderr);
      assert.equal(writeCalls, 3);
      assert.equal(tsBatchCalls, 3);
      assert.deepEqual(
        normalizeB6(JSON.parse(rsBatch.stdout), rsEnv.HOME),
        normalizeB6(JSON.parse(tsBatch.stdout), tsEnv.HOME),
      );
      // Resume skips all 3 succeeded ops with 0 remote writes!
      writeCalls = 0;
      const tsResume = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'batch-apply',
          '--manifest',
          batchManifestPath,
          '--checkpoint',
          tsCp,
          '--json',
        ],
        dir,
        tsEnv,
      );
      const tsResumeCalls = writeCalls;
      writeCalls = 0;
      const rsResume = await runProcessAsync(
        rustBin,
        ['dataset', 'batch-apply', '--manifest', batchManifestPath, '--checkpoint', rsCp, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(tsResumeCalls, 0);
      assert.equal(writeCalls, 0);
      assert.equal(rsResume.status, tsResume.status);
      assert.deepEqual(
        normalizeB6(JSON.parse(rsResume.stdout), rsEnv.HOME),
        normalizeB6(JSON.parse(tsResume.stdout), tsEnv.HOME),
      );

      // Batch unknown checkpoint blocks replay & subsequent same-resource operations
      const unkBatchManifest = path.join(dir, 'batch-unknown.json');
      const unkBatchFlow = makeFlowDoc('63333333-3333-4333-8333-333333333333', 'Unk Batch Flow');
      const unkBatchFlowV2 = makeFlowDoc(
        '63333333-3333-4333-8333-333333333333',
        'Unk Batch Flow 2',
      );
      writeFileSync(
        unkBatchManifest,
        JSON.stringify({
          operations: [
            {
              operationId: 'unk-op-1',
              type: 'flow',
              operation: 'create',
              id: '63333333-3333-4333-8333-333333333333',
              version: '01.00.000',
              content: unkBatchFlow,
            },
            {
              operationId: 'unk-op-2',
              type: 'flow',
              operation: 'save',
              id: '63333333-3333-4333-8333-333333333333',
              version: '01.00.000',
              content: unkBatchFlowV2,
              expectedJsonOrdered: unkBatchFlow,
            },
          ],
        }),
      );
      const tsUnkCp = path.join(dir, 'cp-unk-ts.jsonl');
      const rsUnkCp = path.join(dir, 'cp-unk-rs.jsonl');
      resetMock(baseRefRows);
      writeMode = 'http500';
      const tsUnkBatch1 = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'batch-apply',
          '--manifest',
          unkBatchManifest,
          '--checkpoint',
          tsUnkCp,
          '--json',
        ],
        dir,
        tsEnv,
      );
      resetMock(baseRefRows);
      writeMode = 'http500';
      const rsUnkBatch1 = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'batch-apply',
          '--manifest',
          unkBatchManifest,
          '--checkpoint',
          rsUnkCp,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsUnkBatch1.status, tsUnkBatch1.status);
      assert.deepEqual(
        normalizeB6(JSON.parse(rsUnkBatch1.stdout), rsEnv.HOME),
        normalizeB6(JSON.parse(tsUnkBatch1.stdout), tsEnv.HOME),
      );
      // Resume with writeMode='ok': MUST NOT replay unk-op-1 or unk-op-2 (0 remote writes!)
      writeCalls = 0;
      writeMode = 'ok';
      const tsUnkBatch2 = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'batch-apply',
          '--manifest',
          unkBatchManifest,
          '--checkpoint',
          tsUnkCp,
          '--json',
        ],
        dir,
        tsEnv,
      );
      const tsUnkCalls = writeCalls;
      writeCalls = 0;
      const rsUnkBatch2 = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'batch-apply',
          '--manifest',
          unkBatchManifest,
          '--checkpoint',
          rsUnkCp,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(tsUnkCalls, 0);
      assert.equal(writeCalls, 0);
      assert.equal(rsUnkBatch2.status, tsUnkBatch2.status);
      assert.deepEqual(
        normalizeB6(JSON.parse(rsUnkBatch2.stdout), rsEnv.HOME),
        normalizeB6(JSON.parse(tsUnkBatch2.stdout), tsEnv.HOME),
      );

      // 5. Identity admission on flow create (--require-identity-verdict) + process flow-name mismatch
      const idFlowId = '64444444-4444-4444-8444-444444444444';
      const idFlowDoc = makeFlowDoc(idFlowId, 'Identity Verified Flow');
      const candFlowId = '65555555-5555-4555-8555-555555555555';
      const candFlowDoc = makeFlowDoc(candFlowId, 'Other flow');
      const pfInPath = path.join(dir, 'id-pf-in.json');
      writeFileSync(
        pfInPath,
        JSON.stringify({
          target: idFlowDoc,
          expectedActor: uid,
          expectedEnvironment: origin,
          candidates: [
            {
              id: candFlowId,
              version: '01.00.000',
              stateCode: 100,
              summary: 'Other flow',
              content: candFlowDoc,
            },
          ],
          searchCoverage: {
            scope: 'combined',
            queries: ['Identity Verified Flow'],
            returned: 1,
            total: 1,
            truncated: false,
            candidateBudget: 10,
            sufficientForAdmission: true,
            unsearchedNote: 'Top 10 checked',
          },
          issuedAt: new Date(Date.now() - 30_000).toISOString(),
          freshnessWindowSeconds: 3600,
        }),
      );
      const pfOut = runProcess(
        rustBin,
        ['dataset', 'flow', 'identity-preflight', '--input', pfInPath, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(pfOut.status, 0, pfOut.stdout + pfOut.stderr);
      const preflight = JSON.parse(pfOut.stdout).data;
      const candDigest = preflight.candidates[0].contentDigest;
      const mkVerdict = (decision, extra = {}) => {
        const vIn = path.join(dir, `id-vd-${decision}.json`);
        writeFileSync(
          vIn,
          JSON.stringify({
            preflight,
            decision,
            reviewer: {
              kind: 'human',
              reviewerId: 'rev-b6a',
              reviewedAt: new Date(Date.now() - 5_000).toISOString(),
            },
            candidateDispositions: [
              {
                id: candFlowId,
                version: '01.00.000',
                disposition: decision,
                reason: 'Reviewed',
              },
            ],
            partialSearchAcknowledgment: 'Bounded search checked.',
            ...extra,
          }),
        );
        const vOut = runProcess(
          rustBin,
          ['dataset', 'flow', 'identity-verdict', '--input', vIn, '--json'],
          dir,
          rsEnv,
        );
        assert.equal(vOut.status, 0, vOut.stdout + vOut.stderr);
        return JSON.parse(vOut.stdout).data;
      };
      const distinctVerdict = mkVerdict('distinct');
      const reuseVerdict = mkVerdict('reuse', {
        reusedTarget: {
          id: candFlowId,
          version: '01.00.000',
          contentDigest: candDigest,
        },
      });
      const idCreateDistinct = path.join(dir, 'create-id-distinct.json');
      writeFileSync(
        idCreateDistinct,
        JSON.stringify({
          id: idFlowId,
          version: '01.00.000',
          content: idFlowDoc,
          requestId: 'req-id-distinct-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          identityPreflight: preflight,
          identityVerdict: distinctVerdict,
        }),
      );
      const idDistinctRes = await runPaired(
        [
          'dataset',
          'flow',
          'create',
          '--input',
          idCreateDistinct,
          '--require-identity-verdict',
          '--json',
        ],
        () => resetMock(baseRefRows),
        'dataset flow create --require-identity-verdict distinct',
      );
      assert.equal(idDistinctRes.rsObj.outcome, 'dataset_written');

      const idCreateReuse = path.join(dir, 'create-id-reuse.json');
      writeFileSync(
        idCreateReuse,
        JSON.stringify({
          id: idFlowId,
          version: '01.00.000',
          content: idFlowDoc,
          requestId: 'req-id-reuse-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          identityPreflight: preflight,
          identityVerdict: reuseVerdict,
        }),
      );
      const idReuseRes = await runPaired(
        [
          'dataset',
          'flow',
          'create',
          '--input',
          idCreateReuse,
          '--require-identity-verdict',
          '--json',
        ],
        () => resetMock(baseRefRows),
        'dataset flow create --require-identity-verdict reuse blocked',
      );
      assert.equal(idReuseRes.calls, 0);
      assert.equal(idReuseRes.rsObj.error.code, 'IDENTITY_VERDICT_REUSE_REQUIRED');

      // Verify --offline blocks write commands with exit 69 CLI_OFFLINE_NETWORK_BLOCKED
      for (const offArgs of [
        ['--offline', 'dataset', 'flow', 'create', '--input', createReqPath, '--json'],
        [
          '--offline',
          'dataset',
          'source',
          'upload-attachments',
          '--input',
          srcUploadReqPath,
          '--json',
        ],
        ['--offline', 'dataset', 'batch-apply', '--manifest', batchManifestPath, '--json'],
      ]) {
        const rsOff = await runProcessAsync(rustBin, offArgs, dir, rsEnv);
        assert.equal(rsOff.status, 69, offArgs.join(' ') + ': ' + rsOff.stdout);
        assert.equal(JSON.parse(rsOff.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');
      }
    } finally {
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS CLI on Track B6-B review and dataset maintenance commands (loopback-mocked)',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b6b-'));
    const uid = '11111111-1111-4111-8111-111111111111';
    const reviewId = '22222222-2222-4222-8222-222222222222';
    const flowId = '33333333-3333-4333-8333-333333333333';
    const procId = '44444444-4444-4444-8444-444444444444';
    const email = 'owner@example.com';
    const checksum = 'a'.repeat(64);
    const scopeDigest = 'b'.repeat(64);

    const mkFlowDoc = (id, ver, label) => ({
      flowDataSet: {
        flowInformation: {
          dataSetInformation: {
            'common:UUID': id,
            name: { baseName: { '@xml:lang': 'en', '#text': label } },
          },
          quantitativeReference: { referenceToReferenceFlowProperty: '0' },
        },
        flowProperties: {
          flowProperty: {
            '@dataSetInternalID': '0',
            referenceToFlowPropertyDataSet: {
              '@type': 'flow property data set',
              '@refObjectId': '93a60a56-a3c8-11da-a746-0800200b9a66',
              '@version': '01.00.000',
            },
            meanValue: '1',
          },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': ver },
        },
      },
    });
    const mkProcDoc = (id, ver, refFlowId) => ({
      processDataSet: {
        processInformation: { dataSetInformation: { 'common:UUID': id } },
        exchanges: refFlowId
          ? {
              exchange: [
                {
                  referenceToFlowDataSet: {
                    '@type': 'flow data set',
                    '@refObjectId': refFlowId,
                    '@version': '01.00.000',
                  },
                },
              ],
            }
          : {},
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': ver },
        },
      },
    });

    let db = new Map();
    let reviewState = 1;
    let submitMode = 'ok';
    let decideMode = 'ok';
    let recoverReviewId = null;
    let derivStatus = 'queued';
    let derivSnapSha = 'a'.repeat(64);
    let derivEmbAt = '2026-01-01T00:00:00.000Z';
    let activePlanMeta = { plan_sha256: '', operation_id: '' };

    const resetDb = (withProcFlowRef = true) => {
      db = new Map();
      db.set(`flows:${flowId}:01.00.000`, {
        table: 'flows',
        id: flowId,
        version: '01.00.000',
        user_id: uid,
        state_code: 0,
        modified_at: '2026-01-01T00:00:00.000Z',
        json: mkFlowDoc(flowId, '01.00.000', 'Old flow'),
        json_ordered: mkFlowDoc(flowId, '01.00.000', 'Old flow'),
        model_id: null,
        rule_verification: true,
      });
      db.set(`processes:${procId}:01.00.000`, {
        table: 'processes',
        id: procId,
        version: '01.00.000',
        user_id: uid,
        state_code: 0,
        modified_at: '2026-01-01T00:00:00.000Z',
        json: mkProcDoc(procId, '01.00.000', withProcFlowRef ? flowId : null),
        json_ordered: mkProcDoc(procId, '01.00.000', withProcFlowRef ? flowId : null),
        model_id: null,
        rule_verification: true,
      });
      reviewState = 1;
      submitMode = 'ok';
      decideMode = 'ok';
      recoverReviewId = null;
      derivStatus = 'queued';
      derivSnapSha = 'a'.repeat(64);
      derivEmbAt = '2026-01-01T00:00:00.000Z';
    };
    resetDb();

    const readBody = (req) =>
      new Promise((resolve) => {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
      });

    const server = http.createServer(async (req, res) => {
      const u = new URL(req.url, 'http://127.0.0.1');
      const raw = await readBody(req);
      const sendJson = (status, body, extra = {}) => {
        res.writeHead(status, { 'content-type': 'application/json', ...extra });
        res.end(JSON.stringify(body));
      };
      if (u.pathname === '/auth/v1/user') {
        return sendJson(200, { id: uid, email, role: 'authenticated' });
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_get_capabilities_v1') {
        return sendJson(200, {
          roles: ['review-member'],
          capabilities: { listReviewerQueue: true, submitDecision: false },
        });
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_get_member_workload_summary_v1') {
        return sendJson(200, [
          {
            user_id: uid,
            team_id: reviewId,
            role: 'review-member',
            display_name: email,
            pending_count: 2,
            reviewed_count: 3,
            created_at: '2026-01-01',
            modified_at: null,
            total_count: 1,
          },
        ]);
      }
      if (
        u.pathname === '/rest/v1/rpc/qry_review_get_admin_queue_items_strict_v1' ||
        u.pathname === '/rest/v1/rpc/qry_review_get_member_queue_items_strict_v1'
      ) {
        return sendJson(200, [{ id: reviewId, state_code: 1, total_count: 2 }]);
      }
      if (u.pathname === '/rest/v1/rpc/qry_root_review_reference_progress_v2') {
        return sendJson(
          200,
          [
            {
              reference_review_id: flowId,
              target_table: 'flows',
              data_id: flowId,
              data_version: '01.00.000',
              data_name: { en: 'Old flow' },
              submitted_revision_checksum: null,
              state_code: 1,
              reviewer_count: 2,
              completed_reviewer_count: 1,
              actor_comment_state_code: null,
              actor_comment_modified_at: null,
            },
          ],
          { 'content-range': '0-0/1' },
        );
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_get_items') {
        const body = raw ? JSON.parse(raw) : {};
        if (
          Array.isArray(body.p_review_ids) &&
          body.p_review_ids[0] === '99999999-9999-4999-8999-999999999999'
        ) {
          return sendJson(200, [], { 'content-range': '*/0' });
        }
        return sendJson(
          200,
          [
            {
              id: reviewId,
              data_id: procId,
              data_version: '01.00.000',
              target_table: 'processes',
              submitted_revision_checksum: checksum,
              state_code: reviewState,
              opinion_scope: 'admin',
              json: {
                data: { table: 'processes', id: procId, version: '01.00.000' },
                comment: { message: 'fix please' },
              },
            },
          ],
          { 'content-range': '0-0/1' },
        );
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_get_comment_items') {
        return sendJson(
          200,
          [
            {
              review_id: reviewId,
              reviewer_id: uid,
              state_code: 1,
              json: { b: 1, a: 2 },
              created_at: '2026-01-01T00:00:00Z',
              modified_at: '2026-01-01T00:00:00Z',
            },
          ],
          { 'content-range': '0-0/1' },
        );
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_submit_scope') {
        return sendJson(200, {
          ok: true,
          data: {
            submissionMode: 'root',
            scopeDigest,
            targets: [
              {
                table: 'processes',
                id: procId,
                version: '01.00.000',
                is_root: true,
                previous_state_code: 0,
                proposed_state_code: 20,
                owner_match: true,
              },
            ],
          },
        });
      }
      if (u.pathname === '/rest/v1/rpc/qry_review_submit_receipt') {
        return sendJson(200, recoverReviewId);
      }
      if (u.pathname === '/functions/v1/app_dataset_submit_review') {
        if (submitMode === '500') {
          return sendJson(500, { ok: false, code: 'INTERNAL' });
        }
        return sendJson(200, {
          ok: true,
          data: { reviewId, submissionMode: 'root', affectedDatasets: [] },
        });
      }
      if (u.pathname === '/functions/v1/app_review_save_comment_draft') {
        return sendJson(200, { ok: true });
      }
      if (u.pathname === '/functions/v1/app_review_batch_decision') {
        if (decideMode === 'oauth_deny') {
          return sendJson(403, {
            code: '42501',
            message: 'OAuth client is not authorized for this API route',
            details: 'secret-detail',
          });
        }
        return sendJson(200, { ok: true, results: [{ reviewId, ok: true }] });
      }
      if (u.pathname === '/functions/v1/app_dataset_delete') {
        const b = JSON.parse(raw);
        db.delete(`${b.table}:${b.id}:${b.version}`);
        return sendJson(200, { ok: true });
      }
      if (u.pathname === '/rest/v1/rpc/cmd_dataset_save_draft') {
        const b = JSON.parse(raw);
        const row = db.get(`${b.p_table}:${b.p_id}:${b.p_version}`);
        if (row) {
          row.json_ordered = b.p_json_ordered;
          row.json = b.p_json_ordered;
        }
        return sendJson(200, { ok: true });
      }
      if (u.pathname === '/rest/v1/rpc/cmd_dataset_delete') {
        const b = JSON.parse(raw);
        db.delete(`${b.p_table}:${b.p_id}:${b.p_version}`);
        return sendJson(200, { ok: true, audit_id: '42' });
      }
      if (u.pathname === '/rest/v1/rpc/cmd_dataset_derivative_rebuild_snapshot') {
        const pSha = 'c'.repeat(64);
        return sendJson(200, {
          ok: true,
          command: 'cmd_dataset_derivative_rebuild_snapshot',
          schema_version: 'dataset-derivative-snapshot.v1',
          table: 'processes',
          id: procId,
          version: '01.00.000',
          user_id: uid,
          state_code: 0,
          modified_at: '2026-01-01T00:00:00.000Z',
          json_sha256: pSha,
          json_ordered_sha256: pSha,
          extracted_md_sha256: 'd'.repeat(64),
          embedding_ft_sha256: 'e'.repeat(64),
          embedding_ft_at: derivEmbAt,
          snapshot_sha256: derivSnapSha,
        });
      }
      if (u.pathname === '/rest/v1/rpc/cmd_dataset_derivative_rebuild_plan_guarded') {
        const b = JSON.parse(raw);
        activePlanMeta = {
          plan_sha256: b.p_plan.plan_sha256,
          operation_id: b.p_plan.operation_id,
        };
        return sendJson(200, {
          ok: true,
          command: 'cmd_dataset_derivative_rebuild_plan_guarded',
          schema_version: 'dataset-derivative-rebuild-plan.v1',
          plan_sha256: b.p_plan.plan_sha256,
          operation_id: b.p_plan.operation_id,
          target_visibility: 'owner_draft',
          plan_request_sha256: '1'.repeat(64),
          idempotent_replay: false,
          action_count: 1,
          accepted_count: 1,
          summary_audit_id: '10',
          request_id: 'req-deriv-1',
          status: 'queued',
          action_request_sha256: '2'.repeat(64),
          database_audit_id: '11',
        });
      }
      if (u.pathname === '/rest/v1/rpc/cmd_dataset_derivative_rebuild_read') {
        const done = derivStatus === 'completed';
        return sendJson(200, {
          ok: true,
          command: 'cmd_dataset_derivative_rebuild_read',
          schema_version: 'dataset-derivative-rebuild-status.v1',
          request_id: 'req-deriv-1',
          plan_sha256: activePlanMeta.plan_sha256,
          operation_id: activePlanMeta.operation_id,
          action_id: 'rebuild-p1',
          table: 'processes',
          id: procId,
          version: '01.00.000',
          status: derivStatus,
          phase: done ? 'done' : 'queued',
          fence_active: !done,
          plan_request_sha256: '1'.repeat(64),
          action_request_sha256: '2'.repeat(64),
          database_audit_id: '11',
          summary_audit_id: '10',
          completed_snapshot_sha256: done ? derivSnapSha : null,
          completed_at: done ? '2026-01-02T00:00:00.000Z' : null,
          error: null,
        });
      }
      if (req.method === 'GET' && u.pathname.startsWith('/rest/v1/')) {
        const table = u.pathname.slice('/rest/v1/'.length);
        const idEq = u.searchParams.get('id')?.replace(/^eq\./u, '') ?? null;
        const verEq = u.searchParams.get('version')?.replace(/^eq\./u, '') ?? null;
        const rows = [...db.values()]
          .filter((r) => r.table === table)
          .filter((r) => !idEq || r.id === idEq)
          .filter((r) => !verEq || r.version === verEq)
          .sort((a, b) => `${a.id}\0${a.version}`.localeCompare(`${b.id}\0${b.version}`));
        const range = rows.length === 0 ? '*/0' : `0-${rows.length - 1}/${rows.length}`;
        return sendJson(200, rows, { 'content-range': range });
      }
      return sendJson(404, { code: 'NOT_FOUND' });
    });

    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    const origin = `http://127.0.0.1:${port}`;
    const tsHome = path.join(dir, 'home-ts');
    const rsHome = path.join(dir, 'home-rs');
    mkdirSync(tsHome, { recursive: true });
    mkdirSync(rsHome, { recursive: true });
    const tidasBin = process.env.TIDAS_BIN || createMockTidasAnalysisBin(dir);
    const baseEnv = {
      TIDAS_BIN: tidasBin,
      TIANGONG_LCA_API_BASE_URL: origin,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb_publishable_test',
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'tok-test',
    };
    const tsEnv = {
      ...baseEnv,
      HOME: tsHome,
      USERPROFILE: tsHome,
      XDG_STATE_HOME: path.join(tsHome, '.local', 'state'),
    };
    const rsEnv = {
      ...baseEnv,
      HOME: rsHome,
      USERPROFILE: rsHome,
      XDG_STATE_HOME: path.join(rsHome, '.local', 'state'),
    };

    const scrubReview = (v) => {
      const c = structuredClone(v);
      if (c?.context?.observation?.time) c.context.observation.time = '<TIME>';
      if (c?.data?.recovery?.journal) c.data.recovery.journal = '<JOURNAL>';
      return c;
    };

    const runReviewPair = async (args, setupFn, label) => {
      setupFn?.();
      const tsRes = await runProcessAsync(process.execPath, [tsBin, ...args], dir, tsEnv);
      setupFn?.();
      const rsRes = await runProcessAsync(rustBin, args, dir, rsEnv);
      assert.equal(
        rsRes.status,
        tsRes.status,
        `${label} exit: ts=${tsRes.stdout} rs=${rsRes.stdout}`,
      );
      if (args.includes('--json')) {
        const tsObj = scrubReview(JSON.parse(tsRes.stdout));
        const rsObj = scrubReview(JSON.parse(rsRes.stdout));
        assert.deepEqual(rsObj, tsObj, `${label} JSON mismatch`);
        return { tsObj, rsObj };
      }
      assert.equal(rsRes.stdout, tsRes.stdout, `${label} stdout mismatch`);
      return { tsRes, rsRes };
    };

    try {
      // 1. Help & withdraw parity (byte-for-byte!)
      for (const hArgs of [
        ['review', '--help'],
        ['review', '--help', '--json'],
        ['review', 'draft', '--help', '--json'],
        ['review', 'draft', 'save', '--help', '--json'],
        ['review', 'list', '--help', '--json'],
        ['review', 'opinions', '--help', '--json'],
        ['review', 'workload', '--help', '--json'],
        ['review', 'withdraw', '--json'],
        ['dataset', 'maintenance', '--help'],
        ['dataset', 'maintenance', 'plan', '--help'],
        ['dataset', 'maintenance', 'apply', '--help'],
        ['dataset', 'maintenance', 'verify', '--help'],
        ['dataset', 'maintenance', 'clear-account', '--help'],
      ]) {
        await runReviewPair(hArgs, null, hArgs.join(' '));
      }

      // 2. Review reads parity
      await runReviewPair(
        ['review', 'capabilities', '--json'],
        () => resetDb(),
        'review capabilities',
      );
      await runReviewPair(
        ['review', 'workload', '--role', 'review-member', '--limit', '20', '--json'],
        () => resetDb(),
        'review workload',
      );
      const q1 = await runReviewPair(
        [
          'review',
          'list',
          '--role',
          'review-admin',
          '--queue',
          'unassigned',
          '--limit',
          '1',
          '--json',
        ],
        () => resetDb(),
        'review list queue',
      );
      await runReviewPair(
        [
          'review',
          'list',
          '--role',
          'review-admin',
          '--queue',
          'unassigned',
          '--limit',
          '1',
          '--cursor',
          q1.tsObj.completeness.nextCursor,
          '--json',
        ],
        () => resetDb(),
        'review list cursor',
      );
      await runReviewPair(
        [
          'review',
          'list',
          '--role',
          'submitter',
          '--type',
          'process',
          '--data-id',
          procId,
          '--data-version',
          '01.00.000',
          '--json',
        ],
        () => resetDb(),
        'review list target',
      );
      await runReviewPair(
        ['review', 'get', '--id', reviewId, '--json'],
        () => resetDb(),
        'review get',
      );
      await runReviewPair(
        ['review', 'get', '--id', '99999999-9999-4999-8999-999999999999', '--json'],
        () => resetDb(),
        'review get not found',
      );
      await runReviewPair(
        ['review', 'opinions', '--id', reviewId, '--json'],
        () => resetDb(),
        'review opinions',
      );
      await runReviewPair(
        ['review', 'package', '--id', reviewId, '--json'],
        () => resetDb(),
        'review package',
      );
      await runReviewPair(
        ['review', 'materials', '--id', reviewId, '--json'],
        () => resetDb(),
        'review materials',
      );

      // 3. Review writes parity: submit (dry-run, drift, live, replay, unknown + receipt recovery), resubmit, draft save, comment, decide (ok + OAuth route denial)
      const subFile = path.join(dir, 'rev-sub.json');
      writeFileSync(
        subFile,
        JSON.stringify({
          requestId: 'req-rev-sub-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          targets: [{ type: 'process', id: procId, version: '01.00.000' }],
          expectedScopeDigest: scopeDigest,
        }),
      );
      await runReviewPair(
        ['review', 'submit', '--input', subFile, '--dry-run', '--json'],
        () => resetDb(),
        'review submit dry-run',
      );
      await runReviewPair(
        ['review', 'submit', '--input', subFile, '--json'],
        () => resetDb(),
        'review submit live',
      );
      await runReviewPair(
        ['review', 'submit', '--input', subFile, '--json'],
        () => resetDb(),
        'review submit replay',
      );

      const subUnkFile = path.join(dir, 'rev-sub-unk.json');
      writeFileSync(
        subUnkFile,
        JSON.stringify({
          requestId: 'req-rev-sub-unk',
          expectedActor: uid,
          expectedEnvironment: origin,
          targets: [{ type: 'process', id: procId, version: '01.00.000' }],
        }),
      );
      await runReviewPair(
        ['review', 'submit', '--input', subUnkFile, '--json'],
        () => {
          resetDb();
          submitMode = '500';
        },
        'review submit unknown',
      );
      await runReviewPair(
        ['review', 'submit', '--input', subUnkFile, '--json'],
        () => {
          resetDb();
          recoverReviewId = reviewId;
        },
        'review submit recover',
      );

      const resubFile = path.join(dir, 'rev-resub.json');
      writeFileSync(
        resubFile,
        JSON.stringify({
          requestId: 'req-rev-resub-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          reviewId,
          expectedState: -1,
          changeSummary: 'updated process',
          targets: [{ type: 'process', id: procId, version: '01.00.000' }],
        }),
      );
      await runReviewPair(
        ['review', 'resubmit', '--input', resubFile, '--dry-run', '--json'],
        () => {
          resetDb();
          reviewState = -1;
        },
        'review resubmit dry-run',
      );

      const draftFile = path.join(dir, 'rev-draft.json');
      writeFileSync(
        draftFile,
        JSON.stringify({
          requestId: 'req-rev-draft-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          reviewId,
          expectedState: 1,
          expectedCommentState: 0,
          expectedRevisionChecksum: checksum,
          json: {
            modellingAndValidation: {
              validation: {
                review: [
                  {
                    '@type': 'Independent external review',
                    'common:scope': {
                      '@name': 'Documentation',
                      'common:method': { '@name': 'Documentation' },
                    },
                    'common:reviewDetails': { '@xml:lang': 'en', '#text': 'Checked' },
                    'common:referenceToNameOfReviewerAndInstitution': {
                      '@type': 'contact data set',
                      '@refObjectId': reviewId,
                      '@version': '01.00.000',
                      '@uri': `../contacts/${reviewId}.xml`,
                      'common:shortDescription': { '@xml:lang': 'en', '#text': 'Reviewer' },
                    },
                  },
                ],
              },
            },
          },
        }),
      );
      await runReviewPair(
        ['review', 'draft', 'save', '--input', draftFile, '--dry-run', '--json'],
        () => resetDb(),
        'review draft save dry-run',
      );
      await runReviewPair(
        ['review', 'draft', 'save', '--input', draftFile, '--json'],
        () => resetDb(),
        'review draft save live',
      );

      const decideFile = path.join(dir, 'rev-decide.json');
      writeFileSync(
        decideFile,
        JSON.stringify({
          requestId: 'req-rev-dec-1',
          expectedActor: uid,
          expectedEnvironment: origin,
          reviewId,
          expectedState: 1,
          decision: 'approve',
        }),
      );
      await runReviewPair(
        ['review', 'decide', '--input', decideFile, '--json'],
        () => {
          resetDb();
          decideMode = 'oauth_deny';
        },
        'review decide oauth deny',
      );
      const decideOkFile = path.join(dir, 'rev-decide-ok.json');
      writeFileSync(
        decideOkFile,
        JSON.stringify({
          requestId: 'req-rev-dec-2',
          expectedActor: uid,
          expectedEnvironment: origin,
          reviewId,
          expectedState: 1,
          decision: 'reject',
          reason: 'incomplete docs',
        }),
      );
      await runReviewPair(
        ['review', 'decide', '--input', decideOkFile, '--json'],
        () => resetDb(),
        'review decide ok',
      );

      // 4. Dataset maintenance parity: plan -> apply -> verify (repair-references), parallel flow delete, rebuild-derivatives, clear-account
      const desiredProcPath = path.join(dir, 'desired-proc.json');
      writeFileSync(desiredProcPath, JSON.stringify(mkProcDoc(procId, '01.00.000', null)));
      const repairScopePath = path.join(dir, 'repair-scope.json');
      writeFileSync(
        repairScopePath,
        JSON.stringify({
          schema_version: 1,
          task_id: 'task-repair-1',
          operation: 'repair-references',
          account: { user_id: uid, email },
          actions: [
            {
              action_id: 'save-p1',
              action: 'save_draft',
              table: 'processes',
              id: procId,
              version: '01.00.000',
              expected_user_id: uid,
              expected_state_code: 0,
              reason_code: 'UNLINK',
              reason: 'unlink deleted flow',
              evidence: [],
              desired_payload_path: 'desired-proc.json',
            },
            {
              action_id: 'del-f1',
              action: 'delete',
              table: 'flows',
              id: flowId,
              version: '01.00.000',
              expected_user_id: uid,
              expected_state_code: 0,
              reason_code: 'DELETE_FLOW',
              reason: 'delete unused flow',
              evidence: [],
            },
          ],
        }),
      );
      const tsRepairDir = path.join(dir, 'maint-repair-ts');
      const rsRepairDir = path.join(dir, 'maint-repair-rs');
      resetDb(true);
      const tsPlanRes = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'maintenance',
          'plan',
          '--scope',
          repairScopePath,
          '--operation',
          'repair-references',
          '--out-dir',
          tsRepairDir,
          '--json',
        ],
        dir,
        tsEnv,
      );
      resetDb(true);
      const rsPlanRes = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'plan',
          '--scope',
          repairScopePath,
          '--operation',
          'repair-references',
          '--out-dir',
          rsRepairDir,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(tsPlanRes.status, 0, tsPlanRes.stderr);
      assert.equal(rsPlanRes.status, 0, rsPlanRes.stderr);
      const tsPlan = JSON.parse(tsPlanRes.stdout);
      const rsPlan = JSON.parse(rsPlanRes.stdout);
      assert.equal(rsPlan.status, tsPlan.status);
      assert.equal(rsPlan.scope_sha256, tsPlan.scope_sha256);
      assert.equal(rsPlan.visible_snapshot_sha256, tsPlan.visible_snapshot_sha256);
      assert.equal(rsPlan.projected_reference_sha256, tsPlan.projected_reference_sha256);
      assert.deepEqual(rsPlan.summary, tsPlan.summary);

      // Apply + verify for both TS and Rust
      resetDb(true);
      const tsApplyRes = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'maintenance',
          'apply',
          '--plan',
          path.join(tsRepairDir, 'maintenance-plan.json'),
          '--commit',
          '--approve-plan',
          tsPlan.plan_sha256,
          '--confirm',
          email,
          '--json',
        ],
        dir,
        tsEnv,
      );
      const tsVerifyRes = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'maintenance',
          'verify',
          '--plan',
          path.join(tsRepairDir, 'maintenance-plan.json'),
          '--json',
        ],
        dir,
        tsEnv,
      );
      resetDb(true);
      const rsApplyRes = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'apply',
          '--plan',
          path.join(rsRepairDir, 'maintenance-plan.json'),
          '--commit',
          '--approve-plan',
          rsPlan.plan_sha256,
          '--confirm',
          email,
          '--json',
        ],
        dir,
        rsEnv,
      );
      const rsVerifyRes = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'verify',
          '--plan',
          path.join(rsRepairDir, 'maintenance-plan.json'),
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsApplyRes.status, tsApplyRes.status);
      assert.equal(JSON.parse(rsApplyRes.stdout).status, 'completed');
      assert.equal(rsVerifyRes.status, tsVerifyRes.status);
      assert.equal(JSON.parse(rsVerifyRes.stdout).status, 'passed');

      // Parallel flow delete parity
      const delScopePath = path.join(dir, 'del-scope.json');
      writeFileSync(
        delScopePath,
        JSON.stringify({
          schema_version: 1,
          task_id: 'task-par-del',
          operation: 'delete',
          account: { user_id: uid, email },
          actions: [
            {
              action_id: 'del-f1',
              action: 'delete',
              table: 'flows',
              id: flowId,
              version: '01.00.000',
              expected_user_id: uid,
              expected_state_code: 0,
              reason_code: 'DEL',
              reason: 'del',
              evidence: [],
            },
          ],
        }),
      );
      const rsParDir = path.join(dir, 'maint-par-rs');
      resetDb(false);
      const rsParPlan = JSON.parse(
        (
          await runProcessAsync(
            rustBin,
            [
              'dataset',
              'maintenance',
              'plan',
              '--scope',
              delScopePath,
              '--operation',
              'delete',
              '--out-dir',
              rsParDir,
              '--json',
            ],
            dir,
            rsEnv,
          )
        ).stdout,
      );
      const rsParApply = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'apply',
          '--plan',
          path.join(rsParDir, 'maintenance-plan.json'),
          '--commit',
          '--approve-plan',
          rsParPlan.plan_sha256,
          '--confirm',
          email,
          '--max-parallel',
          '2',
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsParApply.status, 0, rsParApply.stderr);
      assert.equal(JSON.parse(rsParApply.stdout).status, 'completed');

      // rebuild-derivatives parity
      const derivScopePath = path.join(dir, 'deriv-scope.json');
      writeFileSync(
        derivScopePath,
        JSON.stringify({
          schema_version: 1,
          task_id: 'task-deriv-1',
          operation: 'rebuild-derivatives',
          target_mode: 'owner_draft',
          account: { user_id: uid, email },
          actions: [
            {
              action_id: 'rebuild-p1',
              action: 'rebuild_derivatives',
              table: 'processes',
              id: procId,
              version: '01.00.000',
              expected_user_id: uid,
              expected_state_code: 0,
              reason_code: 'REB',
              reason: 'rebuild',
              evidence: [],
              components: ['extracted_md', 'embedding_ft'],
            },
          ],
        }),
      );
      const rsDerivDir = path.join(dir, 'maint-deriv-rs');
      resetDb(true);
      const rsDerivPlan = JSON.parse(
        (
          await runProcessAsync(
            rustBin,
            [
              'dataset',
              'maintenance',
              'plan',
              '--scope',
              derivScopePath,
              '--operation',
              'rebuild-derivatives',
              '--out-dir',
              rsDerivDir,
              '--json',
            ],
            dir,
            rsEnv,
          )
        ).stdout,
      );
      const rsDerivApply = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'apply',
          '--plan',
          path.join(rsDerivDir, 'maintenance-plan.json'),
          '--commit',
          '--approve-plan',
          rsDerivPlan.plan_sha256,
          '--confirm',
          email,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsDerivApply.status, 0, rsDerivApply.stderr);
      assert.equal(JSON.parse(rsDerivApply.stdout).status, 'accepted');
      const rsDerivPending = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'verify',
          '--plan',
          path.join(rsDerivDir, 'maintenance-plan.json'),
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsDerivPending.status, 1);
      assert.equal(JSON.parse(rsDerivPending.stdout).status, 'pending');
      derivStatus = 'completed';
      derivSnapSha = 'f'.repeat(64);
      derivEmbAt = '2026-01-02T00:00:00.000Z';
      const rsDerivPassed = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'verify',
          '--plan',
          path.join(rsDerivDir, 'maintenance-plan.json'),
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsDerivPassed.status, 0, rsDerivPassed.stdout);
      assert.equal(JSON.parse(rsDerivPassed.stdout).status, 'passed');

      // clear-account dry-run + commit parity
      resetDb(true);
      const tsClearDir = path.join(dir, 'clear-ts');
      const rsClearDir = path.join(dir, 'clear-rs');
      const tsClear = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'maintenance',
          'clear-account',
          '--state-code',
          '0',
          '--out-dir',
          tsClearDir,
          '--commit',
          '--confirm',
          email,
          '--json',
        ],
        dir,
        tsEnv,
      );
      resetDb(true);
      const rsClear = await runProcessAsync(
        rustBin,
        [
          'dataset',
          'maintenance',
          'clear-account',
          '--state-code',
          '0',
          '--out-dir',
          rsClearDir,
          '--commit',
          '--confirm',
          email,
          '--json',
        ],
        dir,
        rsEnv,
      );
      assert.equal(rsClear.status, tsClear.status);
      assert.deepEqual(JSON.parse(rsClear.stdout).summary, JSON.parse(tsClear.stdout).summary);
      assert.equal(JSON.parse(rsClear.stdout).status, 'cleared_account');

      // Offline exit 69 checks
      for (const offArgs of [
        ['--offline', 'review', 'capabilities', '--json'],
        ['--offline', 'dataset', 'maintenance', 'clear-account', '--json'],
      ]) {
        const rsOff = await runProcessAsync(rustBin, offArgs, dir, rsEnv);
        assert.equal(rsOff.status, 69, offArgs.join(' ') + ': ' + rsOff.stdout + rsOff.stderr);
      }
    } finally {
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Track B6.1 release, report render, and pcr match TypeScript CLI over loopback and offline fixtures',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b61-')));
    const uid = '11111111-1111-4111-8111-111111111111';
    const runId = '22222222-2222-4222-8222-222222222222';
    const pkgId = '33333333-3333-4333-8333-333333333333';
    const artId = '44444444-4444-4444-8444-444444444444';
    const downloadBytes = Buffer.from('track-b61-signed-artifact-payload');
    const downloadSha = createHash('sha256').update(downloadBytes).digest('hex');
    const receivedPuts = [];

    const server = http.createServer(async (req, res) => {
      const u = new URL(req.url ?? '/', 'http://127.0.0.1');
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const rawBuf = Buffer.concat(chunks);
      const sendJson = (status, obj) => {
        res.writeHead(status, { 'content-type': 'application/json' });
        res.end(JSON.stringify(obj));
      };
      if (u.pathname === '/auth/v1/user') {
        return sendJson(200, { id: uid, role: 'authenticated', email: 'mgr@example.com' });
      }
      if (req.method === 'PUT' && u.pathname.startsWith('/storage/v1/object/upload/sign/')) {
        receivedPuts.push({
          path: u.pathname,
          token: u.searchParams.get('token'),
          len: rawBuf.length,
        });
        return sendJson(200, { Key: u.pathname });
      }
      if (req.method === 'GET' && u.pathname.startsWith('/signed-download/')) {
        res.writeHead(200, {
          'content-type': 'application/octet-stream',
          'content-length': String(downloadBytes.length),
        });
        res.end(downloadBytes);
        return;
      }
      if (req.method === 'POST' && u.pathname === '/functions/v1/app_lca_release_commands') {
        const body = JSON.parse(rawBuf.toString('utf8'));
        const origin = `http://${req.headers.host}`;
        if (body.action === 'create_artifact_uploads') {
          const signed = body.artifacts.map((a) => ({
            ...a,
            storageBucket: 'lca_results',
            objectKey: `lca-releases/${a.profileId}/${a.format}.zip`,
            token: 'tok-upload-secret',
          }));
          return sendJson(200, { ok: true, data: signed });
        }
        if (body.action === 'get_calculation_bundle') {
          return sendJson(200, {
            ok: true,
            data: {
              packageId: pkgId,
              calculationBundle: {
                calculationId: 'calc-b61',
                bundleContentHash: 'c'.repeat(64),
                manifest: { scope: { processCount: 7 } },
                artifacts: [
                  {
                    path: 'chunks/lci-00000.jsonl.gz',
                    sha256: downloadSha,
                    byteSize: downloadBytes.length,
                    mediaType: 'application/gzip',
                    signedDownloadUrl: `${origin}/signed-download/chunk.gz?sig=1`,
                  },
                ],
              },
            },
          });
        }
        if (body.action === 'create_artifact_download') {
          return sendJson(200, {
            ok: true,
            data: {
              artifactId: artId,
              sha256: downloadSha,
              byteSize: downloadBytes.length,
              mediaType: 'application/zip',
              signedDownloadUrl: `${origin}/signed-download/art.zip?sig=1`,
            },
          });
        }
        return sendJson(200, {
          ok: true,
          data: {
            releaseRunId: runId,
            releaseVersion: '2026.01.0',
            status: 'ready',
            echoAction: body.action,
            hasCredFp: typeof body.credentialFingerprint === 'string',
          },
        });
      }
      return sendJson(404, { code: 'NOT_FOUND' });
    });

    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    const origin = `http://127.0.0.1:${port}`;
    const env = {
      TIANGONG_LCA_API_BASE_URL: origin,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb_publishable_test',
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'tok-release-test',
    };

    try {
      // --- 1. release parity ---
      for (const hArgs of [['release'], ['release', '--help'], ['release', 'prepare', '--help']]) {
        const tsH = await runProcessAsync(process.execPath, [tsBin, ...hArgs], dir, env);
        const rsH = await runProcessAsync(rustBin, hArgs, dir, env);
        assert.equal(rsH.status, tsH.status);
        assert.equal(rsH.stdout, tsH.stdout, `help mismatch: ${hArgs.join(' ')}`);
      }

      const relInput = path.join(dir, 'rel-input.json');
      writeFileSync(
        relInput,
        JSON.stringify({ releaseRunId: runId, credentialFingerprint: 'must-be-stripped' }),
      );
      for (const dryArgs of [
        ['release', 'prepare', '--input', relInput, '--dry-run', '--json'],
        ['release', 'publish', '--input', relInput, '--dry-run', '--json'],
        ['release', 'status', '--release-run-id', runId, '--dry-run', '--json'],
        ['release', 'current', '--dry-run'],
      ]) {
        const tsR = await runProcessAsync(process.execPath, [tsBin, ...dryArgs], dir, env);
        const rsR = await runProcessAsync(rustBin, dryArgs, dir, env);
        assert.equal(rsR.status, tsR.status, dryArgs.join(' '));
        assert.equal(rsR.stdout, tsR.stdout, dryArgs.join(' '));
      }

      for (const liveArgs of [
        ['release', 'prepare', '--input', relInput, '--json'],
        ['release', 'publish', '--input', relInput, '--json'],
        ['release', 'status', '--release-run-id', runId, '--json'],
        ['release', 'current'],
      ]) {
        const tsR = await runProcessAsync(process.execPath, [tsBin, ...liveArgs], dir, env);
        const rsR = await runProcessAsync(rustBin, liveArgs, dir, env);
        assert.equal(rsR.status, tsR.status, liveArgs.join(' '));
        assert.equal(rsR.stdout, tsR.stdout, liveArgs.join(' '));
      }

      // Upload 4 local ZIPs -> exact JSON + receipt parity
      const pairs = [
        ['unit-process-full-closure.v1', 'tidas'],
        ['unit-process-full-closure.v1', 'ilcd'],
        ['standalone-lifecyclemodel-result-full-closure.v1', 'tidas'],
        ['standalone-lifecyclemodel-result-full-closure.v1', 'ilcd'],
      ];
      const upArtifacts = pairs.map(([profileId, format], idx) => {
        const buf = Buffer.from(`zip-content-${idx}`);
        const file = path.join(dir, `art-${idx}.zip`);
        writeFileSync(file, buf);
        return {
          profileId,
          format,
          sha256: createHash('sha256').update(buf).digest('hex'),
          byteSize: buf.length,
          mediaType: 'application/zip',
          path: `art-${idx}.zip`,
        };
      });
      const upInput = path.join(dir, 'upload-req.json');
      writeFileSync(
        upInput,
        JSON.stringify({
          releaseRunId: runId,
          publishPlanHash: 'a'.repeat(64),
          artifacts: [upArtifacts[3], upArtifacts[1], upArtifacts[0], upArtifacts[2]],
        }),
      );
      const tsUpOut = path.join(dir, 'ts-upload-receipt.json');
      const rsUpOut = path.join(dir, 'rs-upload-receipt.json');
      const tsUp = await runProcessAsync(
        process.execPath,
        [tsBin, 'release', 'upload', '--input', upInput, '--output', tsUpOut, '--json'],
        dir,
        env,
      );
      const rsUp = await runProcessAsync(
        rustBin,
        ['release', 'upload', '--input', upInput, '--output', rsUpOut, '--json'],
        dir,
        env,
      );
      assert.equal(rsUp.status, 0);
      assert.equal(tsUp.status, 0);
      const tsUpJson = JSON.parse(tsUp.stdout);
      const rsUpJson = JSON.parse(rsUp.stdout);
      tsUpJson.output.path = '<OUT>';
      rsUpJson.output.path = '<OUT>';
      assert.deepEqual(rsUpJson, tsUpJson);
      assert.equal(readFileSync(rsUpOut, 'utf8'), readFileSync(tsUpOut, 'utf8'));
      assert.equal(receivedPuts.length, 8);

      // calculation-bundle, calculation-artifact, artifact-download
      const tsBundleOut = path.join(dir, 'ts-bundle.json');
      const rsBundleOut = path.join(dir, 'rs-bundle.json');
      const tsBundle = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'release',
          'calculation-bundle',
          '--package-id',
          pkgId,
          '--output',
          tsBundleOut,
          '--json',
        ],
        dir,
        env,
      );
      const rsBundle = await runProcessAsync(
        rustBin,
        ['release', 'calculation-bundle', '--package-id', pkgId, '--output', rsBundleOut, '--json'],
        dir,
        env,
      );
      assert.equal(rsBundle.status, 0);
      assert.equal(tsBundle.status, 0);
      assert.equal(readFileSync(rsBundleOut, 'utf8'), readFileSync(tsBundleOut, 'utf8'));

      const tsChunkOut = path.join(dir, 'ts-chunk.gz');
      const rsChunkOut = path.join(dir, 'rs-chunk.gz');
      const tsChunk = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'release',
          'calculation-artifact',
          '--package-id',
          pkgId,
          '--artifact-path',
          'chunks/lci-00000.jsonl.gz',
          '--output',
          tsChunkOut,
          '--json',
        ],
        dir,
        env,
      );
      const rsChunk = await runProcessAsync(
        rustBin,
        [
          'release',
          'calculation-artifact',
          '--package-id',
          pkgId,
          '--artifact-path',
          'chunks/lci-00000.jsonl.gz',
          '--output',
          rsChunkOut,
          '--json',
        ],
        dir,
        env,
      );
      assert.equal(rsChunk.status, 0);
      assert.equal(tsChunk.status, 0);
      assert.deepEqual(readFileSync(rsChunkOut), readFileSync(tsChunkOut));

      const tsArtOut = path.join(dir, 'ts-art.zip');
      const rsArtOut = path.join(dir, 'rs-art.zip');
      const tsArt = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'release',
          'artifact-download',
          '--artifact-id',
          artId,
          '--output',
          tsArtOut,
          '--json',
        ],
        dir,
        env,
      );
      const rsArt = await runProcessAsync(
        rustBin,
        ['release', 'artifact-download', '--artifact-id', artId, '--output', rsArtOut, '--json'],
        dir,
        env,
      );
      assert.equal(rsArt.status, 0);
      assert.equal(tsArt.status, 0);
      assert.deepEqual(readFileSync(rsArtOut), readFileSync(tsArtOut));

      // Offline release fails closed with exit 69
      const rsRelOff = await runProcessAsync(
        rustBin,
        ['--offline', 'release', 'current', '--json'],
        dir,
        env,
      );
      assert.equal(rsRelOff.status, 69);
      assert.equal(JSON.parse(rsRelOff.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');

      // --- 2. report render parity (BYTE-FOR-BYTE HTML EQUALITY!) ---
      for (const rh of [
        ['report', '--help'],
        ['report', '--help', '--json'],
        ['report', 'render', '--help'],
      ]) {
        const tsH = await runProcessAsync(process.execPath, [tsBin, ...rh], dir, env);
        const rsH = await runProcessAsync(rustBin, rh, dir, env);
        assert.equal(rsH.status, tsH.status);
        assert.equal(rsH.stdout, tsH.stdout, `report help mismatch: ${rh.join(' ')}`);
      }
      const reportDoc = {
        title: { en: 'Battery Cell LCA & <Benchmark>', zh: '电池单体生命周期评价' },
        subtitle: { en: 'B6.1 byte-for-byte HTML parity' },
        language: 'zh',
        sources: [
          {
            id: 's1',
            title: { en: 'ISO 14040', zh: 'ISO 14040 标准' },
            url: 'https://example.org/iso',
            note: 'Primary standard',
          },
          { id: 's2', title: 'Internal inventory' },
        ],
        sections: [
          {
            title: { en: 'Inventory', zh: '清单汇总' },
            body: { en: 'Summary prose.', zh: '汇总说明。' },
            sources: ['s1', 's1', 's2'],
            table: {
              columns: [
                { en: 'Item', zh: '项目' },
                { en: 'Amount', zh: '数值' },
              ],
              rows: Array.from({ length: 12 }, (_, i) => [
                { en: `Flow ${i}`, zh: `流 ${i}` },
                i === 0 ? 1234.5 : i * 0.25,
              ]),
            },
          },
        ],
        model: {
          referenceNodeId: 'n1',
          nodes: [
            {
              id: 'n1',
              label: { en: 'Cell Assembly', zh: '电芯装配' },
              kind: 'foreground',
              details: 'Main assembly line',
              inputs: [
                'General auxiliary',
                {
                  id: 'in1',
                  label: 'Cathode',
                  amount: 0.45,
                  unit: 'kg',
                  reference: true,
                  note: 'NMC',
                },
                { id: 'in2', label: 'Electricity', amount: 12.5, unit: 'kWh' },
              ],
              outputs: [
                { id: 'out1', label: 'Battery cell', amount: 1, unit: 'unit', reference: true },
                { id: 'out2', label: 'Scrap', amount: 0.02, unit: 'kg' },
              ],
              sources: ['s1'],
            },
            {
              id: 'n2',
              label: { en: 'Grid Power', zh: '电网电力' },
              kind: 'background',
              outputs: [{ id: 'g_out', label: 'Electricity', amount: 1, unit: 'kWh' }],
            },
            {
              id: 'n3',
              label: 'Recycling',
              kind: 'foreground',
              inputs: [{ id: 'r_in', label: 'Scrap', amount: 1, unit: 'kg' }],
              outputs: [{ id: 'r_out', label: 'Recovered', amount: 0.8, unit: 'kg' }],
            },
          ],
          edges: [
            {
              id: 'e1',
              from: 'n2',
              to: 'n1',
              label: 'Power supply',
              amount: 12.5,
              unit: 'kWh',
              exchanges: { from: 'g_out', to: 'in2' },
            },
            {
              id: 'e2',
              from: 'n1',
              to: 'n3',
              label: 'Scrap stream',
              amount: 0.02,
              unit: 'kg',
              exchanges: { from: 'out2', to: 'r_in' },
            },
            {
              id: 'e3',
              from: 'n3',
              to: 'n1',
              label: 'Closed loop',
              exchanges: { from: 'r_out', to: 'in1' },
            },
          ],
        },
        results: [
          {
            label: { en: 'Climate change', zh: '气候变化' },
            value: 84.321,
            unit: 'kg CO2-eq',
            context: '1 kWh',
            method: 'EF 3.1',
            summary: true,
          },
          { label: 'Water use', value: 0.004567, unit: 'm3', summary: true },
          { label: 'Resource use', value: 123456, unit: 'MJ' },
        ],
        analysis: {
          contributions: [
            {
              title: { en: 'Hotspots', zh: '热点贡献' },
              unit: 'kg CO2-eq',
              total: 84.321,
              sources: ['s1'],
              items: [
                { label: 'Cathode', value: 60.2, nodeId: 'n1' },
                { label: 'Electricity', value: 28.121, nodeId: 'n2' },
                { label: 'Recycling credit', value: -4.0, nodeId: 'n3' },
              ],
            },
          ],
          sensitivity: [
            {
              title: 'Grid mix sensitivity',
              unit: 'kg CO2-eq',
              baseline: 84.321,
              sources: ['s2'],
              scenarios: [
                { label: '100% solar', value: 58.1, description: 'Low-carbon grid' },
                { label: 'Coal-heavy', value: 102.4 },
              ],
            },
            {
              title: 'Zero baseline',
              unit: 'kg',
              baseline: 0,
              scenarios: [{ label: 'Shift', value: 1.25 }],
            },
          ],
        },
        interpretation: {
          body: { en: 'Cathode dominates.', zh: '正极材料占主导。' },
          sources: ['s1'],
        },
        limitations: ['Secondary background data for regional grid.'],
      };
      const repIn = path.join(dir, 'report-in.json');
      writeFileSync(repIn, JSON.stringify(reportDoc));
      const tsHtmlPath = path.join(dir, 'ts-report.html');
      const rsHtmlPath = path.join(dir, 'rs-report.html');
      const tsRep = await runProcessAsync(
        process.execPath,
        [tsBin, 'report', 'render', '--input', repIn, '--output', tsHtmlPath, '--json'],
        dir,
        env,
      );
      const rsRep = await runProcessAsync(
        rustBin,
        ['report', 'render', '--input', repIn, '--output', rsHtmlPath, '--json'],
        dir,
        env,
      );
      assert.equal(rsRep.status, 0, rsRep.stdout + rsRep.stderr);
      assert.equal(tsRep.status, 0, tsRep.stdout + tsRep.stderr);
      assert.equal(
        readFileSync(rsHtmlPath, 'utf8'),
        readFileSync(tsHtmlPath, 'utf8'),
        'Rendered HTML must be byte-for-byte identical between TS and Rust',
      );
      const tsRepEnv = JSON.parse(tsRep.stdout);
      const rsRepEnv = JSON.parse(rsRep.stdout);
      tsRepEnv.artifacts[0].path = '<HTML>';
      rsRepEnv.artifacts[0].path = '<HTML>';
      assert.deepEqual(rsRepEnv, tsRepEnv);

      // Report invalid input error parity
      const badRepIn = path.join(dir, 'bad-report.json');
      writeFileSync(badRepIn, JSON.stringify({ title: '' }));
      const tsBadRep = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'report',
          'render',
          '--input',
          badRepIn,
          '--output',
          path.join(dir, 'x.html'),
          '--json',
        ],
        dir,
        env,
      );
      const rsBadRep = await runProcessAsync(
        rustBin,
        ['report', 'render', '--input', badRepIn, '--output', path.join(dir, 'y.html'), '--json'],
        dir,
        env,
      );
      assert.equal(rsBadRep.status, tsBadRep.status);
      assert.deepEqual(JSON.parse(rsBadRep.stdout), JSON.parse(tsBadRep.stdout));

      // --- 3. pcr parity (offline local snapshot + external Node tool + exec) ---
      for (const ph of [['pcr'], ['pcr', '--help'], ['pcr', 'snapshot', '--help']]) {
        const tsH = await runProcessAsync(process.execPath, [tsBin, ...ph], dir, env);
        const rsH = await runProcessAsync(rustBin, ph, dir, env);
        assert.equal(rsH.status, tsH.status);
        assert.equal(rsH.stdout, tsH.stdout, `pcr help mismatch: ${ph.join(' ')}`);
      }

      const legacyCommit = 'dc0638e2814c7108a6e4dea6d701c02824b3658d';
      const legacyFp = 'sha256:79e28dac12e712c30cc77e1cb0a86f3ed63a06e10a1fb22602213456ef906090';
      const pcrLocal = path.join(dir, 'pcr-local');
      const pcrTool = path.join(dir, 'pcr-tool');
      mkdirSync(pcrLocal, { recursive: true });
      mkdirSync(pcrTool, { recursive: true });
      const dbBytes = Buffer.from('PCR parity snapshot bytes.');
      const dbSha = createHash('sha256').update(dbBytes).digest('hex');
      const sidecar = {
        kind: 'tiangong-pcr-library',
        format_version: 1,
        snapshot: {
          available_languages: ['en-US'],
          content_version: '0.4.1',
          source_commit: legacyCommit,
          source_sha256: `sha256:${'1'.repeat(64)}`,
        },
        bytes: dbBytes.length,
        sha256: `sha256:${dbSha}`,
        index_sha256: {
          records: `sha256:${'2'.repeat(64)}`,
          aliases: `sha256:${'2'.repeat(64)}`,
          coverage: `sha256:${'2'.repeat(64)}`,
          files: `sha256:${'2'.repeat(64)}`,
        },
      };
      const libFile = path.join(pcrLocal, 'library.sqlite');
      writeFileSync(libFile, dbBytes);
      writeFileSync(`${libFile}.json`, JSON.stringify(sidecar));
      writeFileSync(
        path.join(pcrTool, 'package.json'),
        JSON.stringify({
          name: '@tiangong-lca/pcr',
          version: '0.4.1',
          type: 'module',
          gitHead: legacyCommit,
          bin: { 'tiangong-pcr': 'entry.js' },
          dependencies: {},
        }),
      );
      writeFileSync(
        path.join(pcrTool, 'product-release.json'),
        JSON.stringify({
          schema: 1,
          version: '0.4.1',
          tag: 'v0.4.1',
          sourceCommit: legacyCommit,
          sourceFingerprint: legacyFp,
        }),
      );
      writeFileSync(
        path.join(pcrTool, 'entry.js'),
        'import fs from "node:fs"; const args=process.argv.slice(2); console.log(JSON.stringify(args[0]==="library"&&args[1]==="verify"?{tool_version:"0.4.1",...JSON.parse(fs.readFileSync(args[args.indexOf("--library")+1]+".json","utf8")),verified:true}:{args,pcrEnv:process.env.PCR_LIBRARY??null}));',
      );

      const pcrEnv = {
        ...process.env,
        PCR_LIBRARY: '/should-be-cleared',
      };
      const tsTask = path.join(dir, 'pcr-task-ts');
      const rsTask = path.join(dir, 'pcr-task-rs');
      const tsCache = path.join(dir, 'pcr-cache-ts');
      const rsCache = path.join(dir, 'pcr-cache-rs');

      // Status missing -> exit 2
      const tsMiss = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'pcr',
          'snapshot',
          'status',
          '--task-dir',
          tsTask,
          '--cache-dir',
          tsCache,
          '--json',
        ],
        dir,
        pcrEnv,
      );
      const rsMiss = await runProcessAsync(
        rustBin,
        ['pcr', 'snapshot', 'status', '--task-dir', rsTask, '--cache-dir', rsCache, '--json'],
        dir,
        pcrEnv,
      );
      assert.equal(rsMiss.status, 2);
      assert.equal(tsMiss.status, 2);
      const tsMissJ = JSON.parse(tsMiss.stdout);
      const rsMissJ = JSON.parse(rsMiss.stdout);
      tsMissJ.lock_file = '<LOCK>';
      rsMissJ.lock_file = '<LOCK>';
      assert.deepEqual(rsMissJ, tsMissJ);

      // Ensure with local library + explicit Node tool-root -> identical cacheKey, tool content_sha256, and verification receipt!
      const tsEns = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'pcr',
          'snapshot',
          'ensure',
          '--task-dir',
          tsTask,
          '--cache-dir',
          tsCache,
          '--library',
          libFile,
          '--library-sha256',
          `sha256:${dbSha}`,
          '--tool-root',
          pcrTool,
          '--json',
        ],
        dir,
        pcrEnv,
      );
      const rsEns = await runProcessAsync(
        rustBin,
        [
          'pcr',
          'snapshot',
          'ensure',
          '--task-dir',
          rsTask,
          '--cache-dir',
          rsCache,
          '--library',
          libFile,
          '--library-sha256',
          `sha256:${dbSha}`,
          '--tool-root',
          pcrTool,
          '--json',
        ],
        dir,
        pcrEnv,
      );
      assert.equal(rsEns.status, 0, rsEns.stdout + rsEns.stderr);
      assert.equal(tsEns.status, 0, tsEns.stdout + tsEns.stderr);
      const tsEnsJ = JSON.parse(tsEns.stdout);
      const rsEnsJ = JSON.parse(rsEns.stdout);
      assert.equal(
        path.basename(path.dirname(rsEnsJ.library)),
        path.basename(path.dirname(tsEnsJ.library)),
        'PCR snapshot cacheKey hash must match TS byte-for-byte',
      );
      assert.equal(
        readFileSync(path.join(rsTask, 'pcr-snapshot-lock.json'), 'utf8'),
        readFileSync(path.join(tsTask, 'pcr-snapshot-lock.json'), 'utf8'),
      );
      assert.equal(
        readFileSync(path.join(rsTask, 'pcr-tool-lock.json'), 'utf8'),
        readFileSync(path.join(tsTask, 'pcr-tool-lock.json'), 'utf8'),
      );
      assert.equal(
        readFileSync(path.join(rsTask, 'pcr-library-verification.json'), 'utf8'),
        readFileSync(path.join(tsTask, 'pcr-library-verification.json'), 'utf8'),
      );
      tsEnsJ.library = '<LIB>';
      rsEnsJ.library = '<LIB>';
      tsEnsJ.lock_file = '<LOCK>';
      rsEnsJ.lock_file = '<LOCK>';
      assert.deepEqual(rsEnsJ, tsEnsJ);

      // Exec guidance (appends --library) + calculate (local-only)
      const tsExec = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'pcr',
          'exec',
          '--task-dir',
          tsTask,
          '--cache-dir',
          tsCache,
          '--',
          'guidance',
          '--pcr',
          'a',
        ],
        dir,
        pcrEnv,
      );
      const rsExec = await runProcessAsync(
        rustBin,
        [
          'pcr',
          'exec',
          '--task-dir',
          rsTask,
          '--cache-dir',
          rsCache,
          '--',
          'guidance',
          '--pcr',
          'a',
        ],
        dir,
        pcrEnv,
      );
      assert.equal(rsExec.status, 0);
      assert.equal(tsExec.status, 0);
      const tsExJ = JSON.parse(tsExec.stdout);
      const rsExJ = JSON.parse(rsExec.stdout);
      assert.equal(rsExJ.pcrEnv, null);
      assert.equal(tsExJ.pcrEnv, null);
      assert.equal(rsExJ.args[3], '--library');
      assert.equal(rsExJ.args[5], '--library-sha256');
      assert.equal(rsExJ.args[6], tsExJ.args[6]);

      const tsCalc = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'pcr',
          'exec',
          '--task-dir',
          tsTask,
          '--cache-dir',
          tsCache,
          '--',
          'calculate',
          '--input',
          'x.json',
        ],
        dir,
        pcrEnv,
      );
      const rsCalc = await runProcessAsync(
        rustBin,
        [
          'pcr',
          'exec',
          '--task-dir',
          rsTask,
          '--cache-dir',
          rsCache,
          '--',
          'calculate',
          '--input',
          'x.json',
        ],
        dir,
        pcrEnv,
      );
      assert.equal(rsCalc.status, 0);
      assert.equal(rsCalc.stdout, tsCalc.stdout);

      // PCR argument error parity
      const tsPcrErr = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'pcr',
          'exec',
          '--task-dir',
          tsTask,
          '--cache-dir',
          tsCache,
          '--',
          'guidance',
          '--library=/evil',
        ],
        dir,
        pcrEnv,
      );
      const rsPcrErr = await runProcessAsync(
        rustBin,
        [
          'pcr',
          'exec',
          '--task-dir',
          rsTask,
          '--cache-dir',
          rsCache,
          '--',
          'guidance',
          '--library=/evil',
        ],
        dir,
        pcrEnv,
      );
      assert.equal(rsPcrErr.status, tsPcrErr.status);
      assert.equal(rsPcrErr.stderr, tsPcrErr.stderr);
    } finally {
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Track B6.2 native Rust model-result-kernel, build-resulting-process, aggregate, and result-group match TypeScript CLI',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b62-')));
    const tidasBin = process.env.TIDAS_BIN || createMockTidasAnalysisBin(dir);

    const ver = '01.00.000';
    const modelId = '11111111-1111-4111-8111-111111111110';
    const procUpId = '11111111-1111-4111-8111-111111111111';
    const procDownId = '11111111-1111-4111-8111-111111111112';
    const actorId = '11111111-1111-4111-8111-111111111119';
    const flowMainId = '22222222-2222-4222-8222-222222222221';
    const flowCoprodId = '22222222-2222-4222-8222-222222222222';
    const flowFinalId = '22222222-2222-4222-8222-222222222223';
    const flowElemId = '22222222-2222-4222-8222-222222222224';

    const { payload: baseProc, context: baseCtx } = allocationFixture('Output', 'Product flow');
    const baseFlow = baseCtx.flow_documents[0];
    const makeFlow = (uuid, baseName, typeOfDataSet = 'Product flow') => {
      const f = structuredClone(baseFlow);
      f.flowDataSet.flowInformation.dataSetInformation['common:UUID'] = uuid;
      f.flowDataSet.flowInformation.dataSetInformation.name.baseName = {
        '@xml:lang': 'en',
        '#text': baseName,
      };
      f.flowDataSet.administrativeInformation.publicationAndOwnership['common:dataSetVersion'] =
        ver;
      f.flowDataSet.modellingAndValidation.LCIMethod.typeOfDataSet = typeOfDataSet;
      return f;
    };
    const flowMain = makeFlow(flowMainId, 'Intermediate steel');
    const flowCoprod = makeFlow(flowCoprodId, 'Slag coproduct');
    const flowFinal = makeFlow(flowFinalId, 'Finished beam');
    const flowElem = makeFlow(flowElemId, 'Carbon dioxide', 'Elementary flow');
    const flowDocs = [flowMain, flowCoprod, flowFinal, flowElem];

    const makeRef = (uuid, baseName) => ({
      '@type': 'flow data set',
      '@refObjectId': uuid,
      '@version': ver,
      '@uri': `../flows/${uuid}.xml`,
      'common:shortDescription': {
        '@xml:lang': 'en',
        '#text': `${baseName}; Synthetic fixture; Global synthetic flow`,
      },
    });
    const exTemplate = structuredClone(baseProc.processDataSet.exchanges.exchange[1]);
    delete exTemplate.allocations;

    // Upstream multi-product process: outputs main (id=1, 2.0) + coproduct (id=2, 1.0) + emission (id=3, 10.0) with 60%/40% targeted allocation
    const procUp = structuredClone(baseProc);
    procUp.processDataSet.processInformation.dataSetInformation['common:UUID'] = procUpId;
    procUp.processDataSet.administrativeInformation.publicationAndOwnership[
      'common:dataSetVersion'
    ] = ver;
    procUp.processDataSet.processInformation.quantitativeReference.referenceToReferenceFlow = '1';
    procUp.processDataSet.exchanges.exchange = [
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '1',
        exchangeDirection: 'Output',
        meanAmount: '2',
        resultingAmount: '2',
        quantitativeReference: true,
        referenceToFlowDataSet: makeRef(flowMainId, 'Intermediate steel'),
      },
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '2',
        exchangeDirection: 'Output',
        meanAmount: '1',
        resultingAmount: '1',
        quantitativeReference: false,
        referenceToFlowDataSet: makeRef(flowCoprodId, 'Slag coproduct'),
      },
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '3',
        exchangeDirection: 'Output',
        meanAmount: '10',
        resultingAmount: '10',
        quantitativeReference: false,
        referenceToFlowDataSet: makeRef(flowElemId, 'Carbon dioxide'),
        allocations: {
          allocation: [
            { '@internalReferenceToCoProduct': '1', '@allocatedFraction': '60' },
            { '@internalReferenceToCoProduct': '2', '@allocatedFraction': '40' },
          ],
        },
      },
    ];

    // Downstream single-product process: consumes 4.0 of Intermediate steel -> produces 1.0 Finished beam + 3.0 CO2
    const procDown = structuredClone(baseProc);
    procDown.processDataSet.processInformation.dataSetInformation['common:UUID'] = procDownId;
    procDown.processDataSet.administrativeInformation.publicationAndOwnership[
      'common:dataSetVersion'
    ] = ver;
    procDown.processDataSet.processInformation.quantitativeReference.referenceToReferenceFlow = '1';
    procDown.processDataSet.exchanges.exchange = [
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '1',
        exchangeDirection: 'Output',
        meanAmount: '1',
        resultingAmount: '1',
        quantitativeReference: true,
        referenceToFlowDataSet: makeRef(flowFinalId, 'Finished beam'),
      },
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '2',
        exchangeDirection: 'Input',
        meanAmount: '4',
        resultingAmount: '4',
        quantitativeReference: false,
        referenceToFlowDataSet: makeRef(flowMainId, 'Intermediate steel'),
      },
      {
        ...structuredClone(exTemplate),
        '@dataSetInternalID': '3',
        exchangeDirection: 'Output',
        meanAmount: '3',
        resultingAmount: '3',
        quantitativeReference: false,
        referenceToFlowDataSet: makeRef(flowElemId, 'Carbon dioxide'),
      },
    ];

    const modelDoc = {
      lifeCycleModelDataSet: {
        '@id': modelId,
        '@version': ver,
        lifeCycleModelInformation: {
          dataSetInformation: {
            'common:UUID': modelId,
            name: {
              baseName: [{ '@xml:lang': 'en', '#text': 'Steel Beam Model' }],
              treatmentStandardsRoutes: [{ '@xml:lang': 'en', '#text': 'Hot rolled' }],
              mixAndLocationTypes: [{ '@xml:lang': 'en', '#text': 'Production mix, at plant' }],
            },
          },
          quantitativeReference: { referenceToReferenceProcess: '2' },
          technology: {
            processes: {
              processInstance: [
                {
                  '@dataSetInternalID': '1',
                  '@multiplicationFactor': '2',
                  referenceToProcess: {
                    '@type': 'process data set',
                    '@refObjectId': procUpId,
                    '@version': ver,
                    '@uri': `../processes/${procUpId}.xml`,
                    'common:shortDescription': [
                      { '@xml:lang': 'en', '#text': 'Upstream steel process' },
                    ],
                  },
                  connections: {
                    outputExchange: [
                      {
                        '@flowUUID': flowMainId,
                        '@version': ver,
                        downstreamProcess: [
                          { '@id': '2', '@flowUUID': flowMainId, '@version': ver },
                        ],
                      },
                    ],
                  },
                },
                {
                  '@dataSetInternalID': '2',
                  '@multiplicationFactor': '1',
                  referenceToProcess: {
                    '@type': 'process data set',
                    '@refObjectId': procDownId,
                    '@version': ver,
                    '@uri': `../processes/${procDownId}.xml`,
                    'common:shortDescription': [
                      { '@xml:lang': 'en', '#text': 'Downstream beam process' },
                    ],
                  },
                  connections: { outputExchange: [] },
                },
              ],
            },
          },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': ver },
        },
      },
    };

    const pUpFile = path.join(dir, `${procUpId}_${ver}.json`);
    const pDownFile = path.join(dir, `${procDownId}_${ver}.json`);
    writeFileSync(pUpFile, JSON.stringify(procUp));
    writeFileSync(pDownFile, JSON.stringify(procDown));

    // Loopback mock for result-group inspect / save / recover
    let storedSnapshot = null;
    const savedPlans = [];
    const committedRev = 'b'.repeat(64);
    const server = http.createServer(async (req, res) => {
      const u = new URL(req.url ?? '/', 'http://127.0.0.1');
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const bodyText = Buffer.concat(chunks).toString('utf8');
      const sendJson = (status, obj) => {
        res.writeHead(status, { 'content-type': 'application/json' });
        res.end(JSON.stringify(obj));
      };
      if (u.pathname === '/auth/v1/user') {
        return sendJson(200, { id: actorId, role: 'authenticated', email: 'mrg@example.test' });
      }
      if (u.pathname === '/functions/v1/save_lifecycle_model_bundle') {
        const body = JSON.parse(bodyText);
        if (body.action === 'inspect') {
          return sendJson(200, {
            ok: true,
            protocol: 'model-bundle.v1',
            status: 'observed',
            snapshot: storedSnapshot,
          });
        }
        if (body.action === 'save') {
          savedPlans.push(body.plan);
          const submodels = body.plan.parent.jsonTg.submodels;
          const members = submodels.map(({ id, version, type }) => ({ id, version, type }));
          storedSnapshot = {
            revision: committedRev,
            model: {
              id: modelId,
              version: ver,
              state_code: 0,
              json_ordered: body.plan.parent.jsonOrdered,
              json_tg: { ...body.plan.parent.jsonTg, submodels: members },
            },
            members,
            processes: body.plan.processMutations.map((m) => ({
              id: m.id,
              version: m.version,
              model_id: modelId,
              model_version: ver,
              json_ordered: m.jsonOrdered,
            })),
          };
          return sendJson(200, {
            ok: true,
            protocol: 'model-bundle.v1',
            status: 'committed',
            modelId,
            version: ver,
            operationId: body.operationId,
            revision: committedRev,
            savedAt: '2027-01-02T00:00:00.000Z',
            members,
          });
        }
        if (body.action === 'recover') {
          return sendJson(200, {
            ok: true,
            protocol: 'model-bundle.v1',
            status: 'committed',
            modelId,
            version: ver,
            operationId: body.operationId,
            revision: committedRev,
            savedAt: '2027-01-02T00:00:00.000Z',
            members: storedSnapshot ? storedSnapshot.members : [],
          });
        }
      }
      return sendJson(404, { error: 'not found' });
    });

    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    const baseUrl = `http://127.0.0.1:${port}`;
    const env = {
      TIDAS_BIN: tidasBin,
      HOME: dir,
      USERPROFILE: dir,
      TIANGONG_LCA_API_BASE_URL: baseUrl,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb_publishable_test_b62',
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'test-token-b62',
    };

    const normalizeB62 = (obj) => {
      const cloned = structuredClone(obj);
      if (cloned?.context?.observation?.time) cloned.context.observation.time = '<ts>';
      if (cloned?.data?.projection?.generated_at) cloned.data.projection.generated_at = '<ts>';
      if (cloned?.data?.bundle?.report?.generated_at)
        cloned.data.bundle.report.generated_at = '<ts>';
      if (cloned?.projection?.generated_at) cloned.projection.generated_at = '<ts>';
      if (cloned?.bundle?.report?.generated_at) cloned.bundle.report.generated_at = '<ts>';
      return cloned;
    };

    try {
      // 1. dataset model aggregate (alias of build-resulting-process) in primary-only mode + --output
      const simpleModel = structuredClone(modelDoc);
      // Remove upstream allocations for primary-only clean cancellation test (keeps 2 -> 1 -> 1)
      const simpleUp = structuredClone(procUp);
      delete simpleUp.processDataSet.exchanges.exchange[2].allocations;
      const simpleUpFile = path.join(dir, 'simple-up.json');
      writeFileSync(simpleUpFile, JSON.stringify(simpleUp));
      const primReqPath = path.join(dir, 'prim-req.json');
      writeFileSync(
        primReqPath,
        JSON.stringify({
          source_model: { json_ordered: simpleModel },
          projection: {
            mode: 'primary-only',
            process_id: '11111111-1111-4111-8111-111111111188',
          },
          process_sources: { process_json_files: [simpleUpFile, pDownFile] },
          semantic_context: { flow_documents: flowDocs },
        }),
      );
      const tsPrimOut = path.join(dir, 'ts-prim-out.json');
      const rsPrimOut = path.join(dir, 'rs-prim-out.json');
      const tsPrim = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'dataset',
          'model',
          'aggregate',
          '--input',
          primReqPath,
          '--output',
          tsPrimOut,
          '--json',
        ],
        dir,
        env,
      );
      const rsPrim = await runProcessAsync(
        rustBin,
        ['dataset', 'model', 'aggregate', '--input', primReqPath, '--output', rsPrimOut, '--json'],
        dir,
        env,
      );
      assert.equal(rsPrim.status, tsPrim.status, rsPrim.stdout + rsPrim.stderr);
      const tsPrimEnv = normalizeB62(JSON.parse(tsPrim.stdout));
      const rsPrimEnv = normalizeB62(JSON.parse(rsPrim.stdout));
      tsPrimEnv.artifacts[0].path = '<OUT>';
      rsPrimEnv.artifacts[0].path = '<OUT>';
      // Compare artifact payload (ignoring volatile generated_at timestamps)
      const tsPrimArt = normalizeB62(JSON.parse(readFileSync(tsPrimOut, 'utf8')));
      const rsPrimArt = normalizeB62(JSON.parse(readFileSync(rsPrimOut, 'utf8')));
      assert.deepEqual(rsPrimArt.qualification, tsPrimArt.qualification);
      assert.deepEqual(
        rsPrimArt.projection.validation.issues,
        tsPrimArt.projection.validation.issues,
      );
      assert.equal(rsPrimArt.projectedProcessCount, tsPrimArt.projectedProcessCount);
      assert.deepEqual(rsPrimArt.inputBindings, tsPrimArt.inputBindings);
      assert.deepEqual(
        rsPrimArt.bundle.projected_processes[0].json_ordered,
        tsPrimArt.bundle.projected_processes[0].json_ordered,
      );
      assert.equal(
        rsPrimArt.projection.projection_signature,
        tsPrimArt.projection.projection_signature,
      );
      assert.equal(rsPrimEnv.status, tsPrimEnv.status);
      assert.equal(rsPrimEnv.outcome, tsPrimEnv.outcome);
      assert.equal(rsPrimEnv.summary, tsPrimEnv.summary);
      assert.equal(
        rsPrimEnv.completeness.stdoutProjection,
        tsPrimEnv.completeness.stdoutProjection,
      );

      // 2. dataset model build-resulting-process in all-subproducts mode (multi-product coproduct matrix kernel!)
      const allReqPath = path.join(dir, 'all-req.json');
      writeFileSync(
        allReqPath,
        JSON.stringify({
          source_model: { json_ordered: modelDoc },
          projection: { mode: 'all-subproducts', target_amount: 2.5 },
          process_sources: { process_json_files: [pUpFile, pDownFile] },
          semantic_context: { flow_documents: flowDocs },
        }),
      );
      const tsAll = await runProcessAsync(
        process.execPath,
        [tsBin, 'dataset', 'model', 'build-resulting-process', '--input', allReqPath, '--json'],
        dir,
        env,
      );
      const rsAll = await runProcessAsync(
        rustBin,
        ['dataset', 'model', 'build-resulting-process', '--input', allReqPath, '--json'],
        dir,
        env,
      );
      assert.equal(rsAll.status, tsAll.status, rsAll.stdout + rsAll.stderr);
      const tsAllJ = normalizeB62(JSON.parse(tsAll.stdout));
      const rsAllJ = normalizeB62(JSON.parse(rsAll.stdout));
      assert.deepEqual(rsAllJ.data.qualification, tsAllJ.data.qualification);
      assert.equal(rsAllJ.data.projectedProcessCount, tsAllJ.data.projectedProcessCount);
      // Verify EVERY projected process (primary, secondary, allocated providers) matches TS byte-for-byte including UUIDv5 IDs!
      assert.deepEqual(
        rsAllJ.data.bundle.projected_processes.map((p) => ({
          role: p.role,
          id: p.id,
          version: p.version,
          finalId: p.finalId,
          exchanges: p.json_ordered.processDataSet.exchanges.exchange,
        })),
        tsAllJ.data.bundle.projected_processes.map((p) => ({
          role: p.role,
          id: p.id,
          version: p.version,
          finalId: p.finalId,
          exchanges: p.json_ordered.processDataSet.exchanges.exchange,
        })),
      );
      assert.deepEqual(rsAllJ.data.bundle.model_candidate, tsAllJ.data.bundle.model_candidate);
      assert.deepEqual(
        rsAllJ.data.bundle.reference_quantity,
        tsAllJ.data.bundle.reference_quantity,
      );
      assert.deepEqual(rsAllJ.data.bundle.relations, tsAllJ.data.bundle.relations);

      // 3. dataset model result-group inspect -> save (create) -> recover -> conflict parity
      const inspReq = path.join(dir, 'mrg-inspect.json');
      writeFileSync(inspReq, JSON.stringify({ action: 'inspect', modelId, version: ver }));
      const tsInsp = await runProcessAsync(
        process.execPath,
        [tsBin, 'dataset', 'model', 'result-group', '--input', inspReq, '--json'],
        dir,
        env,
      );
      const rsInsp = await runProcessAsync(
        rustBin,
        ['dataset', 'model', 'result-group', '--input', inspReq, '--json'],
        dir,
        env,
      );
      assert.equal(rsInsp.status, tsInsp.status, rsInsp.stdout + rsInsp.stderr);
      assert.deepEqual(
        normalizeB62(JSON.parse(rsInsp.stdout)),
        normalizeB62(JSON.parse(tsInsp.stdout)),
      );

      const saveReq = path.join(dir, 'mrg-save.json');
      writeFileSync(
        saveReq,
        JSON.stringify({
          action: 'save',
          modelId,
          version: ver,
          baseline: null,
          expectedActor: actorId,
          expectedEnvironment: baseUrl,
          generation: {
            source_model: { json_ordered: modelDoc },
            projection: { target_amount: 2.5 },
            process_sources: { process_json_files: [pUpFile, pDownFile] },
            semantic_context: { flow_documents: flowDocs },
          },
        }),
      );
      // Run TS save on clean server state
      storedSnapshot = null;
      savedPlans.length = 0;
      const tsSave = await runProcessAsync(
        process.execPath,
        [tsBin, 'dataset', 'model', 'result-group', '--input', saveReq, '--json'],
        dir,
        env,
      );
      const tsPlan = savedPlans[0];
      // Reset server state and run Rust save
      storedSnapshot = null;
      savedPlans.length = 0;
      const rsSave = await runProcessAsync(
        rustBin,
        ['dataset', 'model', 'result-group', '--input', saveReq, '--json'],
        dir,
        env,
      );
      const rsPlan = savedPlans[0];
      assert.equal(rsSave.status, tsSave.status, rsSave.stdout + rsSave.stderr);
      assert.equal(rsSave.status, 0, `TS: ${tsSave.stdout}\nRS: ${rsSave.stdout}`);
      assert.deepEqual(
        rsPlan,
        tsPlan,
        'Rust result-group save bundle plan must match TS byte-for-byte',
      );
      const tsSaveJ = normalizeB62(JSON.parse(tsSave.stdout));
      const rsSaveJ = normalizeB62(JSON.parse(rsSave.stdout));
      assert.equal(rsSaveJ.status, tsSaveJ.status);
      assert.equal(rsSaveJ.outcome, tsSaveJ.outcome);
      assert.equal(rsSaveJ.summary, tsSaveJ.summary);
      assert.deepEqual(rsSaveJ.data.snapshot, tsSaveJ.data.snapshot);
      assert.deepEqual(rsSaveJ.data.qualification, tsSaveJ.data.qualification);

      // Re-running save with baseline: null now conflicts on BOTH TS and Rust
      const tsConf = await runProcessAsync(
        process.execPath,
        [tsBin, 'dataset', 'model', 'result-group', '--input', saveReq, '--json'],
        dir,
        env,
      );
      const rsConf = await runProcessAsync(
        rustBin,
        ['dataset', 'model', 'result-group', '--input', saveReq, '--json'],
        dir,
        env,
      );
      assert.equal(rsConf.status, tsConf.status);
      assert.equal(JSON.parse(rsConf.stdout).error.code, JSON.parse(tsConf.stdout).error.code);
      assert.equal(
        JSON.parse(rsConf.stdout).error.category,
        JSON.parse(tsConf.stdout).error.category,
      );
    } finally {
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS CLI on Track B6.3 runtime (describe, status, ensure, lease-release, prune, exec) and native pcr --offline cache routing',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-b63-')));
    try {
      // 1. runtime describe (--json and text) works standalone without Node or .env loading
      const dotEnvDir = path.join(dir, 'dotenv-check');
      mkdirSync(dotEnvDir, { recursive: true });
      writeFileSync(path.join(dotEnvDir, '.env'), 'RUNTIME_SENTINEL=must-not-load\n');
      const rsDescJson = runProcess(rustBin, ['runtime', 'describe', '--json'], dotEnvDir, {
        PATH: '',
      });
      assert.equal(rsDescJson.status, 0, rsDescJson.stderr);
      const desc = JSON.parse(rsDescJson.stdout);
      assert.equal(desc.schema, 'tiangong-lca.cli-runtime-descriptor.v1');
      assert.equal(desc.scope, 'cli-binary');
      assert.equal(desc.package.name, '@tiangong-lca/cli');
      assert.equal(desc.command.argv.length, 0);
      assert.match(desc.binary.sha256, /^[0-9a-f]{64}$/u);
      assert.match(desc.content_sha256, /^[0-9a-f]{64}$/u);
      const rsDescText = runProcess(rustBin, ['runtime', 'describe'], dotEnvDir, { PATH: '' });
      assert.equal(rsDescText.status, 0, rsDescText.stderr);
      assert.match(rsDescText.stdout, /Content [0-9a-f]{64}/u);

      // Help / invalid arguments / absent lease-release parity
      for (const args of [
        ['runtime', '--help'],
        ['runtime', 'ensure', '--help'],
        ['runtime', 'exec', '--help'],
        ['runtime', 'unknown-op', '--json'],
        ['runtime', 'describe', '--unknown-flag', '--json'],
      ]) {
        const tsR = runProcess(process.execPath, [tsBin, ...args], dir);
        const rsR = runProcess(rustBin, args, dir);
        assert.equal(rsR.status, tsR.status, `status mismatch for ${args.join(' ')}`);
        if (tsR.status !== 0) {
          assert.equal(JSON.parse(rsR.stdout).error.code, JSON.parse(tsR.stdout).error.code);
        }
      }

      const absentCache = path.join(dir, 'absent-cache');
      const tsAbsentRel = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'lease-release',
          '--cache-dir',
          absentCache,
          '--lease',
          'missing',
          '--lease-owner',
          'owner-a',
        ],
        dir,
      );
      const rsAbsentRel = runProcess(
        rustBin,
        [
          'runtime',
          'lease-release',
          '--cache-dir',
          absentCache,
          '--lease',
          'missing',
          '--lease-owner',
          'owner-a',
        ],
        dir,
      );
      assert.equal(rsAbsentRel.status, tsAbsentRel.status);
      assert.equal(rsAbsentRel.stdout, tsAbsentRel.stdout);
      assert.equal(existsSync(absentCache), false);

      // 2. Build a cross-platform managed runtime component fixture using the compiled rustBin
      //    so runtime ensure/status/lease-release/prune/exec work identically on Linux, macOS, and Windows!
      const { runtimePlatform } = await import('../src/lib/runtime/descriptor.js');
      const { componentKey } = await import('../src/lib/runtime/manifest.js');
      const shaOf = (buf) => createHash('sha256').update(buf).digest('hex');
      const binRelPath = process.platform === 'win32' ? 'bin/tool.exe' : 'bin/tool';
      const toolBytes = readFileSync(rustBin);
      const filesMap = {
        [binRelPath]: toolBytes,
        'metadata/license.txt': Buffer.from('fixture license\n'),
        'metadata/production-lock.json': Buffer.from('{}\n'),
        'metadata/provenance.json': Buffer.from('{}\n'),
        'metadata/sbom.json': Buffer.from('{}\n'),
      };
      const fileEntries = Object.keys(filesMap)
        .sort()
        .map((p) => ({
          path: p,
          bytes: filesMap[p].length,
          sha256: shaOf(filesMap[p]),
          mode: p === binRelPath ? 493 : 420,
        }));
      const platform = runtimePlatform(process.platform, process.arch);
      const manifest = {
        schema: 'tiangong-lca.runtime-manifest.v1',
        bootstrap_protocol: 'tiangong-lca.runtime-bootstrap.v1',
        product: { id: 'parity-runtime', version: '1.0.0' },
        minimum_hosts: {
          [platform]: { os_release: '0.0.0', glibc: platform.startsWith('linux') ? '0.0' : null },
        },
        workspace: {
          read: [{ schema: 'workspace.v1', features: ['ledger'] }],
          write: [{ schema: 'workspace.v1', features: ['ledger'] }],
        },
        components: [
          {
            id: 'base',
            version: '1.0.0',
            platform,
            archive: {
              format: 'tar-gzip-ustar-v1',
              url: 'https://github.com/tiangong-lca/runtime-fixture/releases/download/v1.0.0/base.tar.gz',
              bytes: 128,
              sha256: 'a'.repeat(64),
            },
            files: fileEntries,
            content_sha256: shaOf(JSON.stringify(fileEntries)),
            production_lock: 'metadata/production-lock.json',
            sbom: 'metadata/sbom.json',
            licenses: ['metadata/license.txt'],
            provenance: ['metadata/provenance.json'],
            protocols: ['fixture.v1'],
            asset_fingerprints: { fixture: '1'.repeat(64) },
          },
        ],
        launches: [
          {
            id: 'tool',
            platform,
            executable: { component: 'base', path: binRelPath },
            environment: 'isolated',
            argv: [],
          },
        ],
      };
      const manifestBytes = Buffer.from(JSON.stringify(manifest));
      const manifestSha = shaOf(manifestBytes);
      const manifestPath = path.join(dir, 'runtime-manifest.json');
      writeFileSync(manifestPath, manifestBytes);
      const compKey = componentKey(manifest.components[0]);

      const seedUnverifiedCache = (cacheDir) => {
        mkdirSync(cacheDir, { recursive: true });
        writeFileSync(
          path.join(cacheDir, '.runtime-cache.json'),
          '{"schema":"tiangong-lca.runtime-cache.v1"}\n',
        );
        const compRoot = path.join(cacheDir, 'components', compKey, 'root');
        for (const entry of fileEntries) {
          const dst = path.join(compRoot, ...entry.path.split('/'));
          mkdirSync(path.dirname(dst), { recursive: true });
          writeFileSync(dst, filesMap[entry.path]);
          if (process.platform !== 'win32') chmodSync(dst, entry.mode);
        }
      };

      const tsCache = path.join(dir, 'cache-ts');
      const rsCache = path.join(dir, 'cache-rs');
      const workDir = path.join(dir, 'work');
      mkdirSync(workDir, { recursive: true });
      seedUnverifiedCache(tsCache);
      seedUnverifiedCache(rsCache);

      const normCache = (txt, cacheDir) =>
        txt
          .split(JSON.stringify(cacheDir).slice(1, -1))
          .join('<CACHE>')
          .split(cacheDir)
          .join('<CACHE>');

      // 2a. status on unverified bootstrap tree -> blocked (exit 69)
      const tsUnv = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'status',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
          '--json',
        ],
        dir,
      );
      const rsUnv = runProcess(
        rustBin,
        [
          'runtime',
          'status',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--json',
        ],
        dir,
      );
      assert.equal(rsUnv.status, tsUnv.status);
      assert.equal(rsUnv.status, 69);
      assert.deepEqual(
        JSON.parse(normCache(rsUnv.stdout, rsCache)),
        JSON.parse(normCache(tsUnv.stdout, tsCache)),
      );

      // 2b. ensure adopts unverified tree, writes byte-identical receipt & lease -> ready (exit 0)
      const tsEns = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'ensure',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
          '--lease',
          'task-1',
          '--lease-owner',
          'urn:parity',
          '--json',
        ],
        dir,
      );
      const rsEns = runProcess(
        rustBin,
        [
          'runtime',
          'ensure',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--lease',
          'task-1',
          '--lease-owner',
          'urn:parity',
          '--json',
        ],
        dir,
      );
      assert.equal(rsEns.status, tsEns.status, rsEns.stderr);
      assert.equal(rsEns.status, 0);
      assert.deepEqual(
        JSON.parse(normCache(rsEns.stdout, rsCache)),
        JSON.parse(normCache(tsEns.stdout, tsCache)),
      );
      // Cross-interop: Rust verifies TS cache AND TS verifies Rust cache!
      const rsReadsTs = runProcess(
        rustBin,
        [
          'runtime',
          'status',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
        ],
        dir,
      );
      const tsReadsRs = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'status',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
        ],
        dir,
      );
      assert.equal(rsReadsTs.status, 0, rsReadsTs.stderr);
      assert.equal(tsReadsRs.status, 0, tsReadsRs.stderr);
      assert.equal(rsReadsTs.stdout, tsReadsRs.stdout);

      // 2c. exec runs cached component executable (--version) with exact stdout/stderr/exitCode
      const tsExec = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'exec',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
          '--entry',
          'tool',
          '--cwd',
          workDir,
          '--',
          '--version',
        ],
        dir,
      );
      const rsExec = runProcess(
        rustBin,
        [
          'runtime',
          'exec',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--entry',
          'tool',
          '--cwd',
          workDir,
          '--',
          '--version',
        ],
        dir,
      );
      assert.equal(rsExec.status, tsExec.status, rsExec.stderr);
      assert.equal(rsExec.status, 0);
      assert.equal(rsExec.stdout, tsExec.stdout);
      assert.equal(rsExec.stderr, tsExec.stderr);

      // 2d. exec credential flag & cwd-inside-cache guards + prune without --apply
      for (const badArgs of [
        [
          'runtime',
          'exec',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--entry',
          'tool',
          '--cwd',
          workDir,
          '--',
          '--password=secret',
        ],
        [
          'runtime',
          'exec',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--entry',
          'tool',
          '--cwd',
          rsCache,
        ],
        [
          'runtime',
          'prune',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
        ],
      ]) {
        const tsBad = runProcess(process.execPath, [tsBin, ...badArgs], dir);
        const rsBad = runProcess(rustBin, badArgs, dir);
        assert.equal(rsBad.status, tsBad.status, badArgs.join(' '));
        assert.equal(JSON.parse(rsBad.stderr).error.code, JSON.parse(tsBad.stderr).error.code);
      }

      // 2e. prune while leased retains component; lease-release then prune removes it
      const tsPruneRet = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'prune',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
          '--apply',
        ],
        dir,
      );
      const rsPruneRet = runProcess(
        rustBin,
        [
          'runtime',
          'prune',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--apply',
        ],
        dir,
      );
      assert.equal(rsPruneRet.status, tsPruneRet.status);
      assert.equal(rsPruneRet.stdout, tsPruneRet.stdout);
      assert.deepEqual(JSON.parse(rsPruneRet.stdout).retained, [compKey]);

      const tsRel = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'lease-release',
          '--cache-dir',
          tsCache,
          '--lease',
          'task-1',
          '--lease-owner',
          'urn:parity',
        ],
        dir,
      );
      const rsRel = runProcess(
        rustBin,
        [
          'runtime',
          'lease-release',
          '--cache-dir',
          rsCache,
          '--lease',
          'task-1',
          '--lease-owner',
          'urn:parity',
        ],
        dir,
      );
      assert.equal(rsRel.status, tsRel.status);
      assert.equal(rsRel.stdout, tsRel.stdout);
      assert.equal(JSON.parse(rsRel.stdout).released, true);

      const tsPruneRm = runProcess(
        process.execPath,
        [
          tsBin,
          'runtime',
          'prune',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          tsCache,
          '--apply',
        ],
        dir,
      );
      const rsPruneRm = runProcess(
        rustBin,
        [
          'runtime',
          'prune',
          '--manifest',
          manifestPath,
          '--manifest-sha256',
          manifestSha,
          '--cache-dir',
          rsCache,
          '--apply',
        ],
        dir,
      );
      assert.equal(rsPruneRm.status, tsPruneRm.status);
      assert.equal(rsPruneRm.stdout, tsPruneRm.stdout);
      assert.deepEqual(JSON.parse(rsPruneRm.stdout).removed, [compKey]);

      // 3. Gate 3 Decision 3C: Rust pcr snapshot ensure --offline routes to native local cache reuse
      //    (explicitly approved divergence from TS extractOfflineFlag exit 69).
      const pcrCache = path.join(dir, 'pcr-offline-cache');
      const pcrSeedTask = path.join(dir, 'pcr-seed-task');
      const pcrOfflineTask = path.join(dir, 'pcr-offline-task');
      mkdirSync(pcrSeedTask, { recursive: true });
      mkdirSync(pcrOfflineTask, { recursive: true });
      const libPath = path.join(dir, 'local-pcr.sqlite');
      const libBytes = Buffer.from('SQLite format 3\0local-pcr-offline-fixture');
      writeFileSync(libPath, libBytes);
      const libSha = `sha256:${shaOf(libBytes)}`;
      const sidecar = {
        kind: 'tiangong-pcr-library',
        format_version: 1,
        bytes: libBytes.length,
        sha256: libSha,
        index_sha256: {
          records: `sha256:${'1'.repeat(64)}`,
          aliases: `sha256:${'2'.repeat(64)}`,
          coverage: `sha256:${'3'.repeat(64)}`,
          files: `sha256:${'4'.repeat(64)}`,
        },
        snapshot: {
          content_version: '0.4.1',
          source_commit: 'dc0638e2814c7108a6e4dea6d701c02824b3658d',
          source_sha256: `sha256:${'5'.repeat(64)}`,
          available_languages: ['en-US'],
        },
      };
      writeFileSync(`${libPath}.json`, `${JSON.stringify(sidecar)}\n`);
      const seedRes = runProcess(
        rustBin,
        [
          'pcr',
          'snapshot',
          'ensure',
          '--task-dir',
          pcrSeedTask,
          '--cache-dir',
          pcrCache,
          '--library',
          libPath,
          '--library-sha256',
          libSha,
          '--json',
        ],
        dir,
      );
      assert.equal(seedRes.status, 0, seedRes.stderr);
      const offRes = runProcess(
        rustBin,
        [
          'pcr',
          'snapshot',
          'ensure',
          '--task-dir',
          pcrOfflineTask,
          '--cache-dir',
          pcrCache,
          '--offline',
          '--json',
        ],
        dir,
      );
      assert.equal(offRes.status, 0, offRes.stdout + offRes.stderr);
      const offJson = JSON.parse(offRes.stdout);
      assert.equal(offJson.status, 'snapshot-ready');
      assert.equal(offJson.pin.selection, 'offline-cache');
      assert.equal(offJson.network, 'none');
      // pcr exec still rejects --offline with exit 2
      const execOff = runProcess(
        rustBin,
        ['pcr', 'exec', '--task-dir', pcrOfflineTask, '--offline', '--', '--version'],
        dir,
      );
      assert.equal(execOff.status, 2);
      assert.equal(JSON.parse(execOff.stderr).error.code, 'PCR_SNAPSHOT_ARGUMENT');
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest(
  'Rust CLI matches TS on study help, schemas, v1-v4 signed export verify, and live v2-v6 study workflows (Track B6.4)',
  async () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-study-'));
    const U1 = '11111111-1111-4111-8111-111111111111';
    const U2 = '22222222-2222-4222-8222-222222222222';
    const T0 = '2026-11-03T00:00:00Z';
    const T1 = '2026-11-03T00:10:00Z';
    const b64u = (obj) => Buffer.from(JSON.stringify(obj)).toString('base64url');
    const jwt = `${b64u({ alg: 'RS256' })}.${b64u({ sub: U1, client_id: U2 })}.sig`;

    const normDir = (value) => {
      if (typeof value === 'string') {
        return value.split(dir).join('<DIR>').split('\\').join('/');
      }
      if (Array.isArray(value)) return value.map(normDir);
      if (value && typeof value === 'object') {
        const out = {};
        for (const key of Object.keys(value).sort()) {
          out[key] = normDir(value[key]);
        }
        return out;
      }
      return value;
    };

    const assertDeepParityAsync = async (args, tsEnv, rsEnv, extraNorm = (v) => v) => {
      const tsRes = await runProcessAsync(process.execPath, [tsBin, ...args], dir, tsEnv);
      const rsRes = await runProcessAsync(rustBin, args, dir, rsEnv);
      assert.equal(
        rsRes.status,
        tsRes.status,
        `exitCode mismatch for ${args.join(' ')}\nTS stderr: ${tsRes.stderr}\nRS stderr: ${rsRes.stderr}`,
      );
      if (tsRes.status === 0) {
        assert.deepEqual(
          extraNorm(normDir(JSON.parse(rsRes.stdout))),
          extraNorm(normDir(JSON.parse(tsRes.stdout))),
          `stdout JSON mismatch for ${args.join(' ')}`,
        );
      } else {
        assert.deepEqual(
          extraNorm(normDir(JSON.parse(rsRes.stderr))),
          extraNorm(normDir(JSON.parse(tsRes.stderr))),
          `stderr JSON mismatch for ${args.join(' ')}`,
        );
      }
      return { tsRes, rsRes };
    };

    let server;
    try {
      // 1. Help & JSON schemas (exact byte-for-byte parity)
      assertParity(['study', '--help'], dir);
      assertParity(['study', 'schema', 'request', '--api-version', '6'], dir);
      assertParity(['study', 'schema', 'response', '--api-version', '6'], dir);
      assertParity(['study', 'schema', 'request', '--api-version', '6', '--json'], dir);
      assertParity(['study', 'schema', 'request', '--api-version', '6', '--offline'], dir);

      // 2. Real JS-rendered + Node crypto Ed25519-signed v1..v4 export bundles
      const fx1 = await signedExportFixture();
      const fx2 = await signedExportFixture(undefined, { reviewed: true });
      const fx3 = await signedAdvancedExportFixture();
      const fx4 = await signedMethodExportFixture();

      const writeTrustAndBundle = (prefix, fx) => {
        const bundlePath = path.join(dir, `${prefix}-bundle.json`);
        const anchorsPath = path.join(dir, `${prefix}-anchors.json`);
        const expectedPath = path.join(dir, `${prefix}-expected.json`);
        writeFileSync(bundlePath, fx.bytes);
        writeFileSync(anchorsPath, JSON.stringify(fx.anchors));
        writeFileSync(expectedPath, JSON.stringify(fx.expected));
        return { bundlePath, anchorsPath, expectedPath };
      };
      const f1 = writeTrustAndBundle('v1', fx1);
      const f2 = writeTrustAndBundle('v2', fx2);
      const f3 = writeTrustAndBundle('v3', fx3);
      const f4 = writeTrustAndBundle('v4', fx4);

      for (const [ver, files] of [
        ['3', f1],
        ['4', f2],
        ['5', f3],
        ['6', f4],
      ]) {
        const args = [
          'study',
          'export',
          'verify',
          '--api-version',
          ver,
          '--bundle',
          files.bundlePath,
          '--anchors',
          files.anchorsPath,
          '--expected',
          files.expectedPath,
          '--offline',
          '--json',
        ];
        const tsRes = runProcess(process.execPath, [tsBin, ...args], dir);
        const rsRes = runProcess(rustBin, args, dir);
        assert.equal(rsRes.status, 0, `Rust verify v${ver} failed: ${rsRes.stderr}`);
        assert.equal(tsRes.status, 0, `TS verify v${ver} failed: ${tsRes.stderr}`);
        assert.deepEqual(
          normDir(JSON.parse(rsRes.stdout)),
          normDir(JSON.parse(tsRes.stdout)),
          `export verify mismatch for api v${ver}`,
        );
      }

      // 3. Real loopback HTTP mock server exercising v2..v6 workflows on BOTH TS and Rust
      const refObj = (type, schemaVersion, byteSize, contentHash) => ({
        type,
        id: 'art-1',
        schemaVersion,
        mediaType: 'application/json',
        contentHash,
        digestScope: 'artifact_bytes_sha256',
        byteSize,
      });
      const shaHex = (buf) => createHash('sha256').update(buf).digest('hex');
      const runBytes = Buffer.from('run-result-payload');
      const pollCounts = new Map();
      const seenAnalysisConfigHashes = [];

      server = http.createServer((req, res) => {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => {
          const send = (status, body) => {
            res.writeHead(status, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify(body));
          };
          if (req.method === 'GET' && req.url === '/auth/v1/user') {
            return send(200, { id: U1, email: 'u@example.com', role: 'authenticated' });
          }
          const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
          const sv = body.schemaVersion;
          const rid = body.requestId;
          const op = body.operation;

          if (op === 'capability.read') {
            const dataBySchema = {
              'lca.study-api.v2': {
                type: 'capabilities',
                contractVersion: '2.0.0',
                runtimeEnabled: true,
                operations: ['capability.read', 'study.create', 'task.read', 'artifact.read'],
                profiles: [],
              },
              'lca.study-api.v3': {
                type: 'capabilities',
                contractVersion: '3.0.0',
                runtimeEnabled: true,
                operations: ['capability.read', 'analysis.request', 'artifact.read'],
                analysisProfiles: ['lca.study-analysis-explicit-v1'],
                reportTemplates: ['lca.study-report.v1'],
              },
              'lca.study-api.v4': {
                type: 'capabilities',
                contractVersion: '4.0.0',
                runtimeEnabled: true,
                operations: [
                  'capability.read',
                  'comment.append',
                  'export.download',
                  'share.download',
                ],
                finalizationProfiles: ['lca.study-report-unreviewed.v1'],
                reviewClasses: ['internal'],
                disclosurePolicies: ['lca.study-report-summary-share.v1'],
              },
              'lca.study-api.v6': {
                type: 'capabilities',
                contractVersion: '6.0.0',
                runtimeEnabled: true,
                operations: ['capability.read', 'export.download'],
                methodProfiles: ['lca.study-method-pef-2021-ef31-cement-intermediate.v1'],
                reportTemplates: ['lca.study-method-report.v1'],
                finalizationProfiles: ['lca.study-report-unreviewed.v1'],
                reviewClasses: ['internal'],
                disclosurePolicies: ['lca.study-report-summary-share.v1'],
                limits: {
                  maxEvidenceRefs: 16,
                  maxSelectedFactorRecords: 10,
                  maxFactsBytes: 4194304,
                  maxProjectionBytes: 2000000,
                },
              },
            };
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: dataBySchema[sv],
            });
          }

          if (op === 'study.create') {
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'study',
                value: {
                  studyId: U1,
                  revision: 1,
                  scope: { kind: 'user', id: U1 },
                  title: body.title,
                  status: 'active',
                  currentRevisionId: null,
                },
              },
            });
          }

          if (op === 'task.read') {
            const key = body.resource.id;
            const n = (pollCounts.get(key) ?? 0) + 1;
            pollCounts.set(key, n);
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'task',
                value: {
                  studyId: U1,
                  resource: body.resource,
                  execution: {
                    jobId: 'job-1',
                    status: n % 2 === 1 ? 'queued' : 'completed',
                    phase: null,
                    progress: null,
                  },
                  errorCode: null,
                },
              },
            });
          }

          if (op === 'artifact.read') {
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'artifact',
                studyId: body.studyId,
                artifactRef: body.artifactRef,
                encoding: 'base64',
                bytes: runBytes.toString('base64'),
              },
            });
          }

          if (op === 'analysis.request') {
            seenAnalysisConfigHashes.push(body.configHash);
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'analysis',
                value: {
                  analysisId: U2,
                  studyId: U1,
                  profileId: body.profileId,
                  configHash: body.configHash,
                  runIds: body.config.runIds,
                  execution: {
                    jobId: 'job-a1',
                    status: 'queued',
                    phase: null,
                    progress: null,
                  },
                  factsRef: null,
                  errorCode: null,
                },
              },
            });
          }

          if (op === 'comment.append') {
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'comment',
                value: {
                  commentId: 'cmt-1',
                  studyId: U1,
                  reportRevisionId: body.reportRevisionId,
                  reportContentHash: body.expectedContentHash,
                  actorId: U1,
                  clientId: U2,
                  text: body.text,
                  createdAt: T0,
                },
              },
            });
          }

          if (op === 'export.download') {
            const isV6 = sv === 'lca.study-api.v6';
            const fx = isV6 ? fx4 : fx2;
            const projSha = shaHex(fx.projection);
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'exportDownload',
                export: {
                  exportId: fx.expected.exportId,
                  studyId: fx.expected.studyId,
                  reportRevisionId: fx.expected.reportRevisionId,
                  reportContentHash: fx.expected.reportContentHash,
                  finalization: fx.manifest.finalization,
                  generatedAt: fx.manifest.generatedAt,
                  projectionRef: refObj(
                    'reportProjection',
                    isV6 ? 'lca.study-report-view.v3' : 'lca.study-report-view.v1',
                    fx.projection.length,
                    projSha,
                  ),
                  resourcesRef: refObj(
                    'renderResources',
                    isV6 ? 'lca.study-export-manifest.v4' : 'lca.study-export-manifest.v2',
                    10,
                    'a'.repeat(64),
                  ),
                  bundleRef: refObj(
                    'reportExportBundle',
                    isV6 ? 'lca.study-export-bundle.v4' : 'lca.study-export-bundle.v2',
                    fx.bytes.length,
                    shaHex(fx.bytes),
                  ),
                  receipt: fx.receipt,
                },
                encoding: 'base64',
                bytes: fx.bytes.toString('base64'),
              },
            });
          }

          if (op === 'share.download') {
            const projSha = shaHex(fx2.projection);
            return send(200, {
              schemaVersion: sv,
              requestId: rid,
              ok: true,
              data: {
                type: 'download',
                share: {
                  shareId: 'sh-1',
                  studyId: fx2.expected.studyId,
                  reportRevisionId: fx2.expected.reportRevisionId,
                  reportContentHash: fx2.expected.reportContentHash,
                  exportId: fx2.expected.exportId,
                  finalizationId: fx2.manifest.finalization.finalizationId,
                  issuerId: U1,
                  recipientId: U2,
                  disclosurePolicyId: 'lca.study-report-summary-share.v1',
                  disclosureContextHash: 'e'.repeat(64),
                  grantEpoch: 1,
                  status: 'active',
                  createdAt: T0,
                  expiresAt: T1,
                  revokedAt: null,
                  projectionRef: refObj(
                    'reportProjection',
                    'lca.study-report-view.v1',
                    fx2.projection.length,
                    projSha,
                  ),
                  bundleRef: refObj(
                    'reportExportBundle',
                    'lca.study-export-bundle.v2',
                    fx2.bytes.length,
                    shaHex(fx2.bytes),
                  ),
                },
                encoding: 'base64',
                bytes: fx2.bytes.toString('base64'),
              },
            });
          }

          return send(404, {
            schemaVersion: sv,
            requestId: rid,
            ok: false,
            code: 'NOT_FOUND',
            message: 'not found',
            retryable: false,
            issues: [],
          });
        });
      });
      await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
      const { port } = server.address();
      const baseUrl = `http://127.0.0.1:${port}`;
      const tsState = path.join(dir, 'state-ts');
      const rsState = path.join(dir, 'state-rs');
      const mkEnv = (stateDir) => ({
        TIANGONG_LCA_API_BASE_URL: baseUrl,
        TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb_publishable_test',
        TIANGONG_LCA_ACCESS_TOKEN: jwt,
        XDG_STATE_HOME: stateDir,
      });
      const tsEnv = mkEnv(tsState);
      const rsEnv = mkEnv(rsState);
      const normStateAndReqId = (v) => {
        const s = JSON.stringify(v)
          .replaceAll('/state-ts/', '/<STATE>/')
          .replaceAll('/state-rs/', '/<STATE>/');
        const parsed = JSON.parse(s);
        if (parsed && typeof parsed === 'object') {
          if ('requestId' in parsed) parsed.requestId = '<REQ>';
          if (parsed.error?.details?.requestId) parsed.error.details.requestId = '<REQ>';
        }
        return parsed;
      };

      // 3a. capabilities + offline block
      await assertDeepParityAsync(
        ['study', 'capabilities', '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );
      await assertDeepParityAsync(
        ['study', 'capabilities', '--offline', '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );

      // 3b. study create (writes intent.json), duplicate -> STUDY_RECOVERY_REQUIRED, request recover -> ok
      const createInput = path.join(dir, 'create.json');
      writeFileSync(
        createInput,
        JSON.stringify({
          requestId: 'req-create-1',
          idempotencyKey: 'key-create-1',
          scope: { kind: 'personal' },
          title: 'Parity Study',
        }),
      );
      const cr1 = await assertDeepParityAsync(
        ['study', 'create', '--input', createInput, '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );
      const tsIntent = JSON.parse(cr1.tsRes.stdout).intentFile;
      const rsIntent = JSON.parse(cr1.rsRes.stdout).intentFile;
      assert.equal(readFileSync(rsIntent, 'utf8'), readFileSync(tsIntent, 'utf8'));

      await assertDeepParityAsync(
        ['study', 'create', '--input', createInput, '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );
      const tsRec = await runProcessAsync(
        process.execPath,
        [tsBin, 'study', 'request', 'recover', '--intent-file', tsIntent, '--json'],
        dir,
        tsEnv,
      );
      const rsRec = await runProcessAsync(
        rustBin,
        ['study', 'request', 'recover', '--intent-file', rsIntent, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsRec.status, 0, rsRec.stderr);
      assert.equal(tsRec.status, 0, tsRec.stderr);
      assert.deepEqual(
        normStateAndReqId(normDir(JSON.parse(rsRec.stdout))),
        normStateAndReqId(normDir(JSON.parse(tsRec.stdout))),
      );

      // 3c. task wait polling (queued -> completed)
      const taskInput = path.join(dir, 'task.json');
      writeFileSync(taskInput, JSON.stringify({ studyId: U1, resource: { type: 'run', id: U2 } }));
      await assertDeepParityAsync(
        [
          'study',
          'task',
          'wait',
          '--input',
          taskInput,
          '--wait-ms',
          '2000',
          '--poll-ms',
          '10',
          '--json',
        ],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );

      // 3d. artifact download + --force
      const artInput = path.join(dir, 'art.json');
      writeFileSync(
        artInput,
        JSON.stringify({
          studyId: U1,
          artifactRef: refObj('runResult', 'lca.run-result.v1', runBytes.length, shaHex(runBytes)),
        }),
      );
      const tsArtOut = path.join(dir, 'art-ts.bin');
      const rsArtOut = path.join(dir, 'art-rs.bin');
      const normOut = (v) =>
        JSON.parse(
          JSON.stringify(normStateAndReqId(v))
            .replaceAll('/art-ts.bin', '/<ART>')
            .replaceAll('/art-rs.bin', '/<ART>'),
        );
      const tsArt = await runProcessAsync(
        process.execPath,
        [
          tsBin,
          'study',
          'artifact',
          'download',
          '--input',
          artInput,
          '--output',
          tsArtOut,
          '--json',
        ],
        dir,
        tsEnv,
      );
      const rsArt = await runProcessAsync(
        rustBin,
        ['study', 'artifact', 'download', '--input', artInput, '--output', rsArtOut, '--json'],
        dir,
        rsEnv,
      );
      assert.equal(rsArt.status, 0, rsArt.stderr);
      assert.equal(tsArt.status, 0, tsArt.stderr);
      assert.deepEqual(
        normOut(normDir(JSON.parse(rsArt.stdout))),
        normOut(normDir(JSON.parse(tsArt.stdout))),
      );
      assert.deepEqual(readFileSync(rsArtOut), readFileSync(tsArtOut));

      // 3e. v3 analysis request (canonical configHash parity!)
      const anaInput = path.join(dir, 'analysis.json');
      writeFileSync(
        anaInput,
        JSON.stringify({
          requestId: 'req-ana-1',
          idempotencyKey: 'key-ana-1',
          studyId: U1,
          profileId: 'lca.study-analysis-explicit-v1',
          config: {
            schemaVersion: 'lca.study-analysis-config.v1',
            kind: 'contribution',
            runIds: [U1],
          },
        }),
      );
      await assertDeepParityAsync(
        ['study', 'analysis', 'request', '--input', anaInput, '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );
      assert.equal(seenAnalysisConfigHashes.length, 2);
      assert.equal(seenAnalysisConfigHashes[0], seenAnalysisConfigHashes[1]);

      // 3f. v4 comment append (verified actor + clientId binding)
      const cmtInput = path.join(dir, 'comment.json');
      writeFileSync(
        cmtInput,
        JSON.stringify({
          requestId: 'req-cmt-1',
          idempotencyKey: 'key-cmt-1',
          reportRevisionId: U2,
          expectedContentHash: 'a'.repeat(64),
          text: 'Verified comment',
        }),
      );
      await assertDeepParityAsync(
        ['study', 'comment', 'append', '--input', cmtInput, '--json'],
        tsEnv,
        rsEnv,
        normStateAndReqId,
      );

      // 3g. v4 export download + directory verify, share download, and v6 export download (methodProtocol + renderer v3!)
      const expInput = path.join(dir, 'exp-dl.json');
      writeFileSync(expInput, JSON.stringify({ exportId: fx2.expected.exportId }));
      const shInput = path.join(dir, 'sh-dl.json');
      writeFileSync(shInput, JSON.stringify({ shareId: 'sh-1' }));
      const normPubDir = (v, tsName, rsName) =>
        JSON.parse(
          JSON.stringify(normStateAndReqId(v))
            .replaceAll(`/${tsName}/`, '/<OUT>/')
            .replaceAll(`/${rsName}/`, '/<OUT>/'),
        );

      for (const { label, extraArgs, trustFiles } of [
        {
          label: 'exp4',
          extraArgs: ['export', 'download', '--api-version', '4', '--input', expInput],
          trustFiles: f2,
        },
        {
          label: 'sh4',
          extraArgs: ['share', 'download', '--input', shInput],
          trustFiles: f2,
        },
        {
          label: 'exp6',
          extraArgs: ['export', 'download', '--api-version', '6', '--input', expInput],
          trustFiles: f4,
        },
      ]) {
        const tsOut = path.join(dir, `${label}-ts`);
        const rsOut = path.join(dir, `${label}-rs`);
        const tail = [
          '--anchors',
          trustFiles.anchorsPath,
          '--expected',
          trustFiles.expectedPath,
          '--json',
        ];
        const tsDl = await runProcessAsync(
          process.execPath,
          [tsBin, 'study', ...extraArgs, '--output-dir', tsOut, ...tail],
          dir,
          tsEnv,
        );
        const rsDl = await runProcessAsync(
          rustBin,
          ['study', ...extraArgs, '--output-dir', rsOut, ...tail],
          dir,
          rsEnv,
        );
        assert.equal(rsDl.status, 0, `Rust ${label} failed: ${rsDl.stderr}`);
        assert.equal(tsDl.status, 0, `TS ${label} failed: ${tsDl.stderr}`);
        assert.deepEqual(
          normPubDir(normDir(JSON.parse(rsDl.stdout)), `${label}-ts`, `${label}-rs`),
          normPubDir(normDir(JSON.parse(tsDl.stdout)), `${label}-ts`, `${label}-rs`),
          `${label} download JSON mismatch`,
        );
        for (const fname of [
          'export-manifest.json',
          'export-receipt.json',
          'report.html',
          'projection.json',
        ]) {
          assert.deepEqual(
            readFileSync(path.join(rsOut, fname)),
            readFileSync(path.join(tsOut, fname)),
            `${label} published ${fname} bytes mismatch`,
          );
        }
      }

      // Cross-verify Rust-published v6 directory with BOTH TS and Rust!
      const v6DirVerifyArgs = [
        'study',
        'export',
        'verify',
        '--api-version',
        '6',
        '--directory',
        path.join(dir, 'exp6-rs'),
        '--anchors',
        f4.anchorsPath,
        '--expected',
        f4.expectedPath,
        '--offline',
        '--json',
      ];
      const tsDirV = runProcess(process.execPath, [tsBin, ...v6DirVerifyArgs], dir);
      const rsDirV = runProcess(rustBin, v6DirVerifyArgs, dir);
      assert.equal(rsDirV.status, 0, rsDirV.stderr);
      assert.equal(tsDirV.status, 0, tsDirV.stderr);
      assert.deepEqual(normDir(JSON.parse(rsDirV.stdout)), normDir(JSON.parse(tsDirV.stdout)));
    } finally {
      if (server) await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest('Rust CLI dispatches all 14 root command groups natively without Node', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-all14-'));
  try {
    for (const cmd of [
      'setup',
      'calculation',
      'library',
      'report',
      'doctor',
      'auth',
      'dataset',
      'review',
      'study',
      'release',
      'runtime',
      'pcr',
      'validation',
      'admin',
    ]) {
      const res = runProcess(rustBin, [cmd, '--help'], dir, { PATH: '' });
      assert.equal(res.status, 0, `${cmd} --help failed: ${res.stderr}`);
      assert.doesNotMatch(res.stderr, /RUST_COMMAND_NOT_IMPLEMENTED/);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
