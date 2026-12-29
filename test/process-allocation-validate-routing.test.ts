import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { allocationFixture } from './helpers/process-allocation-fixture.js';
import { businessFixture } from './helpers/cli-business-fixtures.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

type Json = Record<string, unknown>;
const object = (value: unknown) => value as Json;
const actor = '00000000-0000-4000-8000-000000000002';
const environment = 'https://example.supabase.co';
const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });

function writeFiles(t: TestContext) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-alloc-route-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return {
    dir,
    write: (name: string, value: unknown) => {
      const file = path.join(dir, name);
      writeFileSync(file, JSON.stringify(value));
      return file;
    },
  };
}

function flowIdentity(flow: Json) {
  const root = object(flow.flowDataSet);
  return {
    id: String(object(object(root.flowInformation).dataSetInformation)['common:UUID']),
    version: String(
      object(object(root.administrativeInformation).publicationAndOwnership)[
        'common:dataSetVersion'
      ],
    ),
  };
}

function processIdentity(payload: Json) {
  const root = object(payload.processDataSet);
  return {
    id: String(object(object(root.processInformation).dataSetInformation)['common:UUID']),
    version: String(
      object(object(root.administrativeInformation).publicationAndOwnership)[
        'common:dataSetVersion'
      ],
    ),
  };
}

function makeTransport(options: { remoteFlows?: Json[]; storedProcess?: Json | null } = {}) {
  const writes: Array<{ url: string; body: Json }> = [];
  let currentProcess: Json | null = options.storedProcess ?? null;
  const flows = options.remoteFlows ?? [];
  const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
    new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json', ...headers },
    });

  const fetchImpl: FetchLike = async (url, init) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
    const req = new URL(url);
    if (req.pathname.endsWith('/auth/v1/user')) return json({ id: actor });

    if (init?.method === 'POST') {
      const body = JSON.parse(String(init.body)) as Json;
      writes.push({ url, body });
      if (req.pathname.endsWith('/app_dataset_create')) {
        currentProcess = object(body.jsonOrdered);
        return json({ ok: true, data: { id: body.id, version: '01.01.000' } });
      }
      if (req.pathname.endsWith('/app_dataset_save_draft')) {
        currentProcess = object(body.jsonOrdered);
        return json({ ok: true, data: { id: body.id, version: body.version } });
      }
    }

    const id = req.searchParams.get('id')?.slice(3);
    const version = req.searchParams.get('version')?.slice(3);
    if (req.pathname.endsWith('/flows')) {
      const matched = flows.filter((doc) => {
        const meta = flowIdentity(doc);
        return (!id || meta.id === id) && (!version || meta.version === version);
      });
      const rows = matched.map((doc) => {
        const meta = flowIdentity(doc);
        return {
          id: meta.id,
          version: meta.version,
          user_id: actor,
          state_code: 100,
          modified_at: '2026-12-28T00:00:00Z',
          json: doc,
          json_ordered: doc,
        };
      });
      return json(rows, 200, {
        'content-range': `0-${Math.max(rows.length - 1, 0)}/${rows.length}`,
      });
    }
    if (req.pathname.endsWith('/processes')) {
      if (!currentProcess) return json([], 200, { 'content-range': '*/0' });
      const meta = processIdentity(currentProcess);
      if ((id && meta.id !== id) || (version && meta.version !== version)) {
        return json([], 200, { 'content-range': '*/0' });
      }
      return json(
        [
          {
            id: meta.id,
            version: meta.version,
            user_id: actor,
            state_code: 0,
            modified_at: '2026-12-28T00:00:00Z',
            json: currentProcess,
            json_ordered: currentProcess,
          },
        ],
        200,
        { 'content-range': '0-0/1' },
      );
    }
    if (req.pathname.endsWith('/lifecyclemodels')) return json([]);
    return json([{ id, version }]);
  };

  return { fetchImpl, writes };
}

