import type { NextAction } from '../shared/command-result.js';

export const RETIRED_ROOT_COMMANDS: ReadonlySet<string> = new Set([
  'search',
  'flow',
  'process',
  'lifecyclemodel',
  'qa',
  'publish',
]);

export const RETIRED_DATASET_ACTIONS: ReadonlySet<string> = new Set([
  'contract',
  'context-pack',
  'validate',
  'save-draft',
  'bilingual',
  'patch',
  'references',
  'verify-remote',
  'support-cache',
  'curation-queue',
  'evidence-search',
  'author',
]);

export function isRetiredRootCommand(command: string): boolean {
  return RETIRED_ROOT_COMMANDS.has(command);
}

export function isRetiredDatasetAction(action: string): boolean {
  return RETIRED_DATASET_ACTIONS.has(action);
}

export function editDistance(left: string, right: string): number {
  const m = left.length;
  const n = right.length;
  let previous = Array.from({ length: n + 1 }, (_, index) => index);
  for (let i = 1; i <= m; i += 1) {
    const current = [i];
    for (let j = 1; j <= n; j += 1) {
      const cost = left[i - 1] === right[j - 1] ? 0 : 1;
      current.push(Math.min(previous[j]! + 1, current[j - 1]! + 1, previous[j - 1]! + cost));
    }
    previous = current;
  }
  return previous[n]!;
}

export function suggestCommands(query: string, candidates: readonly string[], limit = 3): string[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return [];
  const maxDistance = Math.max(2, Math.floor(normalized.length / 2));
  return candidates
    .map((candidate) => {
      const target = candidate.toLowerCase();
      return {
        candidate,
        prefix: target.startsWith(normalized) || normalized.startsWith(target),
        distance: editDistance(normalized, target),
      };
    })
    .filter((entry) => entry.prefix || entry.distance <= maxDistance)
    .sort(
      (left, right) =>
        Number(right.prefix) - Number(left.prefix) ||
        left.distance - right.distance ||
        left.candidate.localeCompare(right.candidate),
    )
    .slice(0, limit)
    .map((entry) => entry.candidate);
}

export function suggestionNextActions(
  query: string,
  candidates: readonly string[],
  formatCommand: (candidate: string) => string,
): NextAction[] {
  return suggestCommands(query, candidates).map((candidate) => ({
    description: `Did you mean '${candidate}'?`,
    command: formatCommand(candidate),
  }));
}
