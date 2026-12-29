import assert from 'node:assert/strict';
import test from 'node:test';
import { contentDigest } from '../src/application/dataset-content.js';
import type { JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite } from '../src/application/dataset-write.js';
import {
  buildIdentityVerdict,
  extractIdentityTargetInfo,
  IDENTITY_PREFLIGHT_SCHEMA_VERSION,
  IDENTITY_VERDICT_SCHEMA_VERSION,
} from '../src/application/identity-verdict.js';
import {
  actor,
  afterExpiryIso,
  beforeIssuedIso,
  candidateAId,
  candidateBId,
  elementaryFlowId,
  environment,
  makeCandidates,
  makeContact,
  makeCoverage,
  makeDistinctVerdict,
  makeFlow,
  makePreflight,
  makeProcess,
  makeReuseVerdict,
  makeWritePorts,
  nowIso,
  otherActor,
  otherEnvironment,
  processId,
  productFlowId,
  reviewedAt,
  version,
  wasteFlowId,
} from './helpers/identity-verdict-fixtures.js';

test('Product Flow, Waste Flow, and Process support deterministic preflight, human distinct verdict, dry-run, and create admission', async (t) => {
  const cases = [
    {
      label: 'Product flow',
      type: 'flow' as const,
      id: productFlowId,
      content: makeFlow(productFlowId, version, 'Product flow'),
      expectedFlowType: 'Product flow',
    },
    {
      label: 'Waste flow',
      type: 'flow' as const,
      id: wasteFlowId,
      content: makeFlow(wasteFlowId, version, 'Waste flow', 'Spent lithium cathode scrap'),
      expectedFlowType: 'Waste flow',
    },
    {
      label: 'Process',
      type: 'process' as const,
      id: processId,
      content: makeProcess(processId, version),
      expectedFlowType: null,
    },
  ];

  for (const item of cases) {
    const preflight = makePreflight(item.type, item.content);
    assert.equal(preflight.schemaVersion, IDENTITY_PREFLIGHT_SCHEMA_VERSION);
    assert.equal(preflight.type, item.type);
    assert.equal(preflight.flowType, item.expectedFlowType);
    assert.equal(preflight.decisionStatus, 'manual_review');
    assert.equal(preflight.candidates[0]!.id, candidateAId);
    assert.equal(preflight.candidates[1]!.id, candidateBId);
    assert.equal(preflight.searchCoverage.completeCatalogueSearched, false);
    assert.equal(preflight.searchCoverage.globalAbsenceProven, false);
    assert.equal(preflight.checkedInputsOnly, true);
    assert.equal(preflight.mutatesData, false);

    const preflightReordered = makePreflight(item.type, item.content, {
      candidates: makeCandidates(item.type).reverse(),
    });
    assert.equal(preflightReordered.preflightDigest, preflight.preflightDigest);
    assert.equal(preflightReordered.candidateSetDigest, preflight.candidateSetDigest);

    const verdict = makeDistinctVerdict(item.type, preflight);
    assert.equal(verdict.schemaVersion, IDENTITY_VERDICT_SCHEMA_VERSION);
    assert.equal(verdict.decision, 'distinct');
    assert.equal(verdict.authorizesCreate, true);
    assert.equal(verdict.provenanceDisclosure, 'human_reviewed');
    assert.equal(verdict.mutatesData, false);

    const { ports, dispatches } = makeWritePorts(t);
    const createRequest: JsonObject = {
      id: item.id,
      version,
      content: item.content,
      requestId: `req-${item.type}-${item.id}`,
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: preflight,
      identityVerdict: verdict,
    };

    const preview = await executeDatasetWrite(item.type, 'create', createRequest, true, ports, {
      requireIdentityVerdict: true,
      now: () => reviewedAt,
    });
    assert.equal(preview.status, 'completed', item.label);
    assert.equal(preview.outcome, 'preview_completed');
    assert.equal(dispatches(), 0);
    const previewAdmission = preview.data.identityAdmission as JsonObject;
    assert.equal(previewAdmission.status, 'admitted');
    assert.equal(previewAdmission.decision, 'distinct');
    assert.equal(previewAdmission.preflightDigest, preflight.preflightDigest);
    assert.equal(previewAdmission.verdictDigest, verdict.verdictDigest);
    assert.equal(previewAdmission.reviewerKind, 'human');
    assert.equal(previewAdmission.provenanceDisclosure, 'human_reviewed');
    assert.equal(previewAdmission.partialSearchDisclosed, true);
    assert.equal(previewAdmission.globalAbsenceProven, false);
    assert.equal(previewAdmission.checkedInputsOnly, true);

    const created = await executeDatasetWrite(item.type, 'create', createRequest, false, ports, {
      requireIdentityVerdict: true,
      now: () => reviewedAt,
    });
    assert.equal(created.status, 'completed', item.label);
    assert.equal(created.outcome, 'dataset_written');
    assert.equal(dispatches(), 1);
    assert.deepEqual(created.data.identityAdmission, previewAdmission);

    // Completed recovery returns original result AND restores admission evidence even after expiry
    const completedRecovery = await executeDatasetWrite(
      item.type,
      'create',
      createRequest,
      false,
      ports,
      {
        requireIdentityVerdict: true,
        now: () => afterExpiryIso,
      },
    );
    assert.equal(completedRecovery.status, 'completed');
    assert.equal(completedRecovery.outcome, 'original_result_returned');
    assert.equal(dispatches(), 1);
    assert.deepEqual(completedRecovery.data.identityAdmission, previewAdmission);
  }
});

