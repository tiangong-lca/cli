import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { qualifyDatasetWrite } from '../src/adapters/dataset-write-checks.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { createDatasetRecord, saveDraftDatasetRecord } from '../src/lib/dataset/command.js';
import { saveDraftMaintenanceRow } from '../src/lib/maintenance/remote.js';
import { syncLifecyclemodelBundleRecord } from '../src/lib/model/bundle-save.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  makeSupabaseAuthResponse,
  isSupabaseAuthTokenUrl,
  buildSupabaseTestEnv,
} from './helpers/supabase-auth.js';
import { CliError } from '../src/shared/errors.js';
import {
  bindCurrentFlowNameEvidence,
  DEFAULT_FLOW_NAME_LOOKUP_CONCURRENCY,
  flowNameReadContext,
  populateGeneratedProcessFlowNames,
  readExactFlowNameEvidence,
  ProcessFlowNameLookupError,
} from '../src/lib/validation/process-flow-reference-names.js';
import { loadDistModule } from './helpers/load-dist-module.js';
import {
  allocationFixture,
  processTransportFixture,
} from './helpers/process-allocation-fixture.js';
import { businessFixture } from './helpers/cli-business-fixtures.js';
import { resolveDatasetCommandTransport } from '../src/lib/dataset/command.js';
import type { ResponseLike } from '../src/lib/transport/http.js';

type Json = Record<string, unknown>;
const object = (value: unknown) => value as Json;
const localized = (text: string) => ({ '@xml:lang': 'en', '#text': text });
const plant = 'Steel; hot rolled; production mix; at plant';
const later = 'Steel; cold rolled';
const flowId = '22222222-2222-4222-8222-222222222222';
const v1 = '01.00.000';
const v2 = '01.00.001';
const actor = '00000000-0000-4000-8000-000000000002';
const environment = 'https://example.supabase.co';
const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
const expectedPath =
  'processDataSet.exchanges.exchange.1.referenceToFlowDataSet.common:shortDescription';

function flowDocument(version: string) {
  return {
    flowDataSet: {
      flowInformation: {
        dataSetInformation: {
          'common:UUID': flowId,
          name:
            version === v1
              ? {
                  baseName: localized('Steel'),
                  treatmentStandardsRoutes: localized('hot rolled'),
                  mixAndLocationTypes: localized('production mix'),
                  flowProperties: localized('at plant'),
                }
              : {
                  baseName: localized('Steel'),
                  treatmentStandardsRoutes: localized('cold rolled'),
                },
        },
      },
      administrativeInformation: { publicationAndOwnership: { 'common:dataSetVersion': version } },
    },
  };
}

function processFixture(description = plant, secondVersion = v1) {
  const content = processTransportFixture();
  const root = object(content.processDataSet);
  const first = (object(root.exchanges).exchange as Json[])[0];
  object(first.referenceToFlowDataSet)['common:shortDescription'] = localized(plant);
  const second = structuredClone(first);
  second['@dataSetInternalID'] = '2';
  second.exchangeDirection = 'Input';
  second.quantitativeReference = false;
  object(second.referenceToFlowDataSet)['@version'] = secondVersion;
  object(second.referenceToFlowDataSet)['common:shortDescription'] = localized(description);
  root.exchanges = { exchange: [first, second] };
  const identity = object(object(root.processInformation).dataSetInformation);
  const publication = object(object(root.administrativeInformation).publicationAndOwnership);
  return {
    content,
    id: String(identity['common:UUID']),
    version: String(publication['common:dataSetVersion']),
  };
}

function files(t: TestContext) {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'cli-flow-name-test-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  return (name: string, content: unknown) => {
    const file = path.join(directory, name);
    writeFileSync(file, JSON.stringify(content));
    return file;
  };
}

function transport(overriddenRows?: unknown[], status = 200) {
  const reads: string[] = [];
  const exactVersions = new Map<string, string>();
  const writes: Array<{ url: string; body: Json }> = [];
  const json = (body: unknown, code = 200) =>
    new Response(JSON.stringify(body), {
      status: code,
      headers: { 'content-type': 'application/json' },
    });
  const fetchImpl: FetchLike = async (url, init) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
    const request = new URL(url);
    if (request.pathname.endsWith('/auth/v1/user')) return json({ id: actor });
    if (init?.method === 'POST') {
      const body = JSON.parse(String(init.body)) as Json;
      writes.push({ url, body });
      return json({
        ok: true,
        data: { id: body.id, version: body.version },
        modelId: body.modelId,
        version: v1,
      });
    }
    const id = request.searchParams.get('id')?.slice(3);
    const requestedVersion = request.searchParams.get('version')?.slice(3);
    if (id && requestedVersion) exactVersions.set(id, requestedVersion);
    const version = requestedVersion ?? exactVersions.get(id ?? '') ?? v1;
    if (
      request.pathname.endsWith('/flows') &&
      request.searchParams.get('select')?.includes('json_ordered')
    ) {
      assert.equal(id, flowId);
      assert.ok(request.searchParams.has('version'));
      assert.match(new Headers(init?.headers).get('authorization') ?? '', /^Bearer .+/u);
      reads.push(version);
      return json(overriddenRows ?? [{ id, version, json_ordered: flowDocument(version) }], status);
    }
    if (request.pathname.endsWith('/lifecyclemodels')) return json([]);
    return json([{ id, version }]);
  };
  const command = {
    functionsBaseUrl: environment + '/functions/v1',
    publishableKey: 'synthetic-publishable-key',
    accessToken: 'synthetic-access-token',
    timeoutMs: 1_000,
    fetchImpl,
  };
  const maintenance = {
    project_ref: 'example',
    rest_base_url: environment + '/rest/v1',
    publishable_key: command.publishableKey,
    access_token: command.accessToken,
    account: { user_id: actor, email: 'fixture@example.test', session_source: 'synthetic' },
    fetch_impl: fetchImpl,
    timeout_ms: 1_000,
  };
  return { reads, writes, fetchImpl, command, maintenance };
}

