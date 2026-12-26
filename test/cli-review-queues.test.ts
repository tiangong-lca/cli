import assert from 'node:assert/strict';
import test from 'node:test';
import { executeCli } from '../src/cli.js';
import { runReviewCommand } from '../src/commands/review.js';
import type { JsonObject } from '../src/application/dataset-types.js';
import { actor, id, reviewId, env } from './helpers/review-write.js';
import { isSupabaseAuthTokenUrl, makeSupabaseAuthResponse } from './helpers/supabase-auth.js';

const root = {
  id: reviewId,
  state_code: 1,
  target_table: 'processes',
  data_id: id,
  data_version: '01.00.000',
  submitted_revision_checksum: 'a'.repeat(64),
  opinion_scope: 'admin',
};
const reference = {
  reference_review_id: id,
  target_table: 'flows',
  data_id: actor,
  data_version: '01.00.000',
  data_name: { en: 'Chemical' },
  submitted_revision_checksum: null,
  state_code: 1,
  reviewer_count: 2,
  completed_reviewer_count: 1,
  actor_comment_state_code: null,
  actor_comment_modified_at: null,
};
const member = {
  user_id: actor,
  team_id: id,
  role: 'review-member',
  display_name: 'Reviewer',
  pending_count: 2,
  reviewed_count: 3,
  created_at: '2026-01-01',
  modified_at: null,
};
const route = 'OAuth client is not authorized for this API route';
const queueArgs = ['list', '--role', 'reviewer'];
const packageArgs = ['package', '--id', reviewId];

function fixture(...responses: unknown[]) {
  const calls: { rpc: string; body: JsonObject; url: URL }[] = [];
  let lookups = 0;
  async function run(args: string[], authStatus = 200) {
    const response = await executeCli(['review', ...args, '--json'], {
      env,
      dotEnvStatus: { loaded: false, count: 0, path: '/tmp/review.env' },
      fetchImpl: async (url, init) => {
        if (isSupabaseAuthTokenUrl(url)) {
          lookups++;
          return authStatus === 200
            ? makeSupabaseAuthResponse({ userId: actor })
            : Response.json({ message: 'hidden-secret' }, { status: authStatus });
        }
        assert.equal(new Headers(init?.headers).get('content-profile'), 'api');
        assert.equal(init?.method, 'POST');
        const parsed = new URL(url);
        calls.push({
          rpc: parsed.pathname.split('/').at(-1)!,
          body: JSON.parse(String(init?.body)),
          url: parsed,
        });
        const data = responses.shift();
        return data instanceof Response ? data : Response.json(data);
      },
    });
    assert.doesNotMatch(response.stdout, /hidden-secret|alice@example/u);
    return { exit: response.exitCode, value: JSON.parse(response.stdout) };
  }
  return { calls, run, lookups: () => lookups };
}

test('review capabilities is an informational, strictly typed projection', async () => {
  const data = {
    roles: ['review-member'],
    capabilities: { listReviewerQueue: true, submitDecision: false },
  };
  const f = fixture({ ...data, extra: 'hidden-secret' });
  const { exit, value } = await f.run(['capabilities']);
  assert.equal(exit, 0);
  assert.equal(value.outcome, 'review_capabilities_read');
  assert.deepEqual(value.data, data);
  assert.deepEqual(value.completeness, {
    informationalOnly: true,
    serverEnforcedPerOperation: true,
  });
  assert.equal(f.calls[0]?.rpc, 'qry_review_get_capabilities_v1');
  assert.deepEqual(f.calls[0]?.body, {});
  for (const bad of [
    null,
    {},
    [data],
    { ...data, roles: [false] },
    { ...data, capabilities: [] },
    { ...data, capabilities: { deny: 'false' } },
  ]) {
    const response = await fixture(bad).run(['capabilities']);
    assert.equal(response.exit, 1);
    assert.equal(response.value.error.code, 'REVIEW_READ_INVALID_RESPONSE');
  }
});