test('Elementary Flow and unsupported flow types are excluded on preflight, verdict, and create with zero writes', async (t) => {
  const elementary = makeFlow(
    elementaryFlowId,
    version,
    'Elementary flow',
    'Carbon dioxide, in air',
  );
  assert.throws(
    () => makePreflight('flow', elementary),
    (err: unknown) =>
      err instanceof Error &&
      'code' in err &&
      err.code === 'IDENTITY_ADMISSION_TYPE_EXCLUDED' &&
      'category' in err &&
      err.category === 'capability_unsupported',
  );

  const otherFlow = makeFlow(productFlowId, version, 'Other flow');
  assert.throws(
    () => extractIdentityTargetInfo('flow', otherFlow),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
  );
  const missingModelling: JsonObject = {
    flowDataSet: {
      flowInformation: { dataSetInformation: { 'common:UUID': productFlowId } },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': version },
      },
    },
  };
  assert.throws(
    () => extractIdentityTargetInfo('flow', missingModelling),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
  );
  const missingMethod: JsonObject = {
    flowDataSet: {
      ...(missingModelling.flowDataSet as JsonObject),
      modellingAndValidation: {},
    },
  };
  assert.throws(
    () => extractIdentityTargetInfo('flow', missingMethod),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
  );

  const { ports, dispatches } = makeWritePorts(t);
  await assert.rejects(
    executeDatasetWrite(
      'flow',
      'create',
      {
        id: elementaryFlowId,
        version,
        content: elementary,
        requestId: 'req-elementary',
        expectedActor: actor,
        expectedEnvironment: environment,
      },
      true,
      ports,
      { requireIdentityVerdict: true, now: () => nowIso },
    ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_EXCLUDED',
  );
  assert.equal(dispatches(), 0);

  const productPreflight = makePreflight('flow', makeFlow(productFlowId));
  assert.throws(
    () =>
      buildIdentityVerdict(
        'flow',
        {
          preflight: { ...productPreflight, flowType: 'Elementary flow' },
          decision: 'distinct',
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt },
          candidateDispositions: [],
          partialSearchAcknowledgment: 'ack',
        },
        reviewedAt,
      ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_EXCLUDED',
  );
  assert.throws(
    () =>
      buildIdentityVerdict(
        'flow',
        {
          preflight: { ...productPreflight, flowType: 'Other flow' },
          decision: 'distinct',
          reviewer: { kind: 'human', reviewerId: 'alice', reviewedAt },
          candidateDispositions: [],
          partialSearchAcknowledgment: 'ack',
        },
        reviewedAt,
      ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_ADMISSION_TYPE_UNSUPPORTED',
  );
});

test('client-side create_new shortcuts, non-create verdict fields, and non-flow/process flags are rejected before I/O', async (t) => {
  const { ports, dispatches } = makeWritePorts(t);
  const flow = makeFlow(productFlowId);
  const baseFlowReq: JsonObject = {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'req-shortcut',
    expectedActor: actor,
    expectedEnvironment: environment,
  };

  for (const shortcut of [
    { create_new: true },
    { skipIdentityCheck: true },
    { admission: 'passed' },
  ]) {
    await assert.rejects(
      executeDatasetWrite('flow', 'create', { ...baseFlowReq, ...shortcut }, false, ports),
      (err: unknown) =>
        err instanceof Error && 'code' in err && err.code === 'REQUEST_FIELD_UNSUPPORTED',
    );
  }

  const preflight = makePreflight('flow', flow);
  await assert.rejects(
    executeDatasetWrite(
      'flow',
      'save',
      { ...baseFlowReq, expectedContent: flow, identityPreflight: preflight },
      false,
      ports,
    ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'REQUEST_FIELD_UNSUPPORTED',
  );
  await assert.rejects(
    executeDatasetWrite(
      'contact',
      'create',
      {
        id: productFlowId,
        version,
        content: makeContact(productFlowId),
        requestId: 'req-contact',
        expectedActor: actor,
        expectedEnvironment: environment,
        identityPreflight: preflight,
      },
      false,
      ports,
    ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'REQUEST_FIELD_UNSUPPORTED',
  );
  await assert.rejects(
    executeDatasetWrite(
      'contact',
      'create',
      {
        id: productFlowId,
        version,
        content: makeContact(productFlowId),
        requestId: 'req-contact-flag',
        expectedActor: actor,
        expectedEnvironment: environment,
      },
      false,
      ports,
      { requireIdentityVerdict: true },
    ),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'CAPABILITY_UNSUPPORTED',
  );
  const compat = await executeDatasetWrite('flow', 'create', baseFlowReq, true, ports);
  assert.equal(compat.status, 'completed');
  assert.equal('identityAdmission' in compat.data, false);
  assert.equal(dispatches(), 0);
});

test('reuse verdict and unreviewed manual_review preflight fail closed before dispatch with zero writes', async (t) => {
  const flow = makeFlow(productFlowId);
  const preflight = makePreflight('flow', flow);
  const reuseVerdict = makeReuseVerdict('flow', preflight);
  assert.equal(reuseVerdict.authorizesCreate, false);
  assert.equal(reuseVerdict.reusedTarget?.id, candidateAId);

  const { ports, dispatches } = makeWritePorts(t);
  const baseReq: JsonObject = {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'req-reuse',
    expectedActor: actor,
    expectedEnvironment: environment,
  };

  const unreviewed = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, identityPreflight: preflight },
    false,
    ports,
    { now: () => reviewedAt },
  );
  assert.equal(unreviewed.status, 'failed');
  assert.equal(unreviewed.error?.code, 'IDENTITY_VERDICT_REQUIRED');
  assert.equal(unreviewed.data.stage, 'preflight');
  assert.equal(unreviewed.data.dispatched, false);
  assert.equal((unreviewed.data.details as JsonObject).decisionStatus, 'manual_review');

  const reused = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, identityPreflight: preflight, identityVerdict: reuseVerdict },
    false,
    ports,
    { requireIdentityVerdict: true, now: () => reviewedAt },
  );
  assert.equal(reused.status, 'failed');
  assert.equal(reused.error?.code, 'IDENTITY_VERDICT_REUSE_REQUIRED');
  assert.equal(reused.data.stage, 'preflight');
  assert.equal(reused.data.dispatched, false);
  assert.deepEqual((reused.data.details as JsonObject).reusedTarget, reuseVerdict.reusedTarget);

  const clearPreflight = makePreflight('flow', flow, {
    candidates: [],
    searchCoverage: makeCoverage({ returned: 0, total: 0, truncated: false }),
  });
  assert.equal(clearPreflight.decisionStatus, 'clear_in_checked_scope');
  const clearDryRun = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, identityPreflight: clearPreflight },
    true,
    ports,
    { now: () => reviewedAt },
  );
  assert.equal(clearDryRun.status, 'completed');
  const clearAdmission = clearDryRun.data.identityAdmission as JsonObject;
  assert.equal(clearAdmission.status, 'admitted_clear_in_checked_scope');
  assert.equal(clearAdmission.verdictDigest, null);
  assert.equal(clearAdmission.globalAbsenceProven, false);
  assert.equal(clearAdmission.partialSearchDisclosed, true);

  const requireBlocked = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, identityPreflight: clearPreflight },
    true,
    ports,
    { requireIdentityVerdict: true, now: () => reviewedAt },
  );
  assert.equal(requireBlocked.status, 'failed');
  assert.equal(requireBlocked.error?.code, 'IDENTITY_VERDICT_REQUIRED');

  const flagOnly = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, allowPreauthorizedAgentProfile: true },
    true,
    ports,
    { now: () => reviewedAt },
  );
  assert.equal(flagOnly.status, 'failed');
  assert.equal(flagOnly.error?.code, 'IDENTITY_VERDICT_REQUIRED');

  const clearWithAgentFlag = await executeDatasetWrite(
    'flow',
    'create',
    { ...baseReq, identityPreflight: clearPreflight, allowPreauthorizedAgentProfile: true },
    true,
    ports,
    { now: () => reviewedAt },
  );
  assert.equal(clearWithAgentFlag.status, 'failed');
  assert.equal(clearWithAgentFlag.error?.code, 'IDENTITY_VERDICT_REQUIRED');

  const truncatedZero = makePreflight('flow', flow, {
    candidates: [],
    searchCoverage: makeCoverage({ returned: 0, total: 10, truncated: true }),
  });
  assert.equal(truncatedZero.decisionStatus, 'manual_review');
  assert.equal(dispatches(), 0);
});

