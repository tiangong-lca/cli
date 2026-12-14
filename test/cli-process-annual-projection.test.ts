import assert from 'node:assert/strict';
import test from 'node:test';
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { spawn } from 'node:child_process';
import { createDatasetPorts } from '../src/adapters/dataset.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { processAnnualEvidence } from '../src/adapters/process-annual-evidence.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import {
  annualFixture,
  annualVersion,
  annualFlowId,
  annualPropertyId,
  annualGroupId,
  annualTexts,
} from './helpers/process-annual-projection.js';
import { createBusinessBackend } from './helpers/cli-business-backend.js';
import { businessActor, businessIdentity } from './helpers/cli-business-fixtures.js';
import { buildSupabaseTestEnv } from './helpers/supabase-auth.js';
import { record } from '../src/lib/validation/process-reference-unit.js';

type AnnualUnitExample = {
  label: string;
  en: string;
  zh: string;
  accepted: boolean;
  issue?: string;
};

const annualUnitExamples: AnnualUnitExample[] = [
  { label: 'localized tonnes', en: '3e5 t/year', zh: '3e5 吨/年', accepted: true },
  {
    label: 'equivalent scientific notation',
    en: '3E+5 t/year',
    zh: '300000 吨/年',
    accepted: true,
  },
  { label: 'metric tonne alias', en: '300000 tonne/year', zh: '3e5 吨/年', accepted: true },
  { label: 'tonne parenthetical', en: '3e5 t/year', zh: '3e5 t/year（吨/年）', accepted: true },
  { label: 'localized kilograms', en: '300000 kg/year', zh: '3e5 千克/年', accepted: true },
  {
    label: 'kilogram parenthetical',
    en: '3e5 kg/year',
    zh: '3e5 kg/year（千克/年）',
    accepted: true,
  },
  {
    label: 'tonnes versus annotated kilograms',
    en: '3e5 t/year',
    zh: '3e5 kg/year（千克/年）',
    accepted: false,
    issue: 'annual_volume_unit_conflict',
  },
  {
    label: 'tonnes versus localized kilograms',
    en: '3e5 t/year',
    zh: '3e5 千克/年',
    accepted: false,
    issue: 'annual_volume_unit_conflict',
  },
  {
    label: 'conflicting tonne annotation',
    en: '3e5 t/year',
    zh: '3e5 t/year（千克/年）',
    accepted: false,
    issue: 'annual_volume_unit_conflict',
  },
  {
    label: 'different quantities',
    en: '3e5 t/year',
    zh: '2e5 吨/年',
    accepted: false,
    issue: 'annual_volume_quantity_conflict',
  },
  {
    label: 'unknown annual annotation',
    en: '3e5 t/year',
    zh: '3e5 t/year（估计值）',
    accepted: false,
  },
];

function explicitAnnualFixture(example: AnnualUnitExample) {
  const fixture = annualFixture();
  fixture.sources.annualSupplyOrProductionVolume = annualTexts(example.en, example.zh);
  fixture.sources.dataTreatmentAndExtrapolationsPrinciples = annualTexts(
    'Synthetic fixture with an explicit annual declaration; no reference-batch projection is claimed.',
    '合成夹具显式声明年度量；不主张根据参考批次推导年产量。',
  );
  return fixture;
}

function assertAnnualUnitValidation(
  reply: { code: number | null; stdout: string },
  example: AnnualUnitExample,
  reportFile: string,
) {
  if (example.accepted) assert.equal(reply.code, 0, reply.stdout);
  else assert.notEqual(reply.code, 0, reply.stdout);
  const validation = JSON.parse(readFileSync(reportFile, 'utf8'));
  const annual = (validation.local ?? validation).annual_volume;
  assert.notEqual(annual.status, 'not_applicable', reply.stdout);
  if (example.accepted) {
    assert.equal(validation.status, 'passed', reply.stdout);
    assert.equal(annual.status, 'passed', reply.stdout);
    assert.equal(annual.representation, 'explicit_annual', reply.stdout);
    assert.deepEqual(annual.issues, []);
  } else {
    assert.ok(['failed', 'incomplete'].includes(validation.status), reply.stdout);
    assert.ok(['failed', 'unresolved'].includes(annual.status), reply.stdout);
    assert.ok(annual.issues.length > 0, reply.stdout);
    if (example.issue) {
      assert.ok(
        annual.issues.some((issue: { code: string }) => issue.code === example.issue),
        reply.stdout,
      );
    }
  }
}

