import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { TestContext } from 'node:test';
import { contentDigest } from '../../src/application/dataset-content.js';
import type { DatasetPorts, JsonObject } from '../../src/application/dataset-types.js';
import type { DatasetWritePorts } from '../../src/application/dataset-write.js';
import {
  buildIdentityPreflight,
  buildIdentityVerdict,
  type IdentityPreflightArtifact,
  type IdentityVerdictArtifact,
} from '../../src/application/identity-verdict.js';
import { withMutationJournal } from '../../src/adapters/private-mutation-journal.js';

export const actor = '00000000-0000-4000-8000-000000000010';
export const otherActor = '00000000-0000-4000-8000-000000000011';
export const environment = 'https://example.supabase.co';
export const otherEnvironment = 'https://other.supabase.co';
export const nowIso = '2026-12-29T10:00:00.000Z';
export const reviewedAt = '2026-12-29T10:15:00.000Z';
export const afterExpiryIso = '2026-12-29T12:00:00.000Z';
export const beforeIssuedIso = '2026-12-29T09:00:00.000Z';

export const productFlowId = '00000000-0000-4000-8000-000000000101';
export const wasteFlowId = '00000000-0000-4000-8000-000000000102';
export const elementaryFlowId = '00000000-0000-4000-8000-000000000103';
export const processId = '00000000-0000-4000-8000-000000000201';
export const candidateAId = '00000000-0000-4000-8000-000000000301';
export const candidateBId = '00000000-0000-4000-8000-000000000302';
export const version = '01.00.000';

export function tempDir(t: TestContext, prefix = 'identity-verdict-'): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

export function makeFlow(
  id: string,
  ver = version,
  flowType: string = 'Product flow',
  baseName = 'Lithium carbonate, battery grade',
): JsonObject {
  return {
    flowDataSet: {
      flowInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: [{ '@xml:lang': 'en', '#text': baseName }],
          },
        },
        quantitativeReference: {
          referenceToReferenceFlowProperty: '0',
        },
      },
      modellingAndValidation: {
        LCIMethod: {
          typeOfDataSet: flowType,
        },
      },
      administrativeInformation: {
        publicationAndOwnership: {
          'common:dataSetVersion': ver,
        },
      },
      flowProperties: {
        flowProperty: {
          '@dataSetInternalID': '0',
          referenceToFlowPropertyDataSet: {
            '@type': 'flow property data set',
            '@refObjectId': '55555555-5555-4555-8555-555555555555',
            '@version': '01.00.000',
          },
          meanValue: '1',
        },
      },
    },
  };
}

export function makeProcess(
  id: string,
  ver = version,
  baseName = 'Battery-grade lithium carbonate refining',
): JsonObject {
  return {
    processDataSet: {
      processInformation: {
        dataSetInformation: {
          'common:UUID': id,
          name: {
            baseName: [{ '@xml:lang': 'en', '#text': baseName }],
          },
        },
      },
      administrativeInformation: {
        publicationAndOwnership: {
          'common:dataSetVersion': ver,
        },
      },
    },
  };
}

export function makeContact(id: string, ver = version): JsonObject {
  return {
    contactDataSet: {
      contactInformation: {
        dataSetInformation: { 'common:UUID': id },
      },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': ver },
      },
    },
  };
}

export function makeCoverage(overrides: JsonObject = {}): JsonObject {
  return {
    scope: 'combined',
    queries: ['lithium carbonate', 'Li2CO3 battery grade'],
    returned: 2,
    total: 5,
    truncated: true,
    candidateBudget: 20,
    sufficientForAdmission: true,
    unsearchedNote:
      'Only current-user and public state=100 scopes searched; foreign private drafts were not visible.',
    ...overrides,
  };
}

export function makeCandidates(type: 'flow' | 'process'): JsonObject[] {
  const docA =
    type === 'flow'
      ? makeFlow(candidateAId, '01.00.000', 'Product flow', 'Lithium carbonate, technical grade')
      : makeProcess(candidateAId, '01.00.000', 'Technical-grade lithium carbonate refining');
  const docB =
    type === 'flow'
      ? makeFlow(candidateBId, '01.00.001', 'Product flow', 'Lithium hydroxide, battery grade')
      : makeProcess(candidateBId, '01.00.001', 'Lithium hydroxide refining');
  return [
    {
      id: candidateBId,
      version: '01.00.001',
      stateCode: 100,
      contentDigest: contentDigest(docB),
      summary: 'Candidate B (different compound/route)',
    },
    {
      id: candidateAId,
      version: '01.00.000',
      stateCode: 100,
      content: docA,
      contentDigest: contentDigest(docA),
      summary: 'Candidate A (technical grade vs battery grade)',
    },
  ];
}

export function makePreflight(
  type: 'flow' | 'process',
  target: JsonObject,
  overrides: JsonObject = {},
  clock = nowIso,
): IdentityPreflightArtifact {
  return buildIdentityPreflight(
    type,
    {
      target,
      expectedActor: actor,
      expectedEnvironment: environment,
      candidates: makeCandidates(type),
      searchCoverage: makeCoverage(),
      ...overrides,
    },
    clock,
  );
}

