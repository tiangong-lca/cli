import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, mkdirSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { spawnSync } from 'node:child_process';
import { preflightLocalModel } from '../src/adapters/model-calculation.js';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { help } from '../src/commands/dataset/help.js';
import { executeCli } from '../src/cli.js';
import { shellArgument } from '../src/shared/command-continuation.js';
import type { FetchLike } from '../src/lib/transport/http.js';

const noNetwork: FetchLike = async () => {
  throw new Error('preflight must not use network');
};

function makeReadyStdout() {
  return JSON.stringify({
    schemaVersion: 1,
    status: 'ready',
    engine: 'tiangong-native',
    engineVersion: '0.2.0',
    profile: 'lca.model-local.v1',
    amount: 1,
    report: {
      processCount: 2,
      viewCount: 2,
      inventoryCount: 5,
      methodCount: 1,
      nonzeroCount: 8,
      maxResidual: 1e-15,
      unmatchedByMethod: [
        {
          methodId: '11111111-1111-4111-8111-111111111111',
          methodVersion: '01.00.000',
          characterizedCount: 4,
          unmatchedCount: 1,
          unmatchedFlowIds: ['22222222-2222-4222-8222-222222222222'],
          truncated: false,
        },
      ],
    },
    blockers: [],
    capabilities: { batch: true, indexedCache: true, preflight: true, verifyFull: true },
  });
}

function makeBlockedStdout() {
  return JSON.stringify({
    schemaVersion: 1,
    status: 'blocked',
    engine: 'tiangong-native',
    engineVersion: '0.2.0',
    profile: 'lca.model-local.v1',
    blockers: [
      {
        code: 'study_unlinked_exchange',
        message: 'study_unlinked_exchange: missing provider for flow',
      },
    ],
    capabilities: { batch: true, indexedCache: true, preflight: true, verifyFull: true },
  });
}