test('source and emitted name admission retain conflicts and exclude local-only versions', async () => {
  const current = { uuid: flowId, version: v1, document: flowDocument(v1) };
  const different = { ...current, document: { ...current.document, marker: 'changed' } };
  const unread = { uuid: flowId, version: v2, document: flowDocument(v2) };
  assert.deepEqual(bindCurrentFlowNameEvidence([current], [different, unread]), [
    current,
    different,
  ]);
  const dist = await loadDistModule<
    typeof import('../src/lib/validation/process-flow-reference-names.js')
  >('src/lib/validation/process-flow-reference-names.js');
  assert.deepEqual(dist.bindCurrentFlowNameEvidence([current], [different, unread]), [
    current,
    different,
  ]);
});

test('public Process validation distinguishes schema, offline and exact online evidence', async (t) => {
  const file = files(t);
  const { content } = processFixture('Steel');
  const input = file('process.json', content);
  const references = file('flows.json', { documents: [flowDocument(v1)] });
  const io = transport();
  const ports = createDatasetPorts(env, io.fetchImpl);
  const validate = async (checks: string, extras: string[] = []) => {
    const response = await runDatasetCommand(
      ['process', 'validate', '--input', input, '--checks', checks, ...extras, '--json'],
      ports,
    );
    return { exitCode: response.exitCode, result: JSON.parse(response.stdout) };
  };
  const schema = await validate('schema');
  assert.equal(schema.exitCode, 0);
  assert.ok(
    schema.result.data.validation.notChecked.includes('process_exchange_flow_reference_names'),
  );
  const missing = await validate('business');
  assert.equal(missing.result.data.validation.flow_reference_names.status, 'unresolved');
  assert.equal(missing.exitCode, 1);
  const mismatch = await validate('schema,business', ['--reference-documents', references]);
  assert.equal(mismatch.result.outcome, 'validation_failed');
  assert.equal(mismatch.result.data.validation.flow_reference_names.issues[0].path, expectedPath);
  assert.deepEqual(io.reads, []);
  const online = await validate('references');
  assert.equal(online.exitCode, 1);
  assert.equal(online.result.data.validation.flow_reference_names.issues[0].params.expected, plant);
  assert.deepEqual(io.reads, [v1]);
  assert.deepEqual(io.writes, []);
  assert.deepEqual(JSON.parse(readFileSync(input, 'utf8')), content);
});

test('an online exact name check cannot substitute supplied local evidence for unreadable Flow content', async (t) => {
  const file = files(t);
  const { content } = processFixture();
  const input = file('valid-process.json', content);
  const references = file('flow-documents.json', { documents: [flowDocument(v1)] });
  const io = transport([]);
  const ports = createDatasetPorts(env, io.fetchImpl);
  for (const [checks, extras] of [
    ['schema,references', []],
    ['schema,business,references', ['--reference-documents', references]],
  ] as const) {
    const result = await runDatasetCommand(
      ['process', 'validate', '--input', input, '--checks', checks, ...extras, '--json'],
      ports,
    );
    assert.equal(result.exitCode, 1);
    const report = JSON.parse(result.stdout).data.validation;
    assert.equal(report.status, 'incomplete', result.stdout);
    assert.equal(report.flow_reference_names.status, 'unresolved');
    assert.ok(report.notChecked.includes('process_exchange_flow_reference_names'));
  }
  assert.deepEqual(io.writes, []);
});

test('public create and save reject the later non-allocation occurrence before any write', async (t) => {
  const file = files(t);
  const candidate = processFixture('Steel');
  const io = transport();
  const ports = createDatasetPorts(env, io.fetchImpl);
  const stateDirectory = mkdtempSync(path.join(os.tmpdir(), 'cli-flow-name-journals-'));
  t.after(() => rmSync(stateDirectory, { recursive: true, force: true }));
  ports.mutate = datasetWriter(env, io.fetchImpl, stateDirectory);
  for (const action of ['create', 'save']) {
    const input = file(action + '.json', {
      ...candidate,
      expectedActor: actor,
      expectedEnvironment: environment,
      requestId: 'flow-name-test-' + action,
      ...(action === 'save' ? { expectedContent: processFixture().content } : {}),
    });
    const response = await runDatasetCommand(
      ['process', action, '--input', input, '--json'],
      ports,
    );
    assert.equal(response.exitCode, 1);
    const result = JSON.parse(response.stdout);
    assert.equal(result.error.code, 'PROCESS_FLOW_NAME_ADMISSION_BLOCKED');
    const findings = result.data.validation.flow_reference_names;
    assert.equal(findings.issues[0].path, expectedPath);
    assert.equal(findings.issues[0].params.actual, 'Steel');
    assert.equal(findings.issues[0].params.expected, plant);
  }
  assert.deepEqual(io.reads, [v1, v1]);
  assert.deepEqual(io.writes, []);
});

test('qualification errors remain usable by callers that present the original thrown admission error', async (t) => {
  const file = files(t);
  const candidate = processFixture('Steel');
  const io = transport();
  let failure: unknown;
  try {
    await qualifyDatasetWrite('process', candidate.content, env, io.fetchImpl);
  } catch (error) {
    failure = error;
  }
  assert.ok(failure instanceof Error);
  const ports = createDatasetPorts(env, io.fetchImpl);
  ports.mutate = async () => {
    throw failure;
  };
  const result = await runDatasetCommand(
    ['process', 'create', '--input', file('request.json', candidate), '--json'],
    ports,
  );
  const value = JSON.parse(result.stdout);
  assert.equal(result.exitCode, 1);
  assert.equal(value.error.code, 'PROCESS_FLOW_NAME_ADMISSION_BLOCKED');
  assert.equal(value.data.validation.flow_reference_names.issues[0].path, expectedPath);
  assert.deepEqual(io.writes, []);
});

