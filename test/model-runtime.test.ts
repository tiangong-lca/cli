import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
  existsSync,
  statSync,
  truncateSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { spawnSync } from 'node:child_process';
import {
  modelRuntimeEnvironment,
  modelRuntimeFile,
  readModelRuntime,
  resolveModelRuntime,
  setupModelRuntime,
  validateThreads,
} from '../src/adapters/model-runtime.js';
import { readLocalCalculation } from '../src/adapters/calculation.js';
import { runSetupCommand } from '../src/commands/setup.js';
import { runCalculationCommand } from '../src/commands/calculation.js';
import { executeCli } from '../src/cli.js';
import { CommandInputError } from '../src/shared/command-result.js';
import type { JsonObject } from '../src/application/dataset-types.js';
const capability = {
  schemaVersion: 1,
  status: 'ready',
  profile: 'lca.model-local.v1',
  inputSchema: 'lca.model-input.v1',
  characterization: 'method-defined-sparse',
  methodCount: 25,
};
function fixture(t: { after(fn: () => void): void }) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-runtime-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}
const fakeEngine = ((...args: unknown[]) => {
  assert.equal((args[2] as { env: NodeJS.ProcessEnv }).env.TIANGONG_LCA_ACCESS_TOKEN, undefined);
  assert.equal((args[1] as string[])[0], '--check');
  return { status: 0, stdout: JSON.stringify(capability) };
}) as typeof spawnSync;

test('setup verifies before persistence and selects explicit, environment, saved configuration in order', (t) => {
  const dir = fixture(t);
  const env = { XDG_STATE_HOME: dir, TIANGONG_LCA_ACCESS_TOKEN: 'secret' };
  assert.deepEqual(readModelRuntime(env), {});
  assert.throws(() => resolveModelRuntime({}, env), /Run setup/u);
  const request = { engine: './engine', staticCache: dir };
  assert.equal(setupModelRuntime({ ...request, check: true }, env, fakeEngine).configured, false);
  assert.equal(existsSync(modelRuntimeFile(env)), false);
  assert.equal(setupModelRuntime(request, env, fakeEngine).configured, true);
  assert.equal(resolveModelRuntime({}, env).engine, path.resolve('./engine'));
  assert.equal(
    resolveModelRuntime({ engine: 'explicit' }, { ...env, TIANGONG_LCA_MODEL_ENGINE: 'env' })
      .engine,
    'explicit',
  );
  assert.equal(resolveModelRuntime({}, { ...env, TIANGONG_LCA_MODEL_ENGINE: 'env' }).engine, 'env');
  assert.equal(
    resolveModelRuntime({}, { ...env, TIANGONG_LCA_MODEL_STATIC_CACHE: 'cache' }).staticCache,
    path.resolve('cache'),
  );
  const file = modelRuntimeFile(env);
  if (process.platform !== 'win32') assert.equal(statSync(file).mode & 0o777, 0o600);
  const previous = readFileSync(file, 'utf8');
  for (const report of [
    { status: null, error: new Error('timeout') },
    { status: 1 },
    { status: 0, stdout: 'bad' },
    { status: 0, stdout: '[]' },
    ...[
      { status: 'failed' },
      { profile: 'other' },
      { inputSchema: 'other' },
      { characterization: 'old' },
      { methodCount: 0 },
      { methodCount: 0.5 },
    ].map((v) => ({ status: 0, stdout: JSON.stringify({ ...capability, ...v }) })),
  ]) {
    assert.throws(() =>
      setupModelRuntime(request, env, (() => report) as unknown as typeof spawnSync),
    );
    assert.equal(readFileSync(file, 'utf8'), previous);
  }
  for (const content of [
    'bad',
    '[]',
    '{}',
    '{"schemaVersion":1,"engine":1,"staticCache":"x"}',
    '{"schemaVersion":1,"engine":"x","staticCache":1}',
  ]) {
    writeFileSync(file, content);
    assert.throws(() => readModelRuntime(env), /configuration is invalid/u);
  }
  // Explicit valid replacement can repair a corrupt saved file without first consuming it.
  setupModelRuntime({ engine: 'engine', staticCache: dir }, env, fakeEngine);
  assert.equal(readModelRuntime(env).engine, 'engine');
  setupModelRuntime({ engine: path.resolve('engine'), staticCache: dir }, env, fakeEngine);
  assert.equal(readModelRuntime(env).engine, path.resolve('engine'));
  assert.throws(
    () => setupModelRuntime({ engine: 'nonexistent-engine-for-test', staticCache: dir }, env),
    /check failed/u,
  );
});

