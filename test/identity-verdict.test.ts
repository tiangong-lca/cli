import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { contentDigest } from '../src/application/dataset-content.js';
import {
  actionsFor,
  type DatasetPorts,
  type JsonObject,
} from '../src/application/dataset-types.js';
import { executeDatasetWrite, type DatasetWritePorts } from '../src/application/dataset-write.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
  extractIdentityTargetInfo,
  IDENTITY_PREFLIGHT_SCHEMA_VERSION,
  IDENTITY_VERDICT_SCHEMA_VERSION,
  type IdentityPreflightArtifact,
  type IdentityVerdictArtifact,
} from '../src/application/identity-verdict.js';
import { datasetWriter } from '../src/adapters/dataset-write.js';
import { withMutationJournal } from '../src/adapters/private-mutation-journal.js';
import { runDatasetCommand } from '../src/commands/dataset.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const actor = '00000000-0000-4000-8000-000000000010';
const otherActor = '00000000-0000-4000-8000-000000000011';
const environment = 'https://example.supabase.co';
const otherEnvironment = 'https://other.supabase.co';
const nowIso = '2026-12-29T10:00:00.000Z';
const reviewedAt = '2026-12-29T10:15:00.000Z';
const afterExpiryIso = '2026-12-29T12:00:00.000Z';
const beforeIssuedIso = '2026-12-29T09:00:00.000Z';

const productFlowId = '00000000-0000-4000-8000-000000000101';
const wasteFlowId = '00000000-0000-4000-8000-000000000102';
const elementaryFlowId = '00000000-0000-4000-8000-000000000103';
const processId = '00000000-0000-4000-8000-000000000201';
const candidateAId = '00000000-0000-4000-8000-000000000301';
const candidateBId = '00000000-0000-4000-8000-000000000302';
const version = '01.00.000';

function tempDir(t: TestContext, prefix = 'identity-verdict-'): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function makeFlow(
  id: string,
  ver = version,
  flowType: string = 'Product flow',
  baseName = 'Lithium carbonate, battery grade',
): JsonObject {
  return {
    flowDataSet: {
      flowInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: [{ '@xml:lang': 'en', '#text': baseName }],
          },
        },
      },
      modellingAndValidation: {
        LCIMethod: {
          typeOfDataSet: flowType,
        },
      },
      administrativeInformation: {
        publicationAndOwnership: {
          'common:dataSetVersion': ver,
        },
      },
    },
  };
}

function makeProcess(
  id: string,
  ver = version,
  baseName = 'Battery-grade lithium carbonate refining',
): JsonObject {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: [{ '@xml:lang': 'en', '#text': baseName }],
          },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: {
          'common:dataSetVersion': ver,
        },
      },
    },
  };
}

function makeContact(id: string, ver = version): JsonObject {
  return {
    contactDataSet: {
      contactInformation: {
        dataSetInformation: { 'common:UUID': id },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': ver },
      },
    },
  };
}

function makeCoverage(overrides: JsonObject = {}): JsonObject {
  return {
    scope: 'combined',
    queries: ['lithium carbonate', 'Li2CO3 battery grade'],
    returned: 2,
    total: 5,
    truncated: true,
    candidateBudget: 20,
    sufficientForAdmission: true,
    unsearchedNote:
      'Only current-user and public state=100 scopes searched; foreign private drafts were not visible.',
    ...overrides,
  };
}

function makeCandidates(type: 'flow' | 'process'): JsonObject[] {
  const docA =
    type === 'flow'
      ? makeFlow(candidateAId, '01.00.000', 'Product flow', 'Lithium carbonate, technical grade')
      : makeProcess(candidateAId, '01.00.000', 'Technical-grade lithium carbonate refining');
  const docB =
    type === 'flow'
      ? makeFlow(candidateBId, '01.00.001', 'Product flow', 'Lithium hydroxide, battery grade')
      : makeProcess(candidateBId, '01.00.001', 'Lithium hydroxide refining');
  return [
    {
      id: candidateBId,
      version: '01.00.001',
      stateCode: 100,
      contentDigest: contentDigest(docB),
      summary: 'Candidate B (different compound/route)',
    },
    {
      id: candidateAId,
      version: '01.00.000',
      stateCode: 100,
      content: docA,
      contentDigest: contentDigest(docA),
      summary: 'Candidate A (technical grade vs battery grade)',
    },
  ];
}

