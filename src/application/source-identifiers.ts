import { contentDigest } from '../shared/json-content-digest.js';
import { CommandInputError } from '../shared/command-result.js';
import { isObject, object, type JsonObject } from './dataset-types.js';

export type SourceIdentifierKind = 'doi' | 'standard' | 'isbn';
export type SourceIdentifierRole = 'own' | 'cited' | 'ambiguous';

export type ExtractedSourceIdentifier = {
  kind: SourceIdentifierKind;
  originalValue: string;
  canonicalValue: string;
  inputForm: string;
  field: 'shortName' | 'sourceCitation' | 'sourceDescriptionOrComment' | 'permanentDataSetURI';
  role: SourceIdentifierRole;
  roleBasis: string;
  seriesKey: string | null;
  editionKey: string | null;
};

type RawIdentifierHit = ExtractedSourceIdentifier & { start: number; end: number };

export type ExtractedSourceProfile = {
  id: string | null;
  version: string | null;
  contentDigest: string;
  shortName: Record<string, string>;
  publicationType: string | null;
  sourceCitation: string | null;
  sourceDescriptionOrComment: Record<string, string>;
  contacts: string[];
  classification: string[];
  permanentDataSetURI: string | null;
  attachmentUris: string[];
  malformedAttachmentCount: number;
  editionLabel: string | null;
  identifiers: ExtractedSourceIdentifier[];
};

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;
const EXACT_VERSION_PATTERN = /^\d{2}\.\d{2}\.\d{3}$/u;