function savedRun(dir: string) {
  const write = (name: string, value: unknown) =>
    writeFileSync(path.join(dir, `${name}.json`), JSON.stringify(value));
  const summary = { schemaVersion: 1, status: 'completed', profile: 'lca.model-local.v1' };
  const prepared = {
    profileId: summary.profile,
    modelHash: 'internal',
    numeric: {
      inventoryAxes: [{ flowId: 'f' }],
      methodAxes: [{ methodId: 'm' }],
      views: [{ instanceId: 'p' }],
    },
  };
  const result = {
    profileId: summary.profile,
    modelHash: 'internal',
    preparedArtifactSha256: createHash('sha256').update(JSON.stringify(prepared)).digest('hex'),
    g: [7],
    h: [0],
    x: [1],
  };
  write('summary', summary);
  write('prepared', prepared);
  write('result', result);
  return { write, summary, prepared, result };
}

test('saved calculation joins immutable axes and values without engine, network, or recalculation', (t) => {
  const dir = fixture(t);
  const f = savedRun(dir);
  assert.equal(readLocalCalculation(dir, 'summary').status, 'completed');
  assert.deepEqual(readLocalCalculation(dir, 'lci').items, [{ flowId: 'f', amount: 7 }]);
  assert.deepEqual(readLocalCalculation(dir, 'lcia').items, [{ methodId: 'm', amount: 0 }]);
  assert.deepEqual(readLocalCalculation(dir, 'activities').items, [{ instanceId: 'p', amount: 1 }]);
  for (const change of [{ schemaVersion: 2 }, { status: 'running' }, { profile: 'other' }]) {
    f.write('summary', { ...f.summary, ...change });
    assert.throws(() => readLocalCalculation(dir, 'summary'), /not a completed/u);
  }
  f.write('summary', f.summary);
  for (const change of [
    { profileId: 'other' },
    { modelHash: undefined },
    { modelHash: 'different' },
    { numeric: { ...f.prepared.numeric, inventoryAxes: [{ flowId: 'wrong-flow' }] } },
  ]) {
    f.write('prepared', { ...f.prepared, ...change });
    assert.throws(() => readLocalCalculation(dir, 'lci'), /same calculation/u);
  }
  f.write('prepared', f.prepared);
  f.write('result', { ...f.result, profileId: 'other' });
  assert.throws(() => readLocalCalculation(dir, 'lci'), /same calculation/u);
  for (const g of [undefined, [], [null], ['7']]) {
    f.write('result', { ...f.result, g });
    assert.throws(() => readLocalCalculation(dir, 'lci'), /inconsistent/u);
  }
  f.write('result', f.result);
  const malformed = { ...f.prepared, numeric: { inventoryAxes: undefined } };
  f.write('prepared', malformed);
  f.write('result', {
    ...f.result,
    preparedArtifactSha256: createHash('sha256').update(JSON.stringify(malformed)).digest('hex'),
  });
  assert.throws(() => readLocalCalculation(dir, 'lci'), /inconsistent/u);
  for (const raw of ['invalid', '[]']) {
    writeFileSync(path.join(dir, 'summary.json'), raw);
    assert.throws(() => readLocalCalculation(dir, 'summary'), /Cannot read/u);
  }
  truncateSync(path.join(dir, 'summary.json'), 256 * 1024 * 1024 + 1);
  assert.throws(() => readLocalCalculation(dir, 'summary'), /Cannot read/u);
  rmSync(path.join(dir, 'summary.json'));
  assert.throws(() => readLocalCalculation(dir, 'summary'), /Cannot read/u);
  mkdirSync(path.join(dir, 'summary.json'));
  assert.throws(() => readLocalCalculation(dir, 'summary'), /Cannot read/u);
});

