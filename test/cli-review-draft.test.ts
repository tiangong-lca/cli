import assert from 'node:assert/strict';
import test from 'node:test';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { reviewWriter } from '../src/adapters/review-write.js';
import { reviewReader } from '../src/adapters/review-read.js';
import { prepareDraft } from '../src/application/review-draft-validation.js';
import {
  reviewFailureKind,
  reviewServiceDiagnostic,
} from '../src/application/review-service-diagnostic.js';
import { runReviewCommand } from '../src/commands/review.js';
import { rootHelp } from '../src/commands/help.js';
import { base, env, reviewId, setup } from './helpers/review-write.js';

const checksum = 'a'.repeat(64);
const comment = {
  ...base,
  reviewId,
  expectedState: 1,
  json: { comment: { message: 'Evidence reviewed' } },
};
const draft = { ...comment, expectedCommentState: 0, expectedRevisionChecksum: checksum };
const decide = { ...base, reviewId, expectedState: 1, decision: 'approve' };
const route = 'OAuth client is not authorized for this API route';
const review = {
  '@type': 'Independent external review',
  'common:scope': { '@name': 'Documentation', 'common:method': { '@name': 'Documentation' } },
  'common:reviewDetails': { '@xml:lang': 'en', '#text': 'Documentation checked' },
  'common:referenceToNameOfReviewerAndInstitution': {
    '@type': 'contact data set',
    '@refObjectId': reviewId,
    '@version': '01.00.000',
    '@uri': `../contacts/${reviewId}.xml`,
    'common:shortDescription': { '@xml:lang': 'en', '#text': 'Reviewer' },
  },
};

function invoke(
  f: ReturnType<typeof setup>,
  args: string[],
  input: unknown,
  options: string[] = [],
) {
  const file = path.join(f.directory, 'request.json');
  writeFileSync(file, JSON.stringify(input));
  return runReviewCommand(
    [...args, '--input', file, ...options, '--json'],
    reviewReader(env, f.fetchImpl),
    {
      mutate: reviewWriter(env, f.fetchImpl, f.directory),
      materials: async () => {
        throw new Error('unexpected');
      },
    },
  );
}
function journal(f: ReturnType<typeof setup>) {
  const file = readdirSync(f.directory).find(
    (name) => name.endsWith('.json') && name !== 'request.json',
  )!;
  return readFileSync(path.join(f.directory, file), 'utf8');
}

test('root and Review help expose draft save, queues and decision limitations offline', async () => {
  const root = JSON.parse(rootHelp('').stdout);
  for (const action of ['capabilities', 'package', 'workload', 'draft save', 'decide']) {
    assert.ok(root.commands.review.includes(action));
    assert.ok(root.commandMetadata.review.subcommands.includes(action));
  }
  for (const args of [
    ['draft'],
    ['draft', 'save'],
    ['list'],
    ['decide'],
    ['workload'],
    ['capabilities'],
    ['package'],
  ]) {
    const read = async (): Promise<never> => {
      throw new Error('unexpected');
    };
    const machine = JSON.parse(
      (await runReviewCommand([...args, '--help', '--json'], read)).stdout,
    );
    const human = await runReviewCommand([...args, '--help'], read);
    assert.equal(machine.command, 'review ' + args.join(' '));
    assert.ok(human.stdout.includes(machine.command));
    assert.match(machine.limitations.decide, /CLIENT_CAPABILITY_MISSING.*TianGong Web UI/u);
    if (args[0] === 'draft' && args.length === 1)
      assert.deepEqual(machine.implementedActions, ['save']);
    if (args[1] === 'save') {
      assert.deepEqual(machine.options, ['help', 'json', 'input', 'dry-run', 'output', 'force']);
      assert.match(machine.input['draft save'], /expectedRevisionChecksum/u);
    }
    if (args[0] === 'list') assert.ok(machine.options.includes('queue'));
    if (args[0] === 'workload') assert.equal(machine.defaults.limit, 20);
  }
});

