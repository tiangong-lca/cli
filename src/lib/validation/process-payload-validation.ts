import {
  distinctReferenceDocuments,
  processFlowNameReport,
  suppliedFlowNameEvidence,
} from './process-flow-reference-names.js';
import {
  analyzeProcessAnnualVolume,
  PROCESS_UNKNOWN_ANNUAL_POLICY,
} from './process-annual-projection.js';
import {
  analyzeProcessPayloadSemantics,
  type ProcessSemanticContext,
} from './process-semantic-validation.js';
import * as tidasSdk from '@tiangong-lca/tidas-sdk';
import type { ExactFlowNameEvidence } from '@tiangong-lca/tidas-sdk';
import {
  normalizeIssuePath,
  type SafeParseSchema,
  type SdkValidationFactory,
  validateSchemaWithDeepFallback,
} from './tidas-sdk-validation.js';
import { withOptionalReviewReportReference } from './tidas-review-report-optionality.js';
import {
  buildDatasetValidationLayers,
  type DatasetValidationLayers,
} from '../dataset/validation-layers.js';
import {
  collectProcessPlaceholderIssues,
  collectProcessRequiredFieldIssues,
} from './process-required-fields.js';

type JsonObject = Record<string, unknown>;

const PROCESS_SCHEMA_VALIDATOR =
  '@tiangong-lca/tidas-sdk/ProcessSchema+tiangong/process-authoring-required-fields';

export type ProcessPayloadValidationIssue = {
  path: string;
  message: string;
  code: string;
};

export type ProcessPayloadValidationResult = {
  annual_volume?: ReturnType<typeof analyzeProcessAnnualVolume>;
  allocation_semantics?: ReturnType<typeof analyzeProcessPayloadSemantics>;
  flow_reference_names: ReturnType<typeof processFlowNameReport>;
  payload_sha256?: string;
  validation_layers?: DatasetValidationLayers;
  rule_verification?: boolean;
  annual_volume_policy?: typeof PROCESS_UNKNOWN_ANNUAL_POLICY;
} & (
  | {
      ok: true;
      validator: string;
      issue_count: 0;
      issues: [];
    }
  | {
      ok: false;
      validator: string;
      issue_count: number;
      issues: ProcessPayloadValidationIssue[];
    }
);

function getProcessSchema(): SafeParseSchema {
  const schema = (tidasSdk as { ProcessSchema?: SafeParseSchema }).ProcessSchema;
  if (!schema?.safeParse) {
    throw new Error(`${PROCESS_SCHEMA_VALIDATOR} is unavailable in the published CLI runtime.`);
  }
  return withOptionalReviewReportReference(schema, 'processes');
}

function getProcessFactory(
  sdk: { createProcess?: unknown } = tidasSdk,
): SdkValidationFactory | null {
  const createProcess = sdk.createProcess;
  return typeof createProcess === 'function' ? (createProcess as SdkValidationFactory) : null;
}

export function summarizeProcessPayloadValidation(result: ProcessPayloadValidationResult): string {
  if (result.ok) {
    return 'local process validation passed';
  }

  const preview = result.issues
    .slice(0, 3)
    .map((issue) => `${issue.path}: ${issue.message}`)
    .join('; ');
  const layers = result.validation_layers
    ? ` [${Object.entries(result.validation_layers)
        .map(([name, layer]) => `${name}: ${layer.status}`)
        .join('; ')}]`
    : '';
  return `local process validation failed with ${result.issue_count} issue(s)${preview ? ` (${preview})` : ''}${layers}`;
}

export function validateProcessPayload(
  payload: JsonObject,
  schema: SafeParseSchema = getProcessSchema(),
  createEntity: SdkValidationFactory | null = getProcessFactory(),
  context: ProcessSemanticContext = {},
  flowNameEvidence: readonly ExactFlowNameEvidence[] = suppliedFlowNameEvidence(
    distinctReferenceDocuments([
      ...(context.reference_documents ?? []),
      ...(context.flow_documents ?? []),
    ]),
  ),
): ProcessPayloadValidationResult {
  const allowUnknownAnnual = context.allow_unknown_annual === true;
  const allocation_semantics = analyzeProcessPayloadSemantics(payload, context);
  const flow_reference_names = processFlowNameReport(payload, flowNameEvidence);
  const outcome = validateSchemaWithDeepFallback(schema, structuredClone(payload), createEntity);
  const annual_volume = analyzeProcessAnnualVolume(payload, context.reference_documents, {
    allowUnknownAnnual,
  });
  const requiredFieldIssues = [
    ...collectProcessRequiredFieldIssues(payload, { allowUnknownAnnual }).filter(
      (issue) =>
        !(
          issue.code === 'annual_supply_or_production_volume_not_annualized' &&
          annual_volume.status === 'passed'
        ) &&
        !annual_volume.issues.some(
          (annual) => annual.code === issue.code && annual.path === issue.path,
        ),
    ),
    ...annual_volume.issues,
  ];
  const placeholderIssues = collectProcessPlaceholderIssues(payload);
  const evidence = buildDatasetValidationLayers(
    payload,
    outcome,
    requiredFieldIssues,
    placeholderIssues,
  );
  const unknownAnnualMeta =
    annual_volume.status === 'accepted_unknown'
      ? {
          rule_verification: false as const,
          annual_volume_policy: PROCESS_UNKNOWN_ANNUAL_POLICY,
        }
      : {};

  if (
    allocation_semantics.status === 'passed' &&
    flow_reference_names.status !== 'failed' &&
    outcome.success &&
    requiredFieldIssues.length === 0 &&
    placeholderIssues.length === 0
  ) {
    return {
      ok: true,
      validator: PROCESS_SCHEMA_VALIDATOR,
      issue_count: 0,
      issues: [],
      ...evidence,
      ...unknownAnnualMeta,
      allocation_semantics,
      flow_reference_names,
      annual_volume,
    };
  }

  const issues = [
    ...allocation_semantics.issues,
    ...(flow_reference_names.status === 'failed' ? flow_reference_names.issues : []),
    ...outcome.issues.map((issue) => ({
      path: normalizeIssuePath(issue.path),
      message: issue.message ?? 'Validation failed',
      code: issue.code ?? 'custom',
    })),
    ...requiredFieldIssues,
    ...placeholderIssues,
  ];

  return {
    ok: false,
    validator: PROCESS_SCHEMA_VALIDATOR,
    issue_count: issues.length,
    issues,
    ...evidence,
    ...unknownAnnualMeta,
    allocation_semantics,
    flow_reference_names,
    annual_volume,
  };
}

export const __testInternals = {
  getProcessFactory,
};
