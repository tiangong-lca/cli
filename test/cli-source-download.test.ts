import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createHash } from 'node:crypto';
import {
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
  mkdirSync,
  symlinkSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { executeCli } from '../src/cli.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const id = '22222222-2222-4222-8222-222222222222';
const version = '01.00.000';
const first = '../external_docs/reports/a file.pdf';
const second = '../external_docs/tables/a file.pdf';
const bytes = Buffer.from([0, 255, 64, 42]);
const binary = () =>
  new Response(bytes, {
    headers: { 'content-type': 'application/pdf', 'content-length': String(bytes.length) },
  });
const command = ['dataset', 'source', 'download-attachments'];
function row(refs: unknown) {
  return {
    id,
    version,
    json: {
      sourceDataSet: {
        sourceInformation: {
          dataSetInformation: { 'common:UUID': id, referenceToDigitalFile: refs },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': version },
        },
      },
    },
  };
}
function fixture(t: TestContext) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-source-download-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const output = path.join(dir, 'verified');
  const args = ['--id', id, '--version', version, '--output', output];
  const calls: { url: URL; init: RequestInit }[] = [];
  const run = async (
    rows: unknown = [row({ '@uri': first })],
    download: () => Response = binary,
    options = args,
    env = buildSupabaseTestEnv({ TIANGONG_LCA_AUTH_MODE: 'access-token' }),
  ) => {
    calls.length = 0;
    const io = await executeCli([...command, ...options, '--json'], {
      env,
      dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
      fetchImpl: async (url, init) => {
        if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse({ userId: id });
        const u = new URL(url);
        calls.push({ url: u, init: init! });
        if (u.pathname === '/rest/v1/sources') return Response.json(rows);
        return download();
      },
    });
    assert.equal(io.stderr, '');
    assert.doesNotMatch(io.stdout, /access-token|secret-body|private-error/u);
    return { exit: io.exitCode, ...JSON.parse(io.stdout) };
  };
  return { dir, output, args, calls, run };
}
test('download-attachments reads one exact Source and only its distinct managed objects under the same OAuth session', async (t) => {
  const f = fixture(t);
  const v = await f.run(
    [row([{ '@uri': first }, second, first])],
    binary,
    f.args,
    buildSupabaseTestEnv(),
  );
  assert.equal(v.exit, 0, JSON.stringify(v));
  assert.equal(v.outcome, 'attachments_downloaded');
  assert.deepEqual(
    f.calls.map((c) => c.url.pathname),
    [
      '/rest/v1/sources',
      '/storage/v1/object/external_docs/reports/a%20file.pdf',
      '/storage/v1/object/external_docs/tables/a%20file.pdf',
    ],
  );
  assert.equal(f.calls[0]!.url.searchParams.get('id'), 'eq.' + id);
  assert.equal(f.calls[0]!.url.searchParams.get('version'), 'eq.' + version);
  for (const { url, init } of f.calls) {
    assert.equal(url.origin, 'https://example.supabase.co');
    assert.equal(init.method, 'GET');
    assert.equal(init.redirect, 'error');
    assert.equal(new Headers(init.headers).get('authorization'), 'Bearer access-token');
  }
  assert.equal(v.data.files.length, 2);
  assert.deepEqual(v.data.subject, { type: 'source', id, version });
  assert.equal(v.artifacts.length, 2);
  for (const [index, uri] of [first, second].entries()) {
    const file = v.data.files[index];
    assert.deepEqual(file, {
      path: path.join(f.output, '000' + (index + 1) + '.pdf'),
      source_uri: uri,
      bytes: bytes.length,
      content_type: 'application/pdf',
      sha256: createHash('sha256').update(bytes).digest('hex'),
    });
    assert.deepEqual(readFileSync(file.path), bytes);
  }
  assert.deepEqual(readdirSync(f.dir), ['verified']);
});
test('refuses invalid selectors and unsupported flags before any transport', async (t) => {
  const f = fixture(t);
  for (const args of [
    [],
    ['--id', 'bad', ...f.args.slice(2)],
    ['--id', id, '--version', 'latest', ...f.args.slice(4)],
    f.args.slice(0, 4),
    [...f.args, '--force'],
    [...f.args, '--bucket', 'other'],
  ]) {
    assert.equal((await f.run([], binary, args)).exit, 2);
    assert.equal(f.calls.length, 0);
  }
  assert.deepEqual(readdirSync(f.dir), []);
});
test('invisible or mismatched Source and mixed invalid references stop before Storage', async (t) => {
  const f = fixture(t);
  for (const refs of [
    null,
    [],
    {},
    123,
    '',
    '../external_docs/',
    'https://example.test/x.pdf',
    '../../outside',
    '../sys-files/a',
    '../external_docs/../other',
    '../external_docs/./a',
    '../external_docs//a',
    '../external_docs/%2e%2e/x',
    '../external_docs/dir\\file',
    '../external_docs/a?token=x',
    '../external_docs/a#b',
    '../external_docs/a\nfile',
    '../external_docs/C:/x',
  ]) {
    const v = await f.run([row(Array.isArray(refs) ? refs : [first, refs])]);
    assert.equal(v.exit, 1, JSON.stringify(refs));
    assert.equal(f.calls.length, 1);
  }
  const wrongId = row(first);
  wrongId.json.sourceDataSet.sourceInformation.dataSetInformation['common:UUID'] =
    'aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa';
  const wrongVersion = row(first);
  wrongVersion.json.sourceDataSet.administrativeInformation.publicationAndOwnership[
    'common:dataSetVersion'
  ] = '02.00.000';
  for (const rows of [
    [wrongId],
    [wrongVersion],
    [],
    [{ ...row(first), id: 'different' }],
    [{ ...row(first), version: '02.00.000' }],
    [row(undefined)],
  ]) {
    assert.equal((await f.run(rows)).exit, 1);
    assert.equal(f.calls.length, 1);
  }
  assert.deepEqual(readdirSync(f.dir), []);
});
test('any failed read removes the entire staged batch without returning partial artifacts', async (t) => {
  const f = fixture(t);
  for (const fail of [
    ...[401, 403, 404, 500, 302, 206].map(
      (status) => () =>
        new Response('secret-body', {
          status,
          headers: { location: 'https://example.test/untrusted' },
        }),
    ),
    () => new Response('partial', { headers: { 'content-range': 'bytes 0-6/12' } }),
    () => new Response('x', { headers: { 'content-type': 'invalid' } }),
    () => new Response(null),
    () => new Response(new Uint8Array()),
    () => new Response('', { headers: { 'content-type': 'text/plain' } }),
    () => new Response('truncated', { headers: { 'content-length': '30' } }),
    () =>
      new Response(
        new ReadableStream({
          start(c) {
            c.error(new Error('private-error'));
          },
        }),
        { headers: { 'content-type': 'application/pdf' } },
      ),
    () => {
      throw new Error('private-error');
    },
  ]) {
    let count = 0;
    const v = await f.run([row([first, second])], () => (++count === 1 ? binary() : fail()));
    assert.equal(v.exit, 1, JSON.stringify(v));
    assert.equal(count, 2);
    assert.deepEqual(v.artifacts, []);
    assert.deepEqual(readdirSync(f.dir), []);
  }
});
test('preexisting and concurrently created destinations remain untouched', async (t) => {
  const f = fixture(t);
  writeFileSync(f.output, 'keep');
  assert.equal((await f.run()).error.category, 'conflict');
  assert.equal(readFileSync(f.output, 'utf8'), 'keep');
  rmSync(f.output);
  if (process.platform !== 'win32') {
    symlinkSync('absent', f.output);
    assert.equal((await f.run()).error.category, 'conflict');
    rmSync(f.output);
  }
  const v = await f.run([row(first)], () => {
    mkdirSync(f.output);
    return binary();
  });
  assert.equal(v.error.category, 'conflict');
  assert.deepEqual(readdirSync(f.output), []);
  assert.deepEqual(readdirSync(f.dir), ['verified']);
});

test('keeps unknown file types inert and accepts complete chunked responses', async (t) => {
  const f = fixture(t);
  const v = await f.run(
    [row({ '@uri': '../external_docs/文档/CON.exe' })],
    () =>
      new Response(bytes, {
        headers: { 'content-type': 'application/octet-stream; charset=binary' },
      }),
  );
  assert.equal(v.exit, 0);
  assert.equal(v.data.files[0].path, path.join(f.output, '0001.bin'));
  assert.equal(v.data.files[0].content_type, 'application/octet-stream');
  assert.deepEqual(readFileSync(v.data.files[0].path), bytes);
});
