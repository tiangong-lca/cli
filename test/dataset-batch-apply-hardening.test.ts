import assert from 'node:assert/strict';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { createRequire, syncBuiltinESMExports } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli, type CliDeps } from '../src/cli.js';
import { createDatasetBatchApplyPorts } from '../src/adapters/dataset-batch-apply.js';
import {
  executeDatasetBatchApply,
  type BatchCheckpointEntry,
  type DatasetBatchApplyPorts,
} from '../src/application/dataset-batch-apply.js';
import { __testInternals as sessionInternals } from '../src/lib/auth/supabase-session.js';
import { lockPathForState, withStateFileLock } from '../src/lib/locks/state-lock.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { CliError } from '../src/shared/errors.js';
import { buildSupabaseTestEnv } from './helpers/supabase-auth.js';

const require = createRequire(import.meta.url);
const mutableFs = require('node:fs') as typeof import('node:fs');

const USER_ID = '11111111-1111-4111-8111-111111111111';
const CLIENT_ID = '22222222-2222-4222-8222-222222222222';
const PROJECT = 'https://example.supabase.co';
const ID_1 = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const ID_2 = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const ID_3 = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const VER = '01.00.000';

function contactDoc(id: string, name: string) {
  return {
    contactDataSet: {
      contactInformation: {
        dataSetInformation: {
          'common:UUID': id,
          'common:shortName': [{ '@xml:lang': 'en', '#text': name }],
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': VER },
      },
    },
  };
}

function modelDoc(id: string, name: string) {
  return {
    lifeCycleModelDataSet: {
      lifeCycleModelInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: { baseName: [{ '@xml:lang': 'en', '#text': name }] },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': VER },
      },
    },
  };
}

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function makeDeps(fetchImpl: FetchLike, envOverrides: NodeJS.ProcessEnv = {}): CliDeps {
  return {
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'batch-hardening-token',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
      ...envOverrides,
    }),
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl,
  };
}

test('batch-apply model save checks expectedJsonOrdered before dispatch, preserves json_tg metadata, and reports casEnforced=false', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-batch-model-save-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const beforeModel = modelDoc(ID_1, 'Model Before');
  const afterModel = modelDoc(ID_1, 'Model After');
  const staleExpected = modelDoc(ID_1, 'Stale Expected');
  const existingJsonTg = {
    xflow: { nodes: [], edges: [] },
    submodels: [],
    canvasViewport: { zoom: 1.5, x: 42, y: 84 },
  };
  const postedBundles: Array<Record<string, unknown>> = [];

  const manifestOk = path.join(dir, 'model-save-ok.json');
  writeFileSync(
    manifestOk,
    JSON.stringify({
      operations: [
        {
          operationId: 'model-save-1',
          type: 'model',
          operation: 'save',
          content: afterModel,
          expectedJsonOrdered: beforeModel,
        },
      ],
    }),
  );

  const okRes = await executeCli(
    ['dataset', 'batch-apply', '--manifest', manifestOk, '--json'],
    makeDeps(async (url, init) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      if (url.includes('/rest/v1/lifecyclemodels')) {
        return jsonRes([
          {
            id: ID_1,
            version: VER,
            user_id: USER_ID,
            state_code: 0,
            modified_at: '2026-12-07T00:00:00Z',
            json: beforeModel,
            json_tg: existingJsonTg,
          },
        ]);
      }
      if (url.includes('/functions/v1/save_lifecycle_model_bundle')) {
        postedBundles.push(JSON.parse(String(init?.body)) as Record<string, unknown>);
        return jsonRes({ ok: true, modelId: ID_1, version: VER });
      }
      throw new Error(`unexpected URL: ${url}`);
    }),
  );

  assert.equal(okRes.exitCode, 0, okRes.stdout);
  assert.equal(postedBundles.length, 1);
  const savedParent = postedBundles[0]!.parent as { jsonTg: Record<string, unknown> };
  assert.deepEqual(savedParent.jsonTg.canvasViewport, existingJsonTg.canvasViewport);
  const okBody = JSON.parse(okRes.stdout);
  assert.equal(okBody.data.batch.results[0].status, 'succeeded');
  assert.equal(okBody.data.batch.results[0].casEnforced, false);

  // Remote drift -> SAVE_CONFLICT before dispatch (zero bundle writes!).
  postedBundles.length = 0;
  const manifestConflict = path.join(dir, 'model-save-conflict.json');
  writeFileSync(
    manifestConflict,
    JSON.stringify({
      operations: [
        {
          operationId: 'model-save-conflict',
          type: 'model',
          operation: 'save',
          content: afterModel,
          expectedJsonOrdered: staleExpected,
        },
      ],
    }),
  );
  const conflictRes = await executeCli(
    ['dataset', 'batch-apply', '--manifest', manifestConflict, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      if (url.includes('/rest/v1/lifecyclemodels')) {
        return jsonRes([
          {
            id: ID_1,
            version: VER,
            user_id: USER_ID,
            state_code: 0,
            modified_at: '2026-12-07T00:00:00Z',
            json: beforeModel,
            json_tg: existingJsonTg,
          },
        ]);
      }
      postedBundles.push({ unexpected: url });
      return jsonRes({ ok: true, modelId: ID_1, version: VER });
    }),
  );
  assert.equal(conflictRes.exitCode, 1);
  assert.equal(postedBundles.length, 0);
  const conflictBody = JSON.parse(conflictRes.stdout);
  assert.equal(conflictBody.data.batch.results[0].status, 'failed');
  assert.equal(conflictBody.data.batch.results[0].errorCode, 'SAVE_CONFLICT');
  assert.equal(conflictBody.data.batch.results[0].errorCategory, 'conflict');
  assert.equal(conflictBody.data.batch.results[0].casEnforced, false);
});

