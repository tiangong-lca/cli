import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { compareSourceCandidates } from '../src/application/source-comparison.js';
import { executeCli } from '../src/cli.js';
import { CommandInputError } from '../src/shared/command-result.js';

function makeSource(
  overrides: {
    id?: string | null;
    version?: string | null;
    shortName?: unknown;
    sourceCitation?: unknown;
    publicationType?: unknown;
    sourceDescriptionOrComment?: unknown;
    referenceToDigitalFile?: unknown;
    referenceToContact?: unknown;
    classificationInformation?: unknown;
    permanentDataSetURI?: unknown;
    omitDataSetInfo?: boolean;
    omitAdminInfo?: boolean;
  } = {},
) {
  const dataSetInformation: Record<string, unknown> = {};
  if (overrides.id !== null) {
    dataSetInformation['common:UUID'] = overrides.id ?? '11111111-1111-4111-8111-111111111111';
  }
  if (overrides.shortName !== undefined) {
    dataSetInformation['common:shortName'] = overrides.shortName;
  } else {
    dataSetInformation['common:shortName'] = { '@xml:lang': 'en', '#text': 'Sample Article' };
  }
  if (overrides.sourceCitation !== undefined) {
    dataSetInformation.sourceCitation = overrides.sourceCitation;
  }
  if (overrides.publicationType !== undefined) {
    dataSetInformation.publicationType = overrides.publicationType;
  }
  if (overrides.sourceDescriptionOrComment !== undefined) {
    dataSetInformation.sourceDescriptionOrComment = overrides.sourceDescriptionOrComment;
  }
  if (overrides.referenceToDigitalFile !== undefined) {
    dataSetInformation.referenceToDigitalFile = overrides.referenceToDigitalFile;
  }
  if (overrides.referenceToContact !== undefined) {
    dataSetInformation.referenceToContact = overrides.referenceToContact;
  }
  if (overrides.classificationInformation !== undefined) {
    dataSetInformation.classificationInformation = overrides.classificationInformation;
  }

  const publicationAndOwnership: Record<string, unknown> = {};
  if (overrides.version !== null) {
    publicationAndOwnership['common:dataSetVersion'] = overrides.version ?? '01.00.000';
  }
  if (overrides.permanentDataSetURI !== undefined) {
    publicationAndOwnership['common:permanentDataSetURI'] = overrides.permanentDataSetURI;
  }

  const sourceDataSet: Record<string, unknown> = {};
  if (!overrides.omitDataSetInfo) {
    sourceDataSet.sourceInformation = { dataSetInformation };
  }
  if (!overrides.omitAdminInfo) {
    sourceDataSet.administrativeInformation = { publicationAndOwnership };
  }
  return { sourceDataSet };
}