test('setup discovery and errors are truthful and root-routed without authentication', async (t) => {
  const dir = fixture(t);
  const env = { XDG_STATE_HOME: dir };
  const setup = (r: JsonObject) => setupModelRuntime(r, env, fakeEngine);
  for (const args of [
    [],
    ['--json'],
    ['model-calculation', '--help'],
    ['model-calculation', '--help', '--json'],
  ])
    assert.equal((await runSetupCommand(args, setup)).exitCode, 0);
  for (const args of [
    ['unknown'],
    ['model-calculation', '--check', '--check'],
    ['model-calculation', '--bogus'],
  ])
    assert.equal((await runSetupCommand([...args, '--json'], setup)).exitCode, 2);
  assert.equal((await runSetupCommand(['model-calculation', '--json'], setup)).exitCode, 1);
  for (const extra of [[], ['--check']]) {
    const r = await runSetupCommand(
      ['model-calculation', '--engine', 'engine', '--static-cache', dir, '--json', ...extra],
      setup,
    );
    assert.equal(r.exitCode, 0, r.stdout);
    assert.equal(JSON.parse(r.stdout).data.configured, !extra.length);
  }
  const deps = {
    env,
    fetchImpl: async () => {
      throw new Error('Unexpected network');
    },
    dotEnvStatus: { loaded: false, path: '', count: 0 },
  } as Parameters<typeof executeCli>[1];
  assert.equal((await executeCli(['setup', '--help', '--json'], deps)).exitCode, 0);
  assert.equal(
    (
      await executeCli(
        [
          'setup',
          'model-calculation',
          '--engine',
          'nonexistent-test-engine',
          '--static-cache',
          dir,
          '--json',
        ],
        deps,
      )
    ).exitCode,
    1,
  );
});

test('calculation discovery, compact results and complete files preserve saved Run truth', async (t) => {
  const dir = fixture(t);
  savedRun(dir);
  for (const args of [[], ['--json'], ['get', '--help'], ['result', '--help', '--json']])
    assert.equal((await runCalculationCommand(args, readLocalCalculation)).exitCode, 0);
  for (const args of [
    ['unknown'],
    ['get'],
    ['get', '--bogus'],
    ['get', '--dir', dir, '--dir', dir],
    ['result', '--dir', dir, '--kind', 'summary'],
    ['result', '--dir', dir, '--kind', 'bad'],
  ])
    assert.equal(
      (await runCalculationCommand([...args, '--json'], readLocalCalculation)).exitCode,
      2,
    );
  assert.equal(
    (await runCalculationCommand(['get', '--dir', dir, '--json'], readLocalCalculation)).exitCode,
    0,
  );
  assert.equal(
    (await runCalculationCommand(['result', '--dir', dir, '--json'], readLocalCalculation))
      .exitCode,
    0,
  );
  const rows = Array.from({ length: 25 }, (_, i) => ({ amount: i }));
  const read = () => ({ items: rows, outputDirectory: dir });
  const compact = await runCalculationCommand(['result', '--dir', dir, '--json'], read);
  assert.equal(JSON.parse(compact.stdout).data.items.length, 20);
  assert.equal(JSON.parse(compact.stdout).completeness.truncated, true);
  const output = path.join(dir, 'lci.json');
  const complete = await runCalculationCommand(
    ['result', '--dir', dir, '--output', output, '--json'],
    read,
  );
  assert.equal(JSON.parse(complete.stdout).completeness.completeArtifact, true);
  assert.equal(JSON.parse(readFileSync(output, 'utf8')).items.length, 25);
  assert.equal(
    (await runCalculationCommand(['result', '--dir', dir, '--output', output, '--json'], read))
      .exitCode,
    2,
  );
  assert.notEqual(
    (
      await runCalculationCommand(['get', '--dir', dir], () => {
        throw new CommandInputError('FAIL', 'failed', 'precondition');
      })
    ).exitCode,
    0,
  );
  const deps = {
    env: { XDG_STATE_HOME: dir },
    fetchImpl: async () => {
      throw new Error('Unexpected network');
    },
    dotEnvStatus: { loaded: false, path: '', count: 0 },
  } as Parameters<typeof executeCli>[1];
  assert.equal(
    (await executeCli(['calculation', 'get', '--dir', dir, '--json'], deps)).exitCode,
    0,
  );
});