test('native dispatch validates the exact payload and current selected versions independently of preflight', async () => {
  const invalid = processFixture(later);
  const io = transport();
  const options = {
    id: invalid.id,
    version: invalid.version,
    transport: io.command,
    payload: invalid.content,
  };
  let dispatches = 0;
  for (const write of [createDatasetRecord, saveDraftDatasetRecord]) {
    await assert.rejects(
      write({
        ...options,
        table: 'processes',
        beforeDispatch: () => {
          dispatches++;
        },
      }),
      /name check failed/u,
    );
  }
  assert.equal(dispatches, 0);
  assert.equal(io.writes.length, 0);
  const correctVersions = processFixture(later, v2);
  await createDatasetRecord({
    ...options,
    table: 'processes',
    payload: correctVersions.content,
    beforeDispatch: () => {
      dispatches++;
    },
  });
  assert.equal(dispatches, 1);
  assert.deepEqual(io.reads, [v1, v1, v1, v2]);
  assert.deepEqual(io.writes[0].body.jsonOrdered, correctVersions.content);
});

test('final write uses the same authenticated Flow documents for names and allocation', async () => {
  const { payload, context } = allocationFixture();
  const io = transport([{ id: flowId, version: v1, json_ordered: context.flow_documents[0] }]);
  await createDatasetRecord({
    id: '77777777-7777-4777-8777-777777777777',
    table: 'processes',
    payload,
    extraData: { semantic_context: context },
    transport: io.command,
  });
  assert.deepEqual(io.reads, [v1]);
  assert.equal(io.writes.length, 1);
});

test('maintenance and bundle prevent any write for a mismatched Process candidate', async () => {
  const valid = processFixture();
  const invalid = processFixture('Steel');
  const io = transport();
  const options = {
    context: io.maintenance,
    table: 'processes' as const,
    id: invalid.id,
    version: invalid.version,
    modelId: null,
    ruleVerification: null,
    audit: {},
  };
  await assert.rejects(
    saveDraftMaintenanceRow({ ...options, payload: invalid.content }),
    /name check failed/u,
  );
  const bundle = {
    id: '00000000-0000-4000-8000-000000000003',
    version: v1,
    payload: { lifeCycleModelDataSet: {} },
    env,
    fetchImpl: io.fetchImpl,
  };
  await assert.rejects(
    syncLifecyclemodelBundleRecord({
      ...bundle,
      metadata: {
        processMutations: [
          { op: 'create', id: valid.id, jsonOrdered: valid.content },
          { op: 'update', id: invalid.id, jsonOrdered: invalid.content },
        ],
      },
    }),
    /name check failed/u,
  );
  assert.deepEqual(io.writes, []);
  assert.deepEqual(io.reads, [v1, v1]);
  await assert.rejects(
    syncLifecyclemodelBundleRecord({
      ...bundle,
      metadata: { processMutations: [{ op: 'update', id: invalid.id }] },
    }),
    /complete jsonOrdered/u,
  );
  await saveDraftMaintenanceRow({ ...options, payload: valid.content });
  await syncLifecyclemodelBundleRecord({
    ...bundle,
    metadata: {
      processMutations: [
        { op: 'delete', id: invalid.id, version: invalid.version },
        { op: 'create', id: valid.id, jsonOrdered: valid.content },
      ],
    },
  });
  assert.equal(io.writes.length, 2);
});

test('missing, ambiguous and conflicting Flow observations cannot qualify a direct write', async () => {
  const { id, version, content } = processFixture();
  const flow = flowDocument(v1);
  for (const rows of [
    [],
    [null],
    [{ id: 'other', version: v1, json_ordered: flow }],
    [{ id: flowId, version: v2, json_ordered: flow }],
    [{ id: flowId, version: v1, json_ordered: null }],
    [
      { id: flowId, version: v1, json_ordered: flow },
      { id: flowId, version: v1, json_ordered: flow },
    ],
    [{ id: flowId, version: v1, json_ordered: flowDocument(v2) }],
  ]) {
    const io = transport(rows);
    await assert.rejects(
      createDatasetRecord({ id, payload: content, table: 'processes', transport: io.command }),
      /name check unresolved/u,
    );
    assert.deepEqual(io.writes, []);
  }
  const io = transport();
  await assert.rejects(
    saveDraftDatasetRecord({
      id,
      version,
      payload: content,
      table: 'processes',
      transport: io.command,
      extraData: {
        semantic_context: { flow_documents: [{ ...flow, synthetic: 'different exact content' }] },
      },
    }),
    /name check unresolved/u,
  );
  assert.deepEqual(io.writes, []);
  const remoteError = transport([], 403);
  await assert.rejects(
    createDatasetRecord({
      id,
      payload: content,
      table: 'processes',
      transport: remoteError.command,
    }),
    /Could not read the selected Flow/u,
  );
  assert.deepEqual(remoteError.writes, []);
});