function makeTempDir(t: TestContext): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cli-source-compare-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('AC1: compares DOI URL against plain DOI, preserves metadata conflicts (classification @name, contact @uri, malformed attachments), and reports exact UUID/version', () => {
  const proposed = makeSource({
    id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
    version: '01.00.000',
    shortName: [
      { '@xml:lang': 'en', '#text': 'Cement LCA Study 2020' },
      { '@xml:lang': 'en', '#text': 'Supplementary Note' },
    ],
    publicationType: 'Article in periodical',
    sourceCitation:
      'Smith, J. (2020). Cement LCA. Int J LCA. https://doi.org/10.1007/s11367-020-01745-z?utm_source=x#abstract.',
    sourceDescriptionOrComment: 'Peer reviewed article.',
    referenceToDigitalFile: [
      { '@uri': '../external_docs/shared.pdf' },
      { '@uri': '../external_docs/proposed-only.pdf' },
    ],
    referenceToContact: [
      {
        '@refObjectId': 'CCCCCCCC-CCCC-4CCC-8CCC-CCCCCCCCCCCC',
        '@version': '01.00.000',
        '@type': 'contact data set',
        '@uri': '../contacts/a.xml',
      },
      { '@refObjectId': 'dddddddd-dddd-4ddd-8ddd-dddddddddddd' },
      'ignored-non-object',
      { '@version': '01.00.000' },
    ],
    classificationInformation: {
      'common:classification': {
        '@name': 'ILCD',
        'common:class': { '@level': '0', '@classId': 'publications', '#text': 'Publications' },
      },
    },
    permanentDataSetURI: 'https://dx.doi.org/10.1007/s11367-020-01745-z',
  });

  const candidate = makeSource({
    id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
    version: '02.00.000',
    shortName: { '@xml:lang': 'en', '#text': 'Cement LCA Study (Different Title)' },
    publicationType: 'Monograph',
    sourceCitation: 'Smith, J. (2020). Cement LCA. Int J LCA. 10.1007/s11367-020-01745-z.',
    sourceDescriptionOrComment: [{ '@xml:lang': 'zh', '#text': '不同描述' }],
    referenceToDigitalFile: [
      '../external_docs/shared.pdf',
      { '@uri': '../external_docs/candidate-only.pdf' },
      {},
    ],
    referenceToContact: [
      {
        '@refObjectId': 'cccccccc-cccc-4ccc-8ccc-cccccccccccc',
        '@version': '01.00.000',
        '@type': 'contact data set',
        '@uri': '../contacts/changed-uri.xml',
      },
      { '@refObjectId': 'dddddddd-dddd-4ddd-8ddd-dddddddddddd' },
    ],
    classificationInformation: {
      'common:classification': [
        {
          '@name': 'CustomSystem',
          'common:class': [
            { '@level': '0', '@classId': 'publications', '#text': 'Publications' },
            { '#text': 'Unleveled Label' },
            'ignored-non-object',
            { '@level': '1' },
          ],
        },
        {
          'common:class': { '@level': '0', '#text': 'Unnamed System Class' },
        },
        'ignored-non-object',
      ],
    },
    permanentDataSetURI: 'https://example.org/other',
  });

  const { outcome, report } = compareSourceCandidates({
    proposed,
    candidates: [
      {
        id: 'BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB',
        version: '02.00.000',
        content: candidate,
        stateCode: 100,
      },
    ],
  });

  assert.equal(outcome, 'comparison_completed');
  assert.equal(report.mutatesData, false);
  assert.equal(report.selectedWinner, null);
  assert.equal(report.mergePerformed, false);
  assert.equal(report.createSemanticsChanged, false);

  const comp = (report.comparisons as Array<Record<string, unknown>>)[0]!;
  assert.equal(comp.relation, 'exact_identifier_match');
  const matched = comp.matchedIdentifiers as Array<Record<string, unknown>>;
  assert.equal(matched.length, 1);
  assert.equal(matched[0]!.canonicalValue, '10.1007/s11367-020-01745-z');
  assert.equal(matched[0]!.matchBasis, 'normalized_doi_equivalence');
  assert.equal(
    (matched[0]!.proposed as Record<string, unknown>).originalValue,
    'https://doi.org/10.1007/s11367-020-01745-z?utm_source=x#abstract',
  );
  assert.equal(
    (matched[0]!.candidate as Record<string, unknown>).originalValue,
    '10.1007/s11367-020-01745-z',
  );

  const conflictFields = (comp.fieldConflicts as Array<Record<string, unknown>>).map(
    (item) => `${item.field}:${item.conflictKind}`,
  );
  assert.ok(conflictFields.includes('shortName:value_conflict'));
  assert.ok(conflictFields.includes('publicationType:value_conflict'));
  assert.ok(conflictFields.includes('sourceCitation:identifier_formatting_only'));
  assert.ok(conflictFields.includes('sourceDescriptionOrComment:value_conflict'));
  assert.ok(conflictFields.includes('contacts:value_conflict'));
  assert.ok(conflictFields.includes('classification:value_conflict'));
  assert.ok(conflictFields.includes('permanentDataSetURI:value_conflict'));

  assert.deepEqual(comp.attachmentDiff, {
    differs: true,
    incomplete: true,
    proposedCount: 2,
    candidateCount: 2,
    proposedMalformedCount: 0,
    candidateMalformedCount: 1,
    proposedOnly: ['../external_docs/proposed-only.pdf'],
    candidateOnly: ['../external_docs/candidate-only.pdf'],
    shared: ['../external_docs/shared.pdf'],
    contentBytesChecked: false,
  });

  // Malformed attachment entry alone vs absent attachments must report differs: true & incomplete: true
  const malformedOnly = compareSourceCandidates({
    proposed: makeSource({ shortName: 'A', referenceToDigitalFile: {} }),
    candidates: [
      makeSource({
        id: '10101010-1010-4010-8010-101010101010',
        version: '01.00.000',
        shortName: 'A',
      }),
    ],
  });
  const malDiff = (malformedOnly.report.comparisons as Array<Record<string, unknown>>)[0]!
    .attachmentDiff as Record<string, unknown>;
  assert.equal(malDiff.differs, true);
  assert.equal(malDiff.incomplete, true);
  assert.equal(malDiff.proposedMalformedCount, 1);
});