test('batch-apply blocks subsequent operations on the same resource after unknown checkpoint outcome and drains in-flight workers on fatal error', async () => {
  const c1 = contactDoc(ID_1, 'One');
  const c1Updated = contactDoc(ID_1, 'One Updated');
  const c2 = contactDoc(ID_2, 'Two');
  const c3 = contactDoc(ID_3, 'Three');
  const dispatchedIds: string[] = [];

  const basePorts = (overrides: Partial<DatasetBatchApplyPorts> = {}): DatasetBatchApplyPorts => ({
    loadContentFile: () => c1,
    contentIdentity: (doc) => {
      const root = doc.contactDataSet as Record<string, unknown>;
      const dsi = (root.contactInformation as Record<string, unknown>).dataSetInformation as Record<
        string,
        unknown
      >;
      const pub = (root.administrativeInformation as Record<string, unknown>)
        .publicationAndOwnership as Record<string, unknown>;
      return { id: String(dsi['common:UUID']), version: String(pub['common:dataSetVersion']) };
    },
    loadCheckpoint: () => new Map(),
    recordCheckpoint: () => undefined,
    prepareTransport: async () => undefined,
    dispatch: async (op, beforeDispatch) => {
      dispatchedIds.push(op.operationId);
      beforeDispatch();
    },
    readExact: async () => null,
    now: () => '2026-12-07T00:00:00.000Z',
    ...overrides,
  });

  // First compute the exact operationSha256 for op0 via a dry capture.
  const captured: BatchCheckpointEntry[] = [];
  await executeDatasetBatchApply(
    {
      rawOperations: [{ operationId: 'op-0', type: 'contact', operation: 'create', content: c1 }],
      concurrency: 1,
      dryRun: false,
      readback: false,
      checkpointPath: '/tmp/ckpt.json',
    },
    basePorts({
      recordCheckpoint: (entry) => {
        captured.push(entry);
      },
      dispatch: async (_op, beforeDispatch) => {
        beforeDispatch();
        throw new Error('socket closed');
      },
    }),
  );
  const op0Sha = captured[0]!.operationSha256;

  // On resume: op-0 is unknown -> op-1 (save same ID_1) and op-2 (delete same ID_1) are ALSO blocked,
  // while op-3 (ID_2) executes cleanly, AND an external unknown entry blocks ID_3!
  dispatchedIds.length = 0;
  const resumeReport = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'op-0', type: 'contact', operation: 'create', content: c1 },
        {
          operationId: 'op-1',
          type: 'contact',
          operation: 'save',
          content: c1Updated,
          expectedJsonOrdered: c1,
        },
        { operationId: 'op-2', type: 'contact', operation: 'delete', id: ID_1, version: VER },
        { operationId: 'op-3', type: 'contact', operation: 'create', content: c2 },
        { operationId: 'op-4', type: 'contact', operation: 'create', content: c3 },
      ],
      concurrency: 2,
      dryRun: false,
      readback: false,
      checkpointPath: '/tmp/ckpt.json',
    },
    basePorts({
      loadCheckpoint: () =>
        new Map([
          [
            'op-0',
            {
              operationId: 'op-0',
              operationSha256: op0Sha,
              type: 'contact',
              operation: 'create',
              id: ID_1,
              version: VER,
              status: 'unknown',
              errorCode: 'NET_DROPPED',
              updatedAt: '2026-12-07T00:00:00.000Z',
            },
          ],
          [
            'external-unknown',
            {
              operationId: 'external-unknown',
              operationSha256: 'external-sha',
              type: 'contact',
              operation: 'create',
              id: ID_3,
              version: VER,
              status: 'dispatched',
              updatedAt: '2026-12-07T00:00:00.000Z',
            },
          ],
          [
            'external-ok',
            {
              operationId: 'external-ok',
              operationSha256: 'external-ok-sha',
              type: 'contact',
              operation: 'create',
              id: ID_2,
              version: VER,
              status: 'succeeded',
              updatedAt: '2026-12-07T00:00:00.000Z',
            },
          ],
        ]),
    }),
  );
  assert.deepEqual(dispatchedIds, ['op-3']);
  assert.equal(resumeReport.results[0]?.status, 'blocked_checkpoint_unknown');
  assert.equal(resumeReport.results[1]?.status, 'blocked_checkpoint_unknown');
  assert.equal(resumeReport.results[1]?.errorCode, 'NET_DROPPED');
  assert.equal(resumeReport.results[2]?.status, 'blocked_checkpoint_unknown');
  assert.equal(resumeReport.results[3]?.status, 'succeeded');
  assert.equal(resumeReport.results[4]?.status, 'blocked_checkpoint_unknown');
  assert.equal(resumeReport.results[4]?.errorCode, 'WRITE_OUTCOME_UNKNOWN');

  // Fatal checkpoint write error in worker B MUST drain in-flight worker A before rejecting,
  // and must not launch queued op C.
  let workerAFinished = false;
  let workerCStarted = false;
  await assert.rejects(
    () =>
      executeDatasetBatchApply(
        {
          rawOperations: [
            { operationId: 'w-a', type: 'contact', operation: 'create', content: c1 },
            { operationId: 'w-b', type: 'contact', operation: 'create', content: c2 },
            { operationId: 'w-c', type: 'contact', operation: 'create', content: c3 },
          ],
          concurrency: 2,
          dryRun: false,
          readback: false,
          checkpointPath: '/tmp/ckpt.json',
        },
        basePorts({
          recordCheckpoint: (entry) => {
            if (entry.operationId === 'w-b' && entry.status === 'succeeded') {
              throw new Error('ENOSPC_FATAL_B');
            }
            if (entry.operationId === 'w-a' && entry.status === 'succeeded') {
              throw new Error('ENOSPC_FATAL_A');
            }
          },
          dispatch: async (op, beforeDispatch) => {
            if (op.operationId === 'w-c') {
              workerCStarted = true;
            }
            beforeDispatch();
            if (op.operationId === 'w-a') {
              await new Promise((resolve) => setTimeout(resolve, 25));
              workerAFinished = true;
            }
          },
        }),
      ),
    /ENOSPC_FATAL_B/u,
  );
  assert.equal(workerAFinished, true);
  assert.equal(workerCStarted, false);
});

