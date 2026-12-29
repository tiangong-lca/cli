import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const {
  evaluateExactShaGate,
  evaluateWithWait,
  shouldBlockRelease,
} = require('../scripts/ci/check-exact-sha-gate.cjs');

const SHA = 'a'.repeat(40);
const REQUIRED = [
  'quality-gate (ubuntu-latest / x64)',
  'quality-gate (windows-latest / x64)',
  'quality-gate (macos-latest / arm64)',
  'quality-gate (ubuntu-24.04-arm / arm64)',
];

const mkRun = (overrides = {}) => ({
  id: 101,
  run_number: 10,
  run_attempt: 1,
  head_sha: SHA,
  event: 'push',
  head_branch: 'main',
  status: 'completed',
  conclusion: 'success',
  created_at: '2026-12-30T00:00:00Z',
  ...overrides,
});

test('evaluateExactShaGate verifies only trusted push:main exact-SHA latest run with all jobs green', () => {
  let fetchedAttempt = null;
  const res = evaluateExactShaGate({
    runs: [mkRun({ id: 101, run_attempt: 2 })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: (_id, attempt) => {
      fetchedAttempt = attempt;
      return REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' }));
    },
  });
  assert.equal(res.verified, true);
  assert.equal(res.status, 'verified');
  assert.equal(res.runId, '101');
  assert.equal(res.attempt, '2');
  assert.equal(fetchedAttempt, 2);
});

test('evaluateExactShaGate rejects older green run when newer trusted run failed or is in-flight', () => {
  const olderGreenNewerFailed = evaluateExactShaGate({
    runs: [
      mkRun({ id: 101, run_number: 10, status: 'completed', conclusion: 'success' }),
      mkRun({ id: 102, run_number: 11, status: 'completed', conclusion: 'failure' }),
    ],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  });
  assert.equal(olderGreenNewerFailed.verified, false);
  assert.equal(olderGreenNewerFailed.status, 'failed');
  assert.equal(olderGreenNewerFailed.runId, '102');

  const olderGreenNewerInFlight = evaluateExactShaGate({
    runs: [
      mkRun({ id: 101, run_number: 10, status: 'completed', conclusion: 'success' }),
      mkRun({ id: 103, run_number: 12, status: 'in_progress', conclusion: null }),
    ],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  });
  assert.equal(olderGreenNewerInFlight.verified, false);
  assert.equal(olderGreenNewerInFlight.status, 'in_flight');
  assert.equal(olderGreenNewerInFlight.runId, '103');
});

test('evaluateExactShaGate rejects PR events, non-main branches, wrong SHA, missing jobs, and API errors', () => {
  // pull_request event must NOT be accepted for push:main release evidence
  const prRun = evaluateExactShaGate({
    runs: [mkRun({ id: 110, event: 'pull_request', head_branch: 'feat/test' })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  });
  assert.equal(prRun.verified, false);
  assert.equal(prRun.status, 'absent');

  // Non-main branch push rejected
  const branchRun = evaluateExactShaGate({
    runs: [mkRun({ id: 111, event: 'push', head_branch: 'dev' })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  });
  assert.equal(branchRun.verified, false);
  assert.equal(branchRun.status, 'absent');

  // Wrong SHA
  assert.equal(
    evaluateExactShaGate({
      runs: [mkRun({ head_sha: 'b'.repeat(40) })],
      expectedSha: SHA,
      requiredJobs: REQUIRED,
      fetchJobs: () =>
        REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
    }).status,
    'absent',
  );

  // Missing required platform job -> failed
  const missingJob = evaluateExactShaGate({
    runs: [mkRun({ id: 102 })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () =>
      REQUIRED.slice(0, 3).map((name) => ({ name, status: 'completed', conclusion: 'success' })),
  });
  assert.equal(missingJob.verified, false);
  assert.equal(missingJob.status, 'failed');

  // fetchJobs throws -> api_error
  const apiErr = evaluateExactShaGate({
    runs: [mkRun({ id: 104 })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => {
      throw new Error('502 Bad Gateway');
    },
  });
  assert.equal(apiErr.verified, false);
  assert.equal(apiErr.status, 'api_error');

  // Invalid SHA
  assert.equal(
    evaluateExactShaGate({
      runs: [],
      expectedSha: 'not-a-sha',
      requiredJobs: REQUIRED,
      fetchJobs: () => [],
    }).status,
    'invalid',
  );
});

test('evaluateWithWait handles visibility grace, waits on latest in-flight, and fails fast on failure or api_error', () => {
  // Visibility grace: first poll returns empty, second sees in_progress, third sees success
  let visStep = 0;
  let visClock = 0;
  const resVis = evaluateWithWait({
    listRuns: () => {
      visStep += 1;
      if (visStep === 1) return [];
      if (visStep === 2) return [mkRun({ id: 201, status: 'in_progress', conclusion: null })];
      return [mkRun({ id: 201, status: 'completed', conclusion: 'success' })];
    },
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
    waitSeconds: 60,
    pollIntervalSeconds: 10,
    sleepFn: (sec) => {
      visClock += sec * 1000;
    },
    nowFn: () => visClock,
  });
  assert.equal(resVis.verified, true);
  assert.equal(resVis.status, 'verified');
  assert.equal(resVis.runId, '201');
  assert.equal(resVis.reason, 'exact-sha-verified-after-wait');

  // Fails immediately without burning wait budget when newer run fails (even if older run succeeded)
  let failPolls = 0;
  let failClock = 0;
  const resFail = evaluateWithWait({
    listRuns: () => {
      failPolls += 1;
      return failPolls === 1
        ? [
            mkRun({ id: 200, run_number: 1, status: 'completed', conclusion: 'success' }),
            mkRun({ id: 202, run_number: 2, status: 'in_progress', conclusion: null }),
          ]
        : [
            mkRun({ id: 200, run_number: 1, status: 'completed', conclusion: 'success' }),
            mkRun({ id: 202, run_number: 2, status: 'completed', conclusion: 'failure' }),
          ];
    },
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => REQUIRED.map((name) => ({ name, status: 'completed', conclusion: 'success' })),
    waitSeconds: 600,
    pollIntervalSeconds: 15,
    sleepFn: (sec) => {
      failClock += sec * 1000;
    },
    nowFn: () => failClock,
  });
  assert.equal(resFail.verified, false);
  assert.equal(resFail.status, 'failed');
  assert.equal(resFail.runId, '202');
  assert.equal(failPolls, 2);

  // API error fails immediately
  let apiPolls = 0;
  const resApiErr = evaluateWithWait({
    listRuns: () => {
      apiPolls += 1;
      throw new Error('rate limit');
    },
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => [],
    waitSeconds: 60,
  });
  assert.equal(resApiErr.status, 'api_error');
  assert.equal(apiPolls, 1);

  // Timeout fails closed with status=timeout
  let tClock = 0;
  const resTimeout = evaluateWithWait({
    listRuns: () => [mkRun({ id: 203, status: 'queued', conclusion: null })],
    expectedSha: SHA,
    requiredJobs: REQUIRED,
    fetchJobs: () => [],
    waitSeconds: 30,
    pollIntervalSeconds: 15,
    sleepFn: (sec) => {
      tClock += sec * 1000;
    },
    nowFn: () => tClock,
  });
  assert.equal(resTimeout.verified, false);
  assert.equal(resTimeout.status, 'timeout');
  assert.equal(resTimeout.reason, 'wait-timeout');

  assert.equal(shouldBlockRelease({ status: 'failed' }, { failOnFailedGate: true }), true);
  assert.equal(shouldBlockRelease({ status: 'api_error' }, { failOnApiError: true }), true);
  assert.equal(shouldBlockRelease({ status: 'timeout' }, { failOnTimeout: true }), true);
  assert.equal(shouldBlockRelease({ status: 'invalid' }, {}), true);
  assert.equal(shouldBlockRelease({ status: 'absent' }, { failOnAbsent: true }), true);
  assert.equal(
    shouldBlockRelease(
      { status: 'absent' },
      { failOnFailedGate: true, failOnApiError: true, failOnTimeout: true },
    ),
    false,
  );

  const tagYml = readFileSync(
    new URL('../.github/workflows/tag-release-from-merge.yml', import.meta.url),
    'utf8',
  );
  const pubYml = readFileSync(new URL('../.github/workflows/publish.yml', import.meta.url), 'utf8');
  assert.match(tagYml, /--event push/u);
  assert.match(tagYml, /--branch main/u);
  assert.match(tagYml, /--fail-on-failed-gate/u);
  assert.doesNotMatch(tagYml, /^    env:\n      GH_TOKEN:/mu);
  assert.match(pubYml, /--event push/u);
  assert.match(pubYml, /--branch main/u);
  assert.match(pubYml, /--fail-on-failed-gate/u);
  assert.match(pubYml, /--fail-on-api-error/u);
  assert.match(pubYml, /--fail-on-timeout/u);
  assert.match(pubYml, /--fail-on-absent/u);
  assert.doesNotMatch(pubYml, /pnpm run prepush:gate/u);
});
