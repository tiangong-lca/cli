import { closeSync, fstatSync, mkdirSync, openSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { CliError } from '../../shared/errors.js';
import {
  isErrnoException,
  isProcessAlive,
  isStaleLockOwner,
  readStateLockMetadata,
  removeOwnedLockFile,
  tryRemoveStaleLock,
  writeLockMetadata,
  type StaleLockPolicy,
  type StateLockFileMetadata,
} from './state-lock-io.js';
import {
  createActiveStateLock,
  deleteActiveStateLock,
  getActiveStateLock,
  isReentrantStateLockOwner,
  runStateLockScope,
  setActiveStateLock,
  waitForActiveStateLock,
} from './state-lock-scope.js';

export type StateLockMetadata = StateLockFileMetadata;

export type StateLockOptions = {
  reason: string;
  metadata?: Record<string, string | number | boolean | null>;
  stalePolicy?: StaleLockPolicy;
  timeoutMs?: number;
  pollMs?: number;
  sleep?: (ms: number) => Promise<void>;
  pid?: number;
  host?: string;
  now?: Date;
};

export { isProcessAlive, readStateLockMetadata };

const DEFAULT_TIMEOUT_MS = 300_000;
const DEFAULT_POLL_MS = 200;
const MAX_NODE_TIMER_DELAY_MS = 2_147_483_647;

function sleepMs(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function normalizeLockTimings(options: StateLockOptions): { timeoutMs: number; pollMs: number } {
  for (const [label, value] of [
    ['timeoutMs', options.timeoutMs],
    ['pollMs', options.pollMs],
  ] as const) {
    if (value === undefined) continue;
    if (!Number.isSafeInteger(value)) {
      throw new RangeError(`State lock ${label} must be a finite safe integer.`);
    }
    if (value > MAX_NODE_TIMER_DELAY_MS) {
      throw new RangeError(
        `State lock ${label} exceeds the maximum supported timer delay (${MAX_NODE_TIMER_DELAY_MS} ms).`,
      );
    }
  }
  return {
    timeoutMs: Math.max(options.timeoutMs ?? DEFAULT_TIMEOUT_MS, 0),
    pollMs: Math.max(options.pollMs ?? DEFAULT_POLL_MS, 10),
  };
}

export class StateLockTimeoutError extends CliError {
  constructor(
    lockPath: string,
    reason: string,
    waitedMs: number,
    owner: Record<string, unknown> | null,
  ) {
    super(`Timed out after ${waitedMs}ms acquiring state lock: ${lockPath}`, {
      code: 'STATE_LOCK_TIMEOUT',
      exitCode: 1,
      details: {
        lockPath,
        reason,
        waitedMs,
        owner,
      },
    });
  }
}

export function lockPathForState(statePath: string): string {
  return `${statePath}.lock`;
}

export async function withStateFileLock<T>(
  statePath: string,
  options: StateLockOptions,
  task: () => Promise<T> | T,
): Promise<T> {
  const { timeoutMs, pollMs } = normalizeLockTimings(options);
  const lockPath = lockPathForState(statePath);
  const lockKey = path.resolve(lockPath);
  const startedAt = Date.now();
  const sleep = options.sleep ?? sleepMs;
  const currentPid = options.pid ?? process.pid;
  const currentHost = options.host ?? os.hostname();
  const stalePolicy = options.stalePolicy ?? 'local-pid';

  while (true) {
    const active = getActiveStateLock(lockKey);
    if (active) {
      if (isReentrantStateLockOwner(lockKey, active)) {
        return runStateLockScope(lockKey, active, task);
      }
      await waitForActiveStateLock(
        active,
        timeoutMs,
        startedAt,
        (waitedMs) =>
          new StateLockTimeoutError(
            lockPath,
            options.reason,
            waitedMs,
            readStateLockMetadata(lockPath),
          ),
      );
      continue;
    }

    mkdirSync(path.dirname(lockPath), { recursive: true });
    try {
      const fileDescriptor = openSync(lockPath, 'wx');
      const ownStat = fstatSync(fileDescriptor, { bigint: true });
      const updatedAt = (options.now ?? new Date()).toISOString();
      const metadata: StateLockMetadata = {
        ...options.metadata,
        ownerPid: currentPid,
        ownerHost: currentHost,
        reason: options.reason,
        updatedAt,
      };
      try {
        writeLockMetadata(fileDescriptor, metadata);
      } catch (writeError) {
        closeSync(fileDescriptor);
        removeOwnedLockFile(lockPath, ownStat);
        throw writeError;
      }

      const owner = createActiveStateLock();
      setActiveStateLock(lockKey, owner);

      try {
        return await runStateLockScope(lockKey, owner, task);
      } finally {
        await owner.drained;
        closeSync(fileDescriptor);
        removeOwnedLockFile(lockPath, ownStat);
        deleteActiveStateLock(lockKey);
        owner.release();
      }
    } catch (error) {
      if (!isErrnoException(error, 'EEXIST')) {
        throw error;
      }

      const metadata = readStateLockMetadata(lockPath);
      if (
        isStaleLockOwner(metadata, stalePolicy, currentHost) &&
        tryRemoveStaleLock({
          lockPath,
          stalePolicy,
          currentPid,
          currentHost,
          updatedAt: (options.now ?? new Date()).toISOString(),
        })
      ) {
        continue;
      }

      const waitedMs = Date.now() - startedAt;
      if (timeoutMs === 0 || waitedMs >= timeoutMs) {
        throw new StateLockTimeoutError(lockPath, options.reason, waitedMs, metadata);
      }

      await sleep(pollMs);
    }
  }
}
