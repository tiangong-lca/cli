import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { contentDigest } from '../src/application/dataset-content.js';
import type { JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite } from '../src/application/dataset-write.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';
import {
  actor,
  afterExpiryIso,
  beforeIssuedIso,
  environment,
  makeCandidates,
  makeCoverage,
  makeDistinctVerdict,
  makeFlow,
  makePreflight,
  makeProcess,
  makeWritePorts,
  otherActor,
  otherEnvironment,
  productFlowId,
  reviewedAt,
  tempDir,
  version,
  wasteFlowId,
} from './helpers/identity-verdict-fixtures.js';

test('all drift dimensions, tampered digests, future reviewedAt, backward clock, TOCTOU expiry, and insufficient search fail closed', async (t) => {
  const flow = makeFlow(productFlowId);
  const preflight = makePreflight('flow', flow);
  const verdict = makeDistinctVerdict('flow', preflight);
  const { ports, dispatches } = makeWritePorts(t);

  const run = async (
    type: 'flow' | 'process',
    req: JsonObject,
    opts: { now?: () => string; actorId?: string; envOrigin?: string } = {},
  ) => {
    const customPorts =
      opts.actorId || opts.envOrigin
        ? makeWritePorts(t, { actorId: opts.actorId, envOrigin: opts.envOrigin }).ports
        : ports;
    return executeDatasetWrite(type, 'create', req, true, customPorts, {
      requireIdentityVerdict: true,
      now: opts.now ?? (() => reviewedAt),
    });
  };

  // 1. Target content drift
  const contentDrift = await run('flow', {
    id: productFlowId,
    version,
    content: makeFlow(productFlowId, version, 'Product flow', 'Changed base name'),
    requestId: 'drift-content',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(contentDrift.error?.code, 'IDENTITY_VERDICT_TARGET_DRIFT');

  // 2. Target ID & version drift
  const idDrift = await run('flow', {
    id: wasteFlowId,
    version,
    content: makeFlow(wasteFlowId, version, 'Product flow'),
    requestId: 'drift-id',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(idDrift.error?.code, 'IDENTITY_VERDICT_IDENTITY_DRIFT');

  const verDrift = await run('flow', {
    id: productFlowId,
    version: '01.00.001',
    content: makeFlow(productFlowId, '01.00.001', 'Product flow'),
    requestId: 'drift-version',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(verDrift.error?.code, 'IDENTITY_VERDICT_IDENTITY_DRIFT');

  // 3. Type & flowType drift
  const flowTypeDrift = await run('flow', {
    id: productFlowId,
    version,
    content: makeFlow(productFlowId, version, 'Waste flow'),
    requestId: 'drift-flowtype',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(flowTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  const datasetTypeDrift = await run('process', {
    id: productFlowId,
    version,
    content: makeProcess(productFlowId, version),
    requestId: 'drift-type',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(datasetTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  const mismatchedOuterBody = {
    schemaVersion: verdict.schemaVersion,
    type: 'flow' as const,
    flowType: 'Waste flow' as const,
    preflight: verdict.preflight,
    decision: verdict.decision,
    reusedTarget: verdict.reusedTarget,
    reviewer: verdict.reviewer,
    provenanceDisclosure: verdict.provenanceDisclosure,
    candidateDispositions: verdict.candidateDispositions,
    partialSearchAcknowledgment: verdict.partialSearchAcknowledgment,
  };
  const outerTypeDrift = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-outer-type',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: {
      ...mismatchedOuterBody,
      verdictDigest: contentDigest(mismatchedOuterBody),
      authorizesCreate: true,
      mutatesData: false,
    },
  });
  assert.equal(outerTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  // 4. Actor & environment drift
  const actorDrift = await run(
    'flow',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'drift-actor',
      expectedActor: otherActor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    { actorId: otherActor },
  );
  assert.equal(actorDrift.error?.code, 'IDENTITY_VERDICT_CONTEXT_DRIFT');

  const envDrift = await run(
    'flow',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'drift-env',
      expectedActor: actor,
      expectedEnvironment: otherEnvironment,
      identityVerdict: verdict,
    },
    { envOrigin: otherEnvironment },
  );
  assert.equal(envDrift.error?.code, 'IDENTITY_VERDICT_CONTEXT_DRIFT');

  // 5. Candidate set & preflight drift
  const fresherPreflight = makePreflight('flow', flow, {
    candidates: [makeCandidates('flow')[0]!],
    searchCoverage: makeCoverage({ returned: 1 }),
  });
  const candidateDrift = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-candidates',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: fresherPreflight,
    identityVerdict: verdict,
  });
  assert.equal(candidateDrift.error?.code, 'IDENTITY_VERDICT_CANDIDATE_DRIFT');

  const reissuedPreflight = makePreflight('flow', flow, { freshnessWindowSeconds: 7200 });
  const preflightDrift = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-preflight',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: reissuedPreflight,
    identityVerdict: verdict,
  });
  assert.equal(preflightDrift.error?.code, 'IDENTITY_VERDICT_CANDIDATE_DRIFT');

  // 6. Expiry, future issuedAt, already-expired preflight issuance, future reviewedAt, and backward clock movement
  assert.throws(
    () =>
      makePreflight(
        'flow',
        flow,
        { issuedAt: '2026-12-29T10:00:00.000Z', expiresAt: '2026-12-29T10:00:01.000Z' },
        '2026-12-29T10:15:00.000Z',
      ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_EXPIRED',
  );

  const expired = await run(
    'flow',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'drift-expired',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    { now: () => afterExpiryIso },
  );
  assert.equal(expired.error?.code, 'IDENTITY_VERDICT_EXPIRED');

  const notYetValid = await run(
    'flow',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'drift-future',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    { now: () => beforeIssuedIso },
  );
  assert.equal(notYetValid.error?.code, 'IDENTITY_VERDICT_EXPIRED');

  assert.throws(
    () =>
      makeDistinctVerdict(
        'flow',
        preflight,
        {
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt: '2026-12-29T10:00:00.900Z' },
        },
        '2026-12-29T10:00:00.000Z',
      ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_EXPIRED',
  );
  const futureReviewedCreate = await run(
    'flow',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'drift-reviewed-future',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    { now: () => '2026-12-29T10:05:00.000Z' },
  );
  assert.equal(futureReviewedCreate.error?.code, 'IDENTITY_VERDICT_EXPIRED');

  const earlyReviewedBody = {
    schemaVersion: verdict.schemaVersion,
    type: verdict.type,
    flowType: verdict.flowType,
    preflight: verdict.preflight,
    decision: verdict.decision,
    reusedTarget: verdict.reusedTarget,
    reviewer: { kind: 'human' as const, reviewerId: 'alice', reviewedAt: beforeIssuedIso },
    provenanceDisclosure: verdict.provenanceDisclosure,
    candidateDispositions: verdict.candidateDispositions,
    partialSearchAcknowledgment: verdict.partialSearchAcknowledgment,
  };
  const earlyReviewedCreate = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-reviewed-early',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: {
      ...earlyReviewedBody,
      verdictDigest: contentDigest(earlyReviewedBody),
      authorizesCreate: true,
      mutatesData: false,
    },
  });
  assert.equal(earlyReviewedCreate.error?.code, 'IDENTITY_VERDICT_EXPIRED');

  // Backward clock correction during qualification or before dispatch fails closed on reviewedAt > now
  let backQualClock = reviewedAt;
  const backQualPorts = makeWritePorts(t, {
    onQualify: () => {
      backQualClock = '2026-12-29T10:14:59.999Z';
    },
  });
  const backQualResult = await executeDatasetWrite(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'backward-clock-qual',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    false,
    backQualPorts.ports,
    { requireIdentityVerdict: true, now: () => backQualClock },
  );
  assert.equal(backQualResult.status, 'failed');
  assert.equal(backQualResult.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal(backQualPorts.dispatches(), 0);

  let backDispatchClock = reviewedAt;
  const backDispatchPorts = makeWritePorts(t, {
    beforeCallBeforeDispatch: () => {
      backDispatchClock = '2026-12-29T10:14:59.999Z';
    },
  });
  const backDispatchResult = await executeDatasetWrite(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'backward-clock-dispatch',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: verdict,
    },
    false,
    backDispatchPorts.ports,
    { requireIdentityVerdict: true, now: () => backDispatchClock },
  );
  assert.equal(backDispatchResult.status, 'failed');
  assert.equal(backDispatchResult.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal(backDispatchPorts.dispatches(), 0);

  // 7. Advancing-clock TOCTOU expiry during qualification AND right before dispatch
  const shortPreflight = makePreflight(
    'flow',
    flow,
    { freshnessWindowSeconds: 1 },
    '2026-12-29T10:00:00.000Z',
  );
  const shortVerdict = makeDistinctVerdict(
    'flow',
    shortPreflight,
    { reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt: '2026-12-29T10:00:00.000Z' } },
    '2026-12-29T10:00:00.000Z',
  );
  let clock = '2026-12-29T10:00:00.000Z';
  const qualExpiryPorts = makeWritePorts(t, {
    onQualify: () => {
      clock = '2026-12-29T10:00:02.000Z';
    },
  });
  const dryRunQualExpiry = await executeDatasetWrite(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'toctou-qual-dry',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    true,
    qualExpiryPorts.ports,
    { requireIdentityVerdict: true, now: () => clock },
  );
  assert.equal(dryRunQualExpiry.status, 'failed');
  assert.equal(dryRunQualExpiry.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal('identityAdmission' in dryRunQualExpiry.data, false);
  assert.equal(
    (dryRunQualExpiry.data.provisionalIdentityAdmission as JsonObject).status,
    'invalidated_before_dispatch',
  );
  assert.equal(dryRunQualExpiry.completeness.globalAbsenceProven, false);

  clock = '2026-12-29T10:00:00.000Z';
  const realQualExpiry = await executeDatasetWrite(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'toctou-qual-real',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    false,
    qualExpiryPorts.ports,
    { requireIdentityVerdict: true, now: () => clock },
  );
  assert.equal(realQualExpiry.status, 'failed');
  assert.equal(realQualExpiry.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal(realQualExpiry.data.dispatched, false);
  assert.equal(qualExpiryPorts.dispatches(), 0);

  // 8. Tampered digests & decisionStatus
  const tamperedVerdictDigest = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'tamper-verdict',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: { ...verdict, verdictDigest: 'a'.repeat(64) },
  });
  assert.equal(tamperedVerdictDigest.error?.code, 'IDENTITY_VERDICT_DIGEST_MISMATCH');

  const tamperedPreflightDigest = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'tamper-preflight',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: { ...preflight, preflightDigest: 'b'.repeat(64) },
  });
  assert.equal(tamperedPreflightDigest.error?.code, 'IDENTITY_PREFLIGHT_DIGEST_MISMATCH');

  const tamperedCandidateDigest = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'tamper-cand-digest',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: { ...preflight, candidateSetDigest: 'c'.repeat(64) },
  });
  assert.equal(tamperedCandidateDigest.error?.code, 'IDENTITY_VERDICT_CANDIDATE_DRIFT');

  const tamperedDecisionBody = {
    ...verdict.preflight,
    decisionStatus: 'clear_in_checked_scope' as const,
  };
  const forgedPreflightBody = {
    schemaVersion: verdict.schemaVersion,
    type: verdict.type,
    flowType: verdict.flowType,
    preflight: { ...tamperedDecisionBody, preflightDigest: contentDigest(tamperedDecisionBody) },
    decision: verdict.decision,
    reusedTarget: verdict.reusedTarget,
    reviewer: verdict.reviewer,
    provenanceDisclosure: verdict.provenanceDisclosure,
    candidateDispositions: verdict.candidateDispositions,
    partialSearchAcknowledgment: verdict.partialSearchAcknowledgment,
  };
  const tamperedDecisionVerdict = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'tamper-decision-status',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: {
      ...forgedPreflightBody,
      verdictDigest: contentDigest(forgedPreflightBody),
      authorizesCreate: true,
      mutatesData: false,
    },
  });
  assert.equal(tamperedDecisionVerdict.error?.code, 'IDENTITY_PREFLIGHT_DIGEST_MISMATCH');

  // 9. Insufficient search coverage fails closed with full coverage details
  const insufficientPreflight = makePreflight('flow', flow, {
    searchCoverage: makeCoverage({ sufficientForAdmission: false }),
  });
  assert.equal(insufficientPreflight.decisionStatus, 'insufficient_search');
  assert.throws(
    () => makeDistinctVerdict('flow', insufficientPreflight),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_SEARCH_INSUFFICIENT',
  );
  const insufficientCreate = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'insufficient-create',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: insufficientPreflight,
  });
  assert.equal(insufficientCreate.error?.code, 'IDENTITY_SEARCH_INSUFFICIENT');
  assert.equal((insufficientCreate.data.details as JsonObject).globalAbsenceProven, false);

  assert.equal(dispatches(), 0);
});

