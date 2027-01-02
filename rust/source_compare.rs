use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use url::Url;

use crate::NextAction;
use crate::dataset_local::{json_deep_equal, require_content};
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, content_digest,
    require_json_object, require_json_text,
};

const CANDIDATE_DESCRIPTOR_KEYS: &[&str] = &[
    "id",
    "version",
    "content",
    "readStatus",
    "readError",
    "stateCode",
    "availableVersions",
];

const COVERAGE_KEYS: &[&str] = &[
    "scope",
    "source",
    "query",
    "returned",
    "total",
    "truncated",
    "candidateBudget",
    "readStatus",
    "readError",
];

struct SourceRegexes {
    doi_url: Regex,
    doi_suffix_valid: Regex,
    doi_prefixed_or_plain: Regex,
    doi_adjacent: Regex,
    standard_base: Regex,
    standard_authority_space: Regex,
    standard_trailing_year: Regex,
    standard_amendment: Regex,
    standard_unparsed_qual: Regex,
    isbn: Regex,
    edition_label: Regex,
    citing_prefix: Regex,
    response_genre: Regex,
    self_marker: Regex,
    primary_lead: Regex,
}

fn regexes() -> &'static SourceRegexes {
    static RE: OnceLock<SourceRegexes> = OnceLock::new();
    RE.get_or_init(|| SourceRegexes {
        doi_url: Regex::new(r#"(?i)https?://(?:dx\.)?doi\.org/[^\s<>"'`]+"#).unwrap(),
        doi_suffix_valid: Regex::new(r"^10\.[0-9]{4,9}/.+$").unwrap(),
        doi_prefixed_or_plain: Regex::new(
            r#"(?i)(?:doi: ?)(10\.[0-9]{4,9}/[^\s<>"'`]+)|(?-u:\b)(10\.[0-9]{4,9}/[^\s<>"'`]+)"#,
        )
        .unwrap(),
        doi_adjacent: Regex::new(r"(?i);(?:10\.[0-9]{4,9}/|doi:|https?://)").unwrap(),
        standard_base: Regex::new(
            r"(?i)(?-u:\b)((?:DIN EN ISO|EN ISO|ISO/IEC|ISO/TR|ISO/TS|ISO|IEC|CEN/TR|CEN|EN|GB/T|GB|ASTM|PAS) ?[A-Z]?[0-9]+(?:-[0-9]+)*)(?::([0-9]{4}))?(?-u:\b)",
        )
        .unwrap(),
        standard_authority_space: Regex::new(
            r"^(DIN EN ISO|EN ISO|ISO/IEC|ISO/TR|ISO/TS|ISO|IEC|CEN/TR|CEN|EN|GB/T|GB|ASTM|PAS)([A-Z]?[0-9])",
        )
        .unwrap(),
        standard_trailing_year: Regex::new(r"^(.+)-([0-9]{4})$").unwrap(),
        standard_amendment: Regex::new(
            r"(?i)^(?: ?/ ?| ?, ?)(?:Amd\.?|Amendment|Cor\.?|Corrigendum) ?([0-9]+):([0-9]{4})(?-u:\b)|^(?: ?\+ ?)(A[0-9]+):([0-9]{4})(?-u:\b)",
        )
        .unwrap(),
        standard_unparsed_qual: Regex::new(
            r"(?i)^(?: ?/ ?| ?, ?| ?\+ ?)(?:Amd|Amendment|Cor|Corrigendum|A[0-9]|Ed\.?|Edition|Rev\.?)",
        )
        .unwrap(),
        isbn: Regex::new(
            r"(?i)(?-u:\b)ISBN(?:-(?:10|13))?:? ?((?:97[89][ -]?)?(?:[0-9][ -]?){9}[0-9X])(?-u:\b)",
        )
        .unwrap(),
        edition_label: Regex::new(
            r"(?i)(?-u:\b)(?:([0-9]+)(?:st|nd|rd|th) ed(?:ition|\.)?|ed(?:ition|\.)? ([0-9]+)|rev(?:ision|\.)? ([0-9]+)|(first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth|eleventh|twelfth) edition)(?-u:\b)|第([0-9]+|[一二三四五六七八九十])版",
        )
        .unwrap(),
        citing_prefix: Regex::new(
            r"(?i)(?:(?-u:\b)(?:references?|re):|(?-u:\b)(?:reply to|response to|comment on|commentary on|letter regarding|letter on|letter to|analysis of|erratum to|corrigendum to|rebuttal to|critique of|review of|original (?:article|paper|work|standard|source)|cites|citing|cited(?: in| from)?|quotes|quoting|based on|according to|in accordance with|as defined in|referencing|refers? to|see also|following|compared with|adapted from|derived from|supplementary to|companion to|per)(?-u:\b)|(?:回复|回应|评论|勘误|引用|参考文献|原文献|依据|参考|参照|按照|基于|摘自))",
        )
        .unwrap(),
        response_genre: Regex::new(
            r"(?i)(?-u:\b)(?:reply letter|response letter|letter to the editor|reply to|response to|comment on|commentary on|erratum|corrigendum|rebuttal)(?-u:\b)|(?:回复信|回应信|读者来信|评论文章|勘误)",
        )
        .unwrap(),
        self_marker: Regex::new(
            r"(?i)(?-u:\b)(?:this (?:work|source|article|standard|book|reply|letter)(?:'s)? (?:doi|isbn|standard)|self[- ]?doi)(?-u:\b)",
        )
        .unwrap(),
        primary_lead: Regex::new(
            r"(?i)^(?:(?:DIN EN ISO|EN ISO|ISO|IEC|CEN|EN|GB|ASTM|PAS)(?-u:\b)[^:]{0,40}\([0-9]{4}\)\.?\s*)$",
        )
        .unwrap(),
    })
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn optional_string(value: Option<&Value>) -> Option<String> {
    let trimmed = value?.as_str()?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_ascii_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn assert_exact_uuid(value: &str, label: &str) -> Result<String, AppError> {
    let b = value.as_bytes();
    let ok = b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && is_ascii_hex(&value[0..8])
        && is_ascii_hex(&value[9..13])
        && is_ascii_hex(&value[14..18])
        && is_ascii_hex(&value[19..23])
        && is_ascii_hex(&value[24..36]);
    if !ok {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            format!("{label} must be a valid UUID."),
        ));
    }
    Ok(value.to_ascii_lowercase())
}

fn assert_exact_version(value: &str, label: &str) -> Result<String, AppError> {
    let b = value.as_bytes();
    let ok = b.len() == 9
        && b[2] == b'.'
        && b[5] == b'.'
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit();
    if !ok {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            format!("{label} must be an exact version in 00.00.000 format (not \"latest\")."),
        ));
    }
    Ok(value.to_string())
}

fn normalize_multilang_map(value: Option<&Value>) -> Map<String, Value> {
    let Some(raw) = value else {
        return Map::new();
    };
    let entries: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in entries {
        if let Some(s) = entry.as_str() {
            let norm = collapse_whitespace(s);
            if !norm.is_empty() {
                grouped
                    .entry("_default".to_string())
                    .or_default()
                    .push(norm);
            }
        } else if let Some(obj) = entry.as_object()
            && let Some(raw_text) = optional_string(obj.get("#text"))
        {
            let lang =
                optional_string(obj.get("@xml:lang")).unwrap_or_else(|| "_default".to_string());
            grouped
                .entry(lang)
                .or_default()
                .push(collapse_whitespace(&raw_text));
        }
    }
    let mut out = Map::new();
    for (k, v) in grouped {
        out.insert(k, Value::String(v.join(" | ")));
    }
    out
}

fn normalize_attachments(value: Option<&Value>) -> (Vec<String>, usize) {
    let Some(raw) = value.filter(|v| !v.is_null()) else {
        return (Vec::new(), 0);
    };
    let entries: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut uris = BTreeSet::new();
    let mut malformed = 0;
    for entry in entries {
        let candidate = match entry.as_object() {
            Some(obj) => optional_string(obj.get("@uri")),
            None => optional_string(Some(entry)),
        };
        if let Some(uri) = candidate {
            uris.insert(uri);
        } else {
            malformed += 1;
        }
    }
    (uris.into_iter().collect(), malformed)
}

fn normalize_contacts(value: Option<&Value>) -> Vec<String> {
    let Some(raw) = value else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut contacts = BTreeSet::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(ref_id) = optional_string(obj.get("@refObjectId")) else {
            continue;
        };
        let ver = optional_string(obj.get("@version")).unwrap_or_default();
        let ref_type = optional_string(obj.get("@type")).unwrap_or_default();
        let uri = optional_string(obj.get("@uri")).unwrap_or_default();
        contacts.insert(format!(
            "{}@{ver}|{ref_type}|{uri}",
            ref_id.to_ascii_lowercase()
        ));
    }
    contacts.into_iter().collect()
}

fn normalize_classifications(value: Option<&Value>) -> Vec<String> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(raw) = obj.get("common:classification") else {
        return Vec::new();
    };
    let groups: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut items = BTreeSet::new();
    for group in groups {
        let Some(gobj) = group.as_object() else {
            continue;
        };
        let system_name = optional_string(gobj.get("@name")).unwrap_or_default();
        let Some(raw_classes) = gobj.get("common:class") else {
            continue;
        };
        let classes: Vec<&Value> = match raw_classes {
            Value::Array(arr) => arr.iter().collect(),
            other => vec![other],
        };
        for item in classes {
            let Some(iobj) = item.as_object() else {
                continue;
            };
            let level = optional_string(iobj.get("@level")).unwrap_or_default();
            let class_id = optional_string(iobj.get("@classId")).unwrap_or_default();
            let label = optional_string(iobj.get("#text")).unwrap_or_default();
            if !class_id.is_empty() || !label.is_empty() {
                items.insert(format!(
                    "{system_name}|{level}:{class_id}:{}",
                    collapse_whitespace(&label)
                ));
            }
        }
    }
    items.into_iter().collect()
}

fn trim_trailing_doi_punctuation(raw: &str) -> &str {
    let mut value = raw;
    while let Some(last) = value.chars().next_back() {
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"') {
            value = &value[..value.len() - last.len_utf8()];
            continue;
        }
        if last == ')' && value.matches('(').count() < value.matches(')').count() {
            value = &value[..value.len() - 1];
            continue;
        }
        if last == ']' && value.matches('[').count() < value.matches(']').count() {
            value = &value[..value.len() - 1];
            continue;
        }
        if last == '}' && value.matches('{').count() < value.matches('}').count() {
            value = &value[..value.len() - 1];
            continue;
        }
        break;
    }
    value
}