function makePreflight(
  type: 'flow' | 'process',
  target: JsonObject,
  overrides: JsonObject = {},
  clock = nowIso,
): IdentityPreflightArtifact {
  return buildIdentityPreflight(
    type,
    {
      target,
      expectedActor: actor,
      expectedEnvironment: environment,
      candidates: makeCandidates(type),
      searchCoverage: makeCoverage(),
      ...overrides,
    },
    clock,
  );
}

function makeDistinctVerdict(
  type: 'flow' | 'process',
  preflight: IdentityPreflightArtifact,
  overrides: JsonObject = {},
  clock = reviewedAt,
): IdentityVerdictArtifact {
  return buildIdentityVerdict(
    type,
    {
      preflight,
      decision: 'distinct',
      reviewer: {
        kind: 'human',
        reviewerId: 'reviewer-alice',
        reviewedAt,
      },
      candidateDispositions: preflight.candidates.map((candidate, index) => ({
        id: candidate.id,
        version: candidate.version,
        disposition: 'distinct',
        reason: `Materially distinct from candidate ${index + 1} in purity/specification.`,
        ...(index === 0 ? { evidenceRefs: ['source:spec-sheet-v1'] } : {}),
      })),
      partialSearchAcknowledgment:
        'Acknowledged bounded search over visible scopes; global absence outside checked scope is not proven.',
      ...overrides,
    },
    clock,
  );
}

function makeReuseVerdict(
  type: 'flow' | 'process',
  preflight: IdentityPreflightArtifact,
  clock = reviewedAt,
): IdentityVerdictArtifact {
  const reused = preflight.candidates[0]!;
  return buildIdentityVerdict(
    type,
    {
      preflight,
      decision: 'reuse',
      reusedTarget: {
        id: reused.id,
        version: reused.version,
        contentDigest: reused.contentDigest,
      },
      reviewer: {
        kind: 'human',
        reviewerId: 'reviewer-bob',
        reviewedAt,
      },
      candidateDispositions: preflight.candidates.map((candidate, index) => ({
        id: candidate.id,
        version: candidate.version,
        disposition: index === 0 ? 'reuse' : 'distinct',
        reason:
          index === 0
            ? 'Exact material identity match; reuse existing published dataset.'
            : 'Different chemical compound.',
      })),
      partialSearchAcknowledgment:
        'Acknowledged bounded search scope; reuse selected from checked candidates.',
    },
    clock,
  );
}

function makeWritePorts(
  t: TestContext,
  options: {
    actorId?: string;
    envOrigin?: string;
    stateDir?: string;
    dispatchBehavior?: 'succeed' | 'transport-fail';
    currentRecord?: JsonObject | null;
  } = {},
) {
  const stateDir = options.stateDir ?? tempDir(t, 'write-journal-');
  let dispatches = 0;
  let stored: JsonObject | null = options.currentRecord ?? null;
  const ports: DatasetWritePorts = {
    identity: async () => ({
      environment: options.envOrigin ?? environment,
      actor: { userId: options.actorId ?? actor },
    }),
    contentIdentity: (content, selectedType) => {
      const rootKey =
        selectedType === 'flow'
          ? 'flowDataSet'
          : selectedType === 'process'
            ? 'processDataSet'
            : 'contactDataSet';
      const infoKey =
        selectedType === 'flow'
          ? 'flowInformation'
          : selectedType === 'process'
            ? 'processInformation'
            : 'contactInformation';
      const root = content[rootKey] as JsonObject;
      const info = root[infoKey] as JsonObject;
      const ds = info.dataSetInformation as JsonObject;
      const admin = root.administrativeInformation as JsonObject;
      const pub = admin.publicationAndOwnership as JsonObject;
      return {
        id: String(ds['common:UUID']),
        version: String(pub['common:dataSetVersion']),
      };
    },
    read: async (type, query) => ({
      records:
        stored && query.id === stored.id && query.version === stored.version
          ? [
              {
                type,
                id: String(stored.id),
                version: String(stored.version),
                modifiedAt: nowIso,
                stateCode: 0,
                owner: options.actorId ?? actor,
                content: stored.content as JsonObject,
              },
            ]
          : [],
      total: stored ? 1 : 0,
      environment: options.envOrigin ?? environment,
    }),
    qualify: async () => undefined,
    withJournal: (requestId, target, execute) =>
      withMutationJournal({ directory: stateDir, requestId, target, scope: 'dataset' }, execute),
    dispatch: async ({ id, version: ver, content, beforeDispatch }) => {
      beforeDispatch();
      dispatches++;
      if (options.dispatchBehavior === 'transport-fail') {
        throw new Error('simulated connection reset after dispatch');
      }
      stored = { id, version: ver, content };
      return { ok: true, data: { id, version: ver } };
    },
  };
  return { ports, dispatches: () => dispatches, stateDir };
}