test('strict queues bind status and page to the corresponding role and preserve legacy exact filters', async () => {
  for (const [role, rpc, queues] of [
    [
      'review-admin',
      'qry_review_get_admin_queue_items_strict_v1',
      ['unassigned', 'in-progress', 'completed'],
    ],
    [
      'reviewer',
      'qry_review_get_member_queue_items_strict_v1',
      ['pending', 'submitted', 'completed'],
    ],
  ] as const) {
    for (const selected of [undefined, ...queues]) {
      const status = selected ?? queues[0];
      const f = fixture([{ id, total_count: 2 }], [{ id: reviewId, total_count: 2 }]);
      const args = [
        'list',
        '--role',
        role,
        '--limit',
        '1',
        ...(selected ? ['--queue', selected] : []),
      ];
      const { exit, value } = await f.run(args);
      assert.equal(exit, 0);
      assert.equal(f.calls[0]?.rpc, rpc);
      assert.deepEqual(f.calls[0]?.body, { p_status: status, p_page: 1, p_page_size: 1 });
      assert.equal(value.context.effectiveInput.role, role);
      assert.equal(value.context.effectiveInput.queue, status);
      assert.equal(value.completeness.total, 2);
      assert.ok(value.nextActions[0].command.includes('--queue ' + status));
      const cursor = value.completeness.nextCursor;
      const other = status === 'completed' ? queues[0] : 'completed';
      assert.equal(
        (
          await f.run([
            'list',
            '--role',
            role,
            '--queue',
            other,
            '--limit',
            '1',
            '--cursor',
            cursor,
          ])
        ).value.error.code,
        'CURSOR_INVALID',
      );
      const next = await f.run([...args, '--cursor', cursor]);
      assert.equal(next.value.completeness.hasMore, false);
      assert.equal(f.calls[1]?.body.p_page, 2);
    }
    const f = fixture([root], [root]);
    await f.run(['list', '--role', role, '--state', '0']);
    const lookup = await f.run(['list', '--role', role, '--target', `process:${id}:01.00.000`]);
    assert.equal(lookup.exit, 0);
    assert.deepEqual(
      f.calls.map((call) => call.rpc),
      ['qry_review_get_items', 'qry_review_get_items'],
    );
    assert.deepEqual(f.calls[0]?.body.p_state_codes, [0]);
    assert.equal(f.calls[1]?.body.p_data_id, id);
  }
});

test('invalid queue, target, workload and package selections fail before identity lookup', async () => {
  const f = fixture();
  for (const args of [
    ['list', '--role', 'review-admin', '--queue', 'pending'],
    [...queueArgs, '--queue', 'in-progress'],
    [...queueArgs, '--queue', 'pending', '--state', '1'],
    [...queueArgs, '--queue', 'pending', '--type', 'process'],
    [...queueArgs, '--queue', 'pending', '--target', 'any'],
    [...queueArgs, '--target', 'bad'],
    [...queueArgs, '--target', 'type:id:version', '--type', 'process'],
    ['list', '--role', 'submitter', '--queue', 'completed'],
    ['list', '--queue', 'pending'],
    ['workload', '--role', 'reviewer'],
    ['workload', '--limit', '0'],
    ['workload', '--limit', '101'],
  ]) {
    const response = await f.run(args);
    assert.equal(response.exit, 2);
    assert.equal(response.value.error.code, 'QUERY_INVALID', args.join(' '));
  }
  for (const args of [
    ['list'],
    ['package'],
    ['package', '--id', 'bad'],
    ['capabilities', '--role', 'reviewer'],
    ['workload', '--cursor', 'bad'],
  ])
    assert.equal((await f.run(args)).exit, 2);
  assert.equal(f.lookups(), 0);
});

test('workload exposes only summary fields and paginates by role', async () => {
  const f = fixture(
    [{ ...member, total_count: 2, email: 'alice@example.test', profile: 'hidden-secret' }],
    [{ ...member, display_name: 'alice@example.test', total_count: 2 }],
    [],
    [],
    [],
  );
  const args = ['workload', '--limit', '1', '--role', 'review-member'];
  const { value, exit } = await f.run(args);
  assert.equal(exit, 0);
  assert.deepEqual(value.data.items, [member]);
  assert.equal(value.completeness.total, 2);
  assert.equal(f.calls[0]?.rpc, 'qry_review_get_member_workload_summary_v1');
  assert.deepEqual(f.calls[0]?.body, { p_page: 1, p_page_size: 1, p_role: 'review-member' });
  const cursor = value.completeness.nextCursor;
  assert.match(value.nextActions[0].command, /workload --role review-member/u);
  const next = await f.run([...args, '--cursor', cursor]);
  assert.equal(next.value.data.items[0].display_name, '-');
  assert.equal(next.value.completeness.nextCursor, null);
  assert.equal(f.calls[1]?.body.p_page, 2);
  const empty = await f.run([...args, '--cursor', cursor]);
  assert.equal(empty.value.completeness.total, null);
  assert.equal(empty.value.completeness.hasMore, null);
  assert.equal((await f.run(['workload'])).value.completeness.total, 0);
  assert.deepEqual(f.calls[3]?.body, { p_page: 1, p_page_size: 20, p_role: null });
  const admin = await f.run(['workload', '--role', 'review-admin']);
  assert.equal(admin.exit, 0);
  assert.deepEqual(admin.value.context.effectiveInput, {
    action: 'workload',
    role: 'review-admin',
    limit: 20,
  });
  assert.equal((await fixture([]).run(queueArgs)).value.completeness.total, 0);
});