test('pending draft input and common SDK errors fail before any network or journal IO', async (t) => {
  const f = setup(t);
  let requests = 0;
  const write = reviewWriter(
    env,
    async () => {
      requests++;
      throw new Error('unexpected');
    },
    f.directory,
  );
  for (const [fields, code] of [
    [{ expectedState: 0 }, 'INVALID_REVIEW_STATE'],
    [{ expectedState: undefined }, 'STATE_REQUIRED'],
    [{ expectedCommentState: undefined }, 'INVALID_COMMENT_STATE'],
    [{ expectedCommentState: 1 }, 'INVALID_COMMENT_STATE'],
    [{ expectedRevisionChecksum: undefined }, 'INVALID_REVISION_CHECKSUM'],
    [{ expectedRevisionChecksum: 'x'.repeat(64) }, 'INVALID_REVISION_CHECKSUM'],
    [{ expectedRevisionChecksum: 1 }, 'INVALID_REVISION_CHECKSUM'],
    [{ reviewId: '-'.repeat(36) }, 'IDENTITY_INVALID'],
    [{ json: [] }, 'OBJECT_REQUIRED'],
    [{ json: undefined }, 'OBJECT_REQUIRED'],
    [{ requestId: undefined }, 'VALUE_REQUIRED'],
    [{ expectedActor: undefined }, 'VALUE_REQUIRED'],
    [{ expectedEnvironment: undefined }, 'VALUE_REQUIRED'],
    ...[
      42,
      { validation: 'bad' },
      { validation: { review: { '@type': 'invalid' } } },
      { complianceDeclarations: { compliance: { 'common:approvalOfOverallCompliance': 'wrong' } } },
    ].map(
      (modellingAndValidation) =>
        [{ json: { modellingAndValidation } }, 'REVIEW_METADATA_INVALID'] as const,
    ),
  ] as const)
    await assert.rejects(write('draft save', { ...draft, ...fields }, false), { code });
  for (const fields of [{ expectedRevisionChecksum: 'bad' }, { expectedCommentState: -1 }])
    await assert.rejects(write('comment', { ...comment, ...fields }, false));
  assert.equal(requests, 0);
  assert.deepEqual(readdirSync(f.directory), []);
});

test('legacy comments retain observed integer states and unvalidated metadata payloads', async (t) => {
  const json = { modellingAndValidation: { validation: 'legacy partial content' } };
  const legacy = await prepareDraft({ ...comment, expectedState: 0, json }, false, async () => {
    assert.fail('Legacy comments must not invoke local metadata validation.');
  });
  legacy.verify({ target_table: 'processes' });
  legacy.verify({ target_table: 'lifecyclemodels' });
  for (const state of [-1, 0, 1, 100]) {
    const f = setup(t, { state, targetType: 'processes', checksum });
    const input = { ...draft, expectedState: state, json };
    const preview = await invoke(f, ['comment'], input, ['--dry-run']);
    assert.equal(preview.exitCode, 0, preview.stdout);
    assert.equal(f.calls.length, 0);
    const saved = await invoke(f, ['comment'], input);
    assert.equal(saved.exitCode, 0, saved.stdout);
    assert.equal(JSON.parse(saved.stdout).outcome, 'review_draft_saved');
    assert.deepEqual(f.calls[0]?.body, {
      reviewId,
      json,
      expectedCommentState: 0,
      expectedRevisionChecksum: checksum,
    });
  }
  for (const expectedState of [undefined, 0.5, '0']) {
    const f = setup(t, { state: 0 });
    const response = await invoke(f, ['comment'], { ...comment, expectedState, json });
    assert.equal(response.exitCode, 2);
    assert.equal(JSON.parse(response.stdout).error.code, 'STATE_REQUIRED');
    assert.equal(f.calls.length, 0);
  }
  const stale = setup(t, { state: 0, targetType: 'lifecyclemodels', checksum: 'b'.repeat(64) });
  const response = await invoke(stale, ['comment'], { ...draft, expectedState: 0, json });
  assert.equal(response.exitCode, 1);
  assert.equal(JSON.parse(response.stdout).error.code, 'REVIEW_REVISION_MISMATCH');
  assert.equal(stale.calls.length, 0);
});