test('dataset process validate routes Flow documents from --reference-documents into allocation checks while keeping non-Flow support docs intact (#510)', async (t) => {
  const { write } = writeFiles(t);
  const { payload, context } = allocationFixture('Output', 'Product flow');
  const flowDoc = context.flow_documents[0]!;
  const flowPropertyDoc = businessFixture('flowproperty');
  const unitGroupDoc = businessFixture('unitgroup');

  const input = write('process.json', payload);
  const refs = write('refs.json', { documents: [flowDoc, flowPropertyDoc, unitGroupDoc] });
  const ports = createDatasetPorts(env, makeTransport().fetchImpl);

  const passed = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      refs,
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(passed.exitCode, 0, passed.stdout);
  const passedBody = JSON.parse(passed.stdout);
  assert.equal(passedBody.outcome, 'validation_passed');
  assert.equal(passedBody.data.validation.allocation_semantics.status, 'passed');
  assert.equal(passedBody.data.validation.allocation_semantics.dependencies.length, 1);
  assert.equal(passedBody.data.validation.flow_reference_names.status, 'passed');
  assert.equal(passedBody.data.validation.flow_reference_names.dependencies.length, 1);
  assert.ok(!passedBody.completeness.notChecked.includes('process_allocation_semantics'));

  // Without --reference-documents, valid allocated Process remains validation_incomplete.
  const unresolved = await runDatasetCommand(
    ['process', 'validate', '--input', input, '--checks', 'schema,business', '--json'],
    ports,
  );
  assert.equal(unresolved.exitCode, 1);
  const unresolvedBody = JSON.parse(unresolved.stdout);
  assert.equal(unresolvedBody.outcome, 'validation_incomplete');
  assert.equal(unresolvedBody.data.validation.status, 'incomplete');
  assert.equal(unresolvedBody.data.validation.allocation_semantics.status, 'unresolved');
  assert.ok(unresolvedBody.completeness.notChecked.includes('process_allocation_semantics'));

  // Elementary target Flow in --reference-documents must fail allocation semantics.
  const elementaryRefs = write('elementary-refs.json', {
    documents: [allocationFixture('Output', 'Elementary flow').context.flow_documents[0]],
  });
  const elementary = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      elementaryRefs,
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(elementary.exitCode, 1);
  const elementaryBody = JSON.parse(elementary.stdout);
  assert.equal(elementaryBody.outcome, 'validation_failed');
  assert.equal(elementaryBody.data.validation.allocation_semantics.status, 'failed');

  // Malformed Flow document in --reference-documents must fail closed.
  const brokenRefs = write('broken-refs.json', { documents: [{ flowDataSet: { broken: true } }] });
  const broken = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      brokenRefs,
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(broken.exitCode, 1);
  const brokenBody = JSON.parse(broken.stdout);
  assert.equal(brokenBody.outcome, 'validation_failed');
  assert.equal(brokenBody.data.validation.allocation_semantics.status, 'failed');

  // Help advertises allocation semantic checks for --reference-documents.
  const helpRes = await runDatasetCommand(['process', 'validate', '--help', '--json'], ports);
  assert.equal(helpRes.exitCode, 0);
  assert.match(JSON.parse(helpRes.stdout).request.referenceDocuments, /allocation/iu);
});

