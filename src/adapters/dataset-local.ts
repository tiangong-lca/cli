import * as sdk from '@tiangong-lca/tidas-sdk';
import {
  datasetKinds,
  requireContent,
  type DatasetType,
  type JsonObject,
  type DatasetPorts,
} from '../application/dataset-types.js';
import { readDatasetContract } from '../lib/dataset/contract.js';
import { runDatasetValidate } from '../lib/dataset/validate.js';
import type { ProcessElementaryDirectionContext } from '../lib/validation/process-semantic-validation.js';
import {
  validateSchemaWithDeepFallback,
  type SafeParseSchema,
  type SdkValidationFactory,
} from '../lib/validation/tidas-sdk-validation.js';
import {
  analyzeInventoryTriage,
  analyzeTidasInventoryTriage,
  isNormalizedTriageSelection,
  type NormalizedTriageSelection,
  type TidasInventoryTriageRunOptions,
} from '../lib/validation/inventory-triage.js';

const schemas = {
  flow: 'Flow',
  process: 'Process',
  model: 'LifeCycleModel',
  source: 'Source',
  contact: 'Contact',
  flowproperty: 'FlowProperty',
  unitgroup: 'UnitGroup',
  lciamethod: 'LCIAMethod',
} as const;
export const datasetContract: DatasetPorts['contract'] = async (type, include) => {
  const loaded = await readDatasetContract(datasetKinds[type], include.join(','));
  const pack = loaded.pack;
  return {
    source: loaded.source,
    manifest: pack.manifest,
    components: {
      schema: pack.schemaText ?? null,
      methodology: pack.methodologyText ?? null,
      ruleset: pack.runtimeRuleset ?? null,
    },
    unavailable: include.filter(
      (key) =>
        ({
          schema: pack.schemaText,
          methodology: pack.methodologyText,
          ruleset: pack.runtimeRuleset,
        })[key as 'schema'] == null,
    ),
  };
};
export const datasetValidation = async (
  type: DatasetType,
  content: JsonObject,
  checks: string[],
  referenceDocuments?: JsonObject[],
  flowDocuments?: JsonObject[],
  extras?: {
    inventoryTriage?: NormalizedTriageSelection | TidasInventoryTriageRunOptions | boolean;
    elementaryDirections?: ProcessElementaryDirectionContext | boolean;
  },
): Promise<JsonObject> => {
  const inventoryTriage = extras?.inventoryTriage;
  const elementaryDirections = extras?.elementaryDirections;
  requireContent(type, content);
  if (checks.includes('business') && type !== 'lciamethod') {
    const report = await runDatasetValidate({
      inputPath: '<content>',
      type: datasetKinds[type],
      rawInput: content,
      referenceDocuments,
      ...(flowDocuments !== undefined ? { flowDocuments } : {}),
      ...(inventoryTriage ? { inventoryTriage } : {}),
      ...(elementaryDirections ? { elementaryDirections } : {}),
    });
    const row = report.rows[0]!;
    const layers = row.validation_layers!;
    const unresolvedAnnualCodes = [
      'annual_volume_reference_unresolved',
      'annual_supply_or_production_volume_not_annualized',
    ];
    const unresolvedAnnualOnly =
      row.annual_volume?.status === 'unresolved' &&
      layers.authoring_evidence.issues.every((issue) => unresolvedAnnualCodes.includes(issue.code));
    const directionReport = row.elementary_flow_directions;
    const hardFailed =
      layers.schema.status === 'failed' ||
      layers.content.status === 'failed' ||
      (layers.authoring_evidence.status === 'failed' && !unresolvedAnnualOnly) ||
      row.flow_reference_names?.status === 'failed' ||
      row.allocation_semantics?.status === 'failed' ||
      row.allocation_semantics?.coverage.some(({ status }) => status === 'invalid') === true ||
      (directionReport !== undefined &&
        (directionReport.counts.candidateSemanticDefects > 0 ||
          directionReport.counts.backgroundConflicts > 0));
    const incomplete =
      !hardFailed &&
      (row.flow_reference_names?.status === 'unresolved' ||
        row.allocation_semantics?.status === 'unresolved' ||
        unresolvedAnnualOnly ||
        (directionReport !== undefined && directionReport.status !== 'ready'));
    return {
      ...row,
      ...('ok' in row ? { ok: !hardFailed && !incomplete } : {}),
      status: hardFailed ? 'failed' : incomplete ? 'incomplete' : 'passed',
      checks,
      notChecked: [
        'remote_references',
        ...(row.flow_reference_names?.status === 'unresolved'
          ? ['process_exchange_flow_reference_names']
          : []),
        ...(row.allocation_semantics?.status === 'unresolved'
          ? ['process_allocation_semantics']
          : []),
        ...(directionReport !== undefined ? ['publication_reference_closure'] : []),
        ...(directionReport !== undefined && !directionReport.completeness.scopeEvaluated
          ? ['elementary_flow_direction_scope']
          : []),
      ],
    };
  }
  const exports = sdk as unknown as Record<string, unknown>;
  const parsed = validateSchemaWithDeepFallback(
    exports[`${schemas[type]}Schema`] as SafeParseSchema,
    structuredClone(content),
    exports[`create${schemas[type]}`] as SdkValidationFactory,
  );
  const triage =
    inventoryTriage && (type === 'process' || type === 'flow')
      ? isNormalizedTriageSelection(inventoryTriage)
        ? analyzeInventoryTriage(inventoryTriage.normalized)
        : analyzeTidasInventoryTriage({
            document: content,
            referenceDocuments,
            ...(typeof inventoryTriage === 'object' ? inventoryTriage : {}),
          })
      : undefined;
  return {
    status: parsed.success ? 'passed' : 'failed',
    validator: `@tiangong-lca/tidas-sdk/${schemas[type]}Schema`,
    checks,
    issues: parsed.success ? [] : parsed.issues,
    ...(triage ? { inventory_triage: triage } : {}),
    notChecked: [
      'business',
      'remote_references',
      ...(type === 'process' ? ['process_exchange_flow_reference_names'] : []),
    ],
  };
};
