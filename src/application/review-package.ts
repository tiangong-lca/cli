import { isObject, type JsonObject, type ReviewRead } from './dataset-types.js';
import { invalidResponse } from './review-service-diagnostic.js';
import { CommandInputError } from '../shared/command-result.js';

export type ReviewPackage = (id: string) => Promise<{
  root: JsonObject;
  references: JsonObject[];
  environment: string;
  actor: string;
}>;

export async function readReviewPackage(
  id: string,
  read: ReviewRead,
  progress: () => Promise<JsonObject[]>,
) {
  const { records, actor, environment } = await read({ id, limit: 1, offset: 0 });
  const root = records[0];
  if (!root) throw new CommandInputError('REVIEW_NOT_FOUND', 'Review is missing or not visible.');
  return { root, references: await progress(), actor, environment };
}

const progressFields = [
  'reference_review_id',
  'target_table',
  'data_id',
  'data_version',
  'data_name',
  'submitted_revision_checksum',
  'state_code',
  'reviewer_count',
  'completed_reviewer_count',
  'actor_comment_state_code',
  'actor_comment_modified_at',
];

export function referenceProgress(data: unknown, status: number): JsonObject[] {
  if (!Array.isArray(data)) invalidResponse(status);
  return data.map((row) => {
    if (
      !isObject(row) ||
      typeof row.reference_review_id !== 'string' ||
      !progressFields.every((field) => Object.hasOwn(row, field))
    )
      invalidResponse(status);
    return Object.fromEntries(progressFields.map((field) => [field, row[field]]));
  });
}
