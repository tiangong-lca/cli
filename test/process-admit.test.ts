import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli, type CliDeps } from '../src/cli.js';
import {
  analyzeProcessAnnualVolume,
  PROCESS_UNKNOWN_ANNUAL_POLICY,
} from '../src/lib/validation/process-annual-projection.js';
import { collectProcessRequiredFieldIssues } from '../src/lib/validation/process-required-fields.js';
import { validateProcessPayload } from '../src/lib/validation/process-payload-validation.js';
import { PROCESS_ADMIT_SCHEMA, runProcessAdmit } from '../src/lib/validation/process-admit.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { CliError } from '../src/shared/errors.js';
import { allocationFixture } from './helpers/process-allocation-fixture.js';
import { loadDistModule } from './helpers/load-dist-module.js';

type Json = Record<string, unknown>;
const obj = (v: unknown) => v as Json;

function cloneFixture(id = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', version = '01.00.000') {
  const { payload, context } = allocationFixture();
  const flow = context.flow_documents[0]!;
  const root = obj(payload.processDataSet);
  obj(obj(root.processInformation).dataSetInformation)['common:UUID'] = id;
  obj(obj(root.administrativeInformation).publicationAndOwnership)['common:dataSetVersion'] =
    version;
  return { payload, flow };
}

function setAnnualSupply(payload: Json, value: unknown) {
  obj(
    obj(obj(payload.processDataSet).modellingAndValidation)
      .dataSourcesTreatmentAndRepresentativeness,
  ).annualSupplyOrProductionVolume = value;
}

function offlineDeps(): CliDeps {
  return {
    env: {},
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl: (async () => {
      throw new Error('offline process admit must never call network');
    }) as FetchLike,
  };
}

test('process-metadata-unknown-annual.v1 requires explicit opt-in, rejects sentinels, and emits ruleVerification=false', () => {
  const { payload, flow } = cloneFixture();
  setAnnualSupply(payload, []);

  // Default strict validation remains unchanged (rejected).
  assert.equal(analyzeProcessAnnualVolume(payload, [flow]).status, 'not_applicable');
  assert.ok(
    collectProcessRequiredFieldIssues(payload).some(
      (issue) => issue.code === 'annual_supply_or_production_volume_missing',
    ),
  );
  const strict = validateProcessPayload(payload, undefined, undefined, {
    reference_documents: [flow],
    flow_documents: [flow],
  });
  assert.equal(strict.ok, false);

  // Explicit opt-in accepts [] honestly with ruleVerification: false and zero fabricated quantities.
  const annual = analyzeProcessAnnualVolume(payload, [flow], { allowUnknownAnnual: true });
  assert.equal(annual.status, 'accepted_unknown');
  assert.equal(annual.policy, PROCESS_UNKNOWN_ANNUAL_POLICY);
  assert.equal(annual.ruleVerification, false);
  assert.equal(collectProcessRequiredFieldIssues(payload, { allowUnknownAnnual: true }).length, 0);
  const optedIn = validateProcessPayload(payload, undefined, undefined, {
    reference_documents: [flow],
    flow_documents: [flow],
    allow_unknown_annual: true,
  });
  assert.equal(optedIn.ok, true);
  assert.equal(optedIn.rule_verification, false);
  assert.equal(optedIn.annual_volume_policy, PROCESS_UNKNOWN_ANNUAL_POLICY);
  assert.deepEqual(
    obj(
      obj(obj(payload.processDataSet).modellingAndValidation)
        .dataSourcesTreatmentAndRepresentativeness,
    ).annualSupplyOrProductionVolume,
    [],
  );

  // Sentinel or malformed strings STILL fail even with allowUnknownAnnual: true.
  setAnnualSupply(payload, [{ '@xml:lang': 'en', '#text': '9999 missing-data-sentinel/year' }]);
  const sentinel = validateProcessPayload(payload, undefined, undefined, {
    reference_documents: [flow],
    flow_documents: [flow],
    allow_unknown_annual: true,
  });
  assert.equal(sentinel.ok, false);
});

