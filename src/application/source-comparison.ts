import { isDeepStrictEqual } from 'node:util';
import { CommandInputError } from '../shared/command-result.js';
import { object, requireContent, text, type JsonObject } from './dataset-types.js';
import {
  assertExactUuid,
  assertExactVersion,
  collapseWhitespace,
  extractSourceProfile,
  optionalString,
  type ExtractedSourceProfile,
} from './source-identifiers.js';

export type {
  ExtractedSourceIdentifier,
  SourceIdentifierKind,
  SourceIdentifierRole,
} from './source-identifiers.js';

export type SourceComparisonRelation =
  | 'exact_identifier_match'
  | 'conflicting_identifier_signals'
  | 'edition_mismatch'
  | 'cited_only_not_same_work'
  | 'role_ambiguous'
  | 'no_shared_identifier';

export type SourceComparisonOutcome =
  | 'comparison_completed'
  | 'no_match_in_checked_scope'
  | 'empty_bounded_candidates'
  | 'comparison_read_failed';

const CANDIDATE_DESCRIPTOR_KEYS = new Set([
  'id',
  'version',
  'content',
  'readStatus',
  'readError',
  'stateCode',
  'availableVersions',
]);

const COVERAGE_KEYS = new Set([
  'scope',
  'source',
  'query',
  'returned',
  'total',
  'truncated',
  'candidateBudget',
  'readStatus',
  'readError',
]);

function normalizeSingleSideCitation(
  citation: string,
  ownOriginal: string,
  canonical: string,
): string {
  return collapseWhitespace(citation).replace(ownOriginal, canonical);
}