fn decode_doi_suffix(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return value.to_string();
            }
            let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) else {
                return value.to_string();
            };
            let Ok(byte) = u8::from_str_radix(hex_str, 16) else {
                return value.to_string();
            };
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_string())
}

fn is_valid_isbn10(digits: &str) -> bool {
    let mut sum = 0u32;
    for (i, ch) in digits.bytes().enumerate() {
        let val = if ch == b'X' { 10 } else { u32::from(ch - b'0') };
        sum += (10 - i as u32) * val;
    }
    sum.is_multiple_of(11)
}

fn is_valid_isbn13(digits: &str) -> bool {
    if digits.len() != 13 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    for (i, ch) in digits.bytes().enumerate() {
        let factor = if i.is_multiple_of(2) { 1 } else { 3 };
        sum += u32::from(ch - b'0') * factor;
    }
    sum.is_multiple_of(10)
}

fn convert_isbn10_to_isbn13(isbn10: &str) -> String {
    let core = format!("978{}", &isbn10[..9]);
    let mut sum = 0u32;
    for (i, ch) in core.bytes().enumerate() {
        let factor = if i.is_multiple_of(2) { 1 } else { 3 };
        sum += u32::from(ch - b'0') * factor;
    }
    let check = (10 - (sum % 10)) % 10;
    format!("{core}{check}")
}

fn local_clause_prefix(text: &str, match_byte_start: usize) -> &str {
    let prefix = &text[..match_byte_start];
    let window_start = prefix
        .char_indices()
        .rev()
        .nth(119)
        .map_or(0, |(idx, _)| idx);
    let slice = &prefix[window_start..];
    let last_break = [
        slice.rfind(". "),
        slice.rfind("; "),
        slice.rfind("! "),
        slice.rfind("? "),
    ]
    .into_iter()
    .flatten()
    .max();
    match last_break {
        Some(pos) => &slice[pos + 2..],
        None => slice,
    }
}

#[derive(Clone, Debug)]
struct ExtractedIdentifier {
    kind: &'static str,
    original_value: String,
    canonical_value: String,
    input_form: &'static str,
    field: &'static str,
    role: &'static str,
    role_basis: &'static str,
    series_key: Option<String>,
    edition_key: Option<String>,
}

impl ExtractedIdentifier {
    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "originalValue": self.original_value,
            "canonicalValue": self.canonical_value,
            "inputForm": self.input_form,
            "field": self.field,
            "role": self.role,
            "roleBasis": self.role_basis,
            "seriesKey": self.series_key,
            "editionKey": self.edition_key,
        })
    }
}

fn classify_role(
    kind: &'static str,
    field: &'static str,
    text_value: &str,
    match_start: usize,
    response_genre: bool,
) -> (&'static str, &'static str) {
    let re = regexes();
    let prefix = local_clause_prefix(text_value, match_start);
    if re.self_marker.is_match(prefix) {
        return ("own", "explicit_self_declaration");
    }
    if re.citing_prefix.is_match(prefix) {
        return ("cited", "citing_phrase_context");
    }
    if response_genre {
        if kind == "standard" {
            return ("cited", "response_or_communication_genre");
        }
        return ("ambiguous", "response_genre_identifier_role_unestablished");
    }
    if field == "sourceDescriptionOrComment" {
        return ("ambiguous", "description_only_role_unestablished");
    }
    if kind == "standard" && field == "sourceCitation" {
        let trimmed_prefix = prefix.trim();
        let is_primary_lead = text_value[..match_start].chars().count() <= 20
            || re.primary_lead.is_match(trimmed_prefix);
        if !is_primary_lead {
            return ("ambiguous", "embedded_standard_mention_role_unestablished");
        }
    }
    ("own", "primary_bibliographic_field")
}

fn overlaps_range(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges.iter().any(|&(rs, re)| start < re && end > rs)
}

fn extract_identifiers_from_text(
    raw_text: &str,
    field: &'static str,
    response_genre: bool,
) -> Vec<ExtractedIdentifier> {
    let re = regexes();
    let collapsed = collapse_whitespace(raw_text);
    let mut hits: Vec<(usize, ExtractedIdentifier)> = Vec::new();
    let mut occupied: Vec<(usize, usize)> = Vec::new();

    // 1. DOI URLs
    for m in re.doi_url.find_iter(&collapsed) {
        let trimmed_url = trim_trailing_doi_punctuation(m.as_str());
        let parsed_url = Url::parse(trimmed_url).expect("doi_url regex matches valid URL");
        let pathname_doi = trim_trailing_doi_punctuation(&parsed_url.path()[1..]);
        if !re.doi_suffix_valid.is_match(pathname_doi) {
            continue;
        }
        let start = m.start();
        let end = start + trimmed_url.len();
        occupied.push((start, end));
        let canonical = decode_doi_suffix(pathname_doi).to_lowercase();
        let (role, role_basis) = classify_role("doi", field, &collapsed, start, response_genre);
        hits.push((
            start,
            ExtractedIdentifier {
                kind: "doi",
                original_value: trimmed_url.to_string(),
                canonical_value: canonical,
                input_form: "doi_url",
                field,
                role,
                role_basis,
                series_key: None,
                edition_key: None,
            },
        ));
    }

    // 2. DOI prefixed or plain (with adjacent semicolon splitting)
    let mut pos = 0;
    while pos < collapsed.len() {
        let Some(caps) = re.doi_prefixed_or_plain.captures_at(&collapsed, pos) else {
            break;
        };
        let whole = caps.get(0).unwrap();
        let start = whole.start();
        let raw_matched = whole.as_str();
        let full_captured = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str();
        let captured = match re.doi_adjacent.find(full_captured) {
            Some(adj) => &full_captured[..adj.start()],
            None => full_captured,
        };
        let trimmed = trim_trailing_doi_punctuation(captured);
        let prefix_len = raw_matched.len() - full_captured.len();
        let original = format!("{}{trimmed}", &raw_matched[..prefix_len]);
        let end = start + original.len();
        pos = if captured.len() < full_captured.len() {
            end
        } else {
            whole.end()
        };
        if !trimmed.contains('/') || trimmed.ends_with('/') {
            continue;
        }
        if overlaps_range(&occupied, start, end) {
            continue;
        }
        occupied.push((start, end));
        let input_form = if original.to_ascii_lowercase().starts_with("doi:") {
            "doi_prefixed"
        } else {
            "doi_plain"
        };
        let canonical = decode_doi_suffix(trimmed).to_lowercase();
        let (role, role_basis) = classify_role("doi", field, &collapsed, start, response_genre);
        hits.push((
            start,
            ExtractedIdentifier {
                kind: "doi",
                original_value: original,
                canonical_value: canonical,
                input_form,
                field,
                role,
                role_basis,
                series_key: None,
                edition_key: None,
            },
        ));
    }

    // 3. ISBN
    for caps in re.isbn.captures_iter(&collapsed) {
        let whole = caps.get(0).unwrap();
        let start = whole.start();
        let end = whole.end();
        if overlaps_range(&occupied, start, end) {
            continue;
        }
        let digits: String = caps
            .get(1)
            .unwrap()
            .as_str()
            .chars()
            .filter(|&c| c != '-' && c != ' ')
            .collect::<String>()
            .to_ascii_uppercase();
        let (canonical, input_form) = if digits.len() == 13 && is_valid_isbn13(&digits) {
            (digits, "isbn_13")
        } else if digits.len() == 10 && is_valid_isbn10(&digits) {
            (convert_isbn10_to_isbn13(&digits), "isbn_10")
        } else {
            continue;
        };
        occupied.push((start, end));
        let (role, role_basis) = classify_role("isbn", field, &collapsed, start, response_genre);
        hits.push((
            start,
            ExtractedIdentifier {
                kind: "isbn",
                original_value: whole.as_str().to_string(),
                canonical_value: canonical,
                input_form,
                field,
                role,
                role_basis,
                series_key: None,
                edition_key: None,
            },
        ));
    }

    // 4. Standards
    for caps in re.standard_base.captures_iter(&collapsed) {
        let whole = caps.get(0).unwrap();
        let start = whole.start();
        let raw_series = caps.get(1).unwrap().as_str();
        let colon_year = caps.get(2).map(|m| m.as_str().to_string());
        let collapsed_series = collapse_whitespace(&raw_series.to_uppercase());
        let authority_norm = re
            .standard_authority_space
            .replace(&collapsed_series, "$1 $2")
            .into_owned();
        let mut series_key = authority_norm.clone();
        let mut edition_key = colon_year;
        if edition_key.is_none()
            && let Some(ty) = re.standard_trailing_year.captures(&authority_norm)
            && let Ok(year) = ty.get(2).unwrap().as_str().parse::<u32>()
            && (1900..=2199).contains(&year)
        {
            series_key = ty.get(1).unwrap().as_str().to_string();
            edition_key = Some(ty.get(2).unwrap().as_str().to_string());
        }
        let mut end = whole.end();
        let mut amendments = Vec::new();
        if edition_key.is_some() {
            while end < collapsed.len() {
                let tail = &collapsed[end..];
                let Some(step) = re.standard_amendment.captures(tail) else {
                    break;
                };
                let step_whole = step.get(0).unwrap();
                end += step_whole.end();
                if let Some(a_num) = step.get(3) {
                    amendments.push(format!(
                        "+{}:{}",
                        a_num.as_str().to_uppercase(),
                        step.get(4).unwrap().as_str()
                    ));
                } else {
                    let is_cor = step_whole.as_str().to_ascii_lowercase().contains("cor");
                    amendments.push(format!(
                        "/{}{}:{}",
                        if is_cor { "COR" } else { "AMD" },
                        step.get(1).unwrap().as_str(),
                        step.get(2).unwrap().as_str()
                    ));
                }
            }
        }
        if overlaps_range(&occupied, start, end) {
            continue;
        }
        occupied.push((start, end));
        let unparsed_qual = re.standard_unparsed_qual.is_match(&collapsed[end..]);
        let full_edition = edition_key.map(|ed| format!("{ed}{}", amendments.join("")));
        let canonical = match &full_edition {
            Some(ed) => format!("{series_key}:{ed}"),
            None => series_key.clone(),
        };
        let (base_role, base_basis) =
            classify_role("standard", field, &collapsed, start, response_genre);
        let (role, role_basis) = if unparsed_qual {
            ("ambiguous", "unparsed_standard_edition_qualifier")
        } else {
            (base_role, base_basis)
        };
        hits.push((
            start,
            ExtractedIdentifier {
                kind: "standard",
                original_value: collapsed[start..end].to_string(),
                canonical_value: canonical,
                input_form: if full_edition.is_some() {
                    "standard_with_edition"
                } else {
                    "standard_without_edition"
                },
                field,
                role,
                role_basis,
                series_key: Some(series_key),
                edition_key: full_edition,
            },
        ));
    }

    hits.sort_by_key(|(start, _)| *start);
    hits.into_iter().map(|(_, id)| id).collect()
}

