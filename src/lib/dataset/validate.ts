import { validateProcessPayload } from '../validation/process-payload-validation.js';
import { distinctReferenceDocuments } from '../validation/process-flow-reference-names.js';
import {
  semanticContextFromInput,
  type ProcessElementaryDirectionContext,
  type ProcessSemanticContext,
} from '../validation/process-semantic-validation.js';
import path from 'node:path';
import * as tidasSdk from '@tiangong-lca/tidas-sdk';
import { writeJsonArtifact, writeJsonLinesArtifact } from '../platform/artifacts.js';
import { CliError } from '../../shared/errors.js';
import { collectFlowReferencePropertyIssues } from '../validation/flow-reference-properties.js';
import { collectUnitGroupContentIssues } from '../validation/unitgroup-content-validation.js';
import {
  datasetIdentity,
  isRecord,
  materializeDatasetRows,
  type DatasetKind,
  type DatasetRowInput,
} from './local.js';
import {
  normalizeIssuePath,
  type SafeParseSchema,
  type SdkValidationFactory,
  validateSchemaWithDeepFallback,
} from '../validation/tidas-sdk-validation.js';
import { withOptionalReviewReportReference } from '../validation/tidas-review-report-optionality.js';
import { buildDatasetValidationLayers, type DatasetValidationLayers } from './validation-layers.js';
import {
  analyzeTidasInventoryTriage,
  evaluateBoundNormalizedTriage,
  isNormalizedTriageSelection,
  type InventoryTriageInput,
  type InventoryTriageReport,
  type NormalizedTriageSelection,
  type TidasInventoryTriageRunOptions,
} from '../validation/inventory-triage.js';
import {
  analyzeElementaryFlowDirections,
  assertNoCompetingDatasetWrapper,
  normalizeEvidenceEnvelope,
  type ElementaryFlowDirectionReport,
} from '../validation/elementary-flow-direction.js';

type DatasetValidateType = 'auto' | DatasetKind;

export type DatasetValidateIssue = {
  path: string;
  message: string;
  code: string;
};

export type DatasetValidateRowReport = {
  index: number;
  id: string | null;
  version: string | null;
  type: DatasetKind | null;
  status: 'valid' | 'invalid';
  validator: string | null;
  issue_count: number;
  issues: DatasetValidateIssue[];
  payload_sha256?: string;
  validation_layers?: DatasetValidationLayers;
  inventory_triage?: InventoryTriageReport;
  elementary_flow_directions?: ElementaryFlowDirectionReport;
  annual_volume?: ReturnType<typeof validateProcessPayload>['annual_volume'];
  allocation_semantics?: ReturnType<typeof validateProcessPayload>['allocation_semantics'];
  flow_reference_names?: ReturnType<typeof validateProcessPayload>['flow_reference_names'];
};

export type DatasetValidateReport = {
  generated_at_utc: string;
  input_path: string;
  requested_type: DatasetValidateType;
  status: 'completed' | 'completed_with_failures';
  counts: {
    total: number;
    valid: number;
    invalid: number;
    by_type: Record<DatasetKind, number>;
  };
  files: {
    report: string | null;
    valid_rows: string | null;
    invalid_rows: string | null;
  };
  rows: DatasetValidateRowReport[];
};

export type RunDatasetValidateOptions = {
  /** Optional opt-in `inventory_triage.v1`: row-keyed normalized evidence, single normalized selection, or TIDAS adapter options. */
  inventoryTriage?:
    | ReadonlyMap<number, InventoryTriageInput>
    | NormalizedTriageSelection
    | TidasInventoryTriageRunOptions
    | boolean;
  elementaryDirections?: ProcessElementaryDirectionContext | boolean;
  referenceDocuments?: readonly Record<string, unknown>[];
  flowDocuments?: readonly Record<string, unknown>[];
  inputPath: string;
  type?: string | null;
  outDir?: string | null;
  rawInput?: unknown;
  now?: Date;
  schemas?: Partial<Record<DatasetKind, SafeParseSchema>>;
};

const DEFAULT_TYPE: DatasetValidateType = 'auto';