test('runProcessAdmit produces one consolidated offline report for directories, collisions, hygiene, and flow names', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-process-admit-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const inputDir = path.join(dir, 'inputs');
  const nestedDir = path.join(inputDir, 'sub');
  const refDir = path.join(dir, 'refs');
  mkdirSync(nestedDir, { recursive: true });
  mkdirSync(refDir, { recursive: true });

  const id1 = '11111111-1111-4111-8111-111111111111';
  const id2 = '22222222-2222-4222-8222-222222222222';
  const id3 = '33333333-3333-4333-8333-333333333333';
  const id4 = '44444444-4444-4444-8444-444444444444';

  const valid = cloneFixture(id1, '01.00.000');
  const secondVersion = cloneFixture(id1, '01.00.001');
  const unknownAnnual = cloneFixture(id2, '01.00.000');
  setAnnualSupply(unknownAnnual.payload, []);

  // Duplicate (id3, 01.00.000) across two files.
  const dupA = cloneFixture(id3, '01.00.000');
  const dupB = cloneFixture(id3, '01.00.000');

  // Content hygiene placeholder + flow-name mismatch + missing identity.
  const badHygiene = cloneFixture(id4, '01.00.000');
  const badRoot = obj(badHygiene.payload.processDataSet);
  obj(obj(badRoot.processInformation).dataSetInformation)['common:UUID'] = '';
  obj((obj(badRoot.exchanges).exchange as Json[])[0]!.referenceToFlowDataSet)[
    'common:shortDescription'
  ] = { '@xml:lang': 'en', '#text': 'Wrong name; pending confirmation' };

  // Annual volume conflict issue (annual_volume layer).
  const badAnnual = cloneFixture('55555555-5555-4555-8555-555555555555', '01.00.000');
  setAnnualSupply(badAnnual.payload, [
    { '@xml:lang': 'en', '#text': '100 kg/year' },
    { '@xml:lang': 'zh', '#text': '200 kg/年' },
  ]);

  // Duplicate language entry (multilingual layer).
  const dupLang = cloneFixture('66666666-6666-4666-8666-666666666666', '01.00.000');
  obj(
    obj(obj(dupLang.payload.processDataSet).modellingAndValidation)
      .dataSourcesTreatmentAndRepresentativeness,
  ).dataCutOffAndCompletenessPrinciples = [
    { '@xml:lang': 'en', '#text': 'One' },
    { '@xml:lang': 'en', '#text': 'Two' },
  ];

  // Non-process file inside directory.
  writeFileSync(path.join(inputDir, '01-valid.json'), JSON.stringify(valid.payload));
  writeFileSync(path.join(inputDir, '02-version2.json'), JSON.stringify(secondVersion.payload));
  writeFileSync(
    path.join(inputDir, '03-unknown-annual.json'),
    JSON.stringify(unknownAnnual.payload),
  );
  writeFileSync(path.join(inputDir, '04-dup-a.json'), JSON.stringify(dupA.payload));
  writeFileSync(path.join(nestedDir, '05-dup-b.json'), JSON.stringify(dupB.payload));
  writeFileSync(
    path.join(nestedDir, '06-batch.jsonl'),
    `${JSON.stringify(badHygiene.payload)}\n${JSON.stringify(badAnnual.payload)}\n${JSON.stringify(dupLang.payload)}\n`,
  );
  writeFileSync(path.join(nestedDir, '07-not-a-process.json'), JSON.stringify(valid.flow));
  writeFileSync(path.join(inputDir, 'ignored.txt'), 'not json');

  // Reference documents in directory using multiple supported shapes (.json object, array, .jsonl).
  writeFileSync(path.join(refDir, 'flow.json'), JSON.stringify({ documents: [valid.flow] }));
  writeFileSync(path.join(refDir, 'flow-arr.json'), JSON.stringify([valid.flow]));
  writeFileSync(path.join(refDir, 'flow-single.json'), JSON.stringify(valid.flow));
  writeFileSync(path.join(refDir, 'flow.jsonl'), `${JSON.stringify(valid.flow)}\n`);

  const report = runProcessAdmit({
    inputPath: inputDir,
    referenceDocumentsPath: refDir,
    allowUnknownAnnual: true,
  });

  assert.equal(report.schemaVersion, PROCESS_ADMIT_SCHEMA);
  assert.equal(report.mode, 'offline');
  assert.equal(report.networkUsed, false);
  assert.equal(report.status, 'failed');
  assert.equal(report.policy.allowUnknownAnnual, true);
  assert.equal(report.policy.unknownAnnualPolicy, PROCESS_UNKNOWN_ANNUAL_POLICY);
  assert.equal(report.counts.total, 9);
  assert.equal(report.counts.admitted, 2);
  assert.equal(report.counts.admittedWithUnknownAnnual, 1);
  assert.equal(report.counts.rejected, 6);
  assert.equal(report.counts.duplicateIdentityVersions, 1);
  assert.equal(report.collisions.duplicateIdentityVersions[0]?.id, id3);
  assert.equal(report.collisions.sameIdMultipleVersions[0]?.id, id1);
  assert.deepEqual(report.collisions.sameIdMultipleVersions[0]?.versions, [
    '01.00.000',
    '01.00.001',
  ]);

  const unknownItem = report.items.find((item) => item.id === id2);
  assert.equal(unknownItem?.status, 'admitted_with_unknown_annual');
  assert.equal(unknownItem?.ruleVerification, false);
  assert.equal(unknownItem?.annualVolumePolicy, PROCESS_UNKNOWN_ANNUAL_POLICY);

  const nonProcessItem = report.items.find((item) => item.source.endsWith('07-not-a-process.json'));
  assert.equal(nonProcessItem?.issues[0]?.code, 'process_wrapper_required');
});

