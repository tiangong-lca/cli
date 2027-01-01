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

parityTest('Rust CLI fails explicitly on unimplemented commands without forwarding to Node', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-unimpl-'));
  try {
    const res = runProcess(rustBin, ['setup', 'model-calculation', '--json'], dir, { PATH: '' });
    assert.equal(res.status, 2);
    const body = JSON.parse(res.stderr);
    assert.equal(body.error.code, 'RUST_COMMAND_NOT_IMPLEMENTED');
    assert.equal(res.stdout, res.stderr);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
