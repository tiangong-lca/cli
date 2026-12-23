import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { spawnSync } from 'node:child_process';
import {
  calculationIdentity,
  numericalReferences,
  prepareModel,
} from '../src/application/model-calculation.js';
import {
  prepareModelInput,
  calculateLocalModel,
  canonicalOutputKey,
} from '../src/adapters/model-calculation.js';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { help } from '../src/commands/dataset/help.js';
import {
  type JsonObject,
  datasetWrappers,
  type DatasetType,
} from '../src/application/dataset-types.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';
const ref = (id: string) => ({ '@refObjectId': id, '@version': '1' });
function doc(type: DatasetType, id: string, info: string, extra = {}): JsonObject {
  return {
    [datasetWrappers[type]]: {
      [info]: { dataSetInformation: { 'common:UUID': id } },
      administrativeInformation: { publicationAndOwnership: { 'common:dataSetVersion': '1' } },
      ...extra,
    },
  };
}
const model = () =>
  doc('model', 'm', 'lifeCycleModelInformation', {
    lifeCycleModelInformation: {
      dataSetInformation: { 'common:UUID': 'm' },
      technology: {
        processes: {
          processInstance: [{ referenceToProcess: ref('p') }, { referenceToProcess: ref('b') }],
        },
      },
    },
  });
const process = (id = 'p') =>
  doc('process', id, 'processInformation', {
    exchanges: {
      exchange: [{ referenceToFlowDataSet: ref('f') }, { referenceToFlowDataSet: ref('f') }],
    },
  });
const flow = () =>
  doc('flow', 'f', 'flowInformation', {
    flowInformation: {
      dataSetInformation: { 'common:UUID': 'f' },
      quantitativeReference: { referenceToReferenceFlowProperty: '0' },
    },
    flowProperties: {
      flowProperty: { '@dataSetInternalID': '0', referenceToFlowPropertyDataSet: ref('fp') },
    },
  });
const property = () =>
  doc('flowproperty', 'fp', 'flowPropertiesInformation', {
    flowPropertiesInformation: {
      dataSetInformation: { 'common:UUID': 'fp' },
      quantitativeReference: { referenceToReferenceUnitGroup: ref('u') },
    },
  });
const group = () => doc('unitgroup', 'u', 'unitGroupInformation');
const bg = () => ({
  schemaVersion: 1,
  kind: 'lci',
  complete: true,
  source: { id: 'b', version: '1' },
});
const request = (): JsonObject => ({
  model: { content: model() },
  datasets: [process(), process('b'), flow(), property(), group()].map((content) => ({ content })),
  backgrounds: [{ content: bg() }],
  methods: [{ id: 'method', version: '1' }],
});
const noNetwork = async () => {
  throw new Error('Unexpected network');
};
const preparationPorts = {
  load: async (r: JsonObject) => r.content as JsonObject,
  read: noNetwork,
};

test('preparation closes explicit numerical references and keeps local inputs editable', async () => {
  const r = request();
  const prepared = await prepareModel(r, preparationPorts);
  assert.equal((prepared.datasets as unknown[]).length, 5);
  assert.equal(prepared.amount, 1);
  assert.equal(prepared.schemaVersion, 'lca.model-input.v1');
  assert.equal('hash' in prepared, false);
  assert.deepEqual(numericalReferences('contact', {}), []);
  assert.deepEqual(
    numericalReferences('model', doc('model', 'empty', 'lifeCycleModelInformation')),
    [],
  );
  assert.deepEqual(numericalReferences('process', process()), [
    { type: 'flow', id: 'f', version: '1' },
    { type: 'flow', id: 'f', version: '1' },
  ]);
  const available = new Map(
    [process(), process('b'), flow(), property(), group()].map((v) => [
      calculationIdentity(v).id,
      v,
    ]),
  );
  const reads: string[] = [];
  const remote = await prepareModel(
    {
      ...r,
      datasets: undefined,
      allowRemoteLookup: true,
      amount: 2,
      cutoffs: [],
      limits: { maxDocuments: 6 },
    },
    {
      ...preparationPorts,
      read: async (ref) => {
        reads.push(ref.id);
        return available.get(ref.id)!;
      },
    },
  );
  assert.equal(remote.amount, 2);
  assert.deepEqual(reads, ['p', 'b', 'f', 'fp', 'u']);
  // The background's original unresolvable exchange is irrelevant; only its explicit aggregated LCI is used.
  const b = process('b');
  (b.processDataSet as JsonObject).exchanges = {
    exchange: { referenceToFlowDataSet: ref('do-not-expand') },
  };
  const changed = request();
  (changed.datasets as JsonObject[])[1] = { content: b };
  assert.equal((await prepareModel(changed, preparationPorts)).schemaVersion, 'lca.model-input.v1');
  const withoutBackground = request();
  withoutBackground.backgrounds = undefined;
  assert.equal(
    (await prepareModel(withoutBackground, preparationPorts)).schemaVersion,
    'lca.model-input.v1',
  );
});

