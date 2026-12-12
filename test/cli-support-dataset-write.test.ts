import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { datasetValidation } from '../src/adapters/dataset-local.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { qualifyDatasetWrite } from '../src/adapters/dataset-write-checks.js';
import { actionsFor, datasetTables, type JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite, writableDatasetTypes } from '../src/application/dataset-write.js';
import { executeCli, type CliDeps } from '../src/cli.js';
import { runDatasetCommand, runDatasetHelp } from '../src/commands/dataset.js';
import { rootHelp } from '../src/commands/help.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { createBusinessBackend } from './helpers/cli-business-backend.js';
import {
  businessActor,
  businessEdit,
  businessFixture,
  businessIdentity,
  businessOutsider,
  information,
  supportWritableTypes,
  wrappers,
} from './helpers/cli-business-fixtures.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const environment = 'https://example.supabase.co';
const env = buildSupabaseTestEnv({
  TIANGONG_LCA_AUTH_MODE: 'access-token',
  TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
});

function tempDir(t: TestContext, prefix: string) {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('help manifests advertise flowproperty and unitgroup CRUD while keeping lciamethod read-only', async () => {
  assert.deepEqual(writableDatasetTypes, [
    'flow',
    'process',
    'model',
    'source',
    'contact',
    'flowproperty',
    'unitgroup',
  ]);
  const root = JSON.parse(rootHelp('').stdout);
  const group = JSON.parse(runDatasetHelp(['--json']).stdout);
  const groupText = runDatasetHelp([]).stdout;
  const ports = createDatasetPorts(env, async () => {
    throw new Error('help must not touch network');
  });

  for (const type of supportWritableTypes) {
    assert.deepEqual(actionsFor(type), [
      'get',
      'list',
      'versions',
      'contract',
      'list-references',
      'validate',
      'create',
      'save',
      'delete',
    ]);
    assert.deepEqual(root.commands.dataset[type], actionsFor(type));
    assert.deepEqual(group.types[type], actionsFor(type));
    assert.match(groupText, new RegExp(`${type}:.*create \\| save \\| delete`, 'u'));

    for (const action of ['create', 'save', 'delete'] as const) {
      const jsonHelp = await runDatasetCommand([type, action, '--help', '--json'], ports);
      const textHelp = await runDatasetCommand([type, action, '--help'], ports);
      assert.equal(jsonHelp.exitCode, 0);
      assert.equal(textHelp.exitCode, 0);
      const manifest = JSON.parse(jsonHelp.stdout);
      assert.equal(manifest.command, `dataset ${type} ${action}`);
      assert.ok(manifest.implementedActions.includes(action));
      assert.equal(action in manifest.unavailableActions, false);
      assert.deepEqual(manifest.defaults, { dryRun: false });
      assert.ok(manifest.options.includes('input'));
      assert.ok(manifest.options.includes('dry-run'));
      assert.equal(
        manifest.examples[0],
        `tiangong-lca dataset ${type} ${action} --input request.json --dry-run --json`,
      );
      assert.match(textHelp.stdout, new RegExp(`dataset ${type} ${action}`, 'u'));
    }
  }

  assert.deepEqual(actionsFor('lciamethod'), ['contract', 'validate']);
  assert.deepEqual(root.commands.dataset.lciamethod, ['contract', 'validate']);
  const lciaHelp = JSON.parse(
    (await runDatasetCommand(['lciamethod', '--help', '--json'], ports)).stdout,
  );
  for (const action of ['create', 'save', 'delete'] as const) {
    assert.equal(action in lciaHelp.unavailableActions, true);
    const rejected = await runDatasetCommand(['lciamethod', action, '--json'], ports);
    assert.equal(rejected.exitCode, 2);
    assert.equal(JSON.parse(rejected.stdout).error.code, 'CAPABILITY_UNSUPPORTED');
  }
});

for (const type of supportWritableTypes) {
  test(`${type}: rejects identity mismatch, invalid create UUID, wrong actor/state, and stale server CAS without unsafe dispatch`, async (t) => {
    const dir = tempDir(t, `cli-support-guards-${type}-`);
    const backend = createBusinessBackend();
    const content = businessFixture(type);
    const identity = businessIdentity(type, content);
    const writer = datasetWriter(env, backend.fetchImpl, path.join(dir, 'intents'));
    const base = {
      ...identity,
      content,
      requestId: `${type}-guard`,
      expectedActor: businessActor,
      expectedEnvironment: environment,
    };

    // Wrong wrapper object rejected before I/O.
    await assert.rejects(
      writer(type, 'create', { ...base, content: { contactDataSet: {} } }, false),
      new RegExp(`${wrappers[type]} must be a JSON object`, 'u'),
    );

    // UUID and version identity mismatch rejected before I/O.
    await assert.rejects(
      writer(type, 'create', { ...base, id: randomUUID() }, false),
      /Content identity must equal the explicit target id and version/u,
    );
    await assert.rejects(
      writer(type, 'create', { ...base, version: '00.00.002' }, false),
      /Content identity must equal the explicit target id and version/u,
    );
    await assert.rejects(
      writer(
        type,
        'delete',
        {
          id: randomUUID(),
          version: identity.version,
          expectedContent: content,
          requestId: `${type}-del-mismatch`,
          expectedActor: businessActor,
          expectedEnvironment: environment,
        },
        false,
      ),
      /Content identity must equal the explicit target id and version/u,
    );

    // Non-RFC4122 create UUID rejected before I/O.
    const badUuid = `${identity.id.slice(0, 19)}c${identity.id.slice(20)}`;
    const badContent = structuredClone(content);
    const badRoot = badContent[wrappers[type]!] as JsonObject;
    const badInfo = badRoot[information[type]!] as JsonObject;
    (badInfo.dataSetInformation as JsonObject)['common:UUID'] = badUuid;
    await assert.rejects(
      writer(type, 'create', { ...base, id: badUuid, content: badContent }, true),
      /id must be a UUID accepted by the create service/u,
    );
    assert.equal(backend.calls.length, 0);

    // Missing expectedContent on save/delete rejected before I/O.
    await assert.rejects(writer(type, 'save', base, false), /expectedContent/u);
    await assert.rejects(
      writer(
        type,
        'delete',
        {
          ...identity,
          requestId: `${type}-del-missing-expected`,
          expectedActor: businessActor,
          expectedEnvironment: environment,
        },
        false,
      ),
      /content must be a JSON object/u,
    );

    // Seed published (state 100) and foreign-owner drafts; save and delete must fail before dispatch.
    const table = datasetTables[type];
    backend.seed(table, content, businessActor, 100);
    const publishedSave = await writer(
      type,
      'save',
      {
        ...base,
        content: businessEdit(type, content),
        expectedContent: content,
        requestId: `${type}-pub-save`,
      },
      false,
    );
    assert.equal(publishedSave.status, 'failed');
    assert.equal(publishedSave.error?.code, 'SAVE_CONFLICT');
    const publishedDelete = await writer(
      type,
      'delete',
      {
        ...identity,
        expectedContent: content,
        requestId: `${type}-pub-del`,
        expectedActor: businessActor,
        expectedEnvironment: environment,
      },
      false,
    );
    assert.equal(publishedDelete.status, 'failed');
    assert.equal(publishedDelete.error?.code, 'DELETE_CONFLICT');

    backend.seed(table, content, businessOutsider, 0);
    const outsiderSave = await writer(
      type,
      'save',
      {
        ...base,
        content: businessEdit(type, content),
        expectedContent: content,
        requestId: `${type}-outsider-save`,
      },
      false,
    );
    assert.equal(outsiderSave.status, 'failed');
    assert.equal(outsiderSave.error?.code, 'SAVE_CONFLICT');
    assert.equal(backend.calls.filter((c) => c.path.startsWith('/functions/')).length, 0);

    // Seed owner draft and simulate concurrent server-side CAS refusal (409 CONTENT_CONFLICT).
    backend.seed(table, content, businessActor, 0);
    backend.rejectReplies.set('app_dataset_save_draft', {
      code: 'CONTENT_CONFLICT',
      status: 409,
    });
    const casRequest = {
      ...base,
      content: businessEdit(type, content),
      expectedContent: content,
      requestId: `${type}-server-cas`,
    };
    const casRejected = await writer(type, 'save', casRequest, false);
    assert.equal(casRejected.status, 'failed');
    assert.equal(casRejected.outcome, 'service_rejected');
    assert.equal(casRejected.error?.code, 'CONTENT_CONFLICT');
    assert.equal(casRejected.error?.category, 'conflict');
    assert.equal(backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft')).length, 1);

    // Replaying the same rejected requestId returns the original refusal without a second dispatch.
    const casReplay = await writer(type, 'save', casRequest, false);
    assert.equal(casReplay.outcome, 'service_rejected');
    assert.equal(casReplay.error?.code, 'CONTENT_CONFLICT');
    assert.equal(backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft')).length, 1);
  });

  test(`${type}: real qualifyDatasetWrite blocks schema, placeholder, multilingual duplicate, and missing reference errors before dispatch`, async (t) => {
    const dir = tempDir(t, `cli-support-qualify-${type}-`);
    const backend = createBusinessBackend();
    const valid = businessFixture(type);
    const identity = businessIdentity(type, valid);
    const writer = datasetWriter(env, backend.fetchImpl, path.join(dir, 'intents'));
    const makeReq = (content: JsonObject, requestId: string) => ({
      ...identity,
      content,
      requestId,
      expectedActor: businessActor,
      expectedEnvironment: environment,
    });

    // 1. Schema failure (missing required fields).
    const invalidSchema: JsonObject = {
      [wrappers[type]!]: {
        [information[type]!]: { dataSetInformation: { 'common:UUID': identity.id } },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': identity.version },
        },
      },
    };
    const schemaFail = await writer(
      type,
      'create',
      makeReq(invalidSchema, `${type}-bad-schema`),
      false,
    );
    assert.equal(schemaFail.status, 'failed');
    assert.equal(schemaFail.error?.code, 'VALIDATION_REQUIRED');

    // 2. Multilingual duplicate language entry failure.
    const duplicateLang = structuredClone(valid);
    const dupRoot = duplicateLang[wrappers[type]!] as JsonObject;
    const dupInfo = dupRoot[information[type]!] as JsonObject;
    (dupInfo.dataSetInformation as JsonObject)['common:name'] = [
      { '@xml:lang': 'en', '#text': 'Primary name' },
      { '@xml:lang': 'en', '#text': 'Duplicate English name' },
    ];
    const dupCheck = await datasetValidation(type, duplicateLang, ['schema', 'business']);
    assert.equal(dupCheck.status, 'failed');
    assert.ok(
      (dupCheck.issues as Array<{ code: string }>).some(
        (issue) => issue.code === 'duplicate_language_entry',
      ),
    );
    const dupFail = await writer(type, 'create', makeReq(duplicateLang, `${type}-dup-lang`), false);
    assert.equal(dupFail.status, 'failed');
    assert.equal(dupFail.error?.code, 'VALIDATION_REQUIRED');

    // 3. Import placeholder / sentinel content failure.
    const placeholder = businessEdit(type, valid, 'TIDAS_IMPORT_PLACEHOLDER');
    const placeholderFail = await writer(
      type,
      'create',
      makeReq(placeholder, `${type}-placeholder`),
      false,
    );
    assert.equal(placeholderFail.status, 'failed');
    assert.equal(placeholderFail.error?.code, 'VALIDATION_REQUIRED');

    // 4. UnitGroup-specific local content rules (dangling reference unit & duplicate unit ID).
    if (type === 'unitgroup') {
      const danglingRef = structuredClone(valid);
      const root = danglingRef.unitGroupDataSet as JsonObject;
      const info = root.unitGroupInformation as JsonObject;
      (info.quantitativeReference as JsonObject).referenceToReferenceUnit = '99';
      const danglingFail = await writer(
        'unitgroup',
        'create',
        makeReq(danglingRef, 'unitgroup-dangling-ref'),
        false,
      );
      assert.equal(danglingFail.status, 'failed');
      assert.equal(danglingFail.error?.code, 'VALIDATION_REQUIRED');

      const duplicateUnitId = structuredClone(valid);
      const dupUnits = ((duplicateUnitId.unitGroupDataSet as JsonObject).units as JsonObject)
        .unit as JsonObject[];
      dupUnits[1]!['@dataSetInternalID'] = '0';
      const dupUnitFail = await writer(
        'unitgroup',
        'create',
        makeReq(duplicateUnitId, 'unitgroup-dup-unit'),
        false,
      );
      assert.equal(dupUnitFail.status, 'failed');
      assert.equal(dupUnitFail.error?.code, 'VALIDATION_REQUIRED');
    }

    // 5. Remote reference admission failure before dispatch.
    await assert.rejects(
      qualifyDatasetWrite(type, valid, env, async (url) =>
        isSupabaseAuthTokenUrl(url)
          ? makeSupabaseAuthResponse({ userId: businessActor })
          : new Response('[]', { headers: { 'content-type': 'application/json' } }),
      ),
      /reference admission/u,
    );

    // Zero remote mutations were dispatched across all qualification failures.
    assert.equal(backend.calls.filter((c) => c.path.startsWith('/functions/')).length, 0);
  });
}

test('lciamethod remains read-only in executeDatasetWrite and CLI command routing', async (t) => {
  const dir = tempDir(t, 'cli-lcia-readonly-');
  const id = '77777777-7777-4777-8777-777777777777';
  const version = '00.00.001';
  const lciaRequest: JsonObject = {
    id,
    version,
    content: { LCIAMethodDataSet: {} },
    expectedContent: { LCIAMethodDataSet: {} },
    requestId: 'lcia-readonly',
    expectedActor: businessActor,
    expectedEnvironment: environment,
  };
  let touched = false;
  const untouchedPorts = {
    identity: async () => {
      touched = true;
      return { environment, actor: { userId: businessActor } };
    },
    contentIdentity: () => ({ id, version }),
    read: async () => {
      touched = true;
      return { environment, total: 0, records: [] };
    },
    qualify: async () => {
      touched = true;
    },
    withJournal: async <T>(
      _requestId: string,
      _target: JsonObject,
      execute: (journal: {
        path: string;
        read: () => JsonObject | null;
        write: (value: JsonObject) => void;
      }) => Promise<T>,
    ) => {
      touched = true;
      return execute({ path: 'unused', read: () => null, write: () => {} });
    },
    dispatch: async () => {
      touched = true;
      return {};
    },
  };

  for (const action of ['create', 'save', 'delete'] as const) {
    await assert.rejects(
      executeDatasetWrite('lciamethod', action, lciaRequest, false, untouchedPorts),
      /LCIA Method is read-only/u,
    );
    const input = path.join(dir, `lcia-${action}.json`);
    writeFileSync(input, JSON.stringify(lciaRequest));
    const reply = await runDatasetCommand(
      ['lciamethod', action, '--input', input, '--json'],
      createDatasetPorts(env, async () => {
        touched = true;
        throw new Error('must not touch network');
      }),
    );
    assert.equal(reply.exitCode, 2);
    assert.equal(JSON.parse(reply.stdout).error.code, 'CAPABILITY_UNSUPPORTED');
  }
  assert.equal(touched, false);
});

test('dataset batch-apply supports flowproperty and unitgroup CRUD with server CAS, readback, and lciamethod rejection', async (t) => {
  const dir = tempDir(t, 'cli-support-batch-apply-');
  const fpBefore = businessFixture('flowproperty');
  const fpAfter = businessEdit('flowproperty', fpBefore, 'Batch mass update');
  const fpIdentity = businessIdentity('flowproperty', fpBefore);
  const ugBefore = businessFixture('unitgroup');
  const ugAfter = businessEdit('unitgroup', ugBefore, 'Batch unit update');
  const ugIdentity = businessIdentity('unitgroup', ugBefore);
  const manifestPath = path.join(dir, 'support-manifest.json');
  const checkpointPath = path.join(dir, 'support-checkpoint.json');
  const makeBatchDeps = (fetchImpl: FetchLike): CliDeps => ({
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_API_BASE_URL: `${environment}/functions/v1`,
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
    }),
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl,
  });

  writeFileSync(
    manifestPath,
    JSON.stringify({
      concurrency: 2,
      operations: [
        { operationId: 'fp-create', type: 'flowproperty', operation: 'create', content: fpBefore },
        {
          operationId: 'fp-save',
          type: 'flowproperty',
          operation: 'save',
          content: fpAfter,
          expectedJsonOrdered: fpBefore,
        },
        {
          operationId: 'fp-delete',
          type: 'flowproperty',
          operation: 'delete',
          id: fpIdentity.id,
          version: fpIdentity.version,
        },
        { operationId: 'ug-create', type: 'unitgroup', operation: 'create', content: ugBefore },
        {
          operationId: 'ug-save',
          type: 'unitgroup',
          operation: 'save',
          content: ugAfter,
          expectedJsonOrdered: ugBefore,
        },
        {
          operationId: 'ug-delete',
          type: 'unitgroup',
          operation: 'delete',
          id: ugIdentity.id,
          version: ugIdentity.version,
        },
      ],
    }),
  );

  const dryRun = await executeCli(
    ['dataset', 'batch-apply', '--manifest', manifestPath, '--dry-run', '--json'],
    makeBatchDeps(async () => {
      throw new Error('dry-run must not hit network');
    }),
  );
  assert.equal(dryRun.exitCode, 0, dryRun.stdout);
  assert.equal(JSON.parse(dryRun.stdout).data.batch.counts.wouldExecute, 6);

  const backend = createBusinessBackend();
  const liveRun = await executeCli(
    [
      'dataset',
      'batch-apply',
      '--manifest',
      manifestPath,
      '--checkpoint',
      checkpointPath,
      '--readback',
      '--json',
    ],
    makeBatchDeps(backend.fetchImpl),
  );
  assert.equal(liveRun.exitCode, 0, liveRun.stdout);
  const report = JSON.parse(liveRun.stdout).data.batch;
  assert.equal(report.counts.succeeded, 6);
  assert.equal(report.counts.readbackVerified, 6);
  for (const opId of ['fp-save', 'ug-save']) {
    const entry = report.results.find((item: { operationId: string }) => item.operationId === opId);
    assert.equal(entry.casEnforced, true);
  }
  assert.equal(backend.rows.size, 0);
  const functionCalls = backend.calls
    .filter((c) => c.path.startsWith('/functions/'))
    .map((c) => `${c.path.split('/').at(-1)}:${c.body.table}`)
    .sort();
  assert.deepEqual(functionCalls, [
    'app_dataset_create:flowproperties',
    'app_dataset_create:unitgroups',
    'app_dataset_delete:flowproperties',
    'app_dataset_delete:unitgroups',
    'app_dataset_save_draft:flowproperties',
    'app_dataset_save_draft:unitgroups',
  ]);

  // lciamethod remains rejected by dataset batch-apply.
  const lciaManifest = path.join(dir, 'lcia-manifest.json');
  writeFileSync(
    lciaManifest,
    JSON.stringify({
      operations: [
        {
          operationId: 'lcia-create',
          type: 'lciamethod',
          operation: 'create',
          content: { LCIAMethodDataSet: {} },
        },
      ],
    }),
  );
  const lciaRejected = await executeCli(
    ['dataset', 'batch-apply', '--manifest', lciaManifest, '--json'],
    makeBatchDeps(async () => {
      throw new Error('invalid manifest must not hit network');
    }),
  );
  assert.equal(lciaRejected.exitCode, 2);
  assert.equal(JSON.parse(lciaRejected.stdout).error.code, 'BATCH_MANIFEST_INVALID');
});
