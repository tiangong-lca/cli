import type { CommandResult } from '../shared/command-result.js';
import { isObject } from './dataset-types.js';

const routeDenied = 'OAuth client is not authorized for this API route';
const safeServiceReasons: Readonly<Record<string, readonly string[]>> = {
  '403/42501': [routeDenied, 'AUTH_REQUIRED', 'REVIEW_ROLE_REQUIRED'],
  '400/22023': ['INVALID_REVIEW_QUEUE_STATUS', 'INVALID_REVIEW_ROLE_FILTER'],
  '400/INVALID_REVISION_CHECKSUM': [
    'Expected revision checksum must contain 64 hexadecimal characters',
  ],
  '409/REVIEW_COMMENT_ALREADY_SUBMITTED': [
    'Submitted reviewer opinion cannot be overwritten via draft capability',
  ],
  '409/REVIEW_REVISION_MISMATCH': ['The submitted review revision has changed'],
  '401/PGRST301': ['JWT expired'],
  '401/AUTH_REQUIRED': ['Authentication required'],
  '404/DATASET_NOT_FOUND': ['Dataset not found'],
  '400/INVALID_DATASET_TABLE': ['Unsupported dataset table for review submission'],
  '403/ROOT_DATASET_NOT_OWNED': ['Only the dataset owner can submit review'],
  '403/REFERENCE_ACCESS_DENIED': ['A referenced dataset is not accessible'],
  '409/APPROVED_DATASET_IMMUTABLE': ['Only a Draft dataset can be submitted'],
  '409/DATA_UNDER_REVIEW': [
    'Only a Draft dataset can be submitted',
    'An active Root Review already exists',
  ],
  '409/ROOT_OWNER_UNRESOLVED': ['Dataset owner could not be resolved'],
  '409/REFERENCE_OWNER_UNRESOLVED': ['Dataset owner could not be resolved'],
  '409/REVIEW_SCOPE_DRIFT': ['Related review submission scope does not match the authorized scope'],
};

export function reviewServiceDiagnostic(payload: unknown, status?: number) {
  const code = isObject(payload) ? payload.code : undefined;
  const message = isObject(payload) ? payload.message : undefined;
  // Only fixed service messages may cross stdout or the durable mutation journal.
  // SQL details, hints and arbitrary messages can contain private data or credentials.
  const reasons = safeServiceReasons[`${status}/${typeof code === 'string' ? code : ''}`];
  const reason = typeof message === 'string' && reasons?.includes(message) ? message : undefined;
  const serviceCode =
    typeof code === 'string' && (reasons || /^(?:[A-Z0-9]{5}|PGRST[0-9]{3})$/u.test(code))
      ? code
      : undefined;
  return {
    ...(status ? { httpStatus: status } : {}),
    ...(serviceCode ? { serviceCode } : {}),
    ...(reason ? { message: reason } : {}),
  };
}

export function isReviewOAuthRouteDenial(message: string | undefined): boolean {
  return message === routeDenied;
}

// Interpret only status-bound, allowlisted reasons. A bare 42501 is ambiguous.
export function reviewFailureKind({
  httpStatus,
  serviceCode,
  message,
}: ReturnType<typeof reviewServiceDiagnostic>) {
  if (
    message === 'AUTH_REQUIRED' ||
    (httpStatus === 401 && (serviceCode === 'AUTH_REQUIRED' || serviceCode === 'PGRST301'))
  )
    return { code: 'AUTH_REQUIRED', category: 'authentication' } as const;
  if (message === 'REVIEW_ROLE_REQUIRED')
    return { code: 'ROLE_REQUIRED', category: 'authorization' } as const;
  if (isReviewOAuthRouteDenial(message))
    return { code: 'CLIENT_CAPABILITY_MISSING', category: 'authorization' } as const;
  if (message === 'INVALID_REVIEW_QUEUE_STATUS' || message === 'INVALID_REVIEW_ROLE_FILTER')
    return { code: message, category: 'input' } as const;
  if (serviceCode === 'INVALID_REVISION_CHECKSUM')
    return { code: serviceCode, category: 'input' } as const;
  if (
    serviceCode === 'REVIEW_COMMENT_ALREADY_SUBMITTED' ||
    serviceCode === 'REVIEW_REVISION_MISMATCH'
  )
    return { code: serviceCode, category: 'conflict' } as const;
  return undefined;
}

export function invalidResponse(status: number): never {
  throw new ReviewReadServiceError({
    code: 'REVIEW_READ_INVALID_RESPONSE',
    category: 'service',
    message: 'Review read returned an invalid response.',
    httpStatus: status,
  });
}

export class ReviewReadServiceError extends Error {
  constructor(readonly diagnostic: NonNullable<CommandResult['error']>) {
    super(diagnostic.message);
  }
}