function makeCliPorts(overrides: Partial<DatasetPorts> = {}, clock = () => nowIso): DatasetPorts {
  const unexpected = async (): Promise<never> => {
    throw new Error('unexpected IO');
  };
  return {
    downloadSourceAttachments: unexpected,
    read: unexpected,
    contract: unexpected,
    validate: unexpected,
    search: unexpected,
    operations: unexpected,
    mutate: unexpected,
    now: clock,
    ...overrides,
  };
}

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
    assert.equal(preflight.candidates[0]!.id, candidateAId, 'candidates are canonically sorted');
    assert.equal(preflight.candidates[1]!.id, candidateBId);
    assert.equal(preflight.searchCoverage.completeCatalogueSearched, false);
    assert.equal(preflight.searchCoverage.globalAbsenceProven, false);
    assert.equal(preflight.checkedInputsOnly, true);
    assert.equal(preflight.mutatesData, false);

    // Deterministic output regardless of input candidate order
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

  // Embedded elementary flow inside a forged preflight artifact is also excluded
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

  // Verdict fields on save/delete or non-flow/process create fail with REQUEST_FIELD_UNSUPPORTED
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
  // Existing flow/process create without verdict/flag stays backward compatible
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

  // Unreviewed manual_review blocks create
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

  // reuse verdict blocks create and reports exact reusedTarget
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

  // clear_in_checked_scope preflight without --require-identity-verdict succeeds with partial-search disclosure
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

  // --require-identity-verdict blocks even clear_in_checked_scope without a verdict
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

  // allowPreauthorizedAgentProfile alone without verdict fails with IDENTITY_VERDICT_REQUIRED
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

  // clear_in_checked_scope + allowPreauthorizedAgentProfile: true without verdict also fails closed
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

  // truncated=true with 0 candidates still forces manual_review
  const truncatedZero = makePreflight('flow', flow, {
    candidates: [],
    searchCoverage: makeCoverage({ returned: 0, total: 10, truncated: true }),
  });
  assert.equal(truncatedZero.decisionStatus, 'manual_review');

  assert.equal(dispatches(), 0);
});

