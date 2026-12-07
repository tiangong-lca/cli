import { AsyncLocalStorage } from 'node:async_hooks';

export type ActiveStateLock = {
  scopeDepth: number;
  drained: Promise<void>;
  drain: () => void;
  released: Promise<void>;
  release: () => void;
};

type StateLockScope = {
  active: boolean;
  owner: ActiveStateLock;
};

const ACTIVE_STATE_LOCKS = new Map<string, ActiveStateLock>();
const STATE_LOCK_CONTEXT = new AsyncLocalStorage<ReadonlyMap<string, StateLockScope>>();

export function getActiveStateLock(lockKey: string): ActiveStateLock | undefined {
  return ACTIVE_STATE_LOCKS.get(lockKey);
}

export function setActiveStateLock(lockKey: string, owner: ActiveStateLock): void {
  ACTIVE_STATE_LOCKS.set(lockKey, owner);
}

export function deleteActiveStateLock(lockKey: string): void {
  ACTIVE_STATE_LOCKS.delete(lockKey);
}

export function isReentrantStateLockOwner(lockKey: string, active: ActiveStateLock): boolean {
  const parentScope = STATE_LOCK_CONTEXT.getStore()?.get(lockKey);
  return Boolean(parentScope?.active && parentScope.owner === active);
}

export function createActiveStateLock(): ActiveStateLock {
  let drain!: () => void;
  const drained = new Promise<void>((resolve) => {
    drain = resolve;
  });
  let release!: () => void;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  return {
    scopeDepth: 0,
    drained,
    drain,
    released,
    release,
  };
}

export async function runStateLockScope<T>(
  lockKey: string,
  owner: ActiveStateLock,
  task: () => Promise<T> | T,
): Promise<T> {
  const scope: StateLockScope = { active: true, owner };
  owner.scopeDepth += 1;
  const context = new Map(STATE_LOCK_CONTEXT.getStore() ?? []);
  context.set(lockKey, scope);
  try {
    return await STATE_LOCK_CONTEXT.run(context, () => task());
  } finally {
    scope.active = false;
    owner.scopeDepth -= 1;
    if (owner.scopeDepth === 0) owner.drain();
  }
}

export async function waitForActiveStateLock(
  active: ActiveStateLock,
  timeoutMs: number,
  startedAt: number,
  onTimeout: (waitedMs: number) => Error,
): Promise<void> {
  const waitedMs = Date.now() - startedAt;
  const remainingMs = timeoutMs - waitedMs;
  if (timeoutMs === 0 || remainingMs <= 0) {
    throw onTimeout(waitedMs);
  }
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    await Promise.race([
      active.released,
      new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => reject(onTimeout(Date.now() - startedAt)), remainingMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}
