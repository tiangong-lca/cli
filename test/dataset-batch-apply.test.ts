import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli, type CliDeps } from '../src/cli.js';
import {
  DATASET_BATCH_APPLY_SCHEMA,
  executeDatasetBatchApply,
  type BatchCheckpointEntry,
  type DatasetBatchApplyPorts,
} from '../src/application/dataset-batch-apply.js';
import { ServiceRejectedError } from '../src/application/service-rejection.js';
import { loadBatchManifest } from '../src/adapters/dataset-batch-apply.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { CommandInputError } from '../src/shared/command-result.js';
import { buildSupabaseTestEnv } from './helpers/supabase-auth.js';

const USER_ID = '11111111-1111-4111-8111-111111111111';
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

function modelDoc(id: string) {
  return {
    lifeCycleModelDataSet: {
      lifeCycleModelInformation: {
        dataSetInformation: { 'common:UUID': id },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': VER },
      },
    },
  };
}

function makeDeps(fetchImpl: FetchLike): CliDeps {
  return {
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'batch-test-token',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
    }),
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl,
  };
}

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

test('dataset batch-apply executes create/save/delete in one process with CAS, readback, and resumable checkpointing', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-batch-apply-e2e-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const doc1 = contactDoc(ID_1, 'Contact 1');
  const doc2Before = contactDoc(ID_2, 'Contact 2 Before');
  const doc2After = contactDoc(ID_2, 'Contact 2 After');
  const docModel = modelDoc(ID_3);
  writeFileSync(path.join(dir, 'c1.json'), JSON.stringify(doc1));
  writeFileSync(path.join(dir, 'c2-before.json'), JSON.stringify(doc2Before));
  writeFileSync(path.join(dir, 'c2-after.json'), JSON.stringify(doc2After));

  const manifestPath = path.join(dir, 'manifest.json');
  const checkpointJson = path.join(dir, 'checkpoint.json');
  const checkpointJsonl = path.join(dir, 'checkpoint.jsonl');
  const outPath = path.join(dir, 'batch-report.json');
  writeFileSync(
    manifestPath,
    JSON.stringify({
      concurrency: 2,
      operations: [
        { operationId: 'op-create', type: 'contact', operation: 'create', input: 'c1.json' },
        {
          operationId: 'op-save',
          type: 'contact',
          operation: 'save',
          input: 'c2-after.json',
          expectedJsonOrderedPath: 'c2-before.json',
          extraData: { ruleVerification: true },
        },
        {
          operationId: 'op-delete',
          type: 'contact',
          operation: 'delete',
          id: ID_1,
          version: VER,
        },
        {
          operationId: 'op-model-create',
          type: 'model',
          operation: 'create',
          content: docModel,
        },
      ],
    }),
  );

  // Help (human and JSON)
  const helpJson = await executeCli(
    ['dataset', 'batch-apply', '--help', '--json'],
    makeDeps(async () => {
      throw new Error('no network for help');
    }),
  );
  assert.equal(helpJson.exitCode, 0);
  assert.equal(JSON.parse(helpJson.stdout).command, 'dataset batch-apply');
  const helpText = await executeCli(
    ['dataset', 'batch-apply'],
    makeDeps(async () => {
      throw new Error('no network for help');
    }),
  );
  assert.equal(helpText.exitCode, 0);
  assert.match(helpText.stdout, /dataset batch-apply/u);

  // Dry-run executes zero network requests and writes zero checkpoint.
  const dryRun = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      checkpointJson,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('dry-run must not hit network');
    }),
  );
  assert.equal(dryRun.exitCode, 0);
  const dryBody = JSON.parse(dryRun.stdout);
  assert.equal(dryBody.data.batch.counts.wouldExecute, 4);
  assert.equal(existsSync(checkpointJson), false);

  // Live run with in-memory store, CAS verification, and --readback.
  const store = new Map<string, Record<string, unknown>>();
  store.set(`contacts:${ID_2}@${VER}`, doc2Before);
  const dispatchedUrls: string[] = [];
  let sawCasExpected = false;

  const fetchImpl: FetchLike = async (url, init) => {
    if (url.endsWith('/auth/v1/user')) {
      return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
    }
    if (url.includes('/functions/v1/app_dataset_create')) {
      dispatchedUrls.push(url);
      const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
      store.set(`${body.table}:${body.id}@${VER}`, body.jsonOrdered as Record<string, unknown>);
      return jsonRes({ ok: true, data: { id: body.id, version: VER } });
    }
    if (url.includes('/functions/v1/app_dataset_save_draft')) {
      dispatchedUrls.push(url);
      const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
      assert.deepEqual(body.expectedJsonOrdered, doc2Before);
      sawCasExpected = true;
      store.set(
        `${body.table}:${body.id}@${body.version}`,
        body.jsonOrdered as Record<string, unknown>,
      );
      return jsonRes({ ok: true, data: { id: body.id, version: body.version } });
    }
    if (url.includes('/functions/v1/app_dataset_delete')) {
      dispatchedUrls.push(url);
      const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
      store.delete(`${body.table}:${body.id}@${body.version}`);
      return jsonRes({ ok: true });
    }
    if (url.includes('/functions/v1/save_lifecycle_model_bundle')) {
      dispatchedUrls.push(url);
      const body = JSON.parse(String(init?.body)) as {
        modelId: string;
        version?: string;
        parent: { jsonOrdered: Record<string, unknown> };
      };
      const ver = body.version ?? VER;
      store.set(`lifecyclemodels:${body.modelId}@${ver}`, body.parent.jsonOrdered);
      return jsonRes({ ok: true, modelId: body.modelId, version: ver });
    }
    if (url.includes('/rest/v1/')) {
      const parsed = new URL(url);
      const table = parsed.pathname.split('/').pop()!;
      const id = parsed.searchParams.get('id')?.replace(/^eq\./u, '') ?? '';
      const version = parsed.searchParams.get('version')?.replace(/^eq\./u, '') ?? '';
      const found = store.get(`${table}:${id}@${version}`);
      return jsonRes(
        found
          ? [
              {
                id,
                version,
                user_id: USER_ID,
                state_code: 0,
                modified_at: '2026-12-06T00:00:00Z',
                json: found,
                json_ordered: found,
              },
            ]
          : [],
      );
    }
    throw new Error(`unexpected URL: ${url}`);
  };

  const firstRun = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--concurrency',
      '2',
      '--checkpoint',
      checkpointJson,
      '--readback',
      '--output',
      outPath,
      '--json',
    ],
    makeDeps(fetchImpl),
  );
  assert.equal(firstRun.exitCode, 0, firstRun.stdout);
  assert.equal(sawCasExpected, true);
  assert.equal(dispatchedUrls.length, 4);
  const firstBody = JSON.parse(firstRun.stdout);
  assert.equal(firstBody.data.batch.schemaVersion, DATASET_BATCH_APPLY_SCHEMA);
  assert.equal(firstBody.data.batch.counts.succeeded, 4);
  assert.equal(firstBody.data.batch.counts.readbackVerified, 4);
  assert.equal(JSON.parse(readFileSync(outPath, 'utf8')).counts.succeeded, 4);

  // Resume with same JSON checkpoint -> skips ALL 4 operations with ZERO dispatches!
  dispatchedUrls.length = 0;
  const resumed = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      checkpointJson,
      '--output',
      outPath,
      '--force',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('resumed completed batch must not hit network');
    }),
  );
  assert.equal(resumed.exitCode, 0);
  const resumedBody = JSON.parse(resumed.stdout);
  assert.equal(resumedBody.data.batch.counts.skippedFromCheckpoint, 4);
  assert.equal(resumedBody.data.batch.counts.succeeded, 0);

  // JSONL manifest + JSONL checkpoint resume!
  const jsonlManifest = path.join(dir, 'manifest.jsonl');
  writeFileSync(
    jsonlManifest,
    `${JSON.stringify({ type: 'contact', operation: 'create', content: doc1, verifyReadback: true })}\n`,
  );
  const jsonlRun = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      jsonlManifest,
      '--checkpoint',
      checkpointJsonl,
      '--json',
    ],
    makeDeps(fetchImpl),
  );
  assert.equal(jsonlRun.exitCode, 0);
  const jsonlResume = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      jsonlManifest,
      '--checkpoint',
      checkpointJsonl,
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('jsonl resume must not dispatch again');
    }),
  );
  assert.equal(jsonlResume.exitCode, 0);
  assert.equal(JSON.parse(jsonlResume.stdout).data.batch.counts.skippedFromCheckpoint, 1);

  // Output write failure preserves result with partial + warning.
  const badOutDir = path.join(dir, 'existing-dir');
  mkdirSync(badOutDir);
  const outputWarn = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      checkpointJson,
      '--output',
      badOutDir,
      '--force',
      '--json',
    ],
    makeDeps(fetchImpl),
  );
  assert.equal(outputWarn.exitCode, 1);
  assert.equal(JSON.parse(outputWarn.stdout).warnings[0].code, 'OUTPUT_UNAVAILABLE');
});

