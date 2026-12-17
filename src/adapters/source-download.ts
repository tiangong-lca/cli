import { createHash } from 'node:crypto';
import { createReadStream, statSync, lstatSync, mkdtempSync, renameSync, rmSync } from 'node:fs';
import path from 'node:path';
import { writeFile } from 'node:fs/promises';
import {
  sourceAttachmentKeys,
  type DownloadSourceAttachments,
  type SourceAttachment,
} from '../application/source-download.js';
import { datasetIdentity } from '../lib/dataset/local.js';
import { resolveSupabaseUserSession } from '../lib/auth/supabase-session.js';
import type { FetchLike, ResponseLike } from '../lib/transport/http.js';
import {
  buildSupabaseAuthHeaders,
  createSupabaseDataClient,
  requireSupabaseRestRuntime,
} from '../lib/transport/supabase-client.js';
import { CommandInputError } from '../shared/command-result.js';
import { datasetPageReader } from './dataset-read.js';

function requireUnused(directory: string) {
  if (lstatSync(directory, { throwIfNoEntry: false }))
    throw new CommandInputError(
      'OUTPUT_EXISTS',
      'Choose a new output directory. Existing paths cannot be replaced.',
      'conflict',
    );
}

async function saveAttachment(response: ResponseLike, file: string) {
  const content_type = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase();
  const length = response.headers.get('content-length');
  if (
    response.status !== 200 ||
    !response.body ||
    !content_type ||
    !/^[\w.+-]+\/[\w.+-]+$/u.test(content_type) ||
    response.headers.get('content-range')
  ) {
    await response.body?.cancel();
    throw new CommandInputError(
      'SOURCE_ATTACHMENT_UNAVAILABLE',
      'An attachment is missing, inaccessible or incomplete.',
      'precondition',
    );
  }
  // Await the exclusive file's close even on stream failure before removing the staging tree.
  await writeFile(file, response.body, { flag: 'wx', mode: 0o600 });
  const bytes = statSync(file).size;
  if (!bytes || (length !== null && Number(length) !== bytes))
    throw new CommandInputError(
      'SOURCE_ATTACHMENT_INCOMPLETE',
      'Attachment is empty or does not match its advertised length.',
      'precondition',
    );
  const digest = createHash('sha256');
  for await (const chunk of createReadStream(file)) digest.update(chunk);
  return { bytes, sha256: digest.digest('hex'), content_type };
}

export function sourceDownloader(
  env: NodeJS.ProcessEnv,
  fetchImpl: FetchLike,
): DownloadSourceAttachments {
  return async ({ id, version, output }) => {
    const destination = path.resolve(output);
    requireUnused(destination);
    const runtime = requireSupabaseRestRuntime(env);
    const fetchDirect: FetchLike = (url, init) => fetchImpl(url, { ...init, redirect: 'error' });
    // Pin one user session for both reads, even if the on-disk session changes mid-batch.
    const session = await resolveSupabaseUserSession({ runtime, fetchImpl: fetchDirect });
    const read = datasetPageReader(() =>
      createSupabaseDataClient(
        {
          apiBaseUrl: runtime.apiBaseUrl,
          publishableKey: runtime.publishableKey,
          getAccessToken: async () => session.accessToken,
        },
        fetchDirect,
        10_000,
      ),
    );
    const page = await read('source', { id, version, limit: 1, offset: 0 });
    const row = page.records[0];
    if (!row)
      throw new CommandInputError(
        'DATASET_NOT_FOUND',
        'Source version is missing or not visible.',
        'not_found_or_not_visible',
      );
    const identity = datasetIdentity({}, row.content, 'source');
    if (
      (identity.id && identity.id.toLowerCase() !== id) ||
      (identity.version && identity.version !== version)
    )
      throw new CommandInputError(
        'SOURCE_IDENTITY_MISMATCH',
        'Source content conflicts with the requested version.',
        'precondition',
      );
    const keys = sourceAttachmentKeys(row.content);
    const headers = {
      ...buildSupabaseAuthHeaders(runtime.publishableKey, session.accessToken),
      Accept: '*/*',
      'Accept-Encoding': 'identity',
    };
    const files: SourceAttachment[] = [];
    const staging = mkdtempSync(path.join(path.dirname(destination), '.source-download-'));
    try {
      for (const [source_uri, key] of keys) {
        // Never use remote paths as local filenames. Keep only common document suffixes.
        const ext = path.extname(key).toLowerCase();
        const suffix = /^\.(?:pdf|docx?|xlsx?|csv|txt|png|jpe?g|zip|json|xml)$/u.test(ext)
          ? ext
          : '.bin';
        const name = String(files.length + 1).padStart(4, '0') + suffix;
        const response = await fetchDirect(
          session.projectBaseUrl + '/storage/v1/object/external_docs/' + key,
          { method: 'GET', headers, signal: AbortSignal.timeout(60_000) },
        );
        const metadata = await saveAttachment(response, path.join(staging, name));
        files.push({ source_uri, path: path.join(destination, name), ...metadata });
      }
      requireUnused(destination);
      renameSync(staging, destination);
      return { environment: page.environment, files };
    } catch (error) {
      rmSync(staging, { recursive: true, force: true });
      throw error;
    }
  };
}