function backendWithEvidence(x: ReturnType<typeof annualFixture>) {
  const backend = createBusinessBackend();
  backend.seed('processes', x.payload);
  for (const [i, table] of ['flows', 'flowproperties', 'unitgroups'].entries()) {
    const id = [annualFlowId, annualPropertyId, annualGroupId][i]!;
    backend.rows.set(`${table}:${id}:${annualVersion}`, {
      id,
      version: annualVersion,
      json: x.documents[i]!,
      user_id: businessActor,
      state_code: 0,
    });
  }
  return backend;
}

test('annual unit aliases and annotations remain assessed through public validate and dry-run save', async (t) => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'cli-annual-units-494-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  for (const [index, example] of annualUnitExamples.entries()) {
    await t.test(example.label, async () => {
      const x = explicitAnnualFixture(example);
      const original = JSON.stringify(x.payload);
      const backend = backendWithEvidence(x);
      const rowsBefore = structuredClone([...backend.rows]);
      const env = buildSupabaseTestEnv({
        TIANGONG_LCA_AUTH_MODE: 'access-token',
        TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
      });
      const ports = createDatasetPorts(env, backend.fetchImpl);
      const state = path.join(directory, `journal-${index}`);
      ports.mutate = datasetWriter(env, backend.fetchImpl, state);
      const candidate = path.join(directory, `candidate-${index}.json`);
      const references = path.join(directory, `references-${index}.json`);
      const request = path.join(directory, `save-${index}.json`);
      const report = path.join(directory, `validation-${index}.json`);
      const files: Array<[string, string]> = [
        [candidate, original],
        [references, JSON.stringify({ documents: x.documents })],
        [
          request,
          JSON.stringify({
            ...businessIdentity('process', x.payload),
            content: x.payload,
            expectedContent: structuredClone(x.payload),
            requestId: `unit-example-${index}`,
            expectedActor: businessActor,
            expectedEnvironment: 'https://example.supabase.co',
          }),
        ],
      ];
      for (const [file, raw] of files) writeFileSync(file, raw);
      const validation = await runDatasetCommand(
        [
          'process',
          'validate',
          '--input',
          candidate,
          '--reference-documents',
          references,
          '--checks',
          'schema,business',
          '--output',
          report,
          '--json',
        ],
        ports,
      );
      assert.equal(
        backend.calls.length,
        0,
        'local validation must not fetch or manufacture evidence',
      );
      const preview = await runDatasetCommand(
        ['process', 'save', '--input', request, '--dry-run', '--json'],
        ports,
      );
      assertAnnualUnitValidation(
        { code: validation.exitCode, stdout: validation.stdout },
        example,
        report,
      );
      if (example.accepted) assert.equal(preview.exitCode, 0, preview.stdout);
      else assert.notEqual(preview.exitCode, 0, preview.stdout);
      assert.ok(
        backend.calls.every((call) => call.method === 'GET'),
        'dry-run must never dispatch a write',
      );
      assert.deepEqual([...backend.rows], rowsBefore, 'synthetic backend records stay unchanged');
      assert.equal(existsSync(state), false, 'dry-run does not create a mutation intent');
      assert.equal(
        JSON.stringify(x.payload),
        original,
        'annual declaration and other input fields stay intact',
      );
      for (const [file, raw] of files) assert.equal(readFileSync(file, 'utf8'), raw);
    });
  }
});