test('preparation reports actual incomplete or ambiguous inputs without network fallback', async () => {
  const mutations: Array<(r: JsonObject) => void> = [
    (r) => {
      r.hash = 'unneeded';
    },
    (r) => {
      r.allowRemoteLookup = 'yes';
    },
    (r) => {
      r.methods = {};
    },
    (r) => {
      r.methods = undefined;
    },
    (r) => {
      r.methods = [{ id: 'a', version: 'latest' }];
    },
    (r) => {
      r.methods = [
        { id: 'a', version: '1' },
        { id: 'a', version: '2' },
      ];
    },
    (r) => {
      r.amount = 0;
    },
    (r) => {
      r.amount = Infinity;
    },
    (r) => {
      r.amount = '1';
    },
    (r) => {
      r.limits = { maxDocuments: 0 };
    },
    (r) => {
      r.limits = { maxDocuments: 2 };
    },
    (r) => {
      r.model = { content: process() };
    },
    (r) => {
      r.datasets = [{ content: model() }];
    },
    (r) => {
      r.datasets = [{ content: process() }, { content: process() }];
    },
    (r) => {
      r.datasets = [];
    },
    (r) => {
      r.backgrounds = [{ content: { ...bg(), complete: false } }];
    },
    (r) => {
      r.backgrounds = [{ content: { ...bg(), kind: 'lcia' } }];
    },
    (r) => {
      r.backgrounds = [{ content: { ...bg(), schemaVersion: 2 } }];
    },
    (r) => {
      r.backgrounds = [{ content: bg() }, { content: bg() }];
    },
    (r) => {
      r.backgrounds = [{ content: { ...bg(), source: { id: 'unused', version: '1' } } }];
    },
  ];
  for (const change of mutations) {
    const r = request();
    change(r);
    await assert.rejects(prepareModel(r, preparationPorts));
  }
  await assert.rejects(
    prepareModel(
      { ...request(), datasets: [], allowRemoteLookup: true },
      { ...preparationPorts, read: async () => process('wrong') },
    ),
    /exact requested identity/u,
  );
  await assert.rejects(
    prepareModel(
      { ...request(), datasets: [], limits: { maxDocuments: 1 }, allowRemoteLookup: true },
      preparationPorts,
    ),
    /exceed/u,
  );
  assert.throws(() => calculationIdentity({}), /canonical/u);
  const badFlow = flow();
  const data = badFlow.flowDataSet as JsonObject;
  data.flowProperties = { flowProperty: [] };
  assert.throws(() => numericalReferences('flow', badFlow), /reference FlowProperty/u);
  data.flowProperties = { flowProperty: {} };
  delete (data.flowInformation as JsonObject).quantitativeReference;
  assert.throws(() => numericalReferences('flow', badFlow), /reference FlowProperty/u);
  const bad = process();
  (bad.processDataSet as JsonObject).exchanges = {
    exchange: { referenceToFlowDataSet: { ...ref('f'), '@version': 'latest' } },
  };
  assert.throws(() => numericalReferences('process', bad), /exact versions/u);
});

