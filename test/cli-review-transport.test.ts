import assert from 'node:assert/strict';
import test from 'node:test';
import { reviewFetch } from '../src/adapters/review-read.js';

const url = 'https://example.supabase.co/rest/v1/rpc/qry_review_get_items';

test('Review transport preserves status text and cloned headers on JSON object 404 errors', async () => {
  const body = '  {"code":"PGRST202","message":"Missing function"}';
  const original = new Response(body, {
    status: 404,
    statusText: 'RPC Not Found',
    headers: { 'content-type': 'application/json', 'x-request-id': 'review-read' },
  });
  const init = { method: 'POST', body: '{}' };
  const wrapped = await reviewFetch(async (input, options) => {
    assert.equal(input, url);
    assert.equal(options, init);
    return original;
  })(url, init);
  assert.ok(wrapped instanceof Response);
  assert.notEqual(wrapped, original);
  assert.notEqual(wrapped.headers, original.headers);
  assert.equal(wrapped.status, 404);
  assert.equal(wrapped.statusText, original.statusText);
  assert.deepEqual([...wrapped.headers], [...original.headers]);
  assert.equal(await wrapped.text(), body);
  wrapped.headers.set('x-request-id', 'different');
  assert.equal(original.headers.get('x-request-id'), 'review-read');
});

test('Review transport normalizes non-object 404 bodies with JSON content type and original status text', async () => {
  for (const body of ['[]', '', '<html>Not Found</html>']) {
    const wrapped = await reviewFetch(
      async () =>
        new Response(body, {
          status: 404,
          statusText: 'Route Not Found',
          headers: { 'content-type': 'text/html' },
        }),
    )(url);
    assert.ok(wrapped instanceof Response);
    assert.equal(wrapped.status, 404);
    assert.equal(wrapped.statusText, 'Route Not Found');
    assert.equal(wrapped.headers.get('content-type'), 'application/json');
    assert.deepEqual(await wrapped.json(), {});
  }
});

test('Review transport supports minimal response ports and leaves other statuses untouched', async () => {
  for (const contentType of ['application/problem+json', null]) {
    const wrapped = await reviewFetch(async () => ({
      ok: false,
      status: 404,
      headers: { get: () => contentType },
      text: async () => '{"code":"PGRST202"}',
    }))(url);
    assert.ok(wrapped instanceof Response);
    assert.equal(wrapped.headers.get('content-type'), contentType ?? 'application/json');
    assert.equal(wrapped.statusText, '');
    assert.deepEqual(await wrapped.json(), { code: 'PGRST202' });
  }
  const response = Response.json({ code: '42501' }, { status: 403 });
  assert.equal(await reviewFetch(async () => response)(url), response);
});