test('dataset process admit CLI handles passed, incomplete, failed, help, output, and input validation offline', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-process-admit-cli-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const { payload, flow } = cloneFixture();
  const procFile = path.join(dir, 'process.json');
  const unknownProcFile = path.join(dir, 'process-unknown.json');
  const refsFile = path.join(dir, 'refs.json');
  const outFile = path.join(dir, 'report.json');
  writeFileSync(procFile, JSON.stringify(payload));
  const unknownPayload = structuredClone(payload);
  setAnnualSupply(unknownPayload, []);
  writeFileSync(unknownProcFile, JSON.stringify(unknownPayload));
  writeFileSync(refsFile, JSON.stringify({ documents: [flow] }));

  const help = await executeCli(['dataset', 'process', 'admit', '--help', '--json'], offlineDeps());
  assert.equal(help.exitCode, 0);
  const helpManifest = JSON.parse(help.stdout);
  assert.ok(helpManifest.options.includes('allow-unknown-annual'));
  assert.deepEqual(helpManifest.defaults, { allowUnknownAnnual: false });

  // Without reference documents -> flow names & allocation semantics are unresolved -> incomplete (exit 1).
  const incomplete = await executeCli(
    ['dataset', 'process', 'admit', '--input', procFile, '--json'],
    offlineDeps(),
  );
  assert.equal(incomplete.exitCode, 1);
  const incompleteBody = JSON.parse(incomplete.stdout);
  assert.equal(incompleteBody.status, 'partial');
  assert.equal(incompleteBody.data.admission.status, 'incomplete');
  assert.equal(incompleteBody.data.admission.items[0].ruleVerification, false);

  // With reference documents -> admitted cleanly (exit 0) and writes --output.
  const passed = await executeCli(
    [
      'dataset',
      'process',
      'admit',
      '--input',
      procFile,
      '--reference-documents',
      refsFile,
      '--output',
      outFile,
      '--json',
    ],
    offlineDeps(),
  );
  assert.equal(passed.exitCode, 0);
  const passedBody = JSON.parse(passed.stdout);
  assert.equal(passedBody.status, 'completed');
  assert.equal(passedBody.data.admission.items[0].ruleVerification, true);
  assert.equal(JSON.parse(readFileSync(outFile, 'utf8')).status, 'passed');

  // With --allow-unknown-annual -> passes with ruleVerification: false.
  const unknownPassed = await executeCli(
    [
      'dataset',
      'process',
      'admit',
      '--input',
      unknownProcFile,
      '--reference-documents',
      refsFile,
      '--allow-unknown-annual',
      '--json',
    ],
    offlineDeps(),
  );
  assert.equal(unknownPassed.exitCode, 0);
  const unknownBody = JSON.parse(unknownPassed.stdout);
  assert.equal(unknownBody.data.admission.items[0].status, 'admitted_with_unknown_annual');
  assert.equal(unknownBody.data.admission.items[0].ruleVerification, false);
  assert.equal(
    unknownBody.data.admission.items[0].annualVolumePolicy,
    PROCESS_UNKNOWN_ANNUAL_POLICY,
  );

  // Without --allow-unknown-annual -> rejected (exit 1) and still writes --output report.
  const failedOutFile = path.join(dir, 'failed-report.json');
  const unknownRejected = await executeCli(
    [
      'dataset',
      'process',
      'admit',
      '--input',
      unknownProcFile,
      '--reference-documents',
      refsFile,
      '--output',
      failedOutFile,
      '--json',
    ],
    offlineDeps(),
  );
  assert.equal(unknownRejected.exitCode, 1);
  const failedBody = JSON.parse(unknownRejected.stdout);
  assert.equal(failedBody.status, 'failed');
  assert.equal(failedBody.artifacts.length, 1);
  const failedReport = JSON.parse(readFileSync(failedOutFile, 'utf8'));
  assert.equal(failedReport.status, 'failed');
  assert.equal(failedReport.counts.rejected, 1);

  // Empty directory, missing path, and invalid reference document formats fail with exit 2.
  const emptyDir = path.join(dir, 'empty');
  mkdirSync(emptyDir);
  assert.throws(
    () => runProcessAdmit({ inputPath: emptyDir }),
    (err: unknown) => err instanceof CliError && err.code === 'ADMIT_INPUT_EMPTY',
  );
  assert.throws(
    () => runProcessAdmit({ inputPath: path.join(dir, 'does-not-exist') }),
    (err: unknown) => err instanceof CliError && err.code === 'INPUT_NOT_FOUND',
  );
  for (const [name, content] of [
    ['bad-docs.json', JSON.stringify({ documents: ['not-an-obj'] })],
    ['bad-arr.json', JSON.stringify(['not-an-obj'])],
    ['bad-scalar.json', JSON.stringify('scalar')],
  ]) {
    const file = path.join(dir, name);
    writeFileSync(file, content);
    assert.throws(
      () => runProcessAdmit({ inputPath: procFile, referenceDocumentsPath: file }),
      (err: unknown) => err instanceof CliError && err.code === 'ANNUAL_REFERENCE_INPUT_INVALID',
    );
  }

  const builtAnnual = await loadDistModule<
    typeof import('../src/lib/validation/process-annual-projection.js')
  >('src/lib/validation/process-annual-projection.js');
  assert.equal(builtAnnual.isExplicitUnknownAnnualSupply([]), true);
  assert.equal(
    builtAnnual.isExplicitUnknownAnnualSupply([{ '@xml:lang': 'en', '#text': '1 kg/yr' }]),
    false,
  );
});