test('production datasetWriter preserves IDENTITY_VERDICT_EXPIRED through transport wrapper and blocks concurrent OAuth actor switches before dispatch', async (t) => {
  const dir = tempDir(t, 'identity-adapter-guard-');
  const flow = makeFlow(productFlowId);
  const shortPreflight = makePreflight(
    'flow',
    flow,
    { freshnessWindowSeconds: 1 },
    '2026-12-29T10:00:00.000Z',
  );
  const shortVerdict = makeDistinctVerdict(
    'flow',
    shortPreflight,
    { reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt: '2026-12-29T10:00:00.000Z' } },
    '2026-12-29T10:00:00.000Z',
  );

  // A) Expiry between preflight completion and invokeDatasetCommand beforeDispatch preserves IDENTITY_VERDICT_EXPIRED (conflict)
  let postCount = 0;
  let nowReads = 0;
  const accessEnv = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' });
  const expiryWriter = datasetWriter(
    accessEnv,
    async (url, init) => {
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: actor });
      if (init?.method === 'POST') {
        postCount++;
        return new Response(JSON.stringify({ ok: true, data: { id: productFlowId, version } }), {
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response(JSON.stringify([]), { headers: { 'content-type': 'application/json' } });
    },
    path.join(dir, 'state-expiry'),
    async () => undefined,
  );
  const expiryResult = await expiryWriter(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'adapter-toctou-expiry',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    false,
    {
      requireIdentityVerdict: true,
      now: () => {
        nowReads++;
        // Call 1: start of preflight, Call 2: end of preflight, Call 3: inside invokeDatasetCommand beforeDispatch!
        return nowReads <= 2 ? '2026-12-29T10:00:00.000Z' : '2026-12-29T10:00:02.000Z';
      },
    },
  );
  assert.equal(expiryResult.status, 'failed');
  assert.equal(expiryResult.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal(expiryResult.error?.category, 'conflict');
  assert.equal(expiryResult.data.stage, 'preflight');
  assert.equal(expiryResult.data.dispatched, false);
  assert.equal('identityAdmission' in expiryResult.data, false);
  assert.equal(
    (expiryResult.data.provisionalIdentityAdmission as JsonObject).status,
    'invalidated_before_dispatch',
  );
  assert.equal(postCount, 0);

  // B) Concurrent OAuth account switch during async qualification is blocked BEFORE dispatch (both verdict & non-verdict creates), while same-actor refresh succeeds
  const cliSessionEnv = buildSupabaseTestEnv({
    TIANGONG_LCA_AUTH_MODE: 'oauth',
    TIANGONG_LCA_ACCESS_TOKEN: 'token-alice',
  });
  const sessionFile = cliSessionEnv.TIANGONG_LCA_SESSION_FILE!;
  const baseSession = JSON.parse(readFileSync(sessionFile, 'utf8')) as JsonObject;
  const writeSession = (accessToken: string) => {
    writeFileSync(
      sessionFile,
      `${JSON.stringify({ ...baseSession, access_token: accessToken })}\n`,
      { encoding: 'utf8', mode: 0o600 },
    );
  };
  let sessionPosts = 0;
  let storedFlow: JsonObject | null = null;
  const sessionFetch: FetchLike = async (url, init) => {
    const authHeader = new Headers(init?.headers).get('authorization') ?? '';
    if (isSupabaseAuthTokenUrl(url)) {
      const uid = authHeader.includes('token-bob') ? otherActor : actor;
      return makeSupabaseAuthResponse({ userId: uid });
    }
    if (init?.method === 'POST') {
      sessionPosts++;
      storedFlow = flow;
      return new Response(JSON.stringify({ ok: true, data: { id: productFlowId, version } }), {
        headers: { 'content-type': 'application/json' },
      });
    }
    return new Response(
      JSON.stringify(
        storedFlow
          ? [{ id: productFlowId, version, user_id: actor, state_code: 0, json: storedFlow }]
          : [],
      ),
      { headers: { 'content-type': 'application/json' } },
    );
  };

  // B1: Verdict-backed create + concurrent switch to bob -> IDENTITY_VERDICT_CONTEXT_DRIFT, 0 writes
  writeSession('token-alice');
  const switchedVerdictWriter = datasetWriter(
    cliSessionEnv,
    sessionFetch,
    path.join(dir, 'state-switch-verdict'),
    async () => {
      writeSession('token-bob');
    },
  );
  const switchedVerdictResult = await switchedVerdictWriter(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'oauth-switch-verdict',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    false,
    { requireIdentityVerdict: true, now: () => '2026-12-29T10:00:00.000Z' },
  );
  assert.equal(switchedVerdictResult.status, 'failed');
  assert.equal(switchedVerdictResult.error?.code, 'IDENTITY_VERDICT_CONTEXT_DRIFT');
  assert.equal(switchedVerdictResult.data.dispatched, false);
  assert.equal(sessionPosts, 0);

  // B2: Ordinary non-verdict create + concurrent switch to bob -> IDENTITY_BINDING_MISMATCH, 0 writes
  writeSession('token-alice');
  const switchedPlainWriter = datasetWriter(
    cliSessionEnv,
    sessionFetch,
    path.join(dir, 'state-switch-plain'),
    async () => {
      writeSession('token-bob');
    },
  );
  const switchedPlainResult = await switchedPlainWriter(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'oauth-switch-plain',
      expectedActor: actor,
      expectedEnvironment: environment,
    },
    false,
  );
  assert.equal(switchedPlainResult.status, 'failed');
  assert.equal(switchedPlainResult.error?.code, 'IDENTITY_BINDING_MISMATCH');
  assert.equal(switchedPlainResult.data.dispatched, false);
  assert.equal(sessionPosts, 0);

  // B3: Same-actor token refresh during qualification re-verifies actor and succeeds cleanly!
  writeSession('token-alice');
  const refreshedSameActorWriter = datasetWriter(
    cliSessionEnv,
    sessionFetch,
    path.join(dir, 'state-refresh-same'),
    async () => {
      writeSession('token-alice-refreshed');
    },
  );
  const refreshedResult = await refreshedSameActorWriter(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'oauth-refresh-same-actor',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    false,
    { requireIdentityVerdict: true, now: () => '2026-12-29T10:00:00.000Z' },
  );
  assert.equal(refreshedResult.status, 'completed');
  assert.equal(refreshedResult.outcome, 'dataset_written');
  assert.equal(sessionPosts, 1);
});