test('batch-apply application covers per-target serialization, rejection/failure/unknown classification, and checkpoint conflicts', async () => {
  const c1 = contactDoc(ID_1, 'One');
  const c2 = contactDoc(ID_2, 'Two');
  const activeKeys = new Set<string>();
  let overlapDetected = false;
  const recorded: BatchCheckpointEntry[] = [];

  const ports = (overrides: Partial<DatasetBatchApplyPorts> = {}): DatasetBatchApplyPorts => ({
    loadContentFile: () => c1,
    contentIdentity: (doc) => {
      const root = (doc.contactDataSet ?? doc.lifeCycleModelDataSet) as Record<string, unknown>;
      const info = (root.contactInformation ?? root.lifeCycleModelInformation) as Record<
        string,
        unknown
      >;
      const dsi = info.dataSetInformation as Record<string, unknown>;
      const pub = (root.administrativeInformation as Record<string, unknown>)
        .publicationAndOwnership as Record<string, unknown>;
      return { id: String(dsi['common:UUID']), version: String(pub['common:dataSetVersion']) };
    },
    loadCheckpoint: () => new Map(),
    recordCheckpoint: (entry) => {
      recorded.push(entry);
    },
    prepareTransport: async () => undefined,
    dispatch: async (op, beforeDispatch) => {
      if (activeKeys.has(op.resourceKey)) overlapDetected = true;
      activeKeys.add(op.resourceKey);
      beforeDispatch();
      await new Promise((resolve) => setTimeout(resolve, 10));
      activeKeys.delete(op.resourceKey);
    },
    readExact: async () => null,
    now: () => '2026-12-06T00:00:00.000Z',
    ...overrides,
  });

  // Same resourceKey serializes even at concurrency=4!
  await assert.rejects(
    () =>
      executeDatasetBatchApply(
        {
          rawOperations: [
            { operationId: 'c-bad', type: 'contact', operation: 'create', content: c1 },
          ],
          concurrency: 0,
          dryRun: false,
          readback: false,
          checkpointPath: null,
        },
        ports(),
      ),
    (err: unknown) => err instanceof CommandInputError && err.code === 'BATCH_CONCURRENCY_INVALID',
  );

  const serialized = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'same-1', type: 'contact', operation: 'create', content: c1 },
        {
          operationId: 'same-2',
          type: 'contact',
          operation: 'save',
          content: c1,
          expectedJsonOrdered: c1,
        },
        { operationId: 'other-1', type: 'contact', operation: 'create', content: c2 },
      ],
      concurrency: 4,
      dryRun: false,
      readback: false,
      checkpointPath: null,
    },
    ports(),
  );
  assert.equal(serialized.status, 'completed');
  assert.equal(overlapDetected, false);

  // Pre-dispatch failure, confirmed ServiceRejectedError, post-dispatch unknown, readback mismatch, readback throw.
  const mixed = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'pre-fail', type: 'contact', operation: 'create', content: c1 },
        { operationId: 'svc-reject', type: 'contact', operation: 'create', content: c1 },
        { operationId: 'post-unknown', type: 'contact', operation: 'create', content: c1 },
        {
          operationId: 'rb-mismatch',
          type: 'contact',
          operation: 'create',
          content: c1,
          verifyReadback: true,
        },
        {
          operationId: 'rb-throw',
          type: 'contact',
          operation: 'create',
          content: c2,
          verifyReadback: true,
        },
      ],
      concurrency: 1,
      dryRun: false,
      readback: false,
      checkpointPath: null,
    },
    ports({
      dispatch: async (op, beforeDispatch) => {
        if (op.operationId === 'pre-fail') {
          throw new CommandInputError('PREFLIGHT_BLOCKED', 'blocked before dispatch');
        }
        beforeDispatch();
        if (op.operationId === 'svc-reject') {
          throw new ServiceRejectedError({
            code: 'VERSION_CONFLICT',
            category: 'conflict',
          });
        }
        if (op.operationId === 'post-unknown') {
          throw new Error('socket hangup');
        }
      },
      readExact: async (_type, id) => {
        if (id === ID_2) throw new Error('readback network failure');
        return {
          type: 'contact',
          id,
          version: VER,
          modifiedAt: null,
          stateCode: 0,
          owner: USER_ID,
          content: contactDoc(id, 'Different content'),
        };
      },
    }),
  );
  assert.equal(mixed.status, 'failed');
  assert.equal(mixed.counts.failed, 1);
  assert.equal(mixed.counts.rejected, 1);
  assert.equal(mixed.counts.unknown, 3);

  // Unknown-only batch status === 'unknown', and checkpoint unknown blocks replay.
  const unknownOnly = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'only-unk', type: 'contact', operation: 'create', content: c1 },
      ],
      concurrency: 1,
      dryRun: false,
      readback: false,
      checkpointPath: null,
    },
    ports({
      dispatch: async (_op, beforeDispatch) => {
        beforeDispatch();
        throw { code: 'CUSTOM_TRANSIENT_CODE' };
      },
    }),
  );
  assert.equal(unknownOnly.status, 'unknown');
  assert.equal(unknownOnly.results[0]?.errorCode, 'CUSTOM_TRANSIENT_CODE');

  // Checkpoint unknown entry blocks execution without replay (both with and without errorCode); partial status covered.
  const opSha = recorded.find((e) => e.operationId === 'only-unk')!.operationSha256;
  const blocked = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'only-unk', type: 'contact', operation: 'create', content: c1 },
        { operationId: 'ok-op', type: 'contact', operation: 'create', content: c2 },
      ],
      concurrency: 1,
      dryRun: false,
      readback: false,
      checkpointPath: '/tmp/ckpt.json',
    },
    ports({
      loadCheckpoint: () =>
        new Map([
          [
            'only-unk',
            {
              operationId: 'only-unk',
              operationSha256: opSha,
              type: 'contact',
              operation: 'create',
              id: ID_1,
              version: VER,
              status: 'dispatched',
              errorCode: 'PREVIOUS_UNKNOWN',
              updatedAt: '2026-12-06T00:00:00.000Z',
            },
          ],
        ]),
    }),
  );
  assert.equal(blocked.status, 'partial');
  assert.equal(blocked.results[0]?.status, 'blocked_checkpoint_unknown');
  assert.equal(blocked.results[0]?.errorCode, 'PREVIOUS_UNKNOWN');
  assert.equal(blocked.results[1]?.status, 'succeeded');

  const blockedDefaultCode = await executeDatasetBatchApply(
    {
      rawOperations: [
        { operationId: 'only-unk', type: 'contact', operation: 'create', content: c1 },
      ],
      concurrency: 1,
      dryRun: false,
      readback: false,
      checkpointPath: '/tmp/ckpt.json',
    },
    ports({
      loadCheckpoint: () =>
        new Map([
          [
            'only-unk',
            {
              operationId: 'only-unk',
              operationSha256: opSha,
              type: 'contact',
              operation: 'create',
              id: ID_1,
              version: VER,
              status: 'unknown',
              updatedAt: '2026-12-06T00:00:00.000Z',
            },
          ],
        ]),
    }),
  );
  assert.equal(blockedDefaultCode.status, 'unknown');
  assert.equal(blockedDefaultCode.results[0]?.errorCode, 'WRITE_OUTCOME_UNKNOWN');

  await assert.rejects(
    () =>
      executeDatasetBatchApply(
        {
          rawOperations: [
            { operationId: 'only-unk', type: 'contact', operation: 'create', content: c1 },
          ],
          concurrency: 1,
          dryRun: false,
          readback: false,
          checkpointPath: '/tmp/ckpt.json',
        },
        ports({
          loadCheckpoint: () =>
            new Map([
              [
                'only-unk',
                {
                  operationId: 'only-unk',
                  operationSha256: 'drifted-sha',
                  type: 'contact',
                  operation: 'create',
                  id: ID_1,
                  version: VER,
                  status: 'succeeded',
                  updatedAt: '2026-12-06T00:00:00.000Z',
                },
              ],
            ]),
        }),
      ),
    (err: unknown) => err instanceof CommandInputError && err.code === 'BATCH_CHECKPOINT_CONFLICT',
  );
});

