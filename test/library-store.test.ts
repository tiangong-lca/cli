import assert from 'node:assert/strict';
import test from 'node:test';
import { DatabaseSync } from 'node:sqlite';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { executeCli, type CliDeps } from '../src/cli.js';
import {
  buildLibraryLciArtifact,
  inspectLibraryProcess,
  loadTidasFlowContext,
  loadTidasProcessesFromDir,
  parseTidasProcessDocument,
  searchLibraryProcesses,
  UNRESOLVED_FLOW_TYPE,
  upsertLibraryProcesses,
} from '../src/lib/library/store.js';
import { createLibraryPorts } from '../src/adapters/library.js';
import type { DatasetImportLcaReport } from '../src/lib/dataset/import-lca.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const dotEnvStatus = { loaded: false, path: '/unused/.env', count: 0 };
const FLOW_ID = '11111111-1111-4111-8111-111111111111';
const PROC_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';

function makeMinimalProcess(id = PROC_ID, version = '01.00.000') {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: { 'common:UUID': id, name: { baseName: 'Minimal' } },
        quantitativeReference: { referenceToReferenceFlow: '1' },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
      exchanges: {
        exchange: {
          '@dataSetInternalID': '1',
          referenceToFlowDataSet: { '@refObjectId': FLOW_ID, '@version': '01.00.000' },
          exchangeDirection: 'Output',
          meanAmount: 1,
        },
      },
    },
  };
}

function makeMinimalImportReport(outputDir: string): DatasetImportLcaReport {
  const tidasDir = path.join(outputDir, 'tidas');
  mkdirSync(path.join(tidasDir, 'processes'), { recursive: true });
  writeFileSync(path.join(tidasDir, 'processes', 'p.json'), JSON.stringify(makeMinimalProcess()));
  return {
    schema_version: 'tiangong-lca.dataset-import-lca-report.v2',
    status: 'succeeded',
    exit_class: 'success',
    exit_code: 0,
    generated_at_utc: '2026-12-30T00:00:00.000Z',
    input_path: '/tmp/source.zip',
    output_dir: outputDir,
    from_format: 'auto',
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
      status: 'succeeded',
      exit_class: 'success',
      completeness: 'complete',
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
      tidas_dir: tidasDir,
      ilcd_dir: null,
      mapping_csv: null,
      process_bundles_dir: null,
    },
  };
}