function compareProfiles(
  proposed: ExtractedSourceProfile,
  candidate: ExtractedSourceProfile,
  candidateStateCode: number | null,
  otherVersionsInScope: string[],
): JsonObject {
  const matchedIdentifiers: JsonObject[] = [];
  const editionMismatches: JsonObject[] = [];
  const citedOnlyIdentifiers: JsonObject[] = [];
  const ambiguousIdentifiers: JsonObject[] = [];
  const identifierConflicts: JsonObject[] = [];

  for (const propId of proposed.identifiers) {
    for (const candId of candidate.identifiers) {
      if (propId.kind !== candId.kind) continue;

      const sameCanonical = propId.canonicalValue === candId.canonicalValue;
      const sameStandardSeries =
        propId.kind === 'standard' &&
        propId.seriesKey !== null &&
        propId.seriesKey === candId.seriesKey;

      if (sameCanonical) {
        if (propId.role === 'own' && candId.role === 'own') {
          if (propId.kind === 'standard' && propId.editionKey === null) {
            ambiguousIdentifiers.push({
              kind: 'standard',
              canonicalValue: propId.canonicalValue,
              proposedOriginalValue: propId.originalValue,
              candidateOriginalValue: candId.originalValue,
              proposedRole: propId.role,
              candidateRole: candId.role,
              reason: 'standard_edition_unspecified_on_both_sides',
            });
          } else if (
            propId.kind === 'isbn' &&
            proposed.editionLabel &&
            candidate.editionLabel &&
            proposed.editionLabel !== candidate.editionLabel
          ) {
            editionMismatches.push({
              kind: 'isbn',
              proposedOriginalValue: propId.originalValue,
              candidateOriginalValue: candId.originalValue,
              proposedEdition: proposed.editionLabel,
              candidateEdition: candidate.editionLabel,
              reason: 'conflicting_explicit_edition_labels',
            });
          } else {
            const matchBasis =
              propId.kind === 'doi'
                ? propId.inputForm !== candId.inputForm
                  ? 'normalized_doi_equivalence'
                  : 'exact_doi_match'
                : propId.kind === 'standard'
                  ? 'exact_standard_edition_match'
                  : 'normalized_isbn_equivalence';
            matchedIdentifiers.push({
              kind: propId.kind,
              canonicalValue: propId.canonicalValue,
              matchBasis,
              proposed: {
                originalValue: propId.originalValue,
                inputForm: propId.inputForm,
                field: propId.field,
                role: propId.role,
                roleBasis: propId.roleBasis,
              },
              candidate: {
                originalValue: candId.originalValue,
                inputForm: candId.inputForm,
                field: candId.field,
                role: candId.role,
                roleBasis: candId.roleBasis,
              },
            });
          }
        } else if (propId.role === 'cited' || candId.role === 'cited') {
          citedOnlyIdentifiers.push({
            kind: propId.kind,
            canonicalValue: propId.canonicalValue,
            proposed: {
              originalValue: propId.originalValue,
              field: propId.field,
              role: propId.role,
              roleBasis: propId.roleBasis,
            },
            candidate: {
              originalValue: candId.originalValue,
              field: candId.field,
              role: candId.role,
              roleBasis: candId.roleBasis,
            },
            reason: 'identifier_appears_as_cited_work_not_same_work',
          });
        } else {
          ambiguousIdentifiers.push({
            kind: propId.kind,
            canonicalValue: propId.canonicalValue,
            proposed: {
              originalValue: propId.originalValue,
              field: propId.field,
              role: propId.role,
              roleBasis: propId.roleBasis,
            },
            candidate: {
              originalValue: candId.originalValue,
              field: candId.field,
              role: candId.role,
              roleBasis: candId.roleBasis,
            },
            reason: 'identifier_role_cannot_be_established',
          });
        }
      } else if (sameStandardSeries) {
        if (propId.role === 'own' && candId.role === 'own') {
          editionMismatches.push({
            kind: 'standard',
            seriesKey: propId.seriesKey,
            proposedOriginalValue: propId.originalValue,
            candidateOriginalValue: candId.originalValue,
            proposedEdition: propId.editionKey,
            candidateEdition: candId.editionKey,
            reason:
              propId.editionKey === null || candId.editionKey === null
                ? 'standard_edition_unspecified_on_one_side'
                : 'standard_edition_differs',
          });
        } else if (propId.role === 'cited' || candId.role === 'cited') {
          citedOnlyIdentifiers.push({
            kind: 'standard',
            seriesKey: propId.seriesKey,
            proposed: {
              originalValue: propId.originalValue,
              field: propId.field,
              role: propId.role,
              roleBasis: propId.roleBasis,
            },
            candidate: {
              originalValue: candId.originalValue,
              field: candId.field,
              role: candId.role,
              roleBasis: candId.roleBasis,
            },
            reason: 'cited_standard_series_reference_not_same_work',
          });
        } else {
          ambiguousIdentifiers.push({
            kind: 'standard',
            seriesKey: propId.seriesKey,
            proposed: {
              originalValue: propId.originalValue,
              field: propId.field,
              role: propId.role,
              roleBasis: propId.roleBasis,
            },
            candidate: {
              originalValue: candId.originalValue,
              field: candId.field,
              role: candId.role,
              roleBasis: candId.roleBasis,
            },
            reason: 'standard_role_and_edition_unestablished',
          });
        }
      } else if (propId.role === 'own' && candId.role === 'own') {
        if (propId.kind === 'isbn') {
          editionMismatches.push({
            kind: 'isbn',
            proposedOriginalValue: propId.originalValue,
            candidateOriginalValue: candId.originalValue,
            proposedEdition: proposed.editionLabel,
            candidateEdition: candidate.editionLabel,
            reason: 'isbn_edition_differs',
          });
        } else {
          identifierConflicts.push({
            kind: propId.kind,
            proposedOriginalValue: propId.originalValue,
            candidateOriginalValue: candId.originalValue,
            reason: 'different_own_identifiers',
          });
        }
      }
    }
  }

  let relation: SourceComparisonRelation;
  if (matchedIdentifiers.length > 0) {
    relation =
      identifierConflicts.length > 0 || editionMismatches.length > 0
        ? 'conflicting_identifier_signals'
        : 'exact_identifier_match';
  } else if (editionMismatches.length > 0) {
    relation = 'edition_mismatch';
  } else if (ambiguousIdentifiers.length > 0) {
    relation = 'role_ambiguous';
  } else if (citedOnlyIdentifiers.length > 0) {
    relation = 'cited_only_not_same_work';
  } else {
    relation = 'no_shared_identifier';
  }

  const matchedDoiEntry = matchedIdentifiers.find((item) => item.kind === 'doi');
  const matchedDoi = matchedDoiEntry
    ? {
        proposedOriginal: String(object(matchedDoiEntry.proposed, 'proposed').originalValue),
        candidateOriginal: String(object(matchedDoiEntry.candidate, 'candidate').originalValue),
        canonical: String(matchedDoiEntry.canonicalValue),
      }
    : null;

  const fieldConflicts: JsonObject[] = [];
  if (!isDeepStrictEqual(proposed.shortName, candidate.shortName)) {
    fieldConflicts.push({
      field: 'shortName',
      conflictKind: 'value_conflict',
      proposed: proposed.shortName,
      candidate: candidate.shortName,
    });
  }
  if (proposed.publicationType !== candidate.publicationType) {
    fieldConflicts.push({
      field: 'publicationType',
      conflictKind: 'value_conflict',
      proposed: proposed.publicationType,
      candidate: candidate.publicationType,
    });
  }
  if (proposed.sourceCitation !== candidate.sourceCitation) {
    const formattingOnly =
      proposed.sourceCitation !== null &&
      candidate.sourceCitation !== null &&
      matchedDoi !== null &&
      normalizeSingleSideCitation(
        proposed.sourceCitation,
        matchedDoi.proposedOriginal,
        matchedDoi.canonical,
      ) ===
        normalizeSingleSideCitation(
          candidate.sourceCitation,
          matchedDoi.candidateOriginal,
          matchedDoi.canonical,
        );
    fieldConflicts.push({
      field: 'sourceCitation',
      conflictKind: formattingOnly ? 'identifier_formatting_only' : 'value_conflict',
      proposed: proposed.sourceCitation,
      candidate: candidate.sourceCitation,
    });
  }
  if (
    !isDeepStrictEqual(proposed.sourceDescriptionOrComment, candidate.sourceDescriptionOrComment)
  ) {
    fieldConflicts.push({
      field: 'sourceDescriptionOrComment',
      conflictKind: 'value_conflict',
      proposed: proposed.sourceDescriptionOrComment,
      candidate: candidate.sourceDescriptionOrComment,
    });
  }
  if (!isDeepStrictEqual(proposed.contacts, candidate.contacts)) {
    fieldConflicts.push({
      field: 'contacts',
      conflictKind: 'value_conflict',
      proposed: proposed.contacts,
      candidate: candidate.contacts,
    });
  }
  if (!isDeepStrictEqual(proposed.classification, candidate.classification)) {
    fieldConflicts.push({
      field: 'classification',
      conflictKind: 'value_conflict',
      proposed: proposed.classification,
      candidate: candidate.classification,
    });
  }
  if (proposed.permanentDataSetURI !== candidate.permanentDataSetURI) {
    fieldConflicts.push({
      field: 'permanentDataSetURI',
      conflictKind: 'value_conflict',
      proposed: proposed.permanentDataSetURI,
      candidate: candidate.permanentDataSetURI,
    });
  }
  if (
    proposed.editionLabel !== null &&
    candidate.editionLabel !== null &&
    proposed.editionLabel !== candidate.editionLabel
  ) {
    fieldConflicts.push({
      field: 'editionLabel',
      conflictKind: 'value_conflict',
      proposed: proposed.editionLabel,
      candidate: candidate.editionLabel,
    });
  }

  const proposedAttachmentSet = new Set(proposed.attachmentUris);
  const candidateAttachmentSet = new Set(candidate.attachmentUris);
  const proposedOnly = proposed.attachmentUris.filter((uri) => !candidateAttachmentSet.has(uri));
  const candidateOnly = candidate.attachmentUris.filter((uri) => !proposedAttachmentSet.has(uri));
  const shared = proposed.attachmentUris.filter((uri) => candidateAttachmentSet.has(uri));
  const attachmentIncomplete =
    proposed.malformedAttachmentCount > 0 || candidate.malformedAttachmentCount > 0;

  return {
    candidate: {
      id: candidate.id,
      version: candidate.version,
      contentDigest: candidate.contentDigest,
      stateCode: candidateStateCode,
    },
    relation,
    versionScope: {
      comparedVersion: candidate.version,
      otherVersionsInScope,
      versionTransferProhibited: true,
    },
    matchedIdentifiers,
    editionMismatches,
    citedOnlyIdentifiers,
    ambiguousIdentifiers,
    identifierConflicts,
    fieldConflicts,
    attachmentDiff: {
      differs: proposedOnly.length > 0 || candidateOnly.length > 0 || attachmentIncomplete,
      incomplete: attachmentIncomplete,
      proposedCount: proposed.attachmentUris.length,
      candidateCount: candidate.attachmentUris.length,
      proposedMalformedCount: proposed.malformedAttachmentCount,
      candidateMalformedCount: candidate.malformedAttachmentCount,
      proposedOnly,
      candidateOnly,
      shared,
      contentBytesChecked: false,
    },
    candidateIdentifiers: candidate.identifiers,
  };
}