test('preparation adapter uses relative files and explicit authenticated exact reads only', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-preparation-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(path.join(dir, 'model.json'), JSON.stringify(model()));
  const inputPath = path.join(dir, 'request.json');
  const r = request();
  r.model = { file: 'model.json' };
  assert.equal(
    (await prepareModelInput(r, inputPath, {}, noNetwork)).schemaVersion,
    'lca.model-input.v1',
  );
  await assert.rejects(
    prepareModelInput(
      { ...r, model: { file: 'model.json', content: model() } },
      inputPath,
      {},
      noNetwork,
    ),
    /exactly one/u,
  );
  await assert.rejects(
    prepareModelInput(
      { ...r, model: { remote: { id: 'm', version: 'latest' } } },
      inputPath,
      {},
      noNetwork,
    ),
    /exact remote/u,
  );
  let absent = false;
  const queries: string[] = [];
  const remoteDocs = [model(), process(), process('b'), flow(), property(), group()];
  const fetch = async (url: string) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    const u = new URL(String(url));
    queries.push(u.pathname);
    const id = u.searchParams.get('id')?.replace('eq.', '');
    const content = remoteDocs.find((v) => calculationIdentity(v).id === id)!;
    return new Response(JSON.stringify(absent ? [] : [{ id, version: '1', json: content }]), {
      headers: { 'content-type': 'application/json' },
    });
  };
  const remoteRequest = {
    ...request(),
    model: { remote: { id: 'm', version: '1' } },
    datasets: [],
    allowRemoteLookup: true,
  };
  const result = await prepareModelInput(remoteRequest, inputPath, buildSupabaseTestEnv(), fetch);
  assert.equal((result.datasets as unknown[]).length, 5);
  assert.equal(queries.length, 6);
  absent = true;
  await assert.rejects(
    prepareModelInput(remoteRequest, inputPath, buildSupabaseTestEnv(), fetch),
    /not found or not visible/u,
  );
});

function engineFixture(dir: string, mode = 'ok'): typeof spawnSync {
  return ((
    command: string,
    args: string[],
    options: { env: NodeJS.ProcessEnv; shell: boolean; timeout: number },
  ) => {
    assert.equal(command, 'configured-engine');
    assert.equal(options.shell, false);
    assert.equal(options.env.TIANGONG_LCA_ACCESS_TOKEN, undefined);
    assert.equal(args[0], '--input');
    assert.equal(JSON.parse(readFileSync(args[1]!, 'utf8')).schemaVersion, 'lca.model-input.v1');
    if (mode === 'error') return { status: null, error: new Error('timeout'), stderr: '' };
    if (mode === 'fail')
      return { status: 1, stderr: 'Error: study_unlinked_exchange\nprivate details' };
    if (mode === 'plain') return { status: 1, stderr: 'opaque failure' };
    mkdirSync(dir);
    for (const name of ['input', 'prepared', 'result'])
      writeFileSync(path.join(dir, `${name}.json`), '{}');
    const summary = {
      status: mode === 'status' ? 'failed' : 'completed',
      profile: mode === 'profile' ? 'other' : 'lca.model-local.v1',
      engine: 'tiangong-native',
      engineVersion: '0.1.0',
    };
    if (mode === 'missing') rmSync(path.join(dir, 'result.json'));
    writeFileSync(path.join(dir, 'summary.json'), JSON.stringify(summary));
    return { status: 0, stderr: '', stdout: JSON.stringify(summary) };
  }) as typeof spawnSync;
}

test('local execution snapshots inputs, isolates credentials, respects budgets and retains failures', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-execution-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const input = { schemaVersion: 'lca.model-input.v1' };
  const base = {
    content: input,
    engine: 'configured-engine',
    staticCache: dir,
    outputDir: path.join(dir, 'run'),
  };
  const env = { PATH: processEnvPath(), TIANGONG_LCA_ACCESS_TOKEN: 'test-secret' };
  const r = calculateLocalModel(base, env, engineFixture(String(base.outputDir)));
  assert.equal(r.execution, 'local');
  assert.equal(r.timeoutMs, 120000);
  assert.equal((r.artifacts as unknown[]).length, 4);
  assert.throws(() => calculateLocalModel(base, env), /new output directory/u);
  for (const mode of ['error', 'fail', 'plain', 'status', 'profile', 'missing']) {
    const outputDir = path.join(dir, mode);
    assert.throws(
      () => calculateLocalModel({ ...base, outputDir }, env, engineFixture(outputDir, mode)),
      /did not/u,
    );
  }
  for (const extra of [
    { content: {} },
    { content: { ...input, limits: { maxInputBytes: 1 } } },
    { timeoutMs: 0 },
    { timeoutMs: 2147483648 },
    { content: { ...input, limits: { maxInputBytes: 0 } } },
  ])
    assert.throws(() =>
      calculateLocalModel({ ...base, outputDir: path.join(dir, 'invalid'), ...extra }, env),
    );
  const outputDir = path.join(dir, 'configured');
  assert.equal(
    calculateLocalModel(
      { content: { ...input, limits: { maxInputBytes: 1000 } }, outputDir, timeoutMs: 1000 },
      {
        ...env,
        TIANGONG_LCA_MODEL_ENGINE: 'configured-engine',
        TIANGONG_LCA_MODEL_STATIC_CACHE: dir,
      },
      engineFixture(outputDir),
    ).timeoutMs,
    1000,
  );
  assert.throws(
    () =>
      calculateLocalModel(
        { ...base, outputDir: path.join(dir, 'spawn'), engine: 'definitely-absent-local-engine' },
        env,
      ),
    /did not complete/u,
  );
});
function processEnvPath() {
  return globalThis.process.env.PATH;
}

