import assert from 'node:assert/strict';
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';
import { createRequire, syncBuiltinESMExports } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  StateLockTimeoutError,
  isProcessAlive,
  lockPathForState,
  readStateLockMetadata,
  withStateFileLock,
} from '../src/lib/locks/state-lock.js';
import { loadDistModule } from './helpers/load-dist-module.js';

const require = createRequire(import.meta.url);
const mutableFs = require('node:fs') as {
  -readonly [K in keyof typeof import('node:fs')]: (typeof import('node:fs'))[K];
};
const NODE_MAX_TIMER_DELAY_MS = 2_147_483_647;

function createErrnoError(code: string, message: string): NodeJS.ErrnoException {
  const error = new Error(message) as NodeJS.ErrnoException;
  error.code = code;
  return error;
}

test('lockPathForState and readStateLockMetadata handle missing, empty, invalid, primitive, and valid lock files', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-metadata-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);

  try {
    assert.equal(lockPath, `${statePath}.lock`);
    assert.equal(readStateLockMetadata(lockPath), null);

    writeFileSync(lockPath, '\n', 'utf8');
    assert.equal(readStateLockMetadata(lockPath), null);

    writeFileSync(lockPath, 'not-json', 'utf8');
    assert.deepEqual(readStateLockMetadata(lockPath), { raw: 'not-json' });

    writeFileSync(lockPath, '"primitive"', 'utf8');
    assert.equal(readStateLockMetadata(lockPath), null);

    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: process.pid, reason: 'demo', ownerHost: 'host', updatedAt: 'now' })}\n`,
      'utf8',
    );
    assert.deepEqual(readStateLockMetadata(lockPath), {
      ownerPid: process.pid,
      reason: 'demo',
      ownerHost: 'host',
      updatedAt: 'now',
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('readStateLockMetadata treats a concurrently removed lock as absent and rethrows other read failures', () => {
  const originalReadFileSync = mutableFs.readFileSync;
  let readErrorCode = 'ENOENT';
  mutableFs.readFileSync = (() => {
    throw createErrnoError(readErrorCode, 'synthetic lock metadata read race');
  }) as typeof mutableFs.readFileSync;
  syncBuiltinESMExports();

  try {
    assert.equal(readStateLockMetadata('/synthetic/session.json.lock'), null);
    readErrorCode = 'EACCES';
    assert.throws(
      () => readStateLockMetadata('/synthetic/session.json.lock'),
      (error: unknown) => {
        assert.equal((error as NodeJS.ErrnoException).code, 'EACCES');
        return true;
      },
    );
  } finally {
    mutableFs.readFileSync = originalReadFileSync;
    syncBuiltinESMExports();
  }
});

test('isProcessAlive distinguishes current, missing, and invalid processes', () => {
  assert.equal(isProcessAlive(process.pid), true);
  assert.equal(isProcessAlive(999_999_999), false);
  assert.equal(isProcessAlive(Number.NaN), true);
});

test('withStateFileLock acquires, writes metadata, supports reentrancy, and releases the lock file', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-basic-'));
  const statePath = path.join(dir, 'cache', 'state.json');
  const observations: string[] = [];

  try {
    const result = await withStateFileLock(
      statePath,
      {
        reason: 'outer',
        host: 'unit-host',
        pid: 12345,
        now: new Date('2026-03-28T09:00:00.000Z'),
      },
      async () => {
        const lockPath = lockPathForState(statePath);
        observations.push(readFileSync(lockPath, 'utf8'));

        return withStateFileLock(
          statePath,
          {
            reason: 'inner',
          },
          () => {
            observations.push('inner');
            return 'locked';
          },
        );
      },
    );

    assert.equal(result, 'locked');
    assert.equal(observations[1], 'inner');
    assert.match(observations[0], /"ownerPid": 12345/u);
    assert.equal(readStateLockMetadata(lockPathForState(statePath)), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock removes stale lock files before acquiring', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-stale-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);

  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: 'old-host', reason: 'stale', updatedAt: 'old' })}\n`,
    'utf8',
  );

  try {
    const result = await withStateFileLock(
      statePath,
      {
        reason: 'fresh',
        timeoutMs: 50,
        pollMs: 10,
      },
      () => 'recovered',
    );

    assert.equal(result, 'recovered');
    assert.equal(readStateLockMetadata(lockPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock waits for a live owner, clamps pollMs, and retries acquisition', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-retry-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const sleepCalls: number[] = [];

  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: process.pid, ownerHost: 'live-host', reason: 'busy', updatedAt: 'now' })}\n`,
    'utf8',
  );

  try {
    const result = await withStateFileLock(
      statePath,
      {
        reason: 'retry',
        timeoutMs: 100,
        pollMs: 1,
        sleep: async (ms) => {
          sleepCalls.push(ms);
          unlinkSync(lockPath);
        },
      },
      () => 'acquired',
    );

    assert.equal(result, 'acquired');
    assert.deepEqual(sleepCalls, [10]);
    assert.equal(readStateLockMetadata(lockPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock rejects timer delays above the Node maximum before acquisition', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-timer-limit-'));
  const statePath = path.join(dir, 'state.json');
  let taskCalls = 0;
  let sleepCalls = 0;
  try {
    for (const timing of [
      { timeoutMs: NODE_MAX_TIMER_DELAY_MS + 1 },
      { pollMs: NODE_MAX_TIMER_DELAY_MS + 1 },
    ]) {
      await assert.rejects(
        withStateFileLock(
          statePath,
          {
            reason: 'timer-limit',
            ...timing,
            sleep: async () => {
              sleepCalls += 1;
            },
          },
          () => {
            taskCalls += 1;
            return 'never';
          },
        ),
        /maximum supported timer delay/iu,
      );
    }
    assert.equal(taskCalls, 0);
    assert.equal(sleepCalls, 0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock rejects non-finite and fractional timer values before acquisition', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-invalid-timer-'));
  const statePath = path.join(dir, 'state.json');
  let taskCalls = 0;
  try {
    for (const timing of [
      { timeoutMs: Number.NaN },
      { timeoutMs: 1.5 },
      { pollMs: Number.NaN },
      { pollMs: 1.5 },
    ]) {
      await assert.rejects(
        withStateFileLock(
          statePath,
          {
            reason: 'invalid-timer',
            ...timing,
          },
          () => {
            taskCalls += 1;
            return 'never';
          },
        ),
        /finite safe integer/iu,
      );
    }
    assert.equal(taskCalls, 0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock uses the default sleep path when retrying a live lock', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-default-sleep-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);

  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: process.pid, ownerHost: 'live-host', reason: 'busy', updatedAt: 'now' })}\n`,
    'utf8',
  );

  const releaseTimer = setTimeout(() => {
    unlinkSync(lockPath);
  }, 5);

  try {
    const result = await withStateFileLock(
      statePath,
      {
        reason: 'default-sleep',
        timeoutMs: 100,
        pollMs: 10,
      },
      () => 'acquired-with-default-sleep',
    );

    assert.equal(result, 'acquired-with-default-sleep');
    assert.equal(readStateLockMetadata(lockPath), null);
  } finally {
    clearTimeout(releaseTimer);
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock throws StateLockTimeoutError when another live owner keeps the lock', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-timeout-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const fd = openSync(lockPath, 'w');

  writeFileSync(
    fd,
    `${JSON.stringify({ ownerPid: process.pid, ownerHost: 'live-host', reason: 'busy', updatedAt: 'now' })}\n`,
    'utf8',
  );

  try {
    await assert.rejects(
      () =>
        withStateFileLock(
          statePath,
          {
            reason: 'contender',
            timeoutMs: 0,
          },
          () => 'never',
        ),
      (error: unknown) => {
        assert.equal(error instanceof StateLockTimeoutError, true);
        assert.match(String(error), /Timed out after \d+ms acquiring state lock/u);
        return true;
      },
    );
  } finally {
    closeSync(fd);
    unlinkSync(lockPath);
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock times out after waiting when a live owner never releases the lock', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-timeout-after-wait-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const originalDateNow = Date.now;

  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: process.pid, ownerHost: 'live-host', reason: 'busy', updatedAt: 'now' })}\n`,
    'utf8',
  );

  Date.now = () => 1_020;
  let firstNow = true;
  Date.now = () => {
    if (firstNow) {
      firstNow = false;
      return 1_000;
    }

    return 1_020;
  };

  try {
    await assert.rejects(
      () =>
        withStateFileLock(
          statePath,
          {
            reason: 'contender',
            timeoutMs: 10,
            pollMs: 1,
            sleep: async () => {
              throw new Error('sleep should not run when timeout is already reached');
            },
          },
          () => 'never',
        ),
      (error: unknown) => {
        assert.equal(error instanceof StateLockTimeoutError, true);
        assert.match(String(error), /Timed out after 20ms acquiring state lock/u);
        return true;
      },
    );
  } finally {
    Date.now = originalDateNow;
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock rethrows stale lock cleanup failures', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-stale-error-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const originalUnlinkSync = mutableFs.unlinkSync;

  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: 'old-host', reason: 'stale', updatedAt: 'old' })}\n`,
    'utf8',
  );

  mutableFs.unlinkSync = ((filePath: Parameters<typeof mutableFs.unlinkSync>[0]) => {
    if (String(filePath) === lockPath) {
      throw createErrnoError('EACCES', 'permission denied while removing stale lock');
    }

    return originalUnlinkSync(filePath);
  }) as typeof mutableFs.unlinkSync;
  syncBuiltinESMExports();

  try {
    await assert.rejects(
      () =>
        withStateFileLock(
          statePath,
          {
            reason: 'fresh',
            timeoutMs: 50,
            pollMs: 10,
          },
          () => 'never',
        ),
      (error: unknown) => {
        assert.equal((error as NodeJS.ErrnoException).code, 'EACCES');
        return true;
      },
    );
  } finally {
    mutableFs.unlinkSync = originalUnlinkSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock logs lock cleanup errors after task completion', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-cleanup-error-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const stderrMessages: string[] = [];
  const originalWrite = process.stderr.write;

  process.stderr.write = ((chunk: unknown) => {
    stderrMessages.push(String(chunk));
    return true;
  }) as typeof process.stderr.write;

  try {
    const result = await withStateFileLock(
      statePath,
      {
        reason: 'cleanup-error',
      },
      () => {
        unlinkSync(lockPath);
        mkdirSync(lockPath);
        return 'done';
      },
    );

    assert.equal(result, 'done');
    assert.deepEqual(stderrMessages, [`Failed to remove state lock file: ${lockPath}\n`]);
  } finally {
    process.stderr.write = originalWrite;
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock rethrows unexpected acquisition errors', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-open-error-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const originalOpenSync = mutableFs.openSync;
  mutableFs.openSync = ((
    filePath: Parameters<typeof mutableFs.openSync>[0],
    flags: Parameters<typeof mutableFs.openSync>[1],
    mode?: Parameters<typeof mutableFs.openSync>[2],
  ) => {
    if (String(filePath) === lockPath) {
      throw createErrnoError('EIO', 'synthetic open failure');
    }

    return originalOpenSync(filePath, flags, mode);
  }) as typeof mutableFs.openSync;
  syncBuiltinESMExports();

  try {
    await assert.rejects(
      () =>
        withStateFileLock(
          statePath,
          {
            reason: 'open-error',
            timeoutMs: 10,
          },
          () => 'never',
        ),
      (error: unknown) => {
        assert.equal((error as NodeJS.ErrnoException).code, 'EIO');
        return true;
      },
    );
  } finally {
    mutableFs.openSync = originalOpenSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock serializes same-process concurrent siblings and honors sibling timeouts', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-siblings-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const events: string[] = [];
  let releaseFirst!: () => void;
  let firstStarted!: () => void;
  const firstEntered = new Promise<void>((resolve) => {
    firstStarted = resolve;
  });

  try {
    const first = withStateFileLock(statePath, { reason: 'sibling-1' }, async () => {
      events.push('first:start');
      firstStarted();
      await new Promise<void>((resolve) => {
        releaseFirst = resolve;
      });
      events.push('first:end');
      return 'one';
    });
    await firstEntered;

    // Sibling with timeoutMs=0 fails immediately without entering or removing the lock.
    await assert.rejects(
      () =>
        withStateFileLock(statePath, { reason: 'sibling-zero', timeoutMs: 0 }, () => {
          events.push('zero:should-not-run');
        }),
      StateLockTimeoutError,
    );
    // Sibling with short timeout fails after waiting while first still holds lock.
    await assert.rejects(
      () =>
        withStateFileLock(statePath, { reason: 'sibling-timed', timeoutMs: 15 }, () => {
          events.push('timed:should-not-run');
        }),
      StateLockTimeoutError,
    );

    const second = withStateFileLock(statePath, { reason: 'sibling-2', timeoutMs: 2_000 }, () => {
      events.push('second:run');
      assert.ok(readStateLockMetadata(lockPath));
      return 'two';
    });

    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(events, ['first:start']);
    releaseFirst();

    assert.deepEqual(await Promise.all([first, second]), ['one', 'two']);
    assert.deepEqual(events, ['first:start', 'first:end', 'second:run']);
    assert.equal(readStateLockMetadata(lockPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock retains lock for detached nested scope and rejects stale async reentry', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-nested-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  let releaseInner!: () => void;
  let innerEntered!: () => void;
  const innerStarted = new Promise<void>((resolve) => {
    innerEntered = resolve;
  });
  let detachedInner!: Promise<void>;
  let outerSettled = false;

  try {
    const outer = withStateFileLock(statePath, { reason: 'detached-outer' }, async () => {
      detachedInner = withStateFileLock(statePath, { reason: 'detached-inner' }, async () => {
        innerEntered();
        await new Promise<void>((resolve) => {
          releaseInner = resolve;
        });
      });
      await innerStarted;
    });
    void outer.then(() => {
      outerSettled = true;
    });
    await innerStarted;
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(outerSettled, false);
    assert.ok(readStateLockMetadata(lockPath));

    releaseInner();
    await detachedInner;
    await outer;
    assert.equal(readStateLockMetadata(lockPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock cleans up empty lock file on metadata write failure', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-write-fail-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const originalWriteFileSync = mutableFs.writeFileSync;

  mutableFs.writeFileSync = ((...args: Parameters<typeof mutableFs.writeFileSync>) => {
    if (typeof args[0] === 'number') {
      throw createErrnoError('ENOSPC', 'no space left on device');
    }
    return originalWriteFileSync(...args);
  }) as typeof mutableFs.writeFileSync;
  syncBuiltinESMExports();

  try {
    await assert.rejects(
      () => withStateFileLock(statePath, { reason: 'write-fail' }, () => 'never'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'ENOSPC',
    );
    assert.equal(existsSync(lockPath), false);
    assert.equal(readStateLockMetadata(lockPath), null);
    mutableFs.writeFileSync = originalWriteFileSync;
    syncBuiltinESMExports();
    assert.equal(
      await withStateFileLock(statePath, { reason: 'reacquire-after-enospc' }, () => 'ok'),
      'ok',
    );
  } finally {
    mutableFs.writeFileSync = originalWriteFileSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock never deletes a replacement live lock on release or stale-reclaim race', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-race-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const reclaimPath = `${lockPath}.reclaim`;

  try {
    // 1. Release verification: if another live regular file replaced lockPath, do NOT delete it.
    await withStateFileLock(statePath, { reason: 'original-owner' }, () => {
      unlinkSync(lockPath);
      writeFileSync(
        lockPath,
        `${JSON.stringify({ ownerPid: process.pid, ownerHost: os.hostname(), reason: 'replacement-live', updatedAt: 'now' })}\n`,
        'utf8',
      );
    });
    assert.equal(readStateLockMetadata(lockPath)?.reason, 'replacement-live');
    unlinkSync(lockPath);

    // 2. Release handles ENOENT silently when lock was already unlinked.
    await withStateFileLock(statePath, { reason: 'already-unlinked' }, () => {
      unlinkSync(lockPath);
    });
    assert.equal(readStateLockMetadata(lockPath), null);

    // 3. Stale-reclaim race: another process replaces stale lock with a live lock right as reclaim opens.
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    const originalOpenSync = mutableFs.openSync;
    let racedOnce = false;
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      if (String(filePath) === reclaimPath && !racedOnce) {
        racedOnce = true;
        unlinkSync(lockPath);
        writeFileSync(
          lockPath,
          `${JSON.stringify({ ownerPid: process.pid, ownerHost: os.hostname(), reason: 'winner-live', updatedAt: 'new' })}\n`,
          'utf8',
        );
      }
      return originalOpenSync(filePath, flags, mode);
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () =>
          withStateFileLock(statePath, { reason: 'loser', timeoutMs: 0 }, () => 'should-not-run'),
        StateLockTimeoutError,
      );
      assert.equal(readStateLockMetadata(lockPath)?.reason, 'winner-live');
    } finally {
      mutableFs.openSync = originalOpenSync;
      syncBuiltinESMExports();
    }
    unlinkSync(lockPath);

    // 4. Stale-reclaim race where lockPath is overwritten in-place with live metadata (same inode).
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    let overwroteInPlace = false;
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      if (String(filePath) === reclaimPath && !overwroteInPlace) {
        overwroteInPlace = true;
        writeFileSync(
          lockPath,
          `${JSON.stringify({ ownerPid: process.pid, ownerHost: os.hostname(), reason: 'live-in-place', updatedAt: 'new' })}\n`,
          'utf8',
        );
      }
      return originalOpenSync(filePath, flags, mode);
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () => withStateFileLock(statePath, { reason: 'loser-in-place', timeoutMs: 0 }, () => 'no'),
        StateLockTimeoutError,
      );
      assert.equal(readStateLockMetadata(lockPath)?.reason, 'live-in-place');
    } finally {
      mutableFs.openSync = originalOpenSync;
      syncBuiltinESMExports();
    }
    unlinkSync(lockPath);

    // 5. Stale-reclaim with live .reclaim marker waits without touching lockPath; stale .reclaim marker recovers.
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    writeFileSync(
      reclaimPath,
      `${JSON.stringify({ ownerPid: process.pid, ownerHost: os.hostname(), reason: 'stale-lock-reclaim', updatedAt: 'now' })}\n`,
      'utf8',
    );
    await assert.rejects(
      () => withStateFileLock(statePath, { reason: 'reclaim-busy', timeoutMs: 0 }, () => 'no'),
      StateLockTimeoutError,
    );
    assert.ok(readStateLockMetadata(lockPath));

    writeFileSync(
      reclaimPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale-lock-reclaim', updatedAt: 'old' })}\n`,
      'utf8',
    );
    const recoveredAfterDeadReclaim = await withStateFileLock(
      statePath,
      { reason: 'reclaim-recover', timeoutMs: 200, pollMs: 10 },
      () => 'ok-after-dead-reclaim',
    );
    assert.equal(recoveredAfterDeadReclaim, 'ok-after-dead-reclaim');
    assert.equal(readStateLockMetadata(reclaimPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock handles vanishing stale locks and propagates unexpected reclaim/lstat errors', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-reclaim-edges-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const reclaimPath = `${lockPath}.reclaim`;
  const originalLstatSync = mutableFs.lstatSync;
  const originalOpenSync = mutableFs.openSync;
  const originalUnlinkSync = mutableFs.unlinkSync;

  try {
    // A. lockPath disappears before reclaim (beforeIdentity === null).
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    let vanishedBefore = false;
    mutableFs.lstatSync = ((...args: Parameters<typeof mutableFs.lstatSync>) => {
      if (String(args[0]) === lockPath && !vanishedBefore) {
        vanishedBefore = true;
        originalUnlinkSync(lockPath);
      }
      return originalLstatSync(...args);
    }) as typeof mutableFs.lstatSync;
    syncBuiltinESMExports();
    assert.equal(
      await withStateFileLock(statePath, { reason: 'vanish-before' }, () => 'acquired-before'),
      'acquired-before',
    );
    mutableFs.lstatSync = originalLstatSync;
    syncBuiltinESMExports();

    // B. lockPath disappears right after reclaim opens (afterIdentity === null).
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    let vanishedAfter = false;
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      const fd = originalOpenSync(filePath, flags, mode);
      if (String(filePath) === reclaimPath && !vanishedAfter) {
        vanishedAfter = true;
        originalUnlinkSync(lockPath);
      }
      return fd;
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    assert.equal(
      await withStateFileLock(statePath, { reason: 'vanish-after' }, () => 'acquired-after'),
      'acquired-after',
    );
    mutableFs.openSync = originalOpenSync;
    syncBuiltinESMExports();

    // C. unlinkSync inside reclaim hits ENOENT (concurrent removal) and still succeeds.
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    let unlinkEnoentOnce = false;
    mutableFs.unlinkSync = ((filePath: Parameters<typeof mutableFs.unlinkSync>[0]) => {
      if (String(filePath) === lockPath && !unlinkEnoentOnce) {
        unlinkEnoentOnce = true;
        originalUnlinkSync(lockPath);
        throw createErrnoError('ENOENT', 'already removed');
      }
      return originalUnlinkSync(filePath);
    }) as typeof mutableFs.unlinkSync;
    syncBuiltinESMExports();
    assert.equal(
      await withStateFileLock(statePath, { reason: 'unlink-enoent' }, () => 'acquired-enoent'),
      'acquired-enoent',
    );
    mutableFs.unlinkSync = originalUnlinkSync;
    syncBuiltinESMExports();

    // D. Unexpected EIO opening reclaimPath is rethrown.
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      if (String(filePath) === reclaimPath) {
        throw createErrnoError('EIO', 'reclaim open failed');
      }
      return originalOpenSync(filePath, flags, mode);
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    await assert.rejects(
      () => withStateFileLock(statePath, { reason: 'reclaim-eio' }, () => 'no'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EIO',
    );
    mutableFs.openSync = originalOpenSync;
    syncBuiltinESMExports();

    // E. Unexpected EACCES in lstatSync is rethrown.
    mutableFs.lstatSync = ((...args: Parameters<typeof mutableFs.lstatSync>) => {
      if (String(args[0]) === lockPath) {
        throw createErrnoError('EACCES', 'lstat denied');
      }
      return originalLstatSync(...args);
    }) as typeof mutableFs.lstatSync;
    syncBuiltinESMExports();
    await assert.rejects(
      () => withStateFileLock(statePath, { reason: 'lstat-eacces' }, () => 'no'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EACCES',
    );
  } finally {
    mutableFs.lstatSync = originalLstatSync;
    mutableFs.openSync = originalOpenSync;
    mutableFs.unlinkSync = originalUnlinkSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock does not retry when task or metadata write throws EEXIST', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-eexist-task-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const originalWriteFileSync = mutableFs.writeFileSync;
  let taskCalls = 0;

  try {
    await assert.rejects(
      withStateFileLock(
        statePath,
        { reason: 'no-replay-eexist-sync', timeoutMs: 200, pollMs: 10 },
        () => {
          taskCalls += 1;
          throw createErrnoError('EEXIST', 'callback artifact already exists');
        },
      ),
      (error: unknown) => {
        assert.equal((error as NodeJS.ErrnoException).code, 'EEXIST');
        assert.match((error as Error).message, /callback artifact already exists/u);
        return true;
      },
    );
    assert.equal(taskCalls, 1);
    assert.equal(readStateLockMetadata(lockPath), null);

    await assert.rejects(
      withStateFileLock(
        statePath,
        { reason: 'no-replay-eexist-async', timeoutMs: 200, pollMs: 10 },
        async () => {
          taskCalls += 1;
          throw createErrnoError('EEXIST', 'async artifact already exists');
        },
      ),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EEXIST',
    );
    assert.equal(taskCalls, 2);
    assert.equal(readStateLockMetadata(lockPath), null);

    mutableFs.writeFileSync = ((...args: Parameters<typeof mutableFs.writeFileSync>) => {
      if (typeof args[0] === 'number') {
        throw createErrnoError('EEXIST', 'metadata write EEXIST');
      }
      return originalWriteFileSync(...args);
    }) as typeof mutableFs.writeFileSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'meta-eexist', timeoutMs: 200, pollMs: 10 }, () => {
        taskCalls += 1;
        return 'never';
      }),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EEXIST',
    );
    assert.equal(taskCalls, 2);
    assert.equal(existsSync(lockPath), false);
    assert.equal(readStateLockMetadata(lockPath), null);
    mutableFs.writeFileSync = originalWriteFileSync;
    syncBuiltinESMExports();
    assert.equal(
      await withStateFileLock(
        statePath,
        { reason: 'reacquire-after-meta-eexist', timeoutMs: 200, pollMs: 10 },
        () => 'reacquired',
      ),
      'reacquired',
    );
  } finally {
    mutableFs.writeFileSync = originalWriteFileSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('withStateFileLock pins fd for stale reclaim cleanup, preserves live replacements, and propagates errors', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-reclaim-identity-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = lockPathForState(statePath);
  const reclaimPath = `${lockPath}.reclaim`;
  const originalOpenSync = mutableFs.openSync;
  const originalReadFileSync = mutableFs.readFileSync;
  const originalUnlinkSync = mutableFs.unlinkSync;
  const originalLstatSync = mutableFs.lstatSync;

  const writeStalePair = () => {
    writeFileSync(
      lockPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
      'utf8',
    );
    writeFileSync(
      reclaimPath,
      `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale-lock-reclaim', updatedAt: 'old' })}\n`,
      'utf8',
    );
  };

  try {
    // A. Pinning the stale fd prevents inode reuse; replacing .reclaim preserves the new live file.
    writeStalePair();
    let replacedReclaim = false;
    mutableFs.readFileSync = ((...args: Parameters<typeof mutableFs.readFileSync>) => {
      const value = originalReadFileSync(...args);
      if (typeof args[0] === 'number' && !replacedReclaim) {
        replacedReclaim = true;
        unlinkSync(reclaimPath);
        writeFileSync(
          reclaimPath,
          `${JSON.stringify({ ownerPid: process.pid, ownerHost: os.hostname(), reason: 'live-reclaim-winner', updatedAt: 'now' })}\n`,
          'utf8',
        );
      }
      return value;
    }) as typeof mutableFs.readFileSync;
    syncBuiltinESMExports();

    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-race', timeoutMs: 0 }, () => 'no'),
      StateLockTimeoutError,
    );
    assert.equal(readStateLockMetadata(reclaimPath)?.reason, 'live-reclaim-winner');
    mutableFs.readFileSync = originalReadFileSync;
    syncBuiltinESMExports();

    // B. .reclaim vanishing before openSync('r') returns cleanly without error.
    writeStalePair();
    let vanishedOnOpen = false;
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      if (String(filePath) === reclaimPath && flags === 'r' && !vanishedOnOpen) {
        vanishedOnOpen = true;
        originalUnlinkSync(reclaimPath);
      }
      return originalOpenSync(filePath, flags, mode);
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-vanish-open', timeoutMs: 0 }, () => 'no'),
      StateLockTimeoutError,
    );
    mutableFs.openSync = originalOpenSync;
    syncBuiltinESMExports();

    // C. Unexpected EACCES opening .reclaim propagates rather than becoming a timeout.
    writeStalePair();
    mutableFs.openSync = ((
      filePath: Parameters<typeof mutableFs.openSync>[0],
      flags: Parameters<typeof mutableFs.openSync>[1],
      mode?: Parameters<typeof mutableFs.openSync>[2],
    ) => {
      if (String(filePath) === reclaimPath && flags === 'r') {
        throw createErrnoError('EACCES', 'cannot open reclaim');
      }
      return originalOpenSync(filePath, flags, mode);
    }) as typeof mutableFs.openSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-open-eacces', timeoutMs: 0 }, () => 'no'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EACCES',
    );
    mutableFs.openSync = originalOpenSync;
    syncBuiltinESMExports();

    // D. ENOENT on unlinkSync(reclaimPath) is ignored; EACCES on unlinkSync propagates.
    writeStalePair();
    let unlinkEnoentOnce = false;
    mutableFs.unlinkSync = ((filePath: Parameters<typeof mutableFs.unlinkSync>[0]) => {
      if (String(filePath) === reclaimPath && !unlinkEnoentOnce) {
        unlinkEnoentOnce = true;
        originalUnlinkSync(reclaimPath);
        throw createErrnoError('ENOENT', 'reclaim already removed');
      }
      return originalUnlinkSync(filePath);
    }) as typeof mutableFs.unlinkSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-unlink-enoent', timeoutMs: 0 }, () => 'no'),
      StateLockTimeoutError,
    );
    mutableFs.unlinkSync = originalUnlinkSync;
    syncBuiltinESMExports();

    writeStalePair();
    mutableFs.unlinkSync = ((filePath: Parameters<typeof mutableFs.unlinkSync>[0]) => {
      if (String(filePath) === reclaimPath) {
        throw createErrnoError('EACCES', 'reclaim unlink denied');
      }
      return originalUnlinkSync(filePath);
    }) as typeof mutableFs.unlinkSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-unlink-eacces', timeoutMs: 0 }, () => 'no'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EACCES',
    );
    mutableFs.unlinkSync = originalUnlinkSync;
    syncBuiltinESMExports();

    // E. EIO on lstatSync(reclaimPath) propagates cleanly.
    writeStalePair();
    mutableFs.lstatSync = ((...args: Parameters<typeof mutableFs.lstatSync>) => {
      if (String(args[0]) === reclaimPath) {
        throw createErrnoError('EIO', 'reclaim lstat failed');
      }
      return originalLstatSync(...args);
    }) as typeof mutableFs.lstatSync;
    syncBuiltinESMExports();
    await assert.rejects(
      withStateFileLock(statePath, { reason: 'reclaim-lstat-eio', timeoutMs: 0 }, () => 'no'),
      (error: unknown) => (error as NodeJS.ErrnoException).code === 'EIO',
    );
  } finally {
    mutableFs.openSync = originalOpenSync;
    mutableFs.readFileSync = originalReadFileSync;
    mutableFs.unlinkSync = originalUnlinkSync;
    mutableFs.lstatSync = originalLstatSync;
    syncBuiltinESMExports();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('built state-lock module preserves reentrancy and stale lock reclaim', async () => {
  const built = await loadDistModule<typeof import('../src/lib/locks/state-lock.js')>(
    'src/lib/locks/state-lock.js',
  );
  const dir = mkdtempSync(path.join(os.tmpdir(), 'tg-cli-state-lock-dist-'));
  const statePath = path.join(dir, 'state.json');
  const lockPath = built.lockPathForState(statePath);
  writeFileSync(
    lockPath,
    `${JSON.stringify({ ownerPid: 999_999_999, ownerHost: os.hostname(), reason: 'stale', updatedAt: 'old' })}\n`,
    'utf8',
  );
  try {
    const value = await built.withStateFileLock(statePath, { reason: 'dist-outer' }, () =>
      built.withStateFileLock(statePath, { reason: 'dist-inner' }, () => 'dist-ok'),
    );
    assert.equal(value, 'dist-ok');
    assert.equal(built.readStateLockMetadata(lockPath), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