fn consolidate_document_identifiers(hits: Vec<ExtractedIdentifier>) -> Vec<ExtractedIdentifier> {
    let mut keys: Vec<String> = Vec::new();
    let mut groups: BTreeMap<String, Vec<ExtractedIdentifier>> = BTreeMap::new();
    for hit in hits {
        let key = format!("{}:{}", hit.kind, hit.canonical_value);
        if !groups.contains_key(&key) {
            keys.push(key.clone());
        }
        groups.entry(key).or_default().push(hit);
    }
    let mut merged = Vec::with_capacity(keys.len());
    for key in keys {
        let group = groups.remove(&key).unwrap();
        let has_own = group.iter().any(|h| h.role == "own");
        let has_cited = group.iter().any(|h| h.role == "cited");
        if has_own && has_cited {
            let mut primary = group.into_iter().next().unwrap();
            primary.role = "ambiguous";
            primary.role_basis = "conflicting_role_signals_in_document";
            merged.push(primary);
        } else if has_own {
            merged.push(group.into_iter().find(|h| h.role == "own").unwrap());
        } else if has_cited {
            merged.push(group.into_iter().find(|h| h.role == "cited").unwrap());
        } else {
            merged.push(group.into_iter().next().unwrap());
        }
    }
    for kind in ["doi", "standard", "isbn"] {
        let own_count = merged
            .iter()
            .filter(|item| item.kind == kind && item.role == "own")
            .count();
        if own_count > 1 {
            for item in &mut merged {
                if item.kind == kind && item.role == "own" {
                    item.role = "ambiguous";
                    item.role_basis = "multiple_unscoped_identifiers_same_kind";
                }
            }
        }
    }
    merged
}

fn extract_edition_label(texts: &[&str]) -> Option<String> {
    let re = regexes();
    for item in texts {
        let collapsed = collapse_whitespace(item);
        let Some(caps) = re.edition_label.captures(&collapsed) else {
            continue;
        };
        let raw_num = if let Some(m) = caps.get(1).or_else(|| caps.get(2)).or_else(|| caps.get(3)) {
            m.as_str()
        } else if let Some(ord) = caps.get(4) {
            match ord.as_str().to_ascii_lowercase().as_str() {
                "first" => "1",
                "second" => "2",
                "third" => "3",
                "fourth" => "4",
                "fifth" => "5",
                "sixth" => "6",
                "seventh" => "7",
                "eighth" => "8",
                "ninth" => "9",
                "tenth" => "10",
                "eleventh" => "11",
                _ => "12",
            }
        } else {
            let cjk = caps.get(5).unwrap().as_str();
            match cjk {
                "一" => "1",
                "二" => "2",
                "三" => "3",
                "四" => "4",
                "五" => "5",
                "六" => "6",
                "七" => "7",
                "八" => "8",
                "九" => "9",
                "十" => "10",
                other => other,
            }
        };
        return Some(format!("edition_{raw_num}"));
    }
    None
}

struct ExtractedSourceProfile {
    id: Option<String>,
    version: Option<String>,
    content_digest: String,
    short_name: Map<String, Value>,
    publication_type: Option<String>,
    source_citation: Option<String>,
    source_description: Map<String, Value>,
    contacts: Vec<String>,
    classification: Vec<String>,
    permanent_uri: Option<String>,
    attachment_uris: Vec<String>,
    malformed_attachment_count: usize,
    edition_label: Option<String>,
    identifiers: Vec<ExtractedIdentifier>,
}

fn extract_source_profile(
    content: &Value,
    require_minimum_structure: bool,
) -> Result<ExtractedSourceProfile, AppError> {
    let source_ds = require_json_object(content.get("sourceDataSet"), "sourceDataSet")?;
    let empty = Map::new();
    let source_info = source_ds
        .get("sourceInformation")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let dsi_opt = source_info
        .get("dataSetInformation")
        .and_then(Value::as_object);
    if require_minimum_structure && dsi_opt.is_none() {
        return Err(AppError::input(
            "PROPOSED_SOURCE_INCOMPLETE",
            "proposed.sourceDataSet must contain sourceInformation.dataSetInformation.",
        ));
    }
    let info = dsi_opt.unwrap_or(&empty);
    let admin = source_ds
        .get("administrativeInformation")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let pub_own = admin
        .get("publicationAndOwnership")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    let id = match optional_string(info.get("common:UUID")) {
        Some(raw) => Some(assert_exact_uuid(&raw, "common:UUID")?),
        None => None,
    };
    let version = match optional_string(pub_own.get("common:dataSetVersion")) {
        Some(raw) => Some(assert_exact_version(&raw, "common:dataSetVersion")?),
        None => None,
    };
    let short_name = normalize_multilang_map(info.get("common:shortName"));
    let publication_type = optional_string(info.get("publicationType"));
    let source_citation = optional_string(info.get("sourceCitation"));
    let source_description = normalize_multilang_map(info.get("sourceDescriptionOrComment"));
    let contacts = normalize_contacts(info.get("referenceToContact"));
    let classification = normalize_classifications(info.get("classificationInformation"));
    let permanent_uri = optional_string(pub_own.get("common:permanentDataSetURI"));
    let (attachment_uris, malformed_attachment_count) =
        normalize_attachments(info.get("referenceToDigitalFile"));

    if require_minimum_structure
        && id.is_none()
        && short_name.is_empty()
        && source_citation.is_none()
        && source_description.is_empty()
        && attachment_uris.is_empty()
    {
        return Err(AppError::input(
            "PROPOSED_SOURCE_INCOMPLETE",
            "proposed sourceDataSet must include at least one bibliographic or identity field.",
        ));
    }

    let mut primary_texts: Vec<&str> = short_name.values().filter_map(Value::as_str).collect();
    if let Some(cit) = source_citation.as_deref() {
        primary_texts.push(cit);
    }
    let re = regexes();
    let response_genre = matches!(
        publication_type.as_deref(),
        Some("Personal written communication" | "Oral communication")
    ) || primary_texts
        .iter()
        .any(|t| re.response_genre.is_match(&collapse_whitespace(t)));

    let mut raw_hits = Vec::new();
    for val in short_name.values().filter_map(Value::as_str) {
        raw_hits.extend(extract_identifiers_from_text(
            val,
            "shortName",
            response_genre,
        ));
    }
    if let Some(cit) = source_citation.as_deref() {
        raw_hits.extend(extract_identifiers_from_text(
            cit,
            "sourceCitation",
            response_genre,
        ));
    }
    if let Some(uri) = permanent_uri.as_deref() {
        raw_hits.extend(extract_identifiers_from_text(
            uri,
            "permanentDataSetURI",
            response_genre,
        ));
    }
    for val in source_description.values().filter_map(Value::as_str) {
        raw_hits.extend(extract_identifiers_from_text(
            val,
            "sourceDescriptionOrComment",
            response_genre,
        ));
    }

    let edition_label = extract_edition_label(&primary_texts);
    Ok(ExtractedSourceProfile {
        id,
        version,
        content_digest: content_digest(content),
        short_name,
        publication_type,
        source_citation: source_citation.map(|c| collapse_whitespace(&c)),
        source_description,
        contacts,
        classification,
        permanent_uri,
        attachment_uris,
        malformed_attachment_count,
        edition_label,
        identifiers: consolidate_document_identifiers(raw_hits),
    })
}

