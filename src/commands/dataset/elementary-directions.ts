import {
  assertNoCompetingDatasetWrapper,
  parseElementaryDirectionBindings,
  parseElementaryFlowDirectionScope,
  validateEvidenceEnvelopeList,
} from '../../lib/validation/elementary-flow-direction.js';
import { object, type DatasetType, type JsonObject } from '../../application/dataset-types.js';
import { assertSeparateCommandFiles } from '../../shared/command-files.js';
import { CommandInputError, type CommandResult } from '../../shared/command-result.js';

export interface ValidateElementaryDirectionInput {
  type: DatasetType;
  checks: string[];
  canonicalContent: JsonObject;
  referenceDocuments: JsonObject[] | undefined;
  elementaryDirectionsFlag: boolean;
  elementaryScopePath: string | undefined;
  elementaryBindingsPath: string | undefined;
  outputPath: string | undefined;
  readInput: (inputPath: string) => JsonObject | Promise<JsonObject>;
}

export function assertValidateElementaryDirectionFlags(
  type: DatasetType,
  checks: string[],
  elementaryDirectionsFlag: boolean,
  elementaryScopePath: string | undefined,
  elementaryBindingsPath: string | undefined,
): void {
  if ((elementaryScopePath || elementaryBindingsPath) && !elementaryDirectionsFlag)
    throw new CommandInputError(
      'ELEMENTARY_DIRECTION_INPUT_INVALID',
      '--elementary-direction-scope and --elementary-direction-bindings require --elementary-directions.',
    );
  if (elementaryDirectionsFlag && type !== 'process')
    throw new CommandInputError(
      'CAPABILITY_UNSUPPORTED',
      '--elementary-directions is supported only for process validation.',
    );
  if (elementaryDirectionsFlag && !checks.includes('business'))
    throw new CommandInputError(
      'CHECKS_UNSUPPORTED',
      '--elementary-directions requires business in --checks.',
    );
  if (elementaryDirectionsFlag && checks.includes('references'))
    throw new CommandInputError(
      'CHECKS_UNSUPPORTED',
      '--elementary-directions is strictly offline and cannot be combined with remote references checks.',
    );
}

export async function resolveValidateElementaryDirections(
  input: ValidateElementaryDirectionInput,
): Promise<JsonObject | boolean | undefined> {
  if (!input.elementaryDirectionsFlag) return undefined;
  assertNoCompetingDatasetWrapper(input.canonicalContent, 'candidate');
  if (input.referenceDocuments !== undefined) {
    validateEvidenceEnvelopeList(input.referenceDocuments, 'referenceDocuments');
  }
  if (!input.elementaryScopePath && !input.elementaryBindingsPath) return true;
  const context: JsonObject = { enabled: true };
  if (input.elementaryScopePath) {
    if (input.outputPath) assertSeparateCommandFiles(input.outputPath, input.elementaryScopePath);
    context.scope = parseElementaryFlowDirectionScope(
      await input.readInput(input.elementaryScopePath),
    );
  }
  if (input.elementaryBindingsPath) {
    if (input.outputPath)
      assertSeparateCommandFiles(input.outputPath, input.elementaryBindingsPath);
    Object.assign(
      context,
      parseElementaryDirectionBindings(await input.readInput(input.elementaryBindingsPath)),
    );
  }
  return context;
}

export function applyElementaryDirectionCheckResult(value: CommandResult): void {
  const counts = object(value.data.counts, 'direction counts');
  const readiness = String(value.data.calculationReadiness);
  const completeness = object(value.data.completeness, 'direction completeness');
  const scopeIdentity = object(value.data.scopeIdentity, 'direction scope');
  if (value.data.status === 'ready') {
    value.outcome = 'elementary_directions_ready';
    value.summary = `Elementary-flow direction check ready across ${String(completeness.candidateCount)} candidate(s) and ${String(completeness.backgroundProcessCount)} background process(es); publication reference closure remains separate.`;
  } else if (
    Number(counts.candidateSemanticDefects) > 0 ||
    Number(counts.backgroundConflicts) > 0
  ) {
    value.status = 'failed';
    value.outcome = readiness;
    value.summary = `Elementary-flow direction check blocked (${readiness}): ${String(counts.candidateSemanticDefects)} candidate defect(s), ${String(counts.backgroundConflicts)} background conflict(s).`;
    value.error = {
      category: 'precondition',
      code: 'ELEMENTARY_FLOW_DIRECTION_BLOCKED',
      message: value.summary,
    };
  } else {
    value.status = 'partial';
    value.outcome = readiness;
    value.summary = `Elementary-flow direction check incomplete (${readiness}): ${String(counts.unresolvedSemantics)} unresolved semantic(s), ${String(counts.scanIncompleteness)} incompleteness finding(s).`;
  }
  value.completeness = {
    scope: String(scopeIdentity.scopeKind),
    ruleVersion: String(value.data.ruleVersion),
    workerContractVersion: String(value.data.workerContractVersion),
    complete: completeness.complete === true,
    scopeEvaluated: completeness.scopeEvaluated === true,
    publicationReferenceClosureChecked: false,
    networkUsed: false,
    truncated: false,
  };
}
