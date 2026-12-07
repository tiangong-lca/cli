import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { executeCli } from '../src/cli.js';
import { __testInternals, runLcaRelease } from '../src/lib/release/lca-release.js';
import type { FetchLike } from '../src/lib/transport/http.js';
import { CliError } from '../src/shared/errors.js';
import {
  buildSupabaseTestEnv,
  isSupabaseAuthTokenUrl,
  makeSupabaseAuthResponse,
} from './helpers/supabase-auth.js';

const ARTIFACT_ID = '33333333-3333-4333-8333-333333333333';

function sha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex');
}

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

test('release download errors strip signedUrl query/hash credentials in CliError and --json CLI stdout', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-release-redact-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const secretSignedUrl =
    'https://download.example/releases/archive.zip?token=top-secret-token&X-Amz-Signature=deadbeef1234#frag-secret';
  let bodyCancelled = false;

  const fetchImpl: FetchLike = async (input) => {
    const url = String(input);
    if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
    if (url.endsWith('/app_lca_release_commands')) {
      return jsonRes({
        ok: true,
        data: {
          artifactId: ARTIFACT_ID,
          sha256: 'a'.repeat(64),
          byteSize: 16,
          mediaType: 'application/zip',
          signedDownloadUrl: secretSignedUrl,
        },
      });
    }
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new TextEncoder().encode('service unavailable'));
      },
      cancel() {
        bodyCancelled = true;
      },
    });
    return new Response(stream, { status: 503 });
  };

  const cliResult = await executeCli(
    [
      'release',
      'artifact-download',
      '--artifact-id',
      ARTIFACT_ID,
      '--output',
      path.join(dir, 'archive.zip'),
      '--json',
    ],
    {
      env: buildSupabaseTestEnv({
        TIANGONG_LCA_ACCESS_TOKEN: 'release-redact-token',
        TIANGONG_LCA_DISABLE_SESSION_CACHE: 'true',
      }),
      dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
      fetchImpl,
    },
  );

  assert.equal(cliResult.exitCode, 1);
  assert.equal(bodyCancelled, true);
  const combined = `${cliResult.stdout}\n${cliResult.stderr}`;
  assert.match(
    combined,
    /HTTP 503 returned while downloading https:\/\/download\.example\/releases\/archive\.zip/u,
  );
  assert.doesNotMatch(combined, /top-secret-token|X-Amz-Signature|deadbeef1234|frag-secret/u);
});

test('release download validates signed URL protocol/credentials and enforces Content-Length and stream size bounds', async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-release-bounds-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  // 1. Invalid URLs, non-loopback http:, file:, and embedded credentials are rejected before fetch.
  let fetchCalled = false;
  for (const badUrl of [
    'not-a-valid-url',
    'http://download.example/release.zip?token=abc',
    'file:///etc/passwd',
    'https://user:pass@download.example/release.zip',
    'https://user@download.example/release.zip',
  ]) {
    await assert.rejects(
      () =>
        __testInternals.downloadBytes(badUrl, 1000, async () => {
          fetchCalled = true;
          return new Response();
        }),
      (error: unknown) =>
        error instanceof CliError && error.code === 'LCA_RELEASE_DOWNLOAD_URL_INVALID',
    );
  }
  assert.equal(fetchCalled, false);

  // 2. Loopback http: is allowed (and still redacted on failure).
  await assert.rejects(
    () =>
      __testInternals.downloadBytes(
        'http://127.0.0.1:8080/release.zip?token=loopback-secret',
        1000,
        async () => new Response('fail', { status: 429 }),
      ),
    (error: unknown) => {
      assert.ok(error instanceof CliError);
      assert.equal(error.code, 'LCA_RELEASE_DOWNLOAD_FAILED');
      assert.match(error.message, /http:\/\/127\.0\.0\.1:8080\/release\.zip$/u);
      assert.doesNotMatch(error.message, /loopback-secret/u);
      return true;
    },
  );

  // 3. Content-Length exceeding expectedByteSize cancels body immediately without reading.
  let headerBodyCancelled = false;
  let pulledOversized = false;
  await assert.rejects(
    () =>
      __testInternals.downloadBytes(
        'https://download.example/huge.zip',
        1000,
        async () =>
          new Response(
            new ReadableStream<Uint8Array>(
              {
                pull() {
                  pulledOversized = true;
                },
                cancel() {
                  headerBodyCancelled = true;
                },
              },
              { highWaterMark: 0 },
            ),
            { status: 200, headers: { 'content-length': '999999999' } },
          ),
        16,
      ),
    (error: unknown) =>
      error instanceof CliError && error.code === 'LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH',
  );
  assert.equal(headerBodyCancelled, true);
  assert.equal(pulledOversized, false);

  // 4. Streaming body exceeding expectedByteSize (without Content-Length) aborts mid-stream.
  let streamCancelled = false;
  let chunksProduced = 0;
  await assert.rejects(
    () =>
      __testInternals.downloadBytes(
        'https://download.example/stream-overflow.zip',
        1000,
        async () =>
          new Response(
            new ReadableStream<Uint8Array>(
              {
                pull(controller) {
                  chunksProduced += 1;
                  controller.enqueue(new Uint8Array(10));
                },
                cancel() {
                  streamCancelled = true;
                },
              },
              { highWaterMark: 0 },
            ),
            { status: 200 },
          ),
        15,
      ),
    (error: unknown) =>
      error instanceof CliError && error.code === 'LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH',
  );
  assert.equal(streamCancelled, true);
  assert.ok(chunksProduced <= 2);

  // 5. Multi-chunk streaming body within expectedByteSize downloads and verifies cleanly.
  const payload = Buffer.from('chunk-one-and-chunk-two', 'utf8');
  const outPath = path.join(dir, 'streamed.zip');
  const report = await runLcaRelease({
    action: 'artifact-download',
    inputPath: null,
    outputPath: outPath,
    releaseRunId: null,
    packageId: null,
    artifactId: ARTIFACT_ID,
    artifactPath: null,
    env: buildSupabaseTestEnv({
      TIANGONG_LCA_ACCESS_TOKEN: 'release-stream-token',
      TIANGONG_LCA_DISABLE_SESSION_CACHE: 'true',
    }),
    timeoutMs: 1000,
    dryRun: false,
    force: false,
    fetchImpl: async (input) => {
      const url = String(input);
      if (isSupabaseAuthTokenUrl(url)) return makeSupabaseAuthResponse();
      if (url.endsWith('/app_lca_release_commands')) {
        return jsonRes({
          ok: true,
          data: {
            artifactId: ARTIFACT_ID,
            sha256: sha256(payload),
            byteSize: payload.byteLength,
            mediaType: 'application/zip',
            signedDownloadUrl: 'https://download.example/streamed.zip?token=ok',
          },
        });
      }
      return new Response(
        new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(payload.subarray(0, 10));
            controller.enqueue(payload.subarray(10));
            controller.close();
          },
        }),
        { status: 200, headers: { 'content-length': String(payload.byteLength) } },
      );
    },
  });
  assert.equal(report.status, 'completed');
  assert.deepEqual(readFileSync(outPath), payload);
});