test('library store edge cases, error paths, help, and suggestions maintain full coverage', async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'cli-library-edges-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));

  const noNetwork: FetchLike = async () => {
    throw new Error('no network');
  };
  const deps: CliDeps = { env: {}, dotEnvStatus, fetchImpl: noNetwork };

  assert.throws(() => parseTidasProcessDocument({}), /processDataSet/u);
  assert.throws(() => parseTidasProcessDocument({ processDataSet: {} }), /UUID or version/u);

  const emptyProcess = parseTidasProcessDocument({
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': 'empty-proc',
          name: {
            baseName: [
              ' ',
              'First fallback',
              'Second fallback',
              { '@xml:lang': 'en', '#text': 'English one' },
              { '@xml:lang': 'en', '#text': 'English two' },
              { '@xml:lang': 'zh', '#text': '中文一' },
              { '@xml:lang': 'zh', '#text': '中文二' },
            ],
          },
        },
        time: { 'common:referenceYear': Number.NaN },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      exchanges: { exchange: ['skip-non-record'] },
    },
  });
  assert.equal(emptyProcess.name, 'English one');
  assert.equal(emptyProcess.nameZh, '中文一');
  assert.equal(emptyProcess.referenceYear, null);
  assert.equal(emptyProcess.exchanges.length, 0);

  const namelessProcess = parseTidasProcessDocument({
    processDataSet: {
      processInformation: { dataSetInformation: { 'common:UUID': 'nameless-proc' } },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
      },
      exchanges: { exchange: [{}] },
    },
  });
  assert.equal(namelessProcess.name, 'nameless-proc');
  assert.equal(namelessProcess.exchanges[0]!.internalId, '');
  assert.equal(namelessProcess.exchanges[0]!.flowType, UNRESOLVED_FLOW_TYPE);
  assert.equal(namelessProcess.exchanges[0]!.meanAmount, null);
  assert.equal(namelessProcess.exchanges[0]!.resultingAmount, null);

  const noFpTidas = path.join(root, 'no-fp-tidas');
  mkdirSync(path.join(noFpTidas, 'flows'), { recursive: true });
  writeFileSync(
    path.join(noFpTidas, 'flows', 'no-fp.json'),
    JSON.stringify({
      flowDataSet: {
        flowInformation: { dataSetInformation: { 'common:UUID': FLOW_ID } },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
        },
      },
    }),
  );
  const noFpFlow = loadTidasFlowContext(noFpTidas).get(`${FLOW_ID}@01.00.000`);
  assert.equal(noFpFlow?.unitName, '');
  assert.equal(noFpFlow?.flowType, UNRESOLVED_FLOW_TYPE);

  const emptyTidas = path.join(root, 'empty-tidas');
  mkdirSync(path.join(emptyTidas, 'processes'), { recursive: true });
  assert.throws(() => loadTidasProcessesFromDir(emptyTidas), /No TIDAS process JSON files/u);

  const badJsonDir = path.join(root, 'bad-json-tidas');
  mkdirSync(path.join(badJsonDir, 'processes'), { recursive: true });
  writeFileSync(path.join(badJsonDir, 'processes', 'broken.json'), '{');
  assert.throws(() => loadTidasProcessesFromDir(badJsonDir), /Invalid JSON file/u);

  const nonObjectDir = path.join(root, 'non-object-tidas');
  mkdirSync(path.join(nonObjectDir, 'processes'), { recursive: true });
  writeFileSync(path.join(nonObjectDir, 'processes', 'arr.json'), '[]');
  assert.throws(() => loadTidasProcessesFromDir(nonObjectDir), /Expected JSON object/u);

  const invalidRefLib = path.join(root, 'invalid-ref-lib');
  upsertLibraryProcesses(
    invalidRefLib,
    { name: 'invalid-ref', sourceFormat: 'auto', license: 'MIT', allowExport: true },
    [
      emptyProcess,
      {
        ...emptyProcess,
        processId: 'zero-ref',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Elec',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 0,
            resultingAmount: 0,
            unitName: '',
            flowPropertyId: '',
            flowPropertyVersion: '',
            unitGroupId: '',
            unitGroupVersion: '',
            unitInternalId: '0',
            location: '',
            isReference: true,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'no-loc-proc',
        location: '',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: '',
            isReference: true,
          },
          {
            internalId: '2',
            flowId: '22222222-2222-4222-8222-222222222222',
            flowVersion: '01.00.000',
            flowName: 'CO2',
            flowType: 'Elementary flow',
            direction: 'Output',
            meanAmount: 0.5,
            resultingAmount: null,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: '',
            isReference: false,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'upr-proc',
        typeOfDataset: 'Unit process, single operation',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: true,
          },
          {
            internalId: '2',
            flowId: '33333333-3333-4333-8333-333333333333',
            flowVersion: '01.00.000',
            flowName: 'Steel input',
            flowType: 'Product flow',
            direction: 'Input',
            meanAmount: 0.2,
            resultingAmount: 0.2,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: false,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'ref-missing-unit',
        typeOfDataset: 'LCI',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: '',
            flowPropertyId: '',
            flowPropertyVersion: '',
            unitGroupId: '',
            unitGroupVersion: '',
            unitInternalId: '0',
            location: 'CN',
            isReference: true,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'elem-missing-amount',
        typeOfDataset: 'LCI',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: true,
          },
          {
            internalId: '2',
            flowId: '22222222-2222-4222-8222-222222222222',
            flowVersion: '01.00.000',
            flowName: 'CO2',
            flowType: 'Elementary flow',
            direction: 'Output',
            meanAmount: null,
            resultingAmount: null,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: false,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'elem-missing-unit',
        typeOfDataset: 'LCI',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: true,
          },
          {
            internalId: '2',
            flowId: '22222222-2222-4222-8222-222222222222',
            flowVersion: '01.00.000',
            flowName: 'CO2',
            flowType: 'Elementary flow',
            direction: 'Output',
            meanAmount: 0.5,
            resultingAmount: 0.5,
            unitName: '',
            flowPropertyId: '',
            flowPropertyVersion: '',
            unitGroupId: '',
            unitGroupVersion: '',
            unitInternalId: '0',
            location: 'CN',
            isReference: false,
          },
        ],
      },
      {
        ...emptyProcess,
        processId: 'legacy-blank-flowtype',
        typeOfDataset: 'LCI result',
        exchanges: [
          {
            internalId: '1',
            flowId: FLOW_ID,
            flowVersion: '01.00.000',
            flowName: 'Prod',
            flowType: 'Product flow',
            direction: 'Output',
            meanAmount: 1,
            resultingAmount: 1,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: true,
          },
          {
            internalId: '2',
            flowId: '22222222-2222-4222-8222-222222222222',
            flowVersion: '01.00.000',
            flowName: 'Unknown flow',
            flowType: '',
            direction: 'Output',
            meanAmount: 0.5,
            resultingAmount: 0.5,
            unitName: 'kg',
            flowPropertyId: 'fp-mass',
            flowPropertyVersion: '01.00.000',
            unitGroupId: 'ug-mass',
            unitGroupVersion: '01.00.000',
            unitInternalId: '0',
            location: 'CN',
            isReference: false,
          },
        ],
      },
    ],
  );
  // Simulate a pre-fix SQLite row with blank flow_type to prove fail-closed normalization.
  const rawDb = new DatabaseSync(path.join(invalidRefLib, 'library.sqlite'));
  try {
    rawDb
      .prepare(
        `UPDATE exchanges SET flow_type = '' WHERE process_rowid = (
           SELECT rowid FROM processes WHERE process_id = 'legacy-blank-flowtype'
         ) AND is_reference = 0`,
      )
      .run();
  } finally {
    rawDb.close();
  }
  assert.equal(
    inspectLibraryProcess(invalidRefLib, { processId: 'legacy-blank-flowtype' }).exchanges[1]!
      .flowType,
    UNRESOLVED_FLOW_TYPE,
  );
  assert.equal(
    searchLibraryProcesses(invalidRefLib, { query: 'English', limit: 10 }).some(
      (hit) => hit.processId === 'empty-proc' && hit.referenceAmount === null,
    ),
    true,
  );
  const noLocExport = buildLibraryLciArtifact(invalidRefLib, { processId: 'no-loc-proc' });
  assert.equal(noLocExport.artifact.complete, true);
  assert.equal(
    (
      (noLocExport.artifact.data as Record<string, unknown>).items as Array<{
        key: { location: unknown };
      }>
    )[0]!.key.location,
    null,
  );
  assert.throws(
    () => buildLibraryLciArtifact(invalidRefLib, { processId: 'empty-proc' }),
    /lacks a single valid non-zero reference exchange/u,
  );
  assert.throws(
    () => buildLibraryLciArtifact(invalidRefLib, { processId: 'zero-ref' }),
    /lacks a single valid non-zero reference exchange/u,
  );
  assert.throws(
    () => buildLibraryLciArtifact(invalidRefLib, { processId: 'upr-proc' }),
    (error: unknown) =>
      error instanceof Error &&
      'code' in error &&
      error.code === 'LIBRARY_UPR_REQUIRES_SOLVE' &&
      /model_calculate --library-compile/u.test(error.message),
  );
  for (const incompleteId of [
    'ref-missing-unit',
    'elem-missing-amount',
    'elem-missing-unit',
    'legacy-blank-flowtype',
  ]) {
    assert.throws(
      () => buildLibraryLciArtifact(invalidRefLib, { processId: incompleteId }),
      (error: unknown) =>
        error instanceof Error &&
        'code' in error &&
        error.code === 'LIBRARY_LCI_INCOMPLETE_EXCHANGES',
      incompleteId,
    );
  }

  const absentDir = path.join(root, 'absent-lib');
  for (const args of [
    ['library', 'search', '--library-dir', absentDir, '--query', 'test', '--json'],
    ['library', 'inspect', '--library-dir', absentDir, '--process-id', PROC_ID, '--json'],
    [
      'library',
      'export-lci',
      '--library-dir',
      absentDir,
      '--process-id',
      PROC_ID,
      '--output',
      path.join(root, 'x.json'),
      '--json',
    ],
  ]) {
    const res = await executeCli(args, deps);
    assert.equal(res.exitCode, 1, args.join(' '));
    assert.equal(JSON.parse(res.stdout).error.code, 'LIBRARY_NOT_FOUND');
  }

  const missingProc = await executeCli(
    ['library', 'inspect', '--library-dir', invalidRefLib, '--process-id', 'no-such-id', '--json'],
    deps,
  );
  assert.equal(missingProc.exitCode, 1);
  assert.equal(JSON.parse(missingProc.stdout).error.code, 'LIBRARY_PROCESS_NOT_FOUND');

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
  ]) {
    const helpRes = await executeCli(args, deps);
    assert.equal(helpRes.exitCode, 0, args.join(' '));
  }

  const typo = await executeCli(['library', 'serch', '--json'], deps);
  assert.equal(typo.exitCode, 2);
  const typoBody = JSON.parse(typo.stdout);
  assert.equal(typoBody.error.code, 'CAPABILITY_UNSUPPORTED');
  assert.ok(
    typoBody.nextActions.some(
      (action: { command?: string }) =>
        action.command === 'tiangong-lca library search --help --json',
    ),
  );

  for (const args of [
    ['library', 'search', '--library-dir', invalidRefLib, '--query', 'a', '--limit', '0', '--json'],
    [
      'library',
      'search',
      '--library-dir',
      invalidRefLib,
      '--query',
      'a',
      '--limit',
      '101',
      '--json',
    ],
    ['library', 'search', '--library-dir', invalidRefLib, '--query', 'a', '--query', 'b', '--json'],
    ['library', 'search', '--unknown-flag', '--json'],
    ['library', 'pull-tiangong', '--output-dir', root, '--json'],
    ['library', 'pull-tiangong', '--output-dir', root, '--process-id', ' , ', '--json'],
  ]) {
    const bad = await executeCli(args, deps);
    assert.equal(bad.exitCode, 2, args.join(' '));
  }

  const ports = createLibraryPorts({
    env: {},
    fetchImpl: noNetwork,
    convertLca: async () => {
      throw new Error('unexpected crash');
    },
  });
  await assert.rejects(
    ports.importLibrary({
      inputPath: path.join(root, '.'),
      libraryDir: path.join(root, 'err'),
      allowExport: false,
    }),
    /unexpected crash/u,
  );

  const blockerFile = path.join(root, 'blocker-file');
  writeFileSync(blockerFile, 'not a dir');
  const pullPorts = createLibraryPorts({
    env: buildSupabaseTestEnv(),
    fetchImpl: async (input) => {
      const url = String(input);
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      if (url.includes('/processes')) {
        return new Response(
          JSON.stringify([
            {
              id: PROC_ID,
              version: '01.00.000',
              json: {
                ...makeMinimalProcess(),
                processDataSet: {
                  ...makeMinimalProcess().processDataSet,
                  exchanges: {
                    exchange: [
                      makeMinimalProcess().processDataSet.exchanges.exchange,
                      { '@dataSetInternalID': '2', exchangeDirection: 'Output' },
                    ],
                  },
                },
              },
            },
          ]),
          { headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify([]), { headers: { 'content-type': 'application/json' } });
    },
    convertLca: async () => {
      throw new Error('unused');
    },
  });
  await assert.rejects(
    pullPorts.pullTiangongLibrary({
      outputDir: path.join(blockerFile, 'nested'),
      processIds: [PROC_ID],
    }),
  );

  const rootNamePorts = createLibraryPorts({
    env: {},
    fetchImpl: noNetwork,
    convertLca: async (options) => makeMinimalImportReport(options.outputDir),
  });
  const rootNameResult = await rootNamePorts.importLibrary({
    inputPath: path.parse(root).root,
    libraryDir: path.join(root, 'root-name-lib'),
    allowExport: false,
  });
  assert.equal(rootNameResult.library.name, 'imported-library');
});
