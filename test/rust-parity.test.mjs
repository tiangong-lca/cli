import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { loadTidasProcessesFromDir, upsertLibraryProcesses } from '../src/lib/library/store.js';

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

parityTest('Rust CLI fails explicitly on unimplemented commands without forwarding to Node', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-unimpl-'));
  try {
    for (const args of [
      ['review', 'list', '--json'],
      ['dataset', 'process', 'get', '--json'],
    ]) {
      const res = runProcess(rustBin, args, dir, { PATH: '' });
      assert.equal(res.status, 2);
      const body = JSON.parse(res.stderr);
      assert.equal(body.error.code, 'RUST_COMMAND_NOT_IMPLEMENTED');
      assert.equal(res.stdout, res.stderr);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