test('strict validation filters unrelated dataset issues and never sends SDK defaults', async (t) => {
  for (const targetType of ['processes', 'lifecyclemodels']) {
    const f = setup(t, { targetType, checksum });
    const json = {
      modellingAndValidation: {
        validation: {
          review: [
            {
              ...review,
              'common:referenceToCompleteReviewReport': { 'common:shortDescription': [] },
            },
          ],
        },
        LCIMethodAndAllocation: { typeOfDataSet: 'unrelated' },
        optional: [null, 'undefined', '  ', {}, []],
      },
    };
    const input = { ...draft, json, expectedRevisionChecksum: checksum.toUpperCase() };
    const output = path.join(f.directory, 'preview.json');
    writeFileSync(output, 'old');
    const preview = await invoke(f, ['draft', 'save'], input, [
      '--dry-run',
      '--output',
      output,
      '--force',
    ]);
    assert.equal(preview.exitCode, 0, preview.stdout);
    assert.equal(JSON.parse(preview.stdout).outcome, 'preview_completed');
    assert.deepEqual(JSON.parse(readFileSync(output, 'utf8')), JSON.parse(preview.stdout).data);
    assert.equal(f.calls.length, 0);
    assert.deepEqual(readdirSync(f.directory).sort(), ['preview.json', 'request.json']);
    const saved = await invoke(f, ['draft', 'save'], input);
    assert.equal(saved.exitCode, 0);
    assert.equal(JSON.parse(saved.stdout).operation, 'review draft save');
    assert.equal(JSON.parse(saved.stdout).outcome, 'review_draft_saved');
    assert.ok(f.calls[0]?.url.endsWith('/app_review_save_comment_draft'));
    assert.deepEqual(f.calls[0]?.body, {
      reviewId,
      json,
      expectedCommentState: 0,
      expectedRevisionChecksum: checksum,
    });
    assert.equal((await f.writer('draft save', input, false)).outcome, 'original_result_returned');
    assert.equal(f.calls.length, 1);
  }
});

test('local schema selection uses the observed table and fails closed on per-kind errors', async () => {
  for (const [table, root] of [
    ['processes', 'processDataSet'],
    ['lifecyclemodels', 'lifeCycleModelDataSet'],
  ]) {
    const check = await prepareDraft(
      { ...draft, json: { modellingAndValidation: { validation: true } } },
      true,
      async (_, kind) => kind !== root,
    );
    assert.throws(() => check.verify({ target_table: table }), {
      code: 'REVIEW_REVISION_MISMATCH',
    });
    assert.throws(
      () => check.verify({ target_table: table, submitted_revision_checksum: checksum }),
      { code: 'REVIEW_METADATA_INVALID' },
    );
    assert.throws(
      () => check.verify({ json: { data: { table } }, submitted_revision_checksum: checksum }),
      { code: 'REVIEW_METADATA_INVALID' },
    );
    check.verify({ target_table: 'contacts', submitted_revision_checksum: checksum });
  }
});

test('draft preflight requires an active review and a matching submission before dispatch', async (t) => {
  for (const [options, code] of [
    [{ state: 0, checksum }, 'REVIEW_STATE_CONFLICT'],
    [{ reviewMissing: true }, 'REVIEW_STATE_CONFLICT'],
    [{}, 'REVIEW_REVISION_MISMATCH'],
    [{ checksum: 'b'.repeat(64) }, 'REVIEW_REVISION_MISMATCH'],
  ] as const) {
    const f = setup(t, options);
    const response = await invoke(f, ['draft', 'save'], draft);
    assert.equal(response.exitCode, 1);
    assert.equal(JSON.parse(response.stdout).error.code, code);
    assert.equal(JSON.parse(response.stdout).error.category, 'conflict');
    assert.equal(f.calls.length, 0);
    assert.deepEqual(
      readdirSync(f.directory).filter((name) => name.endsWith('.json')),
      ['request.json'],
    );
  }
  for (const guards of [{}, { expectedCommentState: 0 }, { expectedRevisionChecksum: checksum }]) {
    const f = setup(t, { checksum });
    const result = await f.writer('comment', { ...comment, ...guards }, false);
    assert.equal(result.outcome, 'review_draft_saved');
    assert.deepEqual(f.calls[0]?.body, { reviewId, json: comment.json, ...guards });
  }
});