export function makeDistinctVerdict(
  type: 'flow' | 'process',
  preflight: IdentityPreflightArtifact,
  overrides: JsonObject = {},
  clock = reviewedAt,
): IdentityVerdictArtifact {
  return buildIdentityVerdict(
    type,
    {
      preflight,
      decision: 'distinct',
      reviewer: {
        kind: 'human',
        reviewerId: 'reviewer-alice',
        reviewedAt,
      },
      candidateDispositions: preflight.candidates.map((candidate, index) => ({
        id: candidate.id,
        version: candidate.version,
        disposition: 'distinct',
        reason: `Materially distinct from candidate ${index + 1} in purity/specification.`,
        ...(index === 0 ? { evidenceRefs: ['source:spec-sheet-v1'] } : {}),
      })),
      partialSearchAcknowledgment:
        'Acknowledged bounded search over visible scopes; global absence outside checked scope is not proven.',
      ...overrides,
    },
    clock,
  );
}

export function makeReuseVerdict(
  type: 'flow' | 'process',
  preflight: IdentityPreflightArtifact,
  clock = reviewedAt,
): IdentityVerdictArtifact {
  const reused = preflight.candidates[0]!;
  return buildIdentityVerdict(
    type,
    {
      preflight,
      decision: 'reuse',
      reusedTarget: {
        id: reused.id,
        version: reused.version,
        contentDigest: reused.contentDigest,
      },
      reviewer: {
        kind: 'human',
        reviewerId: 'reviewer-bob',
        reviewedAt,
      },
      candidateDispositions: preflight.candidates.map((candidate, index) => ({
        id: candidate.id,
        version: candidate.version,
        disposition: index === 0 ? 'reuse' : 'distinct',
        reason:
          index === 0
            ? 'Exact material identity match; reuse existing published dataset.'
            : 'Different chemical compound.',
      })),
      partialSearchAcknowledgment:
        'Acknowledged bounded search scope; reuse selected from checked candidates.',
    },
    clock,
  );
}

export function makeWritePorts(
  t: TestContext,
  options: {
    actorId?: string;
    envOrigin?: string;
    stateDir?: string;
    dispatchBehavior?: 'succeed' | 'transport-fail';
    currentRecord?: JsonObject | null;
    onQualify?: () => Promise<void> | void;
    beforeCallBeforeDispatch?: () => Promise<void> | void;
  } = {},
) {
  const stateDir = options.stateDir ?? tempDir(t, 'write-journal-');
  let dispatches = 0;
  let stored: JsonObject | null = options.currentRecord ?? null;
  const ports: DatasetWritePorts = {
    identity: async () => ({
      environment: options.envOrigin ?? environment,
      actor: { userId: options.actorId ?? actor },
    }),
    contentIdentity: (content, selectedType) => {
      const rootKey =
        selectedType === 'flow'
          ? 'flowDataSet'
          : selectedType === 'process'
            ? 'processDataSet'
            : 'contactDataSet';
      const infoKey =
        selectedType === 'flow'
          ? 'flowInformation'
          : selectedType === 'process'
            ? 'processInformation'
            : 'contactInformation';
      const root = content[rootKey] as JsonObject;
      const info = root[infoKey] as JsonObject;
      const ds = info.dataSetInformation as JsonObject;
      const admin = root.administrativeInformation as JsonObject;
      const pub = admin.publicationAndOwnership as JsonObject;
      return {
        id: String(ds['common:UUID']),
        version: String(pub['common:dataSetVersion']),
      };
    },
    read: async (type, query) => ({
      records:
        stored && query.id === stored.id && query.version === stored.version
          ? [
              {
                type,
                id: String(stored.id),
                version: String(stored.version),
                modifiedAt: nowIso,
                stateCode: 0,
                owner: options.actorId ?? actor,
                content: stored.content as JsonObject,
              },
            ]
          : [],
      total: stored ? 1 : 0,
      environment: options.envOrigin ?? environment,
    }),
    qualify: async () => {
      if (options.onQualify) await options.onQualify();
    },
    withJournal: (requestId, target, execute) =>
      withMutationJournal({ directory: stateDir, requestId, target, scope: 'dataset' }, execute),
    dispatch: async ({ id, version: ver, content, beforeDispatch }) => {
      if (options.beforeCallBeforeDispatch) await options.beforeCallBeforeDispatch();
      beforeDispatch();
      dispatches++;
      if (options.dispatchBehavior === 'transport-fail') {
        throw new Error('simulated connection reset after dispatch');
      }
      stored = { id, version: ver, content };
      return { ok: true, data: { id, version: ver } };
    },
  };
  return { ports, dispatches: () => dispatches, stateDir };
}

export function makeCliPorts(
  overrides: Partial<DatasetPorts> = {},
  clock = () => nowIso,
): DatasetPorts {
  const unexpected = async (): Promise<never> => {
    throw new Error('unexpected IO');
  };
  return {
    downloadSourceAttachments: unexpected,
    read: unexpected,
    contract: unexpected,
    validate: unexpected,
    search: unexpected,
    operations: unexpected,
    mutate: unexpected,
    now: clock,
    ...overrides,
  };
}