test('mixed exact-name reads preserve exchange positions, local evidence, and safe service diagnostics', async (t) => {
  const file = files(t);
  const { content } = processFixture();
  const { exchange } = object(object(content.processDataSet).exchanges) as { exchange: Json[] };
  const missingId = '33333333-3333-4333-8333-333333333333';
  const refusedId = '44444444-4444-4444-8444-444444444444';
  const refused = structuredClone(exchange[1]!);
  exchange.push(refused);
  for (const [index, id] of [flowId, missingId, refusedId].entries()) {
    const item = exchange[index]!;
    item['@dataSetInternalID'] = String((index + 1) * 101);
    object(item.referenceToFlowDataSet)['@refObjectId'] = id;
  }
  const documents = [flowId, missingId, refusedId].map((id) => {
    const document = flowDocument(v1);
    document.flowDataSet.flowInformation.dataSetInformation['common:UUID'] = id;
    return document;
  });
  let refusal: 'response' | 'disconnect' | 'bad-reply' = 'response';
  const calls: string[] = [];
  const fetch: FetchLike = async (url) => {
    const query = new URL(url);
    if (query.pathname.endsWith('/auth/v1/user')) {
      return Response.json({ id: actor, email: 'fixture@example.test', role: 'authenticated' });
    }
    assert.equal(query.searchParams.get('select'), 'id,version,json_ordered');
    assert.equal(query.searchParams.get('version'), `eq.${v1}`);
    const id = query.searchParams.get('id')!.slice(3);
    calls.push(id);
    if (id === refusedId) {
      if (refusal === 'disconnect') throw new Error('Bearer private-upstream-secret');
      if (refusal === 'bad-reply') return Response.json({ private: 'private-upstream-secret' });
      return Response.json(
        {
          code: '42501',
          message: 'Bearer private-upstream-secret',
          details: 'private-upstream-secret',
        },
        { status: 403 },
      );
    }
    return Response.json(id === missingId ? [] : [{ id, version: v1, json_ordered: documents[0] }]);
  };
  const input = file('mixed.json', content);
  const refs = file('references.json', { documents });
  const ports = createDatasetPorts(env, fetch);
  const reply = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--checks',
      'business,references',
      '--reference-documents',
      refs,
      '--json',
    ],
    ports,
  );
  assert.equal(reply.exitCode, 1);
  assert.doesNotMatch(reply.stdout + reply.stderr, /private-upstream-secret/u);
  const value = JSON.parse(reply.stdout);
  assert.equal(value.error.code, 'PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED');
  assert.match(value.error.message, new RegExp(refusedId, 'u'));
  const report = value.data.validation;
  const lookup = {
    uuid: refusedId,
    version: v1,
    stage: 'exact_flow_name_read',
    occurrences: [
      { candidateIndex: 0, path: 'processDataSet.exchanges.exchange.2.referenceToFlowDataSet' },
    ],
  };
  assert.deepEqual(report.lookup_failures, [
    { ...lookup, attempts: 1, httpStatus: 403, serviceCode: '42501' },
  ]);
  assert.deepEqual(
    report.flow_reference_names.coverage.map(({ status }: Json) => status),
    ['passed', 'unresolved', 'unresolved'],
  );
  assert.deepEqual(
    report.flow_reference_names.issues.map(({ code }: Json) => code),
    ['flow_reference_evidence_unavailable', 'flow_reference_evidence_lookup_failed'],
  );
  assert.equal(report.local_flow_reference_names[0].status, 'passed');
  assert.deepEqual(calls, [flowId, missingId, refusedId]);

  for (const kind of ['disconnect', 'bad-reply'] as const) {
    refusal = kind;
    const candidates = [content, content];
    await assert.rejects(
      readExactFlowNameEvidence(candidates, flowNameReadContext(env, fetch)),
      (error) => {
        assert(error instanceof ProcessFlowNameLookupError);
        assert.doesNotMatch(JSON.stringify(error), /private-upstream-secret/u);
        assert.deepEqual(error.validation.lookup_failures, [
          {
            ...lookup,
            attempts: 1,
            occurrences: [...lookup.occurrences, { ...lookup.occurrences[0], candidateIndex: 1 }],
            ...(kind === 'bad-reply' ? { httpStatus: 200 } : {}),
          },
        ]);
        assert.equal((error.validation.candidate_flow_reference_names as unknown[]).length, 2);
        return true;
      },
    );
  }

  refusal = 'response';
  const target = processFixture();
  const write = file('preview.json', {
    id: target.id,
    version: target.version,
    content,
    requestId: 'flow-name-failure',
    expectedActor: actor,
    expectedEnvironment: environment,
  });
  const preview = await runDatasetCommand(
    ['process', 'create', '--input', write, '--dry-run', '--json'],
    ports,
  );
  const blocked = JSON.parse(preview.stdout);
  assert.equal(preview.exitCode, 1);
  assert.equal(blocked.error.code, 'PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED');
  assert.equal(blocked.data.stage, 'preflight');
  assert.equal(blocked.data.dispatched, false);
  assert.equal(blocked.data.acknowledged, false);
  assert.deepEqual(blocked.data.validation.lookup_failures, [
    { ...lookup, attempts: 1, httpStatus: 403, serviceCode: '42501' },
  ]);
});