test('command help, preparation artifacts and calculation completion remain separate', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-command-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ports = createDatasetPorts({}, noNetwork);
  const input = path.join(dir, 'request.json');
  writeFileSync(input, JSON.stringify(request()));
  assert.equal(
    (await runDatasetCommand(['model', 'prepare', '--input', input, '--json'], ports)).exitCode,
    2,
  );
  const prepared = path.join(dir, 'input.json');
  const value = await runDatasetCommand(
    ['model', 'prepare', '--input', input, '--output', prepared, '--json'],
    ports,
  );
  assert.equal(value.exitCode, 0, value.stdout);
  assert.equal(JSON.parse(value.stdout).data.datasetCount, 5);
  assert.equal(JSON.parse(readFileSync(prepared, 'utf8')).schemaVersion, 'lca.model-input.v1');
  const noEngine = await runDatasetCommand(
    [
      'model',
      'calculate',
      '--file',
      prepared,
      '--output-dir',
      path.join(dir, 'missing-engine'),
      '--json',
    ],
    ports,
  );
  assert.equal(noEngine.exitCode, 1);
  ports.operations = async () => ({
    engine: 'native',
    engineVersion: '1',
    outputDirectory: dir,
    artifacts: [],
    files: {},
    status: 'completed',
    completeLciaScores: false,
  });
  assert.equal(
    (
      await runDatasetCommand(
        ['model', 'calculate', '--file', prepared, '--output', prepared, '--force', '--json'],
        ports,
      )
    ).exitCode,
    2,
  );
  const calc = await runDatasetCommand(
    [
      'model',
      'calculate',
      '--file',
      prepared,
      '--output-dir',
      path.join(dir, 'run'),
      '--timeout-ms',
      '2000',
      '--engine',
      'native',
      '--static-cache',
      dir,
      '--json',
    ],
    ports,
  );
  assert.equal(calc.exitCode, 0);
  assert.equal(JSON.parse(calc.stdout).outcome, 'calculation_completed');
  assert.equal(help('model', 'prepare').request != null, true);
  assert.match(help('model', 'calculate').examples[0]!, /--file/u);
  assert.match(help('model', 'prepare').examples[0]!, /--output/u);
});