fn compare_profiles(
    proposed: &ExtractedSourceProfile,
    candidate: &ExtractedSourceProfile,
    candidate_state_code: Option<i64>,
    other_versions_in_scope: Vec<String>,
) -> Value {
    let mut matched = Vec::new();
    let mut edition_mismatches = Vec::new();
    let mut cited_only = Vec::new();
    let mut ambiguous = Vec::new();
    let mut conflicts = Vec::new();

    for prop_id in &proposed.identifiers {
        for cand_id in &candidate.identifiers {
            if prop_id.kind != cand_id.kind {
                continue;
            }
            let same_canonical = prop_id.canonical_value == cand_id.canonical_value;
            let same_standard_series = prop_id.kind == "standard"
                && prop_id.series_key.is_some()
                && prop_id.series_key == cand_id.series_key;

            if same_canonical {
                if prop_id.role == "own" && cand_id.role == "own" {
                    if prop_id.kind == "standard" && prop_id.edition_key.is_none() {
                        ambiguous.push(json!({
                            "kind": "standard",
                            "canonicalValue": prop_id.canonical_value,
                            "proposedOriginalValue": prop_id.original_value,
                            "candidateOriginalValue": cand_id.original_value,
                            "proposedRole": prop_id.role,
                            "candidateRole": cand_id.role,
                            "reason": "standard_edition_unspecified_on_both_sides",
                        }));
                    } else if prop_id.kind == "isbn"
                        && proposed.edition_label.is_some()
                        && candidate.edition_label.is_some()
                        && proposed.edition_label != candidate.edition_label
                    {
                        edition_mismatches.push(json!({
                            "kind": "isbn",
                            "proposedOriginalValue": prop_id.original_value,
                            "candidateOriginalValue": cand_id.original_value,
                            "proposedEdition": proposed.edition_label,
                            "candidateEdition": candidate.edition_label,
                            "reason": "conflicting_explicit_edition_labels",
                        }));
                    } else {
                        let match_basis = match prop_id.kind {
                            "doi" => {
                                if prop_id.input_form != cand_id.input_form {
                                    "normalized_doi_equivalence"
                                } else {
                                    "exact_doi_match"
                                }
                            }
                            "standard" => "exact_standard_edition_match",
                            _ => "normalized_isbn_equivalence",
                        };
                        matched.push(json!({
                            "kind": prop_id.kind,
                            "canonicalValue": prop_id.canonical_value,
                            "matchBasis": match_basis,
                            "proposed": {
                                "originalValue": prop_id.original_value,
                                "inputForm": prop_id.input_form,
                                "field": prop_id.field,
                                "role": prop_id.role,
                                "roleBasis": prop_id.role_basis,
                            },
                            "candidate": {
                                "originalValue": cand_id.original_value,
                                "inputForm": cand_id.input_form,
                                "field": cand_id.field,
                                "role": cand_id.role,
                                "roleBasis": cand_id.role_basis,
                            },
                        }));
                    }
                } else if prop_id.role == "cited" || cand_id.role == "cited" {
                    cited_only.push(json!({
                        "kind": prop_id.kind,
                        "canonicalValue": prop_id.canonical_value,
                        "proposed": {
                            "originalValue": prop_id.original_value,
                            "field": prop_id.field,
                            "role": prop_id.role,
                            "roleBasis": prop_id.role_basis,
                        },
                        "candidate": {
                            "originalValue": cand_id.original_value,
                            "field": cand_id.field,
                            "role": cand_id.role,
                            "roleBasis": cand_id.role_basis,
                        },
                        "reason": "identifier_appears_as_cited_work_not_same_work",
                    }));
                } else {
                    ambiguous.push(json!({
                        "kind": prop_id.kind,
                        "canonicalValue": prop_id.canonical_value,
                        "proposed": {
                            "originalValue": prop_id.original_value,
                            "field": prop_id.field,
                            "role": prop_id.role,
                            "roleBasis": prop_id.role_basis,
                        },
                        "candidate": {
                            "originalValue": cand_id.original_value,
                            "field": cand_id.field,
                            "role": cand_id.role,
                            "roleBasis": cand_id.role_basis,
                        },
                        "reason": "identifier_role_cannot_be_established",
                    }));
                }
            } else if same_standard_series {
                if prop_id.role == "own" && cand_id.role == "own" {
                    edition_mismatches.push(json!({
                        "kind": "standard",
                        "seriesKey": prop_id.series_key,
                        "proposedOriginalValue": prop_id.original_value,
                        "candidateOriginalValue": cand_id.original_value,
                        "proposedEdition": prop_id.edition_key,
                        "candidateEdition": cand_id.edition_key,
                        "reason": if prop_id.edition_key.is_none() || cand_id.edition_key.is_none() {
                            "standard_edition_unspecified_on_one_side"
                        } else {
                            "standard_edition_differs"
                        },
                    }));
                } else if prop_id.role == "cited" || cand_id.role == "cited" {
                    cited_only.push(json!({
                        "kind": "standard",
                        "seriesKey": prop_id.series_key,
                        "proposed": {
                            "originalValue": prop_id.original_value,
                            "field": prop_id.field,
                            "role": prop_id.role,
                            "roleBasis": prop_id.role_basis,
                        },
                        "candidate": {
                            "originalValue": cand_id.original_value,
                            "field": cand_id.field,
                            "role": cand_id.role,
                            "roleBasis": cand_id.role_basis,
                        },
                        "reason": "cited_standard_series_reference_not_same_work",
                    }));
                } else {
                    ambiguous.push(json!({
                        "kind": "standard",
                        "seriesKey": prop_id.series_key,
                        "proposed": {
                            "originalValue": prop_id.original_value,
                            "field": prop_id.field,
                            "role": prop_id.role,
                            "roleBasis": prop_id.role_basis,
                        },
                        "candidate": {
                            "originalValue": cand_id.original_value,
                            "field": cand_id.field,
                            "role": cand_id.role,
                            "roleBasis": cand_id.role_basis,
                        },
                        "reason": "standard_role_and_edition_unestablished",
                    }));
                }
            } else if prop_id.role == "own" && cand_id.role == "own" {
                if prop_id.kind == "isbn" {
                    edition_mismatches.push(json!({
                        "kind": "isbn",
                        "proposedOriginalValue": prop_id.original_value,
                        "candidateOriginalValue": cand_id.original_value,
                        "proposedEdition": proposed.edition_label,
                        "candidateEdition": candidate.edition_label,
                        "reason": "isbn_edition_differs",
                    }));
                } else {
                    conflicts.push(json!({
                        "kind": prop_id.kind,
                        "proposedOriginalValue": prop_id.original_value,
                        "candidateOriginalValue": cand_id.original_value,
                        "reason": "different_own_identifiers",
                    }));
                }
            }
        }
    }

    let relation = if !matched.is_empty() {
        if !conflicts.is_empty() || !edition_mismatches.is_empty() {
            "conflicting_identifier_signals"
        } else {
            "exact_identifier_match"
        }
    } else if !edition_mismatches.is_empty() {
        "edition_mismatch"
    } else if !ambiguous.is_empty() {
        "role_ambiguous"
    } else if !cited_only.is_empty() {
        "cited_only_not_same_work"
    } else {
        "no_shared_identifier"
    };

    let matched_doi = matched
        .iter()
        .find(|item| item["kind"].as_str() == Some("doi"))
        .map(|entry| {
            (
                entry["proposed"]["originalValue"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                entry["candidate"]["originalValue"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                entry["canonicalValue"].as_str().unwrap().to_string(),
            )
        });

    let mut field_conflicts = Vec::new();
    let prop_sn = Value::Object(proposed.short_name.clone());
    let cand_sn = Value::Object(candidate.short_name.clone());
    if !json_deep_equal(&prop_sn, &cand_sn) {
        field_conflicts.push(json!({
            "field": "shortName",
            "conflictKind": "value_conflict",
            "proposed": prop_sn,
            "candidate": cand_sn,
        }));
    }
    if proposed.publication_type != candidate.publication_type {
        field_conflicts.push(json!({
            "field": "publicationType",
            "conflictKind": "value_conflict",
            "proposed": proposed.publication_type,
            "candidate": candidate.publication_type,
        }));
    }
    if proposed.source_citation != candidate.source_citation {
        let formatting_only = match (
            proposed.source_citation.as_deref(),
            candidate.source_citation.as_deref(),
            &matched_doi,
        ) {
            (Some(pc), Some(cc), Some((po, co, canon))) => {
                collapse_whitespace(pc).replacen(po, canon, 1)
                    == collapse_whitespace(cc).replacen(co, canon, 1)
            }
            _ => false,
        };
        field_conflicts.push(json!({
            "field": "sourceCitation",
            "conflictKind": if formatting_only { "identifier_formatting_only" } else { "value_conflict" },
            "proposed": proposed.source_citation,
            "candidate": candidate.source_citation,
        }));
    }
    let prop_desc = Value::Object(proposed.source_description.clone());
    let cand_desc = Value::Object(candidate.source_description.clone());
    if !json_deep_equal(&prop_desc, &cand_desc) {
        field_conflicts.push(json!({
            "field": "sourceDescriptionOrComment",
            "conflictKind": "value_conflict",
            "proposed": prop_desc,
            "candidate": cand_desc,
        }));
    }
    if proposed.contacts != candidate.contacts {
        field_conflicts.push(json!({
            "field": "contacts",
            "conflictKind": "value_conflict",
            "proposed": proposed.contacts,
            "candidate": candidate.contacts,
        }));
    }
    if proposed.classification != candidate.classification {
        field_conflicts.push(json!({
            "field": "classification",
            "conflictKind": "value_conflict",
            "proposed": proposed.classification,
            "candidate": candidate.classification,
        }));
    }
    if proposed.permanent_uri != candidate.permanent_uri {
        field_conflicts.push(json!({
            "field": "permanentDataSetURI",
            "conflictKind": "value_conflict",
            "proposed": proposed.permanent_uri,
            "candidate": candidate.permanent_uri,
        }));
    }
    if proposed.edition_label.is_some()
        && candidate.edition_label.is_some()
        && proposed.edition_label != candidate.edition_label
    {
        field_conflicts.push(json!({
            "field": "editionLabel",
            "conflictKind": "value_conflict",
            "proposed": proposed.edition_label,
            "candidate": candidate.edition_label,
        }));
    }

    let prop_set: BTreeSet<&String> = proposed.attachment_uris.iter().collect();
    let cand_set: BTreeSet<&String> = candidate.attachment_uris.iter().collect();
    let prop_only: Vec<&String> = proposed
        .attachment_uris
        .iter()
        .filter(|u| !cand_set.contains(u))
        .collect();
    let cand_only: Vec<&String> = candidate
        .attachment_uris
        .iter()
        .filter(|u| !prop_set.contains(u))
        .collect();
    let shared: Vec<&String> = proposed
        .attachment_uris
        .iter()
        .filter(|u| cand_set.contains(u))
        .collect();
    let att_incomplete =
        proposed.malformed_attachment_count > 0 || candidate.malformed_attachment_count > 0;

    json!({
        "candidate": {
            "id": candidate.id,
            "version": candidate.version,
            "contentDigest": candidate.content_digest,
            "stateCode": candidate_state_code,
        },
        "relation": relation,
        "versionScope": {
            "comparedVersion": candidate.version,
            "otherVersionsInScope": other_versions_in_scope,
            "versionTransferProhibited": true,
        },
        "matchedIdentifiers": matched,
        "editionMismatches": edition_mismatches,
        "citedOnlyIdentifiers": cited_only,
        "ambiguousIdentifiers": ambiguous,
        "identifierConflicts": conflicts,
        "fieldConflicts": field_conflicts,
        "attachmentDiff": {
            "differs": !prop_only.is_empty() || !cand_only.is_empty() || att_incomplete,
            "incomplete": att_incomplete,
            "proposedCount": proposed.attachment_uris.len(),
            "candidateCount": candidate.attachment_uris.len(),
            "proposedMalformedCount": proposed.malformed_attachment_count,
            "candidateMalformedCount": candidate.malformed_attachment_count,
            "proposedOnly": prop_only,
            "candidateOnly": cand_only,
            "shared": shared,
            "contentBytesChecked": false,
        },
        "candidateIdentifiers": candidate.identifiers.iter().map(ExtractedIdentifier::to_json).collect::<Vec<_>>(),
    })
}

fn parse_exact_version_list(value: Option<&Value>, label: &str) -> Result<Vec<String>, AppError> {
    let Some(raw) = value else {
        return Ok(Vec::new());
    };
    let Some(arr) = raw.as_array() else {
        return Err(AppError::input(
            "ARGUMENTS_INVALID",
            format!("{label} must be an array of exact versions."),
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let item_label = format!("{label}[{idx}]");
        let s = require_json_text(Some(item), &item_label)?;
        out.push(assert_exact_version(s, &item_label)?);
    }
    Ok(out)
}

fn parse_non_neg_int(
    value: Option<&Value>,
    label: &str,
    allow_null: bool,
    min: i64,
) -> Result<Option<i64>, AppError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if raw.is_null() && allow_null {
        return Ok(None);
    }
    let parsed = raw.as_i64().or_else(|| {
        raw.as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0)
            .map(|f| f as i64)
    });
    match parsed {
        Some(v) if v >= min => Ok(Some(v)),
        _ => Err(AppError::input(
            "COVERAGE_INVALID",
            format!("{label} must be an integer >= {min}."),
        )),
    }
}

pub fn compare_source_candidates(
    request: &Map<String, Value>,
) -> Result<(&'static str, Value), AppError> {
    let proposed_content = require_content("source", request.get("proposed"))?;
    let proposed_profile = extract_source_profile(proposed_content, true)?;
    let Some(raw_candidates) = request.get("candidates").and_then(Value::as_array) else {
        return Err(AppError::input(
            "CANDIDATES_REQUIRED",
            "candidates must be an array of canonical Source documents or candidate descriptors.",
        ));
    };

    let empty_map = Map::new();
    let coverage_input = match request.get("coverage") {
        None => &empty_map,
        Some(v) => require_json_object(Some(v), "coverage")?,
    };
    for key in coverage_input.keys() {
        if !COVERAGE_KEYS.contains(&key.as_str()) {
            return Err(AppError::input(
                "COVERAGE_INVALID",
                format!("coverage contains unsupported field \"{key}\"."),
            ));
        }
    }
    let coverage_read_status = match coverage_input.get("readStatus") {
        None => "ok",
        Some(v) => require_json_text(Some(v), "coverage.readStatus")?,
    };
    if !matches!(coverage_read_status, "ok" | "failed") {
        return Err(AppError::input(
            "COVERAGE_INVALID",
            "coverage.readStatus must be \"ok\" or \"failed\".",
        ));
    }
    if coverage_read_status == "ok" && coverage_input.contains_key("readError") {
        return Err(AppError::input(
            "COVERAGE_INVALID",
            "coverage.readError is allowed only when coverage.readStatus is \"failed\".",
        ));
    }
    let coverage_truncated = match coverage_input.get("truncated") {
        None => true,
        Some(v) => v.as_bool().ok_or_else(|| {
            AppError::input("COVERAGE_INVALID", "coverage.truncated must be a boolean.")
        })?,
    };
    let supplied_returned = parse_non_neg_int(
        coverage_input.get("returned"),
        "coverage.returned",
        false,
        0,
    )?
    .unwrap_or(raw_candidates.len() as i64);
    let supplied_total = parse_non_neg_int(coverage_input.get("total"), "coverage.total", true, 0)?;
    let supplied_budget = parse_non_neg_int(
        coverage_input.get("candidateBudget"),
        "coverage.candidateBudget",
        true,
        1,
    )?;
    if let Some(tot) = supplied_total
        && tot < supplied_returned
    {
        return Err(AppError::input(
            "COVERAGE_INVALID",
            "coverage.total cannot be less than coverage.returned.",
        ));
    }

    let mut failed_reads = Vec::new();
    if coverage_read_status == "failed" {
        let err_msg = require_json_text(coverage_input.get("readError"), "coverage.readError")?;
        failed_reads.push(json!({
            "scope": "retrieval",
            "id": Value::Null,
            "version": Value::Null,
            "error": err_msg,
        }));
    }

    let mut parsed_candidates: Vec<(ExtractedSourceProfile, Option<i64>)> = Vec::new();
    let mut seen_version_keys = BTreeSet::new();
    let mut versions_by_id: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (index, raw_candidate) in raw_candidates.iter().enumerate() {
        let entry = require_json_object(Some(raw_candidate), &format!("candidates[{index}]"))?;
        let has_source_ds = entry.contains_key("sourceDataSet");
        let has_descriptor = entry
            .keys()
            .any(|k| CANDIDATE_DESCRIPTOR_KEYS.contains(&k.as_str()));
        if has_source_ds && has_descriptor {
            return Err(AppError::input(
                "CANDIDATE_SHAPE_CONFLICT",
                format!(
                    "candidates[{index}] cannot mix a direct sourceDataSet document with descriptor fields."
                ),
            ));
        }
        if !has_source_ds {
            for key in entry.keys() {
                if !CANDIDATE_DESCRIPTOR_KEYS.contains(&key.as_str()) {
                    return Err(AppError::input(
                        "CANDIDATE_INVALID",
                        format!(
                            "candidates[{index}] contains unsupported descriptor field \"{key}\"."
                        ),
                    ));
                }
            }
        }
        let read_status = if has_source_ds {
            "ok"
        } else {
            match entry.get("readStatus") {
                None => "ok",
                Some(v) => require_json_text(Some(v), &format!("candidates[{index}].readStatus"))?,
            }
        };
        if !matches!(read_status, "ok" | "failed") {
            return Err(AppError::input(
                "CANDIDATE_INVALID",
                format!("candidates[{index}].readStatus must be \"ok\" or \"failed\"."),
            ));
        }
        if read_status == "failed" {
            if entry.contains_key("content") {
                return Err(AppError::input(
                    "CANDIDATE_SHAPE_CONFLICT",
                    format!(
                        "candidates[{index}] cannot supply content when readStatus is \"failed\"."
                    ),
                ));
            }
            let failed_id = match entry.get("id") {
                None => None,
                Some(v) => {
                    let lbl = format!("candidates[{index}].id");
                    Some(assert_exact_uuid(require_json_text(Some(v), &lbl)?, &lbl)?)
                }
            };
            let failed_ver = match entry.get("version") {
                None => None,
                Some(v) => {
                    let lbl = format!("candidates[{index}].version");
                    Some(assert_exact_version(
                        require_json_text(Some(v), &lbl)?,
                        &lbl,
                    )?)
                }
            };
            if let (Some(fid), Some(fver)) = (&failed_id, &failed_ver) {
                let pair_key = format!("{fid}@{fver}");
                if !seen_version_keys.insert(pair_key) {
                    return Err(AppError::input(
                        "CANDIDATE_DUPLICATE_VERSION",
                        format!(
                            "Duplicate candidate identity {fid}@{fver} in candidates[{index}]."
                        ),
                    ));
                }
                versions_by_id
                    .entry(fid.to_ascii_lowercase())
                    .or_default()
                    .insert(fver.clone());
            }
            let declared = parse_exact_version_list(
                entry.get("availableVersions"),
                &format!("candidates[{index}].availableVersions"),
            )?;
            if let Some(fid) = &failed_id {
                let set = versions_by_id.entry(fid.to_ascii_lowercase()).or_default();
                for v in declared {
                    set.insert(v);
                }
            }
            let err_msg = require_json_text(
                entry.get("readError"),
                &format!("candidates[{index}].readError"),
            )?;
            failed_reads.push(json!({
                "scope": "candidate",
                "index": index,
                "id": failed_id,
                "version": failed_ver,
                "error": err_msg,
            }));
            continue;
        }
        if !has_source_ds && entry.contains_key("readError") {
            return Err(AppError::input(
                "CANDIDATE_SHAPE_CONFLICT",
                format!(
                    "candidates[{index}].readError is allowed only when readStatus is \"failed\"."
                ),
            ));
        }
        let content = if has_source_ds {
            require_content("source", Some(raw_candidate))?
        } else {
            require_content("source", entry.get("content"))?
        };
        let profile = extract_source_profile(content, false)?;
        let (Some(pid), Some(pver)) = (profile.id.as_deref(), profile.version.as_deref()) else {
            return Err(AppError::input(
                "CANDIDATE_IDENTITY_REQUIRED",
                format!(
                    "candidates[{index}] must declare exact common:UUID and common:dataSetVersion."
                ),
            ));
        };
        if !has_source_ds {
            if let Some(raw_id) = entry.get("id") {
                let lbl = format!("candidates[{index}].id");
                if assert_exact_uuid(require_json_text(Some(raw_id), &lbl)?, &lbl)? != pid {
                    return Err(AppError::input(
                        "CANDIDATE_IDENTITY_MISMATCH",
                        format!("candidates[{index}].id does not match content common:UUID."),
                    ));
                }
            }
            if let Some(raw_ver) = entry.get("version") {
                let lbl = format!("candidates[{index}].version");
                if assert_exact_version(require_json_text(Some(raw_ver), &lbl)?, &lbl)? != pver {
                    return Err(AppError::input(
                        "CANDIDATE_IDENTITY_MISMATCH",
                        format!(
                            "candidates[{index}].version does not match content common:dataSetVersion."
                        ),
                    ));
                }
            }
        }
        let pair_key = format!("{pid}@{pver}");
        if !seen_version_keys.insert(pair_key) {
            return Err(AppError::input(
                "CANDIDATE_DUPLICATE_VERSION",
                format!("Duplicate candidate identity {pid}@{pver} in candidates[{index}]."),
            ));
        }
        let declared = if has_source_ds {
            Vec::new()
        } else {
            parse_exact_version_list(
                entry.get("availableVersions"),
                &format!("candidates[{index}].availableVersions"),
            )?
        };
        let set = versions_by_id.entry(pid.to_ascii_lowercase()).or_default();
        set.insert(pver.to_string());
        for v in declared {
            set.insert(v);
        }
        let state_code = if !has_source_ds {
            match entry.get("stateCode") {
                None | Some(Value::Null) => None,
                Some(raw_sc) => {
                    let parsed = raw_sc.as_i64().or_else(|| {
                        raw_sc
                            .as_f64()
                            .filter(|f| {
                                f.is_finite()
                                    && f.fract() == 0.0
                                    && f.abs() <= 9_007_199_254_740_991.0
                            })
                            .map(|f| f as i64)
                    });
                    let Some(sc) = parsed else {
                        return Err(AppError::input(
                            "CANDIDATE_INVALID",
                            format!("candidates[{index}].stateCode must be an integer or null."),
                        ));
                    };
                    Some(sc)
                }
            }
        } else {
            None
        };
        parsed_candidates.push((profile, state_code));
    }

    let comparisons: Vec<Value> = parsed_candidates
        .iter()
        .map(|(profile, state_code)| {
            let pid = profile.id.as_deref().unwrap();
            let pver = profile.version.as_deref().unwrap();
            let other_versions: Vec<String> = versions_by_id[&pid.to_ascii_lowercase()]
                .iter()
                .filter(|v| v.as_str() != pver)
                .cloned()
                .collect();
            compare_profiles(&proposed_profile, profile, *state_code, other_versions)
        })
        .collect();

    let mut version_groups = Vec::new();
    for (id_key, versions) in &versions_by_id {
        if versions.len() <= 1 {
            continue;
        }
        let per_version: Vec<Value> = versions
            .iter()
            .map(|ver| {
                if let Some(comp) = comparisons.iter().find(|item| {
                    item["candidate"]["id"].as_str() == Some(id_key.as_str())
                        && item["candidate"]["version"].as_str() == Some(ver.as_str())
                }) {
                    json!({
                        "version": ver,
                        "compared": true,
                        "relation": comp["relation"],
                    })
                } else {
                    let failed = failed_reads.iter().any(|item| {
                        item["id"].as_str() == Some(id_key.as_str())
                            && item["version"].as_str() == Some(ver.as_str())
                    });
                    json!({
                        "version": ver,
                        "compared": false,
                        "relation": if failed { "read_failed" } else { "not_supplied_for_comparison" },
                    })
                }
            })
            .collect();
        version_groups.push(json!({
            "id": id_key,
            "versions": per_version,
            "transfersToOtherVersions": false,
        }));
    }

    let count_rel = |rel: &str| {
        comparisons
            .iter()
            .filter(|c| c["relation"].as_str() == Some(rel))
            .count()
    };
    let exact_match = count_rel("exact_identifier_match");
    let conflict_sig = count_rel("conflicting_identifier_signals");
    let counts = json!({
        "exactIdentifierMatch": exact_match,
        "conflictingIdentifierSignals": conflict_sig,
        "editionMismatch": count_rel("edition_mismatch"),
        "citedOnlyNotSameWork": count_rel("cited_only_not_same_work"),
        "roleAmbiguous": count_rel("role_ambiguous"),
        "noSharedIdentifier": count_rel("no_shared_identifier"),
        "failedReads": failed_reads.len(),
    });

    let outcome = if !failed_reads.is_empty() {
        "comparison_read_failed"
    } else if comparisons.is_empty() {
        "empty_bounded_candidates"
    } else if exact_match > 0 || conflict_sig > 0 {
        "comparison_completed"
    } else {
        "no_match_in_checked_scope"
    };

    let report = json!({
        "schemaVersion": "tiangong-lca.source-comparison.v1",
        "comparisonOutcome": outcome,
        "mutatesData": false,
        "selectedWinner": Value::Null,
        "mergePerformed": false,
        "createSemanticsChanged": false,
        "proposed": {
            "id": proposed_profile.id,
            "version": proposed_profile.version,
            "contentDigest": proposed_profile.content_digest,
            "extractedIdentifiers": proposed_profile.identifiers.iter().map(ExtractedIdentifier::to_json).collect::<Vec<_>>(),
            "attachmentUris": proposed_profile.attachment_uris,
            "malformedAttachmentCount": proposed_profile.malformed_attachment_count,
            "editionLabel": proposed_profile.edition_label,
        },
        "coverage": {
            "scope": optional_string(coverage_input.get("scope")).unwrap_or_else(|| "supplied_documents".to_string()),
            "source": optional_string(coverage_input.get("source")).unwrap_or_else(|| "local_supplied".to_string()),
            "query": optional_string(coverage_input.get("query")),
            "suppliedCandidateCount": raw_candidates.len(),
            "checkedCandidateCount": comparisons.len(),
            "failedReadCount": failed_reads.len(),
            "returned": supplied_returned,
            "total": supplied_total,
            "truncated": coverage_truncated,
            "candidateBudget": supplied_budget,
            "globalAbsenceProven": false,
            "checkedInputsOnly": true,
            "notChecked": ["unchecked_remote_sources", "attachment_file_bytes", "unlisted_source_versions"],
        },
        "counts": counts,
        "comparisons": comparisons,
        "failedReads": failed_reads,
        "versionGroups": version_groups,
    });
    Ok((outcome, report))
}

pub fn comparison_summary(report: &Value) -> Value {
    let comparisons = report["comparisons"].as_array().unwrap();
    let failed_reads = report["failedReads"].as_array().unwrap();
    let version_groups = report["versionGroups"].as_array().unwrap();
    let proposed = &report["proposed"];
    let comp_preview: Vec<Value> = comparisons
        .iter()
        .take(5)
        .map(|item| {
            json!({
                "candidate": item["candidate"],
                "relation": item["relation"],
                "matchedIdentifierCount": item["matchedIdentifiers"].as_array().unwrap().len(),
                "fieldConflictCount": item["fieldConflicts"].as_array().unwrap().len(),
                "attachmentDiffers": item["attachmentDiff"]["differs"].as_bool() == Some(true),
            })
        })
        .collect();
    json!({
        "schemaVersion": report["schemaVersion"],
        "comparisonOutcome": report["comparisonOutcome"],
        "mutatesData": report["mutatesData"],
        "selectedWinner": report["selectedWinner"],
        "mergePerformed": report["mergePerformed"],
        "createSemanticsChanged": report["createSemanticsChanged"],
        "proposed": {
            "id": proposed["id"],
            "version": proposed["version"],
            "contentDigest": proposed["contentDigest"],
            "identifierCount": proposed["extractedIdentifiers"].as_array().unwrap().len(),
            "attachmentCount": proposed["attachmentUris"].as_array().unwrap().len(),
        },
        "coverage": report["coverage"],
        "counts": report["counts"],
        "comparisonCount": comparisons.len(),
        "comparisons": comp_preview,
        "failedReadCount": failed_reads.len(),
        "failedReads": failed_reads.iter().take(5).cloned().collect::<Vec<_>>(),
        "versionGroupCount": version_groups.len(),
        "versionGroups": version_groups.iter().take(5).cloned().collect::<Vec<_>>(),
    })
}

pub fn apply_source_compare_action(
    request: &Map<String, Value>,
    input_path: &str,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let (outcome, report) = compare_source_candidates(request)?;
    let counts = &report["counts"];
    let coverage = &report["coverage"];
    value.data = report.clone();
    value.outcome = outcome.to_string();
    value.context["effectiveInput"] = json!({
        "inputPath": input_path,
        "suppliedCandidateCount": coverage["suppliedCandidateCount"],
    });
    value.completeness = json!({
        "scope": coverage["scope"],
        "source": coverage["source"],
        "suppliedCandidateCount": coverage["suppliedCandidateCount"],
        "checkedCandidateCount": coverage["checkedCandidateCount"],
        "failedReadCount": coverage["failedReadCount"],
        "truncated": coverage["truncated"],
        "globalAbsenceProven": false,
        "notChecked": coverage["notChecked"],
    });
    if outcome == "comparison_read_failed" {
        value.status = "failed".to_string();
        value.summary = format!(
            "Source comparison read failed ({} failed read(s), {} candidate(s) compared); absence outside checked inputs is not proven.",
            counts["failedReads"], coverage["checkedCandidateCount"]
        );
        value.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Precondition,
            code: "SOURCE_COMPARISON_READ_FAILED".to_string(),
            message: value.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
    } else if outcome == "empty_bounded_candidates" {
        value.summary = "Source comparison checked 0 supplied candidates (empty bounded set); absence outside checked scope is not proven.".to_string();
    } else if outcome == "no_match_in_checked_scope" {
        value.summary = format!(
            "Source comparison checked {} candidate(s) with no exact identifier match in the supplied scope (editionMismatch: {}, roleAmbiguous: {}, citedOnly: {}); absence outside checked scope is not proven.",
            coverage["checkedCandidateCount"],
            counts["editionMismatch"],
            counts["roleAmbiguous"],
            counts["citedOnlyNotSameWork"],
        );
    } else {
        value.summary = format!(
            "Source comparison checked {} candidate(s): {} exact identifier match(es), {} conflicting signal(s); no winner selected and no dataset mutated.",
            coverage["checkedCandidateCount"],
            counts["exactIdentifierMatch"],
            counts["conflictingIdentifierSignals"],
        );
    }
    value.next_actions = vec![NextAction {
        description: "Review exact candidate UUID/version, matchBasis, fieldConflicts, and attachmentDiff before deciding reuse; comparison never selects a winner or mutates datasets.".to_string(),
        command: String::new(),
    }];
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const U1: &str = "11111111-1111-4111-8111-111111111111";
    const U2: &str = "22222222-2222-4222-8222-222222222222";
    const U3: &str = "33333333-3333-4333-8333-333333333333";

    fn src(id: Option<&str>, ver: Option<&str>, citation: &str) -> Value {
        let mut dsi = Map::new();
        if let Some(i) = id {
            dsi.insert("common:UUID".to_string(), json!(i));
        }
        dsi.insert(
            "common:shortName".to_string(),
            json!([{"@xml:lang": "en", "#text": "Short"}]),
        );
        dsi.insert("sourceCitation".to_string(), json!(citation));
        let mut pub_own = Map::new();
        if let Some(v) = ver {
            pub_own.insert("common:dataSetVersion".to_string(), json!(v));
        }
        json!({
            "sourceDataSet": {
                "sourceInformation": { "dataSetInformation": dsi },
                "administrativeInformation": { "publicationAndOwnership": pub_own }
            }
        })
    }

    #[test]
    fn source_compare_covers_doi_isbn_standard_roles_and_outcomes() {
        // DOI URL vs DOI prefixed (formatting_only conflict + normalized_doi_equivalence).
        let prop = src(
            Some(U1),
            Some("01.00.000"),
            "Paper A. https://dx.doi.org/10.1000/ABC%2F1.",
        );
        let cand_doi = src(Some(U2), Some("01.00.000"), "Paper A. doi: 10.1000/abc/1.");
        assert_eq!(trim_trailing_doi_punctuation("10.1000/a)"), "10.1000/a");
        let req = json!({
            "proposed": prop,
            "candidates": [
                { "content": cand_doi, "id": U2, "version": "01.00.000", "stateCode": 100, "availableVersions": ["01.00.001"] }
            ],
            "coverage": { "scope": "public", "source": "remote", "query": "paper", "returned": 1, "total": 2, "truncated": true, "candidateBudget": 20 }
        });
        let mut res = CommandResult::new("dataset source compare");
        res.context = json!({});
        let report =
            apply_source_compare_action(req.as_object().unwrap(), "in.json", &mut res).unwrap();
        assert_eq!(res.outcome, "comparison_completed");
        assert_eq!(
            report["comparisons"][0]["relation"],
            "exact_identifier_match"
        );
        assert_eq!(
            report["comparisons"][0]["fieldConflicts"][0]["conflictKind"],
            "identifier_formatting_only"
        );
        let sum = comparison_summary(&report);
        assert_eq!(sum["comparisonCount"], 1);

        // Standards (with amendments, trailing year, unparsed qualifier, unspecified edition, cited vs own).
        let p_std = src(
            Some(U1),
            Some("01.00.000"),
            "ISO 14040:2006 / Amd 1:2020 + A2:2022; ISO 14044-2006 / Cor 1:2017",
        );
        let c_std_same = src(
            Some(U2),
            Some("01.00.000"),
            "ISO14040:2006, Amendment 1:2020 + A2:2022",
        );
        let c_std_diff = src(Some(U2), Some("01.00.001"), "ISO 14040:1997");
        let req_std = json!({
            "proposed": src(Some(U1), Some("01.00.000"), "ISO 14040:2006 / Amd 1:2020 + A2:2022"),
            "candidates": [c_std_same, c_std_diff]
        });
        let (out_std, rep_std) = compare_source_candidates(req_std.as_object().unwrap()).unwrap();
        assert_eq!(out_std, "comparison_completed");
        assert_eq!(
            rep_std["comparisons"][0]["relation"],
            "exact_identifier_match"
        );
        assert_eq!(rep_std["comparisons"][1]["relation"], "edition_mismatch");
        assert_eq!(
            rep_std["versionGroups"][0]["versions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // Multiple own standards -> consolidated to ambiguous; unparsed qualifier -> ambiguous.
        let _ = extract_source_profile(&p_std, true).unwrap();
        let unparsed = src(Some(U1), Some("01.00.000"), "ISO 14040:2006 / Ed. 2");
        let prof_unp = extract_source_profile(&unparsed, true).unwrap();
        assert_eq!(prof_unp.identifiers[0].role, "ambiguous");

        // Unspecified standard edition on both sides -> role_ambiguous.
        let req_unspec = json!({
            "proposed": src(Some(U1), Some("01.00.000"), "ISO 14040"),
            "candidates": [src(Some(U2), Some("01.00.000"), "ISO 14040")]
        });
        let (_, rep_unspec) = compare_source_candidates(req_unspec.as_object().unwrap()).unwrap();
        assert_eq!(rep_unspec["comparisons"][0]["relation"], "role_ambiguous");

        // ISBN-10 vs ISBN-13 equivalence + conflicting explicit edition labels + differing ISBNs.
        let p_isbn10 = src(
            Some(U1),
            Some("01.00.000"),
            "Book 2nd ed. ISBN-10: 0-306-40615-2",
        );
        let c_isbn13_same_ed = src(
            Some(U2),
            Some("01.00.000"),
            "Book second edition ISBN-13: 978-0-306-40615-7",
        );
        let c_isbn13_diff_ed = src(
            Some(U2),
            Some("01.00.001"),
            "Book 第3版 ISBN: 978-0-306-40615-7",
        );
        let c_isbn_other = src(
            Some(U3),
            Some("01.00.000"),
            "Other book ISBN: 978-0-13-110362-7",
        );
        let req_isbn = json!({
            "proposed": p_isbn10,
            "candidates": [c_isbn13_same_ed, c_isbn13_diff_ed, c_isbn_other]
        });
        let (_, rep_isbn) = compare_source_candidates(req_isbn.as_object().unwrap()).unwrap();
        assert_eq!(
            rep_isbn["comparisons"][0]["relation"],
            "exact_identifier_match"
        );
        assert_eq!(rep_isbn["comparisons"][1]["relation"], "edition_mismatch");
        assert_eq!(rep_isbn["comparisons"][2]["relation"], "edition_mismatch");

        // Cited vs own, conflicting signals, response genre, description, self declaration, adjacent DOIs.
        let mut rich_prop = src(
            Some(U1),
            Some("01.00.000"),
            "This work's DOI 10.1000/a;10.1000/b. Reply to ISO 14040:2006. See also 10.1000/c [10.1000/d] {10.1000/e}",
        );
        rich_prop["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["publicationType"] =
            json!("Personal written communication");
        rich_prop["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["sourceDescriptionOrComment"] =
            json!(["Note 10.1000/a", {"@xml:lang": "zh", "#text": "引用 10.1000/z"}]);
        rich_prop["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["referenceToContact"] = json!([{"@refObjectId": U1, "@version": "01.00.000", "@type": "contact data set", "@uri": "u"}, "skip", {}]);
        rich_prop["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["classificationInformation"] = json!({"common:classification": {"@name": "Sys", "common:class": [{"@level": "0", "@classId": "1", "#text": "Cat"}, "skip", {}]}});
        rich_prop["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["referenceToDigitalFile"] =
            json!([{"@uri": "a.pdf"}, "b.pdf", {}]);
        rich_prop["sourceDataSet"]["administrativeInformation"]["publicationAndOwnership"]["common:permanentDataSetURI"] =
            json!("https://doi.org/10.1000/perm");
        let _ = extract_source_profile(&rich_prop, true).unwrap();

        // Cited-only, role_ambiguous, conflicting_identifier_signals, no_shared_identifier.
        let p_c = src(
            Some(U1),
            Some("01.00.000"),
            "Main 10.1000/own. Based on 10.1000/ref and ISO 14040:2006.",
        );
        let c_cited = src(Some(U2), Some("01.00.000"), "10.1000/ref");
        let c_std_cited = src(Some(U2), Some("01.00.001"), "ISO 14040:1997");
        let c_conflict = src(
            Some(U2),
            Some("01.00.002"),
            "Main 10.1000/own and ISBN: 978-0-306-40615-7",
        );
        let mut p_c2 = src(
            Some(U1),
            Some("01.00.000"),
            "Main 10.1000/own and ISBN: 978-0-13-110362-7",
        );
        p_c2["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["sourceDescriptionOrComment"] =
            json!({"@xml:lang": "en", "#text": "Desc ISO 14040:2006"});
        let (_, rep_m) = compare_source_candidates(
            json!({"proposed": p_c, "candidates": [c_cited, c_std_cited]})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_m["comparisons"][0]["relation"],
            "cited_only_not_same_work"
        );
        assert_eq!(
            rep_m["comparisons"][1]["relation"],
            "cited_only_not_same_work"
        );

        let (_, rep_conf) = compare_source_candidates(
            json!({"proposed": p_c2, "candidates": [c_conflict, src(Some(U3), Some("01.00.000"), "Nothing here")]}).as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_conf["comparisons"][0]["relation"],
            "conflicting_identifier_signals"
        );
        assert_eq!(
            rep_conf["comparisons"][1]["relation"],
            "no_shared_identifier"
        );

        // Embedded standard mention ambiguity + standard series ambiguous + different own DOIs.
        let p_emb = src(
            Some(U1),
            Some("01.00.000"),
            "A very long lead text exceeding twenty chars mentions ISO 14040:2006",
        );
        let c_emb = src(
            Some(U2),
            Some("01.00.000"),
            "A very long lead text exceeding twenty chars mentions ISO 14040:1997",
        );
        let c_emb_same = src(
            Some(U2),
            Some("01.00.001"),
            "A very long lead text exceeding twenty chars mentions ISO 14040:2006",
        );
        let (_, rep_emb) = compare_source_candidates(
            json!({"proposed": p_emb, "candidates": [c_emb, c_emb_same]})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rep_emb["comparisons"][0]["relation"], "role_ambiguous");
        assert_eq!(rep_emb["comparisons"][1]["relation"], "role_ambiguous");

        // Empty candidates, no_match_in_checked_scope, failed reads.
        let mut r_empty = CommandResult::new("dataset source compare");
        r_empty.context = json!({});
        let _ = apply_source_compare_action(
            json!({"proposed": src(Some(U1), Some("01.00.000"), "Plain"), "candidates": []})
                .as_object()
                .unwrap(),
            "e.json",
            &mut r_empty,
        )
        .unwrap();
        assert_eq!(r_empty.outcome, "empty_bounded_candidates");

        let mut r_nomatch = CommandResult::new("dataset source compare");
        r_nomatch.context = json!({});
        let _ = apply_source_compare_action(
            json!({"proposed": src(Some(U1), Some("01.00.000"), "Plain 10.1000/x"), "candidates": [src(Some(U2), Some("01.00.000"), "Plain 10.1000/y")]}).as_object().unwrap(),
            "n.json",
            &mut r_nomatch,
        )
        .unwrap();
        assert_eq!(r_nomatch.outcome, "no_match_in_checked_scope");

        let mut r_fail = CommandResult::new("dataset source compare");
        r_fail.context = json!({});
        let _ = apply_source_compare_action(
            json!({
                "proposed": src(Some(U1), Some("01.00.000"), "Plain"),
                "candidates": [
                    { "readStatus": "failed", "readError": "boom", "id": U2, "version": "01.00.000", "availableVersions": ["01.00.001"] }
                ],
                "coverage": { "readStatus": "failed", "readError": "net" }
            })
            .as_object()
            .unwrap(),
            "f.json",
            &mut r_fail,
        )
        .unwrap();
        assert_eq!(r_fail.outcome, "comparison_read_failed");
        assert_eq!(r_fail.status, "failed");
    }

    #[test]
    fn source_compare_validation_and_helper_edges() {
        assert_eq!(decode_doi_suffix("a%2"), "a%2");
        assert_eq!(decode_doi_suffix("a%ZZ"), "a%ZZ");
        assert_eq!(decode_doi_suffix("a%FF"), "a%FF");
        assert!(is_valid_isbn10("080442957X"));
        assert!(!is_valid_isbn13("123"));
        for ord in [
            "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
            "tenth", "eleventh", "twelfth",
        ] {
            let txt = format!("{ord} edition");
            assert!(extract_edition_label(&[&txt]).is_some());
        }
        for cjk in [
            "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "12",
        ] {
            let txt = format!("第{cjk}版");
            assert!(extract_edition_label(&[&txt]).is_some());
        }
        assert_eq!(
            extract_edition_label(&["Rev. 4"]).as_deref(),
            Some("edition_4")
        );
        assert_eq!(
            extract_edition_label(&["Ed. 5"]).as_deref(),
            Some("edition_5")
        );

        // Invalid inputs.
        assert_eq!(
            extract_source_profile(&json!({"sourceDataSet": {}}), true)
                .err()
                .unwrap()
                .code,
            "PROPOSED_SOURCE_INCOMPLETE"
        );
        assert_eq!(
            extract_source_profile(
                &json!({"sourceDataSet": {"sourceInformation": {"dataSetInformation": {}}}}),
                true
            )
            .err()
            .unwrap()
            .code,
            "PROPOSED_SOURCE_INCOMPLETE"
        );
        assert_eq!(
            assert_exact_uuid("bad", "id").unwrap_err().code,
            "IDENTITY_INVALID"
        );
        assert_eq!(
            assert_exact_version("latest", "v").unwrap_err().code,
            "IDENTITY_INVALID"
        );

        let valid_prop = src(Some(U1), Some("01.00.000"), "Citation");
        let valid_cand = src(Some(U2), Some("01.00.000"), "Citation");
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": "bad"})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATES_REQUIRED"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": {"bad": 1}})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [], "coverage": {"readStatus": "bad"}}).as_object().unwrap()).unwrap_err().code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [], "coverage": {"readStatus": "ok", "readError": "x"}}).as_object().unwrap()).unwrap_err().code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": {"truncated": "yes"}})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": {"returned": -1}})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [], "coverage": {"returned": 2, "total": 1}}).as_object().unwrap()).unwrap_err().code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [], "coverage": {"candidateBudget": 0}}).as_object().unwrap()).unwrap_err().code,
            "COVERAGE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"sourceDataSet": {}, "id": U2}]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_SHAPE_CONFLICT"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"unknown": 1}]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"readStatus": "bad"}]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "content": valid_cand, "readError": "x"}]}).as_object().unwrap()).unwrap_err().code,
            "CANDIDATE_SHAPE_CONFLICT"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [
                    {"readStatus": "failed", "id": U2, "version": "01.00.000", "readError": "x"},
                    {"readStatus": "failed", "id": U2, "version": "01.00.000", "readError": "y"}
                ]})
                .as_object()
                .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_DUPLICATE_VERSION"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "ok", "readError": "x", "content": valid_cand}]}).as_object().unwrap()).unwrap_err().code,
            "CANDIDATE_SHAPE_CONFLICT"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [src(None, None, "No id")]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_IDENTITY_REQUIRED"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "id": U3}]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_IDENTITY_MISMATCH"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "version": "01.00.001"}]}).as_object().unwrap()).unwrap_err().code,
            "CANDIDATE_IDENTITY_MISMATCH"
        );
        assert_eq!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [valid_cand, valid_cand]})
                    .as_object()
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "CANDIDATE_DUPLICATE_VERSION"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "stateCode": "bad"}]}).as_object().unwrap()).unwrap_err().code,
            "CANDIDATE_INVALID"
        );
        assert_eq!(
            compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "availableVersions": "bad"}]}).as_object().unwrap()).unwrap_err().code,
            "ARGUMENTS_INVALID"
        );

        // Cover remaining helper / conflict / attachment / descriptor branches to 100%.
        assert_eq!(optional_string(Some(&json!("   "))), None);
        assert_eq!(decode_doi_suffix("10.1000/%E0%A4%A"), "10.1000/%E0%A4%A");
        // Single-object shortName without @xml:lang, single-object contact, single-object classification/class,
        // single-object digitalFile + array of classifications with empty/non-obj entries + conflicting fields & attachments.
        let mut p_rich = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": U1,
                        "common:shortName": { "#text": "Short A" },
                        "publicationType": "Book",
                        "sourceCitation": "Comment on ISO 14040:2006. Also 10.1000/dup and 10.1000/dup. ISBN: 123-456-789-0 and ISBN: 978-0-306-40615-7 and ISBN: 978-0-306-40615-7",
                        "sourceDescriptionOrComment": "Desc 10.1000/dup",
                        "referenceToContact": { "@refObjectId": U1, "@version": "01.00.000", "@type": "contact data set", "@uri": "u1" },
                        "classificationInformation": {
                            "common:classification": [
                                1,
                                { "@name": "S1", "common:class": { "@level": "0", "@classId": "1", "#text": "A" } },
                                { "@name": "Empty" }
                            ]
                        },
                        "referenceToDigitalFile": [{ "@uri": "shared.pdf" }, { "@uri": "only-prop.pdf" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": {
                        "common:dataSetVersion": "01.00.000",
                        "common:permanentDataSetURI": "https://example.org/a"
                    }
                }
            }
        });
        let c_rich = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": U2,
                        "common:shortName": [{ "@xml:lang": "en", "#text": "Short B" }],
                        "publicationType": "Article",
                        "sourceCitation": "ISO 14040",
                        "referenceToContact": { "@refObjectId": U2, "@version": "01.00.000", "@type": "contact data set", "@uri": "u2" },
                        "classificationInformation": {
                            "common:classification": { "@name": "S2", "common:class": { "@level": "0", "@classId": "2", "#text": "B" } }
                        },
                        "referenceToDigitalFile": [{ "@uri": "shared.pdf" }, { "@uri": "only-cand.pdf" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": {
                        "common:dataSetVersion": "01.00.000",
                        "common:permanentDataSetURI": "https://example.org/b"
                    }
                }
            }
        });
        let (_, rep_rich) = compare_source_candidates(
            json!({
                "proposed": p_rich,
                "candidates": [{ "content": c_rich, "stateCode": 100.0 }],
                "coverage": { "returned": 1.0, "total": null, "candidateBudget": null }
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert!(
            rep_rich["comparisons"][0]["fieldConflicts"]
                .as_array()
                .unwrap()
                .len()
                >= 5
        );
        assert_eq!(
            rep_rich["comparisons"][0]["attachmentDiff"]["differs"],
            json!(true)
        );
        // Standard edition unspecified on one side + duplicate standard token + invalid standard/DOI tokens + own vs cited conflict in same doc.
        p_rich["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["sourceCitation"] = json!(
            "ISO 14040:2006 and ISO 14040:2006; see 10.1000/x; https://doi.org/10.1000/x; 10.1000/x and 10.1000/y"
        );
        p_rich["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["sourceDescriptionOrComment"] =
            json!("10.1000/y");
        let (_, rep_one_side) = compare_source_candidates(
            json!({
                "proposed": p_rich,
                "candidates": [c_rich, { "readStatus": "failed", "readError": "e", "stateCode": null }]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert!(rep_one_side["comparisons"][0]["relation"].is_string());
        // Direct profile & parser error propagation sites.
        assert!(extract_source_profile(&json!({}), true).is_err());
        assert!(extract_source_profile(&src(Some("bad"), Some("01.00.000"), "c"), true).is_err());
        assert!(extract_source_profile(&src(Some(U1), Some("bad"), "c"), true).is_err());
        assert!(
            compare_source_candidates(
                json!({"proposed": {}, "candidates": []})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": 1})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": {"readStatus": 1}})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [], "coverage": {"total": -1}})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [], "coverage": {"readStatus": "failed", "readError": ""}}).as_object().unwrap()).is_err());
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [1]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"readStatus": 1}]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "id": 1, "readError": "e"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "id": "bad", "readError": "e"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "version": 1, "readError": "e"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "version": "bad", "readError": "e"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "readError": ""}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "readError": "e", "availableVersions": [1]}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"readStatus": "failed", "readError": "e", "availableVersions": ["bad"]}]}).as_object().unwrap()).is_err());
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"sourceDataSet": 1}]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"content": {}}]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"content": {"sourceDataSet": {}}}]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "id": 1}]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "id": "bad"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "version": 1}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "version": "bad"}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "availableVersions": ["bad"]}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand, "stateCode": 1.5}]}).as_object().unwrap()).is_err());
        assert!(compare_source_candidates(json!({"proposed": valid_prop, "candidates": [{"content": valid_cand}], "coverage": {"returned": 1.5}}).as_object().unwrap()).is_err());
        // Direct digital file empty / non-array test.
        let mut s_null_df = src(Some(U1), Some("01.00.000"), "Cite");
        s_null_df["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["referenceToDigitalFile"] =
            Value::Null;
        let _ = extract_source_profile(&s_null_df, true).unwrap();
        s_null_df["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["referenceToDigitalFile"] =
            json!({"@uri": "x.pdf"});
        let _ = extract_source_profile(&s_null_df, true).unwrap();

        // Cover remaining 100% regions in source_compare.rs.
        assert_eq!(optional_string(None), None);
        assert_eq!(optional_string(Some(&json!(42))), None);
        assert_eq!(decode_doi_suffix("a%中"), "a%中");
        assert!(normalize_multilang_map(Some(&json!(["   ", { "#text": "  " }, 1]))).is_empty());
        assert!(normalize_classifications(Some(&json!({}))).is_empty());
        // Response genre standard without citing prefix, bad DOI URL suffix, trailing-slash DOI,
        // ISBN & standard overlapping a DOI URL, and conflicting own + cited role for same identifier.
        let mut s_edges = src(
            Some(U1),
            Some("01.00.000"),
            "Erratum note ISO 14040:2006 and https://doi.org/10.1000/ and 10.1000/. and https://doi.org/10.1000/ISBN:978-0-306-40615-7 and https://doi.org/10.1000/ISO14040:2006",
        );
        s_edges["sourceDataSet"]["sourceInformation"]["dataSetInformation"]["referenceToContact"] =
            json!([1, {}]);
        let _ = extract_source_profile(&s_edges, true).unwrap();
        let s_conflict_role = src(
            Some(U1),
            Some("01.00.000"),
            "10.1000/same. Citing 10.1000/same.",
        );
        let p_conflict_role = extract_source_profile(&s_conflict_role, true).unwrap();
        assert_eq!(p_conflict_role.identifiers[0].role, "ambiguous");
        assert_eq!(
            p_conflict_role.identifiers[0].role_basis,
            "conflicting_role_signals_in_document"
        );
        // Same-kind different own DOIs (hits non-isbn own conflict branch) + descriptor with stateCode: null,
        // plus non-own different DOI (hits false branch of `else if prop_id.role == "own" && cand_id.role == "own"`).
        let s_doi_a = src(Some(U1), Some("01.00.000"), "10.1000/alpha");
        let s_doi_b = src(Some(U2), Some("01.00.000"), "10.1000/beta");
        let s_doi_c = src(Some(U3), Some("01.00.000"), "Citing 10.1000/gamma");
        let (_, rep_diff_doi) = compare_source_candidates(
            json!({
                "proposed": s_doi_a,
                "candidates": [
                    { "content": s_doi_b, "stateCode": null },
                    s_doi_c
                ]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_diff_doi["comparisons"][0]["identifierConflicts"][0]["reason"],
            json!("different_own_identifiers")
        );
        // Incomplete proposed & invalid candidate profile propagation.
        assert!(
            compare_source_candidates(
                json!({"proposed": {"sourceDataSet": {}}, "candidates": []})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            compare_source_candidates(
                json!({"proposed": valid_prop, "candidates": [src(Some("bad"), Some("01.00.000"), "c")]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        // Chinese-adjacent standard identifiers & citations (ECMAScript ASCII word-boundary parity).
        let (_, rep_zh1) = compare_source_candidates(
            json!({
                "proposed": src(Some(U1), Some("01.00.000"), "ISO 14040:2006标准"),
                "candidates": [src(Some(U2), Some("01.00.000"), "ISO 14040:2006")]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_zh1["comparisons"][0]["relation"],
            json!("exact_identifier_match")
        );
        let (_, rep_zh2) = compare_source_candidates(
            json!({
                "proposed": src(Some(U1), Some("01.00.000"), "标准ISO 14040:2006"),
                "candidates": [src(Some(U2), Some("01.00.000"), "ISO 14040:2006")]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_zh2["comparisons"][0]["relation"],
            json!("exact_identifier_match")
        );
        let (_, rep_zh3) = compare_source_candidates(
            json!({
                "proposed": src(Some(U1), Some("01.00.000"), "依据GB/T 24040-2008"),
                "candidates": [src(Some(U2), Some("01.00.000"), "GB/T 24040-2008")]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            rep_zh3["comparisons"][0]["relation"],
            json!("cited_only_not_same_work")
        );
    }
}