test('exact Flow name lookups retry only transient failures with bounded backoff, bounded concurrency, and OAuth fail-closed (#552)', async (t) => {
  const file = files(t);
  const makeMultiFlowProcess = (count: number) => {
    const { content } = processFixture();
    const { exchange } = object(object(content.processDataSet).exchanges) as { exchange: Json[] };
    const template = structuredClone(exchange[1]!);
    const ids: string[] = [];
    exchange.length = 0;
    for (let i = 0; i < count; i++) {
      const id = `00000000-0000-4000-8000-${String(i + 1).padStart(12, '0')}`;
      ids.push(id);
      const item = structuredClone(template);
      item['@dataSetInternalID'] = String(i + 10);
      item.exchangeDirection = i === 0 ? 'Output' : 'Input';
      item.quantitativeReference = i === 0;
      object(item.referenceToFlowDataSet)['@refObjectId'] = id;
      exchange.push(item);
    }
    object(object(object(content.processDataSet).processInformation).quantitativeReference)[
      'referenceToReferenceFlow'
    ] = '10';
    return { content, ids };
  };

  // 1) Transient recovery across 408, 429, 503, 520, 504, 400/57014, TimeoutError, ECONNRESET (direct & cause), and TypeError
  for (const mode of [
    { name: '408', fail: () => Response.json({ message: 'timeout' }, { status: 408 }) },
    { name: '429', fail: () => Response.json({ message: 'rate limited' }, { status: 429 }) },
    {
      name: '503-json-code',
      fail: () => Response.json({ code: '57014', message: 'secret-503' }, { status: 503 }),
    },
    { name: '520-no-code', fail: () => Response.json({ message: 'cf 520' }, { status: 520 }) },
    { name: '504', fail: () => Response.json({ message: 'gw timeout' }, { status: 504 }) },
    {
      name: '400-57014',
      fail: () => Response.json({ code: '57014', message: 'statement timeout' }, { status: 400 }),
    },
    {
      name: 'TimeoutError',
      fail: () => {
        const err = new Error('timed out');
        err.name = 'TimeoutError';
        throw err;
      },
    },
    {
      name: 'ECONNRESET-direct',
      fail: () => {
        const err = Object.assign(new Error('socket dropped'), { code: 'ECONNRESET' });
        throw err;
      },
    },
    {
      name: 'ECONNRESET-cause',
      fail: () => {
        throw new Error('fetch problem', { cause: { code: 'ECONNRESET' } });
      },
    },
    {
      name: 'TypeError-fetch',
      fail: () => {
        throw new TypeError('fetch failed secret');
      },
    },
  ]) {
    const { content } = processFixture();
    let tries = 0;
    const delays: number[] = [];
    const docs = await readExactFlowNameEvidence([content], {
      ...flowNameReadContext(env, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        tries++;
        if (tries <= 2) return mode.fail();
        return Response.json([{ id: flowId, version: v1, json_ordered: flowDocument(v1) }]);
      }),
      baseDelayMs: 100,
      jitter: () => 0.5,
      sleep: async (ms) => {
        delays.push(ms);
      },
    });
    assert.equal(tries, 3, mode.name);
    assert.equal(docs.length, 1, mode.name);
    assert.deepEqual(delays, [113, 225], mode.name);
  }

  // Exercise real default sleep/jitter (with fast baseDelayMs: 1) and NaN jitter clamping
  {
    const { content } = processFixture();
    let tries = 0;
    const docs = await readExactFlowNameEvidence([content], {
      ...flowNameReadContext(env, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        tries++;
        if (tries === 1) return Response.json({ message: 'busy' }, { status: 503 });
        return Response.json([{ id: flowId, version: v1, json_ordered: flowDocument(v1) }]);
      }),
      baseDelayMs: 1,
    });
    assert.equal(tries, 2);
    assert.equal(docs.length, 1);

    const delays: number[] = [];
    let tries2 = 0;
    await readExactFlowNameEvidence([content], {
      ...flowNameReadContext(env, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        tries2++;
        if (tries2 === 1) return Response.json({ message: 'busy' }, { status: 503 });
        return Response.json([{ id: flowId, version: v1, json_ordered: flowDocument(v1) }]);
      }),
      baseDelayMs: 20_000,
      jitter: () => Number.NaN,
      sleep: async (ms) => {
        delays.push(ms);
      },
    });
    assert.deepEqual(delays, [20_000]);
  }

  // 2) Exhausted transient retries vs non-transient permanent failures (exact GET counts + zero secret leak)
  for (const scenario of [
    {
      name: '503-57014',
      response: () => Response.json({ code: '57014', message: 'SECRET_503' }, { status: 503 }),
      expected: { gets: 3, attempts: 3, httpStatus: 503, serviceCode: '57014' },
    },
    {
      name: '520-non-json',
      response: () => new Response('SECRET_520_HTML', { status: 520 }),
      expected: { gets: 3, attempts: 3, httpStatus: 520 },
    },
    {
      name: '503-bad-code',
      response: () => Response.json({ code: 'RAW_SECRET_CODE' }, { status: 503 }),
      expected: { gets: 3, attempts: 3, httpStatus: 503 },
    },
    {
      name: '404-array',
      response: () => Response.json([], { status: 404 }),
      expected: { gets: 1, attempts: 1, httpStatus: 404 },
    },
    {
      name: '404-object',
      response: () => Response.json({ code: 'PGRST205', message: 'SECRET_404' }, { status: 404 }),
      expected: { gets: 1, attempts: 1, httpStatus: 404, serviceCode: 'PGRST205' },
    },
    {
      name: '404-57014-contradictory',
      response: () => Response.json({ code: '57014', message: 'SECRET_404' }, { status: 404 }),
      expected: { gets: 1, attempts: 1, httpStatus: 404, serviceCode: '57014' },
    },
    {
      name: 'AbortError-cancelled',
      response: () => {
        const err = new Error('user cancelled SECRET_ABORT');
        err.name = 'AbortError';
        throw err;
      },
      expected: { gets: 1, attempts: 1 },
    },
    {
      name: 'TLS-cert-permanent',
      response: () => {
        throw new TypeError('fetch failed SECRET_TLS', {
          cause: { code: 'DEPTH_ZERO_SELF_SIGNED_CERT' },
        });
      },
      expected: { gets: 1, attempts: 1 },
    },
    {
      name: 'non-error-throw',
      response: () => {
        throw 'SECRET_STRING_THROW';
      },
      expected: { gets: 1, attempts: 1 },
    },
  ]) {
    const { content } = processFixture();
    let gets = 0;
    const delays: number[] = [];
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([content], {
          ...flowNameReadContext(env, async (url) => {
            if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
            gets++;
            return scenario.response();
          }),
          sleep: async (ms) => {
            delays.push(ms);
          },
          jitter: () => 0,
        }),
      (error: unknown) => {
        assert(error instanceof ProcessFlowNameLookupError, scenario.name);
        assert.doesNotMatch(JSON.stringify(error), /SECRET_/u, scenario.name);
        const [failure] = error.validation.lookup_failures as Json[];
        assert.equal(failure.attempts, scenario.expected.attempts, scenario.name);
        assert.equal(failure.httpStatus, scenario.expected.httpStatus, scenario.name);
        assert.equal(failure.serviceCode, scenario.expected.serviceCode, scenario.name);
        return true;
      },
    );
    assert.equal(gets, scenario.expected.gets, scenario.name);
    assert.equal(delays.length, scenario.expected.attempts - 1, scenario.name);
  }

  // 3) Failing response-body streams on 404/503 with maxRetries: 0 stay strictly 1 GET (.retry(false)) and retain status
  for (const status of [404, 503] as const) {
    const { content } = processFixture();
    let gets = 0;
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([content], {
          ...flowNameReadContext(env, async (url) => {
            if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
            gets++;
            const broken: ResponseLike = {
              ok: false,
              status,
              headers: { get: () => 'application/json' },
              text: async () => {
                throw new Error('stream reset mid-body');
              },
            };
            return broken;
          }),
          maxRetries: 0,
        }),
      (error: unknown) => {
        assert(error instanceof ProcessFlowNameLookupError, String(status));
        const [failure] = error.validation.lookup_failures as Json[];
        assert.equal(failure.attempts, 1, String(status));
        assert.equal(failure.httpStatus, status, String(status));
        return true;
      },
    );
    assert.equal(gets, 1, String(status));
  }

  // 4) OAuth refresh policy: 403/42501 never replays or refreshes; 401 refreshes once; thrown CliError propagates immediately
  {
    const { content: singleContent } = processFixture();
    let gets403 = 0;
    let refreshes403 = 0;
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([singleContent], {
          runtime: {
            apiBaseUrl: environment,
            publishableKey: 'fixture-pub-key',
            getAccessToken: async () => 'token-1',
            refreshAccessToken: async () => {
              refreshes403++;
              return 'token-2';
            },
          },
          fetchImpl: async () => {
            gets403++;
            return Response.json({ code: '42501', message: 'rls denied' }, { status: 403 });
          },
          timeoutMs: 5_000,
        }),
      (error: unknown) => {
        assert(error instanceof ProcessFlowNameLookupError);
        const [failure] = error.validation.lookup_failures as Json[];
        assert.equal(failure.attempts, 1);
        assert.equal(failure.httpStatus, 403);
        assert.equal(failure.serviceCode, '42501');
        return true;
      },
    );
    assert.equal(gets403, 1);
    assert.equal(refreshes403, 0);

    // 401 triggers exactly 1 OAuth refresh and succeeds on replay
    let gets401 = 0;
    let refreshes401 = 0;
    const recovered = await readExactFlowNameEvidence([singleContent], {
      runtime: {
        apiBaseUrl: environment,
        publishableKey: 'fixture-pub-key',
        getAccessToken: async () => 'expired-token',
        refreshAccessToken: async () => {
          refreshes401++;
          return 'fresh-token';
        },
      },
      fetchImpl: async () => {
        gets401++;
        if (gets401 === 1) return Response.json({ code: 'PGRST301' }, { status: 401 });
        return Response.json([{ id: flowId, version: v1, json_ordered: flowDocument(v1) }]);
      },
      timeoutMs: 5_000,
    });
    assert.equal(recovered.length, 1);
    assert.equal(gets401, 2);
    assert.equal(refreshes401, 1);

    // Explicitly thrown CliError from fetchImpl propagates directly on attempt 1
    let cliErrGets = 0;
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([singleContent], {
          ...flowNameReadContext(env, async (url) => {
            if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
            cliErrGets++;
            throw new CliError('session invalidated', {
              code: 'SUPABASE_OAUTH_SESSION_CHANGED',
              exitCode: 1,
            });
          }),
        }),
      (error: unknown) =>
        error instanceof CliError && error.code === 'SUPABASE_OAUTH_SESSION_CHANGED',
    );
    assert.equal(cliErrGets, 1);
  }

  // 5) Fatal auth error cancels surviving workers (10 flows, concurrency 2 -> remaining 8 never claimed; sleeping worker stops)
  {
    const { content: tenFlows } = makeMultiFlowProcess(10);
    let tokenCalls = 0;
    let fetchCalls = 0;
    let sawAbort = false;
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([tenFlows], {
          runtime: {
            apiBaseUrl: environment,
            publishableKey: 'fixture-pub-key',
            getAccessToken: async () => {
              const n = ++tokenCalls;
              if (n === 1) {
                await new Promise((resolve) => setTimeout(resolve, 15));
                throw new CliError('login required', {
                  code: 'SUPABASE_OAUTH_LOGIN_REQUIRED',
                  exitCode: 1,
                });
              }
              return 'token';
            },
          },
          fetchImpl: async (_url, init) => {
            fetchCalls++;
            return await new Promise<Response>((_resolve, reject) => {
              init?.signal?.addEventListener('abort', () => {
                sawAbort = true;
                const abortErr = new Error('aborted');
                abortErr.name = 'AbortError';
                reject(abortErr);
              });
            });
          },
          timeoutMs: 5_000,
          concurrency: 2,
        }),
      (error: unknown) =>
        error instanceof CliError && error.code === 'SUPABASE_OAUTH_LOGIN_REQUIRED',
    );
    assert.equal(tokenCalls, 2);
    assert.equal(fetchCalls, 1);
    assert.equal(sawAbort, true);

    // Also verify a worker currently awaiting sleep() exits without starting another retry once fatalError fires
    let sleepTriggerCalls = 0;
    let wakeSleepingWorker!: () => void;
    const workerSleeping = new Promise<void>((resolve) => {
      wakeSleepingWorker = resolve;
    });
    let releaseSleep!: () => void;
    const sleepGate = new Promise<void>((resolve) => {
      releaseSleep = resolve;
    });
    let authFailCount = 0;
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([tenFlows], {
          runtime: {
            apiBaseUrl: environment,
            publishableKey: 'fixture-pub-key',
            getAccessToken: async () => {
              const idx = ++authFailCount;
              if (idx === 2) {
                await workerSleeping;
                throw new CliError('login required', {
                  code: 'SUPABASE_OAUTH_LOGIN_REQUIRED',
                  exitCode: 1,
                });
              }
              return 'token';
            },
          },
          fetchImpl: async () => Response.json({ message: 'busy' }, { status: 503 }),
          timeoutMs: 5_000,
          concurrency: 2,
          sleep: async () => {
            sleepTriggerCalls++;
            wakeSleepingWorker();
            await new Promise((resolve) => setTimeout(resolve, 15));
            releaseSleep();
            await sleepGate;
          },
        }),
      (error: unknown) =>
        error instanceof CliError && error.code === 'SUPABASE_OAUTH_LOGIN_REQUIRED',
    );
    assert.equal(sleepTriggerCalls, 1);
    assert.equal(authFailCount, 2);
  }

  // 6) Bounded concurrency: default literal 6 (15 flows), env-configured 2, AND final createDatasetRecord admission with cap=1
  const { content: manyFlows } = makeMultiFlowProcess(15);
  assert.equal(DEFAULT_FLOW_NAME_LOOKUP_CONCURRENCY, 6);
  for (const [configured, cap] of [
    [undefined, 6],
    ['2', 2],
  ] as const) {
    let active = 0;
    let peak = 0;
    const configuredEnv = buildSupabaseTestEnv({
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      ...(configured ? { TIANGONG_LCA_FLOW_LOOKUP_CONCURRENCY: configured } : {}),
    });
    const docs = await readExactFlowNameEvidence(
      [manyFlows],
      flowNameReadContext(configuredEnv, async (url) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
        active++;
        peak = Math.max(peak, active);
        await new Promise((resolve) => setTimeout(resolve, 10));
        active--;
        const id = new URL(url).searchParams.get('id')!.slice(3);
        const doc = flowDocument(v1);
        doc.flowDataSet.flowInformation.dataSetInformation['common:UUID'] = id;
        return Response.json([{ id, version: v1, json_ordered: doc }]);
      }),
    );
    assert.equal(docs.length, 15);
    assert.ok(peak <= cap, `expected peak ${peak} <= ${cap}`);
    assert.ok(peak >= 2, `expected parallel execution, observed peak ${peak}`);
  }

  // Final createDatasetRecord admission must also honor TIANGONG_LCA_FLOW_LOOKUP_CONCURRENCY=1
  {
    const { content: sixFlows } = makeMultiFlowProcess(6);
    let active = 0;
    let peak = 0;
    const capOneEnv = buildSupabaseTestEnv({
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_FLOW_LOOKUP_CONCURRENCY: '1',
    });
    const capFetch: FetchLike = async (url, init) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
      if (init?.method === 'POST')
        return Response.json({ ok: true, data: { id: 'p', version: v1 } });
      const parsed = new URL(url);
      if (parsed.pathname.endsWith('/flows')) {
        active++;
        peak = Math.max(peak, active);
        await new Promise((resolve) => setTimeout(resolve, 10));
        active--;
        const id = parsed.searchParams.get('id')!.slice(3);
        const doc = flowDocument(v1);
        doc.flowDataSet.flowInformation.dataSetInformation['common:UUID'] = id;
        return Response.json([{ id, version: v1, json_ordered: doc }]);
      }
      return Response.json([]);
    };
    const resolvedTransport = await resolveDatasetCommandTransport({
      env: capOneEnv,
      fetchImpl: capFetch,
      timeoutMs: 5_000,
    });
    await createDatasetRecord({
      id: '11111111-1111-4111-8111-111111111111',
      payload: sixFlows,
      table: 'processes',
      transport: resolvedTransport,
    });
    assert.equal(peak, 1);
  }

  // 7) Invalid concurrency, maxRetries, and baseDelayMs fail closed with exitCode 2
  const { content: singleContent } = processFixture();
  for (const badConcurrency of ['0', '21', 'abc']) {
    assert.throws(
      () =>
        flowNameReadContext(
          buildSupabaseTestEnv({
            TIANGONG_LCA_AUTH_MODE: 'access-token',
            TIANGONG_LCA_FLOW_LOOKUP_CONCURRENCY: badConcurrency,
          }),
          async () => Response.json([]),
        ),
      (error: unknown) =>
        error instanceof CliError &&
        error.code === 'FLOW_NAME_LOOKUP_CONCURRENCY_INVALID' &&
        error.exitCode === 2,
    );
  }
  for (const badRetries of [-1, 6, 1.5]) {
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([singleContent], {
          ...flowNameReadContext(env, async () => Response.json([])),
          maxRetries: badRetries,
        }),
      (error: unknown) =>
        error instanceof CliError &&
        error.code === 'FLOW_NAME_LOOKUP_RETRIES_INVALID' &&
        error.exitCode === 2,
    );
  }
  for (const badDelay of [-1, Number.NaN, Number.POSITIVE_INFINITY, 30_001]) {
    await assert.rejects(
      () =>
        readExactFlowNameEvidence([singleContent], {
          ...flowNameReadContext(env, async () => Response.json([])),
          baseDelayMs: badDelay,
        }),
      (error: unknown) =>
        error instanceof CliError &&
        error.code === 'FLOW_NAME_LOOKUP_DELAY_INVALID' &&
        error.exitCode === 2,
    );
  }

  // 8) Non-dry-run dataset process create marks pre-dispatch zero-write evidence, writes zero journal, and succeeds when retried with same requestId
  const stateDirectory = mkdtempSync(path.join(os.tmpdir(), 'flow-lookup-predispatch-'));
  t.after(() => rmSync(stateDirectory, { recursive: true, force: true }));
  const validProcess = businessFixture('process');
  const validFlow = businessFixture('flow');
  const validFp = businessFixture('flowproperty');
  const validUg = businessFixture('unitgroup');
  const procIdentity = object(object(validProcess.processDataSet).processInformation);
  const procId = String(object(procIdentity.dataSetInformation)['common:UUID']);
  const procVersion = String(
    object(
      object(object(validProcess.processDataSet).administrativeInformation).publicationAndOwnership,
    )['common:dataSetVersion'],
  );
  const firstExchange = (
    object(object(validProcess.processDataSet).exchanges).exchange as Json[]
  )[0]!;
  const firstFlowRef = object(firstExchange.referenceToFlowDataSet);
  const validFlowId = String(firstFlowRef['@refObjectId']);
  const validFlowVersion = String(firstFlowRef['@version']);
  object(object(object(validFlow.flowDataSet).flowInformation).dataSetInformation)['common:UUID'] =
    validFlowId;
  object(object(object(validFlow.flowDataSet).administrativeInformation).publicationAndOwnership)[
    'common:dataSetVersion'
  ] = validFlowVersion;
  populateGeneratedProcessFlowNames(validProcess, [
    { uuid: validFlowId, version: validFlowVersion, document: validFlow },
  ]);
  const createRequest = {
    id: procId,
    version: procVersion,
    content: validProcess,
    requestId: 'pre-dispatch-retryable-check',
    expectedActor: actor,
    expectedEnvironment: environment,
  };
  let lookupFails = true;
  let createDispatches = 0;
  const writerFetch: FetchLike = async (url, init) => {
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
    const parsed = new URL(url);
    if (parsed.pathname.endsWith('/auth/v1/user')) {
      return Response.json({ id: actor, email: 'fixture@example.test', role: 'authenticated' });
    }
    if (init?.method === 'POST') {
      createDispatches++;
      return Response.json({ ok: true, data: { id: procId, version: procVersion } });
    }
    if (parsed.pathname.endsWith('/rest/v1/flows')) {
      if (lookupFails && parsed.searchParams.get('select')?.includes('json_ordered')) {
        return Response.json({ code: '42501', message: 'denied' }, { status: 403 });
      }
      return Response.json([
        {
          id: validFlowId,
          version: validFlowVersion,
          user_id: actor,
          state_code: 100,
          json: validFlow,
          json_ordered: validFlow,
        },
      ]);
    }
    if (parsed.pathname.endsWith('/rest/v1/flowproperties')) {
      const id = parsed.searchParams.get('id')?.slice(3) ?? 'fp';
      const version = parsed.searchParams.get('version')?.slice(3) ?? validFlowVersion;
      return Response.json([
        { id, version, user_id: actor, state_code: 100, json: validFp, json_ordered: validFp },
      ]);
    }
    if (parsed.pathname.endsWith('/rest/v1/unitgroups')) {
      const id = parsed.searchParams.get('id')?.slice(3) ?? 'ug';
      const version = parsed.searchParams.get('version')?.slice(3) ?? validFlowVersion;
      return Response.json([
        { id, version, user_id: actor, state_code: 100, json: validUg, json_ordered: validUg },
      ]);
    }
    if (parsed.pathname.endsWith('/rest/v1/processes')) {
      return Response.json(
        createDispatches > 0
          ? [
              {
                id: procId,
                version: procVersion,
                user_id: actor,
                state_code: 0,
                json: validProcess,
              },
            ]
          : [],
      );
    }
    const id = parsed.searchParams.get('id')?.slice(3) ?? 'ref';
    const version = parsed.searchParams.get('version')?.slice(3) ?? validFlowVersion;
    return Response.json([{ id, version }]);
  };
  const writer = datasetWriter(env, writerFetch, stateDirectory);
  const blockedWrite = await writer('process', 'create', createRequest, false);
  assert.equal(blockedWrite.status, 'failed');
  assert.equal(blockedWrite.error?.code, 'PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED');
  assert.equal(blockedWrite.data.stage, 'preflight');
  assert.equal(blockedWrite.data.dispatched, false);
  assert.equal(blockedWrite.data.acknowledged, false);
  assert.equal(createDispatches, 0);
  assert.deepEqual(
    readdirSync(stateDirectory).filter((entry) => entry.endsWith('.json')),
    [],
  );
  // Once lookup succeeds, retrying the exact same requestId dispatches and completes cleanly.
  lookupFails = false;
  const checkFile = file('request.json', createRequest);
  assert.ok(readFileSync(checkFile, 'utf8').includes('pre-dispatch-retryable-check'));
  const writer2 = datasetWriter(env, writerFetch, stateDirectory);
  const retried = await writer2('process', 'create', createRequest, false);
  assert.equal(retried.status, 'completed', JSON.stringify(retried));
  assert.equal(retried.data.dispatched, true);
  assert.equal(retried.data.acknowledged, true);
  assert.equal(createDispatches, 1);
});