test('preflightLocalModel invokes model_calculate --preflight without creating Run directories and parses ready/blocked/error states', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-preflight-adapter-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const inputFile = path.join(dir, 'input.json');
  writeFileSync(inputFile, JSON.stringify({ schemaVersion: 'lca.model-input.v1' }));
  const subDir = path.join(dir, 'not-a-file');
  mkdirSync(subDir);

  const env = {
    PATH: process.env.PATH,
    TIANGONG_LCA_ACCESS_TOKEN: 'secret-must-not-leak',
  };

  const ready = preflightLocalModel(
    {
      inputPath: inputFile,
      engine: 'configured-engine',
      staticCache: dir,
      timeoutMs: 5000,
      maxInputBytes: 2048,
    },
    env,
    ((command: string, args: string[], options: { shell: boolean; env: NodeJS.ProcessEnv }) => {
      assert.equal(command, 'configured-engine');
      assert.equal(options.shell, false);
      assert.equal(options.env.TIANGONG_LCA_ACCESS_TOKEN, undefined);
      assert.deepEqual(args, [
        '--preflight',
        '--input',
        inputFile,
        '--static-cache',
        dir,
        '--max-input-bytes',
        '2048',
      ]);
      return { status: 0, stdout: makeReadyStdout(), stderr: '' };
    }) as typeof spawnSync,
  );
  assert.equal(ready.status, 'ready');
  assert.equal(ready.execution, 'local');
  assert.equal(ready.timeoutMs, 5000);
  assert.equal(ready.maxInputBytes, 2048);
  assert.equal(ready.runDirectoryCreated, false);
  assert.equal(
    ((ready.report as Record<string, unknown>).unmatchedByMethod as unknown[]).length,
    1,
  );
  assert.deepEqual(readdirSync(dir).sort(), ['input.json', 'not-a-file']);

  const blocked = preflightLocalModel(
    { inputPath: inputFile, engine: 'configured-engine', staticCache: dir },
    env,
    (() => ({
      status: 1,
      stdout: makeBlockedStdout(),
      stderr: 'Error: local_preflight_blocked',
    })) as unknown as typeof spawnSync,
  );
  assert.equal(blocked.status, 'blocked');
  assert.equal(blocked.timeoutMs, 120000);
  assert.equal(blocked.maxInputBytes, 4 * 1024 * 1024);
  assert.equal(blocked.runDirectoryCreated, false);
  assert.equal((blocked.blockers as unknown[]).length, 1);

  // Invalid inputs.
  assert.throws(
    () =>
      preflightLocalModel(
        {
          inputPath: path.join(dir, 'missing.json'),
          engine: 'configured-engine',
          staticCache: dir,
        },
        env,
      ),
    /not found or not a regular file/u,
  );
  assert.throws(
    () =>
      preflightLocalModel(
        { inputPath: subDir, engine: 'configured-engine', staticCache: dir },
        env,
      ),
    /not found or not a regular file/u,
  );
  assert.throws(
    () =>
      preflightLocalModel(
        { inputPath: inputFile, engine: 'configured-engine', staticCache: dir, timeoutMs: 0 },
        env,
      ),
    /timeout-ms/u,
  );

  // Runtime/protocol failures.
  for (const [label, result, pattern] of [
    [
      'spawn-error',
      { status: null, error: new Error('ENOENT'), stdout: '', stderr: '' },
      /did not complete\./u,
    ],
    [
      'known-stderr',
      { status: 1, stdout: 'not-json', stderr: 'Error: local_input_schema' },
      /local_input_schema/u,
    ],
    ['ready-nonzero', { status: 1, stdout: makeReadyStdout(), stderr: '' }, /did not complete\./u],
    [
      'unknown-status',
      { status: 0, stdout: JSON.stringify({ status: 'other', blockers: [] }), stderr: '' },
      /did not complete\./u,
    ],
  ] as const) {
    assert.throws(
      () =>
        preflightLocalModel(
          { inputPath: inputFile, engine: 'configured-engine', staticCache: dir },
          env,
          (() => result) as unknown as typeof spawnSync,
        ),
      pattern,
      label,
    );
  }

  // Default spawnSync path fails cleanly on absent engine.
  assert.throws(
    () =>
      preflightLocalModel(
        { inputPath: inputFile, engine: 'definitely-absent-preflight-engine', staticCache: dir },
        env,
      ),
    /did not complete/u,
  );
});