test('all drift dimensions, tampered digests, future reviewedAt, TOCTOU expiry, and insufficient search fail closed', async (t) => {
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

  // 6. Expiry, future issuedAt, and future reviewedAt (reviewedAt > now)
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

  // reviewedAt later than current observation clock (within [issuedAt, expiresAt]!) fails on BOTH issuance and create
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

  // reviewedAt earlier than issuedAt fails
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

  // 7. Advancing-clock TOCTOU expiry during async qualification AND right before dispatch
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

  // Expiry right between preflight completion and final beforeDispatch() boundary
  let dispatchClock = '2026-12-29T10:00:00.000Z';
  const dispatchExpiryPorts = makeWritePorts(t, {
    beforeCallBeforeDispatch: () => {
      dispatchClock = '2026-12-29T10:00:02.000Z';
    },
  });
  const dispatchExpiry = await executeDatasetWrite(
    'flow',
    'create',
    {
      id: productFlowId,
      version,
      content: flow,
      requestId: 'toctou-dispatch-real',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityVerdict: shortVerdict,
    },
    false,
    dispatchExpiryPorts.ports,
    { requireIdentityVerdict: true, now: () => dispatchClock },
  );
  assert.equal(dispatchExpiry.status, 'failed');
  assert.equal(dispatchExpiry.error?.code, 'IDENTITY_VERDICT_EXPIRED');
  assert.equal(dispatchExpiry.data.stage, 'preflight');
  assert.equal(dispatchExpiry.data.dispatched, false);
  assert.equal(dispatchExpiryPorts.dispatches(), 0);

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

  // 9. Insufficient search coverage fails closed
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

  assert.equal(dispatches(), 0);
});