test('batch-apply locks checkpoints, enforces private files, uses O(n) WAL + single atomic compaction, and recovers WAL after crash', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-batch-ckpt-wal-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const c1 = contactDoc(ID_1, 'One');
  const c2 = contactDoc(ID_2, 'Two');
  const c3 = contactDoc(ID_3, 'Three');
  const checkpointJson = path.join(dir, 'checkpoint.json');
  const walPath = `${checkpointJson}.wal.jsonl`;
  const manifestPath = path.join(dir, 'manifest.json');
  writeFileSync(
    manifestPath,
    JSON.stringify({
      operations: [
        { operationId: 'op-1', type: 'contact', operation: 'create', content: c1 },
        { operationId: 'op-2', type: 'contact', operation: 'create', content: c2 },
        { operationId: 'op-3', type: 'contact', operation: 'create', content: c3 },
      ],
    }),
  );

  // 1. O(n) WAL appends during run + single renameSync compaction on completion.
  let renameCount = 0;
  const originalRenameSync = mutableFs.renameSync;
  mutableFs.renameSync = ((
    oldPath: Parameters<typeof mutableFs.renameSync>[0],
    newPath: Parameters<typeof mutableFs.renameSync>[1],
  ) => {
    if (String(newPath) === checkpointJson) {
      renameCount += 1;
    }
    return originalRenameSync(oldPath, newPath);
  }) as typeof mutableFs.renameSync;
  syncBuiltinESMExports();
  try {
    const run = await executeCli(
      [
        'dataset',
        'batch-apply',
        '--manifest',
        manifestPath,
        '--checkpoint',
        checkpointJson,
        '--concurrency',
        '2',
        '--json',
      ],
      makeDeps(async (url) => {
        if (url.endsWith('/auth/v1/user')) {
          return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
        }
        return jsonRes({ ok: true, data: { id: ID_1, version: VER } });
      }),
    );
    assert.equal(run.exitCode, 0, run.stdout);
  } finally {
    mutableFs.renameSync = originalRenameSync;
    syncBuiltinESMExports();
  }
  assert.equal(renameCount, 1);
  assert.equal(existsSync(walPath), false);
  const compacted = JSON.parse(readFileSync(checkpointJson, 'utf8')) as {
    entries: Record<string, BatchCheckpointEntry>;
  };
  assert.equal(Object.keys(compacted.entries).length, 3);

  // 2. WAL crash recovery: snapshot has op-1 succeeded, WAL has op-2 dispatched (crash mid-flight).
  const walCkpt = path.join(dir, 'crash-recovery.json');
  const walSidecar = `${walCkpt}.wal.jsonl`;
  writeFileSync(
    walCkpt,
    JSON.stringify({
      schemaVersion: 'tiangong.cli.dataset-batch-checkpoint.v1',
      entries: { 'op-1': compacted.entries['op-1'] },
    }),
    { mode: 0o600 },
  );
  writeFileSync(
    walSidecar,
    `${JSON.stringify({ ...compacted.entries['op-2'], status: 'dispatched' })}\n`,
    { mode: 0o600 },
  );
  const walDispatched: string[] = [];
  const walResume = await executeCli(
    ['dataset', 'batch-apply', '--manifest', manifestPath, '--checkpoint', walCkpt, '--json'],
    makeDeps(async (url, init) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      const body = JSON.parse(String(init?.body)) as { id: string };
      walDispatched.push(body.id);
      return jsonRes({ ok: true, data: { id: body.id, version: VER } });
    }),
  );
  assert.equal(walResume.exitCode, 1);
  assert.deepEqual(walDispatched, [ID_3]);
  const walBody = JSON.parse(walResume.stdout);
  assert.equal(walBody.data.batch.results[0].status, 'skipped_from_checkpoint');
  assert.equal(walBody.data.batch.results[1].status, 'blocked_checkpoint_unknown');
  assert.equal(walBody.data.batch.results[2].status, 'succeeded');

  // Empty WAL sidecar & empty .jsonl checkpoint are tolerated cleanly.
  writeFileSync(walSidecar, '\n', { mode: 0o600 });
  const emptyJsonl = path.join(dir, 'empty.jsonl');
  writeFileSync(emptyJsonl, '  \n', { mode: 0o600 });
  const emptyDry = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      emptyJsonl,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('no network');
    }),
  );
  assert.equal(emptyDry.exitCode, 0);
  const emptyWalDry = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      walCkpt,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('no network');
    }),
  );
  assert.equal(emptyWalDry.exitCode, 1);

  // 3. Unsafe checkpoint files (directory on all OSes, plus symlink & 0o644 on POSIX) are rejected.
  const dirCkpt = path.join(dir, 'dir-ckpt.json');
  mkdirSync(dirCkpt);
  const dirRes = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      dirCkpt,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('no network');
    }),
  );
  assert.equal(dirRes.exitCode, 2);
  assert.equal(JSON.parse(dirRes.stdout).error.code, 'BATCH_CHECKPOINT_UNSAFE');

  if (process.platform !== 'win32') {
    const broadCkpt = path.join(dir, 'broad.json');
    writeFileSync(broadCkpt, '{}', { mode: 0o644 });
    chmodSync(broadCkpt, 0o644);
    const broadRes = await executeCli(
      [
        'dataset',
        'batch-apply',
        '--manifest',
        manifestPath,
        '--checkpoint',
        broadCkpt,
        '--dry-run',
        '--json',
      ],
      makeDeps(async () => {
        throw new Error('no network');
      }),
    );
    assert.equal(broadRes.exitCode, 2);
    assert.equal(JSON.parse(broadRes.stdout).error.code, 'BATCH_CHECKPOINT_UNSAFE');

    const linkCkpt = path.join(dir, 'symlink.json');
    symlinkSync(checkpointJson, linkCkpt);
    const linkRes = await executeCli(
      [
        'dataset',
        'batch-apply',
        '--manifest',
        manifestPath,
        '--checkpoint',
        linkCkpt,
        '--dry-run',
        '--json',
      ],
      makeDeps(async () => {
        throw new Error('no network');
      }),
    );
    assert.equal(linkRes.exitCode, 2);
    assert.equal(JSON.parse(linkRes.stdout).error.code, 'BATCH_CHECKPOINT_UNSAFE');
  }

  // 4. Checkpoint file lock rejects contention with sanitized STATE_LOCK_TIMEOUT and passes through task errors.
  const lockedCkpt = path.join(dir, 'locked.json');
  const lockedPorts = createDatasetBatchApplyPorts({
    manifestDir: dir,
    checkpointPath: lockedCkpt,
    env: makeDeps(async () => jsonRes({})).env,
    fetchImpl: async () => jsonRes({}),
    checkpointLockTimeoutMs: 0,
  });
  let releaseExternal!: () => void;
  let externalEntered!: () => void;
  const externalReady = new Promise<void>((resolve) => {
    externalEntered = resolve;
  });
  const externalHolder = withStateFileLock(lockedCkpt, { reason: 'external-holder' }, async () => {
    externalEntered();
    await new Promise<void>((resolve) => {
      releaseExternal = resolve;
    });
  });
  await externalReady;
  try {
    await assert.rejects(
      () => lockedPorts.withCheckpointLock!(async () => 'never'),
      (error: unknown) => {
        assert.ok(error instanceof CliError);
        assert.equal(error.code, 'STATE_LOCK_TIMEOUT');
        assert.equal(error.message.includes(lockedCkpt), false);
        assert.equal(error.message.includes(lockPathForState(lockedCkpt)), false);
        return true;
      },
    );
  } finally {
    releaseExternal();
    await externalHolder;
  }
  await assert.rejects(
    () =>
      lockedPorts.withCheckpointLock!(async () => {
        throw new Error('inner-failure');
      }),
    /inner-failure/u,
  );
});