test('calculation command exports contributions and compares two saved Run directories', async (t) => {
  const makeRun = (quantity: number) => {
    const dir = fixture(t);
    const f = savedRun(dir);
    const prepared = {
      ...f.prepared,
      numeric: {
        methodAxes: [{ id: 'climate', version: '1', unit: 'kg' }],
        views: [{ port: { instanceId: '1', exchangeId: '0' } }],
        b: [[2]],
        c: [[3]],
        reference: { flow: { id: 'f', version: '1' }, unit: 'kg', pivot: 1 },
      },
    };
    f.write('prepared', prepared);
    f.write('summary', { ...f.summary, amount: 1 });
    f.write('result', {
      ...f.result,
      preparedArtifactSha256: createHash('sha256').update(JSON.stringify(prepared)).digest('hex'),
      x: [quantity],
      h: [6 * quantity],
      completeLciaScores: true,
    });
    return dir;
  };
  const dir = makeRun(1);
  const scenario = makeRun(2);
  const read = (args: string[]) => runCalculationCommand([...args, '--json'], readLocalCalculation);
  const usage = JSON.parse((await read(['compare', '--help'])).stdout);
  assert.ok(usage.options.includes('--scenario <scenario-run>'));
  const exported = await read(['result', '--dir', dir, '--kind', 'contributions']);
  assert.equal(exported.exitCode, 0, exported.stdout);
  assert.equal(JSON.parse(exported.stdout).data.items[0].amount, 6);
  const comparison = await read(['compare', '--dir', dir, '--scenario', scenario]);
  assert.equal(comparison.exitCode, 0, comparison.stdout);
  assert.deepEqual(JSON.parse(comparison.stdout).data.items[0], {
    method: { id: 'climate', version: '1', unit: 'kg' },
    baseline: 6,
    scenario: 12,
    change: 6,
  });
});

test('runtime environment bounds native thread variables and validates --threads', () => {
  const baseEnv = {
    PATH: '/usr/bin',
    TIANGONG_LCA_ACCESS_TOKEN: 'secret',
    OMP_NUM_THREADS: '32',
    OPENBLAS_NUM_THREADS: '32',
    RAYON_NUM_THREADS: '32',
  };
  const defaulted = modelRuntimeEnvironment(baseEnv);
  assert.equal(defaulted.TIANGONG_LCA_ACCESS_TOKEN, undefined);
  assert.equal(defaulted.OMP_NUM_THREADS, '1');
  assert.equal(defaulted.OPENBLAS_NUM_THREADS, '1');
  assert.equal(defaulted.RAYON_NUM_THREADS, '1');
  const explicit = modelRuntimeEnvironment(baseEnv, 4);
  assert.equal(explicit.OMP_NUM_THREADS, '4');
  assert.equal(explicit.OPENBLAS_NUM_THREADS, '4');
  assert.equal(explicit.RAYON_NUM_THREADS, '4');
  assert.equal(validateThreads(undefined), undefined);
  assert.equal(validateThreads('8'), 8);
  assert.equal(validateThreads(2), 2);
  for (const invalid of [0, -1, 65, 1.5, 'abc', null])
    assert.throws(() => validateThreads(invalid), /integer from 1 to 64/u);
});

