import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { contentDigest } from '../src/application/dataset-content.js';
import { executeDatasetBatchApply } from '../src/application/dataset-batch-apply.js';
import { actionsFor, type JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite } from '../src/application/dataset-write.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
  type IdentityPreflightArtifact,
  type IdentityVerdictArtifact,
} from '../src/application/identity-verdict.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { runDatasetBatchApplyCommand } from '../src/commands/dataset-batch-apply.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';
import {
  actor,
  afterExpiryIso,
  candidateAId,
  candidateBId,
  environment,
  makeCandidates,
  makeCliPorts,
  makeCoverage,
  makeDistinctVerdict,
  makeFlow,
  makePreflight,
  makeWritePorts,
  nowIso,
  productFlowId,
  reviewedAt,
  tempDir,
  version,
} from './helpers/identity-verdict-fixtures.js';

test('CLI commands expose type-scoped help, human and JSON admission rendering, --output summaries, and consistent CAPABILITY_UNSUPPORTED errors', async (t) => {
  const dir = tempDir(t, 'identity-cli-');
  const flow = makeFlow(productFlowId);
  const preflightInput = path.join(dir, 'preflight-req.json');
  const preflightOutput = path.join(dir, 'preflight.json');
  const verdictInput = path.join(dir, 'verdict-req.json');
  const verdictOutput = path.join(dir, 'verdict.json');

  assert.ok(actionsFor('flow').includes('identity-preflight'));
  assert.ok(actionsFor('flow').includes('identity-verdict'));
  assert.ok(actionsFor('process').includes('identity-preflight'));
  assert.ok(actionsFor('process').includes('identity-verdict'));
  assert.equal(actionsFor('contact').includes('identity-preflight'), false);
  assert.equal(actionsFor('source').includes('identity-verdict'), false);

  // Help request shapes advertise identity fields ONLY on flow & process create
  for (const type of ['flow', 'process'] as const) {
    const manifest = JSON.parse(
      (await runDatasetCommand([type, 'create', '--help', '--json'], makeCliPorts())).stdout,
    );
    assert.ok(manifest.options.includes('require-identity-verdict'));
    assert.deepEqual(manifest.defaults, { dryRun: false, requireIdentityVerdict: false });
    assert.equal('identityPreflight' in manifest.request, true);
    assert.equal('identityVerdict' in manifest.request, true);
    assert.equal('allowPreauthorizedAgentProfile' in manifest.request, true);
  }
  for (const type of ['source', 'contact', 'model', 'flowproperty', 'unitgroup'] as const) {
    const manifest = JSON.parse(
      (await runDatasetCommand([type, 'create', '--help', '--json'], makeCliPorts())).stdout,
    );
    assert.equal(manifest.options.includes('require-identity-verdict'), false);
    assert.equal('identityPreflight' in manifest.request, false);
    assert.equal('identityVerdict' in manifest.request, false);
    assert.equal('allowPreauthorizedAgentProfile' in manifest.request, false);
  }

  // --require-identity-verdict on non-flow/process create OR flow/process save/delete consistently returns CAPABILITY_UNSUPPORTED (exit 2)
  for (const args of [
    ['contact', 'create', '--input', preflightInput, '--require-identity-verdict', '--json'],
    ['source', 'create', '--input', preflightInput, '--require-identity-verdict', '--json'],
    ['flow', 'save', '--input', preflightInput, '--require-identity-verdict', '--json'],
    ['flow', 'delete', '--input', preflightInput, '--require-identity-verdict', '--json'],
    ['process', 'save', '--input', preflightInput, '--require-identity-verdict', '--json'],
  ]) {
    const rejected = await runDatasetCommand(args, makeCliPorts());
    assert.equal(rejected.exitCode, 2, args.join(' '));
    assert.equal(JSON.parse(rejected.stdout).error.code, 'CAPABILITY_UNSUPPORTED', args.join(' '));
  }

  // Step 1: manual_review preflight via CLI (JSON + human text bounded-search disclosure + --output summary)
  writeFileSync(
    preflightInput,
    JSON.stringify({
      target: flow,
      expectedActor: actor,
      expectedEnvironment: environment,
      candidates: makeCandidates('flow'),
      searchCoverage: makeCoverage(),
    }),
  );
  const preflightRun = await runDatasetCommand(
    [
      'flow',
      'identity-preflight',
      '--input',
      preflightInput,
      '--output',
      preflightOutput,
      '--json',
    ],
    makeCliPorts(),
  );
  assert.equal(preflightRun.exitCode, 0);
  const preflightStdout = JSON.parse(preflightRun.stdout);
  assert.equal(preflightStdout.outcome, 'identity_preflight_manual_review');
  assert.match(preflightStdout.replyTemplate, /decision-required\.md$/u);
  assert.equal(preflightStdout.completeness.stdoutProjection, 'artifact_summary');
  assert.equal(preflightStdout.data.candidateCount, 2);
  assert.equal('candidates' in preflightStdout.data, false);
  const savedPreflight = JSON.parse(
    readFileSync(preflightOutput, 'utf8'),
  ) as IdentityPreflightArtifact;
  assert.equal(savedPreflight.preflightDigest, preflightStdout.data.preflightDigest);

  const preflightHuman = await runDatasetCommand(
    ['flow', 'identity-preflight', '--input', preflightInput],
    makeCliPorts(),
  );
  assert.equal(preflightHuman.exitCode, 0);
  assert.match(preflightHuman.stdout, /completeCatalogueSearched=false/u);
  assert.match(preflightHuman.stdout, /globalAbsenceProven=false/u);

  // Step 1b: clear_in_checked_scope preflight
  const clearInput = path.join(dir, 'clear-req.json');
  writeFileSync(
    clearInput,
    JSON.stringify({
      target: flow,
      expectedActor: actor,
      expectedEnvironment: environment,
      candidates: [],
      searchCoverage: makeCoverage({ returned: 0, total: 0, truncated: false }),
    }),
  );
  const clearRun = await runDatasetCommand(
    ['flow', 'identity-preflight', '--input', clearInput, '--json'],
    makeCliPorts(),
  );
  assert.equal(clearRun.exitCode, 0);
  assert.equal(JSON.parse(clearRun.stdout).outcome, 'identity_preflight_clear_in_checked_scope');

  // Step 1c: insufficient_search preflight fails closed (exit 1) AND still writes --output diagnostic
  const insuffInput = path.join(dir, 'insuff-req.json');
  const insuffOut = path.join(dir, 'insuff-out.json');
  writeFileSync(
    insuffInput,
    JSON.stringify({
      target: flow,
      expectedActor: actor,
      expectedEnvironment: environment,
      candidates: [],
      searchCoverage: makeCoverage({
        returned: 0,
        total: 0,
        truncated: false,
        sufficientForAdmission: false,
      }),
    }),
  );
  const insuffRun = await runDatasetCommand(
    ['flow', 'identity-preflight', '--input', insuffInput, '--output', insuffOut, '--json'],
    makeCliPorts(),
  );
  assert.equal(insuffRun.exitCode, 1);
  assert.equal(JSON.parse(insuffRun.stdout).error.code, 'IDENTITY_SEARCH_INSUFFICIENT');
  assert.equal(JSON.parse(readFileSync(insuffOut, 'utf8')).decisionStatus, 'insufficient_search');

  // Step 2: distinct verdict via CLI (human + JSON + agent provenance human disclosure)
  writeFileSync(
    verdictInput,
    JSON.stringify({
      preflight: savedPreflight,
      decision: 'distinct',
      reviewer: { kind: 'human', reviewerId: 'reviewer-cli', reviewedAt },
      candidateDispositions: savedPreflight.candidates.map((c) => ({
        id: c.id,
        version: c.version,
        disposition: 'distinct',
        reason: 'Reviewed distinct material specification.',
      })),
      partialSearchAcknowledgment: 'Bounded search acknowledged.',
    }),
  );
  const verdictRun = await runDatasetCommand(
    ['flow', 'identity-verdict', '--input', verdictInput, '--output', verdictOutput, '--json'],
    makeCliPorts({}, () => reviewedAt),
  );
  assert.equal(verdictRun.exitCode, 0);
  const verdictStdout = JSON.parse(verdictRun.stdout);
  assert.equal(verdictStdout.outcome, 'identity_verdict_distinct');
  assert.match(verdictStdout.replyTemplate, /operation-completed\.md$/u);
  assert.equal(verdictStdout.completeness.stdoutProjection, 'artifact_summary');
  assert.equal(verdictStdout.data.candidateDispositionCount, 2);

  const verdictHuman = await runDatasetCommand(
    ['flow', 'identity-verdict', '--input', verdictInput],
    makeCliPorts({}, () => reviewedAt),
  );
  assert.equal(verdictHuman.exitCode, 0);
  assert.match(verdictHuman.stdout, /human_reviewed \(reviewer-cli\)/u);
  assert.match(verdictHuman.stdout, /completeCatalogueSearched=false/u);

  const agentVerdictInput = path.join(dir, 'agent-verdict-req.json');
  writeFileSync(
    agentVerdictInput,
    JSON.stringify({
      preflight: savedPreflight,
      decision: 'distinct',
      allowPreauthorizedAgentProfile: true,
      reviewer: {
        kind: 'preauthorized_agent',
        reviewerId: 'agent-triage',
        reviewedAt,
        agentId: 'foundry-agent-v1',
        authorizationRef: 'grant-42',
        hostContractPin: `sha256:${'d'.repeat(64)}`,
      },
      candidateDispositions: savedPreflight.candidates.map((c) => ({
        id: c.id,
        version: c.version,
        disposition: 'distinct',
        reason: 'Reviewed distinct.',
      })),
      partialSearchAcknowledgment: 'Bounded search acknowledged.',
    }),
  );
  const agentVerdictHuman = await runDatasetCommand(
    ['flow', 'identity-verdict', '--input', agentVerdictInput],
    makeCliPorts({}, () => reviewedAt),
  );
  assert.equal(agentVerdictHuman.exitCode, 0);
  assert.match(agentVerdictHuman.stdout, /preauthorized_agent_not_human/u);
  assert.match(agentVerdictHuman.stdout, /agent=foundry-agent-v1/u);

  // Step 2b: reuse verdict via CLI
  const reuseVerdictInput = path.join(dir, 'reuse-verdict-req.json');
  writeFileSync(
    reuseVerdictInput,
    JSON.stringify({
      preflight: savedPreflight,
      decision: 'reuse',
      reusedTarget: {
        id: savedPreflight.candidates[0]!.id,
        version: savedPreflight.candidates[0]!.version,
        contentDigest: savedPreflight.candidates[0]!.contentDigest,
      },
      reviewer: { kind: 'human', reviewerId: 'reviewer-cli', reviewedAt },
      candidateDispositions: savedPreflight.candidates.map((c, idx) => ({
        id: c.id,
        version: c.version,
        disposition: idx === 0 ? 'reuse' : 'distinct',
        reason: idx === 0 ? 'Same identity' : 'Different identity',
      })),
      partialSearchAcknowledgment: 'Bounded search acknowledged.',
    }),
  );
  const reuseRun = await runDatasetCommand(
    ['flow', 'identity-verdict', '--input', reuseVerdictInput, '--json'],
    makeCliPorts({}, () => reviewedAt),
  );
  assert.equal(reuseRun.exitCode, 0);
  const reuseStdout = JSON.parse(reuseRun.stdout);
  assert.equal(reuseStdout.outcome, 'identity_verdict_reuse');
  assert.match(reuseStdout.nextActions[0].command, /dataset flow get --id/u);

  // Step 3: Human output for agent-reviewed dry-run, clear_in_checked_scope dry-run, and reuse-blocked create
  const { ports: writePorts } = makeWritePorts(t);
  const mutateWithFixedClock = (
    type: Parameters<typeof executeDatasetWrite>[0],
    action: Parameters<typeof executeDatasetWrite>[1],
    req: JsonObject,
    dryRun: boolean,
    opts?: { requireIdentityVerdict?: boolean },
  ) =>
    executeDatasetWrite(type, action, req, dryRun, writePorts, { ...opts, now: () => reviewedAt });

  const reuseCreateInput = path.join(dir, 'reuse-create-req.json');
  writeFileSync(
    reuseCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-reuse-blocked',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: reuseStdout.data,
    }),
  );
  const reuseCreateHuman = await runDatasetCommand(
    ['flow', 'create', '--input', reuseCreateInput, '--dry-run'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(reuseCreateHuman.exitCode, 1);
  assert.match(
    reuseCreateHuman.stdout,
    new RegExp(`${candidateAId}@01\\.00\\.000`, 'u'),
    'human output discloses exact reusedTarget',
  );
  assert.match(reuseCreateHuman.stdout, /dataset flow get --id/u);

  const agentVerdictArtifact = JSON.parse(
    (
      await runDatasetCommand(
        ['flow', 'identity-verdict', '--input', agentVerdictInput, '--json'],
        makeCliPorts({}, () => reviewedAt),
      )
    ).stdout,
  ).data as IdentityVerdictArtifact;
  const agentCreateInput = path.join(dir, 'agent-create-req.json');
  writeFileSync(
    agentCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-agent-dry',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: agentVerdictArtifact,
      allowPreauthorizedAgentProfile: true,
    }),
  );
  const agentCreateHuman = await runDatasetCommand(
    ['flow', 'create', '--input', agentCreateInput, '--dry-run', '--require-identity-verdict'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(agentCreateHuman.exitCode, 0);
  assert.match(agentCreateHuman.stdout, /preauthorized_agent_not_human/u);
  assert.match(agentCreateHuman.stdout, /agent=foundry-agent-v1/u);
  assert.match(agentCreateHuman.stdout, /completeCatalogueSearched=false/u);

  const clearPreflightArtifact = JSON.parse(clearRun.stdout).data as IdentityPreflightArtifact;
  const clearCreateInput = path.join(dir, 'clear-create-req.json');
  writeFileSync(
    clearCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-clear-dry',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: clearPreflightArtifact,
    }),
  );
  const clearCreateHuman = await runDatasetCommand(
    ['flow', 'create', '--input', clearCreateInput, '--dry-run'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(clearCreateHuman.exitCode, 0);
  assert.match(clearCreateHuman.stdout, /clear_in_checked_scope_no_verdict/u);
  assert.match(clearCreateHuman.stdout, /globalAbsenceProven=false/u);

  // Step 4: datasetWriter adapter forwarding options with live clock
  const env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
  const writer = datasetWriter(
    env,
    async (url) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
      return new Response(JSON.stringify([]), { headers: { 'content-type': 'application/json' } });
    },
    path.join(dir, 'state'),
    async () => undefined,
  );
  const liveNow = new Date().toISOString();
  const livePreflight = makePreflight('flow', flow, {}, liveNow);
  const liveVerdict = buildIdentityVerdict(
    'flow',
    {
      preflight: livePreflight,
      decision: 'distinct',
      reviewer: { kind: 'human', reviewerId: 'live-reviewer', reviewedAt: liveNow },
      candidateDispositions: livePreflight.candidates.map((c) => ({
        id: c.id,
        version: c.version,
        disposition: 'distinct',
        reason: 'Distinct battery grade.',
      })),
      partialSearchAcknowledgment: 'Acknowledged bounded scope.',
    },
    liveNow,
  );
  const liveCreateInput = path.join(dir, 'live-create-req.json');
  writeFileSync(
    liveCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-create-live-req',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: livePreflight,
      identityVerdict: liveVerdict,
    }),
  );
  const cliCreate = await runDatasetCommand(
    [
      'flow',
      'create',
      '--input',
      liveCreateInput,
      '--dry-run',
      '--require-identity-verdict',
      '--json',
    ],
    makeCliPorts({ mutate: writer }, () => liveNow),
  );
  assert.equal(cliCreate.exitCode, 0);
  const cliCreateOut = JSON.parse(cliCreate.stdout);
  assert.equal(cliCreateOut.outcome, 'preview_completed');
  assert.equal(cliCreateOut.data.identityAdmission.verdictDigest, liveVerdict.verdictDigest);
  assert.match(cliCreateOut.summary, /human_reviewed \(live-reviewer\)/u);
});