function parseExactVersionList(value: unknown, label: string): string[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    throw new CommandInputError(
      'ARGUMENTS_INVALID',
      `${label} must be an array of exact versions.`,
    );
  }
  return value.map((item, idx) =>
    assertExactVersion(text(item, `${label}[${idx}]`), `${label}[${idx}]`),
  );
}

function parseNonNegativeInt(
  value: unknown,
  label: string,
  options: { allowNull?: boolean; min?: number } = {},
): number | null {
  if (value === undefined) return null;
  if (value === null && options.allowNull) return null;
  const min = options.min ?? 0;
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < min) {
    throw new CommandInputError(
      'COVERAGE_INVALID',
      `${label} must be an integer >= ${String(min)}.`,
    );
  }
  return value;
}

type NormalizedCandidateEntry = {
  profile: ExtractedSourceProfile;
  stateCode: number | null;
};

export function compareSourceCandidates(request: JsonObject): {
  outcome: SourceComparisonOutcome;
  report: JsonObject;
} {
  const proposedContent = requireContent('source', request.proposed);
  const proposedProfile = extractSourceProfile(proposedContent, { requireMinimumStructure: true });

  if (!Array.isArray(request.candidates)) {
    throw new CommandInputError(
      'CANDIDATES_REQUIRED',
      'candidates must be an array of canonical Source documents or candidate descriptors.',
    );
  }

  const coverageInput = request.coverage === undefined ? {} : object(request.coverage, 'coverage');
  for (const key of Object.keys(coverageInput)) {
    if (!COVERAGE_KEYS.has(key)) {
      throw new CommandInputError(
        'COVERAGE_INVALID',
        `coverage contains unsupported field "${key}".`,
      );
    }
  }
  const coverageReadStatus =
    coverageInput.readStatus === undefined
      ? 'ok'
      : text(coverageInput.readStatus, 'coverage.readStatus');
  if (coverageReadStatus !== 'ok' && coverageReadStatus !== 'failed') {
    throw new CommandInputError(
      'COVERAGE_INVALID',
      'coverage.readStatus must be "ok" or "failed".',
    );
  }
  if (coverageReadStatus === 'ok' && coverageInput.readError !== undefined) {
    throw new CommandInputError(
      'COVERAGE_INVALID',
      'coverage.readError is allowed only when coverage.readStatus is "failed".',
    );
  }
  if (coverageInput.truncated !== undefined && typeof coverageInput.truncated !== 'boolean') {
    throw new CommandInputError('COVERAGE_INVALID', 'coverage.truncated must be a boolean.');
  }
  const suppliedReturned =
    parseNonNegativeInt(coverageInput.returned, 'coverage.returned') ?? request.candidates.length;
  const suppliedTotal = parseNonNegativeInt(coverageInput.total, 'coverage.total', {
    allowNull: true,
  });
  const suppliedBudget = parseNonNegativeInt(
    coverageInput.candidateBudget,
    'coverage.candidateBudget',
    { allowNull: true, min: 1 },
  );
  if (suppliedTotal !== null && suppliedTotal < suppliedReturned) {
    throw new CommandInputError(
      'COVERAGE_INVALID',
      'coverage.total cannot be less than coverage.returned.',
    );
  }

  const failedReads: JsonObject[] = [];
  if (coverageReadStatus === 'failed') {
    failedReads.push({
      scope: 'retrieval',
      id: null,
      version: null,
      error: text(coverageInput.readError, 'coverage.readError'),
    });
  }

  const parsedCandidates: NormalizedCandidateEntry[] = [];
  const seenVersionKeys = new Set<string>();
  const versionsById = new Map<string, Set<string>>();

  const trackVersion = (id: string, version: string) => {
    const key = id.toLowerCase();
    const set = versionsById.get(key);
    if (set) set.add(version);
    else versionsById.set(key, new Set([version]));
  };

  request.candidates.forEach((rawCandidate, index) => {
    const entry = object(rawCandidate, `candidates[${index}]`);
    const keys = Object.keys(entry);
    const hasSourceDataSet = Object.hasOwn(entry, 'sourceDataSet');
    const hasDescriptorKey = keys.some((key) => CANDIDATE_DESCRIPTOR_KEYS.has(key));

    if (hasSourceDataSet && hasDescriptorKey) {
      throw new CommandInputError(
        'CANDIDATE_SHAPE_CONFLICT',
        `candidates[${index}] cannot mix a direct sourceDataSet document with descriptor fields.`,
      );
    }

    if (!hasSourceDataSet) {
      for (const key of keys) {
        if (!CANDIDATE_DESCRIPTOR_KEYS.has(key)) {
          throw new CommandInputError(
            'CANDIDATE_INVALID',
            `candidates[${index}] contains unsupported descriptor field "${key}".`,
          );
        }
      }
    }

    const readStatus = hasSourceDataSet
      ? 'ok'
      : entry.readStatus === undefined
        ? 'ok'
        : text(entry.readStatus, `candidates[${index}].readStatus`);
    if (readStatus !== 'ok' && readStatus !== 'failed') {
      throw new CommandInputError(
        'CANDIDATE_INVALID',
        `candidates[${index}].readStatus must be "ok" or "failed".`,
      );
    }

    if (readStatus === 'failed') {
      if (entry.content !== undefined) {
        throw new CommandInputError(
          'CANDIDATE_SHAPE_CONFLICT',
          `candidates[${index}] cannot supply content when readStatus is "failed".`,
        );
      }
      const failedId =
        entry.id === undefined
          ? null
          : assertExactUuid(text(entry.id, `candidates[${index}].id`), `candidates[${index}].id`);
      const failedVersion =
        entry.version === undefined
          ? null
          : assertExactVersion(
              text(entry.version, `candidates[${index}].version`),
              `candidates[${index}].version`,
            );
      if (failedId && failedVersion) {
        const pairKey = `${failedId}@${failedVersion}`;
        if (seenVersionKeys.has(pairKey)) {
          throw new CommandInputError(
            'CANDIDATE_DUPLICATE_VERSION',
            `Duplicate candidate identity ${failedId}@${failedVersion} in candidates[${index}].`,
          );
        }
        seenVersionKeys.add(pairKey);
        trackVersion(failedId, failedVersion);
      }
      const declaredVersions = parseExactVersionList(
        entry.availableVersions,
        `candidates[${index}].availableVersions`,
      );
      if (failedId) {
        for (const v of declaredVersions) trackVersion(failedId, v);
      }
      failedReads.push({
        scope: 'candidate',
        index,
        id: failedId,
        version: failedVersion,
        error: text(entry.readError, `candidates[${index}].readError`),
      });
      return;
    }

    if (!hasSourceDataSet && entry.readError !== undefined) {
      throw new CommandInputError(
        'CANDIDATE_SHAPE_CONFLICT',
        `candidates[${index}].readError is allowed only when readStatus is "failed".`,
      );
    }

    const content = hasSourceDataSet
      ? requireContent('source', entry)
      : requireContent('source', entry.content);
    const profile = extractSourceProfile(content);
    if (!profile.id || !profile.version) {
      throw new CommandInputError(
        'CANDIDATE_IDENTITY_REQUIRED',
        `candidates[${index}] must declare exact common:UUID and common:dataSetVersion.`,
      );
    }
    if (!hasSourceDataSet) {
      if (
        entry.id !== undefined &&
        assertExactUuid(text(entry.id, `candidates[${index}].id`), `candidates[${index}].id`) !==
          profile.id
      ) {
        throw new CommandInputError(
          'CANDIDATE_IDENTITY_MISMATCH',
          `candidates[${index}].id does not match content common:UUID.`,
        );
      }
      if (
        entry.version !== undefined &&
        assertExactVersion(
          text(entry.version, `candidates[${index}].version`),
          `candidates[${index}].version`,
        ) !== profile.version
      ) {
        throw new CommandInputError(
          'CANDIDATE_IDENTITY_MISMATCH',
          `candidates[${index}].version does not match content common:dataSetVersion.`,
        );
      }
    }

    const pairKey = `${profile.id}@${profile.version}`;
    if (seenVersionKeys.has(pairKey)) {
      throw new CommandInputError(
        'CANDIDATE_DUPLICATE_VERSION',
        `Duplicate candidate identity ${profile.id}@${profile.version} in candidates[${index}].`,
      );
    }
    seenVersionKeys.add(pairKey);

    const declaredVersions = hasSourceDataSet
      ? []
      : parseExactVersionList(entry.availableVersions, `candidates[${index}].availableVersions`);
    trackVersion(profile.id, profile.version);
    for (const v of declaredVersions) trackVersion(profile.id, v);

    let stateCode: number | null = null;
    if (!hasSourceDataSet && entry.stateCode !== undefined && entry.stateCode !== null) {
      if (typeof entry.stateCode !== 'number' || !Number.isSafeInteger(entry.stateCode)) {
        throw new CommandInputError(
          'CANDIDATE_INVALID',
          `candidates[${index}].stateCode must be an integer or null.`,
        );
      }
      stateCode = entry.stateCode;
    }

    parsedCandidates.push({ profile, stateCode });
  });

  const comparisons = parsedCandidates.map(({ profile, stateCode }) => {
    const otherVersionsInScope = [...versionsById.get(profile.id!)!]
      .filter((v) => v !== profile.version)
      .sort();
    return compareProfiles(proposedProfile, profile, stateCode, otherVersionsInScope);
  });

  const versionGroups: JsonObject[] = [];
  for (const [idKey, versions] of [...versionsById.entries()].sort(([a], [b]) =>
    a.localeCompare(b),
  )) {
    if (versions.size <= 1) continue;
    const perVersion = [...versions].sort().map((version) => {
      const comparison = comparisons.find(
        (item) =>
          String(object(item.candidate, 'candidate').id) === idKey &&
          String(object(item.candidate, 'candidate').version) === version,
      );
      if (comparison) {
        return {
          version,
          compared: true,
          relation: comparison.relation,
        };
      }
      const failed = failedReads.find((item) => item.id === idKey && item.version === version);
      return {
        version,
        compared: false,
        relation: failed ? 'read_failed' : 'not_supplied_for_comparison',
      };
    });
    versionGroups.push({
      id: idKey,
      versions: perVersion,
      transfersToOtherVersions: false,
    });
  }

  const counts = {
    exactIdentifierMatch: comparisons.filter((c) => c.relation === 'exact_identifier_match').length,
    conflictingIdentifierSignals: comparisons.filter(
      (c) => c.relation === 'conflicting_identifier_signals',
    ).length,
    editionMismatch: comparisons.filter((c) => c.relation === 'edition_mismatch').length,
    citedOnlyNotSameWork: comparisons.filter((c) => c.relation === 'cited_only_not_same_work')
      .length,
    roleAmbiguous: comparisons.filter((c) => c.relation === 'role_ambiguous').length,
    noSharedIdentifier: comparisons.filter((c) => c.relation === 'no_shared_identifier').length,
    failedReads: failedReads.length,
  };

  let outcome: SourceComparisonOutcome;
  if (failedReads.length > 0) {
    outcome = 'comparison_read_failed';
  } else if (comparisons.length === 0) {
    outcome = 'empty_bounded_candidates';
  } else if (counts.exactIdentifierMatch > 0 || counts.conflictingIdentifierSignals > 0) {
    outcome = 'comparison_completed';
  } else {
    outcome = 'no_match_in_checked_scope';
  }

  const report: JsonObject = {
    schemaVersion: 'tiangong-lca.source-comparison.v1',
    comparisonOutcome: outcome,
    mutatesData: false,
    selectedWinner: null,
    mergePerformed: false,
    createSemanticsChanged: false,
    proposed: {
      id: proposedProfile.id,
      version: proposedProfile.version,
      contentDigest: proposedProfile.contentDigest,
      extractedIdentifiers: proposedProfile.identifiers,
      attachmentUris: proposedProfile.attachmentUris,
      malformedAttachmentCount: proposedProfile.malformedAttachmentCount,
      editionLabel: proposedProfile.editionLabel,
    },
    coverage: {
      scope: optionalString(coverageInput.scope) ?? 'supplied_documents',
      source: optionalString(coverageInput.source) ?? 'local_supplied',
      query: optionalString(coverageInput.query),
      suppliedCandidateCount: request.candidates.length,
      checkedCandidateCount: comparisons.length,
      failedReadCount: failedReads.length,
      returned: suppliedReturned,
      total: suppliedTotal,
      truncated: coverageInput.truncated ?? true,
      candidateBudget: suppliedBudget,
      globalAbsenceProven: false,
      checkedInputsOnly: true,
      notChecked: ['unchecked_remote_sources', 'attachment_file_bytes', 'unlisted_source_versions'],
    },
    counts,
    comparisons,
    failedReads,
    versionGroups,
  };

  return { outcome, report };
}
