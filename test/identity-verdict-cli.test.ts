import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { executeDatasetBatchApply } from '../src/application/dataset-batch-apply.js';
import { actionsFor, type JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite } from '../src/application/dataset-write.js';
import {
  buildIdentityVerdict,
  type IdentityPreflightArtifact,
  type IdentityVerdictArtifact,
} from '../src/application/identity-verdict.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { loadBatchManifest } from '../src/adapters/dataset-batch-apply.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import { runDatasetBatchApplyCommand } from '../src/commands/dataset-batch-apply.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';
import {
  actor,
  candidateAId,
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
  assert.match(
    reuseCreateHuman.stdout,
    new RegExp(savedPreflight.candidates[0]!.contentDigest, 'u'),
  );
  assert.match(reuseCreateHuman.stdout, /human_reviewed \(reviewer-cli\)/u);
  assert.match(reuseCreateHuman.stdout, /completeCatalogueSearched=false/u);
  assert.match(reuseCreateHuman.stdout, /dataset flow get --id/u);

  // Agent-reviewed reuse refusal discloses preauthorized_agent provenance + digest + bounded search in both JSON and human output
  const agentReuseVerdict = buildIdentityVerdict(
    'flow',
    {
      preflight: savedPreflight,
      decision: 'reuse',
      allowPreauthorizedAgentProfile: true,
      reusedTarget: {
        id: savedPreflight.candidates[0]!.id,
        version: savedPreflight.candidates[0]!.version,
        contentDigest: savedPreflight.candidates[0]!.contentDigest,
      },
      reviewer: {
        kind: 'preauthorized_agent',
        reviewerId: 'agent-triage',
        reviewedAt,
        agentId: 'foundry-agent-v1',
        authorizationRef: 'grant-42',
        hostContractPin: `sha256:${'d'.repeat(64)}`,
      },
      candidateDispositions: savedPreflight.candidates.map((c, idx) => ({
        id: c.id,
        version: c.version,
        disposition: idx === 0 ? 'reuse' : 'distinct',
        reason: idx === 0 ? 'Exact match' : 'Different',
      })),
      partialSearchAcknowledgment: 'Bounded search acknowledged.',
    },
    reviewedAt,
  );
  const agentReuseCreateInput = path.join(dir, 'agent-reuse-create-req.json');
  writeFileSync(
    agentReuseCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-agent-reuse-blocked',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: agentReuseVerdict,
      allowPreauthorizedAgentProfile: true,
    }),
  );
  const agentReuseHuman = await runDatasetCommand(
    ['flow', 'create', '--input', agentReuseCreateInput, '--dry-run'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(agentReuseHuman.exitCode, 1);
  assert.match(agentReuseHuman.stdout, /preauthorized_agent_not_human/u);
  assert.match(agentReuseHuman.stdout, /agent=foundry-agent-v1/u);
  assert.match(agentReuseHuman.stdout, /auth=grant-42/u);
  assert.match(agentReuseHuman.stdout, /completeCatalogueSearched=false/u);
  assert.match(
    agentReuseHuman.stdout,
    new RegExp(savedPreflight.candidates[0]!.contentDigest, 'u'),
  );

  // Manual-review & insufficient-search refusals disclose bounded search in human output
  const manualRefusalInput = path.join(dir, 'manual-refusal-create.json');
  writeFileSync(
    manualRefusalInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-manual-blocked',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: savedPreflight,
    }),
  );
  const manualRefusalHuman = await runDatasetCommand(
    ['flow', 'create', '--input', manualRefusalInput, '--dry-run'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(manualRefusalHuman.exitCode, 1);
  assert.match(manualRefusalHuman.stdout, /completeCatalogueSearched=false/u);
  assert.match(manualRefusalHuman.stdout, /globalAbsenceProven=false/u);

  const insuffPreflightArtifact = JSON.parse(readFileSync(insuffOut, 'utf8'));
  const insuffCreateInput = path.join(dir, 'insuff-create.json');
  writeFileSync(
    insuffCreateInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-insuff-blocked',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: insuffPreflightArtifact,
    }),
  );
  const insuffCreateHuman = await runDatasetCommand(
    ['flow', 'create', '--input', insuffCreateInput, '--dry-run'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(insuffCreateHuman.exitCode, 1);
  assert.match(insuffCreateHuman.stdout, /completeCatalogueSearched=false/u);

  // identity-verdict CLI refusal on insufficient_search preserves bounded-search completeness & disclosure
  const insuffVerdictReq = path.join(dir, 'insuff-verdict-req.json');
  writeFileSync(
    insuffVerdictReq,
    JSON.stringify({
      preflight: insuffPreflightArtifact,
      decision: 'distinct',
      reviewer: { kind: 'human', reviewerId: 'reviewer-cli', reviewedAt },
      candidateDispositions: [],
      partialSearchAcknowledgment: 'Bounded search acknowledged.',
    }),
  );
  const insuffVerdictJson = await runDatasetCommand(
    ['flow', 'identity-verdict', '--input', insuffVerdictReq, '--json'],
    makeCliPorts({}, () => reviewedAt),
  );
  assert.equal(insuffVerdictJson.exitCode, 1);
  const insuffVerdictParsed = JSON.parse(insuffVerdictJson.stdout);
  assert.equal(insuffVerdictParsed.error.code, 'IDENTITY_SEARCH_INSUFFICIENT');
  assert.equal(insuffVerdictParsed.completeness.completeCatalogueSearched, false);
  assert.equal(insuffVerdictParsed.completeness.globalAbsenceProven, false);
  assert.match(insuffVerdictParsed.summary, /completeCatalogueSearched=false/u);

  // create --dry-run --require-identity-verdict with unreviewed manual_review preflight OR no preflight preserves bounded-search disclosure in JSON + human
  const reqVerdictManualJson = await runDatasetCommand(
    [
      'flow',
      'create',
      '--input',
      manualRefusalInput,
      '--dry-run',
      '--require-identity-verdict',
      '--json',
    ],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(reqVerdictManualJson.exitCode, 1);
  const reqVerdictManualParsed = JSON.parse(reqVerdictManualJson.stdout);
  assert.equal(reqVerdictManualParsed.error.code, 'IDENTITY_VERDICT_REQUIRED');
  assert.equal(reqVerdictManualParsed.completeness.completeCatalogueSearched, false);
  assert.equal(reqVerdictManualParsed.completeness.globalAbsenceProven, false);
  assert.match(reqVerdictManualParsed.summary, /completeCatalogueSearched=false/u);

  const noPreflightInput = path.join(dir, 'no-preflight-create.json');
  writeFileSync(
    noPreflightInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-no-preflight-req',
      expectedActor: actor,
      expectedEnvironment: environment,
    }),
  );
  const noPreflightHuman = await runDatasetCommand(
    ['flow', 'create', '--input', noPreflightInput, '--dry-run', '--require-identity-verdict'],
    makeCliPorts({ mutate: mutateWithFixedClock }, () => reviewedAt),
  );
  assert.equal(noPreflightHuman.exitCode, 1);
  assert.match(noPreflightHuman.stdout, /completeCatalogueSearched=false/u);
  assert.match(noPreflightHuman.stdout, /globalAbsenceProven=false/u);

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

test('dataset batch-apply explicitly discloses and rejects unsupported identity-admission manifest, operation, and nested extraData fields', async (t) => {
  const dir = tempDir(t, 'batch-identity-guard-');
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

  // Top-level object-form manifest rejects unsupported identity fields
  const topLevelManifestPath = path.join(dir, 'top-level-manifest.json');
  writeFileSync(
    topLevelManifestPath,
    JSON.stringify({
      identityVerdict: verdict,
      operations: [{ type: 'flow', operation: 'create', content: flow }],
    }),
  );
  assert.throws(
    () => loadBatchManifest(topLevelManifestPath),
    (err: unknown) =>
      err instanceof Error &&
      'code' in err &&
      err.code === 'CAPABILITY_UNSUPPORTED' &&
      'category' in err &&
      err.category === 'capability_unsupported',
  );

  for (const extra of [
    { identityPreflight: preflight },
    { identityVerdict: verdict },
    { allowPreauthorizedAgentProfile: true },
    { requireIdentityVerdict: true },
    { create_new: true },
    { skipIdentityCheck: true },
    { admission: 'passed' },
    { extraData: { identityVerdict: verdict } },
    { extraData: { nested: { skipIdentityCheck: true } } },
    { extraData: { list: ['ok', { admission: 'passed' }] } },
    { extraData: { list: [[{ skipIdentityCheck: true }]] } },
    { extraData: { list: [[[{ identityVerdict: verdict }]]] } },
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
  // Legitimate extraData (including arrays and nested objects without identity fields) remains allowed
  const safeBatch = await executeDatasetBatchApply(
    {
      rawOperations: [
        {
          type: 'flow',
          operation: 'create',
          content: flow,
          extraData: { notes: ['ok', [{ source: 'manual' }]] },
        },
      ],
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
        throw new Error('must not dispatch in dryRun');
      },
      readExact: async () => null,
      now: () => nowIso,
    },
  );
  assert.equal(safeBatch.status, 'completed');
});
