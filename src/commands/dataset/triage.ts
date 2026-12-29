import {
  TRIAGE_RUN_OPTION_KEYS,
  canonicalTriageSubjectIdentity,
  extractTidasTriageRunOptions,
  validateNormalizedTriageInput,
} from '../../lib/validation/inventory-triage.js';
import {
  isObject,
  object,
  text,
  type DatasetType,
  type DatasetValidateExtras,
  type JsonObject,
} from '../../application/dataset-types.js';
import { assertSeparateCommandFiles } from '../../shared/command-files.js';
import { CommandInputError, type CommandResult } from '../../shared/command-result.js';

export function assertValidateInventoryTriageFlags(
  type: DatasetType,
  checks: string[],
  inventoryTriageFlag: boolean,
  triageInputPath: string | undefined,
): void {
  if (triageInputPath && !inventoryTriageFlag)
    throw new CommandInputError(
      'TRIAGE_INPUT_INVALID',
      '--inventory-triage-input requires --inventory-triage.',
    );
  if (inventoryTriageFlag && type !== 'process' && type !== 'flow')
    throw new CommandInputError(
      'CAPABILITY_UNSUPPORTED',
      '--inventory-triage is supported only for process and flow validation.',
    );
  if (inventoryTriageFlag && !checks.includes('schema') && !checks.includes('business'))
    throw new CommandInputError(
      'CHECKS_UNSUPPORTED',
      '--inventory-triage requires local schema or business checks.',
    );
}

export async function resolveValidateReferencesAndTriage(input: {
  type: DatasetType;
  checks: string[];
  canonicalContent: JsonObject;
  inventoryTriageFlag: boolean;
  triageInputPath: string | undefined;
  referenceDocumentsFlag: unknown;
  outputPath: string | undefined;
  readInput: (inputPath: string) => JsonObject | Promise<JsonObject>;
}): Promise<{
  referenceDocuments: JsonObject[] | undefined;
  inventoryTriageOption: JsonObject | boolean | undefined;
}> {
  let referenceDocuments: JsonObject[] | undefined;
  let inventoryTriageOption: JsonObject | boolean | undefined = input.inventoryTriageFlag
    ? true
    : undefined;
  if (input.triageInputPath) {
    if (input.outputPath) assertSeparateCommandFiles(input.outputPath, input.triageInputPath);
    const triagePayload = await input.readInput(input.triageInputPath);
    const triageKeys = Object.keys(triagePayload);
    if (triageKeys.length !== 1 || triagePayload.normalized === undefined)
      throw new CommandInputError(
        'TRIAGE_INPUT_INVALID',
        '--inventory-triage-input must be a JSON object with only a "normalized" InventoryTriageInput field.',
      );
    const normalized = validateNormalizedTriageInput(
      input.type as 'process' | 'flow',
      triagePayload.normalized,
    );
    const canonicalIdentity = canonicalTriageSubjectIdentity(
      input.type as 'process' | 'flow',
      input.canonicalContent,
    );
    if (
      normalized.subject.id !== canonicalIdentity.id ||
      normalized.subject.version !== canonicalIdentity.version
    )
      throw new CommandInputError(
        'TRIAGE_INPUT_INVALID',
        'Normalized inventory triage subject id and version must match the canonical candidate dataset.',
      );
    inventoryTriageOption = { normalized };
  }
  if (input.referenceDocumentsFlag !== undefined) {
    if (input.outputPath)
      assertSeparateCommandFiles(input.outputPath, String(input.referenceDocumentsFlag));
    const refPayload = await input.readInput(
      text(input.referenceDocumentsFlag, '--reference-documents'),
    );
    const supplied = refPayload.documents;
    const allowedForRefs =
      (input.type === 'process' && input.checks.includes('business')) || input.inventoryTriageFlag;
    if (!allowedForRefs || !Array.isArray(supplied) || supplied.some((x) => !isObject(x)))
      throw new CommandInputError(
        'ANNUAL_REFERENCE_INPUT_INVALID',
        'Process business validation or --inventory-triage accepts --reference-documents as {documents: [...]} of exact Flow, FlowProperty and UnitGroup datasets.',
      );
    referenceDocuments = supplied as JsonObject[];
    if (input.inventoryTriageFlag) {
      for (const key of Object.keys(refPayload)) {
        if (key !== 'documents' && !TRIAGE_RUN_OPTION_KEYS.has(key)) {
          throw new CommandInputError(
            'TRIAGE_INPUT_INVALID',
            `Unsupported triage option "${key}" in --reference-documents. Use --inventory-triage-input for normalized evidence.`,
          );
        }
      }
      const extra = extractTidasTriageRunOptions(refPayload);
      if (Object.keys(extra).length > 0) {
        if (input.triageInputPath)
          throw new CommandInputError(
            'TRIAGE_INPUT_INVALID',
            'Raw triage options in --reference-documents cannot be combined with --inventory-triage-input.',
          );
        inventoryTriageOption = extra as JsonObject;
      }
    }
  }
  return { referenceDocuments, inventoryTriageOption };
}

export function applyInventoryTriageResult(type: DatasetType, value: CommandResult): void {
  const triage = object(value.data.triage, 'triage');
  if (value.data.applyRejected === true) {
    value.status = 'failed';
    value.outcome = 'triage_apply_rejected';
    value.summary = `Inventory triage hint application rejected (${String(value.data.reason)}); no dataset was mutated.`;
    value.error = {
      category: 'precondition',
      code: 'TRIAGE_PREIMAGE_FAILED',
      message: value.summary,
    };
  } else if (value.data.hintsApplied === true) {
    value.outcome = 'triage_hints_applied';
    value.summary = `Applied ${String(value.data.appliedFindingCount)} deterministic inventory triage hint(s) (${String(value.data.appliedOperations)} operation(s)) locally; remote dataset was not saved.`;
  } else if (value.data.reason === 'no_deterministic_hints') {
    value.outcome = 'triage_no_deterministic_hints';
    value.summary = `${type} inventory triage (${String(triage.state)}): no deterministic fix hints to apply; document unchanged.`;
  } else {
    value.outcome = 'triage_completed';
    value.summary = `${type} inventory triage completed (${String(triage.state)}); read-only diagnostic performed no save.`;
  }
  value.completeness = {
    scope: 'local_inventory_triage',
    contract: String(triage.contract),
    networkUsed: false,
    truncated: false,
  };
}

export function buildValidateExtras(
  inventoryTriage: JsonObject | boolean | undefined,
  elementaryDirections: JsonObject | boolean | undefined,
): DatasetValidateExtras | undefined {
  if (inventoryTriage === undefined && elementaryDirections === undefined) return undefined;
  return {
    ...(inventoryTriage !== undefined ? { inventoryTriage } : {}),
    ...(elementaryDirections !== undefined ? { elementaryDirections } : {}),
  };
}