test('malformed queue or workload rows cannot establish valid pages', async () => {
  for (const data of [
    {},
    [null],
    [{ id }],
    [{ id, total_count: 0 }],
    [{ id, total_count: '1' }],
    [{ total_count: 1 }],
    [{ id, total_count: 1.5 }],
    [
      { id, total_count: 2 },
      { id, total_count: 3 },
    ],
  ]) {
    assert.equal(
      (await fixture(data).run(queueArgs)).value.error.code,
      'REVIEW_READ_INVALID_RESPONSE',
    );
  }
  for (const data of [
    [{ ...member, total_count: 1, role: 'reviewer' }],
    [{ total_count: 1 }],
    [{ ...member, total_count: 1, pending_count: null }],
    [{ ...member, total_count: 1, reviewed_count: null }],
    [
      { ...member, total_count: 2 },
      { ...member, total_count: 2 },
    ],
  ])
    assert.equal((await fixture(data).run(['workload', '--limit', '1'])).exit, 1);
});

test('queue and workload pagination reject short non-final pages without a continuation', async () => {
  for (const [args, row] of [
    [queueArgs, { id }],
    [['workload'], member],
  ] as const) {
    const query = [...args, '--limit', '2'];
    const first = await fixture([{ ...row, total_count: 3 }]).run(query);
    assert.equal(first.exit, 1);
    assert.equal(first.value.error.code, 'REVIEW_READ_INVALID_RESPONSE');
    assert.equal(first.value.completeness.nextCursor, undefined);
    assert.deepEqual(first.value.data, {});

    const f = fixture(
      [
        { ...row, total_count: 5 },
        { ...row, total_count: 5 },
      ],
      [{ ...row, total_count: 5 }],
    );
    const initial = await f.run(query);
    assert.equal(initial.exit, 0);
    const later = await f.run([...query, '--cursor', initial.value.completeness.nextCursor]);
    assert.equal(f.calls[1]?.body.p_page, 2);
    assert.equal(later.exit, 1);
    assert.equal(later.value.error.code, 'REVIEW_READ_INVALID_RESPONSE');
    assert.equal(later.value.completeness.nextCursor, undefined);

    const last = await fixture([{ ...row, total_count: 1 }]).run(query);
    assert.equal(last.exit, 0);
    assert.equal(last.value.completeness.hasMore, false);
    assert.equal(last.value.completeness.nextCursor, null);
  }
});

test('package binds visible root and reference progress to one authenticated session', async () => {
  const f = fixture([root], [{ ...reference, details: 'hidden-secret' }]);
  const { exit, value } = await f.run(packageArgs);
  assert.equal(exit, 0);
  assert.deepEqual(value.data, { root, references: [reference] });
  assert.equal(value.completeness.snapshot, false);
  assert.equal(f.lookups(), 1);
  assert.deepEqual(
    f.calls.map((call) => call.rpc),
    ['qry_review_get_items', 'qry_root_review_reference_progress_v2'],
  );
  assert.deepEqual(f.calls[0]?.body.p_review_ids, [reviewId]);
  assert.deepEqual(f.calls[1]?.body, { p_root_review_id: reviewId });
  const missing = fixture([]);
  const denied = await missing.run(packageArgs);
  assert.equal(denied.exit, 1);
  assert.equal(denied.value.error.code, 'REVIEW_NOT_FOUND');
  assert.equal(missing.calls.length, 1);
  const page = (records: unknown[], total: number) =>
    Response.json(records, { headers: { 'content-range': `0-0/${total}` } });
  const multi = fixture(
    [root],
    page([reference], 2),
    page([{ ...reference, reference_review_id: actor }], 2),
  );
  assert.equal((await multi.run(packageArgs)).value.data.references.length, 2);
  assert.equal(multi.calls[2]?.url.searchParams.get('offset'), '1');
  for (const bad of [
    {},
    [null],
    [{}],
    [{ reference_review_id: id }],
    page([reference], 0),
    page([], 2),
    Array(100).fill(reference),
  ]) {
    assert.equal(
      (await fixture([root], bad).run(packageArgs)).value.error.code,
      'REVIEW_READ_INVALID_RESPONSE',
    );
  }
});