test('calculation result supports multi-kind single-load reads, --output, and --output-dir', async (t) => {
  const dir = fixture(t);
  const f = savedRun(dir);
  const prepared = {
    ...f.prepared,
    numeric: {
      inventoryAxes: [{ flowId: 'f' }],
      methodAxes: [{ id: 'climate', version: '1', unit: 'kg' }],
      views: [{ port: { instanceId: '1', exchangeId: '0' } }],
      b: [[2]],
      c: [[3]],
      reference: { flow: { id: 'f', version: '1' }, unit: 'kg', pivot: 1 },
    },
  };
  f.write('prepared', prepared);
  f.write('summary', { ...f.summary, amount: 1 });
  f.write('result', {
    ...f.result,
    preparedArtifactSha256: createHash('sha256').update(JSON.stringify(prepared)).digest('hex'),
    x: [1],
    g: [2],
    h: [6],
    completeLciaScores: true,
  });

  const combined = readLocalCalculation(dir, 'activities,lci,lcia,contributions');
  assert.deepEqual(combined.kinds, ['activities', 'lci', 'lcia', 'contributions']);
  const results = combined.results as Record<string, JsonObject>;
  assert.equal((results.lcia!.items as unknown[]).length, 1);
  assert.equal((results.contributions!.items as JsonObject[])[0]!.amount, 6);

  // Invalid multi-kind selections and conflicting output options fail with exit code 2.
  for (const args of [
    ['result', '--dir', dir, '--kind', 'lci,lci'],
    ['result', '--dir', dir, '--kind', 'lci,bogus'],
    [
      'result',
      '--dir',
      dir,
      '--kind',
      'all',
      '--output',
      path.join(dir, 'a.json'),
      '--output-dir',
      path.join(dir, 'out'),
    ],
  ]) {
    const failed = await runCalculationCommand([...args, '--json'], readLocalCalculation);
    assert.equal(failed.exitCode, 2, failed.stdout);
  }

  // Export all kinds into a new directory.
  const exportDir = path.join(dir, 'exports');
  const exportedAll = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'all', '--output-dir', exportDir, '--json'],
    readLocalCalculation,
  );
  assert.equal(exportedAll.exitCode, 0, exportedAll.stdout);
  const parsedAll = JSON.parse(exportedAll.stdout);
  assert.equal(parsedAll.artifacts.length, 4);
  assert.equal(parsedAll.completeness.completeArtifact, true);
  assert.equal(JSON.parse(readFileSync(path.join(exportDir, 'lcia.json'), 'utf8')).items.length, 1);
  // Existing --output-dir fails closed without leaking the full payload.
  const collision = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'all', '--output-dir', exportDir, '--json'],
    readLocalCalculation,
  );
  assert.equal(collision.exitCode, 1, collision.stdout);
  assert.deepEqual(JSON.parse(collision.stdout).data, {});
  // Empty --output fails closed instead of silently disabling export.
  const emptyOut = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'lci', '--output', '', '--json'],
    readLocalCalculation,
  );
  assert.equal(emptyOut.exitCode, 2, emptyOut.stdout);
  // Partial write failure inside --output-dir cleans up the newly created directory.
  const partialDir = path.join(dir, 'partial-cleanup');
  const failingSecondWrite = (targetDir: string, kind: string) =>
    kind === 'lci,lcia'
      ? {
          execution: 'local',
          outputDirectory: targetDir,
          kinds: ['lci', 'lcia'],
          results: {
            lci: { kind: 'lci', items: [{ amount: 1 }] },
            lcia: {
              kind: 'lcia',
              items: [
                {
                  get bad() {
                    throw new Error('boom');
                  },
                },
              ],
            },
          },
        }
      : {};
  const failedMulti = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'lci,lcia', '--output-dir', partialDir, '--json'],
    failingSecondWrite,
  );
  assert.equal(failedMulti.exitCode, 1, failedMulti.stdout);
  assert.equal(existsSync(partialDir), false);
  assert.equal(JSON.parse(failedMulti.stdout).artifacts.length, 0);

  // Single kind with --output-dir.
  const singleDir = path.join(dir, 'single-export');
  const singleRes = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'lci', '--output-dir', singleDir, '--json'],
    readLocalCalculation,
  );
  assert.equal(singleRes.exitCode, 0, singleRes.stdout);
  assert.equal(JSON.parse(readFileSync(path.join(singleDir, 'lci.json'), 'utf8')).items.length, 1);

  // Multi-kind with --output (single combined file) and stdout truncation (>20 items).
  const many = Array.from({ length: 25 }, (_, i) => ({ amount: i }));
  const mockMany = () => ({
    execution: 'local',
    outputDirectory: dir,
    kinds: ['lci', 'lcia'],
    results: { lci: { kind: 'lci', items: many }, lcia: { kind: 'lcia', items: [{ amount: 1 }] } },
  });
  const trunc = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'lci,lcia', '--json'],
    mockMany,
  );
  assert.equal(trunc.exitCode, 0, trunc.stdout);
  const truncJson = JSON.parse(trunc.stdout);
  assert.equal(truncJson.completeness.truncated, true);
  assert.equal(truncJson.completeness.total, 26);
  assert.equal(truncJson.completeness.returned, 21);
  assert.equal(truncJson.data.results.lci.items.length, 20);
  const combinedFile = path.join(dir, 'combined.json');
  const written = await runCalculationCommand(
    ['result', '--dir', dir, '--kind', 'lci,lcia', '--output', combinedFile, '--json'],
    mockMany,
  );
  assert.equal(written.exitCode, 0, written.stdout);
  const writtenJson = JSON.parse(written.stdout);
  assert.equal(writtenJson.completeness.completeArtifact, true);
  assert.equal(writtenJson.completeness.returned, 0);
  assert.equal(JSON.parse(readFileSync(combinedFile, 'utf8')).results.lci.items.length, 25);
});
