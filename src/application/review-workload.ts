import { isObject, type JsonObject } from './dataset-types.js';
import { invalidResponse } from './review-service-diagnostic.js';

export type ReviewWorkload = (query: {
  role?: 'review-admin' | 'review-member';
  limit: number;
  offset: number;
}) => Promise<{ records: JsonObject[]; total: number | null; environment: string; actor: string }>;

// Both strict queues and workload report a window count on each returned row.
// An empty later page cannot establish the current total.
export function reviewWindow(data: unknown, status: number, offset: number, limit: number) {
  if (!Array.isArray(data) || !data.every(isObject) || data.length > limit) invalidResponse(status);
  if (!data.length) return { records: [], total: offset === 0 ? 0 : null };
  const total = data[0]!.total_count;
  if (
    typeof total !== 'number' ||
    !Number.isSafeInteger(total) ||
    total < offset + data.length ||
    (data.length < limit && offset + data.length < total) ||
    data.some((row) => row.total_count !== total)
  )
    invalidResponse(status);
  return { records: data, total };
}

export function workloadItem(row: JsonObject, status: number) {
  const {
    user_id,
    team_id,
    role,
    display_name,
    pending_count,
    reviewed_count,
    created_at,
    modified_at,
  } = row;
  if (
    typeof user_id !== 'string' ||
    (role !== 'review-admin' && role !== 'review-member') ||
    !Number.isSafeInteger(pending_count) ||
    !Number.isSafeInteger(reviewed_count)
  )
    invalidResponse(status);
  // Project only the summary columns, even if a server adds profile fields.
  return {
    user_id,
    team_id,
    role,
    display_name:
      typeof display_name === 'string' && !display_name.includes('@') ? display_name : '-',
    pending_count,
    reviewed_count,
    created_at,
    modified_at,
  };
}
