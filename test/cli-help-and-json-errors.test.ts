import assert from 'node:assert/strict';
import test from 'node:test';
import { executeCli, type CliDeps } from '../src/cli.js';
import { suggestCommands } from '../src/commands/command-suggestions.js';
import type { FetchLike } from '../src/lib/transport/http.js';

function makeDeps(overrides: Partial<CliDeps> = {}): CliDeps {
  return {
    env: {},
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl: (async () => {
      throw new Error('unexpected network');
    }) as FetchLike,
    ...overrides,
  };
}

test('root --help --json exposes complete commandMetadata and copy-pasteable examples', async () => {
  const reply = await executeCli(['--help', '--json'], makeDeps());
  assert.equal(reply.exitCode, 0);
  assert.equal(reply.stderr, '');
  const manifest = JSON.parse(reply.stdout);

  assert.ok(Array.isArray(manifest.examples));
  assert.ok(manifest.examples.some((cmd: string) => cmd.includes('dataset maintenance plan')));
  assert.ok(manifest.examples.some((cmd: string) => cmd.includes('dataset import-lca convert')));
  assert.ok(manifest.examples.some((cmd: string) => cmd.includes('dataset process admit')));
  assert.ok(manifest.examples.some((cmd: string) => cmd.includes('dataset batch-apply')));

  for (const key of [
    'library',
    'auth',
    'dataset',
    'dataset process admit',
    'dataset batch-apply',
    'dataset maintenance',
    'dataset import-lca',
    'dataset classification',
    'review',
    'study',
    'release',
    'runtime',
    'pcr',
    'validation',
    'admin',
  ]) {
    assert.ok(Object.hasOwn(manifest.commandMetadata, key), `missing commandMetadata.${key}`);
    assert.equal(typeof manifest.commandMetadata[key].description, 'string');
    assert.ok(Array.isArray(manifest.commandMetadata[key].examples));
    assert.ok(manifest.commandMetadata[key].examples.length > 0);
  }
  assert.ok(manifest.commands.dataset.process.includes('admit'));
  assert.ok(Object.hasOwn(manifest.commands.dataset, 'batch-apply'));
  assert.deepEqual(manifest.commands.dataset.maintenance, [
    'plan',
    'apply',
    'verify',
    'clear-account',
  ]);
  assert.deepEqual(manifest.commands.dataset['import-lca'], ['convert']);
});

test('suggestCommands ranks prefix matches and bounded Levenshtein matches deterministically', () => {
  assert.deepEqual(suggestCommands('', ['auth', 'dataset']), []);
  assert.deepEqual(suggestCommands('   ', ['auth', 'dataset']), []);
  assert.deepEqual(suggestCommands('zzzzzzzzzz', ['auth', 'dataset']), []);
  assert.deepEqual(suggestCommands('datset', ['auth', 'dataset', 'review']), ['dataset']);
  assert.deepEqual(suggestCommands('pro', ['process', 'profile', 'flow']), ['process', 'profile']);
  assert.deepEqual(suggestCommands('ab', ['ba', 'ac', 'ad']), ['ac', 'ad', 'ba']);
});

test('unknown non-retired commands include nextActions suggestions and emit JSON to stdout with --json', async () => {
  const rootTypo = await executeCli(['datset', '--json'], makeDeps());
  assert.equal(rootTypo.exitCode, 2);
  const rootBody = JSON.parse(rootTypo.stdout);
  assert.equal(rootBody.error.code, 'UNKNOWN_COMMAND');
  assert.ok(
    rootBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca dataset --help --json',
    ),
  );

  const studyTypo = await executeCli(['stud', '--json'], makeDeps());
  assert.equal(studyTypo.exitCode, 2);
  const studyBody = JSON.parse(studyTypo.stdout);
  assert.ok(
    studyBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca study --help',
    ),
  );

  const datasetSubTypo = await executeCli(['dataset', 'maintenanc', '--json'], makeDeps());
  assert.equal(datasetSubTypo.exitCode, 2);
  const datasetSubBody = JSON.parse(datasetSubTypo.stdout);
  assert.equal(datasetSubBody.error.code, 'UNKNOWN_COMMAND');
  assert.ok(
    datasetSubBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca dataset maintenance --help',
    ),
  );

  const datasetTypeTypo = await executeCli(['dataset', 'proces', '--json'], makeDeps());
  assert.equal(datasetTypeTypo.exitCode, 2);
  const datasetTypeBody = JSON.parse(datasetTypeTypo.stdout);
  assert.ok(
    datasetTypeBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca dataset process --help --json',
    ),
  );

  const authTypo = await executeCli(['auth', 'logn', '--json'], makeDeps());
  assert.equal(authTypo.exitCode, 2);
  const authBody = JSON.parse(authTypo.stdout);
  assert.ok(
    authBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca auth login --help --json',
    ),
  );

  const datasetActionTypo = await executeCli(
    ['dataset', 'process', 'valdate', '--json'],
    makeDeps(),
  );
  assert.equal(datasetActionTypo.exitCode, 2);
  const datasetActionBody = JSON.parse(datasetActionTypo.stdout);
  assert.ok(
    datasetActionBody.nextActions.some(
      (a: { command?: string }) =>
        a.command === 'tiangong-lca dataset process validate --help --json',
    ),
  );

  const reviewTypo = await executeCli(['review', 'submt', '--json'], makeDeps());
  assert.equal(reviewTypo.exitCode, 2);
  const reviewBody = JSON.parse(reviewTypo.stdout);
  assert.ok(
    reviewBody.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca review submit --help --json',
    ),
  );

  const maintTypo = await executeCli(['dataset', 'maintenance', 'plna', '--json'], makeDeps());
  assert.equal(maintTypo.exitCode, 2);
  const maintBody = JSON.parse(maintTypo.stdout);
  assert.equal(maintBody.error.code, 'DATASET_MAINTENANCE_ACTION_INVALID');
  assert.ok(
    maintBody.error.details.nextActions.some(
      (a: { command?: string }) => a.command === 'tiangong-lca dataset maintenance plan --help',
    ),
  );
});

test('active commands emit structured JSON errors to stdout when --json is passed while preserving retired contracts', async () => {
  for (const [args, expectedCode] of [
    [['study', 'create', '--json'], 'STUDY_INPUT_REQUIRED'],
    [['dataset', 'maintenance', 'plan', '--json'], 'DATASET_MAINTENANCE_SCOPE_REQUIRED'],
    [['release', 'current', '--timeout-ms', '0', '--json'], 'INVALID_TIMEOUT'],
    [['validation', 'run', '--bad-flag', '--json'], 'INVALID_ARGS'],
    [['admin', 'embedding-run', '--bad-flag', '--json'], 'INVALID_ARGS'],
    [['dataset', 'import-lca', 'unknown', '--json'], 'DATASET_IMPORT_LCA_ACTION_INVALID'],
  ] as const) {
    const res = await executeCli([...args], makeDeps());
    assert.notEqual(res.exitCode, 0, args.join(' '));
    const parsed = JSON.parse(res.stdout);
    assert.equal(parsed.error.code, expectedCode, args.join(' '));
  }

  // Separator guard: --json after `--` belongs to child argv, not CLI outer --json.
  const separated = await executeCli(
    ['dataset', 'maintenance', 'plan', '--', '--json'],
    makeDeps(),
  );
  assert.equal(separated.exitCode, 2);
  assert.equal(separated.stdout, '');
  assert.equal(JSON.parse(separated.stderr).error.code, 'INVALID_ARGS');
});