test('dataset batch-apply explicitly discloses and rejects unsupported identity-admission manifest fields', async () => {
  const help = await runDatasetBatchApplyCommand(['--help', '--json'], async () => {
    throw new Error('help must not run');
  });
  assert.equal(help.exitCode, 0);
  const manifest = JSON.parse(help.stdout);
  assert.ok(
    (manifest.limitations as string[]).some((line) => line.includes('identity verdict admission')),
  );

  const flow = makeFlow(productFlowId);
  const preflight = makePreflight('flow', flow);
  const verdict = makeDistinctVerdict('flow', preflight);
  for (const extra of [
    { identityPreflight: preflight },
    { identityVerdict: verdict },
    { allowPreauthorizedAgentProfile: true },
    { requireIdentityVerdict: true },
    { create_new: true },
  ]) {
    await assert.rejects(
      executeDatasetBatchApply(
        {
          rawOperations: [{ type: 'flow', operation: 'create', content: flow, ...extra }],
          concurrency: 1,
          dryRun: true,
          readback: false,
          checkpointPath: null,
        },
        {
          loadContentFile: () => flow,
          contentIdentity: () => ({ id: productFlowId, version }),
          loadCheckpoint: () => new Map(),
          recordCheckpoint: () => {},
          prepareTransport: async () => {},
          dispatch: async () => {
            throw new Error('must not dispatch');
          },
          readExact: async () => null,
          now: () => nowIso,
        },
      ),
      (err: unknown) =>
        err instanceof Error &&
        'code' in err &&
        err.code === 'CAPABILITY_UNSUPPORTED' &&
        'category' in err &&
        err.category === 'capability_unsupported',
    );
  }
});