test('all drift dimensions, tampered digests, expiry, and insufficient search fail closed before dispatch', async (t) => {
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
  const modifiedFlow = makeFlow(productFlowId, version, 'Product flow', 'Changed base name');
  const contentDrift = await run('flow', {
    id: productFlowId,
    version,
    content: modifiedFlow,
    requestId: 'drift-content',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(contentDrift.error?.code, 'IDENTITY_VERDICT_TARGET_DRIFT');

  // 2. Target ID drift & version drift
  const otherIdFlow = makeFlow(wasteFlowId, version, 'Product flow');
  const idDrift = await run('flow', {
    id: wasteFlowId,
    version,
    content: otherIdFlow,
    requestId: 'drift-id',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(idDrift.error?.code, 'IDENTITY_VERDICT_IDENTITY_DRIFT');

  const otherVerFlow = makeFlow(productFlowId, '01.00.001', 'Product flow');
  const verDrift = await run('flow', {
    id: productFlowId,
    version: '01.00.001',
    content: otherVerFlow,
    requestId: 'drift-version',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(verDrift.error?.code, 'IDENTITY_VERDICT_IDENTITY_DRIFT');

  // 3. Type & flowType drift
  const wasteVariant = makeFlow(productFlowId, version, 'Waste flow');
  const flowTypeDrift = await run('flow', {
    id: productFlowId,
    version,
    content: wasteVariant,
    requestId: 'drift-flowtype',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(flowTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  const proc = makeProcess(productFlowId, version);
  const datasetTypeDrift = await run('process', {
    id: productFlowId,
    version,
    content: proc,
    requestId: 'drift-type',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: verdict,
  });
  assert.equal(datasetTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  // Verdict outer type/flowType mismatching embedded preflight (re-hashed verdictDigest)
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
  const mismatchedOuterVerdict = {
    ...mismatchedOuterBody,
    verdictDigest: contentDigest(mismatchedOuterBody),
    authorizesCreate: true,
    mutatesData: false,
  };
  const outerTypeDrift = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-outer-type',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: mismatchedOuterVerdict,
  });
  assert.equal(outerTypeDrift.error?.code, 'IDENTITY_VERDICT_TYPE_DRIFT');

  // 4. Actor & environment context drift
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

  // 5. Candidate set drift between newer preflight and older verdict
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

  // Same candidateSetDigest but different preflightDigest (e.g. different freshness window)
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

  // 6. Expiry & future window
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

  // Tampered reviewedAt outside [issuedAt, expiresAt] with recomputed verdictDigest
  const badReviewedBody = {
    schemaVersion: verdict.schemaVersion,
    type: verdict.type,
    flowType: verdict.flowType,
    preflight: verdict.preflight,
    decision: verdict.decision,
    reusedTarget: verdict.reusedTarget,
    reviewer: { kind: 'human' as const, reviewerId: 'alice', reviewedAt: afterExpiryIso },
    provenanceDisclosure: verdict.provenanceDisclosure,
    candidateDispositions: verdict.candidateDispositions,
    partialSearchAcknowledgment: verdict.partialSearchAcknowledgment,
  };
  const badReviewedVerdict = {
    ...badReviewedBody,
    verdictDigest: contentDigest(badReviewedBody),
    authorizesCreate: true,
    mutatesData: false,
  };
  const reviewedOutOfWindow = await run('flow', {
    id: productFlowId,
    version,
    content: flow,
    requestId: 'drift-reviewed-window',
    expectedActor: actor,
    expectedEnvironment: environment,
    identityVerdict: badReviewedVerdict,
  });
  assert.equal(reviewedOutOfWindow.error?.code, 'IDENTITY_VERDICT_EXPIRED');

  // 7. Tampered digests (verdictDigest, preflightDigest, candidateSetDigest, decisionStatus)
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

  // 8. Insufficient search coverage fails closed on preflight, verdict, and create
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

  // Rejected by default without opt-in on Flow
  assert.throws(
    () => makeDistinctVerdict('flow', productPreflight, { reviewer: agentReviewer }),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_HUMAN_REQUIRED',
  );
  // Always rejected on Process even with opt-in
  assert.throws(
    () =>
      makeDistinctVerdict('process', processPreflight, {
        reviewer: agentReviewer,
        allowPreauthorizedAgentProfile: true,
      }),
    (err: unknown) =>
      err instanceof Error && 'code' in err && err.code === 'IDENTITY_VERDICT_HUMAN_REQUIRED',
  );

  // Accepted on Product Flow and Waste Flow with explicit opt-in and explicit non-human disclosure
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

    // Create without allowPreauthorizedAgentProfile: true still fails closed!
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

    // Create with explicit opt-in succeeds and discloses non-human provenance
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

test('original-attempt no-replay recovery preserves journal binding even after verdict expiry', async (t) => {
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

  // Attempt 1: dispatches once, fails with transport loss -> unknown
  const first = await executeDatasetWrite('flow', 'create', request, false, ports, {
    requireIdentityVerdict: true,
    now: () => reviewedAt,
  });
  assert.equal(first.status, 'unknown');
  assert.equal(first.outcome, 'write_outcome_unknown');
  assert.equal(dispatches(), 1);

  // Attempt 2: AFTER verdict expiry, re-invoking the exact original request recovers without replaying or failing on expiry
  const recovered = await executeDatasetWrite('flow', 'create', request, false, ports, {
    requireIdentityVerdict: true,
    now: () => afterExpiryIso,
  });
  assert.equal(recovered.status, 'unknown');
  assert.equal((recovered.data.recovery as JsonObject).replayAllowed, false);
  assert.equal(dispatches(), 1);

  // Attempt 3: Different requestId for the same target is also blocked with zero second dispatch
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
  assert.equal(dispatches(), 1);

  // Attempt 4: Same requestId with toggled requireIdentityVerdict or changed verdict fails with REQUEST_CONFLICT
  await assert.rejects(
    executeDatasetWrite('flow', 'create', request, false, ports, {
      requireIdentityVerdict: false,
      now: () => reviewedAt,
    }),
    (err: unknown) => err instanceof Error && 'code' in err && err.code === 'REQUEST_CONFLICT',
  );
  assert.equal(dispatches(), 1);
});

test('CLI commands expose identity-preflight, identity-verdict, --require-identity-verdict, and --output summaries', async (t) => {
  const dir = tempDir(t, 'identity-cli-');
  const flow = makeFlow(productFlowId);
  const preflightInput = path.join(dir, 'preflight-req.json');
  const preflightOutput = path.join(dir, 'preflight.json');
  const verdictInput = path.join(dir, 'verdict-req.json');
  const verdictOutput = path.join(dir, 'verdict.json');

  // Manifests expose identity-preflight & identity-verdict only for flow and process
  assert.ok(actionsFor('flow').includes('identity-preflight'));
  assert.ok(actionsFor('flow').includes('identity-verdict'));
  assert.ok(actionsFor('process').includes('identity-preflight'));
  assert.ok(actionsFor('process').includes('identity-verdict'));
  assert.equal(actionsFor('contact').includes('identity-preflight'), false);
  assert.equal(actionsFor('source').includes('identity-verdict'), false);

  const flowCreateHelp = JSON.parse(
    (await runDatasetCommand(['flow', 'create', '--help', '--json'], makeCliPorts())).stdout,
  );
  assert.ok(flowCreateHelp.options.includes('require-identity-verdict'));
  assert.deepEqual(flowCreateHelp.defaults, { dryRun: false, requireIdentityVerdict: false });

  // Non-flow/process create rejects --require-identity-verdict with CAPABILITY_UNSUPPORTED (exit 2)
  const unsupportedFlag = await runDatasetCommand(
    ['contact', 'create', '--input', preflightInput, '--require-identity-verdict', '--json'],
    makeCliPorts(),
  );
  assert.equal(unsupportedFlag.exitCode, 2);
  assert.equal(JSON.parse(unsupportedFlag.stdout).error.code, 'CAPABILITY_UNSUPPORTED');

  // Step 1: manual_review preflight via CLI with --output summary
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

  // Step 1b: clear_in_checked_scope preflight via CLI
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
  const insuffParsed = JSON.parse(insuffRun.stdout);
  assert.equal(insuffParsed.error.code, 'IDENTITY_SEARCH_INSUFFICIENT');
  assert.equal(JSON.parse(readFileSync(insuffOut, 'utf8')).decisionStatus, 'insufficient_search');

  // Step 2: distinct verdict via CLI with --output summary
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
  const savedVerdict = JSON.parse(readFileSync(verdictOutput, 'utf8')) as IdentityVerdictArtifact;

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

  // Step 3: CLI dataset flow create --require-identity-verdict --dry-run forwards options to datasetWriter adapter
  const createInput = path.join(dir, 'create-req.json');
  writeFileSync(
    createInput,
    JSON.stringify({
      id: productFlowId,
      version,
      content: flow,
      requestId: 'cli-create-req',
      expectedActor: actor,
      expectedEnvironment: environment,
      identityPreflight: savedPreflight,
      identityVerdict: savedVerdict,
    }),
  );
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
  // Real clock check: build fresh preflight with live clock so default now() works via adapter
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
  writeFileSync(
    createInput,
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
    ['flow', 'create', '--input', createInput, '--dry-run', '--require-identity-verdict', '--json'],
    makeCliPorts({ mutate: writer }, () => liveNow),
  );
  assert.equal(cliCreate.exitCode, 0);
  const cliCreateOut = JSON.parse(cliCreate.stdout);
  assert.equal(cliCreateOut.outcome, 'preview_completed');
  assert.equal(cliCreateOut.data.identityAdmission.verdictDigest, liveVerdict.verdictDigest);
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

  // Unsupported fields & competing wrappers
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

  // Whitespace, UUID, version, SHA-256, origin, ISO-UTC, calendar date, freshness window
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
  // Loopback http origin is explicitly permitted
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
  // Valid explicit expiresAt
  const explicitExpiry = makePreflight('flow', flow, { expiresAt: '2026-12-29T10:30:00.000Z' });
  assert.equal(explicitExpiry.expiresAt, '2026-12-29T10:30:00.000Z');

  // SearchCoverage validation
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
  // Null total & candidateBudget allowed
  const openTotals = makePreflight('flow', flow, {
    searchCoverage: makeCoverage({ total: null, candidateBudget: null }),
  });
  assert.equal(openTotals.searchCoverage.total, null);
  assert.equal(openTotals.searchCoverage.candidateBudget, null);

  // Candidates validation (including same-id multi-version sorting!)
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
          {
            id: candidateBId,
            version,
            stateCode: 100,
            content: candDoc,
            summary: 'wrong id',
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
  // Same id, two versions sort ascending by version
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
  assert.equal(sameIdTwoVersions.candidates[1]!.version, '02.00.000');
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
  // Candidate with content only (no contentDigest) computes digest automatically
  const contentOnlyPreflight = makePreflight('flow', flow, {
    candidates: [{ id: candidateAId, version, stateCode: 100, content: candDoc, summary: 'doc' }],
  });
  assert.equal(contentOnlyPreflight.candidates[0]!.contentDigest, contentDigest(candDoc));

  // Verdict builder validation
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

  // Artifact parser structural validation via executeDatasetWrite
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