test('draft input and conflict refusals preserve safe messages and are never replayed', async (t) => {
  for (const [httpStatus, code, message, category] of [
    [
      400,
      'INVALID_REVISION_CHECKSUM',
      'Expected revision checksum must contain 64 hexadecimal characters',
      'input',
    ],
    [
      409,
      'REVIEW_COMMENT_ALREADY_SUBMITTED',
      'Submitted reviewer opinion cannot be overwritten via draft capability',
      'conflict',
    ],
    [409, 'REVIEW_REVISION_MISMATCH', 'The submitted review revision has changed', 'conflict'],
  ] as const) {
    for (const reason of [message, message + ' hidden-secret']) {
      const payload = {
        ok: false,
        code,
        message: reason,
        details: 'hidden-secret',
        hint: 'hidden-secret',
      };
      const diagnostic = reviewServiceDiagnostic(payload, httpStatus);
      assert.deepEqual(reviewFailureKind(diagnostic), { code, category });
      const f = setup(t, { httpStatus, checksum, payload });
      const first = await invoke(f, ['draft', 'save'], draft);
      const again = await invoke(f, ['draft', 'save'], draft);
      assert.equal(first.exitCode, 1);
      const value = JSON.parse(first.stdout);
      assert.equal(value.outcome, 'service_rejected');
      assert.equal(value.error.category, category);
      assert.equal(value.error.code, code);
      assert.equal(value.data.receipt.message, reason === message ? message : undefined);
      assert.deepEqual(JSON.parse(again.stdout).error, value.error);
      assert.equal(f.calls.length, 1);
      assert.doesNotMatch(first.stdout + again.stdout + journal(f), /hidden-secret/u);
    }
  }
});

test('only an exact decision route denial directs the operator to Web sign-off, including recovered receipts', async (t) => {
  const denial = { code: '42501', message: route, details: 'hidden-secret' };
  for (const options of [
    { httpStatus: 403, payload: denial },
    { httpStatus: 403, payload: { ...denial, ok: false } },
    {
      httpStatus: 200,
      payload: { ok: false, results: [{ ...denial, reviewId, status: 403, ok: false }] },
    },
    { readResponse: () => Response.json(denial, { status: 403 }) },
  ]) {
    const f = setup(t, options);
    for (let i = 0; i < 2; i++) {
      const response = await invoke(f, ['decide'], decide);
      assert.equal(response.exitCode, 1);
      const value = JSON.parse(response.stdout);
      assert.deepEqual(value.error, {
        code: 'CLIENT_CAPABILITY_MISSING',
        category: 'authorization',
        message: route,
        serviceCode: '42501',
        httpStatus: 403,
      });
      assert.match(value.nextActions[0].description, /final decision sign-off.*TianGong Web UI/u);
      assert.doesNotMatch(response.stdout, /hidden-secret/u);
    }
    if (options.readResponse) assert.equal(f.calls.length, 0);
    else {
      assert.equal(f.calls.length, 1);
      assert.doesNotMatch(journal(f), /hidden-secret/u);
    }
  }
  for (const payload of [
    { ...denial, message: route + ' hidden-secret' },
    { ...denial, data: {} },
    { ...denial, results: [] },
  ]) {
    const f = setup(t, { httpStatus: 403, payload });
    const response = await invoke(f, ['decide'], decide);
    assert.equal(JSON.parse(response.stdout).status, 'unknown');
    assert.doesNotMatch(response.stdout, /hidden-secret|TianGong Web UI/u);
  }
});

test('draft authentication and role denials preserve safe service codes across recovery', async (t) => {
  for (const [httpStatus, serviceCode, message, code, category] of [
    [403, '42501', route, 'CLIENT_CAPABILITY_MISSING', 'authorization'],
    [403, '42501', 'REVIEW_ROLE_REQUIRED', 'ROLE_REQUIRED', 'authorization'],
    [403, '42501', 'AUTH_REQUIRED', 'AUTH_REQUIRED', 'authentication'],
    [401, 'PGRST301', 'JWT expired', 'AUTH_REQUIRED', 'authentication'],
    [401, 'AUTH_REQUIRED', 'Authentication required', 'AUTH_REQUIRED', 'authentication'],
  ] as const) {
    const f = setup(t, {
      httpStatus,
      checksum,
      payload: { ok: false, code: serviceCode, message, hint: 'hidden-secret' },
    });
    const first = await invoke(f, ['draft', 'save'], draft);
    const next = await invoke(f, ['draft', 'save'], draft);
    assert.equal(first.exitCode, 1);
    assert.deepEqual(JSON.parse(first.stdout).error, {
      httpStatus,
      serviceCode,
      code,
      category,
      message,
    });
    assert.deepEqual(JSON.parse(next.stdout).error, JSON.parse(first.stdout).error);
    assert.equal(f.calls.length, 1);
    assert.doesNotMatch(first.stdout + next.stdout + journal(f), /hidden-secret|Web UI/u);
  }
});