test('strict structural and input validation covers malformed fields, timestamps, origins, candidates, dispositions, and artifacts', async (t) => {
  const flow = makeFlow(productFlowId);
  const preflight = makePreflight('flow', flow);
  const verdict = makeDistinctVerdict('flow', preflight);
  const expectCode = (fn: () => unknown, code: string) =>
    assert.throws(
      fn,
      (err: unknown) => err instanceof Error && 'code' in err && err.code === code,
      `expected ${code}`,
    );

  expectCode(
    () =>
      buildIdentityPreflight(
        'flow',
        {
          target: flow,
          expectedActor: actor,
          expectedEnvironment: environment,
          candidates: [],
          searchCoverage: makeCoverage({ returned: 0, total: 0, truncated: false }),
          extraField: true,
        },
        nowIso,
      ),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      buildIdentityPreflight(
        'flow',
        {
          target: { ...flow, processDataSet: {} },
          expectedActor: actor,
          expectedEnvironment: environment,
          candidates: [],
          searchCoverage: makeCoverage({ returned: 0, total: 0, truncated: false }),
        },
        nowIso,
      ),
    'IDENTITY_INPUT_INVALID',
  );

  expectCode(
    () => makePreflight('flow', flow, { expectedActor: ` ${actor}` }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { expectedActor: 'not-a-uuid' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', makeFlow(productFlowId, '1.0.0')),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { expectedEnvironment: 'not-a-url' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { expectedEnvironment: 'http://example.com' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { expectedEnvironment: 'https://example.com/path' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { expectedEnvironment: 'https://user:pass@example.com' }),
    'IDENTITY_INPUT_INVALID',
  );
  const loopbackPreflight = makePreflight('flow', flow, {
    expectedEnvironment: 'http://127.0.0.1:54321',
  });
  assert.equal(loopbackPreflight.expectedEnvironment, 'http://127.0.0.1:54321');

  expectCode(
    () => makePreflight('flow', flow, { issuedAt: '2026-12-29T10:00:00+08:00' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { issuedAt: '2026-02-31T10:00:00Z' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { issuedAt: afterExpiryIso }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        expiresAt: '2026-12-29T11:00:00Z',
        freshnessWindowSeconds: 3600,
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { freshnessWindowSeconds: 0 }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { freshnessWindowSeconds: 86_401 }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(() => makePreflight('flow', flow, { expiresAt: nowIso }), 'IDENTITY_INPUT_INVALID');
  expectCode(
    () => makePreflight('flow', flow, { expiresAt: '2026-12-31T10:00:00Z' }),
    'IDENTITY_INPUT_INVALID',
  );
  const explicitExpiry = makePreflight('flow', flow, { expiresAt: '2026-12-29T10:30:00.000Z' });
  assert.equal(explicitExpiry.expiresAt, '2026-12-29T10:30:00.000Z');

  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ scope: 'global' }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ queries: [] }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ returned: -1 }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ returned: 1 }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ total: 1 }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ truncated: 'yes' }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        searchCoverage: makeCoverage({ returned: 2, total: 5, truncated: false }),
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makePreflight('flow', flow, { searchCoverage: makeCoverage({ candidateBudget: 0 }) }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        searchCoverage: makeCoverage({ returned: 2, candidateBudget: 1 }),
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        searchCoverage: makeCoverage({ sufficientForAdmission: 'yes' }),
      }),
    'IDENTITY_INPUT_INVALID',
  );
  const openTotals = makePreflight('flow', flow, {
    searchCoverage: makeCoverage({ total: null, candidateBudget: null }),
  });
  assert.equal(openTotals.searchCoverage.total, null);
  assert.equal(openTotals.searchCoverage.candidateBudget, null);

  expectCode(() => makePreflight('flow', flow, { candidates: 'bad' }), 'IDENTITY_INPUT_INVALID');
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          {
            id: candidateAId,
            version,
            stateCode: 1.5,
            contentDigest: 'a'.repeat(64),
            summary: 'x',
          },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          { id: candidateAId, version, stateCode: 100, contentDigest: 'bad-sha', summary: 'x' },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  const candDoc = makeFlow(candidateAId, version);
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          { id: candidateBId, version, stateCode: 100, content: candDoc, summary: 'wrong id' },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          {
            id: candidateAId,
            version,
            stateCode: 100,
            content: candDoc,
            contentDigest: 'f'.repeat(64),
            summary: 'digest mismatch',
          },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          {
            id: candidateAId,
            version,
            stateCode: 100,
            contentDigest: 'a'.repeat(64),
            summary: '1',
          },
          {
            id: candidateAId,
            version,
            stateCode: 100,
            contentDigest: 'a'.repeat(64),
            summary: '2',
          },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  const sameIdTwoVersions = makePreflight('flow', flow, {
    candidates: [
      {
        id: candidateAId,
        version: '02.00.000',
        stateCode: 100,
        contentDigest: 'b'.repeat(64),
        summary: 'v2',
      },
      {
        id: candidateAId,
        version: '01.00.000',
        stateCode: 100,
        contentDigest: 'a'.repeat(64),
        summary: 'v1',
      },
    ],
  });
  assert.equal(sameIdTwoVersions.candidates[0]!.version, '01.00.000');
  const alreadySortedSameId = makePreflight('flow', flow, {
    candidates: [
      {
        id: candidateAId,
        version: '01.00.000',
        stateCode: 100,
        contentDigest: 'a'.repeat(64),
        summary: 'v1',
      },
      {
        id: candidateAId,
        version: '02.00.000',
        stateCode: 100,
        contentDigest: 'b'.repeat(64),
        summary: 'v2',
      },
    ],
  });
  assert.equal(alreadySortedSameId.candidateSetDigest, sameIdTwoVersions.candidateSetDigest);
  const contentOnlyPreflight = makePreflight('flow', flow, {
    candidates: [{ id: candidateAId, version, stateCode: 100, content: candDoc, summary: 'doc' }],
  });
  assert.equal(contentOnlyPreflight.candidates[0]!.contentDigest, contentDigest(candDoc));

  expectCode(() => makeDistinctVerdict('process', preflight), 'IDENTITY_VERDICT_TYPE_DRIFT');
  expectCode(
    () => makeDistinctVerdict('flow', preflight, {}, afterExpiryIso),
    'IDENTITY_VERDICT_EXPIRED',
  );
  expectCode(
    () => makeDistinctVerdict('flow', preflight, { decision: 'create_new' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makeDistinctVerdict('flow', preflight, { allowPreauthorizedAgentProfile: 'yes' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        reviewer: { kind: 'bot', reviewerId: 'x', reviewedAt },
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt: afterExpiryIso },
      }),
    'IDENTITY_VERDICT_EXPIRED',
  );
  expectCode(
    () => makeDistinctVerdict('flow', preflight, { candidateDispositions: 'bad' }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        candidateDispositions: [{ id: candidateAId, version, disposition: 'maybe', reason: 'x' }],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        candidateDispositions: [
          { id: candidateAId, version, disposition: 'distinct', reason: 'x', evidenceRefs: 'bad' },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        candidateDispositions: [
          { id: candidateAId, version, disposition: 'distinct', reason: 'x' },
          { id: candidateAId, version, disposition: 'distinct', reason: 'y' },
        ],
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () => makeDistinctVerdict('flow', preflight, { candidateDispositions: [] }),
    'IDENTITY_VERDICT_CANDIDATE_DRIFT',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        candidateDispositions: [
          { id: candidateAId, version: '09.00.000', disposition: 'distinct', reason: 'x' },
          { id: candidateBId, version: '01.00.001', disposition: 'distinct', reason: 'y' },
        ],
      }),
    'IDENTITY_VERDICT_CANDIDATE_DRIFT',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        reusedTarget: {
          id: candidateAId,
          version,
          contentDigest: preflight.candidates[0]!.contentDigest,
        },
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      makeDistinctVerdict('flow', preflight, {
        candidateDispositions: preflight.candidates.map((c, i) => ({
          id: c.id,
          version: c.version,
          disposition: i === 0 ? 'reuse' : 'distinct',
          reason: 'mismatch',
        })),
      }),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      buildIdentityVerdict(
        'flow',
        {
          preflight,
          decision: 'reuse',
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt },
          candidateDispositions: preflight.candidates.map((c) => ({
            id: c.id,
            version: c.version,
            disposition: 'reuse',
            reason: 'same',
          })),
          partialSearchAcknowledgment: 'ack',
        },
        reviewedAt,
      ),
    'IDENTITY_INPUT_INVALID',
  );
  expectCode(
    () =>
      buildIdentityVerdict(
        'flow',
        {
          preflight,
          decision: 'reuse',
          reusedTarget: { id: candidateAId, version, contentDigest: 'e'.repeat(64) },
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt },
          candidateDispositions: preflight.candidates.map((c) => ({
            id: c.id,
            version: c.version,
            disposition: 'reuse',
            reason: 'same',
          })),
          partialSearchAcknowledgment: 'ack',
        },
        reviewedAt,
      ),
    'IDENTITY_VERDICT_CANDIDATE_DRIFT',
  );
  expectCode(
    () =>
      buildIdentityVerdict(
        'flow',
        {
          preflight,
          decision: 'reuse',
          reusedTarget: {
            id: preflight.candidates[0]!.id,
            version: preflight.candidates[0]!.version,
            contentDigest: preflight.candidates[0]!.contentDigest,
          },
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt },
          candidateDispositions: preflight.candidates.map((c) => ({
            id: c.id,
            version: c.version,
            disposition: 'distinct',
            reason: 'not marked reuse',
          })),
          partialSearchAcknowledgment: 'ack',
        },
        reviewedAt,
      ),
    'IDENTITY_INPUT_INVALID',
  );

  const { ports } = makeWritePorts(t);
  const baseCreate: JsonObject = {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'artifact-parse',
    expectedActor: actor,
    expectedEnvironment: environment,
  };
  const rejectCreate = async (patch: JsonObject, code = 'IDENTITY_INPUT_INVALID') =>
    assert.rejects(
      executeDatasetWrite('flow', 'create', { ...baseCreate, ...patch }, true, ports, {
        now: () => reviewedAt,
      }),
      (err: unknown) => err instanceof Error && 'code' in err && err.code === code,
      `expected ${code}`,
    );

  await rejectCreate({ allowPreauthorizedAgentProfile: 'true' });
  await rejectCreate({ identityPreflight: { ...preflight, schemaVersion: 'v0' } });
  await rejectCreate({ identityPreflight: { ...preflight, checkedInputsOnly: false } });
  await rejectCreate({ identityPreflight: { ...preflight, type: 'contact' } });
  await rejectCreate({
    identityPreflight: { ...preflight, type: 'process', flowType: 'Product flow' },
  });
  await rejectCreate({ identityPreflight: { ...preflight, decisionStatus: 'approved' } });
  await rejectCreate({ identityPreflight: { ...preflight, candidates: 'bad' } });
  await rejectCreate({
    identityPreflight: {
      ...preflight,
      candidates: [{ ...preflight.candidates[0]!, stateCode: 1.1 }],
    },
  });
  await rejectCreate({
    identityPreflight: {
      ...preflight,
      candidates: [preflight.candidates[0]!, preflight.candidates[0]!],
    },
  });
  await rejectCreate({
    identityPreflight: {
      ...preflight,
      candidates: [preflight.candidates[1]!, preflight.candidates[0]!],
    },
  });
  await rejectCreate({
    identityPreflight: {
      ...preflight,
      searchCoverage: { ...preflight.searchCoverage, completeCatalogueSearched: true },
    },
  });
  await rejectCreate({ identityVerdict: { ...verdict, schemaVersion: 'v0' } });
  await rejectCreate({ identityVerdict: { ...verdict, mutatesData: true } });
  await rejectCreate({ identityVerdict: { ...verdict, decision: 'maybe' } });
  await rejectCreate({ identityVerdict: { ...verdict, authorizesCreate: false } });
  await rejectCreate({
    identityVerdict: { ...verdict, provenanceDisclosure: 'preauthorized_agent_not_human' },
  });
  await rejectCreate({
    identityVerdict: {
      ...verdict,
      candidateDispositions: [verdict.candidateDispositions[1]!, verdict.candidateDispositions[0]!],
    },
  });
});