test('current CLI validates locally/remotely and guards unchanged draft preparation and save/readback', async (t) => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'cli-annual-452-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  for (const withUnit of [true, false]) {
    const x = annualFixture(withUnit),
      before = JSON.stringify(x.payload);
    const backend = backendWithEvidence(x);
    const env = buildSupabaseTestEnv({
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
    });
    const ports = createDatasetPorts(env, backend.fetchImpl);
    ports.mutate = datasetWriter(env, backend.fetchImpl, path.join(directory, String(withUnit)));
    const candidate = path.join(directory, 'candidate.json'),
      evidence = path.join(directory, 'references.json'),
      request = path.join(directory, 'save.json');
    writeFileSync(candidate, JSON.stringify(x.payload));
    writeFileSync(evidence, JSON.stringify({ documents: x.documents }));
    const validation = await runDatasetCommand(
      ['process', 'validate', '--input', candidate, '--reference-documents', evidence, '--json'],
      ports,
    );
    assert.equal(validation.exitCode, 0, validation.stdout);
    assert.equal(backend.calls.length, 0, 'local evidence must not cause network IO');
    const missing = await runDatasetCommand(
      ['process', 'validate', '--input', candidate, '--json'],
      ports,
    );
    assert.notEqual(missing.exitCode, 0);
    assert.equal(JSON.parse(missing.stdout).data.validation.status, 'incomplete');
    const remote = await runDatasetCommand(
      [
        'process',
        'validate',
        '--input',
        candidate,
        '--checks',
        'schema,business,references',
        '--json',
      ],
      ports,
    );
    assert.equal(remote.exitCode, 0, remote.stdout);
    const binding = {
      ...businessIdentity('process', x.payload),
      content: x.payload,
      expectedContent: structuredClone(x.payload),
      requestId: `annual-${withUnit}`,
      expectedActor: businessActor,
      expectedEnvironment: 'https://example.supabase.co',
    };
    writeFileSync(request, JSON.stringify(binding));
    const preview = await runDatasetCommand(
      ['process', 'save', '--input', request, '--dry-run', '--json'],
      ports,
    );
    assert.equal(preview.exitCode, 0, preview.stdout);
    assert.equal(backend.calls.filter((c) => c.method !== 'GET').length, 0);
    const saved = await runDatasetCommand(['process', 'save', '--input', request, '--json'], ports);
    assert.equal(saved.exitCode, 0, saved.stdout);
    assert.equal(JSON.parse(saved.stdout).data.readback.contentMatchesIntent, true);
    const dispatched = backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft'));
    assert.equal(dispatched.length, 1);
    assert.deepEqual(dispatched[0]!.body.jsonOrdered, x.payload);
    assert.deepEqual(dispatched[0]!.body.expectedJsonOrdered, x.payload);
    assert.equal(JSON.stringify(x.payload), before);
    const replay = await runDatasetCommand(
      ['process', 'save', '--input', request, '--json'],
      ports,
    );
    assert.equal(JSON.parse(replay.stdout).outcome, 'original_result_returned');
    assert.equal(backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft')).length, 1);
    const invalid = structuredClone(binding);
    invalid.requestId += 'bad';
    invalid.expectedActor = 'someone-else';
    writeFileSync(request, JSON.stringify(invalid));
    assert.notEqual(
      (
        await runDatasetCommand(
          ['process', 'save', '--input', request, '--dry-run', '--json'],
          ports,
        )
      ).exitCode,
      0,
    );
    writeFileSync(evidence, JSON.stringify({ documents: [{ ...x.flow, unknownEvidence: true }] }));
    const stale = await runDatasetCommand(
      [
        'process',
        'validate',
        '--input',
        candidate,
        '--reference-documents',
        evidence,
        '--checks',
        'business,references',
        '--json',
      ],
      ports,
    );
    assert.equal(JSON.parse(stale.stdout).error.code, 'ANNUAL_REFERENCE_STALE');
  }
});