const DOI_URL_PATTERN = /https?:\/\/(?:dx\.)?doi\.org\/[^\s<>"'`]+/giu;
const DOI_PREFIXED_OR_PLAIN_PATTERN =
  /(?:doi: ?)(10\.\d{4,9}\/[^\s<>"'`]+)|\b(10\.\d{4,9}\/[^\s<>"'`]+)/giu;

const STANDARD_BASE_PATTERN =
  /\b((?:DIN EN ISO|EN ISO|ISO\/IEC|ISO\/TR|ISO\/TS|ISO|IEC|CEN\/TR|CEN|EN|GB\/T|GB|ASTM|PAS) ?[A-Z]?\d+(?:-\d+)*)(?::(\d{4}))?\b/giu;

const STANDARD_AMENDMENT_STEP_PATTERN =
  /^(?: ?\/ ?| ?, ?)(?:Amd\.?|Amendment|Cor\.?|Corrigendum) ?(\d+):(\d{4})\b|^(?: ?\+ ?)(A\d+):(\d{4})\b/iu;

const STANDARD_UNPARSED_QUALIFIER_PATTERN =
  /^(?: ?\/ ?| ?, ?| ?\+ ?)(?:Amd|Amendment|Cor|Corrigendum|A\d|Ed\.?|Edition|Rev\.?)/iu;

const ISBN_PATTERN = /\bISBN(?:-(?:10|13))?:? ?((?:97[89][ -]?)?(?:\d[ -]?){9}[\dX])\b/giu;

const EDITION_LABEL_PATTERN =
  /\b(?:(\d+)(?:st|nd|rd|th) ed(?:ition|\.)?|ed(?:ition|\.)? (\d+)|rev(?:ision|\.)? (\d+)|(first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth|eleventh|twelfth) edition)\b|第(\d+|[一二三四五六七八九十])版/iu;

const CITING_PREFIX_PATTERN =
  /(?:\b(?:references?|re):|\b(?:reply to|response to|comment on|commentary on|letter regarding|letter on|letter to|analysis of|erratum to|corrigendum to|rebuttal to|critique of|review of|original (?:article|paper|work|standard|source)|cites|citing|cited(?: in| from)?|quotes|quoting|based on|according to|in accordance with|as defined in|referencing|refers? to|see also|following|compared with|adapted from|derived from|supplementary to|companion to|per)\b|(?:回复|回应|评论|勘误|引用|参考文献|原文献|依据|参考|参照|按照|基于|摘自))/iu;

const RESPONSE_GENRE_PATTERN =
  /\b(?:reply letter|response letter|letter to the editor|reply to|response to|comment on|commentary on|erratum|corrigendum|rebuttal)\b|(?:回复信|回应信|读者来信|评论文章|勘误)/iu;

const SELF_MARKER_PATTERN =
  /\b(?:this (?:work|source|article|standard|book|reply|letter)(?:'s)? (?:doi|isbn|standard)|self[- ]?doi)\b/iu;

const ORDINAL_EDITIONS: Record<string, string> = {
  first: '1',
  second: '2',
  third: '3',
  fourth: '4',
  fifth: '5',
  sixth: '6',
  seventh: '7',
  eighth: '8',
  ninth: '9',
  tenth: '10',
  eleventh: '11',
  twelfth: '12',
};

const CJK_EDITIONS: Record<string, string> = {
  一: '1',
  二: '2',
  三: '3',
  四: '4',
  五: '5',
  六: '6',
  七: '7',
  八: '8',
  九: '9',
  十: '10',
};

export function collapseWhitespace(value: string): string {
  return value.replace(/\s+/gu, ' ').trim();
}

export function optionalString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

export function assertExactUuid(value: string, label: string): string {
  if (!UUID_PATTERN.test(value)) {
    throw new CommandInputError('IDENTITY_INVALID', `${label} must be a valid UUID.`);
  }
  return value.toLowerCase();
}

export function assertExactVersion(value: string, label: string): string {
  if (!EXACT_VERSION_PATTERN.test(value)) {
    throw new CommandInputError(
      'IDENTITY_INVALID',
      `${label} must be an exact version in 00.00.000 format (not "latest").`,
    );
  }
  return value;
}

function extractLangEntries(value: unknown): Array<{ lang: string; text: string }> {
  const entries = Array.isArray(value) ? value : [value];
  const results: Array<{ lang: string; text: string }> = [];
  for (const entry of entries) {
    if (typeof entry === 'string') {
      const normalized = collapseWhitespace(entry);
      if (normalized) results.push({ lang: '_default', text: normalized });
    } else if (isObject(entry)) {
      const rawText = optionalString(entry['#text']);
      if (rawText) {
        const lang = optionalString(entry['@xml:lang']) ?? '_default';
        results.push({ lang, text: collapseWhitespace(rawText) });
      }
    }
  }
  return results;
}

function normalizeMultiLangMap(value: unknown): Record<string, string> {
  const entries = extractLangEntries(value);
  const grouped = new Map<string, string[]>();
  for (const entry of entries) {
    const list = grouped.get(entry.lang);
    if (list) list.push(entry.text);
    else grouped.set(entry.lang, [entry.text]);
  }
  return Object.fromEntries(
    [...grouped.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([k, v]) => [k, v.join(' | ')]),
  );
}

function normalizeAttachments(value: unknown): { uris: string[]; malformedCount: number } {
  if (value === undefined || value === null) return { uris: [], malformedCount: 0 };
  const entries = Array.isArray(value) ? value : [value];
  const uris = new Set<string>();
  let malformedCount = 0;
  for (const entry of entries) {
    const uri = optionalString(isObject(entry) ? entry['@uri'] : entry);
    if (uri) uris.add(uri);
    else malformedCount += 1;
  }
  return { uris: [...uris].sort(), malformedCount };
}

function normalizeContacts(value: unknown): string[] {
  const entries = Array.isArray(value) ? value : [value];
  const contacts = new Set<string>();
  for (const entry of entries) {
    if (!isObject(entry)) continue;
    const refId = optionalString(entry['@refObjectId']);
    if (!refId) continue;
    const version = optionalString(entry['@version']) ?? '';
    const refType = optionalString(entry['@type']) ?? '';
    const uri = optionalString(entry['@uri']) ?? '';
    contacts.add(`${refId.toLowerCase()}@${version}|${refType}|${uri}`);
  }
  return [...contacts].sort();
}

function normalizeClassifications(value: unknown): string[] {
  if (!isObject(value)) return [];
  const raw = value['common:classification'];
  const groups = Array.isArray(raw) ? raw : [raw];
  const items = new Set<string>();
  for (const group of groups) {
    if (!isObject(group)) continue;
    const systemName = optionalString(group['@name']) ?? '';
    const rawClasses = group['common:class'];
    const classes = Array.isArray(rawClasses) ? rawClasses : [rawClasses];
    for (const item of classes) {
      if (!isObject(item)) continue;
      const level = optionalString(item['@level']) ?? '';
      const classId = optionalString(item['@classId']) ?? '';
      const label = optionalString(item['#text']) ?? '';
      if (classId || label) {
        items.add(`${systemName}|${level}:${classId}:${collapseWhitespace(label)}`);
      }
    }
  }
  return [...items].sort();
}

function trimTrailingDoiPunctuation(raw: string): string {
  let value = raw;
  while (value.length > 0) {
    const last = value.at(-1)!;
    if ('.,;:!?\'"'.includes(last)) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === ')' && value.split('(').length < value.split(')').length) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === ']' && value.split('[').length < value.split(']').length) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === '}' && value.split('{').length < value.split('}').length) {
      value = value.slice(0, -1);
      continue;
    }
    break;
  }
  return value;
}

function decodeDoiSuffix(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function splitAdjacentDoiToken(captured: string): string {
  const splitIdx = captured.search(/;(?:10\.\d{4,9}\/|doi:|https?:\/\/)/iu);
  return splitIdx >= 0 ? captured.slice(0, splitIdx) : captured;
}

function isValidIsbn10(digits: string): boolean {
  let sum = 0;
  for (let i = 0; i < 10; i += 1) {
    const ch = digits[i]!;
    const val = ch === 'X' ? 10 : Number(ch);
    sum += (10 - i) * val;
  }
  return sum % 11 === 0;
}

function isValidIsbn13(digits: string): boolean {
  if (!/^\d{13}$/u.test(digits)) return false;
  let sum = 0;
  for (let i = 0; i < 13; i += 1) {
    sum += Number(digits[i]!) * (i % 2 === 0 ? 1 : 3);
  }
  return sum % 10 === 0;
}

function convertIsbn10ToIsbn13(isbn10: string): string {
  const core = `978${isbn10.slice(0, 9)}`;
  let sum = 0;
  for (let i = 0; i < 12; i += 1) {
    sum += Number(core[i]!) * (i % 2 === 0 ? 1 : 3);
  }
  const check = (10 - (sum % 10)) % 10;
  return `${core}${check}`;
}

function localClausePrefix(textValue: string, matchIndex: number): string {
  const windowStart = Math.max(0, matchIndex - 120);
  const slice = textValue.slice(windowStart, matchIndex);
  const lastSentenceBreak = Math.max(
    slice.lastIndexOf('. '),
    slice.lastIndexOf('; '),
    slice.lastIndexOf('! '),
    slice.lastIndexOf('? '),
  );
  return lastSentenceBreak >= 0 ? slice.slice(lastSentenceBreak + 2) : slice;
}

function classifyRole(params: {
  kind: SourceIdentifierKind;
  field: ExtractedSourceIdentifier['field'];
  textValue: string;
  matchIndex: number;
  responseGenre: boolean;
}): { role: SourceIdentifierRole; roleBasis: string } {
  const prefix = localClausePrefix(params.textValue, params.matchIndex);
  if (SELF_MARKER_PATTERN.test(prefix)) {
    return { role: 'own', roleBasis: 'explicit_self_declaration' };
  }
  if (CITING_PREFIX_PATTERN.test(prefix)) {
    return { role: 'cited', roleBasis: 'citing_phrase_context' };
  }
  if (params.responseGenre) {
    if (params.kind === 'standard') {
      return { role: 'cited', roleBasis: 'response_or_communication_genre' };
    }
    return { role: 'ambiguous', roleBasis: 'response_genre_identifier_role_unestablished' };
  }
  if (params.field === 'sourceDescriptionOrComment') {
    return { role: 'ambiguous', roleBasis: 'description_only_role_unestablished' };
  }
  if (params.kind === 'standard' && params.field === 'sourceCitation') {
    const trimmedPrefix = prefix.trim();
    const isPrimaryLead =
      params.matchIndex <= 20 ||
      /^(?:(?:DIN EN ISO|EN ISO|ISO|IEC|CEN|EN|GB|ASTM|PAS)\b[^:]{0,40}\(\d{4}\)\.?\s*)$/iu.test(
        trimmedPrefix,
      );
    if (!isPrimaryLead) {
      return { role: 'ambiguous', roleBasis: 'embedded_standard_mention_role_unestablished' };
    }
  }
  return { role: 'own', roleBasis: 'primary_bibliographic_field' };
}

function parseStandardDesignation(
  collapsed: string,
  match: RegExpExecArray,
): {
  originalValue: string;
  end: number;
  seriesKey: string;
  editionKey: string | null;
  canonicalValue: string;
  unparsedQualifier: boolean;
} {
  const rawSeries = match[1]!;
  const colonYear = match[2];
  const collapsedSeries = rawSeries.toUpperCase().replace(/\s+/gu, ' ').trim();
  const authorityNormalized = collapsedSeries.replace(
    /^(DIN EN ISO|EN ISO|ISO\/IEC|ISO\/TR|ISO\/TS|ISO|IEC|CEN\/TR|CEN|EN|GB\/T|GB|ASTM|PAS)([A-Z]?\d)/u,
    '$1 $2',
  );

  let seriesKey = authorityNormalized;
  let editionKey: string | null = colonYear ?? null;
  if (!editionKey) {
    const trailingYear = authorityNormalized.match(/^(.+)-(\d{4})$/u);
    if (trailingYear) {
      const year = Number(trailingYear[2]);
      if (year >= 1900 && year <= 2199) {
        seriesKey = trailingYear[1]!;
        editionKey = trailingYear[2]!;
      }
    }
  }

  let end = match.index + match[0].length;
  const amendments: string[] = [];
  if (editionKey) {
    while (end < collapsed.length) {
      const tail = collapsed.slice(end);
      const step = STANDARD_AMENDMENT_STEP_PATTERN.exec(tail);
      if (!step) break;
      end += step[0].length;
      if (step[3]) {
        amendments.push(`+${step[3].toUpperCase()}:${step[4]!}`);
      } else {
        const isCor = /cor/iu.test(step[0]);
        amendments.push(`/${isCor ? 'COR' : 'AMD'}${step[1]!}:${step[2]!}`);
      }
    }
  }

  const unparsedQualifier = STANDARD_UNPARSED_QUALIFIER_PATTERN.test(collapsed.slice(end));
  const fullEdition = editionKey ? `${editionKey}${amendments.join('')}` : null;
  const canonicalValue = fullEdition ? `${seriesKey}:${fullEdition}` : seriesKey;

  return {
    originalValue: collapsed.slice(match.index, end),
    end,
    seriesKey,
    editionKey: fullEdition,
    canonicalValue,
    unparsedQualifier,
  };
}

function overlapsRange(ranges: Array<[number, number]>, start: number, end: number): boolean {
  return ranges.some(([rStart, rEnd]) => start < rEnd && end > rStart);
}

function extractIdentifiersFromText(
  rawText: string,
  field: ExtractedSourceIdentifier['field'],
  responseGenre: boolean,
): ExtractedSourceIdentifier[] {
  const collapsed = collapseWhitespace(rawText);
  const hits: RawIdentifierHit[] = [];
  const occupiedRanges: Array<[number, number]> = [];

  for (const match of collapsed.matchAll(DOI_URL_PATTERN)) {
    const rawMatched = match[0];
    const trimmedUrl = trimTrailingDoiPunctuation(rawMatched);
    const parsedUrl = new URL(trimmedUrl);
    const pathnameDoi = trimTrailingDoiPunctuation(parsedUrl.pathname.slice(1));
    if (!/^10\.\d{4,9}\/.+$/u.test(pathnameDoi)) continue;
    const start = match.index;
    const end = start + trimmedUrl.length;
    occupiedRanges.push([start, end]);
    const canonicalValue = decodeDoiSuffix(pathnameDoi).toLowerCase();
    const { role, roleBasis } = classifyRole({
      kind: 'doi',
      field,
      textValue: collapsed,
      matchIndex: start,
      responseGenre,
    });
    hits.push({
      kind: 'doi',
      originalValue: trimmedUrl,
      canonicalValue,
      inputForm: 'doi_url',
      field,
      role,
      roleBasis,
      seriesKey: null,
      editionKey: null,
      start,
      end,
    });
  }

  const doiPattern = new RegExp(
    DOI_PREFIXED_OR_PLAIN_PATTERN.source,
    DOI_PREFIXED_OR_PLAIN_PATTERN.flags,
  );
  let doiMatch: RegExpExecArray | null;
  while ((doiMatch = doiPattern.exec(collapsed)) !== null) {
    const start = doiMatch.index;
    const rawMatched = doiMatch[0];
    const fullCaptured = doiMatch[1] ?? doiMatch[2]!;
    const captured = splitAdjacentDoiToken(fullCaptured);
    const trimmed = trimTrailingDoiPunctuation(captured);
    const prefixLength = rawMatched.length - fullCaptured.length;
    const originalValue = rawMatched.slice(0, prefixLength) + trimmed;
    const end = start + originalValue.length;
    if (captured.length < fullCaptured.length) {
      doiPattern.lastIndex = end;
    }
    const slashIndex = trimmed.indexOf('/');
    if (slashIndex < 0 || slashIndex === trimmed.length - 1) continue;
    if (overlapsRange(occupiedRanges, start, end)) continue;
    occupiedRanges.push([start, end]);
    const inputForm = originalValue.toLowerCase().startsWith('doi:') ? 'doi_prefixed' : 'doi_plain';
    const canonicalValue = decodeDoiSuffix(trimmed).toLowerCase();
    const { role, roleBasis } = classifyRole({
      kind: 'doi',
      field,
      textValue: collapsed,
      matchIndex: start,
      responseGenre,
    });
    hits.push({
      kind: 'doi',
      originalValue,
      canonicalValue,
      inputForm,
      field,
      role,
      roleBasis,
      seriesKey: null,
      editionKey: null,
      start,
      end,
    });
  }

  for (const match of collapsed.matchAll(ISBN_PATTERN)) {
    const originalValue = match[0];
    const start = match.index;
    const end = start + originalValue.length;
    if (overlapsRange(occupiedRanges, start, end)) continue;
    const digits = match[1]!.replace(/[- ]/gu, '').toUpperCase();
    let canonicalValue: string | null = null;
    let inputForm: string;
    if (digits.length === 13 && isValidIsbn13(digits)) {
      canonicalValue = digits;
      inputForm = 'isbn_13';
    } else if (digits.length === 10 && isValidIsbn10(digits)) {
      canonicalValue = convertIsbn10ToIsbn13(digits);
      inputForm = 'isbn_10';
    } else {
      continue;
    }
    occupiedRanges.push([start, end]);
    const { role, roleBasis } = classifyRole({
      kind: 'isbn',
      field,
      textValue: collapsed,
      matchIndex: start,
      responseGenre,
    });
    hits.push({
      kind: 'isbn',
      originalValue,
      canonicalValue,
      inputForm,
      field,
      role,
      roleBasis,
      seriesKey: null,
      editionKey: null,
      start,
      end,
    });
  }

  for (const match of collapsed.matchAll(STANDARD_BASE_PATTERN)) {
    const start = match.index;
    const parsed = parseStandardDesignation(collapsed, match);
    if (overlapsRange(occupiedRanges, start, parsed.end)) continue;
    occupiedRanges.push([start, parsed.end]);
    const baseRole = classifyRole({
      kind: 'standard',
      field,
      textValue: collapsed,
      matchIndex: start,
      responseGenre,
    });
    const role: SourceIdentifierRole = parsed.unparsedQualifier ? 'ambiguous' : baseRole.role;
    const roleBasis = parsed.unparsedQualifier
      ? 'unparsed_standard_edition_qualifier'
      : baseRole.roleBasis;
    hits.push({
      kind: 'standard',
      originalValue: parsed.originalValue,
      canonicalValue: parsed.canonicalValue,
      inputForm: parsed.editionKey ? 'standard_with_edition' : 'standard_without_edition',
      field,
      role,
      roleBasis,
      seriesKey: parsed.seriesKey,
      editionKey: parsed.editionKey,
      start,
      end: parsed.end,
    });
  }

  return hits
    .sort((a, b) => a.start - b.start)
    .map(({ start: _start, end: _end, ...rest }) => rest);
}

function consolidateDocumentIdentifiers(
  hits: ExtractedSourceIdentifier[],
): ExtractedSourceIdentifier[] {
  const byKey = new Map<string, ExtractedSourceIdentifier[]>();
  for (const hit of hits) {
    const key = `${hit.kind}:${hit.canonicalValue}`;
    const list = byKey.get(key);
    if (list) list.push(hit);
    else byKey.set(key, [hit]);
  }
  const merged: ExtractedSourceIdentifier[] = [];
  for (const group of byKey.values()) {
    const roles = new Set(group.map((item) => item.role));
    const primary = group[0]!;
    if (roles.has('own') && roles.has('cited')) {
      merged.push({
        ...primary,
        role: 'ambiguous',
        roleBasis: 'conflicting_role_signals_in_document',
      });
    } else if (roles.has('own')) {
      const ownHit = group.find((item) => item.role === 'own')!;
      merged.push(ownHit);
    } else if (roles.has('cited')) {
      const citedHit = group.find((item) => item.role === 'cited')!;
      merged.push(citedHit);
    } else {
      merged.push(primary);
    }
  }
  for (const kind of ['doi', 'standard', 'isbn'] as const) {
    const ownOfKind = merged.filter((item) => item.kind === kind && item.role === 'own');
    if (ownOfKind.length > 1) {
      for (const item of ownOfKind) {
        item.role = 'ambiguous';
        item.roleBasis = 'multiple_unscoped_identifiers_same_kind';
      }
    }
  }
  return merged;
}

function extractEditionLabel(texts: string[]): string | null {
  for (const item of texts) {
    const match = collapseWhitespace(item).match(EDITION_LABEL_PATTERN);
    if (!match) continue;
    const rawNumeric =
      match[1] ??
      match[2] ??
      match[3] ??
      (match[4] ? ORDINAL_EDITIONS[match[4].toLowerCase()] : undefined) ??
      CJK_EDITIONS[match[5]!] ??
      match[5]!;
    return `edition_${rawNumeric}`;
  }
  return null;
}

export function extractSourceProfile(
  content: JsonObject,
  options: { requireMinimumStructure?: boolean } = {},
): ExtractedSourceProfile {
  const sourceDataSet = object(content.sourceDataSet, 'sourceDataSet');
  const sourceInformation = isObject(sourceDataSet.sourceInformation)
    ? sourceDataSet.sourceInformation
    : {};
  const dataSetInformation = isObject(sourceInformation.dataSetInformation)
    ? sourceInformation.dataSetInformation
    : null;
  if (options.requireMinimumStructure && !dataSetInformation) {
    throw new CommandInputError(
      'PROPOSED_SOURCE_INCOMPLETE',
      'proposed.sourceDataSet must contain sourceInformation.dataSetInformation.',
    );
  }
  const info = dataSetInformation ?? {};
  const administrativeInformation = isObject(sourceDataSet.administrativeInformation)
    ? sourceDataSet.administrativeInformation
    : {};
  const publicationAndOwnership = isObject(administrativeInformation.publicationAndOwnership)
    ? administrativeInformation.publicationAndOwnership
    : {};

  const rawId = optionalString(info['common:UUID']);
  const rawVersion = optionalString(publicationAndOwnership['common:dataSetVersion']);
  const id = rawId ? assertExactUuid(rawId, 'common:UUID') : null;
  const version = rawVersion ? assertExactVersion(rawVersion, 'common:dataSetVersion') : null;
  const shortName = normalizeMultiLangMap(info['common:shortName']);
  const publicationType = optionalString(info.publicationType);
  const sourceCitation = optionalString(info.sourceCitation);
  const sourceDescriptionOrComment = normalizeMultiLangMap(info.sourceDescriptionOrComment);
  const contacts = normalizeContacts(info.referenceToContact);
  const classification = normalizeClassifications(info.classificationInformation);
  const permanentDataSetURI = optionalString(publicationAndOwnership['common:permanentDataSetURI']);
  const { uris: attachmentUris, malformedCount: malformedAttachmentCount } = normalizeAttachments(
    info.referenceToDigitalFile,
  );

  if (
    options.requireMinimumStructure &&
    !id &&
    Object.keys(shortName).length === 0 &&
    !sourceCitation &&
    Object.keys(sourceDescriptionOrComment).length === 0 &&
    attachmentUris.length === 0
  ) {
    throw new CommandInputError(
      'PROPOSED_SOURCE_INCOMPLETE',
      'proposed sourceDataSet must include at least one bibliographic or identity field.',
    );
  }

  const primaryTexts = [...Object.values(shortName), ...(sourceCitation ? [sourceCitation] : [])];
  const responseGenre =
    publicationType === 'Personal written communication' ||
    publicationType === 'Oral communication' ||
    primaryTexts.some((item) => RESPONSE_GENRE_PATTERN.test(collapseWhitespace(item)));

  const rawHits: ExtractedSourceIdentifier[] = [];
  for (const value of Object.values(shortName)) {
    rawHits.push(...extractIdentifiersFromText(value, 'shortName', responseGenre));
  }
  if (sourceCitation) {
    rawHits.push(...extractIdentifiersFromText(sourceCitation, 'sourceCitation', responseGenre));
  }
  if (permanentDataSetURI) {
    rawHits.push(
      ...extractIdentifiersFromText(permanentDataSetURI, 'permanentDataSetURI', responseGenre),
    );
  }
  for (const value of Object.values(sourceDescriptionOrComment)) {
    rawHits.push(...extractIdentifiersFromText(value, 'sourceDescriptionOrComment', responseGenre));
  }

  return {
    id,
    version,
    contentDigest: contentDigest(content),
    shortName,
    publicationType,
    sourceCitation: sourceCitation ? collapseWhitespace(sourceCitation) : null,
    sourceDescriptionOrComment,
    contacts,
    classification,
    permanentDataSetURI,
    attachmentUris,
    malformedAttachmentCount,
    editionLabel: extractEditionLabel(primaryTexts),
    identifiers: consolidateDocumentIdentifiers(rawHits),
  };
}