test('human reviewer provenance is required by default; preauthorized_agent requires explicit Product/Waste Flow opt-in and never works on Process', async (t) => {
  const productFlow = makeFlow(productFlowId, version, 'Product flow');
  const wasteFlow = makeFlow(wasteFlowId, version, 'Waste flow');
  const proc = makeProcess(processId, version);
  const productPreflight = makePreflight('flow', productFlow);
  const wastePreflight = makePreflight('flow', wasteFlow);
  const processPreflight = makePreflight('process', proc);

  const agentReviewer = {
    kind: 'preauthorized_agent' as const,
    reviewerId: 'agent-profile-flow-triage',
    reviewedAt,
    agentId: 'foundry-agent-v1',
    authorizationRef: 'policy-grant-2026-12-29',
    hostContractPin: `sha256:${'d'.repeat(64)}`,
  };

  assert.throws(
    () => makeDistinctVerdict('flow', productPreflight, { reviewer: agentReviewer }),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_HUMAN_REQUIRED',
  );
  assert.throws(
    () =>
      makeDistinctVerdict('process', processPreflight, {
        reviewer: agentReviewer,
        allowPreauthorizedAgentProfile: true,
      }),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_HUMAN_REQUIRED',
  );

  const { ports, dispatches } = makeWritePorts(t);
  for (const [label, id, content, preflight] of [
    ['Product flow', productFlowId, productFlow, productPreflight],
    ['Waste flow', wasteFlowId, wasteFlow, wastePreflight],
  ] as const) {
    const agentVerdict = makeDistinctVerdict('flow', preflight, {
      reviewer: agentReviewer,
      allowPreauthorizedAgentProfile: true,
    });
    assert.equal(agentVerdict.provenanceDisclosure, 'preauthorized_agent_not_human');

    const blocked = await executeDatasetWrite(
      'flow',
      'create',
      {
        id,
        version,
        content,
        requestId: `agent-blocked-${id}`,
        expectedActor: actor,
        expectedEnvironment: environment,
        identityVerdict: agentVerdict,
      },
      true,
      ports,
      { requireIdentityVerdict: true, now: () => reviewedAt },
    );
    assert.equal(blocked.status, 'failed', label);
    assert.equal(blocked.error?.code, 'IDENTITY_VERDICT_HUMAN_REQUIRED');

    const admitted = await executeDatasetWrite(
      'flow',
      'create',
      {
        id,
        version,
        content,
        requestId: `agent-allowed-${id}`,
        expectedActor: actor,
        expectedEnvironment: environment,
        identityVerdict: agentVerdict,
        allowPreauthorizedAgentProfile: true,
      },
      true,
      ports,
      { requireIdentityVerdict: true, now: () => reviewedAt },
    );
    assert.equal(admitted.status, 'completed', label);
    const summary = admitted.data.identityAdmission as JsonObject;
    assert.equal(summary.reviewerKind, 'preauthorized_agent');
    assert.equal(summary.provenanceDisclosure, 'preauthorized_agent_not_human');
    assert.equal(summary.agentId, agentReviewer.agentId);
    assert.equal(summary.authorizationRef, agentReviewer.authorizationRef);
    assert.equal(summary.hostContractPin, agentReviewer.hostContractPin);
  }
  assert.equal(dispatches(), 0);
});

