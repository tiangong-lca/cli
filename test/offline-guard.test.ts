import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { executeCli, type CliDeps } from '../src/cli.js';
import { composeCliDeps } from '../src/cli-composition.js';
import { extractOfflineFlag, usesTaskEnvironment } from '../src/commands/root-arguments.js';
import {
  assertOnlineFetch,
  createOfflineFetchGuard,
  getJson,
  type FetchLike,
} from '../src/lib/transport/http.js';
import { buildSupabaseTestEnv } from './helpers/supabase-auth.js';

const dotEnvStatus = { loaded: false, path: '/unused/.env', count: 0 };

test('extractOfflineFlag strips --offline before -- without mutating child arguments', () => {
  assert.deepEqual(extractOfflineFlag(['doctor', '--json']), {
    argv: ['doctor', '--json'],
    offline: false,
  });
  assert.deepEqual(extractOfflineFlag(['--offline', 'doctor', '--json']), {
    argv: ['doctor', '--json'],
    offline: true,
  });
  assert.deepEqual(extractOfflineFlag(['--json', '--offline', 'library', 'search']), {
    argv: ['--json', 'library', 'search'],
    offline: true,
  });
  assert.deepEqual(extractOfflineFlag(['runtime', 'exec', '--', 'child', '--offline']), {
    argv: ['runtime', 'exec', '--', 'child', '--offline'],
    offline: false,
  });
  assert.deepEqual(
    extractOfflineFlag(['--offline', 'runtime', 'exec', '--', 'child', '--offline']),
    {
      argv: ['runtime', 'exec', '--', 'child', '--offline'],
      offline: true,
    },
  );
  assert.equal(usesTaskEnvironment(['--offline', 'runtime', 'describe']), false);
  assert.equal(usesTaskEnvironment(['--offline', 'doctor']), true);
});

test('createOfflineFetchGuard and composeCliDeps fail closed before invoking underlying fetch', async () => {
  let fetchCalls = 0;
  const spyFetch: FetchLike = async () => {
    fetchCalls += 1;
    throw new Error('underlying fetch must never run');
  };

  assertOnlineFetch(spyFetch);

  const guarded = createOfflineFetchGuard();
  assert.throws(
    () => assertOnlineFetch(guarded),
    (error: unknown) =>
      error instanceof Error &&
      'code' in error &&
      error.code === 'CLI_OFFLINE_NETWORK_BLOCKED' &&
      'exitCode' in error &&
      error.exitCode === 69,
  );
  await assert.rejects(
    getJson({ url: 'https://example.test/api', headers: {}, timeoutMs: 1000, fetchImpl: guarded }),
    (error: unknown) =>
      error instanceof Error &&
      'code' in error &&
      error.code === 'CLI_OFFLINE_NETWORK_BLOCKED' &&
      'exitCode' in error &&
      error.exitCode === 69,
  );

  const composed = composeCliDeps({
    env: {},
    dotEnvStatus,
    fetchImpl: spyFetch,
    offline: true,
  });
  assert.equal(composed.offline, true);
  await assert.rejects(
    composed.fetchImpl('https://example.test/never'),
    /Network access is blocked in --offline mode/u,
  );
  assert.equal(fetchCalls, 0);
});

test('--offline allows local commands and fails closed with CLI_OFFLINE_NETWORK_BLOCKED and 0 fetch calls on remote commands', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-offline-guard-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  let fetchCalls = 0;
  const spyFetch: FetchLike = async () => {
    fetchCalls += 1;
    return new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } });
  };
  const baseDeps: CliDeps = {
    env: buildSupabaseTestEnv(),
    dotEnvStatus,
    fetchImpl: spyFetch,
  };

  // Local commands succeed under --offline.
  const helpReply = await executeCli(['--offline', '--help', '--json'], baseDeps);
  assert.equal(helpReply.exitCode, 0);
  const manifest = JSON.parse(helpReply.stdout);
  assert.ok(manifest.globalOptions['--offline']);

  const doctorLocal = await executeCli(['--offline', 'doctor', '--json'], baseDeps);
  assert.equal(doctorLocal.exitCode, 0);
  assert.equal(JSON.parse(doctorLocal.stdout).status, 'completed');

  // Remote dataset read fails closed with CLI_OFFLINE_NETWORK_BLOCKED and 0 fetch calls.
  const processId = '66666666-6666-4666-8666-666666666666';
  const datasetRead = await executeCli(
    [
      '--offline',
      'dataset',
      'process',
      'get',
      '--id',
      processId,
      '--version',
      '00.00.001',
      '--json',
    ],
    baseDeps,
  );
  assert.equal(datasetRead.exitCode, 69);
  const datasetBody = JSON.parse(datasetRead.stdout);
  assert.equal(datasetBody.error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');
  assert.equal(datasetBody.error.category, 'environment');
  assert.match(datasetBody.error.message, /--offline/u);

  // library pull-tiangong fails closed whether --offline is leading, trailing, or injected via deps.
  for (const [args, extra] of [
    [
      [
        '--offline',
        'library',
        'pull-tiangong',
        '--output-dir',
        dir,
        '--process-id',
        processId,
        '--json',
      ],
      {},
    ],
    [
      [
        'library',
        'pull-tiangong',
        '--output-dir',
        dir,
        '--process-id',
        processId,
        '--offline',
        '--json',
      ],
      {},
    ],
    [
      ['library', 'pull-tiangong', '--output-dir', dir, '--process-id', processId, '--json'],
      { offline: true },
    ],
  ] as const) {
    const pulled = await executeCli([...args], { ...baseDeps, env: {}, ...extra });
    assert.equal(pulled.exitCode, 69, args.join(' '));
    const pulledBody = JSON.parse(pulled.stdout);
    assert.equal(pulledBody.error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');
  }

  // doctor --online fails closed under --offline.
  const doctorOnline = await executeCli(['--offline', 'doctor', '--online', '--json'], baseDeps);
  assert.equal(doctorOnline.exitCode, 69);
  assert.equal(JSON.parse(doctorOnline.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');

  assert.equal(fetchCalls, 0);
});