test('online process validate and guarded create/save bind fetched remote Flow documents to allocation semantics and block forged/missing Flows (#510)', async (t) => {
  const { dir, write } = writeFiles(t);
  const { payload, context } = allocationFixture('Output', 'Product flow');
  const flowDoc = context.flow_documents[0]!;
  const input = write('process.json', payload);
  const localRefs = write('local-refs.json', { documents: [flowDoc] });

  // 1. Remote Flow present -> validate --checks schema,business,references passes without local --reference-documents.
  const presentTransport = makeTransport({ remoteFlows: [flowDoc] });
  const presentPorts = createDatasetPorts(env, presentTransport.fetchImpl);
  const remotePass = await runDatasetCommand(
    ['process', 'validate', '--input', input, '--checks', 'schema,business,references', '--json'],
    presentPorts,
  );
  assert.equal(remotePass.exitCode, 0, remotePass.stdout);
  const remotePassBody = JSON.parse(remotePass.stdout);
  assert.equal(remotePassBody.outcome, 'validation_passed');
  assert.equal(remotePassBody.data.validation.local.allocation_semantics.status, 'passed');

  // 2. Remote Flow missing -> supplied local --reference-documents cannot spoof online allocation coverage.
  const missingTransport = makeTransport({ remoteFlows: [] });
  const missingPorts = createDatasetPorts(env, missingTransport.fetchImpl);
  const remoteMissing = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      localRefs,
      '--checks',
      'schema,business,references',
      '--json',
    ],
    missingPorts,
  );
  assert.equal(remoteMissing.exitCode, 1);
  const remoteMissingBody = JSON.parse(remoteMissing.stdout);
  assert.equal(remoteMissingBody.outcome, 'validation_failed');
  assert.equal(remoteMissingBody.data.validation.local.status, 'incomplete');
  assert.equal(remoteMissingBody.data.validation.local.allocation_semantics.status, 'unresolved');
  assert.ok(remoteMissingBody.completeness.notChecked.includes('process_allocation_semantics'));

  // 2b. Remote Flow present + stale/conflicting local Flow in --reference-documents -> conflict blocks allocation.
  const staleFlow = structuredClone(flowDoc);
  object(object(object(staleFlow.flowDataSet).flowInformation).dataSetInformation)[
    'common:generalComment'
  ] = { '@xml:lang': 'en', '#text': 'Stale local copy' };
  const staleRefs = write('stale-refs.json', {
    documents: [staleFlow, businessFixture('flowproperty')],
  });
  const staleRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      staleRefs,
      '--checks',
      'schema,business,references',
      '--json',
    ],
    presentPorts,
  );
  assert.equal(staleRes.exitCode, 1);
  const staleBody = JSON.parse(staleRes.stdout);
  assert.equal(staleBody.data.validation.local.allocation_semantics.status, 'unresolved');
  assert.ok(staleBody.completeness.notChecked.includes('process_allocation_semantics'));

  // 3. Guarded create and save with valid remote Product Flow succeed; guarded create with remote Elementary Flow blocks with zero writes.
  const identity = processIdentity(payload);
  const createInput = write('create.json', {
    ...identity,
    content: payload,
    requestId: 'alloc-create-ok',
    expectedActor: actor,
    expectedEnvironment: environment,
  });
  const okTransport = makeTransport({ remoteFlows: [flowDoc] });
  const okPorts = createDatasetPorts(env, okTransport.fetchImpl);
  okPorts.mutate = datasetWriter(env, okTransport.fetchImpl, path.join(dir, 'intents-ok'));
  const created = await runDatasetCommand(
    ['process', 'create', '--input', createInput, '--json'],
    okPorts,
  );
  assert.equal(created.exitCode, 0, created.stdout);
  assert.equal(JSON.parse(created.stdout).outcome, 'dataset_written');
  assert.equal(okTransport.writes.length, 1);

  const edited = structuredClone(payload);
  object(object(object(edited.processDataSet).processInformation).dataSetInformation)[
    'common:generalComment'
  ] = { '@xml:lang': 'en', '#text': 'Updated allocated draft' };
  const saveInput = write('save.json', {
    ...identity,
    content: edited,
    expectedContent: payload,
    requestId: 'alloc-save-ok',
    expectedActor: actor,
    expectedEnvironment: environment,
  });
  const saved = await runDatasetCommand(
    ['process', 'save', '--input', saveInput, '--json'],
    okPorts,
  );
  assert.equal(saved.exitCode, 0, saved.stdout);
  assert.equal(JSON.parse(saved.stdout).outcome, 'dataset_written');
  assert.equal(okTransport.writes.length, 2);

  const elemFlow = allocationFixture('Output', 'Elementary flow').context.flow_documents[0]!;
  const blockedTransport = makeTransport({ remoteFlows: [elemFlow] });
  const blockedPorts = createDatasetPorts(env, blockedTransport.fetchImpl);
  blockedPorts.mutate = datasetWriter(
    env,
    blockedTransport.fetchImpl,
    path.join(dir, 'intents-no'),
  );
  const blocked = await runDatasetCommand(
    ['process', 'create', '--input', createInput, '--json'],
    blockedPorts,
  );
  assert.equal(blocked.exitCode, 1);
  assert.equal(JSON.parse(blocked.stdout).error.code, 'VALIDATION_REQUIRED');
  assert.equal(blockedTransport.writes.length, 0);
});

