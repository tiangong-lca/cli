import {
  closeSync,
  fstatSync,
  lstatSync,
  openSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';

export type StaleLockPolicy = 'local-pid' | 'same-host-pid' | 'never';

export type StateLockFileMetadata = {
  ownerPid: number;
  ownerHost: string;
  reason: string;
  updatedAt: string;
};

export function isErrnoException(error: unknown, code: string): boolean {
  return Boolean(
    error &&
    typeof error === 'object' &&
    'code' in error &&
    (error as NodeJS.ErrnoException).code === code,
  );
}

export function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return !isErrnoException(error, 'ESRCH');
  }
}

export function writeLockMetadata(fileDescriptor: number, metadata: StateLockFileMetadata): void {
  writeFileSync(fileDescriptor, `${JSON.stringify(metadata, null, 2)}\n`, 'utf8');
}

export function readStateLockMetadata(lockPath: string): Record<string, unknown> | null {
  let text: string;
  try {
    text = readFileSync(lockPath, 'utf8').trim();
  } catch (error) {
    if (isErrnoException(error, 'ENOENT')) {
      return null;
    }
    throw error;
  }
  if (!text) {
    return null;
  }

  try {
    const parsed = JSON.parse(text);
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null;
  } catch {
    return { raw: text };
  }
}

function fileIdentity(stat: { dev: bigint; ino: bigint }): string {
  return `${stat.dev}:${stat.ino}`;
}

function readFileIdentity(filePath: string): string | null {
  try {
    return fileIdentity(lstatSync(filePath, { bigint: true }));
  } catch (error) {
    if (isErrnoException(error, 'ENOENT')) {
      return null;
    }
    throw error;
  }
}

export function isStaleLockOwner(
  metadata: Record<string, unknown> | null,
  stalePolicy: StaleLockPolicy,
  currentHost: string,
): boolean {
  const ownerPid = metadata?.ownerPid;
  const ownerHost = metadata?.ownerHost;
  return (
    stalePolicy !== 'never' &&
    typeof ownerPid === 'number' &&
    !isProcessAlive(ownerPid) &&
    (stalePolicy === 'local-pid' || ownerHost === currentHost)
  );
}

export function removeOwnedLockFile(lockPath: string, ownStat: { dev: bigint; ino: bigint }): void {
  try {
    const currentStat = lstatSync(lockPath, { bigint: true });
    if (currentStat.isFile() && fileIdentity(currentStat) !== fileIdentity(ownStat)) {
      return;
    }
    unlinkSync(lockPath);
  } catch (error) {
    if (!isErrnoException(error, 'ENOENT')) {
      process.stderr.write(`Failed to remove state lock file: ${lockPath}\n`);
    }
  }
}

export function tryRemoveStaleLock(options: {
  lockPath: string;
  stalePolicy: StaleLockPolicy;
  currentPid: number;
  currentHost: string;
  updatedAt: string;
}): boolean {
  const beforeIdentity = readFileIdentity(options.lockPath);
  if (!beforeIdentity) {
    return true;
  }
  const reclaimPath = `${options.lockPath}.reclaim`;
  let reclaimFd: number;
  try {
    reclaimFd = openSync(reclaimPath, 'wx');
  } catch (error) {
    if (!isErrnoException(error, 'EEXIST')) {
      throw error;
    }
    const reclaimMetadata = readStateLockMetadata(reclaimPath);
    if (isStaleLockOwner(reclaimMetadata, options.stalePolicy, options.currentHost)) {
      rmSync(reclaimPath, { force: true });
    }
    return false;
  }

  const reclaimStat = fstatSync(reclaimFd, { bigint: true });
  try {
    writeLockMetadata(reclaimFd, {
      ownerPid: options.currentPid,
      ownerHost: options.currentHost,
      reason: 'stale-lock-reclaim',
      updatedAt: options.updatedAt,
    });
    const afterIdentity = readFileIdentity(options.lockPath);
    if (!afterIdentity) {
      return true;
    }
    const latestMetadata = readStateLockMetadata(options.lockPath);
    if (
      afterIdentity !== beforeIdentity ||
      !isStaleLockOwner(latestMetadata, options.stalePolicy, options.currentHost)
    ) {
      return false;
    }
    try {
      unlinkSync(options.lockPath);
    } catch (unlinkError) {
      if (!isErrnoException(unlinkError, 'ENOENT')) {
        throw unlinkError;
      }
    }
    return true;
  } finally {
    closeSync(reclaimFd);
    removeOwnedLockFile(reclaimPath, reclaimStat);
  }
}
