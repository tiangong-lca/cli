import { CommandInputError } from '../shared/command-result.js';
import type { CommandResult } from '../shared/command-result.js';

export const datasetTypes = [
  'flow',
  'process',
  'model',
  'source',
  'contact',
  'flowproperty',
  'unitgroup',
  'lciamethod',
] as const;
export type DatasetType = (typeof datasetTypes)[number];
export type JsonObject = Record<string, unknown>;
export const datasetKinds = {
  flow: 'flow',
  process: 'process',
  model: 'lifecyclemodel',
  source: 'source',
  contact: 'contact',
  flowproperty: 'flowproperty',
  unitgroup: 'unitgroup',
  lciamethod: 'lciamethod',
} as const;
export const datasetTables = {
  flow: 'flows',
  process: 'processes',
  model: 'lifecyclemodels',
  source: 'sources',
  contact: 'contacts',
  flowproperty: 'flowproperties',
  unitgroup: 'unitgroups',
  lciamethod: 'lciamethods',
} as const;
export const datasetWrappers = {
  flow: 'flowDataSet',
  process: 'processDataSet',
  model: 'lifeCycleModelDataSet',
  source: 'sourceDataSet',
  contact: 'contactDataSet',
  flowproperty: 'flowPropertyDataSet',
  unitgroup: 'unitGroupDataSet',
  lciamethod: 'LCIAMethodDataSet',
} as const;
export const editableTypes: readonly DatasetType[] = [
  'flow',
  'process',
  'model',
  'source',
  'contact',
];
export function isObject(value: unknown): value is JsonObject {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}
export function object(value: unknown, label: string): JsonObject {
  if (!isObject(value))
    throw new CommandInputError('OBJECT_REQUIRED', `${label} must be a JSON object.`);
  return value;
}
export function text(value: unknown, label: string): string {
  if (typeof value !== 'string' || !value.trim())
    throw new CommandInputError('VALUE_REQUIRED', `${label} must be a non-empty string.`);
  return value.trim();
}
export function requireContent(type: DatasetType, value: unknown): JsonObject {
  const content = object(value, 'content');
  object(content[datasetWrappers[type]], datasetWrappers[type]);
  return content;
}
export type DatasetSummaryRecord = {
  type: DatasetType;
  id: string;
  version: string;
  modifiedAt: string | null;
  stateCode: number | null;
  owner: string | null;
  content?: JsonObject;
  modelGraph?: JsonObject;
  model_id?: string | null;
  model_version?: string | null;
};
export type DatasetRecord = DatasetSummaryRecord & {
  content: JsonObject;
};
export type DatasetQuery = {
  id?: string;
  version?: string;
  owner?: string;
  state?: number;
  limit: number;
  offset: number;
  includeContent?: boolean;
  omitExactCount?: boolean;
};
export type DatasetPage<RecordType extends DatasetSummaryRecord = DatasetRecord> = {
  records: RecordType[];
  total: number | null;
  hasMore?: boolean | null;
  environment: string;
};
export type DatasetRead = {
  (
    type: DatasetType,
    query: DatasetQuery & { includeContent: false },
  ): Promise<DatasetPage<DatasetSummaryRecord>>;
  (
    type: DatasetType,
    query: DatasetQuery & { includeContent?: true },
  ): Promise<DatasetPage<DatasetRecord>>;
  (type: DatasetType, query: DatasetQuery): Promise<DatasetPage<DatasetSummaryRecord>>;
};
export type DatasetAction =
  | 'get'
  | 'list'
  | 'versions'
  | 'search'
  | 'contract'
  | 'list-references'
  | 'validate'
  | 'diff'
  | 'patch'
  | 'translations extract'
  | 'translations apply'
  | 'graph'
  | 'prepare'
  | 'calculate'
  | 'preflight'
  | 'build-resulting-process'
  | 'result-group'
  | 'aggregate'
  | 'create'
  | 'save'
  | 'delete'
  | 'statistics'
  | 'results'
  | 'get-result'
  | 'admit'
  | 'check-elementary-directions'
  | 'identity-preflight'
  | 'identity-verdict'
  | 'compare'
  | 'triage'
  | 'download-attachments'
  | 'upload-attachments';
export type CanonicalDatasetAction = Exclude<DatasetAction, 'aggregate'>;
export type DatasetOperation = (
  | {
      type: 'model';
      action:
        | 'graph'
        | 'build-resulting-process'
        | 'result-group'
        | 'prepare'
        | 'calculate'
        | 'preflight';
    }
  | { type: 'source'; action: 'upload-attachments' }
  | { type: 'flow'; action: 'triage' }
  | {
      type: 'process';
      action:
        | 'statistics'
        | 'results'
        | 'get-result'
        | 'admit'
        | 'triage'
        | 'check-elementary-directions';
    }
) & { request: JsonObject; inputPath: string };

export type DatasetValidateExtras = {
  inventoryTriage?: JsonObject | boolean;
  elementaryDirections?: JsonObject | boolean;
};

export type DatasetPorts = {
  downloadSourceAttachments: import('./source-download.js').DownloadSourceAttachments;
  read: DatasetRead;
  contract(type: DatasetType, include: string[]): Promise<JsonObject>;
  validate(
    type: DatasetType,
    content: JsonObject,
    checks: string[],
    referenceDocuments?: JsonObject[],
    extras?: DatasetValidateExtras,
  ): Promise<JsonObject>;
  search(
    type: DatasetType,
    query: string,
    limit: number,
    offset: number,
    state?: number,
    scope?: 'public' | 'current-user',
  ): Promise<JsonObject>;
  operations(operation: DatasetOperation): Promise<JsonObject>;
  mutate(
    type: DatasetType,
    action: 'create' | 'save' | 'delete',
    request: JsonObject,
    dryRun: boolean,
    options?: { requireIdentityVerdict?: boolean; now?: () => string },
  ): Promise<CommandResult>;
  now(): string;
};
export function actionsFor(type: DatasetType): DatasetAction[] {
  if (type === 'lciamethod') return ['contract', 'validate'];
  const actions: DatasetAction[] = [
    'get',
    'list',
    'versions',
    'contract',
    'list-references',
    'validate',
  ];
  if (editableTypes.includes(type))
    actions.push('search', 'diff', 'patch', 'translations extract', 'translations apply');
  actions.push('create', 'save');
  if (type !== 'model') actions.push('delete');
  if (type === 'model')
    actions.push(
      'graph',
      'build-resulting-process',
      'aggregate',
      'result-group',
      'prepare',
      'calculate',
      'preflight',
    );
  if (type === 'flow' || type === 'process') actions.push('identity-preflight', 'identity-verdict');
  if (type === 'flow') actions.push('triage');
  if (type === 'process')
    actions.push(
      'admit',
      'triage',
      'check-elementary-directions',
      'statistics',
      'results',
      'get-result',
    );
  if (type === 'source') actions.push('compare', 'upload-attachments', 'download-attachments');
  return actions;
}

export const reviewQueues = {
  'review-admin': ['unassigned', 'in-progress', 'completed'],
  reviewer: ['pending', 'submitted', 'completed'],
} as const;
export type ReviewQueue = (typeof reviewQueues)[keyof typeof reviewQueues][number];
export type ReviewRead = (input: {
  queue?: ReviewQueue;
  id?: string;
  role?: 'submitter' | 'reviewer' | 'review-admin';
  target?: import('./review-opinions.js').ReviewTarget;
  opinions?: boolean;
  state?: number;
  limit: number;
  offset: number;
}) => Promise<{ records: JsonObject[]; total: number | null; environment: string; actor: string }>;