test('original-attempt no-replay recovery restores admission evidence on unknown and different-requestId recovery even after expiry', async (t) => {
  const flow = makeFlow(productFlowId);
  const preflight = makePreflight('flow', flow);
  const verdict = makeDistinctVerdict('flow', preflight);
  const { ports, dispatches } = makeWritePorts(t, { dispatchBehavior: 'transport-fail' });

  const request: JsonObject = {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'req-recover-verdict',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityPreflight: preflight,
    identityVerdict: verdict,
  };

  const first = await executeDatasetWrite('flow', 'create', request, false, ports, {
    requireIdentityVerdict: true,
    now: () => reviewedAt,
  });
  assert.equal(first.status, 'unknown');
  assert.equal(first.outcome, 'write_outcome_unknown');
  assert.equal((first.data.identityAdmission as JsonObject).verdictDigest, verdict.verdictDigest);
  assert.equal(dispatches(), 1);

  const recovered = await executeDatasetWrite('flow', 'create', request, false, ports, {
    requireIdentityVerdict: true,
    now: () => afterExpiryIso,
  });
  assert.equal(recovered.status, 'unknown');
  assert.equal((recovered.data.recovery as JsonObject).replayAllowed, false);
  assert.deepEqual(recovered.data.identityAdmission, first.data.identityAdmission);
  assert.equal(dispatches(), 1);

  const newReqId = await executeDatasetWrite(
    'flow',
    'create',
    { ...request, requestId: 'req-recover-different' },
    false,
    ports,
    { requireIdentityVerdict: true, now: () => reviewedAt },
  );
  assert.equal(newReqId.status, 'unknown');
  assert.equal((newReqId.data.recovery as JsonObject).requestId, 'req-recover-verdict');
  assert.deepEqual(newReqId.data.identityAdmission, first.data.identityAdmission);
  assert.equal(dispatches(), 1);

  await assert.rejects(
    executeDatasetWrite('flow', 'create', request, false, ports, {
      requireIdentityVerdict: false,
      now: () => reviewedAt,
    }),
    (err: unknown) => err instanceof Error && 'code' in err && err.code === 'REQUEST_CONFLICT',
  );
  assert.equal(dispatches(), 1);
});
