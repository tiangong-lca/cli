import fs from 'node:fs';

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
  fs.writeFileSync(fileDescriptor, `${JSON.stringify(metadata, null, 2)}\n`, 'utf8');
}

function parseLockMetadata(rawText: string): Record<string, unknown> | null {
  const text = rawText.trim();
  if (!text) return null;
  try {
    const parsed = JSON.parse(text);
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null;
  } catch {
    return { raw: text };
  }
}

export function readStateLockMetadata(lockPath: string): Record<string, unknown> | null {
  try {
    return parseLockMetadata(fs.readFileSync(lockPath, 'utf8'));
  } catch (error) {
    if (isErrnoException(error, 'ENOENT')) return null;
    throw error;
  }
}

function fileIdentity(stat: { dev: bigint; ino: bigint }): string {
  return `${stat.dev}:${stat.ino}`;
}

function readFileIdentity(filePath: string): string | null {
  try {
    return fileIdentity(fs.lstatSync(filePath, { bigint: true }));
  } catch (error) {
    if (isErrnoException(error, 'ENOENT')) return null;
    throw error;
  }
}

export function isStaleLockOwner(
  metadata: Record<string, unknown> | null,
  stalePolicy: StaleLockPolicy,
  currentHost: string,
): boolean {
  const ownerPid = metadata?.ownerPid;
  return (
    stalePolicy !== 'never' &&
    typeof ownerPid === 'number' &&
    !isProcessAlive(ownerPid) &&
    (stalePolicy === 'local-pid' || metadata?.ownerHost === currentHost)
  );
}

export function removeOwnedLockFile(lockPath: string, ownStat: { dev: bigint; ino: bigint }): void {
  try {
    const currentStat = fs.lstatSync(lockPath, { bigint: true });
    if (currentStat.isFile() && fileIdentity(currentStat) !== fileIdentity(ownStat)) return;
    fs.unlinkSync(lockPath);
  } catch (error) {
    if (!isErrnoException(error, 'ENOENT')) {
      process.stderr.write(`Failed to remove state lock file: ${lockPath}\n`);
    }
  }
}

function unlinkIfPresent(filePath: string): void {
  try {
    fs.unlinkSync(filePath);
  } catch (error) {
    if (!isErrnoException(error, 'ENOENT')) throw error;
  }
}

function removeStaleReclaimFile(
  reclaimPath: string,
  stalePolicy: StaleLockPolicy,
  currentHost: string,
): void {
  let fd: number;
  try {
    fd = fs.openSync(reclaimPath, 'r');
  } catch (error) {
    if (isErrnoException(error, 'ENOENT')) return;
    throw error;
  }
  try {
    const pinnedId = fileIdentity(fs.fstatSync(fd, { bigint: true }));
    if (!isStaleLockOwner(parseLockMetadata(fs.readFileSync(fd, 'utf8')), stalePolicy, currentHost))
      return;
    if (readFileIdentity(reclaimPath) !== pinnedId) return;
    unlinkIfPresent(reclaimPath);
  } finally {
    fs.closeSync(fd);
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
  if (!beforeIdentity) return true;
  const reclaimPath = `${options.lockPath}.reclaim`;
  let reclaimFd: number;
  try {
    reclaimFd = fs.openSync(reclaimPath, 'wx');
  } catch (error) {
    if (!isErrnoException(error, 'EEXIST')) throw error;
    removeStaleReclaimFile(reclaimPath, options.stalePolicy, options.currentHost);
    return false;
  }
  const reclaimStat = fs.fstatSync(reclaimFd, { bigint: true });
  try {
    writeLockMetadata(reclaimFd, {
      ownerPid: options.currentPid,
      ownerHost: options.currentHost,
      reason: 'stale-lock-reclaim',
      updatedAt: options.updatedAt,
    });
    const afterIdentity = readFileIdentity(options.lockPath);
    if (!afterIdentity) return true;
    const latestMetadata = readStateLockMetadata(options.lockPath);
    if (
      afterIdentity !== beforeIdentity ||
      !isStaleLockOwner(latestMetadata, options.stalePolicy, options.currentHost)
    ) {
      return false;
    }
    unlinkIfPresent(options.lockPath);
    return true;
  } finally {
    fs.closeSync(reclaimFd);
    removeOwnedLockFile(reclaimPath, reclaimStat);
  }
}
