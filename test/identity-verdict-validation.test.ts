import assert from 'node:assert/strict';
import test from 'node:test';
import { contentDigest } from '../src/application/dataset-content.js';
import type { JsonObject } from '../src/application/dataset-types.js';
import { executeDatasetWrite } from '../src/application/dataset-write.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
} from '../src/application/identity-verdict.js';
import {
  actor,
  afterExpiryIso,
  candidateAId,
  candidateBId,
  environment,
  makeCoverage,
  makeDistinctVerdict,
  makeFlow,
  makePreflight,
  makeWritePorts,
  nowIso,
  productFlowId,
  reviewedAt,
  version,
} from './helpers/identity-verdict-fixtures.js';

const hexLowerId = '00000000-0000-4000-8000-0000000003ab';
const hexUpperId = '00000000-0000-4000-8000-0000000003AB';

test('strict structural and input validation covers malformed fields, timestamps, origins, candidates, case-equivalent UUIDs, dispositions, and artifacts', async (t) => {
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
  // Unaccounted search results (returned > candidates.length) fail closed and can never produce clear_in_checked_scope
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [],
        searchCoverage: makeCoverage({
          returned: 1,
          total: 1,
          truncated: false,
          sufficientForAdmission: true,
        }),
      }),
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
  // Case-equivalent hex UUIDs (lowercase vs uppercase) fail consistently in preflight & receipt parsing
  expectCode(
    () =>
      makePreflight('flow', flow, {
        candidates: [
          {
            id: hexLowerId,
            version,
            stateCode: 100,
            contentDigest: 'a'.repeat(64),
            summary: 'lower',
          },
          {
            id: hexUpperId,
            version,
            stateCode: 100,
            contentDigest: 'b'.repeat(64),
            summary: 'upper',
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
    searchCoverage: makeCoverage({ returned: 1 }),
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

  // Verdict-backed create rejects whitespace-padded or non-lowercase top-level UUID/version/origin inputs
  await rejectCreate({ id: ` ${productFlowId} `, identityVerdict: verdict });
  await rejectCreate({ expectedActor: ` ${actor} `, identityVerdict: verdict });
  await rejectCreate({ version: ` ${version} `, identityVerdict: verdict });
  await rejectCreate({ expectedEnvironment: ` ${environment} `, identityVerdict: verdict });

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
  await rejectCreate({
    identityPreflight: {
      ...preflight,
      candidates: [{ ...preflight.candidates[0]!, id: hexUpperId }],
    },
  });
  await rejectCreate({
    identityVerdict: {
      ...verdict,
      candidateDispositions: [{ ...verdict.candidateDispositions[0]!, id: hexUpperId }],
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