const SCHEMA_EXPORTS: Record<DatasetKind, keyof typeof tidasSdk> = {
  contact: 'ContactSchema' as keyof typeof tidasSdk,
  flow: 'FlowSchema' as keyof typeof tidasSdk,
  flowproperty: 'FlowPropertySchema' as keyof typeof tidasSdk,
  process: 'ProcessSchema' as keyof typeof tidasSdk,
  lifecyclemodel: 'LifeCycleModelSchema' as keyof typeof tidasSdk,
  source: 'SourceSchema' as keyof typeof tidasSdk,
  unitgroup: 'UnitGroupSchema' as keyof typeof tidasSdk,
};

const ENTITY_FACTORY_EXPORTS: Record<DatasetKind, keyof typeof tidasSdk> = {
  contact: 'createContact' as keyof typeof tidasSdk,
  flow: 'createFlow' as keyof typeof tidasSdk,
  flowproperty: 'createFlowProperty' as keyof typeof tidasSdk,
  process: 'createProcess' as keyof typeof tidasSdk,
  lifecyclemodel: 'createLifeCycleModel' as keyof typeof tidasSdk,
  source: 'createSource' as keyof typeof tidasSdk,
  unitgroup: 'createUnitGroup' as keyof typeof tidasSdk,
};

function issuePath(pathSegments: Array<string | number>): string {
  return pathSegments.length > 0 ? pathSegments.map(String).join('.') : '<root>';
}