test('batch-apply dynamically refreshes expiring OAuth tokens per dispatch and classifies gateway HTTP 401 as retryable rejected', async (t) => {
  sessionInternals.SESSION_MEMORY_CACHE.clear();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-batch-oauth-refresh-'));
  t.after(() => {
    sessionInternals.SESSION_MEMORY_CACHE.clear();
    rmSync(dir, { recursive: true, force: true });
  });

  const sessionFile = path.join(dir, 'session.json');
  const nowEpoch = Math.floor(Date.now() / 1000);
  const env: NodeJS.ProcessEnv = {
    TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
    TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-pub-key',
    TIANGONG_LCA_AUTH_MODE: 'oauth',
    TIANGONG_LCA_OAUTH_CLIENT_ID: CLIENT_ID,
    TIANGONG_LCA_SESSION_FILE: sessionFile,
  };
  const identity = sessionInternals.buildRuntimeIdentity({
    apiBaseUrl: `${PROJECT}/functions/v1`,
    publishableKey: 'fixture-pub-key',
    authMode: 'oauth',
    accessToken: null,
    oauthClientId: CLIENT_ID,
    oauthRedirectUri: 'http://127.0.0.1:49191/oauth/callback',
    sessionFile,
    disableSessionCache: false,
    forceReauth: false,
  });
  const writeSession = (accessToken: string, refreshToken: string, expiresAt: number) => {
    sessionInternals.writeCachedSessionRecord(
      sessionFile,
      sessionInternals.buildCachedSessionRecord({
        runtime: identity,
        session: {
          access_token: accessToken,
          refresh_token: refreshToken,
          expires_at: expiresAt,
          expires_in: 3600,
        },
        userEmail: 'owner@example.com',
        grantedScopes: ['openid', 'email'],
        now: new Date(),
      }),
    );
  };
  writeSession('token-1', 'refresh-1', nowEpoch + 3600);

  const manifestPath = path.join(dir, 'oauth-manifest.json');
  writeFileSync(
    manifestPath,
    JSON.stringify({
      concurrency: 1,
      operations: [
        { operationId: 'c1', type: 'contact', operation: 'create', content: contactDoc(ID_1, 'A') },
        { operationId: 'c2', type: 'contact', operation: 'create', content: contactDoc(ID_2, 'B') },
        { operationId: 'm1', type: 'model', operation: 'create', content: modelDoc(ID_3, 'M') },
      ],
    }),
  );

  const seenAuthHeaders: string[] = [];
  let refreshCount = 0;
  const oauthFetch: FetchLike = async (url, init) => {
    const auth = new Headers(init?.headers).get('authorization') ?? '';
    if (url.endsWith('/auth/v1/oauth/token')) {
      refreshCount += 1;
      return jsonRes({
        access_token: `token-refreshed-${refreshCount}`,
        refresh_token: `refresh-${refreshCount + 1}`,
        token_type: 'bearer',
        expires_in: 3600,
        scope: 'openid email',
      });
    }
    if (url.endsWith('/auth/v1/oauth/userinfo')) {
      return jsonRes({ sub: USER_ID, email: 'owner@example.com' });
    }
    if (url.includes('/functions/v1/app_dataset_create')) {
      seenAuthHeaders.push(auth);
      // Simulate token aging into the 300s refresh window after the first operation!
      if (seenAuthHeaders.length === 1) {
        writeSession('token-1', 'refresh-1', nowEpoch + 60);
      }
      return jsonRes({ ok: true, data: { id: ID_1, version: VER } });
    }
    if (url.includes('/functions/v1/save_lifecycle_model_bundle')) {
      seenAuthHeaders.push(auth);
      return jsonRes({ ok: true, modelId: ID_3, version: VER });
    }
    throw new Error(`unexpected URL: ${url}`);
  };

  const oauthRes = await executeCli(
    ['dataset', 'batch-apply', '--manifest', manifestPath, '--json'],
    {
      env,
      dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
      fetchImpl: oauthFetch,
    },
  );
  assert.equal(oauthRes.exitCode, 0, oauthRes.stdout);
  assert.equal(refreshCount, 1);
  assert.deepEqual(seenAuthHeaders, [
    'Bearer token-1',
    'Bearer token-refreshed-1',
    'Bearer token-refreshed-1',
  ]);

  // Gateway HTTP 401 returning {"message":"Invalid JWT"} is classified as rejected (retryable on resume), NOT unknown!
  const gwManifest = path.join(dir, 'gateway-401.json');
  const gwCkpt = path.join(dir, 'gateway-401-ckpt.json');
  writeFileSync(
    gwManifest,
    JSON.stringify({
      operations: [
        {
          operationId: 'gw-1',
          type: 'contact',
          operation: 'create',
          content: contactDoc(ID_1, 'G'),
        },
      ],
    }),
  );
  const gwFail = await executeCli(
    ['dataset', 'batch-apply', '--manifest', gwManifest, '--checkpoint', gwCkpt, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ message: 'Invalid JWT' }, 401);
    }),
  );
  assert.equal(gwFail.exitCode, 1);
  const gwFailBody = JSON.parse(gwFail.stdout);
  assert.equal(gwFailBody.data.batch.results[0].status, 'rejected');
  assert.equal(gwFailBody.data.batch.results[0].errorCode, 'AUTH_REQUIRED');
  assert.equal(gwFailBody.data.batch.results[0].errorCategory, 'authentication');

  // Resume with valid token retries the rejected entry cleanly instead of locking it as blocked_checkpoint_unknown.
  const gwRetry = await executeCli(
    ['dataset', 'batch-apply', '--manifest', gwManifest, '--checkpoint', gwCkpt, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: true, data: { id: ID_1, version: VER } });
    }),
  );
  assert.equal(gwRetry.exitCode, 0, gwRetry.stdout);
  assert.equal(JSON.parse(gwRetry.stdout).data.batch.results[0].status, 'succeeded');
});