test('hard schema, authoring, content, and allocation failures are never downgraded to validation_incomplete alongside unresolved allocation evidence (#539)', async (t) => {
  const { write } = writeFiles(t);
  const ports = createDatasetPorts(env, makeTransport().fetchImpl);

  // 1. Hard schema failure + unresolved allocation evidence.
  const schemaInvalid = structuredClone(allocationFixture('Output', 'Product flow').payload);
  delete object(object(schemaInvalid.processDataSet).modellingAndValidation).complianceDeclarations;
  const schemaRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      write('schema-invalid.json', schemaInvalid),
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(schemaRes.exitCode, 1);
  const schemaBody = JSON.parse(schemaRes.stdout);
  assert.equal(schemaBody.outcome, 'validation_failed');
  assert.equal(schemaBody.data.validation.status, 'failed');
  assert.equal(schemaBody.data.validation.validation_layers.schema.status, 'failed');
  assert.equal(schemaBody.data.validation.allocation_semantics.status, 'unresolved');
  assert.ok(schemaBody.completeness.notChecked.includes('process_allocation_semantics'));

  // 2. Hard authoring_evidence failure (empty [] annualSupplyOrProductionVolume, schema passes) + unresolved allocation evidence.
  const authoringInvalid = structuredClone(allocationFixture('Output', 'Product flow').payload);
  object(
    object(object(authoringInvalid.processDataSet).modellingAndValidation)
      .dataSourcesTreatmentAndRepresentativeness,
  ).annualSupplyOrProductionVolume = [];
  const authoringRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      write('authoring-invalid.json', authoringInvalid),
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(authoringRes.exitCode, 1);
  const authoringBody = JSON.parse(authoringRes.stdout);
  assert.equal(authoringBody.outcome, 'validation_failed');
  assert.equal(authoringBody.data.validation.status, 'failed');
  assert.equal(authoringBody.data.validation.validation_layers.schema.status, 'passed');
  assert.equal(authoringBody.data.validation.validation_layers.authoring_evidence.status, 'failed');
  assert.equal(authoringBody.data.validation.allocation_semantics.status, 'unresolved');

  // 3. Hard content failure (placeholder text) + unresolved allocation evidence.
  const contentInvalid = structuredClone(allocationFixture('Output', 'Product flow').payload);
  object(object(object(contentInvalid.processDataSet).processInformation).dataSetInformation)[
    'common:generalComment'
  ] = { '@xml:lang': 'en', '#text': 'tidas_import_placeholder_value' };
  const contentRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      write('content-invalid.json', contentInvalid),
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(contentRes.exitCode, 1);
  const contentBody = JSON.parse(contentRes.stdout);
  assert.equal(contentBody.outcome, 'validation_failed');
  assert.equal(contentBody.data.validation.status, 'failed');
  assert.equal(contentBody.data.validation.validation_layers.content.status, 'failed');
  assert.equal(contentBody.data.validation.allocation_semantics.status, 'unresolved');

  // 4. Hard allocation defect (invalid fraction) alongside unresolved allocation Flow evidence.
  const mixedAlloc = structuredClone(allocationFixture('Output', 'Product flow').payload);
  const exchanges = object(object(mixedAlloc.processDataSet).exchanges).exchange as Json[];
  object(object(exchanges[0]!.allocations).allocation)['@allocatedFraction'] = '150';
  const mixedAllocRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      write('mixed-alloc.json', mixedAlloc),
      '--checks',
      'schema,business',
      '--json',
    ],
    ports,
  );
  assert.equal(mixedAllocRes.exitCode, 1);
  const mixedAllocBody = JSON.parse(mixedAllocRes.stdout);
  assert.equal(mixedAllocBody.outcome, 'validation_failed');
  assert.equal(mixedAllocBody.data.validation.status, 'failed');
  assert.equal(mixedAllocBody.data.validation.allocation_semantics.status, 'unresolved');
});