test('annual evidence rejects either legacy missing marker without rejecting a measured 9999', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-annual-markers-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const { payload, flow } = cloneFixture();
  const inputPath = path.join(dir, 'process.json');
  const referenceDocumentsPath = path.join(dir, 'flow.json');
  writeFileSync(referenceDocumentsPath, JSON.stringify(flow));
  const en = { '@xml:lang': 'en', '#text': '9999 missing-data-sentinel/year' };
  const zh = { '@xml:lang': 'zh', '#text': '9999 缺失数据占位值/年' };
  const amount = { '@xml:lang': 'en', '#text': '9999 kg/year' };
  const missing = 'annual_supply_or_production_volume_missing';

  setAnnualSupply(payload, [{ ...zh, '#text': '  9999  缺失数据占位值/年 ' }]);
  assert.equal(analyzeProcessAnnualVolume(payload).issues[0]?.code, missing);
  assert.deepEqual(
    validateProcessPayload(payload, undefined, undefined, {
      reference_documents: [flow],
      flow_documents: [flow],
    }).issues.map((x) => x.code),
    ['invalid_format', missing],
  );
  for (const markers of [
    [zh],
    [en],
    [en, zh],
    [amount, zh],
    [{ ...en, '#text': '9999  missing-data-sentinel/year' }],
  ]) {
    setAnnualSupply(payload, markers);
    const source = JSON.stringify(payload);
    writeFileSync(inputPath, source);
    for (const allowUnknownAnnual of [false, true]) {
      const options = { allowUnknownAnnual };
      const analysis = analyzeProcessAnnualVolume(payload, [flow], options);
      assert.equal(analysis.status, 'failed');
      assert.deepEqual(
        analysis.issues.map((issue) => issue.code),
        [missing],
      );
      assert.ok(
        collectProcessRequiredFieldIssues(payload, options).some((item) => item.code === missing),
      );
      const validation = validateProcessPayload(payload, undefined, undefined, {
        reference_documents: [flow],
        flow_documents: [flow],
        allow_unknown_annual: allowUnknownAnnual,
      });
      assert.equal(validation.ok, false);
      assert.deepEqual(
        validation.issues.map((issue) => issue.code),
        [missing],
      );
      const report = runProcessAdmit({ inputPath, referenceDocumentsPath, allowUnknownAnnual });
      const row = report.items[0]!;
      assert.equal(row.status, 'rejected');
      assert.equal(row.ruleVerification, false);
      assert.deepEqual(
        row.issues.map(({ code, layer }) => [code, layer]),
        [[missing, 'annual_volume']],
      );
      assert.equal(JSON.stringify(payload), source);
    }
  }
  setAnnualSupply(payload, [amount, { '@xml:lang': 'zh', '#text': '9999 kg/年' }]);
  writeFileSync(inputPath, JSON.stringify(payload));
  assert.equal(runProcessAdmit({ inputPath, referenceDocumentsPath }).items[0]!.status, 'admitted');
});
