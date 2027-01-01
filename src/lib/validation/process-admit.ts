import { existsSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { CliError } from '../../shared/errors.js';
import {
  datasetIdentity,
  detectDatasetKind,
  forEachDatasetRowInput,
  isRecord,
  unwrapDatasetPayload,
  type JsonObject,
} from '../dataset/local.js';
import { sha256Json } from '../platform/canonical-json-hash.js';
import { readJsonInput } from '../platform/io.js';
import { PROCESS_UNKNOWN_ANNUAL_POLICY } from './process-annual-projection.js';
import {
  distinctReferenceDocuments,
  suppliedFlowNameEvidence,
} from './process-flow-reference-names.js';
import { validateProcessPayload } from './process-payload-validation.js';
import { semanticContextFromInput } from './process-semantic-validation.js';

export const PROCESS_ADMIT_SCHEMA = 'tiangong.cli.process-admit.v1' as const;

export type ProcessAdmitIssue = {
  layer:
    | 'schema'
    | 'content_hygiene'
    | 'authoring_evidence'
    | 'multilingual'
    | 'flow_reference_names'
    | 'allocation_semantics'
    | 'annual_volume'
    | 'batch_collision';
  code: string;
  path: string;
  message: string;
};

export type ProcessAdmitItemReport = {
  index: number;
  source: string;
  id: string | null;
  version: string | null;
  payloadSha256: string;
  status: 'admitted' | 'admitted_with_unknown_annual' | 'incomplete' | 'rejected';
  ruleVerification: boolean;
  annualVolumePolicy: typeof PROCESS_UNKNOWN_ANNUAL_POLICY | null;
  checks: {
    schema: 'passed' | 'failed';
    contentHygiene: 'passed' | 'failed';
    authoringEvidence: 'passed' | 'failed';
    multilingual: 'passed' | 'failed';
    flowReferenceNames: 'passed' | 'unresolved' | 'failed';
    allocationSemantics: 'passed' | 'unresolved' | 'failed';
    annualVolume: 'passed' | 'accepted_unknown' | 'unresolved' | 'not_applicable' | 'failed';
    batchCollision: 'passed' | 'failed';
  };
  issueCount: number;
  issues: ProcessAdmitIssue[];
};

export type ProcessAdmitReport = {
  schemaVersion: typeof PROCESS_ADMIT_SCHEMA;
  mode: 'offline';
  networkUsed: false;
  policy: {
    allowUnknownAnnual: boolean;
    unknownAnnualPolicy: typeof PROCESS_UNKNOWN_ANNUAL_POLICY | null;
  };
  inputPath: string;
  referenceDocumentCount: number;
  status: 'passed' | 'incomplete' | 'failed';
  counts: {
    total: number;
    admitted: number;
    admittedWithUnknownAnnual: number;
    incomplete: number;
    rejected: number;
    duplicateIdentityVersions: number;
    totalIssues: number;
  };
  collisions: {
    duplicateIdentityVersions: Array<{ id: string; version: string; sources: string[] }>;
    sameIdMultipleVersions: Array<{ id: string; versions: string[]; sources: string[] }>;
  };
  items: ProcessAdmitItemReport[];
};

export type RunProcessAdmitOptions = {
  inputPath: string;
  referenceDocumentsPath?: string | null;
  allowUnknownAnnual?: boolean;
};

function collectJsonFiles(targetPath: string, emptyCode: string): string[] {
  const resolved = path.resolve(targetPath);
  if (!existsSync(resolved)) {
    throw new CliError(`Input path not found: ${resolved}`, {
      code: 'INPUT_NOT_FOUND',
      exitCode: 2,
    });
  }
  if (!statSync(resolved).isDirectory()) {
    return [resolved];
  }
  const files: string[] = [];
  const visit = (directory: string): void => {
    const entries = readdirSync(directory, { withFileTypes: true }).sort((left, right) =>
      left.name.localeCompare(right.name),
    );
    for (const entry of entries) {
      const fullPath = path.join(directory, entry.name);
      if (entry.isDirectory()) {
        visit(fullPath);
      } else if (entry.isFile() && /\.(?:json|jsonl)$/iu.test(entry.name)) {
        files.push(fullPath);
      }
    }
  };
  visit(resolved);
  if (files.length === 0) {
    throw new CliError(`Input directory contains no .json or .jsonl files: ${resolved}`, {
      code: emptyCode,
      exitCode: 2,
    });
  }
  return files;
}

function loadReferenceDocuments(referencePath: string): JsonObject[] {
  const files = collectJsonFiles(referencePath, 'ANNUAL_REFERENCE_INPUT_INVALID');
  const documents: JsonObject[] = [];
  for (const file of files) {
    if (file.toLowerCase().endsWith('.jsonl')) {
      forEachDatasetRowInput(file, (row) => {
        documents.push(row);
      });
      continue;
    }
    const parsed = readJsonInput(file);
    if (isRecord(parsed) && Array.isArray(parsed.documents)) {
      if (parsed.documents.some((entry) => !isRecord(entry))) {
        throw new CliError(
          'Reference documents file must contain JSON objects under {documents: [...]}.',
          { code: 'ANNUAL_REFERENCE_INPUT_INVALID', exitCode: 2 },
        );
      }
      documents.push(...(parsed.documents as JsonObject[]));
    } else if (Array.isArray(parsed)) {
      if (parsed.some((entry) => !isRecord(entry))) {
        throw new CliError('Reference documents array must contain JSON objects.', {
          code: 'ANNUAL_REFERENCE_INPUT_INVALID',
          exitCode: 2,
        });
      }
      documents.push(...(parsed as JsonObject[]));
    } else if (isRecord(parsed)) {
      documents.push(parsed);
    } else {
      throw new CliError(
        'Reference documents must be JSON objects, an array, or {documents: [...]}.',
        {
          code: 'ANNUAL_REFERENCE_INPUT_INVALID',
          exitCode: 2,
        },
      );
    }
  }
  return documents;
}

export function runProcessAdmit(options: RunProcessAdmitOptions): ProcessAdmitReport {
  const resolvedInput = path.resolve(options.inputPath);
  const inputFiles = collectJsonFiles(resolvedInput, 'ADMIT_INPUT_EMPTY');
  const allowUnknownAnnual = options.allowUnknownAnnual === true;
  const referenceDocuments = options.referenceDocumentsPath
    ? distinctReferenceDocuments(loadReferenceDocuments(options.referenceDocumentsPath))
    : [];
  const flowDocuments = referenceDocuments.filter((doc) => isRecord(doc.flowDataSet));
  const flowNameEvidence = suppliedFlowNameEvidence(flowDocuments);

  const items: ProcessAdmitItemReport[] = [];
  let itemIndex = 0;

  for (const file of inputFiles) {
    const fileStartIndex = items.length;
    const rowCount = forEachDatasetRowInput(file, (row, rowIndex) => {
      const source = `${file}#${rowIndex}`;
      const payload = unwrapDatasetPayload(row);
      const kind = detectDatasetKind(row);
      const identity = datasetIdentity(row, payload, kind);
      const payloadSha256 = sha256Json(payload);

      if (kind !== 'process') {
        items.push({
          index: itemIndex++,
          source,
          id: identity.id,
          version: identity.version,
          payloadSha256,
          status: 'rejected',
          ruleVerification: false,
          annualVolumePolicy: null,
          checks: {
            schema: 'failed',
            contentHygiene: 'passed',
            authoringEvidence: 'failed',
            multilingual: 'passed',
            flowReferenceNames: 'unresolved',
            allocationSemantics: 'unresolved',
            annualVolume: 'not_applicable',
            batchCollision: 'passed',
          },
          issueCount: 1,
          issues: [
            {
              layer: 'schema',
              code: 'process_wrapper_required',
              path: '<root>',
              message: 'Expected a TIDAS processDataSet JSON object.',
            },
          ],
        });
        return;
      }

      const semanticContext = semanticContextFromInput(row);
      const mergedFlows = distinctReferenceDocuments([
        ...flowDocuments,
        ...(semanticContext.flow_documents ?? []),
      ]);
      const mergedEvidence = suppliedFlowNameEvidence(mergedFlows);
      const validation = validateProcessPayload(
        payload,
        undefined,
        undefined,
        {
          ...semanticContext,
          reference_documents: referenceDocuments,
          ...(mergedFlows.length > 0 ? { flow_documents: mergedFlows } : {}),
          allow_unknown_annual: allowUnknownAnnual,
        },
        mergedEvidence.length > 0 ? mergedEvidence : flowNameEvidence,
      );

      const layers = validation.validation_layers!;
      const annual = validation.annual_volume!;
      const allocation = validation.allocation_semantics!;
      const flowNames = validation.flow_reference_names;
      const annualIssueKeys = new Set(
        annual.issues.map((issue) => `${issue.code}\u0000${issue.path}`),
      );
      const issues: ProcessAdmitIssue[] = [
        ...layers.schema.issues.map((issue) => ({ layer: 'schema' as const, ...issue })),
        ...layers.content.issues.map((issue) => ({ layer: 'content_hygiene' as const, ...issue })),
        ...layers.authoring_evidence.issues
          .filter((issue) => !annualIssueKeys.has(`${issue.code}\u0000${issue.path}`))
          .map((issue) => ({ layer: 'authoring_evidence' as const, ...issue })),
        ...layers.multilingual.issues.map((issue) => ({
          layer: 'multilingual' as const,
          ...issue,
        })),
        ...annual.issues.map((issue) => ({ layer: 'annual_volume' as const, ...issue })),
        ...allocation.issues.map((issue) => ({ layer: 'allocation_semantics' as const, ...issue })),
        ...(flowNames.status !== 'passed'
          ? flowNames.issues.map((issue) => ({
              layer: 'flow_reference_names' as const,
              code: issue.code,
              path: issue.path,
              message: issue.message,
            }))
          : []),
      ];

      let batchCollision: 'passed' | 'failed' = 'passed';
      if (!identity.id || !identity.version) {
        batchCollision = 'failed';
        issues.push({
          layer: 'batch_collision',
          code: 'process_identity_missing',
          path: 'processDataSet',
          message: 'Process dataset must declare non-empty UUID and dataSetVersion.',
        });
      }

      const hardFailed =
        layers.schema.status === 'failed' ||
        layers.content.status === 'failed' ||
        layers.authoring_evidence.status === 'failed' ||
        layers.multilingual.status === 'failed' ||
        flowNames.status === 'failed' ||
        allocation.status === 'failed' ||
        annual.status === 'failed' ||
        batchCollision === 'failed';
      const incomplete =
        !hardFailed &&
        (flowNames.status === 'unresolved' ||
          allocation.status === 'unresolved' ||
          annual.status === 'unresolved');
      const usedUnknownAnnual = annual.status === 'accepted_unknown';

      const status: ProcessAdmitItemReport['status'] = hardFailed
        ? 'rejected'
        : incomplete
          ? 'incomplete'
          : usedUnknownAnnual
            ? 'admitted_with_unknown_annual'
            : 'admitted';

      items.push({
        index: itemIndex++,
        source,
        id: identity.id,
        version: identity.version,
        payloadSha256,
        status,
        ruleVerification: status === 'admitted',
        annualVolumePolicy: usedUnknownAnnual ? PROCESS_UNKNOWN_ANNUAL_POLICY : null,
        checks: {
          schema: layers.schema.status,
          contentHygiene: layers.content.status,
          authoringEvidence: layers.authoring_evidence.status,
          multilingual: layers.multilingual.status,
          flowReferenceNames: flowNames.status,
          allocationSemantics: allocation.status,
          annualVolume: annual.status,
          batchCollision,
        },
        issueCount: issues.length,
        issues,
      });
    });
    if (rowCount === 1) {
      items[fileStartIndex]!.source = inputFiles.length === 1 ? resolvedInput : file;
    }
  }

  const byIdentityVersion = new Map<string, ProcessAdmitItemReport[]>();
  const byId = new Map<string, ProcessAdmitItemReport[]>();
  for (const item of items) {
    if (item.issues.some((issue) => issue.code === 'process_wrapper_required')) continue;
    if (item.id && item.version) {
      const pairKey = `${item.id}\u0000${item.version}`;
      const pairGroup = byIdentityVersion.get(pairKey) ?? [];
      pairGroup.push(item);
      byIdentityVersion.set(pairKey, pairGroup);
    }
    if (item.id) {
      const idGroup = byId.get(item.id) ?? [];
      idGroup.push(item);
      byId.set(item.id, idGroup);
    }
  }

  const duplicateIdentityVersions: ProcessAdmitReport['collisions']['duplicateIdentityVersions'] =
    [];
  for (const group of byIdentityVersion.values()) {
    if (group.length < 2) continue;
    const { id, version } = group[0]!;
    const sources = group.map((entry) => entry.source);
    duplicateIdentityVersions.push({ id: id!, version: version!, sources });
    for (const item of group) {
      item.checks.batchCollision = 'failed';
      item.status = 'rejected';
      item.ruleVerification = false;
      item.issues.push({
        layer: 'batch_collision',
        code: 'batch_duplicate_identity_version',
        path: 'processDataSet',
        message: `Duplicate process identity ${id}@${version} appears ${group.length} times in batch.`,
      });
      item.issueCount = item.issues.length;
    }
  }

  const sameIdMultipleVersions: ProcessAdmitReport['collisions']['sameIdMultipleVersions'] = [];
  for (const [id, group] of byId.entries()) {
    const versions = [
      ...new Set(group.map((entry) => entry.version).filter(Boolean) as string[]),
    ].sort((left, right) => left.localeCompare(right));
    if (versions.length > 1) {
      sameIdMultipleVersions.push({
        id,
        versions,
        sources: group.map((entry) => entry.source),
      });
    }
  }

  const counts = {
    total: items.length,
    admitted: items.filter((item) => item.status === 'admitted').length,
    admittedWithUnknownAnnual: items.filter(
      (item) => item.status === 'admitted_with_unknown_annual',
    ).length,
    incomplete: items.filter((item) => item.status === 'incomplete').length,
    rejected: items.filter((item) => item.status === 'rejected').length,
    duplicateIdentityVersions: duplicateIdentityVersions.length,
    totalIssues: items.reduce((sum, item) => sum + item.issueCount, 0),
  };

  return {
    schemaVersion: PROCESS_ADMIT_SCHEMA,
    mode: 'offline',
    networkUsed: false,
    policy: {
      allowUnknownAnnual,
      unknownAnnualPolicy: allowUnknownAnnual ? PROCESS_UNKNOWN_ANNUAL_POLICY : null,
    },
    inputPath: resolvedInput,
    referenceDocumentCount: referenceDocuments.length,
    status: counts.rejected > 0 ? 'failed' : counts.incomplete > 0 ? 'incomplete' : 'passed',
    counts,
    collisions: {
      duplicateIdentityVersions,
      sameIdMultipleVersions,
    },
    items,
  };
}