test('batch-apply rejects invalid flags, manifests, inputs, CAS omissions, and malformed checkpoints', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-batch-apply-invalid-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const validDoc = contactDoc(ID_1, 'Valid');
  writeFileSync(path.join(dir, 'doc.json'), JSON.stringify(validDoc));
  writeFileSync(path.join(dir, 'not-json.json'), '{bad');
  writeFileSync(path.join(dir, 'scalar.json'), '"hi"');

  // Manifest loader edge cases
  assert.throws(
    () => loadBatchManifest(path.join(dir, 'missing.json')),
    /INPUT_NOT_FOUND|not found/u,
  );
  for (const [name, content] of [
    ['bad.jsonl', '{bad\n'],
    ['bad.json', '{bad'],
    ['no-ops.json', '{}'],
    ['bad-conc.json', JSON.stringify({ concurrency: 1.5, operations: [] })],
    ['bad-rb.json', JSON.stringify({ verifyReadback: 'yes', operations: [] })],
    ['scalar.json', '123'],
  ]) {
    const file = path.join(dir, name);
    writeFileSync(file, content);
    assert.throws(
      () => loadBatchManifest(file),
      (err: unknown) => err instanceof CommandInputError,
    );
  }
  const itemsManifest = path.join(dir, 'items.json');
  writeFileSync(itemsManifest, JSON.stringify({ items: [], verifyReadback: true }));
  assert.equal(loadBatchManifest(itemsManifest).verifyReadback, true);
  const arrManifest = path.join(dir, 'arr.json');
  writeFileSync(arrManifest, JSON.stringify([]));
  assert.deepEqual(loadBatchManifest(arrManifest).operations, []);

  // CLI invalid flags & arguments
  for (const args of [
    ['dataset', 'batch-apply', '--unknown', '--json'],
    ['dataset', 'batch-apply', '--manifest', 'a.json', '--manifest', 'b.json', '--json'],
    ['dataset', 'batch-apply', '--manifest', 'a.json', '--force', '--json'],
    ['dataset', 'batch-apply', '--manifest', 'a.json', '--concurrency', '9', '--json'],
    ['dataset', 'batch-apply', '--manifest', 'a.json', '--concurrency', '0', '--json'],
  ]) {
    const res = await executeCli(
      args,
      makeDeps(async () => {
        throw new Error('no network');
      }),
    );
    assert.equal(res.exitCode, 2, args.join(' '));
  }

  // Invalid operations inside manifest
  const invalidOpsList = [
    [],
    ['not-an-object'],
    [{ type: 'lciamethod', operation: 'create' }],
    [{ type: 'contact', operation: 'upsert' }],
    [{ type: 'model', operation: 'delete', id: ID_1, version: VER }],
    [{ type: 'contact', operation: 'create', content: validDoc, verifyReadback: 'yes' }],
    [{ type: 'contact', operation: 'create', content: validDoc, extraData: [] }],
    [{ type: 'contact', operation: 'create', content: validDoc, input: 'doc.json' }],
    [{ type: 'contact', operation: 'create' }],
    [
      {
        type: 'contact',
        operation: 'save',
        content: validDoc,
        expectedJsonOrdered: validDoc,
        expectedJsonOrderedPath: 'doc.json',
      },
    ],
    [{ type: 'contact', operation: 'save', content: validDoc, expectedJsonOrdered: 'bad' }],
    [{ type: 'contact', operation: 'save', content: validDoc }],
    [{ type: 'contact', operation: 'create', content: validDoc, id: ID_2 }],
    [{ type: 'contact', operation: 'create', content: validDoc, version: '02.00.000' }],
    [{ type: 'contact', operation: 'delete', id: 'bad-uuid', version: VER }],
    [
      { operationId: 'dup', type: 'contact', operation: 'create', content: validDoc },
      { operationId: 'dup', type: 'contact', operation: 'create', content: validDoc },
    ],
    [{ type: 'contact', operation: 'create', input: 'missing-doc.json' }],
    [{ type: 'contact', operation: 'create', input: 'not-json.json' }],
    [{ type: 'contact', operation: 'create', input: 'scalar.json' }],
  ];
  for (const [idx, ops] of invalidOpsList.entries()) {
    const m = path.join(dir, `invalid-ops-${idx}.json`);
    writeFileSync(m, JSON.stringify({ operations: ops }));
    const res = await executeCli(
      ['dataset', 'batch-apply', '--manifest', m, '--dry-run', '--json'],
      makeDeps(async () => {
        throw new Error('no network');
      }),
    );
    const expectedExit = idx === 12 || idx === 13 ? 1 : 2;
    assert.equal(res.exitCode, expectedExit, `invalid case ${idx}: ${res.stdout}`);
  }

  // Malformed checkpoint files (.json and .jsonl)
  const goodManifest = path.join(dir, 'good.json');
  writeFileSync(
    goodManifest,
    JSON.stringify({
      operations: [{ type: 'contact', operation: 'create', input: path.join(dir, 'doc.json') }],
    }),
  );
  for (const [name, body] of [
    ['bad-ckpt.jsonl', '{not-json\n'],
    ['bad-entry.jsonl', '{"operationId":"x"}\n'],
    ['bad-ckpt.json', '{not-json'],
    ['bad-shape.json', '{"entries":null}'],
    ['bad-entry.json', '{"entries":{"a":{"operationId":"a"}}}'],
  ]) {
    const ckpt = path.join(dir, name);
    writeFileSync(ckpt, body, { mode: 0o600 });
    const res = await executeCli(
      [
        'dataset',
        'batch-apply',
        '--manifest',
        goodManifest,
        '--checkpoint',
        ckpt,
        '--dry-run',
        '--json',
      ],
      makeDeps(async () => {
        throw new Error('no network');
      }),
    );
    assert.equal(res.exitCode, 2, name);
    assert.equal(JSON.parse(res.stdout).error.code, 'BATCH_CHECKPOINT_INVALID');
  }

  // Empty checkpoint file is allowed and treated as fresh.
  const emptyCkpt = path.join(dir, 'empty.json');
  writeFileSync(emptyCkpt, '', { mode: 0o600 });
  const emptyRes = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      goodManifest,
      '--checkpoint',
      emptyCkpt,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('no network');
    }),
  );
  assert.equal(emptyRes.exitCode, 0);

  // Adapter service rejection translation from HTTP error & CliError.
  const httpReject = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: false, code: 'VERSION_CONFLICT', message: 'exists' }, 409);
    }),
  );
  assert.equal(httpReject.exitCode, 1);
  assert.equal(JSON.parse(httpReject.stdout).data.batch.results[0].status, 'rejected');

  // Adapter non-JSON/transport error becomes unknown; HTTP 200 ok:false CliError rejection translates to rejected.
  const cliReject = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: false, code: 'VERSION_CONFLICT', message: 'exists' }, 200);
    }),
  );
  assert.equal(cliReject.exitCode, 1);
  assert.equal(JSON.parse(cliReject.stdout).data.batch.results[0].status, 'rejected');

  const http500 = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: false, message: 'internal error' }, 500);
    }),
  );
  assert.equal(http500.exitCode, 1);
  assert.equal(JSON.parse(http500.stdout).data.batch.results[0].status, 'unknown');

  // Output colliding with checkpoint fails closed before execution.
  const sameOutCkpt = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      goodManifest,
      '--checkpoint',
      emptyCkpt,
      '--output',
      emptyCkpt,
      '--dry-run',
      '--json',
    ],
    makeDeps(async () => {
      throw new Error('no network');
    }),
  );
  assert.equal(sameOutCkpt.exitCode, 2);
  assert.equal(JSON.parse(sameOutCkpt.stdout).error.code, 'OUTPUT_IS_INPUT');

  // Atomic JSON checkpoint rename failure cleans up temp file and surfaces error.
  const ckptDir = path.join(dir, 'ckpt-is-a-dir.json');
  const ckptFailDeps: CliDeps = {
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_API_BASE_URL: `${PROJECT}/functions/v1`,
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'batch-test-token-ckpt-dir',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
    }),
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl: async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        if (!existsSync(ckptDir)) mkdirSync(ckptDir);
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: true, data: { id: ID_1, version: VER } });
    },
  };
  const ckptFail = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--checkpoint', ckptDir, '--json'],
    ckptFailDeps,
  );
  assert.equal(ckptFail.exitCode, 1);

  // Raw network Error (non-HttpResponseError, non-CliError) during dispatch becomes unknown.
  const netErr = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      throw new Error('ECONNRESET');
    }),
  );
  assert.equal(netErr.exitCode, 1);
  assert.equal(JSON.parse(netErr.stdout).data.batch.results[0].status, 'unknown');

  // Resume checkpoint succeeded without readback (readbackVerified undefined -> null).
  const noRbCkpt = path.join(dir, 'no-rb-ckpt.json');
  const noRbFirst = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--checkpoint', noRbCkpt, '--json'],
    makeDeps(async (url) => {
      if (url.endsWith('/auth/v1/user')) {
        return jsonRes({ id: USER_ID, email: 'owner@example.com', role: 'authenticated' });
      }
      return jsonRes({ ok: true, data: { id: ID_1, version: VER } });
    }),
  );
  assert.equal(noRbFirst.exitCode, 0);
  const noRbSecond = await executeCli(
    ['dataset', 'batch-apply', '--manifest', goodManifest, '--checkpoint', noRbCkpt, '--json'],
    makeDeps(async () => {
      throw new Error('must not dispatch resumed entry');
    }),
  );
  assert.equal(noRbSecond.exitCode, 0);
  assert.equal(JSON.parse(noRbSecond.stdout).data.batch.results[0].readbackVerified, null);
});