function collectImportContentIssuesFromValue(
  value: unknown,
  pathSegments: Array<string | number>,
  issues: DatasetValidateIssue[],
): void {
  if (typeof value === 'string') {
    const normalized = value.trim().toLowerCase();
    if (
      (pathSegments.at(-1) === 'common:referenceYear' && normalized === '9999') ||
      normalized.includes('tidas_import_placeholder') ||
      normalized.includes('tidas_import_trace_v1') ||
      normalized.includes('not declared in source package') ||
      normalized.includes('source package metadata not declared') ||
      normalized === '<null>' ||
      /(^|[\s"'`])(?:\/users\/|\/home\/|[a-z]:\\)/iu.test(value)
    ) {
      issues.push({
        path: issuePath(pathSegments),
        message:
          'Dataset payload contains import placeholder, trace, local path, or sentinel content that must be repaired before import.',
        code: 'dataset_import_placeholder_content',
      });
    }
    return;
  }

  if (typeof value === 'number') {
    if (pathSegments.at(-1) === 'common:referenceYear' && value === 9999) {
      issues.push({
        path: issuePath(pathSegments),
        message:
          'Dataset payload contains import placeholder, trace, local path, or sentinel content that must be repaired before import.',
        code: 'dataset_import_placeholder_content',
      });
    }
    return;
  }

  if (Array.isArray(value)) {
    value.forEach((item, index) =>
      collectImportContentIssuesFromValue(item, [...pathSegments, index], issues),
    );
    return;
  }

  if (isRecord(value)) {
    for (const [key, child] of Object.entries(value)) {
      collectImportContentIssuesFromValue(child, [...pathSegments, key], issues);
    }
  }
}

export function collectImportContentIssues(payload: unknown): DatasetValidateIssue[] {
  const issues: DatasetValidateIssue[] = [];
  collectImportContentIssuesFromValue(payload, [], issues);
  return issues;
}

export function collectDatasetContentIssues(payload: Record<string, unknown>, kind: DatasetKind) {
  const issues = collectImportContentIssues(payload);
  if (kind === 'flow') issues.push(...collectFlowReferencePropertyIssues(payload));
  if (kind === 'unitgroup') issues.push(...collectUnitGroupContentIssues(payload));
  return issues;
}

function normalizeType(value: string | null | undefined): DatasetValidateType {
  const normalized = value?.trim().toLowerCase();
  if (!normalized) {
    return DEFAULT_TYPE;
  }
  if (normalized === 'auto') {
    return 'auto';
  }
  if (normalized === 'contact' || normalized === 'contacts') {
    return 'contact';
  }
  if (normalized === 'flow' || normalized === 'flows') {
    return 'flow';
  }
  if (
    normalized === 'flowproperty' ||
    normalized === 'flowproperties' ||
    normalized === 'flow-property' ||
    normalized === 'flow-properties'
  ) {
    return 'flowproperty';
  }
  if (normalized === 'process' || normalized === 'processes') {
    return 'process';
  }
  if (
    normalized === 'lifecyclemodel' ||
    normalized === 'lifecyclemodels' ||
    normalized === 'model' ||
    normalized === 'models'
  ) {
    return 'lifecyclemodel';
  }
  if (normalized === 'source' || normalized === 'sources') {
    return 'source';
  }
  if (
    normalized === 'unitgroup' ||
    normalized === 'unitgroups' ||
    normalized === 'unit-group' ||
    normalized === 'unit-groups'
  ) {
    return 'unitgroup';
  }
  throw new CliError(
    'Expected --type to be auto, contact, source, unitgroup, flowproperty, flow, process, or lifecyclemodel.',
    {
      code: 'DATASET_VALIDATE_TYPE_INVALID',
      exitCode: 2,
      details: value,
    },
  );
}

export function schemaForKind(
  kind: DatasetKind,
  schemas?: Partial<Record<DatasetKind, SafeParseSchema>>,
): { validator: string; schema: SafeParseSchema; createEntity: SdkValidationFactory | null } {
  if (schemas?.[kind]) {
    return {
      validator: 'injected',
      schema: schemas[kind],
      createEntity: null,
    };
  }

  const exportName = SCHEMA_EXPORTS[kind];
  const candidate = (tidasSdk as Record<string, unknown>)[exportName];
  if (
    !candidate ||
    typeof candidate !== 'object' ||
    typeof (candidate as SafeParseSchema).safeParse !== 'function'
  ) {
    throw new CliError(`${String(exportName)} is unavailable in @tiangong-lca/tidas-sdk.`, {
      code: 'DATASET_VALIDATE_SCHEMA_UNAVAILABLE',
      exitCode: 2,
      details: { type: kind },
    });
  }

  const factoryName = ENTITY_FACTORY_EXPORTS[kind];
  const createEntity = (tidasSdk as Record<string, unknown>)[factoryName];

  return {
    validator: `@tiangong-lca/tidas-sdk/${String(exportName)}`,
    schema:
      kind === 'process'
        ? withOptionalReviewReportReference(candidate as SafeParseSchema, 'processes')
        : (candidate as SafeParseSchema),
    createEntity:
      typeof createEntity === 'function' ? (createEntity as SdkValidationFactory) : null,
  };
}

function buildUnsupportedTypeReport(row: DatasetRowInput): DatasetValidateRowReport {
  return {
    index: row.index,
    id: row.id,
    version: row.version,
    type: row.kind,
    status: 'invalid',
    validator: null,
    issue_count: 1,
    issues: [
      {
        path: '<root>',
        message: 'Could not detect dataset type. Use --type or provide a recognized TIDAS wrapper.',
        code: 'dataset_type_unknown',
      },
    ],
  };
}

function validateRow(
  row: DatasetRowInput,
  requestedType: DatasetValidateType,
  schemas: Partial<Record<DatasetKind, SafeParseSchema>> | undefined,
  context: ProcessSemanticContext,
): DatasetValidateRowReport {
  const kind = requestedType === 'auto' ? row.kind : requestedType;
  if (!kind) {
    return buildUnsupportedTypeReport(row);
  }

  const { validator, schema, createEntity } = schemaForKind(kind, schemas);
  if (kind === 'process') {
    const result = validateProcessPayload(row.payload, schema, createEntity, context);
    return {
      index: row.index,
      id: row.id,
      version: row.version,
      type: kind,
      status: result.ok ? 'valid' : 'invalid',
      ...result,
    };
  }
  const outcome = validateSchemaWithDeepFallback(
    schema,
    structuredClone(row.payload),
    createEntity,
  );
  const requiredFieldIssues: DatasetValidateIssue[] = [];
  const contentIssues = collectDatasetContentIssues(row.payload, kind);
  const evidence = buildDatasetValidationLayers(
    row.payload,
    outcome,
    requiredFieldIssues,
    contentIssues,
  );
  if (outcome.success && requiredFieldIssues.length === 0 && contentIssues.length === 0) {
    return {
      index: row.index,
      id: row.id,
      version: row.version,
      type: kind,
      status: 'valid',
      validator,
      issue_count: 0,
      issues: [],
      ...evidence,
    };
  }

  const issues = [
    ...outcome.issues.map((issue) => ({
      path: normalizeIssuePath(issue.path),
      message: issue.message ?? 'Validation failed',
      code: issue.code ?? 'custom',
    })),
    ...requiredFieldIssues,
    ...contentIssues,
  ];

  return {
    index: row.index,
    id: row.id,
    version: row.version,
    type: kind,
    status: 'invalid',
    validator,
    issue_count: issues.length,
    issues,
    ...evidence,
  };
}

function buildFiles(outDir: string | null | undefined): DatasetValidateReport['files'] {
  if (!outDir) {
    return {
      report: null,
      valid_rows: null,
      invalid_rows: null,
    };
  }

  const resolved = path.resolve(outDir);
  return {
    report: path.join(resolved, 'outputs', 'validation-report.json'),
    valid_rows: path.join(resolved, 'outputs', 'valid-rows.jsonl'),
    invalid_rows: path.join(resolved, 'outputs', 'invalid-rows.jsonl'),
  };
}

function summarizeByType(rows: DatasetValidateRowReport[]): Record<DatasetKind, number> {
  return {
    contact: rows.filter((row) => row.type === 'contact').length,
    flow: rows.filter((row) => row.type === 'flow').length,
    flowproperty: rows.filter((row) => row.type === 'flowproperty').length,
    process: rows.filter((row) => row.type === 'process').length,
    lifecyclemodel: rows.filter((row) => row.type === 'lifecyclemodel').length,
    source: rows.filter((row) => row.type === 'source').length,
    unitgroup: rows.filter((row) => row.type === 'unitgroup').length,
  };
}

export async function runDatasetValidate(
  options: RunDatasetValidateOptions,
): Promise<DatasetValidateReport> {
  const requestedType = normalizeType(options.type);
  if (
    options.elementaryDirections &&
    isRecord(options.rawInput) &&
    Object.hasOwn(options.rawInput, 'processDataSet')
  ) {
    assertNoCompetingDatasetWrapper(options.rawInput, 'candidate');
  }
  const rows = materializeDatasetRows(options.inputPath, options.rawInput);
  const decodeForLocalChecks = (docs: readonly Record<string, unknown>[] | undefined) =>
    docs?.map((doc) => {
      if (!options.elementaryDirections) return doc;
      const decoded = normalizeEvidenceEnvelope(doc);
      return decoded.ambiguous ? doc : decoded.payload;
    });
  const localRefDocs = decodeForLocalChecks(options.referenceDocuments);
  const localFlowDocs = decodeForLocalChecks(options.flowDocuments);
  const suppliedFlowDocuments =
    localFlowDocs !== undefined
      ? distinctReferenceDocuments(localFlowDocs)
      : (localRefDocs ?? []).filter((document) => isRecord(document.flowDataSet));
  const reports = rows.map((row) => {
    const semanticContext = semanticContextFromInput(row.row);
    const flowDocuments =
      localFlowDocs !== undefined
        ? suppliedFlowDocuments
        : distinctReferenceDocuments([
            ...suppliedFlowDocuments,
            ...(semanticContext.flow_documents ?? []),
          ]);
    const elementaryDirectionContext: ProcessElementaryDirectionContext | undefined =
      options.elementaryDirections === true
        ? { enabled: true }
        : isRecord(options.elementaryDirections)
          ? {
              ...(options.elementaryDirections as ProcessElementaryDirectionContext),
              enabled: true,
            }
          : undefined;
    const report = validateRow(row, requestedType, options.schemas, {
      ...semanticContext,
      reference_documents: localRefDocs,
      ...(localFlowDocs !== undefined || flowDocuments.length > 0
        ? { flow_documents: flowDocuments }
        : {}),
    });
    if (report.type === 'process' || report.type === 'flow') {
      if (options.inventoryTriage instanceof Map) {
        const evidence = options.inventoryTriage.get(report.index);
        if (evidence) {
          report.inventory_triage = evaluateBoundNormalizedTriage({
            type: report.type,
            payloadIdentity: datasetIdentity({}, row.payload, report.type),
            outerIdentity: { id: row.id, version: row.version },
            evidence,
          });
        }
      } else if (isNormalizedTriageSelection(options.inventoryTriage)) {
        report.inventory_triage = evaluateBoundNormalizedTriage({
          type: report.type,
          payloadIdentity: datasetIdentity({}, row.payload, report.type),
          outerIdentity: { id: row.id, version: row.version },
          evidence: options.inventoryTriage.normalized,
        });
      } else if (options.inventoryTriage) {
        const extraOptions = isRecord(options.inventoryTriage) ? options.inventoryTriage : {};
        report.inventory_triage = analyzeTidasInventoryTriage({
          document: row.payload,
          referenceDocuments: options.referenceDocuments,
          ...extraOptions,
        });
      }
    }
    if (report.type === 'process' && elementaryDirectionContext) {
      const directionReport = analyzeElementaryFlowDirections({
        candidates: [
          {
            payload: row.row,
            ...(elementaryDirectionContext.expected_sha256
              ? { expectedSha256: elementaryDirectionContext.expected_sha256 }
              : {}),
            ...(elementaryDirectionContext.intended_roles
              ? { intendedRoles: elementaryDirectionContext.intended_roles }
              : {}),
            ...(elementaryDirectionContext.reviewed_decisions
              ? { reviewedDecisions: elementaryDirectionContext.reviewed_decisions }
              : {}),
          },
        ],
        flowDocuments: options.flowDocuments,
        referenceDocuments: options.referenceDocuments,
        scope: elementaryDirectionContext.scope ?? null,
        ...(elementaryDirectionContext.expected_rule_version
          ? { expectedRuleVersion: elementaryDirectionContext.expected_rule_version }
          : {}),
        ...(elementaryDirectionContext.expected_worker_contract_version
          ? {
              expectedWorkerContractVersion:
                elementaryDirectionContext.expected_worker_contract_version,
            }
          : {}),
        ...(elementaryDirectionContext.prior_report
          ? { priorReport: elementaryDirectionContext.prior_report }
          : {}),
      });
      report.elementary_flow_directions = directionReport;
      const hardIssues = directionReport.findings
        .filter(
          (finding) =>
            finding.category === 'candidate_semantic_defect' ||
            finding.category === 'background_conflict',
        )
        .map((finding) => {
          const primary = finding.locators[0]!;
          const pathLabel =
            finding.category === 'candidate_semantic_defect'
              ? (primary.exchangePath ?? 'processDataSet')
              : `scope:background/${primary.processId}@${primary.processVersion}${primary.exchangePath}`;
          return {
            path: pathLabel,
            message: finding.message,
            code: finding.code,
          };
        });
      if (hardIssues.length > 0) {
        report.status = 'invalid';
        report.issues = [...report.issues, ...hardIssues];
        report.issue_count = report.issues.length;
      } else if (directionReport.status !== 'ready') {
        report.status = 'invalid';
      }
      if (directionReport.status !== 'ready' && 'ok' in report) {
        (report as Record<string, unknown>).ok = false;
      }
    }
    return report;
  });
  const invalidRows = reports.filter((row) => row.status === 'invalid');
  const files = buildFiles(options.outDir);

  const report: DatasetValidateReport = {
    generated_at_utc: (options.now ?? new Date()).toISOString(),
    input_path: path.resolve(options.inputPath),
    requested_type: requestedType,
    status: invalidRows.length > 0 ? 'completed_with_failures' : 'completed',
    counts: {
      total: reports.length,
      valid: reports.length - invalidRows.length,
      invalid: invalidRows.length,
      by_type: summarizeByType(reports),
    },
    files,
    rows: reports,
  };

  if (files.report) {
    writeJsonArtifact(files.report, report);
  }
  if (files.valid_rows) {
    writeJsonLinesArtifact(
      files.valid_rows,
      rows.filter((_, index) => reports[index]?.status === 'valid').map((row) => row.row),
    );
  }
  if (files.invalid_rows) {
    writeJsonLinesArtifact(
      files.invalid_rows,
      rows.flatMap((row, index) =>
        reports[index]?.status === 'invalid'
          ? [
              {
                row: row.row,
                validation: reports[index],
              },
            ]
          : [],
      ),
    );
  }

  return report;
}

export const __testInternals = {
  ENTITY_FACTORY_EXPORTS,
  SCHEMA_EXPORTS,
  collectImportContentIssues,
  normalizeType,
  schemaForKind,
  validateRow,
};
