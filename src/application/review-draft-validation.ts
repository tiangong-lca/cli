import { CommandInputError } from '../shared/command-result.js';
import { isObject, object, type JsonObject } from './dataset-types.js';

export type DraftMetadataCheck = (
  metadata: unknown,
  root: 'processDataSet' | 'lifeCycleModelDataSet',
) => Promise<boolean>;

// Match the Platform's empty form controls on the validation copy only.
function clean(value: unknown): unknown {
  if (Array.isArray(value)) {
    const items = value.map(clean).filter((item) => item !== undefined);
    return items.length ? items : undefined;
  }
  if (isObject(value)) {
    const entries = Object.entries(value)
      .map(([name, item]) => [name, clean(item)] as const)
      .filter(([, item]) => item !== undefined);
    return entries.length ? Object.fromEntries(entries) : undefined;
  }
  if (value === null || (typeof value === 'string' && (!value.trim() || value === 'undefined')))
    return undefined;
  return value;
}

function invalidMetadata(): never {
  throw new CommandInputError(
    'REVIEW_METADATA_INVALID',
    'Check modellingAndValidation.validation and complianceDeclarations against the review metadata schema.',
    'input',
  );
}

export async function prepareDraft(
  request: JsonObject,
  required: boolean,
  check: DraftMetadataCheck,
) {
  const json = object(request.json, 'json');
  if (required && request.expectedState !== 1)
    throw new CommandInputError(
      'INVALID_REVIEW_STATE',
      'A reviewer draft requires expectedState 1.',
      'input',
    );
  const { expectedCommentState, expectedRevisionChecksum } = request;
  if ((required || expectedCommentState !== undefined) && expectedCommentState !== 0)
    throw new CommandInputError(
      'INVALID_COMMENT_STATE',
      'A pending draft requires expectedCommentState 0.',
      'input',
    );
  if (
    (required || expectedRevisionChecksum !== undefined) &&
    (typeof expectedRevisionChecksum !== 'string' ||
      !/^[0-9a-f]{64}$/iu.test(expectedRevisionChecksum))
  )
    throw new CommandInputError(
      'INVALID_REVISION_CHECKSUM',
      'Provide expectedRevisionChecksum as 64 hexadecimal characters.',
      'input',
    );

  const guards = {
    ...(expectedCommentState !== undefined ? { expectedCommentState } : {}),
    ...(typeof expectedRevisionChecksum === 'string'
      ? { expectedRevisionChecksum: expectedRevisionChecksum.toLowerCase() }
      : {}),
  };
  // The request identifies a review, not a dataset kind. Reject shared errors
  // offline, then use the observed table to resolve any schema differences.
  const metadata = required ? clean(json.modellingAndValidation) : undefined;
  const processValid = metadata === undefined || (await check(metadata, 'processDataSet'));
  const modelValid = metadata === undefined || (await check(metadata, 'lifeCycleModelDataSet'));
  if (!processValid && !modelValid) invalidMetadata();
  return {
    guards,
    verify(review: JsonObject) {
      const checksum = review.submitted_revision_checksum;
      if (
        guards.expectedRevisionChecksum &&
        (typeof checksum !== 'string' || guards.expectedRevisionChecksum !== checksum.toLowerCase())
      )
        throw new CommandInputError(
          'REVIEW_REVISION_MISMATCH',
          'The submitted review revision has changed.',
          'conflict',
        );
      const data =
        isObject(review.json) && isObject(review.json.data) ? review.json.data : undefined;
      const table = review.target_table ?? data?.table;
      if ((table === 'processes' && !processValid) || (table === 'lifecyclemodels' && !modelValid))
        invalidMetadata();
    },
  };
}