test('batch local calculation probes capability, isolates threads, validates inputs and supports command flags', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-batch-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const inputPath = path.join(dir, 'input.json');
  writeFileSync(inputPath, JSON.stringify({ schemaVersion: 'lca.model-input.v1' }));
  const batchPath = path.join(dir, 'batch.json');
  const batchManifest = {
    schemaVersion: 'lca.model-batch-input.v1',
    items: [
      { id: 's1', file: 'input.json', outputDir: 'run-1' },
      { id: 's2', file: inputPath, outputDir: path.join(dir, 'run-2'), maxInputBytes: 4096 },
    ],
  };
  writeFileSync(batchPath, JSON.stringify(batchManifest));
  const env = { PATH: processEnvPath(), TIANGONG_LCA_ACCESS_TOKEN: 'secret' };
  const baseReq = {
    batch: batchManifest,
    batchPath,
    engine: 'configured-engine',
    staticCache: dir,
    jobs: 2,
    threads: 3,
    timeoutMs: 5000,
  };

  const writeCompleteRun = (outputDir: string) => {
    mkdirSync(outputDir);
    const summary = {
      schemaVersion: 1,
      status: 'completed',
      profile: 'lca.model-local.v1',
      engine: 'tiangong-native',
      engineVersion: '0.1.0',
    };
    for (const name of ['input', 'prepared', 'result'])
      writeFileSync(path.join(outputDir, `${name}.json`), '{}');
    writeFileSync(path.join(outputDir, 'summary.json'), JSON.stringify(summary));
    return summary;
  };

  const makeBatchExec = (mode = 'ok'): typeof spawnSync =>
    ((_cmd: string, args: string[], options: { env: NodeJS.ProcessEnv; shell: boolean }) => {
      assert.equal(options.shell, false);
      assert.equal(options.env.TIANGONG_LCA_ACCESS_TOKEN, undefined);
      assert.equal(options.env.OMP_NUM_THREADS, mode === 'default-threads' ? '1' : '3');
      assert.equal(options.env.OPENBLAS_NUM_THREADS, mode === 'default-threads' ? '1' : '3');
      assert.equal(options.env.RAYON_NUM_THREADS, mode === 'default-threads' ? '1' : '3');
      if (args[0] === '--describe') {
        if (mode === 'probe-fail') return { status: 1, stdout: '', stderr: '' };
        if (mode === 'probe-bad-json') return { status: 0, stdout: 'not-json', stderr: '' };
        if (mode === 'probe-no-cap') return { status: 0, stdout: JSON.stringify({}), stderr: '' };
        if (mode === 'probe-old')
          return { status: 0, stdout: JSON.stringify({ capabilities: [] }), stderr: '' };
        return { status: 0, stdout: JSON.stringify({ capabilities: { batch: true } }), stderr: '' };
      }
      assert.equal(args[0], '--batch');
      const staged = JSON.parse(readFileSync(args[1]!, 'utf8')) as {
        items: Array<{ id: string; input: string; outputDir: string }>;
      };
      assert.equal(path.dirname(staged.items[0]!.input), path.dirname(args[1]!));
      if (mode === 'bad-stdout')
        return { status: 1, stdout: 'bad', stderr: 'Error: local_batch_incomplete' };
      if (mode === 'no-stderr-code') return { status: 1, stdout: '', stderr: 'opaque' };
      if (mode === 'unknown-stderr-code')
        return { status: 1, stdout: '', stderr: 'Error: example_private_value123' };
      if (mode === 'partial-fail') {
        const s1 = staged.items[0]!;
        const s2 = staged.items[1]!;
        writeCompleteRun(s1.outputDir);
        return {
          status: 1,
          stdout: JSON.stringify({
            schemaVersion: 1,
            status: 'failed',
            profile: 'lca.model-local.v1',
            totalCount: 2,
            completedCount: 1,
            failedCount: 1,
            items: [
              { id: s1.id, status: 'completed', outputDirectory: s1.outputDir },
              {
                id: s2.id,
                status: 'failed',
                outputDirectory: s2.outputDir,
                error: 'study_exact_method_missing: bad',
              },
            ],
          }),
          stderr: 'Error: local_batch_incomplete',
        };
      }
      if (mode === 'partial-unknown-err') {
        const s1 = staged.items[0]!;
        return {
          status: 1,
          stdout: JSON.stringify({
            schemaVersion: 1,
            status: 'failed',
            profile: 'lca.model-local.v1',
            totalCount: 1,
            completedCount: 0,
            failedCount: 1,
            items: [{ id: s1.id, status: 'failed', outputDirectory: s1.outputDir, error: 123 }],
          }),
          stderr: '',
        };
      }
      if (mode === 'missing-items')
        return { status: 0, stdout: JSON.stringify({ status: 'completed' }), stderr: '' };
      if (mode === 'unexpected-output') {
        const wrongOutput = path.join(dir, 'unexpected-run');
        writeCompleteRun(wrongOutput);
        return {
          status: 0,
          stdout: JSON.stringify({
            status: 'completed',
            profile: 'lca.model-local.v1',
            totalCount: 1,
            completedCount: 1,
            failedCount: 0,
            items: [{ id: 's1', status: 'completed', outputDirectory: wrongOutput }],
          }),
          stderr: '',
        };
      }
      if (mode === 'bad-counters') {
        writeCompleteRun(staged.items[0]!.outputDir);
        return {
          status: 0,
          stdout: JSON.stringify({
            status: 'completed',
            profile: 'lca.model-local.v1',
            totalCount: 1,
            completedCount: 0,
            failedCount: 1,
            items: [{ id: 's1', status: 'completed', outputDirectory: staged.items[0]!.outputDir }],
          }),
          stderr: '',
        };
      }
      if (mode === 'bad-summary-json') {
        mkdirSync(staged.items[0]!.outputDir);
        writeFileSync(path.join(staged.items[0]!.outputDir, 'summary.json'), 'not-json');
        return {
          status: 0,
          stdout: JSON.stringify({
            status: 'completed',
            profile: 'lca.model-local.v1',
            totalCount: 1,
            completedCount: 1,
            failedCount: 0,
            items: [{ id: 's1', status: 'completed', outputDirectory: staged.items[0]!.outputDir }],
          }),
          stderr: '',
        };
      }
      if (mode === 'incomplete-item') {
        mkdirSync(staged.items[0]!.outputDir);
        writeFileSync(
          path.join(staged.items[0]!.outputDir, 'summary.json'),
          JSON.stringify({ status: 'completed', profile: 'lca.model-local.v1' }),
        );
        return {
          status: 0,
          stdout: JSON.stringify({
            status: 'completed',
            profile: 'lca.model-local.v1',
            totalCount: 1,
            completedCount: 1,
            failedCount: 0,
            items: [{ id: 's1', status: 'completed', outputDirectory: staged.items[0]!.outputDir }],
          }),
          stderr: '',
        };
      }
      for (const item of staged.items) writeCompleteRun(item.outputDir);
      return {
        status: 0,
        stderr: '',
        stdout: JSON.stringify({
          status: 'completed',
          profile: 'lca.model-local.v1',
          engine: 'tiangong-native',
          engineVersion: '0.1.0',
          totalCount: staged.items.length,
          completedCount: staged.items.length,
          failedCount: 0,
          items: staged.items.map((item) => ({
            id: item.id,
            status: 'completed',
            outputDirectory: item.outputDir,
          })),
        }),
      };
    }) as typeof spawnSync;

  const ok = calculateLocalModel(baseReq, env, makeBatchExec('ok'));
  assert.equal(ok.mode, 'batch');
  assert.equal(ok.jobs, 2);
  assert.equal(ok.threads, 3);
  assert.equal(ok.partialFailure, false);
  assert.equal((ok.artifacts as unknown[]).length, 8);

  const partial = calculateLocalModel(
    {
      ...baseReq,
      batch: {
        schemaVersion: 'lca.model-batch-input.v1',
        items: [
          { id: 'p1', file: inputPath, outputDir: path.join(dir, 'part-1') },
          { id: 'p2', file: inputPath, outputDir: path.join(dir, 'part-2') },
        ],
      },
    },
    env,
    makeBatchExec('partial-fail'),
  );
  assert.equal(partial.status, 'failed');
  assert.equal(partial.partialFailure, true);
  assert.equal((partial.items as JsonObject[])[1]!.error, 'study_exact_method_missing');

  const partialUnknown = calculateLocalModel(
    {
      ...baseReq,
      batch: {
        schemaVersion: 'lca.model-batch-input.v1',
        items: [{ id: 's1', file: inputPath, outputDir: path.join(dir, 'part-unk') }],
      },
    },
    env,
    makeBatchExec('partial-unknown-err'),
  );
  assert.equal((partialUnknown.items as JsonObject[])[0]!.error, 'scenario_failed');

  const defaultRun = calculateLocalModel(
    {
      ...baseReq,
      batchPath: '-',
      jobs: undefined,
      threads: undefined,
      timeoutMs: undefined,
      batch: {
        schemaVersion: 'lca.model-batch-input.v1',
        items: [{ id: 's1', file: inputPath, outputDir: path.join(dir, 'run-stdin') }],
      },
    },
    env,
    makeBatchExec('default-threads'),
  );
  assert.equal(defaultRun.jobs, 1);

  for (const [mode, pattern] of [
    ['probe-fail', /probe failed/u],
    ['probe-bad-json', /invalid capability description/u],
    ['probe-no-cap', /does not support batch/u],
    ['probe-old', /does not support batch/u],
    ['bad-stdout', /local_batch_incomplete/u],
    ['no-stderr-code', /did not complete\./u],
    ['unknown-stderr-code', /did not complete\./u],
    ['missing-items', /did not complete/u],
    ['unexpected-output', /unexpected or duplicate/u],
    ['bad-counters', /counters or profile/u],
    ['bad-summary-json', /did not deliver a complete run/u],
    ['incomplete-item', /did not deliver a complete run/u],
  ] as const) {
    assert.throws(
      () =>
        calculateLocalModel(
          {
            ...baseReq,
            batch: {
              schemaVersion: 'lca.model-batch-input.v1',
              items: [{ id: 's1', file: inputPath, outputDir: path.join(dir, `c-${mode}`) }],
            },
          },
          env,
          makeBatchExec(mode),
        ),
      pattern,
      mode,
    );
  }

  assert.throws(
    () =>
      calculateLocalModel(
        {
          ...baseReq,
          batch: {
            schemaVersion: 'lca.model-batch-input.v1',
            items: [{ id: 's1', file: inputPath, outputDir: path.join(dir, 'c-leak') }],
          },
        },
        env,
        makeBatchExec('unknown-stderr-code'),
      ),
    (err: Error) => !err.message.includes('example_private_value123'),
  );

  const badInputFile = path.join(dir, 'bad-input.json');
  writeFileSync(badInputFile, JSON.stringify({ schemaVersion: 'wrong' }));
  const badJsonFile = path.join(dir, 'bad-json.json');
  writeFileSync(badJsonFile, '{');
  const limitedInputFile = path.join(dir, 'limited-input.json');
  writeFileSync(
    limitedInputFile,
    JSON.stringify({ schemaVersion: 'lca.model-input.v1', limits: { maxInputBytes: 10 } }),
  );
  const existingDir = path.join(dir, 'already');
  mkdirSync(existingDir);
  const notFile = path.join(dir, 'dir-as-input');
  mkdirSync(notFile);
  for (const badBatch of [
    { schemaVersion: 'wrong', items: [] },
    { schemaVersion: 'lca.model-batch-input.v1', items: [] },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'x'.repeat(129), file: inputPath, outputDir: path.join(dir, 'long-id') }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [
        { id: 'dup', file: inputPath, outputDir: path.join(dir, 'd1') },
        { id: 'dup', file: inputPath, outputDir: path.join(dir, 'd2') },
      ],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [
        { id: 'a', file: inputPath, outputDir: path.join(dir, 'same') },
        { id: 'b', file: inputPath, outputDir: path.join(dir, 'same') },
      ],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [
        { id: 'a', file: inputPath, outputDir: path.join(dir, 'same') },
        { id: 'b', file: inputPath, outputDir: path.join(dir, 'same', 'nested') },
      ],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [
        { id: 'a', file: inputPath, outputDir: path.join(dir, 'parent', 'nested') },
        { id: 'b', file: inputPath, outputDir: path.join(dir, 'parent') },
      ],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: inputPath, outputDir: existingDir }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: path.join(dir, 'missing.json'), outputDir: path.join(dir, 'miss') }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: notFile, outputDir: path.join(dir, 'dir-in') }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: badJsonFile, outputDir: path.join(dir, 'bad-json') }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: badInputFile, outputDir: path.join(dir, 'bad-schema') }],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [
        { id: 'a', file: inputPath, outputDir: path.join(dir, 'small-cap'), maxInputBytes: 5 },
      ],
    },
    {
      schemaVersion: 'lca.model-batch-input.v1',
      items: [{ id: 'a', file: limitedInputFile, outputDir: path.join(dir, 'too-big') }],
    },
  ])
    assert.throws(() => calculateLocalModel({ ...baseReq, batch: badBatch }, env));

  assert.equal(
    canonicalOutputKey(path.join(dir, 'MixedCase'), 'darwin'),
    canonicalOutputKey(path.join(dir, 'mixedcase'), 'darwin'),
  );
  assert.notEqual(
    canonicalOutputKey(path.join(dir, 'MixedCase'), 'linux'),
    canonicalOutputKey(path.join(dir, 'mixedcase'), 'linux'),
  );
  const ports = createDatasetPorts({}, noNetwork);
  assert.equal((await runDatasetCommand(['model', 'calculate', '--json'], ports)).exitCode, 2);
  assert.equal(
    (
      await runDatasetCommand(
        ['model', 'calculate', '--file', inputPath, '--batch', batchPath, '--json'],
        ports,
      )
    ).exitCode,
    2,
  );
  assert.equal(
    (
      await runDatasetCommand(
        [
          'model',
          'calculate',
          '--batch',
          batchPath,
          '--output-dir',
          path.join(dir, 'out'),
          '--json',
        ],
        ports,
      )
    ).exitCode,
    2,
  );
  assert.equal(
    (
      await runDatasetCommand(
        [
          'model',
          'calculate',
          '--file',
          inputPath,
          '--output-dir',
          path.join(dir, 'out'),
          '--jobs',
          '2',
          '--json',
        ],
        ports,
      )
    ).exitCode,
    2,
  );
  ports.operations = async () => ({
    engine: 'native',
    engineVersion: '1',
    totalCount: 2,
    completedCount: 2,
    failedCount: 0,
    partialFailure: false,
    artifacts: [],
  });
  const batchCmd = await runDatasetCommand(
    [
      'model',
      'calculate',
      '--batch',
      batchPath,
      '--jobs',
      '2',
      '--threads',
      '2',
      '--timeout-ms',
      '5000',
      '--json',
    ],
    ports,
  );
  assert.equal(batchCmd.exitCode, 0, batchCmd.stdout);
  assert.match(JSON.parse(batchCmd.stdout).summary, /2\/2/u);
  const batchDefaultCmd = await runDatasetCommand(
    ['model', 'calculate', '--batch', batchPath, '--json'],
    ports,
  );
  assert.equal(batchDefaultCmd.exitCode, 0, batchDefaultCmd.stdout);
  ports.operations = async () => ({
    engine: 'native',
    engineVersion: '1',
    totalCount: 2,
    completedCount: 1,
    failedCount: 1,
    partialFailure: true,
    items: [
      { id: 's1', status: 'completed' },
      { id: 's2', status: 'failed' },
    ],
    artifacts: [],
  });
  const partialCmd = await runDatasetCommand(
    ['model', 'calculate', '--batch', batchPath, '--json'],
    ports,
  );
  assert.equal(partialCmd.exitCode, 1, partialCmd.stdout);
  assert.equal(JSON.parse(partialCmd.stdout).outcome, 'calculation_partial_failure');
  const singleThreads = await runDatasetCommand(
    [
      'model',
      'calculate',
      '--file',
      inputPath,
      '--output-dir',
      path.join(dir, 'out-t'),
      '--threads',
      '2',
      '--json',
    ],
    ports,
  );
  assert.equal(singleThreads.exitCode, 0, singleThreads.stdout);
});