test('dataset model preflight command surfaces ready, blocked, help, and invalid arguments', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'model-preflight-cmd-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const inputFile = path.join(dir, 'input.json');
  writeFileSync(inputFile, JSON.stringify({ schemaVersion: 'lca.model-input.v1' }));

  const ports = createDatasetPorts({}, noNetwork);
  // Real adapter wiring check (unconfigured runtime returns environment exit 1).
  const unconfigured = await runDatasetCommand(
    ['model', 'preflight', '--input', inputFile, '--json'],
    ports,
  );
  assert.equal(unconfigured.exitCode, 1);
  assert.equal(JSON.parse(unconfigured.stdout).error.code, 'MODEL_RUNTIME_NOT_CONFIGURED');

  // Ready via mocked operations port (explicit runtime flags + spaces + --offline preserved in Next continuation).
  const spacedDir = path.join(dir, 'my study dir');
  mkdirSync(spacedDir, { recursive: true });
  const spacedInput = path.join(spacedDir, 'my input.json');
  writeFileSync(spacedInput, JSON.stringify({ schemaVersion: 'lca.model-input.v1' }));
  const spacedEngine = path.join(spacedDir, 'my engine', 'model_calculate');
  const spacedCache = path.join(spacedDir, 'lcia cache');
  ports.operations = async (op) => {
    assert.equal(op.type, 'model');
    assert.equal(op.action, 'preflight');
    assert.equal(op.request.engine, spacedEngine);
    assert.equal(op.request.staticCache, spacedCache);
    assert.equal(op.request.timeoutMs, 3000);
    assert.equal(op.request.maxInputBytes, 1024);
    return {
      ...JSON.parse(makeReadyStdout()),
      execution: 'local',
      inputPath: spacedInput,
      runDirectoryCreated: false,
    };
  };
  const readyRes = await runDatasetCommand(
    [
      'model',
      'preflight',
      '--input',
      spacedInput,
      '--engine',
      spacedEngine,
      '--static-cache',
      spacedCache,
      '--timeout-ms',
      '3000',
      '--max-input-bytes',
      '1024',
      '--json',
    ],
    ports,
    undefined,
    true,
  );
  assert.equal(readyRes.exitCode, 0);
  const readyBody = JSON.parse(readyRes.stdout);
  assert.equal(readyBody.status, 'completed');
  assert.equal(readyBody.outcome, 'preflight_ready');
  assert.equal(readyBody.completeness.runDirectoryCreated, false);
  assert.equal(readyBody.data.report.unmatchedByMethod.length, 1);
  const nextCommand: string = readyBody.nextActions[0].command;
  assert.equal(
    nextCommand,
    `tiangong-lca --offline dataset model calculate --file ${shellArgument(spacedInput)} --engine ${shellArgument(spacedEngine)} --static-cache ${shellArgument(spacedCache)} --timeout-ms ${shellArgument('3000')} --output-dir run-1 --json`,
  );
  assert.equal(nextCommand.includes('--max-input-bytes'), false);

  // Ready with minimal flags omits optional flags and --offline from Next continuation.
  ports.operations = async (op) => {
    assert.equal(op.request.engine, undefined);
    assert.equal(op.request.staticCache, undefined);
    assert.equal(op.request.timeoutMs, undefined);
    return {
      ...JSON.parse(makeReadyStdout()),
      execution: 'local',
      inputPath: inputFile,
      runDirectoryCreated: false,
    };
  };
  const minimalReady = await runDatasetCommand(
    ['model', 'preflight', '--input', inputFile, '--json'],
    ports,
  );
  assert.equal(minimalReady.exitCode, 0);
  assert.equal(
    JSON.parse(minimalReady.stdout).nextActions[0].command,
    `tiangong-lca dataset model calculate --file ${shellArgument(inputFile)} --output-dir run-1 --json`,
  );

  // Blocked via mocked operations port returns non-zero exit code 1.
  ports.operations = async () => ({
    ...JSON.parse(makeBlockedStdout()),
    execution: 'local',
    inputPath: inputFile,
    runDirectoryCreated: false,
  });
  const blockedRes = await runDatasetCommand(
    ['model', 'preflight', '--input', inputFile, '--json'],
    ports,
  );
  assert.equal(blockedRes.exitCode, 1);
  const blockedBody = JSON.parse(blockedRes.stdout);
  assert.equal(blockedBody.status, 'failed');
  assert.equal(blockedBody.outcome, 'preflight_blocked');
  assert.equal(blockedBody.error.code, 'CALCULATION_PREFLIGHT_BLOCKED');
  assert.equal(blockedBody.data.blockers[0].code, 'study_unlinked_exchange');

  // Invalid args rejected with exit 2.
  assert.equal((await runDatasetCommand(['model', 'preflight', '--json'], ports)).exitCode, 2);
  assert.equal(
    (
      await runDatasetCommand(
        [
          'model',
          'preflight',
          '--input',
          inputFile,
          '--output',
          path.join(dir, 'out.json'),
          '--json',
        ],
        ports,
      )
    ).exitCode,
    2,
  );

  // Help text & machine help (including under --offline).
  const cliHelp = await executeCli(
    ['--offline', 'dataset', 'model', 'preflight', '--help', '--json'],
    {
      env: {},
      dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
      fetchImpl: noNetwork,
    },
  );
  assert.equal(cliHelp.exitCode, 0);
  const helpJson = JSON.parse(cliHelp.stdout);
  assert.equal(helpJson.command, 'dataset model preflight');
  assert.ok(helpJson.options.includes('max-input-bytes'));
  assert.match(help('model', 'preflight').examples[0]!, /--input/u);
});