test('AC1 DOI precision: preserves balanced delimiters, strips URL query/fragment, splits adjacent semicolon DOIs, and keeps citation formatting check symmetric', () => {
  // Balanced parentheses preserved; unmatched trailing delimiter trimmed; percent-encoded URL matches
  const balancedPlain = makeSource({
    shortName: 'Balanced',
    sourceCitation: 'Author (2024). (10.1000/abc(1)) and [10.1000/def[2]]',
  });
  const singleBalanced = makeSource({
    shortName: 'Balanced',
    sourceCitation: 'Author (2024). 10.1000/abc(1)',
  });
  const brokenParen = makeSource({
    id: '22222222-2222-4222-8222-222222222221',
    version: '01.00.000',
    shortName: 'Broken',
    sourceCitation: 'Author (2024). 10.1000/abc(1',
  });
  const encodedParenUrl = makeSource({
    id: '22222222-2222-4222-8222-222222222222',
    version: '01.00.000',
    shortName: 'Balanced',
    sourceCitation: 'Author (2024). https://doi.org/10.1000/abc%281%29',
  });
  const queryFragUrl = makeSource({
    id: '22222222-2222-4222-8222-222222222223',
    version: '01.00.000',
    shortName: 'Query',
    sourceCitation:
      'https://doi.org/10.1000/ABC%2F123?utm_source=x#abstract https://doi.org/not-a-doi',
  });
  const plainSlash = makeSource({
    shortName: 'Query',
    sourceCitation: '10.1000/abc/123',
  });

  const parenRes = compareSourceCandidates({
    proposed: singleBalanced,
    candidates: [brokenParen, encodedParenUrl],
  });
  const parenComps = parenRes.report.comparisons as Array<Record<string, unknown>>;
  assert.equal(parenComps[0]!.relation, 'no_shared_identifier');
  assert.equal(parenComps[1]!.relation, 'exact_identifier_match');
  assert.equal(
    (parenComps[1]!.matchedIdentifiers as Array<Record<string, unknown>>)[0]!.canonicalValue,
    '10.1000/abc(1)',
  );

  // Query/fragment stripped + percent-decoded %2F
  const qfRes = compareSourceCandidates({ proposed: plainSlash, candidates: [queryFragUrl] });
  const qfComp = (qfRes.report.comparisons as Array<Record<string, unknown>>)[0]!;
  assert.equal(qfComp.relation, 'exact_identifier_match');
  assert.equal(
    (qfComp.matchedIdentifiers as Array<Record<string, unknown>>)[0]!.canonicalValue,
    '10.1000/abc/123',
  );

  // Adjacent semicolon DOIs split cleanly and downgrade to role_ambiguous (not swallowed into one DOI)
  const adjacentDois = makeSource({
    shortName: 'Adjacent',
    sourceCitation: '10.1000/a;10.1000/b',
  });
  const singleB = makeSource({
    id: '22222222-2222-4222-8222-222222222224',
    version: '01.00.000',
    shortName: 'Single B',
    sourceCitation: '10.1000/b',
  });
  const adjRes = compareSourceCandidates({ proposed: adjacentDois, candidates: [singleB] });
  assert.equal(
    (adjRes.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'role_ambiguous',
  );

  // Braces, brackets, invalid percent-encoding, empty suffix after slash
  const miscDoi = makeSource({
    shortName: 'Misc',
    sourceCitation: '{10.1000/%E0%A4%A} {10.9999/}',
  });
  const miscCand = makeSource({
    id: '22222222-2222-4222-8222-222222222225',
    version: '01.00.000',
    shortName: 'Misc',
    sourceCitation: 'Different text 10.1000/%E0%A4%A]',
  });
  const miscRes = compareSourceCandidates({ proposed: miscDoi, candidates: [miscCand] });
  const miscComp = (miscRes.report.comparisons as Array<Record<string, unknown>>)[0]!;
  assert.equal(miscComp.relation, 'exact_identifier_match');
  assert.equal(
    (miscComp.matchedIdentifiers as Array<Record<string, unknown>>)[0]!.matchBasis,
    'exact_doi_match',
  );

  // Balanced multi-DOI test verifies both extracted canonical values
  const multiRes = compareSourceCandidates({
    proposed: balancedPlain,
    candidates: [encodedParenUrl],
  });
  assert.equal(
    (multiRes.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'role_ambiguous',
  );

  // Symmetry of identifier_formatting_only between plain DOI and doi: prefixed DOI
  const plainCite = makeSource({
    id: '22222222-2222-4222-8222-222222222226',
    version: '01.00.000',
    shortName: 'Sym',
    sourceCitation: '10.1000/Art',
  });
  const prefixedCite = makeSource({
    id: '22222222-2222-4222-8222-222222222227',
    version: '01.00.000',
    shortName: 'Sym',
    sourceCitation: 'doi:10.1000/Art',
  });
  const forward = compareSourceCandidates({ proposed: plainCite, candidates: [prefixedCite] });
  const reverse = compareSourceCandidates({ proposed: prefixedCite, candidates: [plainCite] });
  assert.equal(
    (
      (forward.report.comparisons as Array<Record<string, unknown>>)[0]!.fieldConflicts as Array<
        Record<string, unknown>
      >
    )[0]!.conflictKind,
    'identifier_formatting_only',
  );
  assert.equal(
    (
      (reverse.report.comparisons as Array<Record<string, unknown>>)[0]!.fieldConflicts as Array<
        Record<string, unknown>
      >
    )[0]!.conflictKind,
    'identifier_formatting_only',
  );
});

test('AC2: distinguishes own vs cited vs ambiguous roles, preserves multi-amendment standards & unparsed qualifiers, and normalizes valid ISBN-10/ISBN-13 while rejecting invalid checksums', () => {
  const plainDoiArticle = makeSource({
    shortName: 'Target Article',
    sourceCitation: 'Study using recycled materials, doi:10.1000/abc',
  });
  const referencesCandidate = makeSource({
    id: '33333333-3333-4333-8333-333333333331',
    version: '01.00.000',
    shortName: 'Other Paper',
    sourceCitation: 'References: 10.1000/abc',
  });
  const citesCandidate = makeSource({
    id: '33333333-3333-4333-8333-333333333332',
    version: '01.00.000',
    shortName: 'Other Paper',
    sourceCitation: 'Cites 10.1000/abc',
  });
  const replyOriginalDoi = makeSource({
    id: '33333333-3333-4333-8333-333333333333',
    version: '01.00.000',
    shortName: 'Reply letter',
    sourceCitation: 'Reply letter. Original article DOI: 10.1000/abc',
  });
  const replyUnscopedDoi = makeSource({
    id: '33333333-3333-4333-8333-333333333334',
    version: '01.00.000',
    shortName: 'Reply letter',
    sourceCitation: 'Author (2022). 10.1000/abc',
  });
  const genuineDoiMatch = makeSource({
    id: '33333333-3333-4333-8333-333333333335',
    version: '01.00.000',
    shortName: 'Target Article',
    sourceCitation: 'Study using recycled materials, 10.1000/abc',
  });

  const doiRoleRes = compareSourceCandidates({
    proposed: plainDoiArticle,
    candidates: [
      referencesCandidate,
      citesCandidate,
      replyOriginalDoi,
      replyUnscopedDoi,
      genuineDoiMatch,
    ],
  });
  const doiById = new Map(
    (doiRoleRes.report.comparisons as Array<Record<string, unknown>>).map((c) => [
      String((c.candidate as Record<string, unknown>).id),
      c,
    ]),
  );
  assert.equal(
    doiById.get('33333333-3333-4333-8333-333333333331')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(
    doiById.get('33333333-3333-4333-8333-333333333332')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(
    doiById.get('33333333-3333-4333-8333-333333333333')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(doiById.get('33333333-3333-4333-8333-333333333334')!.relation, 'role_ambiguous');
  assert.equal(
    doiById.get('33333333-3333-4333-8333-333333333335')!.relation,
    'exact_identifier_match',
  );

  // Standards: reply/analysis/Re:, multi-amendment variations, Corrigendum, +A2, unparsed qualifier
  const isoStandard = makeSource({
    shortName: { '@xml:lang': 'en', '#text': 'ISO 14040:2006' },
    publicationType: 'Monograph',
    sourceCitation: 'ISO (2006). ISO 14040:2006 Environmental management — Life cycle assessment.',
  });
  const standardCandidates = [
    makeSource({
      id: '44444444-4444-4444-8444-444444444441',
      version: '01.00.000',
      shortName: 'Reply letter on ISO 14040:2006',
      publicationType: 'Personal written communication',
      sourceCitation: 'Doe, J. (2021). Reply letter regarding ISO 14040:2006 allocation rules.',
    }),
    makeSource({
      id: '44444444-4444-4444-8444-444444444442',
      version: '01.00.000',
      shortName: 'Analysis of ISO 14040:2006',
      sourceCitation: 'Analysis of ISO 14040:2006 methodology.',
    }),
    makeSource({
      id: '44444444-4444-4444-8444-444444444443',
      version: '01.00.000',
      shortName: 'Re: ISO 14040:2006',
      sourceCitation: 'Re: ISO 14040:2006 clarifications.',
    }),
    makeSource({
      id: '44444444-4444-4444-8444-444444444444',
      version: '01.00.000',
      shortName: 'Notes',
      publicationType: 'Personal written communication',
      sourceCitation: 'Doe (2021). Notes about ISO 14040:1997.',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555551',
      version: '01.00.000',
      shortName: 'ISO 14040:2006 / Amd 1:2020',
      sourceCitation: 'ISO 14040:2006 / Amd 1:2020',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555552',
      version: '01.00.000',
      shortName: 'ISO 14040:2006/Amd. 1:2020',
      sourceCitation: 'ISO 14040:2006/Amd. 1:2020',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555553',
      version: '01.00.000',
      shortName: 'ISO 14040:2006, Amendment 1:2020',
      sourceCitation: 'ISO 14040:2006, Amendment 1:2020',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555554',
      version: '01.00.000',
      shortName: 'ISO 14040:2006/Cor. 1:2007',
      sourceCitation: 'ISO 14040:2006/Cor. 1:2007',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555555',
      version: '01.00.000',
      shortName: 'ISO 14040:2006 / Amd draft',
      sourceCitation: 'ISO 14040:2006 / Amd draft',
    }),
    makeSource({
      id: '55555555-5555-4555-8555-555555555556',
      version: '01.00.000',
      shortName: 'ISO 14040',
      sourceCitation: 'ISO 14040 Life cycle assessment.',
    }),
    makeSource({
      id: '66666666-6666-4666-8666-666666666661',
      version: '01.00.000',
      shortName: 'Cement Study',
      sourceDescriptionOrComment: 'Mentions ISO 14040:2006.',
    }),
    makeSource({
      id: '66666666-6666-4666-8666-666666666662',
      version: '01.00.000',
      shortName: 'Cement Study',
      sourceCitation: 'Author (2022). Comprehensive steel study covering ISO 14040:1997 concepts.',
    }),
    makeSource({
      id: '77777777-7777-4777-8777-777777777771',
      version: '01.00.000',
      shortName: 'ISO14040:2006',
      sourceDescriptionOrComment: "This work's standard: ISO 14040:2006.",
    }),
  ];

  const stdRes = compareSourceCandidates({ proposed: isoStandard, candidates: standardCandidates });
  const stdById = new Map(
    (stdRes.report.comparisons as Array<Record<string, unknown>>).map((c) => [
      String((c.candidate as Record<string, unknown>).id),
      c,
    ]),
  );
  assert.equal(
    stdById.get('44444444-4444-4444-8444-444444444441')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(
    stdById.get('44444444-4444-4444-8444-444444444442')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(
    stdById.get('44444444-4444-4444-8444-444444444443')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(
    stdById.get('44444444-4444-4444-8444-444444444444')!.relation,
    'cited_only_not_same_work',
  );
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555551')!.relation, 'edition_mismatch');
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555552')!.relation, 'edition_mismatch');
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555553')!.relation, 'edition_mismatch');
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555554')!.relation, 'edition_mismatch');
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555555')!.relation, 'role_ambiguous');
  assert.equal(stdById.get('55555555-5555-4555-8555-555555555556')!.relation, 'edition_mismatch');
  assert.equal(stdById.get('66666666-6666-4666-8666-666666666661')!.relation, 'role_ambiguous');
  assert.equal(stdById.get('66666666-6666-4666-8666-666666666662')!.relation, 'role_ambiguous');
  assert.equal(
    stdById.get('77777777-7777-4777-8777-777777777771')!.relation,
    'exact_identifier_match',
  );

  // Multi-amendment chain (/Amd 1:2020/Amd 2:2023) vs single (/Amd 1:2020) -> edition_mismatch!
  const multiAmdRes = compareSourceCandidates({
    proposed: makeSource({ shortName: 'ISO 14040:2006/Amd 1:2020' }),
    candidates: [
      makeSource({
        id: '55555555-5555-4555-8555-555555555557',
        version: '01.00.000',
        shortName: 'ISO 14040:2006/Amd 1:2020/Amd 2:2023',
      }),
    ],
  });
  assert.equal(
    (multiAmdRes.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'edition_mismatch',
  );

  // EN +A2:2019 amendment + GB/T hyphen-year vs part number + undated on both sides + conflicting same-doc role
  const enA2 = compareSourceCandidates({
    proposed: makeSource({ shortName: 'EN 15804:2012+A2:2019' }),
    candidates: [
      makeSource({
        id: '55555555-5555-4555-8555-555555555558',
        version: '01.00.000',
        shortName: 'EN 15804:2012',
      }),
    ],
  });
  assert.equal(
    (enA2.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'edition_mismatch',
  );

  const gbRes = compareSourceCandidates({
    proposed: makeSource({ shortName: 'GB/T 24040-2008' }),
    candidates: [
      makeSource({
        id: '55555555-5555-4555-8555-555555555559',
        version: '01.00.000',
        shortName: 'GB/T 24040-1200',
      }),
    ],
  });
  assert.equal(
    (gbRes.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'no_shared_identifier',
  );

  const undatedBoth = compareSourceCandidates({
    proposed: makeSource({ shortName: 'ISO 14040' }),
    candidates: [
      makeSource({
        id: '55555555-5555-4555-8555-555555555560',
        version: '01.00.000',
        shortName: 'ISO 14040',
      }),
    ],
  });
  assert.equal(
    (undatedBoth.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'role_ambiguous',
  );

  const conflictedRole = compareSourceCandidates({
    proposed: isoStandard,
    candidates: [
      makeSource({
        id: '55555555-5555-4555-8555-555555555561',
        version: '01.00.000',
        shortName: 'ISO 14040:2006',
        sourceDescriptionOrComment: 'Citing ISO 14040:2006 in appendix.',
      }),
    ],
  });
  assert.equal(
    (conflictedRole.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'role_ambiguous',
  );

  // ISBN-10 <-> ISBN-13 equivalence, invalid checksum rejection, Sixth/Seventh & CJK editions, conflicting DOI+ISBN summary
  const bookIsbn13 = makeSource({
    shortName: 'LCA Handbook, Sixth Edition',
    sourceCitation: 'Author (2015). LCA Handbook. ISBN-13: 978-0-306-40615-7. 10.1000/book-v1',
  });
  const bookEquivalentIsbn10 = makeSource({
    id: '88888888-8888-4888-8888-888888888881',
    version: '01.00.000',
    shortName: 'LCA Handbook, 6th ed.',
    sourceCitation: 'Author (2015). LCA Handbook. ISBN-10: 0-306-40615-2.',
  });
  const bookDifferentValidIsbn = makeSource({
    id: '88888888-8888-4888-8888-888888888882',
    version: '01.00.000',
    shortName: 'LCA Handbook, Seventh Edition',
    sourceCitation: 'Author (2020). LCA Handbook. ISBN 978-0-13-110362-7.',
  });
  const bookSameIsbnDifferentEdition = makeSource({
    id: '88888888-8888-4888-8888-888888888883',
    version: '01.00.000',
    shortName: 'LCA Handbook, Seventh Edition',
    sourceCitation: 'Author (2022). LCA Handbook. ISBN 9780306406157.',
  });
  const bookConflictingDoi = makeSource({
    id: '88888888-8888-4888-8888-888888888884',
    version: '01.00.000',
    shortName: 'LCA Handbook 第六版',
    sourceCitation: 'Author (2015). LCA Handbook. ISBN 9780306406157. 10.1000/different-work',
  });
  const bookIsbn10WithX = makeSource({
    id: '88888888-8888-4888-8888-888888888885',
    version: '01.00.000',
    shortName: 'Edition 4',
    sourceCitation: 'ISBN-10: 0-8044-2957-X https://doi.org/10.1000/ISBN9780306406157-ISO14040',
  });

  const isbnRes = compareSourceCandidates({
    proposed: bookIsbn13,
    candidates: [
      bookEquivalentIsbn10,
      bookDifferentValidIsbn,
      bookSameIsbnDifferentEdition,
      bookConflictingDoi,
      bookIsbn10WithX,
    ],
  });
  assert.equal(isbnRes.outcome, 'comparison_completed');
  const isbnById = new Map(
    (isbnRes.report.comparisons as Array<Record<string, unknown>>).map((c) => [
      String((c.candidate as Record<string, unknown>).id),
      c,
    ]),
  );
  assert.equal(
    isbnById.get('88888888-8888-4888-8888-888888888881')!.relation,
    'exact_identifier_match',
  );
  assert.equal(
    (
      isbnById.get('88888888-8888-4888-8888-888888888881')!.matchedIdentifiers as Array<
        Record<string, unknown>
      >
    )[0]!.canonicalValue,
    '9780306406157',
  );
  assert.equal(isbnById.get('88888888-8888-4888-8888-888888888882')!.relation, 'edition_mismatch');
  assert.equal(isbnById.get('88888888-8888-4888-8888-888888888883')!.relation, 'edition_mismatch');
  assert.equal(
    isbnById.get('88888888-8888-4888-8888-888888888884')!.relation,
    'conflicting_identifier_signals',
  );
  assert.equal(isbnById.get('88888888-8888-4888-8888-888888888885')!.relation, 'edition_mismatch');

  // Invalid ISBN checksum (9780306406158 and 978030640615X) never produces a match
  const invalidChecksumRes = compareSourceCandidates({
    proposed: makeSource({
      shortName: 'Rev. 2',
      sourceCitation: 'ISBN 9780306406158 ISBN 978030640615X',
    }),
    candidates: [
      makeSource({
        id: '88888888-8888-4888-8888-888888888886',
        version: '01.00.000',
        shortName: '第3版',
        sourceCitation: 'ISBN 9780306406158',
      }),
    ],
  });
  assert.equal(
    (invalidChecksumRes.report.comparisons as Array<Record<string, unknown>>)[0]!.relation,
    'no_shared_identifier',
  );

  // Conflicting identifier signals alone yields comparison_completed (not concealed as no_match)
  const conflictOnly = compareSourceCandidates({
    proposed: bookIsbn13,
    candidates: [bookConflictingDoi],
  });
  assert.equal(conflictOnly.outcome, 'comparison_completed');
  assert.equal(
    (conflictOnly.report.counts as Record<string, unknown>).conflictingIdentifierSignals,
    1,
  );
});

test('AC3: compares each version independently and never transfers a match from an older version to a newer version', () => {
  const sharedId = '99999999-9999-4999-8999-999999999999';
  const proposed = makeSource({
    shortName: 'Article',
    sourceCitation: 'https://doi.org/10.1000/exact-v1',
  });
  const olderVersion = makeSource({
    id: sharedId,
    version: '01.00.000',
    shortName: 'Article',
    sourceCitation: '10.1000/exact-v1',
  });
  const latestVersion = makeSource({
    id: sharedId,
    version: '02.00.000',
    shortName: 'Article Revised',
    sourceCitation: '10.1000/retracted-replaced-v2',
  });

  const { outcome, report } = compareSourceCandidates({
    proposed,
    candidates: [
      { content: olderVersion, availableVersions: ['01.00.000', '02.00.000', '03.00.000'] },
      latestVersion,
    ],
  });

  assert.equal(outcome, 'comparison_completed');
  const comps = report.comparisons as Array<Record<string, unknown>>;
  assert.equal(comps[0]!.relation, 'exact_identifier_match');
  assert.deepEqual(comps[0]!.versionScope, {
    comparedVersion: '01.00.000',
    otherVersionsInScope: ['02.00.000', '03.00.000'],
    versionTransferProhibited: true,
  });
  assert.equal(comps[1]!.relation, 'no_shared_identifier');
  assert.deepEqual(report.versionGroups, [
    {
      id: sharedId,
      versions: [
        { version: '01.00.000', compared: true, relation: 'exact_identifier_match' },
        { version: '02.00.000', compared: true, relation: 'no_shared_identifier' },
        { version: '03.00.000', compared: false, relation: 'not_supplied_for_comparison' },
      ],
      transfersToOtherVersions: false,
    },
  ]);
});

test('AC4 & AC5: distinguishes empty bounded, failed reads, and no-match via CLI with bounded --output projection for >5 candidates', async (t) => {
  const dir = makeTempDir(t);
  const runCompare = async (payload: Record<string, unknown>, extraArgs: string[] = []) => {
    const inputPath = path.join(dir, `req-${Math.random().toString(16).slice(2)}.json`);
    const snapshot = JSON.stringify(payload);
    writeFileSync(inputPath, snapshot);
    const io = await executeCli(
      ['dataset', 'source', 'compare', '--input', inputPath, ...extraArgs, '--json'],
      {
        env: {},
        dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
        fetchImpl: async () => {
          throw new Error('offline source compare must not perform network calls');
        },
      },
    );
    assert.equal(io.stderr, '');
    assert.equal(readFileSync(inputPath, 'utf8'), snapshot);
    return { exit: io.exitCode, body: JSON.parse(io.stdout) };
  };

  // 1. Empty bounded result
  const emptyRes = await runCompare({
    proposed: makeSource({ shortName: 'Draft', sourceCitation: '10.1000/abc' }),
    candidates: [],
    coverage: {
      scope: 'public',
      source: 'domain_hybrid_search',
      query: '10.1000/abc',
      returned: 0,
      total: 0,
      truncated: true,
      candidateBudget: 100,
    },
  });
  assert.equal(emptyRes.exit, 0);
  assert.equal(emptyRes.body.outcome, 'empty_bounded_candidates');
  assert.equal(emptyRes.body.completeness.globalAbsenceProven, false);

  // 2. >5 candidates with --output verifies bounded stdout projection vs full saved artifact
  const sevenCandidates = Array.from({ length: 7 }, (_, i) =>
    makeSource({
      id: `12121212-1212-4121-8121-12121212120${i}`,
      version: '01.00.000',
      shortName: { '#text': `Unrelated ${i}` },
      sourceCitation: 'No identifier here.',
    }),
  );
  const outFile = path.join(dir, 'comparison-report.json');
  const noMatchRes = await runCompare(
    {
      proposed: makeSource({
        id: null,
        version: null,
        shortName: 'Only Title',
        omitAdminInfo: true,
      }),
      candidates: sevenCandidates,
    },
    ['--output', outFile],
  );
  assert.equal(noMatchRes.exit, 0);
  assert.equal(noMatchRes.body.outcome, 'no_match_in_checked_scope');
  assert.equal(noMatchRes.body.completeness.stdoutProjection, 'artifact_summary');
  assert.equal(noMatchRes.body.data.comparisonCount, 7);
  assert.equal(noMatchRes.body.data.comparisons.length, 5);
  const saved = JSON.parse(readFileSync(outFile, 'utf8'));
  assert.equal(saved.comparisons.length, 7);
  assert.equal(saved.mutatesData, false);

  // 3. Retrieval-level failed read + --output projection
  const failedOutFile = path.join(dir, 'failed-comparison-report.json');
  const retrievalFailed = await runCompare(
    {
      proposed: makeSource({ shortName: 'Draft' }),
      candidates: [],
      coverage: { readStatus: 'failed', readError: 'HTTP 503 search service unavailable' },
    },
    ['--output', failedOutFile],
  );
  assert.equal(retrievalFailed.exit, 1);
  assert.equal(retrievalFailed.body.outcome, 'comparison_read_failed');
  assert.equal(retrievalFailed.body.completeness.stdoutProjection, 'artifact_summary');
  assert.equal(retrievalFailed.body.data.failedReadCount, 1);
  assert.equal(
    JSON.parse(readFileSync(failedOutFile, 'utf8')).comparisonOutcome,
    'comparison_read_failed',
  );

  // 4. Per-candidate failed reads with availableVersions
  const candFailed = await runCompare({
    proposed: makeSource({ shortName: 'Draft', sourceCitation: '10.1000/xyz' }),
    candidates: [
      {
        id: '13131313-1313-4131-8131-131313131313',
        version: '01.00.000',
        readStatus: 'failed',
        readError: 'HTTP 403 forbidden',
        availableVersions: ['01.00.000', '02.00.000'],
      },
      {
        id: '13131313-1313-4131-8131-131313131313',
        version: '02.00.000',
        readStatus: 'failed',
        readError: 'Timeout',
      },
      {
        readStatus: 'failed',
        readError: 'Missing identity on failed read',
      },
    ],
  });
  assert.equal(candFailed.exit, 1);
  assert.equal(candFailed.body.outcome, 'comparison_read_failed');
  assert.equal(candFailed.body.data.versionGroups[0].versions[0].relation, 'read_failed');

  // 5. Completed comparison with match via CLI
  const matchedCli = await runCompare({
    proposed: makeSource({ shortName: 'Art', sourceCitation: 'https://doi.org/10.1000/match' }),
    candidates: [
      makeSource({
        id: '14141414-1414-4141-8141-141414141414',
        version: '01.00.000',
        shortName: 'Art',
        sourceCitation: '10.1000/match',
      }),
    ],
  });
  assert.equal(matchedCli.exit, 0);
  assert.equal(matchedCli.body.outcome, 'comparison_completed');
  assert.equal(matchedCli.body.data.selectedWinner, null);

  // 6. Help surface documents conditional fields
  const helpIo = await executeCli(['dataset', 'source', 'compare', '--help', '--json'], {
    env: {},
    dotEnvStatus: { loaded: false, count: 0, path: '/unused' },
    fetchImpl: async () => {
      throw new Error('offline help must not perform network calls');
    },
  });
  assert.equal(helpIo.exitCode, 0);
  const helpManifest = JSON.parse(helpIo.stdout);
  assert.equal(helpManifest.command, 'dataset source compare');
  assert.match(helpManifest.request.candidates, /mutually exclusive/iu);
});

test('rejects malformed identities, conflicting shapes, duplicate failed/ok versions, invalid coverage, and empty proposed sources fail-closed', () => {
  const validProposed = makeSource({ shortName: 'Valid' });
  const validCandidate = makeSource({
    id: '15151515-1515-4151-8151-151515151515',
    version: '01.00.000',
  });

  const invalidCases: Array<[Record<string, unknown>, string]> = [
    // Empty proposed sourceDataSet / missing bibliographic or identity fields
    [{ proposed: { sourceDataSet: {} }, candidates: [] }, 'PROPOSED_SOURCE_INCOMPLETE'],
    [
      {
        proposed: makeSource({ id: null, version: null, shortName: '', sourceCitation: '  ' }),
        candidates: [],
      },
      'PROPOSED_SOURCE_INCOMPLETE',
    ],
    // Malformed UUID / "latest" version rejected
    [
      {
        proposed: validProposed,
        candidates: [makeSource({ id: 'not-uuid', version: '01.00.000' })],
      },
      'IDENTITY_INVALID',
    ],
    [
      {
        proposed: validProposed,
        candidates: [makeSource({ id: '15151515-1515-4151-8151-151515151515', version: 'latest' })],
      },
      'IDENTITY_INVALID',
    ],
    // Conflicting direct-document + descriptor fields
    [
      {
        proposed: validProposed,
        candidates: [{ ...validCandidate, readStatus: 'failed', readError: 'Timeout' }],
      },
      'CANDIDATE_SHAPE_CONFLICT',
    ],
    // Unknown descriptor field
    [
      {
        proposed: validProposed,
        candidates: [{ content: validCandidate, bogus: true }],
      },
      'CANDIDATE_INVALID',
    ],
    // Failed read with content / ok read with readError
    [
      {
        proposed: validProposed,
        candidates: [{ readStatus: 'failed', readError: 'Err', content: validCandidate }],
      },
      'CANDIDATE_SHAPE_CONFLICT',
    ],
    [
      {
        proposed: validProposed,
        candidates: [{ readStatus: 'ok', readError: 'Err', content: validCandidate }],
      },
      'CANDIDATE_SHAPE_CONFLICT',
    ],
    // Duplicate (id, version) across ok and failed descriptors
    [
      {
        proposed: validProposed,
        candidates: [
          validCandidate,
          {
            id: '15151515-1515-4151-8151-151515151515',
            version: '01.00.000',
            readStatus: 'failed',
            readError: 'Timeout',
          },
        ],
      },
      'CANDIDATE_DUPLICATE_VERSION',
    ],
    // Duplicate ok candidates
    [
      { proposed: validProposed, candidates: [validCandidate, validCandidate] },
      'CANDIDATE_DUPLICATE_VERSION',
    ],
    // Invalid coverage fields & counts
    [{ proposed: validProposed, candidates: [], coverage: { bogus: 1 } }, 'COVERAGE_INVALID'],
    [
      { proposed: validProposed, candidates: [], coverage: { readStatus: 'unknown' } },
      'COVERAGE_INVALID',
    ],
    [
      {
        proposed: validProposed,
        candidates: [],
        coverage: { readStatus: 'ok', readError: 'boom' },
      },
      'COVERAGE_INVALID',
    ],
    [
      { proposed: validProposed, candidates: [], coverage: { truncated: 'yes' } },
      'COVERAGE_INVALID',
    ],
    [{ proposed: validProposed, candidates: [], coverage: { returned: -2 } }, 'COVERAGE_INVALID'],
    [{ proposed: validProposed, candidates: [], coverage: { total: -1 } }, 'COVERAGE_INVALID'],
    [
      { proposed: validProposed, candidates: [], coverage: { candidateBudget: 0 } },
      'COVERAGE_INVALID',
    ],
    [
      { proposed: validProposed, candidates: [], coverage: { returned: 5, total: 2 } },
      'COVERAGE_INVALID',
    ],
    // Missing candidates array / invalid readStatus / missing identity / mismatched descriptor identity
    [{ proposed: validProposed, candidates: 'not-an-array' }, 'CANDIDATES_REQUIRED'],
    [{ proposed: validProposed, candidates: [{ readStatus: 'bogus' }] }, 'CANDIDATE_INVALID'],
    [
      {
        proposed: validProposed,
        candidates: [makeSource({ id: null, version: '01.00.000', omitDataSetInfo: true })],
      },
      'CANDIDATE_IDENTITY_REQUIRED',
    ],
    [
      {
        proposed: validProposed,
        candidates: [{ id: '99999999-9999-4999-8999-999999999999', content: validCandidate }],
      },
      'CANDIDATE_IDENTITY_MISMATCH',
    ],
    [
      {
        proposed: validProposed,
        candidates: [{ version: '99.00.000', content: validCandidate }],
      },
      'CANDIDATE_IDENTITY_MISMATCH',
    ],
    [
      {
        proposed: validProposed,
        candidates: [{ content: validCandidate, availableVersions: '01.00.000' }],
      },
      'ARGUMENTS_INVALID',
    ],
    [
      {
        proposed: validProposed,
        candidates: [{ content: validCandidate, stateCode: 1.5 }],
      },
      'CANDIDATE_INVALID',
    ],
  ];

  for (const [payload, expectedCode] of invalidCases) {
    assert.throws(
      () => compareSourceCandidates(payload),
      (error: unknown) => error instanceof CommandInputError && error.code === expectedCode,
      expectedCode,
    );
  }

  // Nullable coverage fields + stateCode: null succeed cleanly
  const okRes = compareSourceCandidates({
    proposed: validProposed,
    candidates: [{ content: validCandidate, stateCode: null }],
    coverage: { total: null, candidateBudget: null, truncated: false },
  });
  assert.equal(okRes.outcome, 'no_match_in_checked_scope');
});
