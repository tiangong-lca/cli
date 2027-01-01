import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const tsBin = path.join(root, 'bin', 'tiangong-lca.js');
const rustExe = process.platform === 'win32' ? 'tiangong-lca.exe' : 'tiangong-lca';
const rustBin = existsSync(path.join(root, 'target', 'release', rustExe))
  ? path.join(root, 'target', 'release', rustExe)
  : path.join(root, 'target', 'debug', rustExe);

const parityTest = process.env.TIANGONG_LCA_COVERAGE === '1' ? test.skip : test;

function runProcess(executable, args, cwd, env = {}) {
  const result = spawnSync(executable, args, {
    cwd,
    encoding: 'utf8',
    shell: false,
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      USERPROFILE: process.env.USERPROFILE,
      SYSTEMROOT: process.env.SYSTEMROOT,
      ...env,
    },
  });
  assert.equal(result.error, undefined, `${executable} failed to spawn: ${String(result.error)}`);
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
  };
}

function assertParity(args, cwd, env = {}) {
  const tsResult = runProcess(process.execPath, [tsBin, ...args], cwd, env);
  const rustResult = runProcess(rustBin, args, cwd, env);
  assert.equal(rustResult.status, tsResult.status, `exitCode mismatch for ${args.join(' ')}`);
  assert.equal(rustResult.stdout, tsResult.stdout, `stdout mismatch for ${args.join(' ')}`);
  assert.equal(rustResult.stderr, tsResult.stderr, `stderr mismatch for ${args.join(' ')}`);
}

parityTest('Rust CLI binary matches TS CLI byte-for-byte on version, help, and help --json', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-'));
  try {
    for (const args of [
      ['--version'],
      ['-v'],
      ['--offline', '--version'],
      ['--help'],
      ['-h'],
      ['help'],
      [],
      ['--help', '--json'],
      ['help', '--json'],
      ['--json', '--help'],
      ['--offline', '--help', '--json'],
    ]) {
      assertParity(args, dir);
    }

    writeFileSync(dir + '/.env', 'EXAMPLE_KEY=hello\n# comment\nQUOTED="world"\n', 'utf8');
    assertParity(['--help'], dir);
    assertParity(['--help', '--json'], dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

parityTest(
  'Rust CLI binary matches TS CLI on root options, retired commands, and suggestions',
  () => {
    assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
    const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-err-'));
    try {
      for (const args of [
        ['--bogus'],
        ['--bogus', '--json'],
        ['search'],
        ['search', '--json'],
        ['flow', '--json'],
        ['process'],
        ['qa', '--json'],
        ['publish'],
        ['dataset', 'validate'],
        ['dataset', 'save-draft', '--json'],
        ['datset', '--json'],
        ['stud', '--json'],
        ['zzzzz'],
        ['dataset', 'maintenanc', '--json'],
        ['dataset', 'proces', '--json'],
      ]) {
        assertParity(args, dir);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

parityTest('Rust CLI fails explicitly on unimplemented commands without forwarding to Node', () => {
  assert.ok(existsSync(rustBin), `Missing compiled Rust binary at ${rustBin}`);
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-rust-parity-unimpl-'));
  try {
    const res = runProcess(rustBin, ['library', 'search', '--json'], dir, { PATH: '' });
    assert.equal(res.status, 2);
    const body = JSON.parse(res.stderr);
    assert.equal(body.error.code, 'RUST_COMMAND_NOT_IMPLEMENTED');
    assert.equal(res.stdout, res.stderr);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