test('online validation rejects malformed supplied Flow docs and refuses local coverage for unreadable remote rows or embedded semantic_context (#510)', async (t) => {
  const { write } = writeFiles(t);
  const { payload, context } = allocationFixture('Output', 'Product flow');
  const flowDoc = context.flow_documents[0]!;
  const meta = flowIdentity(flowDoc);
  const input = write('process.json', payload);
  const localRefs = write('local-refs.json', { documents: [flowDoc] });

  // 1. Unreadable remote observations (null body, duplicate rows, mismatched id) must not receive local allocation coverage.
  const unreadableCases = [
    [{ id: meta.id, version: meta.version, json_ordered: null }],
    [
      { id: meta.id, version: meta.version, json_ordered: flowDoc },
      { id: meta.id, version: meta.version, json_ordered: flowDoc },
    ],
    [{ id: '99999999-9999-4999-8999-999999999999', version: meta.version, json_ordered: flowDoc }],
  ];
  for (const rows of unreadableCases) {
    const fetchImpl: FetchLike = async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
      const req = new URL(url);
      if (
        req.pathname.endsWith('/flows') &&
        req.searchParams.get('select')?.includes('json_ordered')
      ) {
        return new Response(JSON.stringify(rows), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (req.pathname.endsWith('/lifecyclemodels')) {
        return new Response(JSON.stringify([]), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response(
        JSON.stringify([
          {
            id: req.searchParams.get('id')?.slice(3),
            version: req.searchParams.get('version')?.slice(3),
          },
        ]),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    };
    const res = await runDatasetCommand(
      [
        'process',
        'validate',
        '--input',
        input,
        '--reference-documents',
        localRefs,
        '--checks',
        'schema,business,references',
        '--json',
      ],
      createDatasetPorts(env, fetchImpl),
    );
    assert.equal(res.exitCode, 1);
    const body = JSON.parse(res.stdout);
    assert.equal(body.data.validation.local.allocation_semantics.status, 'unresolved');
    assert.ok(body.completeness.notChecked.includes('process_allocation_semantics'));
  }

  // 2. Embedded semantic_context.flow_documents inside candidate JSON cannot satisfy online allocation coverage.
  const embedded = write('embedded.json', {
    ...payload,
    semantic_context: { flow_documents: [flowDoc] },
  });
  const embeddedRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      embedded,
      '--checks',
      'schema,business,references',
      '--json',
    ],
    createDatasetPorts(env, makeTransport({ remoteFlows: [] }).fetchImpl),
  );
  assert.equal(embeddedRes.exitCode, 1);
  const embeddedBody = JSON.parse(embeddedRes.stdout);
  assert.equal(embeddedBody.data.validation.local.allocation_semantics.status, 'unresolved');
  assert.ok(embeddedBody.completeness.notChecked.includes('process_allocation_semantics'));

  // 3. Malformed Flow document in --reference-documents still fails closed online even when remote Flow is valid.
  const malformedRefs = write('malformed-online.json', {
    documents: [{ flowDataSet: { broken: true } }],
  });
  const malformedRes = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      malformedRefs,
      '--checks',
      'schema,business,references',
      '--json',
    ],
    createDatasetPorts(env, makeTransport({ remoteFlows: [flowDoc] }).fetchImpl),
  );
  assert.equal(malformedRes.exitCode, 1);
  const malformedBody = JSON.parse(malformedRes.stdout);
  assert.equal(malformedBody.outcome, 'validation_failed');
  assert.equal(malformedBody.data.validation.local.allocation_semantics.status, 'failed');
});