test('package reference pages retain the first reported total through completion', async () => {
  const counted = (rows: unknown[], total: number) =>
    Response.json(rows, { headers: { 'content-range': `0-0/${total}` } });
  for (const next of [
    Response.json([]),
    Response.json([reference]),
    counted([reference], 2),
    counted([reference], 4),
  ]) {
    const f = fixture([root], counted([reference], 3), next);
    const response = await f.run(packageArgs);
    assert.equal(f.calls.length, 3);
    assert.equal(response.exit, 1);
    assert.equal(response.value.error.code, 'REVIEW_READ_INVALID_RESPONSE');
    assert.deepEqual(response.value.data, {});
  }
  const complete = fixture(
    [root],
    counted([reference], 3),
    counted([reference], 3),
    counted([reference], 3),
  );
  const response = await complete.run(packageArgs);
  assert.equal(response.exit, 0);
  assert.equal(response.value.data.references.length, 3);
  assert.equal(complete.calls[3]?.url.searchParams.get('offset'), '2');
});

test('review read errors preserve exact safe causes and never become empty success', async () => {
  for (const [status, code, message, expected, category] of [
    [403, '42501', 'REVIEW_ROLE_REQUIRED', 'ROLE_REQUIRED', 'authorization'],
    [403, '42501', route, 'CLIENT_CAPABILITY_MISSING', 'authorization'],
    [403, '42501', 'AUTH_REQUIRED', 'AUTH_REQUIRED', 'authentication'],
    [401, 'AUTH_REQUIRED', 'Authentication required', 'AUTH_REQUIRED', 'authentication'],
    [401, 'PGRST301', 'hidden-secret', 'AUTH_REQUIRED', 'authentication'],
    [401, 'PGRST300', 'hidden-secret', 'REVIEW_READ_FAILED', 'authentication'],
    [400, '22023', 'INVALID_REVIEW_QUEUE_STATUS', 'INVALID_REVIEW_QUEUE_STATUS', 'input'],
    [400, '22023', 'INVALID_REVIEW_ROLE_FILTER', 'INVALID_REVIEW_ROLE_FILTER', 'input'],
    [403, '42501', route + ' hidden-secret', 'REVIEW_READ_FAILED', 'service'],
    [500, 'XX000', 'hidden-secret', 'REVIEW_READ_FAILED', 'service'],
  ] as const) {
    for (const args of [queueArgs, ['capabilities'], packageArgs, ['workload']]) {
      const denial = Response.json(
        { code, message, details: 'hidden-secret', hint: 'hidden-secret' },
        { status },
      );
      const f = args === packageArgs ? fixture([root], denial) : fixture(denial);
      const { exit, value } = await f.run(args);
      assert.equal(exit, 1);
      assert.equal(value.error.code, expected);
      assert.equal(value.error.category, category);
      assert.equal(value.error.serviceCode, code);
      assert.equal(value.completeness.total, undefined);
      assert.deepEqual(value.data, {});
    }
  }
  for (const body of [[], { code: 'PGRST202', message: 'hidden-secret' }]) {
    const { exit, value } = await fixture(Response.json(body, { status: 404 })).run(queueArgs);
    assert.equal(exit, 1);
    assert.equal(value.error.httpStatus, 404);
    assert.equal(value.completeness.total, undefined);
  }
  for (const status of [401, 503]) {
    const f = fixture();
    const response = await f.run(['capabilities'], status);
    assert.equal(response.exit, 1);
    assert.equal(
      response.value.error.code,
      status === 401 ? 'AUTH_REQUIRED' : 'AUTH_IDENTITY_REMOTE_REQUEST_FAILED',
    );
    assert.equal(f.calls.length, 0);
  }
});

test('new read routes require their own adapter', async () => {
  for (const args of [['capabilities'], packageArgs, ['workload']]) {
    const response = await runReviewCommand([...args, '--json'], async () => {
      throw new Error('unexpected read');
    });
    assert.equal(JSON.parse(response.stdout).error.code, 'REVIEW_ADAPTER_REQUIRED');
  }
});