test('missing/invalid current unit evidence and unrelated preconditions cannot be waived by a projection', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-annual-denials-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const edits: Array<(x: ReturnType<typeof annualFixture>) => void> = [
    (x) => {
      delete x.sources.dataTreatmentAndExtrapolationsPrinciples;
    },
    (x) => {
      x.sources.annualSupplyOrProductionVolume = annualTexts(
        '1000 kg treated water at works gate',
        '2000 kg 厂界处理水',
      );
    },
    (x) => {
      x.group.unitGroupDataSet.units.unit.name = 'MJ';
    },
    (x) => {
      record(record(record(x.payload.processDataSet).processInformation).dataSetInformation)[
        'common:UUID'
      ] = 'invalid';
    },
    (x) => {
      record(record(x.payload.processDataSet).modellingAndValidation).validation = {};
    },
  ];
  for (const edit of edits) {
    const x = annualFixture();
    edit(x);
    const backend = backendWithEvidence(x);
    const ports = createDatasetPorts(
      buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' }),
      backend.fetchImpl,
    );
    const file = path.join(dir, 'request.json');
    writeFileSync(
      file,
      JSON.stringify({
        ...businessIdentity('process', x.payload),
        content: x.payload,
        expectedContent: x.payload,
        requestId: 'negative',
        expectedActor: businessActor,
        expectedEnvironment: 'https://example.supabase.co',
      }),
    );
    const response = await runDatasetCommand(
      ['process', 'save', '--input', file, '--dry-run', '--json'],
      ports,
    );
    assert.notEqual(response.exitCode, 0, response.stdout);
    assert.ok(backend.calls.every((c) => c.method === 'GET'));
  }
  const x = annualFixture(),
    backend = backendWithEvidence(x),
    env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
  backend.rows.delete(`unitgroups:${annualGroupId}:${annualVersion}`);
  await assert.rejects(
    processAnnualEvidence(x.payload, env, backend.fetchImpl),
    /one readable exact unitgroup/u,
  );
  delete x.exchange.referenceToFlowDataSet;
  assert.deepEqual(await processAnnualEvidence(x.payload, env, backend.fetchImpl), []);
});