test('guarded create and save reject remote Flow body drift between qualification and dispatch with zero writes (#510)', async (t) => {
  const { dir, write } = writeFiles(t);
  const { payload, context } = allocationFixture('Output', 'Product flow');
  const flowDoc = context.flow_documents[0]!;
  const driftedFlow = structuredClone(flowDoc);
  object(object(object(driftedFlow.flowDataSet).flowInformation).dataSetInformation)[
    'common:generalComment'
  ] = { '@xml:lang': 'en', '#text': 'Drifted between qualification and dispatch' };
  const identity = processIdentity(payload);
  const edited = structuredClone(payload);
  object(object(object(edited.processDataSet).processInformation).dataSetInformation)[
    'common:generalComment'
  ] = { '@xml:lang': 'en', '#text': 'Edited process draft' };

  for (const action of ['create', 'save'] as const) {
    let flowReadCount = 0;
    const writes: Array<{ url: string; body: Json }> = [];
    const json = (body: unknown, headers: Record<string, string> = {}) =>
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { 'content-type': 'application/json', ...headers },
      });
    const fetchImpl: FetchLike = async (url, init) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
      const req = new URL(url);
      if (req.pathname.endsWith('/auth/v1/user')) return json({ id: actor });
      if (init?.method === 'POST') {
        writes.push({ url, body: JSON.parse(String(init.body)) as Json });
        return json({ ok: true, data: identity });
      }
      const id = req.searchParams.get('id')?.slice(3);
      const version = req.searchParams.get('version')?.slice(3);
      if (
        req.pathname.endsWith('/flows') &&
        req.searchParams.get('select')?.includes('json_ordered')
      ) {
        flowReadCount += 1;
        const doc = flowReadCount === 1 ? flowDoc : driftedFlow;
        return json([{ id, version, json_ordered: doc }]);
      }
      if (req.pathname.endsWith('/processes')) {
        return action === 'save'
          ? json(
              [
                {
                  id: identity.id,
                  version: identity.version,
                  user_id: actor,
                  state_code: 0,
                  modified_at: '2026-12-28T00:00:00Z',
                  json: payload,
                  json_ordered: payload,
                },
              ],
              { 'content-range': '0-0/1' },
            )
          : json([], { 'content-range': '*/0' });
      }
      if (req.pathname.endsWith('/lifecyclemodels')) return json([]);
      return json([{ id, version }]);
    };

    const ports = createDatasetPorts(env, fetchImpl);
    ports.mutate = datasetWriter(env, fetchImpl, path.join(dir, `drift-${action}`));
    const requestInput = write(`drift-${action}.json`, {
      ...identity,
      content: action === 'create' ? payload : edited,
      ...(action === 'save' ? { expectedContent: payload } : {}),
      requestId: `drift-${action}-req`,
      expectedActor: actor,
      expectedEnvironment: environment,
    });
    const res = await runDatasetCommand(
      ['process', action, '--input', requestInput, '--json'],
      ports,
    );
    assert.equal(res.exitCode, 1);
    const body = JSON.parse(res.stdout);
    assert.equal(body.error.code, 'PROCESS_FLOW_NAME_ADMISSION_BLOCKED');
    assert.equal(body.data.stage, 'preflight');
    assert.ok(
      body.data.validation.flow_reference_names.issues.some(
        (issue: { code: string }) => issue.code === 'flow_reference_evidence_conflict',
      ),
    );
    assert.equal(writes.length, 0);
  }
});