test('native input diagnostics retain bounded port identities without forwarding arbitrary stderr or retrying', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-diagnostics-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const messages = [
    'study_connection_direction_mismatch flow=feed version=1 supplier_instance=b supplier_exchange=p supplier_direction=Output supplier_amount=-2e0 supplier_coefficient=-2e0 consumer_instance=a consumer_exchange=i consumer_direction=Input consumer_amount=2e0 consumer_coefficient=-2e0',
    'study_connection_direction_mismatch flow=feed version=1 supplier_instance=b supplier_exchange=p supplier_direction=Output supplier_amount=1.23e-200 supplier_coefficient=1.23e-200 consumer_instance=a consumer_exchange=i consumer_direction=Output consumer_amount=1e+200 consumer_coefficient=1e+200',
    'local_background_reference_missing instance=b reference=p matches=0',
    'local_background_reference_mismatch instance=b reference=p expected_flow=feed expected_version=1 expected_direction=Output actual_flow=other actual_version=2 actual_direction=Input',
    'study_ambiguous_or_missing_exchange_port instance=c flow=feed version=1 direction=Input matches=2',
  ];
  const cases = [
    ...messages.map((message) => ({
      stderr: `Error: ${message}\nprivate details`,
      expected: message,
    })),
    { stderr: `Error: ${messages[0]}\r\nprivate details`, expected: messages[0] },
    { stderr: `Error: ${messages[1]}`, expected: messages[1] },
    {
      stderr:
        'Error: local_background_reference_missing instance=/private/secret reference=p matches=0',
      expected: undefined,
    },
    {
      stderr: `Error: local_background_reference_missing instance=${'x'.repeat(129)} reference=p matches=0`,
      expected: undefined,
    },
    { stderr: `Error: ${messages[0]} token=private-secret`, expected: undefined },
    {
      stderr: `Error: ${messages[0]!.replace('supplier_amount=-2e0', 'supplier_amount=NaN')}`,
      expected: undefined,
    },
    { stderr: `Error: ${messages[0]} private-secret`, expected: undefined },
    {
      stderr: `Error: ${messages[0]!.replace('supplier_coefficient=-2e0', 'supplier_coefficient=1e9999')}`,
      expected: undefined,
    },
    { stderr: 'Error: unknown_failure token=private-secret', expected: undefined },
    { stderr: 'Error: bad-code private-secret', expected: undefined },
  ];
  for (const [index, item] of cases.entries()) {
    let calls = 0;
    const execute = (() => {
      calls++;
      return { status: 1, stderr: item.stderr, stdout: '', pid: 1, output: [], signal: null };
    }) as unknown as typeof spawnSync;
    assert.throws(
      () =>
        calculateLocalModel(
          {
            content: { schemaVersion: 'lca.model-input.v1' },
            engine: 'configured-engine',
            staticCache: dir,
            outputDir: path.join(dir, `run-${index}`),
          },
          { PATH: processEnvPath() },
          execute,
        ),
      (error: unknown) => {
        assert.ok(error instanceof Error);
        if (item.expected) {
          assert.ok(error.message.includes(item.expected));
          assert.match(error.message, /Inspect the named Process/u);
        } else {
          assert.doesNotMatch(error.message, /instance=|Inspect the named Process/u);
        }
        assert.doesNotMatch(
          error.message,
          /private details|private-secret|\/private\/secret|x{129}/u,
        );
        return true;
      },
    );
    assert.equal(calls, 1);
  }
});