test(
  'built launcher executes projection validation and guarded dry-run against isolated HTTP evidence',
  { skip: process.env.TIANGONG_LCA_COVERAGE === '1' },
  async (t) => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-annual-native-'));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const x = annualFixture(false),
      backend = backendWithEvidence(x),
      server = await backend.start();
    t.after(server.close);
    const candidate = path.join(dir, 'candidate.json'),
      request = path.join(dir, 'save.json');
    writeFileSync(candidate, JSON.stringify(x.payload));
    writeFileSync(
      request,
      JSON.stringify({
        ...businessIdentity('process', x.payload),
        content: x.payload,
        expectedContent: x.payload,
        requestId: 'native-dry-run',
        expectedActor: businessActor,
        expectedEnvironment: server.origin,
      }),
    );
    const invoke = (args: string[]) =>
      new Promise<{ code: number | null; stdout: string; stderr: string }>((resolve, reject) => {
        const child = spawn(
          process.execPath,
          [path.resolve('bin/tiangong-lca.js'), 'dataset', 'process', ...args, '--json'],
          {
            cwd: dir,
            env: {
              ...process.env,
              HOME: dir,
              TIANGONG_LCA_AUTH_MODE: 'access-token',
              TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
              TIANGONG_LCA_API_BASE_URL: `${server.origin}/functions/v1`,
              TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-key',
            },
          },
        );
        let stdout = '',
          stderr = '';
        child.stdout.on('data', (chunk) => {
          stdout += String(chunk);
        });
        child.stderr.on('data', (chunk) => {
          stderr += String(chunk);
        });
        child.on('error', reject);
        child.on('close', (code) => resolve({ code, stdout, stderr }));
      });
    for (const args of [
      ['validate', '--input', candidate, '--checks', 'schema,business,references'],
      ['save', '--input', request, '--dry-run'],
    ]) {
      const reply = await invoke(args);
      assert.equal(reply.code, 0, reply.stdout + reply.stderr);
    }
    for (const [index, example] of annualUnitExamples.entries()) {
      const current = explicitAnnualFixture(example);
      backend.seed('processes', current.payload);
      const original = JSON.stringify(current.payload);
      writeFileSync(candidate, original);
      const saveText = JSON.stringify({
        ...businessIdentity('process', current.payload),
        content: current.payload,
        expectedContent: structuredClone(current.payload),
        requestId: `native-unit-example-${index}`,
        expectedActor: businessActor,
        expectedEnvironment: server.origin,
      });
      writeFileSync(request, saveText);
      const rowsBefore = structuredClone([...backend.rows]);
      const report = path.join(dir, `native-validation-${index}.json`);
      const validation = await invoke([
        'validate',
        '--input',
        candidate,
        '--checks',
        'schema,business,references',
        '--output',
        report,
      ]);
      const preview = await invoke(['save', '--input', request, '--dry-run']);
      assertAnnualUnitValidation(validation, example, report);
      if (example.accepted) assert.equal(preview.code, 0, preview.stdout + preview.stderr);
      else assert.notEqual(preview.code, 0, preview.stdout + preview.stderr);
      assert.deepEqual([...backend.rows], rowsBefore);
      assert.equal(readFileSync(candidate, 'utf8'), original);
      assert.equal(readFileSync(request, 'utf8'), saveText);
      assert.equal(JSON.stringify(current.payload), original);
      assert.equal(
        existsSync(path.join(dir, '.local', 'state', 'tiangong-lca', 'dataset-operations')),
        false,
      );
    }
    assert.ok(backend.calls.every((c) => c.method === 'GET'));
    x.sources.dataTreatmentAndExtrapolationsPrinciples = annualTexts(
      '1000 kg/year may be wrong',
      '1000 kg/年可能有误',
    );
    writeFileSync(candidate, JSON.stringify(x.payload));
    assert.notEqual(
      (await invoke(['validate', '--input', candidate, '--checks', 'business,references'])).code,
      0,
    );
  },
);

test('reference evidence input must be an explicit Process business document collection', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'annual-reference-input-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const x = annualFixture(),
    backend = backendWithEvidence(x),
    ports = createDatasetPorts({}, backend.fetchImpl);
  const input = path.join(dir, 'process.json'),
    references = path.join(dir, 'references.json');
  writeFileSync(input, JSON.stringify(x.payload));
  for (const documents of [undefined, {}, [null], ['bad'], [0]]) {
    writeFileSync(references, JSON.stringify({ documents }));
    const reply = await runDatasetCommand(
      ['process', 'validate', '--input', input, '--reference-documents', references, '--json'],
      ports,
    );
    assert.equal(JSON.parse(reply.stdout).error.code, 'ANNUAL_REFERENCE_INPUT_INVALID');
  }
  writeFileSync(references, JSON.stringify({ documents: x.documents }));
  const reply = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--checks',
      'schema',
      '--reference-documents',
      references,
      '--json',
    ],
    ports,
  );
  assert.equal(JSON.parse(reply.stdout).error.code, 'ANNUAL_REFERENCE_INPUT_INVALID');
  assert.equal(backend.calls.length, 0);
});

test('validation output cannot overwrite its reference evidence even with force', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'annual-reference-output-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const x = annualFixture(),
    ports = createDatasetPorts({}, backendWithEvidence(x).fetchImpl);
  const input = path.join(dir, 'process.json'),
    references = path.join(dir, 'references.json');
  writeFileSync(input, JSON.stringify(x.payload));
  writeFileSync(references, JSON.stringify({ documents: x.documents }));
  const response = await runDatasetCommand(
    [
      'process',
      'validate',
      '--input',
      input,
      '--reference-documents',
      references,
      '--output',
      references,
      '--force',
      '--json',
    ],
    ports,
  );
  assert.equal(JSON.parse(response.stdout).error.code, 'OUTPUT_IS_INPUT');
});
