import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { forEachDatasetRowInput, readDatasetRowsInput } from '../src/lib/dataset/local.js';

test('forEachDatasetRowInput streams JSONL across 64 KiB UTF-8 boundaries, blanks, CRLF, and EOF', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-jsonl-stream-'));
  try {
    const file = path.join(dir, 'rows.jsonl');
    const pad = 'a'.repeat(65_515);
    const payload =
      `\r\n${JSON.stringify({ id: 'first', text: `${pad}电力` })}\r\n\r\n` +
      '   \n' +
      JSON.stringify({ id: 'second', label: '结尾无换行' });
    writeFileSync(file, payload, 'utf8');

    const streamed: Array<{ id: unknown; index: number }> = [];
    const count = forEachDatasetRowInput(file, (row, index) => {
      streamed.push({ id: row.id, index });
    });
    assert.equal(count, 2);
    assert.deepEqual(streamed, [
      { id: 'first', index: 0 },
      { id: 'second', index: 1 },
    ]);

    const rows = readDatasetRowsInput(file);
    assert.equal(rows.length, 2);
    assert.equal(rows[0]!.text, `${pad}电力`);
    assert.equal(rows[1]!.label, '结尾无换行');

    const trailingNewlineFile = path.join(dir, 'trailing.jsonl');
    writeFileSync(trailingNewlineFile, `${JSON.stringify({ id: 'only' })}\n`, 'utf8');
    assert.equal(readDatasetRowsInput(trailingNewlineFile).length, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('forEachDatasetRowInput preserves exact JSONL error codes and line numbers', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-jsonl-err-'));
  try {
    const invalidJson = path.join(dir, 'bad.jsonl');
    writeFileSync(invalidJson, '{"id":"ok"}\n\n{not-json}\n', 'utf8');
    assert.throws(
      () => forEachDatasetRowInput(invalidJson, () => {}),
      (error: unknown) =>
        error instanceof Error &&
        'code' in error &&
        error.code === 'INPUT_INVALID_JSONL' &&
        error.message.includes('line 2'),
    );

    const nonObject = path.join(dir, 'scalar.jsonl');
    writeFileSync(nonObject, '{"id":"ok"}\n[1,2,3]\n', 'utf8');
    assert.throws(
      () => forEachDatasetRowInput(nonObject, () => {}),
      (error: unknown) =>
        error instanceof Error &&
        'code' in error &&
        error.code === 'INPUT_INVALID_JSONL_ROW' &&
        error.message.includes('line 2'),
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
