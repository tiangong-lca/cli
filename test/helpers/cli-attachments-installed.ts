import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import {
  businessActor,
  businessFixture,
  businessIdentity,
  businessEdit,
} from './cli-business-fixtures.js';
import type { BusinessRunner } from './cli-business-installed.js';

type Json = Record<string, unknown>;
export async function assertSourceAttachments({
  directory,
  backend,
  jsonFile,
  invoke,
  binding,
  request,
  get,
}: BusinessRunner) {
  // Attachment transfer is independently observed; only the separate save updates Source.
  const source = businessFixture('source');
  const sourceInfo = ((source.sourceDataSet as Json).sourceInformation as Json)
    .dataSetInformation as Json;
  sourceInfo['common:UUID'] = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
  sourceInfo.referenceToDigitalFile = { '@uri': 'fixture.pdf' };
  const sourceIdentity = businessIdentity('source', source);
  await request('source', 'create', {
    ...sourceIdentity,
    ...binding('attachment-source-create'),
    content: source,
  });
  const bytes = Buffer.from('synthetic-pdf-fixture');
  const attachment = path.join(directory, 'fixture.pdf');
  writeFileSync(attachment, bytes);
  const uploadRequest = {
    content: source,
    bucket: 'external_docs',
    attachments: [
      {
        name: 'fixture.pdf',
        path: attachment,
        size: bytes.length,
        sha256: createHash('sha256').update(bytes).digest('hex'),
      },
    ],
  };
  const uploadOutput = path.join(directory, 'attachment-candidate.json');
  const upload = await invoke([
    'dataset',
    'source',
    'upload-attachments',
    '--input',
    jsonFile(uploadRequest),
    '--output',
    uploadOutput,
  ]);
  assert.equal(upload.outcome, 'attachments_uploaded');
  assert.deepEqual(await get('source', sourceIdentity), source);
  const uploaded = JSON.parse(readFileSync(uploadOutput, 'utf8')).content;
  await request('source', 'save', {
    ...sourceIdentity,
    ...binding('attachment-source-save'),
    content: uploaded,
    expectedContent: source,
  });
  assert.deepEqual(await get('source', sourceIdentity), uploaded);
  const downloaded = await invoke([
    'dataset',
    'source',
    'download-attachments',
    '--id',
    sourceIdentity.id,
    '--version',
    sourceIdentity.version,
    '--output',
    path.join(directory, 'downloaded'),
  ]);
  assert.equal(downloaded.outcome, 'attachments_downloaded');
  const files = (downloaded.data as Json).files as Json[];
  assert.equal(files.length, 1);
  assert.equal(files[0].sha256, uploadRequest.attachments[0].sha256);
  assert.equal(files[0].bytes, bytes.length);
  assert.equal(files[0].content_type, 'application/pdf');
  assert.deepEqual(readFileSync(String(files[0].path)), bytes);
  assert.deepEqual(await get('source', sourceIdentity), uploaded);
  const changedUpload = businessEdit('source', uploaded, 'Saved response intentionally lost');
  const lostSave = {
    ...sourceIdentity,
    ...binding('lost-save'),
    content: changedUpload,
    expectedContent: uploaded,
  };
  backend.loseReplies.add('app_dataset_save_draft');
  assert.equal((await request('source', 'save', lostSave, businessActor, 1)).status, 'unknown');
  const saves = backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft')).length;
  assert.equal((await request('source', 'save', lostSave, businessActor, 1)).status, 'unknown');
  assert.equal(
    backend.calls.filter((c) => c.path.endsWith('/app_dataset_save_draft')).length,
    saves,
  );
  assert.deepEqual(await get('source', sourceIdentity), changedUpload);

  return sourceIdentity;
}
