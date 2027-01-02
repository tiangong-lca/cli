use crate::envelope::AppError;
use crate::study_renderer::{StudyRendererVersion, is_study_id, validate_report_view};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

pub(crate) const STUDY_API_V2: &str = "lca.study-api.v2";
pub(crate) const STUDY_API_V3: &str = "lca.study-api.v3";
pub(crate) const STUDY_API_V4: &str = "lca.study-api.v4";
pub(crate) const STUDY_API_V5: &str = "lca.study-api.v5";
pub(crate) const STUDY_API_V6: &str = "lca.study-api.v6";

pub(crate) const V6_REQUEST_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v6/request.schema.json");
pub(crate) const V6_RESPONSE_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v6/response.schema.json");

const V2_REQUEST_SCHEMA_RAW: &str = include_str!("../assets/study-contract/v2/request.schema.json");
const V2_RESPONSE_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v2/response.schema.json");
const V3_REQUEST_SCHEMA_RAW: &str = include_str!("../assets/study-contract/v3/request.schema.json");
const V3_RESPONSE_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v3/response.schema.json");
const V4_REQUEST_SCHEMA_RAW: &str = include_str!("../assets/study-contract/v4/request.schema.json");
const V4_RESPONSE_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v4/response.schema.json");
const V5_REQUEST_SCHEMA_RAW: &str = include_str!("../assets/study-contract/v5/request.schema.json");
const V5_RESPONSE_SCHEMA_RAW: &str =
    include_str!("../assets/study-contract/v5/response.schema.json");
const METHOD_VIEW_SCHEMA_RAW: &str =
    include_str!("../assets/study-renderer/v3/package/methodProtocol.view.schema.json");
const METHOD_MODULE_METADATA_RAW: &str =
    include_str!("../assets/study-renderer/v3/package/methodProtocol.module-metadata.json");

const EXPORT_SIGNATURE_DOMAIN: &str = "lca.study-export-signature.v1";
const EXPORT_RECEIPT_SCHEMA: &str = "lca.study-export-receipt.v2";
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StudyApiVersion {
    V2,
    V3,
    V4,
    V5,
    V6,
}

impl StudyApiVersion {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::V2 => "v2",
            Self::V3 => "v3",
            Self::V4 => "v4",
            Self::V5 => "v5",
            Self::V6 => "v6",
        }
    }

    pub(crate) fn api_schema(self) -> &'static str {
        match self {
            Self::V2 => STUDY_API_V2,
            Self::V3 => STUDY_API_V3,
            Self::V4 => STUDY_API_V4,
            Self::V5 => STUDY_API_V5,
            Self::V6 => STUDY_API_V6,
        }
    }

    pub(crate) fn from_schema(schema: Option<&str>) -> Option<Self> {
        match schema {
            Some(STUDY_API_V2) => Some(Self::V2),
            Some(STUDY_API_V3) => Some(Self::V3),
            Some(STUDY_API_V4) => Some(Self::V4),
            Some(STUDY_API_V5) => Some(Self::V5),
            Some(STUDY_API_V6) => Some(Self::V6),
            _ => None,
        }
    }
}

pub(crate) struct ExportFile {
    pub(crate) path: String,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) struct ParsedExportBundle {
    pub(crate) manifest_bytes: Vec<u8>,
    pub(crate) receipt: Value,
    pub(crate) files: Vec<ExportFile>,
}

pub(crate) struct ExportExpected {
    pub(crate) issuer_id: String,
    pub(crate) export_id: String,
    pub(crate) study_id: String,
    pub(crate) report_revision_id: String,
    pub(crate) report_content_hash: String,
}

fn codec_err(code: &'static str, msg: &'static str) -> AppError {
    AppError::cli(code, msg, 1)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// --- Base64 & Base64Url ---

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_b64(bytes: &[u8], table: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(table[((n >> 18) & 63) as usize] as char);
        out.push(table[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(table[((n >> 6) & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(table[(n & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

pub(crate) fn base64_std_encode(bytes: &[u8]) -> String {
    encode_b64(bytes, B64_STD, true)
}

pub(crate) fn base64_url_encode(bytes: &[u8]) -> String {
    encode_b64(bytes, B64_URL, false)
}

fn b64_std_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(crate) fn is_canonical_base64(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return false;
    }
    if bytes.is_empty() {
        return true;
    }
    let padding = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let body_len = bytes.len() - padding;
    for &b in &bytes[..body_len] {
        if b64_std_val(b).is_none() {
            return false;
        }
    }
    let last = b64_std_val(bytes[body_len - 1]).unwrap();
    if padding == 2 && (last & 15) != 0 {
        return false;
    }
    if padding == 1 && (last & 3) != 0 {
        return false;
    }
    true
}

pub(crate) fn decode_canonical_base64(value: &str) -> Result<Vec<u8>, AppError> {
    if !is_canonical_base64(value) {
        return Err(codec_err("INVALID_REQUEST", "Canonical base64 required."));
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let v0 = b64_std_val(chunk[0]).unwrap() as u32;
        let v1 = b64_std_val(chunk[1]).unwrap() as u32;
        out.push(((v0 << 2) | (v1 >> 4)) as u8);
        if chunk[2] != b'=' {
            let v2 = b64_std_val(chunk[2]).unwrap() as u32;
            out.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
            if chunk[3] != b'=' {
                let v3 = b64_std_val(chunk[3]).unwrap() as u32;
                out.push((((v2 & 0x03) << 6) | v3) as u8);
            }
        }
    }
    Ok(out)
}

pub(crate) fn decode_base64_url(text: &str, expected_bytes: usize) -> Result<Vec<u8>, AppError> {
    let max_len = (expected_bytes * 4).div_ceil(3);
    if text.is_empty()
        || text.len() > max_len
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(codec_err("INVALID_REQUEST", "Invalid base64url."));
    }
    let mut std_s = text.replace('-', "+").replace('_', "/");
    let rem = std_s.len() % 4;
    if rem == 1 {
        return Err(codec_err("INVALID_REQUEST", "Invalid base64url."));
    }
    if rem > 0 {
        for _ in 0..(4 - rem) {
            std_s.push('=');
        }
    }
    let decoded = decode_canonical_base64(&std_s)?;
    if decoded.len() != expected_bytes || base64_url_encode(&decoded) != text {
        return Err(codec_err("INVALID_REQUEST", "Invalid base64url."));
    }
    Ok(decoded)
}

fn base64_decoded_length(s: &str) -> usize {
    let pad = if s.ends_with("==") {
        2
    } else if s.ends_with('=') {
        1
    } else {
        0
    };
    (s.len() / 4) * 3 - pad
}

// --- RFC 3339 timestamp & decimal helpers ---

pub(crate) fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let parse_num = |slice: &[u8]| -> Option<i64> {
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(std::str::from_utf8(slice).unwrap().parse::<i64>().unwrap())
    };
    let year = parse_num(&b[0..4])?;
    let month = parse_num(&b[5..7])?;
    let day = parse_num(&b[8..10])?;
    let hour = parse_num(&b[11..13])?;
    let minute = parse_num(&b[14..16])?;
    let second = parse_num(&b[17..19])?;
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap = (year % 400 == 0) || (year % 4 == 0 && year % 100 != 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap {
                29
            } else {
                28
            }
        }
    };
    if day < 1 || day > max_day {
        return None;
    }
    let mut pos = 19usize;
    let mut ms: i64 = 0;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 || frac_len > 9 {
            return None;
        }
        let mut scale = 100i64;
        for &d in &b[frac_start..frac_start + frac_len.min(3)] {
            ms += (d - b'0') as i64 * scale;
            scale /= 10;
        }
    }
    let offset_ms: i64 = if pos + 1 == b.len() && b[pos] == b'Z' {
        0
    } else if pos + 6 == b.len() && (b[pos] == b'+' || b[pos] == b'-') && b[pos + 3] == b':' {
        let sign = if b[pos] == b'+' { 1i64 } else { -1i64 };
        let oh = parse_num(&b[pos + 1..pos + 3])?;
        let om = parse_num(&b[pos + 4..pos + 6])?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60) * 1000
    } else {
        return None;
    };

    // Days from 1970-01-01 using Howard Hinnant's civil-from-days formula.
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second;
    Some(secs * 1000 + ms - offset_ms)
}

pub(crate) fn is_canonical_decimal(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    static DEC_RE: OnceLock<Regex> = OnceLock::new();
    let re = DEC_RE.get_or_init(|| {
        Regex::new(r"^-?(?:0|[1-9][0-9]*)(?:\.[0-9]*[1-9])?(?:e-?[1-9][0-9]{0,2})?$").unwrap()
    });
    if !re.is_match(value) {
        return false;
    }
    if let Some((_, exp)) = value.split_once('e')
        && exp.parse::<i32>().map(|n| n.abs()).unwrap_or(999) > 324
    {
        return false;
    }
    !((value.starts_with("-0") || value.starts_with("0e")) && value != "0")
}

fn is_plain_report_text(s: &str) -> bool {
    if s.contains('<') || s.contains('>') {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    !lower.contains("http:")
        && !lower.contains("https:")
        && !lower.contains("javascript:")
        && !lower.contains("data:")
        && !lower.contains("file:")
        && !lower.contains("blob:")
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_uuid_lower_or_any(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

// --- Canonical JSON (matches contracts/lca-study/v3/canonical.ts) ---

pub(crate) fn canonical_json(value: &Value) -> Result<String, AppError> {
    let mut remaining: isize = 100_000;
    fn encode(item: &Value, depth: usize, remaining: &mut isize) -> Result<String, AppError> {
        *remaining -= 1;
        if *remaining < 0 || depth > 64 {
            return Err(codec_err(
                "INVALID_REQUEST",
                "Canonical JSON bounds exceeded.",
            ));
        }
        match item {
            Value::Null => Ok("null".to_string()),
            Value::Bool(b) => Ok(if *b { "true" } else { "false" }.to_string()),
            Value::String(s) => {
                if s.encode_utf16().count() > 4 * 1024 * 1024 {
                    return Err(codec_err(
                        "INVALID_REQUEST",
                        "Canonical JSON bounds exceeded.",
                    ));
                }
                Ok(serde_json::to_string(s).unwrap())
            }
            Value::Number(n) => {
                if let Some(i) = n.as_i64()
                    && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i)
                {
                    return Ok(i.to_string());
                }
                Err(codec_err("INVALID_REQUEST", "Safe integer required."))
            }
            Value::Array(arr) => {
                let mut parts = Vec::with_capacity(arr.len());
                for entry in arr {
                    parts.push(encode(entry, depth + 1, remaining)?);
                }
                Ok(format!("[{}]", parts.join(",")))
            }
            Value::Object(map) => {
                let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
                keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                let mut parts = Vec::with_capacity(keys.len());
                for k in keys {
                    let ek = encode(&Value::String(k.to_string()), depth + 1, remaining)?;
                    let ev = encode(&map[k], depth + 1, remaining)?;
                    parts.push(format!("{ek}:{ev}"));
                }
                Ok(format!("{{{}}}", parts.join(",")))
            }
        }
    }
    let out = encode(value, 0, &mut remaining)?;
    if out.len() > 4 * 1024 * 1024 {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Canonical JSON bounds exceeded.",
        ));
    }
    Ok(out)
}

pub(crate) fn canonical_bytes(value: &Value) -> Result<Vec<u8>, AppError> {
    Ok(canonical_json(value)?.into_bytes())
}

pub(crate) fn parse_canonical_bytes(bytes: &[u8]) -> Result<Value, AppError> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Canonical bytes bound exceeded.",
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| codec_err("INVALID_REQUEST", "Canonical bytes must be UTF-8."))?;
    let value: Value = serde_json::from_str(text)
        .map_err(|_| codec_err("INVALID_REQUEST", "Canonical bytes must be valid JSON."))?;
    if canonical_json(&value)? != text {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Bytes are not canonical JSON.",
        ));
    }
    Ok(value)
}

pub(crate) fn domain_bytes(domain: &str, value: &Value) -> Result<Vec<u8>, AppError> {
    let mut out = Vec::with_capacity(domain.len() + 1 + 64);
    out.extend_from_slice(domain.as_bytes());
    out.push(0);
    out.extend_from_slice(canonical_json(value)?.as_bytes());
    Ok(out)
}

fn same_canonical(a: &Value, b: &Value) -> bool {
    match (canonical_json(a), canonical_json(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

// --- Compact JSON Schema validator (18 Zod v4 keywords, zero $ref) ---

fn js_pattern_to_rust_regex(pat: &str) -> String {
    let bytes = pat.as_bytes();
    let mut out = String::with_capacity(pat.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'u' if i + 6 <= bytes.len()
                    && bytes[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit) =>
                {
                    out.push_str("\\u{");
                    out.push_str(&pat[i + 2..i + 6]);
                    out.push('}');
                    i += 6;
                    continue;
                }
                b'd' => {
                    out.push_str("[0-9]");
                    i += 2;
                    continue;
                }
                _ => {
                    out.push('\\');
                    out.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
            }
        }
        let ch = pat[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn matches_js_pattern(pattern: &str, text: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap();
    let re = guard
        .entry(pattern.to_string())
        .or_insert_with(|| Regex::new(&js_pattern_to_rust_regex(pattern)).unwrap());
    re.is_match(text)
}

fn json_val_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => na.as_f64() == nb.as_f64(),
        (Value::Array(aa), Value::Array(ab)) => {
            aa.len() == ab.len() && aa.iter().zip(ab.iter()).all(|(x, y)| json_val_eq(x, y))
        }
        (Value::Object(ma), Value::Object(mb)) => {
            ma.len() == mb.len()
                && ma
                    .iter()
                    .all(|(k, v)| mb.get(k).is_some_and(|w| json_val_eq(v, w)))
        }
        _ => a == b,
    }
}

fn value_matches_type(value: &Value, ty: &str) -> bool {
    match ty {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "integer" => {
            if let Some(i) = value.as_i64() {
                (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i)
            } else if let Some(u) = value.as_u64() {
                u <= MAX_SAFE_INT as u64
            } else {
                false
            }
        }
        _ => false,
    }
}

fn validate_schema_node(schema: &Value, instance: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return schema.as_bool().unwrap_or(false);
    };
    if let Some(t) = obj.get("type") {
        let ok = match t {
            Value::String(s) => value_matches_type(instance, s),
            Value::Array(arr) => arr
                .iter()
                .any(|x| x.as_str().is_some_and(|s| value_matches_type(instance, s))),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    if let Some(c) = obj.get("const")
        && !json_val_eq(instance, c)
    {
        return false;
    }
    if let Some(Value::Array(en)) = obj.get("enum")
        && !en.iter().any(|item| json_val_eq(instance, item))
    {
        return false;
    }
    if let Some(s) = instance.as_str() {
        if let Some(min) = obj.get("minLength").and_then(Value::as_u64)
            && (s.chars().count() as u64) < min
        {
            return false;
        }
        if let Some(max) = obj.get("maxLength").and_then(Value::as_u64)
            && (s.chars().count() as u64) > max
        {
            return false;
        }
        if let Some(pat) = obj.get("pattern").and_then(Value::as_str)
            && !matches_js_pattern(pat, s)
        {
            return false;
        }
        if let Some(fmt) = obj.get("format").and_then(Value::as_str) {
            let ok = match fmt {
                "date-time" => parse_rfc3339_ms(s).is_some(),
                "uuid" => is_uuid_lower_or_any(s),
                _ => true,
            };
            if !ok {
                return false;
            }
        }
    }
    if let Some(n) = instance.as_f64() {
        if let Some(min) = obj.get("minimum").and_then(Value::as_f64)
            && n < min
        {
            return false;
        }
        if let Some(max) = obj.get("maximum").and_then(Value::as_f64)
            && n > max
        {
            return false;
        }
    }
    if let Some(arr) = instance.as_array() {
        if let Some(min) = obj.get("minItems").and_then(Value::as_u64)
            && (arr.len() as u64) < min
        {
            return false;
        }
        if let Some(max) = obj.get("maxItems").and_then(Value::as_u64)
            && (arr.len() as u64) > max
        {
            return false;
        }
        if let Some(item_schema) = obj.get("items")
            && !arr.iter().all(|el| validate_schema_node(item_schema, el))
        {
            return false;
        }
    }
    if let Some(map) = instance.as_object() {
        if let Some(Value::Array(req_keys)) = obj.get("required") {
            for k in req_keys {
                if let Some(ks) = k.as_str()
                    && !map.contains_key(ks)
                {
                    return false;
                }
            }
        }
        let props = obj.get("properties").and_then(Value::as_object);
        let add_props = obj.get("additionalProperties");
        for (k, v) in map {
            if let Some(ps) = props.and_then(|p| p.get(k)) {
                if !validate_schema_node(ps, v) {
                    return false;
                }
            } else if let Some(ap) = add_props
                && !validate_schema_node(ap, v)
            {
                return false;
            }
        }
    }
    if let Some(Value::Array(all)) = obj.get("allOf")
        && !all.iter().all(|sub| validate_schema_node(sub, instance))
    {
        return false;
    }
    if let Some(Value::Array(any)) = obj.get("anyOf")
        && !any.iter().any(|sub| validate_schema_node(sub, instance))
    {
        return false;
    }
    if let Some(Value::Array(one)) = obj.get("oneOf") {
        let count = one
            .iter()
            .filter(|sub| validate_schema_node(sub, instance))
            .count();
        if count != 1 {
            return false;
        }
    }
    true
}

fn cached_schema(cell: &'static OnceLock<Value>, raw: &'static str) -> &'static Value {
    cell.get_or_init(|| serde_json::from_str(raw).unwrap())
}

fn request_schema(version: StudyApiVersion) -> &'static Value {
    static V2: OnceLock<Value> = OnceLock::new();
    static V3: OnceLock<Value> = OnceLock::new();
    static V4: OnceLock<Value> = OnceLock::new();
    static V5: OnceLock<Value> = OnceLock::new();
    static V6: OnceLock<Value> = OnceLock::new();
    match version {
        StudyApiVersion::V2 => cached_schema(&V2, V2_REQUEST_SCHEMA_RAW),
        StudyApiVersion::V3 => cached_schema(&V3, V3_REQUEST_SCHEMA_RAW),
        StudyApiVersion::V4 => cached_schema(&V4, V4_REQUEST_SCHEMA_RAW),
        StudyApiVersion::V5 => cached_schema(&V5, V5_REQUEST_SCHEMA_RAW),
        StudyApiVersion::V6 => cached_schema(&V6, V6_REQUEST_SCHEMA_RAW),
    }
}

fn response_schema(version: StudyApiVersion) -> &'static Value {
    static V2: OnceLock<Value> = OnceLock::new();
    static V3: OnceLock<Value> = OnceLock::new();
    static V4: OnceLock<Value> = OnceLock::new();
    static V5: OnceLock<Value> = OnceLock::new();
    static V6: OnceLock<Value> = OnceLock::new();
    match version {
        StudyApiVersion::V2 => cached_schema(&V2, V2_RESPONSE_SCHEMA_RAW),
        StudyApiVersion::V3 => cached_schema(&V3, V3_RESPONSE_SCHEMA_RAW),
        StudyApiVersion::V4 => cached_schema(&V4, V4_RESPONSE_SCHEMA_RAW),
        StudyApiVersion::V5 => cached_schema(&V5, V5_RESPONSE_SCHEMA_RAW),
        StudyApiVersion::V6 => cached_schema(&V6, V6_RESPONSE_SCHEMA_RAW),
    }
}

fn method_view_json_schema() -> &'static Value {
    static S: OnceLock<Value> = OnceLock::new();
    cached_schema(&S, METHOD_VIEW_SCHEMA_RAW)
}

fn method_public_module() -> &'static Value {
    static M: OnceLock<Value> = OnceLock::new();
    M.get_or_init(|| {
        let root: Value = serde_json::from_str(METHOD_MODULE_METADATA_RAW).unwrap();
        root["projection"].clone()
    })
}

// --- Custom domain refinements & config hashes ---

fn unique_str_array(arr: &[Value]) -> bool {
    let mut set = BTreeSet::new();
    arr.iter()
        .all(|v| v.as_str().is_some_and(|s| set.insert(s)))
}

fn validate_report_content_refinements(content: &Value) -> bool {
    let Some(obj) = content.as_object() else {
        return false;
    };
    if !obj
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(is_plain_report_text)
    {
        return false;
    }
    let Some(claims) = obj.get("claims").and_then(Value::as_array) else {
        return false;
    };
    let mut claim_ids = BTreeSet::new();
    for c in claims {
        let Some(cid) = c.get("claimId").and_then(Value::as_str) else {
            return false;
        };
        if !claim_ids.insert(cid) {
            return false;
        }
        if !c
            .get("unit")
            .and_then(Value::as_str)
            .is_some_and(is_plain_report_text)
        {
            return false;
        }
        if let Some(cv) = c.get("canonicalValue").and_then(Value::as_str)
            && !is_canonical_decimal(cv)
        {
            return false;
        }
    }
    for (field, id_key, check_paragraphs) in [
        ("sections", "sectionId", true),
        ("tables", "tableId", false),
        ("charts", "chartId", false),
    ] {
        let Some(rows) = obj.get(field).and_then(Value::as_array) else {
            return false;
        };
        let mut seen_ids = BTreeSet::new();
        for row in rows {
            let Some(rid) = row.get(id_key).and_then(Value::as_str) else {
                return false;
            };
            if !seen_ids.insert(rid) {
                return false;
            }
            if !row
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(is_plain_report_text)
            {
                return false;
            }
            if check_paragraphs {
                let Some(paras) = row.get("paragraphs").and_then(Value::as_array) else {
                    return false;
                };
                if !paras
                    .iter()
                    .all(|p| p.as_str().is_some_and(is_plain_report_text))
                {
                    return false;
                }
            }
            let Some(cids) = row.get("claimIds").and_then(Value::as_array) else {
                return false;
            };
            if !unique_str_array(cids)
                || !cids
                    .iter()
                    .all(|c| c.as_str().is_some_and(|s| claim_ids.contains(s)))
            {
                return false;
            }
        }
    }
    obj.get("additionalLimitations")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .all(|p| p.as_str().is_some_and(is_plain_report_text))
        })
}

fn is_finite_canonical_number(s: &str) -> Option<f64> {
    if !is_canonical_decimal(s) {
        return None;
    }
    let n = s.parse::<f64>().unwrap();
    if n.is_finite() && (n != 0.0 || s == "0") {
        Some(n)
    } else {
        None
    }
}

fn validate_v3_analysis_config(config: &Value) -> bool {
    let Some(obj) = config.as_object() else {
        return false;
    };
    if obj.len() != 3
        || obj.get("schemaVersion").and_then(Value::as_str) != Some("lca.study-analysis-config.v1")
    {
        return false;
    }
    let kind = obj.get("kind").and_then(Value::as_str);
    let expected_len = match kind {
        Some("contribution") => 1,
        Some("comparison") => 2,
        _ => return false,
    };
    let Some(run_ids) = obj.get("runIds").and_then(Value::as_array) else {
        return false;
    };
    run_ids.len() == expected_len
        && unique_str_array(run_ids)
        && run_ids.iter().all(|v| {
            v.as_str()
                .is_some_and(|s| is_uuid_lower_or_any(s) && s == s.to_ascii_lowercase())
        })
}

fn validate_v5_analysis_config_refinements(config: &Value) -> bool {
    let Some(obj) = config.as_object() else {
        return false;
    };
    let Some(params) = obj.get("parameters").and_then(Value::as_array) else {
        return false;
    };
    let mut paths = BTreeSet::new();
    let mut bounds: Vec<(f64, f64)> = Vec::with_capacity(params.len());
    for p in params {
        let Some(path) = p.get("path").and_then(Value::as_str) else {
            return false;
        };
        let Some(unit) = p.get("unit").and_then(Value::as_str) else {
            return false;
        };
        if path.len() > 256 || unit.len() > 256 || !paths.insert(path) {
            return false;
        }
        let Some(low) = p
            .get("low")
            .and_then(Value::as_str)
            .and_then(is_finite_canonical_number)
        else {
            return false;
        };
        let Some(high) = p
            .get("high")
            .and_then(Value::as_str)
            .and_then(is_finite_canonical_number)
        else {
            return false;
        };
        let Some(base) = p
            .get("baselineAmount")
            .and_then(Value::as_str)
            .and_then(is_finite_canonical_number)
        else {
            return false;
        };
        if !(low < high && low <= base && base <= high && (high - low).is_finite()) {
            return false;
        }
        bounds.push((low, high));
    }
    if obj.get("kind").and_then(Value::as_str) == Some("uncertainty")
        && let Some(design) = obj.get("design").and_then(Value::as_object)
        && design.get("kind").and_then(Value::as_str) == Some("jointEmpirical")
    {
        let Some(rows) = design.get("rows").and_then(Value::as_array) else {
            return false;
        };
        for row in rows {
            let Some(cells) = row.as_array() else {
                return false;
            };
            if cells.len() != bounds.len() {
                return false;
            }
            for (cell, &(low, high)) in cells.iter().zip(bounds.iter()) {
                let Some(v) = cell.as_str().and_then(is_finite_canonical_number) else {
                    return false;
                };
                if v < low || v > high {
                    return false;
                }
            }
        }
    }
    true
}

fn find_variant_in_node<'a>(node: &'a Value, op: &str, prop: &str) -> Option<&'a Value> {
    if node
        .get("properties")
        .and_then(|p| p.get("operation"))
        .and_then(|o| o.get("const"))
        .and_then(Value::as_str)
        == Some(op)
    {
        return node["properties"].get(prop);
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(arr) = node.get(key).and_then(Value::as_array) {
            for child in arr {
                if let Some(found) = find_variant_in_node(child, op, prop) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn find_variant_config_schema(version: StudyApiVersion, op: &str, prop: &str) -> &'static Value {
    find_variant_in_node(request_schema(version), op, prop).unwrap()
}

pub(crate) fn analysis_config_hash(
    version: StudyApiVersion,
    config: &Value,
) -> Result<String, AppError> {
    match version {
        StudyApiVersion::V3 => {
            if !validate_v3_analysis_config(config) {
                return Err(codec_err("INVALID_REQUEST", "Invalid v3 analysis config."));
            }
            Ok(sha256_hex(
                &domain_bytes("study.analysis-config.v1", config).unwrap(),
            ))
        }
        StudyApiVersion::V5 => {
            let schema =
                find_variant_config_schema(StudyApiVersion::V5, "analysis.request", "config");
            if !validate_schema_node(schema, config)
                || !validate_v5_analysis_config_refinements(config)
            {
                return Err(codec_err("INVALID_REQUEST", "Invalid v5 analysis config."));
            }
            Ok(sha256_hex(
                &domain_bytes("study.analysis-config.v2", config).unwrap(),
            ))
        }
        _ => Err(codec_err(
            "UNSUPPORTED_SCHEMA",
            "Analysis config hash unsupported.",
        )),
    }
}

pub(crate) fn method_config_hash(config: &Value) -> Result<String, AppError> {
    let schema =
        find_variant_config_schema(StudyApiVersion::V6, "method.assessment.request", "config");
    if !validate_schema_node(schema, config) {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Invalid method assessment config.",
        ));
    }
    Ok(sha256_hex(
        &domain_bytes("study.method-assessment-config.v1", config).unwrap(),
    ))
}

pub(crate) fn method_evidence_hash(content: &Value) -> Result<String, AppError> {
    let schema =
        find_variant_config_schema(StudyApiVersion::V6, "method.evidence.create", "content");
    if !validate_schema_node(schema, content) {
        return Err(codec_err("INVALID_REQUEST", "Invalid method evidence."));
    }
    let bytes = canonical_bytes(content).unwrap();
    if bytes.len() > 65_536 {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Method evidence exceeds byte bound.",
        ));
    }
    Ok(sha256_hex(&bytes))
}

pub(crate) fn assert_method_fact_relations(value: &Value) -> Result<(), AppError> {
    let fail = || {
        codec_err(
            "REFERENCE_MISMATCH",
            "Method fact selector bindings invalid.",
        )
    };
    let module = method_public_module();
    let cfg = &value["config"];
    let baseline = &value["baseline"];
    let mse = &value["methodSourceEvidence"];
    let cats = value["categories"].as_array().ok_or_else(fail)?;
    let reqs = value["requirements"].as_array().ok_or_else(fail)?;
    let catalog = value["factCatalog"].as_array().ok_or_else(fail)?;
    let axes = value["frozenEvidence"]["methodAxes"]
        .as_array()
        .ok_or_else(fail)?;
    let nw = &value["candidateNormalisationWeighting"];

    let mut cat_refs = BTreeSet::new();
    let mut primary_count = 0usize;
    let mut sub_count = 0usize;
    for c in cats {
        if let Ok(key) = canonical_json(&c["methodRef"]) {
            cat_refs.insert(key);
        }
        match c["role"].as_str() {
            Some("primary") => primary_count += 1,
            Some("subcategory") => sub_count += 1,
            _ => {}
        }
    }
    let mut fact_ids = BTreeSet::new();
    let catalog_basic_bad = catalog.iter().any(|f| {
        if let Some(id) = f["factId"].as_str() {
            fact_ids.insert(id);
        }
        f["assessmentId"] != value["assessmentId"]
            || f["baselineRunId"] != baseline["runId"]
            || (f["coverage"].as_str() == Some("unknown") && !f["canonicalValue"].is_null())
            || f["canonicalValue"]
                .as_str()
                .is_some_and(|s| is_finite_canonical_number(s).is_none())
    });

    if cfg["baselineRunId"] != baseline["runId"]
        || !same_canonical(&cfg["moduleRef"], &value["moduleRef"])
        || !same_canonical(&value["moduleRef"], &module["moduleRef"])
        || mse["normativeVersion"] != module["normativeVersion"]
        || mse["factorPackageVersion"] != module["factorPackageVersion"]
        || !same_canonical(
            &mse["interimGuidanceSnapshot"],
            &module["interimGuidanceSnapshot"],
        )
        || mse["normalisationWeightingSourceSha256"] != module["normalisationWeightingSourceSha256"]
        || mse["officialFactorPackageSha256"] != module["officialFactorPackageSha256"]
        || cats.len() != 25
        || primary_count != 16
        || sub_count != 9
        || cat_refs.len() != 25
        || reqs.len() != 20
        || reqs
            .iter()
            .enumerate()
            .any(|(i, r)| r["requirementId"].as_str() != Some(&format!("PEF-{:02}", i + 1)))
        || catalog.len() != 58
        || fact_ids.len() != 58
        || catalog_basic_bad
    {
        return Err(fail());
    }

    let frozen_c_ok = mse["frozenCMatchesVerifiedBundle"]
        .as_bool()
        .unwrap_or(false);
    let mod_cats = module["categories"].as_array().unwrap();
    for (i, cat) in cats.iter().enumerate() {
        let exp = &mod_cats[i];
        let fact = &catalog[i];
        let axis = axes.iter().find(|a| {
            a["id"] == cat["methodRef"]["id"] && a["version"] == cat["methodRef"]["version"]
        });
        let cat_cov = cat["coverage"].as_str().unwrap_or("");
        let expected_fact_cov = if cat_cov == "not_selected" {
            "unknown"
        } else {
            cat_cov
        };
        let expected_ctx = serde_json::json!({
            "kind": "characterisedCategory",
            "methodRef": cat["methodRef"],
            "categoryRole": cat["role"],
        });
        let expected_uid = serde_json::json!({
            "kind": "characterised",
            "methodRef": cat["methodRef"],
            "referenceQuantityId": cat["referenceQuantityId"],
            "unit": cat["unit"],
        });
        let mid = cat["methodRef"]["id"].as_str().unwrap_or("");
        if !same_canonical(&cat["methodRef"], &exp["methodRef"])
            || cat["name"] != exp["name"]
            || cat["role"] != exp["role"]
            || cat["parentMethodId"] != exp["parentMethodId"]
            || cat["referenceQuantityId"] != exp["referenceQuantityId"]
            || cat["unit"] != exp["unit"]
            || cat["selected"].as_bool() != Some(axis.is_some())
            || (cat["sourceCompatible"].as_bool() == Some(true)
                && (!frozen_c_ok || axis.is_none_or(|a| a["unit"] != cat["unit"])))
            || fact["factId"].as_str() != Some(&format!("category:{mid}:characterised"))
            || !same_canonical(&fact["context"], &expected_ctx)
            || !same_canonical(&fact["methodRef"], &cat["methodRef"])
            || fact["canonicalValue"] != cat["canonicalCharacterisedValue"]
            || fact["unit"] != cat["unit"]
            || fact["coverage"].as_str() != Some(expected_fact_cov)
            || !same_canonical(&fact["reasonCodes"], &cat["reasonCodes"])
            || !same_canonical(&fact["unitIdentity"], &expected_uid)
        {
            return Err(fail());
        }
    }

    let mod_reqs = module["requirements"].as_array().unwrap();
    for (i, r) in reqs.iter().enumerate() {
        let exp = &mod_reqs[i];
        if r["requirementId"] != exp["requirementId"]
            || r["sourceApplicability"] != exp["sourceApplicability"]
            || r["sourceCheckKind"] != exp["sourceCheckKind"]
            || !same_canonical(&r["sourceCitations"], &exp["sourceCitations"])
        {
            return Err(fail());
        }
    }

    let score = &catalog[57];
    if score["context"]["kind"].as_str() != Some("candidateSingleScore")
        || score["unitIdentity"]["kind"].as_str() != Some("candidateScore")
    {
        return Err(fail());
    }
    let methods = score["context"]["primaryMethods"]
        .as_array()
        .ok_or_else(fail)?;
    let primaries: Vec<&Value> = cats
        .iter()
        .filter(|c| c["role"].as_str() == Some("primary"))
        .collect();
    let available = nw["status"].as_str() == Some("candidate_arithmetic_available");
    let nw_reasons = nw["reasonCodes"].as_array().ok_or_else(fail)?;
    let nw_cats = nw["categories"].as_array().ok_or_else(fail)?;

    if (available
        && (!frozen_c_ok
            || !nw_reasons.is_empty()
            || primaries.iter().any(|c| {
                c["selected"].as_bool() != Some(true)
                    || c["sourceCompatible"].as_bool() != Some(true)
                    || c["coverage"].as_str() != Some("complete")
                    || c["canonicalCharacterisedValue"].is_null()
            })))
        || cats.iter().any(|c| {
            c["normalisationWeightingIncluded"].as_bool()
                != Some(available && c["role"].as_str() == Some("primary"))
        })
    {
        return Err(fail());
    }

    let mod_norm = module["normalisation"].as_array().unwrap();
    let expected_norm_refs: Value =
        Value::Array(mod_norm.iter().map(|n| n["methodRef"].clone()).collect());
    let mut method_set = BTreeSet::new();
    for m in methods {
        if let Ok(k) = canonical_json(m) {
            method_set.insert(k);
        }
    }
    let methods_val = Value::Array(methods.clone());
    if methods.len() != 16
        || !same_canonical(&methods_val, &expected_norm_refs)
        || method_set.len() != 16
        || methods
            .iter()
            .any(|m| !primaries.iter().any(|p| same_canonical(m, &p["methodRef"])))
        || !same_canonical(&score["unitIdentity"]["primaryMethods"], &methods_val)
        || score["factId"].as_str() != Some("candidate:singleScore")
        || !score["methodRef"].is_null()
        || score["canonicalValue"] != nw["canonicalCandidateSingleScore"]
        || score["unit"] != nw["scoreUnit"]
        || score["coverage"].as_str() != Some(if available { "complete" } else { "unknown" })
        || !same_canonical(&score["reasonCodes"], &nw["reasonCodes"])
        || score["unitIdentity"]["unit"] != nw["scoreUnit"]
        || score["unitIdentity"]["pointDefinition"] != nw["pointDefinition"]
        || score["unitIdentity"]["scalingFactor"] != nw["scalingFactor"]
        || score["unitIdentity"]["moduleArtifactSha256"] != value["moduleRef"]["artifactSha256"]
        || (if available {
            nw_cats.len() != 16
        } else {
            !nw_cats.is_empty() || !nw["canonicalCandidateSingleScore"].is_null()
        })
    {
        return Err(fail());
    }

    for (i, method) in methods.iter().enumerate() {
        let exp = &mod_norm[i];
        let cat_opt = if available { Some(&nw_cats[i]) } else { None };
        let primary = primaries
            .iter()
            .find(|p| same_canonical(&p["methodRef"], method))
            .copied();
        if let Some(c) = cat_opt {
            let p = primary.unwrap();
            if !same_canonical(&c["methodRef"], method)
                || c["canonicalCharacterisedValue"] != p["canonicalCharacterisedValue"]
                || c["characterisedUnit"] != p["unit"]
                || c["referenceQuantityId"] != p["referenceQuantityId"]
                || c["sourceNormalisationFactor"] != exp["sourceNormalisationFactor"]
                || c["sourceWeightFraction"] != exp["sourceWeightFraction"]
                || c["sourceUnitLabel"] != exp["sourceUnitLabel"]
                || c["sourceShortDescription"] != exp["sourceShortDescription"]
            {
                return Err(fail());
            }
        }
        let mid = method["id"].as_str().unwrap_or("");
        for (offset, normalised) in [(0usize, true), (1usize, false)] {
            let fact = &catalog[25 + i * 2 + offset];
            let expected_fid = format!(
                "{}:{mid}",
                if normalised { "normalised" } else { "weighted" }
            );
            let expected_ctx = serde_json::json!({
                "kind": if normalised { "normalisedCategory" } else { "weightedCategory" },
                "methodRef": method,
            });
            let expected_val = match cat_opt {
                Some(c) => {
                    if normalised {
                        &c["canonicalNormalisedValue"]
                    } else {
                        &c["canonicalWeightedValue"]
                    }
                }
                None => &Value::Null,
            };
            let expected_unit = if normalised { "1" } else { "Pt" };
            let uid = &fact["unitIdentity"];
            if fact["factId"].as_str() != Some(expected_fid.as_str())
                || !same_canonical(&fact["context"], &expected_ctx)
                || !same_canonical(&fact["methodRef"], method)
                || &fact["canonicalValue"] != expected_val
                || fact["unit"].as_str() != Some(expected_unit)
                || fact["coverage"].as_str() != Some(if available { "complete" } else { "unknown" })
                || !same_canonical(&fact["reasonCodes"], &nw["reasonCodes"])
                || uid["kind"].as_str() != Some(if normalised { "normalised" } else { "weighted" })
                || !same_canonical(&uid["methodRef"], method)
                || uid["unit"] != fact["unit"]
                || primary.is_none_or(|p| uid["referenceQuantityId"] != p["referenceQuantityId"])
                || uid["sourceNormalisationFactor"] != exp["sourceNormalisationFactor"]
                || uid["moduleArtifactSha256"] != value["moduleRef"]["artifactSha256"]
                || cat_opt.is_some_and(|c| {
                    uid["sourceNormalisationFactor"] != c["sourceNormalisationFactor"]
                })
                || (!normalised
                    && (uid["pointDefinition"] != nw["pointDefinition"]
                        || uid["scalingFactor"] != nw["scalingFactor"]
                        || uid["sourceWeightFraction"] != exp["sourceWeightFraction"]
                        || cat_opt.is_some_and(|c| {
                            uid["sourceWeightFraction"] != c["sourceWeightFraction"]
                        })))
            {
                return Err(fail());
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_method_view(input: &Value) -> Result<(), AppError> {
    let fail = || codec_err("REFERENCE_MISMATCH", "Method report view invalid.");
    if !validate_schema_node(method_view_json_schema(), input) {
        return Err(fail());
    }
    if serde_json::to_string(input).unwrap().len() > 2_000_000 {
        return Err(fail());
    }
    let summary = &input["methodAssessment"];
    assert_method_fact_relations(summary)?;
    if !same_canonical(
        &summary["factsRef"],
        &summary["methodSourceEvidence"]["selectedFactorEvidence"]["factsRef"],
    ) {
        return Err(fail());
    }
    let runs = input["runs"].as_array().unwrap();
    if input["report"]["studyId"] != summary["studyId"]
        || runs.len() != 1
        || runs[0]["runId"] != summary["baseline"]["runId"]
        || runs[0]["scenarioRevisionId"] != summary["baseline"]["scenarioRevisionId"]
        || runs[0]["inputHash"] != summary["baseline"]["inputHash"]
        || !same_canonical(
            &runs[0]["calculationContractRef"],
            &summary["baseline"]["calculationContractRef"],
        )
        || !same_canonical(
            &input["definition"]["functionalUnit"],
            &summary["frozenEvidence"]["functionalUnit"],
        )
        || input["definition"]["boundary"] != summary["frozenEvidence"]["declaredSystemBoundary"]
    {
        return Err(fail());
    }
    let catalog = summary["factCatalog"].as_array().unwrap();
    for fact in input["facts"].as_array().unwrap() {
        let prov = &fact["provenance"];
        if prov["type"].as_str() != Some("methodAssessmentFacts") {
            continue;
        }
        let sfid = prov["sourceFactId"].as_str().unwrap();
        let selected = catalog
            .iter()
            .find(|f| f["factId"].as_str() == Some(sfid))
            .ok_or_else(fail)?;
        let baseline_runs = serde_json::json!([summary["baseline"]["runId"]]);
        if prov["id"] != summary["factsRef"]["id"]
            || prov["contentHash"] != summary["factsRef"]["contentHash"]
            || !same_canonical(&fact["runIds"], &baseline_runs)
            || !same_canonical(&fact["methodRef"], &selected["methodRef"])
            || fact["canonicalValue"] != selected["canonicalValue"]
            || fact["unit"] != selected["unit"]
            || fact["coverage"] != selected["coverage"]
            || !same_canonical(&fact["reasonCodes"], &selected["reasonCodes"])
        {
            return Err(fail());
        }
    }
    Ok(())
}

// --- Request & Response parsing (v2..v6) ---

fn validate_review_request_refinements(req: &Map<String, Value>) -> bool {
    let op = req.get("operation").and_then(Value::as_str).unwrap_or("");
    for key in ["text", "comment", "reason"] {
        if let Some(s) = req.get(key).and_then(Value::as_str)
            && (s.contains('<') || s.contains('>'))
        {
            return false;
        }
    }
    if matches!(op, "review.record" | "review.delegation.issue")
        && req.get("decision").and_then(Value::as_str) == Some("withdraw")
        && req.get("predecessorReviewId").is_none_or(Value::is_null)
    {
        return false;
    }
    if op == "report.finalize" {
        let Some(accepted) = req.get("acceptedReviewIds").and_then(Value::as_array) else {
            return false;
        };
        if !unique_str_array(accepted) {
            return false;
        }
        let unreviewed =
            req.get("profileId").and_then(Value::as_str) == Some("lca.study-report-unreviewed.v1");
        if unreviewed != accepted.is_empty() {
            return false;
        }
    }
    true
}

pub(crate) fn parse_request(version: StudyApiVersion, input: &Value) -> Result<Value, AppError> {
    if let Some(obj) = input.as_object()
        && let Some(sv) = obj.get("schemaVersion")
        && sv.as_str() != Some(version.api_schema())
    {
        return Err(codec_err(
            "UNSUPPORTED_SCHEMA",
            "Unsupported study schema version.",
        ));
    }
    if !validate_schema_node(request_schema(version), input) {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Invalid study request structure.",
        ));
    }
    let obj = input.as_object().unwrap();
    let op = obj["operation"].as_str().unwrap();
    let ok = match version {
        StudyApiVersion::V2 => {
            let prep_ok = op != "model.prepare"
                || (obj["source"]["type"].as_str() == Some("modelSourceSnapshot"))
                    == obj.contains_key("methodRefs");
            let overrides_ok = obj
                .get("overrides")
                .and_then(Value::as_array)
                .is_none_or(|arr| {
                    let mut set = BTreeSet::new();
                    arr.iter().all(|o| {
                        o.get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| set.insert(p))
                    })
                });
            let unique_refs_ok = ["runIds", "analysisIds", "capabilities"].iter().all(|k| {
                obj.get(*k)
                    .and_then(Value::as_array)
                    .is_none_or(|a| unique_str_array(a))
            });
            prep_ok && overrides_ok && unique_refs_ok
        }
        StudyApiVersion::V3 => {
            let cfg_ok = op != "analysis.request" || validate_v3_analysis_config(&obj["config"]);
            let rc_ok = !matches!(op, "report.create" | "report.save")
                || validate_report_content_refinements(&obj["content"]);
            let refs_ok = ["runIds", "analysisIds"].iter().all(|k| {
                obj.get(*k)
                    .and_then(Value::as_array)
                    .is_none_or(|a| unique_str_array(a))
            });
            cfg_ok && rc_ok && refs_ok
        }
        StudyApiVersion::V4 => validate_review_request_refinements(obj),
        StudyApiVersion::V5 => {
            let cfg_ok = op != "analysis.request"
                || (validate_v5_analysis_config_refinements(&obj["config"])
                    && obj["profileId"].as_str()
                        == Some(
                            if obj["config"]["kind"].as_str() == Some("sensitivityOat") {
                                "lca.study-sensitivity-oat.v1"
                            } else {
                                "lca.study-uncertainty-bounded.v1"
                            },
                        ));
            let rc_ok = !matches!(op, "report.create" | "report.save")
                || validate_report_content_refinements(&obj["content"]);
            let a_ok = obj
                .get("analysisIds")
                .and_then(Value::as_array)
                .is_none_or(|a| unique_str_array(a));
            let art_ok = op != "artifact.read"
                || matches!(
                    (
                        obj["artifactRef"]["type"].as_str(),
                        obj["artifactRef"]["schemaVersion"].as_str()
                    ),
                    (Some("analysisFacts"), Some("lca.study-analysis-facts.v2"))
                        | (Some("reportContent"), Some("lca.study-report-content.v2"))
                );
            cfg_ok && rc_ok && a_ok && art_ok && validate_review_request_refinements(obj)
        }
        StudyApiVersion::V6 => {
            let ev_ok = op != "method.evidence.create"
                || canonical_bytes(&obj["content"]).is_ok_and(|b| b.len() <= 65_536);
            let rc_ok = !matches!(op, "report.create" | "report.save")
                || validate_report_content_refinements(&obj["content"]);
            ev_ok && rc_ok && validate_review_request_refinements(obj)
        }
    };
    if !ok {
        return Err(codec_err(
            "INVALID_REQUEST",
            "Invalid study request semantics.",
        ));
    }
    Ok(input.clone())
}

fn validate_review_record_refinements(
    rec: &Value,
    kind: &str,
    expected_view_schema: &str,
    expected_manifest_schema: &str,
    expected_bundle_schema: &str,
) -> bool {
    match kind {
        "review" => {
            let auth = rec["authorityKind"].as_str();
            let cid_null = rec["clientId"].is_null();
            let did_null = rec["delegationId"].is_null();
            let ok_auth = if auth == Some("first_party_actor") {
                cid_null && did_null
            } else {
                !cid_null && !did_null
            };
            ok_auth
                && rec["comment"]
                    .as_str()
                    .is_some_and(|s| !s.contains('<') && !s.contains('>'))
        }
        "comment" => rec["text"]
            .as_str()
            .is_some_and(|s| !s.contains('<') && !s.contains('>')),
        "delegation" => {
            let Some(issued) = rec["issuedAt"].as_str().and_then(parse_rfc3339_ms) else {
                return false;
            };
            let Some(expires) = rec["expiresAt"].as_str().and_then(parse_rfc3339_ms) else {
                return false;
            };
            expires > issued && (expires - issued) <= 15 * 60 * 1000
        }
        "finalization" => {
            let Some(acc) = rec["acceptedReviewIds"].as_array() else {
                return false;
            };
            let unrev = rec["profileId"].as_str() == Some("lca.study-report-unreviewed.v1");
            unique_str_array(acc) && unrev == acc.is_empty()
        }
        "reportState" => {
            let Some(cur) = rec["currentReviewIds"].as_array() else {
                return false;
            };
            let Some(acc) = rec["acceptedReviewIds"].as_array() else {
                return false;
            };
            if !unique_str_array(cur) || !unique_str_array(acc) {
                return false;
            }
            if acc.iter().any(|id| !cur.contains(id)) {
                return false;
            }
            let fin = &rec["finalization"];
            let not_fin = rec["acceptance"].as_str() == Some("not_finalized");
            if fin.is_null() != not_fin {
                return false;
            }
            if !fin.is_null()
                && (!validate_review_record_refinements(
                    fin,
                    "finalization",
                    expected_view_schema,
                    expected_manifest_schema,
                    expected_bundle_schema,
                ) || fin["studyId"] != rec["studyId"]
                    || fin["reportRevisionId"] != rec["reportRevisionId"]
                    || fin["reportContentHash"] != rec["reportContentHash"])
            {
                return false;
            }
            true
        }
        "share" => {
            let Some(created) = rec["createdAt"].as_str().and_then(parse_rfc3339_ms) else {
                return false;
            };
            let Some(expires) = rec["expiresAt"].as_str().and_then(parse_rfc3339_ms) else {
                return false;
            };
            let proj = &rec["projectionRef"];
            let bund = &rec["bundleRef"];
            expires > created
                && (rec["status"].as_str() == Some("revoked")) == !rec["revokedAt"].is_null()
                && proj["type"].as_str() == Some("reportProjection")
                && proj["schemaVersion"].as_str() == Some(expected_view_schema)
                && proj["mediaType"].as_str() == Some("application/json")
                && bund["type"].as_str() == Some("reportExportBundle")
                && bund["schemaVersion"].as_str() == Some(expected_bundle_schema)
                && bund["mediaType"].as_str() == Some("application/json")
        }
        "export" => {
            let fin = &rec["finalization"];
            let proj = &rec["projectionRef"];
            let res = &rec["resourcesRef"];
            let bund = &rec["bundleRef"];
            validate_review_record_refinements(
                fin,
                "finalization",
                expected_view_schema,
                expected_manifest_schema,
                expected_bundle_schema,
            ) && fin["studyId"] == rec["studyId"]
                && fin["reportRevisionId"] == rec["reportRevisionId"]
                && fin["reportContentHash"] == rec["reportContentHash"]
                && proj["type"].as_str() == Some("reportProjection")
                && proj["schemaVersion"].as_str() == Some(expected_view_schema)
                && proj["mediaType"].as_str() == Some("application/json")
                && res["type"].as_str() == Some("renderResources")
                && res["schemaVersion"].as_str() == Some(expected_manifest_schema)
                && res["mediaType"].as_str() == Some("application/json")
                && bund["type"].as_str() == Some("reportExportBundle")
                && bund["schemaVersion"].as_str() == Some(expected_bundle_schema)
                && bund["mediaType"].as_str() == Some("application/json")
        }
        _ => true,
    }
}

fn validate_review_response_data(
    version: StudyApiVersion,
    data: &Value,
    view_schema: &str,
    manifest_schema: &str,
    bundle_schema: &str,
    renderer_ver: StudyRendererVersion,
) -> bool {
    let dt = data["type"].as_str().unwrap_or("");
    match dt {
        "capabilities" => {
            let Some(ops) = data["operations"].as_array() else {
                return false;
            };
            if !unique_str_array(ops) || !ops.iter().any(|o| o.as_str() == Some("capability.read"))
            {
                return false;
            }
            let enabled = data["runtimeEnabled"].as_bool().unwrap_or(false);
            if !enabled {
                match version {
                    StudyApiVersion::V4 => {
                        if ops.len() != 1
                            || !data["finalizationProfiles"].as_array().unwrap().is_empty()
                            || !data["reviewClasses"].as_array().unwrap().is_empty()
                            || !data["disclosurePolicies"].as_array().unwrap().is_empty()
                        {
                            return false;
                        }
                    }
                    StudyApiVersion::V5 => {
                        let hist = [
                            "capability.read",
                            "analysis.read",
                            "analysis.parameters.read",
                            "report.read",
                            "study.resources.list",
                            "artifact.read",
                            "task.read",
                            "task.cancel",
                        ];
                        if !ops
                            .iter()
                            .all(|o| o.as_str().is_some_and(|s| hist.contains(&s)))
                            || !data["analysisProfiles"].as_array().unwrap().is_empty()
                            || !data["reportTemplates"].as_array().unwrap().is_empty()
                            || !data["finalizationProfiles"].as_array().unwrap().is_empty()
                            || !data["reviewClasses"].as_array().unwrap().is_empty()
                            || !data["disclosurePolicies"].as_array().unwrap().is_empty()
                        {
                            return false;
                        }
                    }
                    StudyApiVersion::V6 | StudyApiVersion::V2 | StudyApiVersion::V3 => {
                        let hist = [
                            "capability.read",
                            "method.assessment.read",
                            "method.evidence.read",
                            "task.read",
                            "task.cancel",
                            "study.resources.list",
                            "artifact.read",
                            "resource.actions",
                            "report.read",
                        ];
                        if !ops
                            .iter()
                            .all(|o| o.as_str().is_some_and(|s| hist.contains(&s)))
                            || !data["methodProfiles"].as_array().unwrap().is_empty()
                            || !data["reportTemplates"].as_array().unwrap().is_empty()
                            || !data["finalizationProfiles"].as_array().unwrap().is_empty()
                            || !data["reviewClasses"].as_array().unwrap().is_empty()
                            || !data["disclosurePolicies"].as_array().unwrap().is_empty()
                        {
                            return false;
                        }
                    }
                }
            }
            !(version == StudyApiVersion::V6
                && !data["methodProfiles"].as_array().unwrap().is_empty()
                && data["limits"]["maxSelectedFactorRecords"].as_u64() == Some(0))
        }
        "actions" => {
            let Some(acts) = data["actions"].as_array() else {
                return false;
            };
            let Some(roles) = data["allowedMemberRoles"].as_array() else {
                return false;
            };
            let is_study = data["resource"]["type"].as_str() == Some("study");
            let has_member = acts.iter().any(|a| a.as_str() == Some("member.set"));
            let roles_ok = if version == StudyApiVersion::V4 {
                if is_study && has_member {
                    !roles.is_empty()
                } else {
                    roles.is_empty()
                }
            } else {
                roles.is_empty()
            };
            unique_str_array(acts) && unique_str_array(roles) && roles_ok
        }
        "comment" | "delegation" | "share" | "export" | "reportState" => {
            validate_review_record_refinements(
                &data["value"],
                dt,
                view_schema,
                manifest_schema,
                bundle_schema,
            )
        }
        "review" | "finalization" => {
            validate_review_record_refinements(
                &data["value"],
                dt,
                view_schema,
                manifest_schema,
                bundle_schema,
            ) && validate_review_record_refinements(
                &data["state"],
                "reportState",
                view_schema,
                manifest_schema,
                bundle_schema,
            )
        }
        "view" => {
            validate_review_record_refinements(
                &data["state"],
                "reportState",
                view_schema,
                manifest_schema,
                bundle_schema,
            ) && (data["share"].is_null()
                || validate_review_record_refinements(
                    &data["share"],
                    "share",
                    view_schema,
                    manifest_schema,
                    bundle_schema,
                ))
                && validate_report_view(renderer_ver, &data["view"]).is_ok()
        }
        "exportDownload" => {
            validate_review_record_refinements(
                &data["export"],
                "export",
                view_schema,
                manifest_schema,
                bundle_schema,
            ) && data["bytes"].as_str().is_some_and(is_canonical_base64)
        }
        "download" => {
            validate_review_record_refinements(
                &data["share"],
                "share",
                view_schema,
                manifest_schema,
                bundle_schema,
            ) && data["bytes"].as_str().is_some_and(is_canonical_base64)
        }
        "history" => {
            let kind = data["kind"].as_str().unwrap_or("");
            data["items"].as_array().is_some_and(|items| {
                items.iter().all(|it| {
                    validate_review_record_refinements(
                        it,
                        kind,
                        view_schema,
                        manifest_schema,
                        bundle_schema,
                    )
                })
            })
        }
        "artifact" => data["bytes"].as_str().is_some_and(is_canonical_base64),
        "analysis" if version == StudyApiVersion::V5 => {
            let v = &data["value"];
            validate_v5_analysis_config_refinements(&v["config"])
                && v["profileId"].as_str()
                    == Some(if v["config"]["kind"].as_str() == Some("sensitivityOat") {
                        "lca.study-sensitivity-oat.v1"
                    } else {
                        "lca.study-uncertainty-bounded.v1"
                    })
        }
        "reportRevision" if version == StudyApiVersion::V5 => {
            let v = &data["value"];
            v["templateId"].as_str() == Some("lca.study-report.v2")
                && v["runIds"].as_array().is_some_and(|a| a.len() == 1)
                && v["contentRef"]["schemaVersion"].as_str() == Some("lca.study-report-content.v2")
        }
        "methodAssessment" if version == StudyApiVersion::V6 => {
            let v = &data["value"];
            (v["execution"]["status"].as_str() == Some("completed")) == !v["factsRef"].is_null()
        }
        "reportRevision" if version == StudyApiVersion::V6 => {
            let v = &data["value"];
            v["contentRef"]["contentHash"] == v["contentHash"]
        }
        "resourcePage" if version == StudyApiVersion::V5 || version == StudyApiVersion::V6 => {
            let kind = data["kind"].as_str().unwrap_or("");
            data["items"].as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    item["type"].as_str() == Some(kind)
                        && validate_review_response_data(
                            version,
                            item,
                            view_schema,
                            manifest_schema,
                            bundle_schema,
                            renderer_ver,
                        )
                })
            })
        }
        _ => true,
    }
}

pub(crate) fn parse_response(version: StudyApiVersion, input: &Value) -> Result<Value, AppError> {
    if !validate_schema_node(response_schema(version), input) {
        return Err(codec_err(
            "REFERENCE_MISMATCH",
            "Invalid study response structure.",
        ));
    }
    let obj = input.as_object().unwrap();
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return Ok(input.clone());
    }
    let data = &obj["data"];
    let dt = data["type"].as_str().unwrap_or("");
    let ok = match version {
        StudyApiVersion::V2 => match dt {
            "capabilities" => {
                let ops = data["operations"].as_array().unwrap();
                let profs = data["profiles"].as_array().unwrap();
                let mut pids = BTreeSet::new();
                unique_str_array(ops)
                    && profs
                        .iter()
                        .all(|p| p["profileId"].as_str().is_some_and(|id| pids.insert(id)))
            }
            "artifact" => data["bytes"].as_str().is_some_and(is_canonical_base64),
            _ => true,
        },
        StudyApiVersion::V3 => match dt {
            "analysis" => {
                let v = &data["value"];
                validate_v3_analysis_config(&v["config"])
                    && (v["execution"]["status"].as_str() == Some("completed"))
                        == !v["factsRef"].is_null()
            }
            "reportRevision" => {
                let v = &data["value"];
                v["templateId"].as_str() == Some("lca.study-report.v1")
                    && v["finalization"]["status"].as_str() == Some("not_finalized")
                    && v["finalization"]["reviewIds"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
            }
            "export" => {
                let v = &data["value"];
                v["status"].as_str() == Some("ready")
                    && v["disclosureDecision"].as_str() == Some("allowed")
                    && v["reviewIds"].as_array().is_some_and(Vec::is_empty)
                    && v["bundleRef"]["type"].as_str() == Some("reportExportBundle")
                    && v["bundleRef"]["mediaType"].as_str() == Some("application/json")
                    && v["bundleRef"]["schemaVersion"].as_str()
                        == Some("lca.study-export-bundle.v1")
            }
            "artifact" => data["bytes"].as_str().is_some_and(is_canonical_base64),
            "resourcePage" => {
                let kind = data["kind"].as_str().unwrap_or("");
                data["items"].as_array().is_some_and(|items| {
                    items.iter().all(|it| {
                        it["type"].as_str() == Some(kind)
                            && parse_response(
                                StudyApiVersion::V3,
                                &serde_json::json!({
                                    "schemaVersion": STUDY_API_V3,
                                    "requestId": obj["requestId"],
                                    "ok": true,
                                    "data": it
                                }),
                            )
                            .is_ok()
                    })
                })
            }
            _ => true,
        },
        StudyApiVersion::V4 => validate_review_response_data(
            StudyApiVersion::V4,
            data,
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2",
            StudyRendererVersion::V1,
        ),
        StudyApiVersion::V5 => validate_review_response_data(
            StudyApiVersion::V5,
            data,
            "lca.study-report-view.v2",
            "lca.study-export-manifest.v3",
            "lca.study-export-bundle.v3",
            StudyRendererVersion::V2,
        ),
        StudyApiVersion::V6 => validate_review_response_data(
            StudyApiVersion::V6,
            data,
            "lca.study-report-view.v3",
            "lca.study-export-manifest.v4",
            "lca.study-export-bundle.v4",
            StudyRendererVersion::V3,
        ),
    };
    if !ok {
        return Err(codec_err(
            "REFERENCE_MISMATCH",
            "Invalid study response semantics.",
        ));
    }
    Ok(input.clone())
}

// --- Response-to-Request selection validation (v2..v6) ---

fn same_time_rfc3339(a: Option<&str>, b: Option<&str>) -> bool {
    match (a.and_then(parse_rfc3339_ms), b.and_then(parse_rfc3339_ms)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn validate_review_selection(version: StudyApiVersion, req: &Value, data: &Value) -> bool {
    let op = req["operation"].as_str().unwrap_or("");
    let dt = data["type"].as_str().unwrap_or("");
    let matches_report = |v: &Value| -> bool {
        v.get("reportRevisionId") == req.get("reportRevisionId")
            && v.get("reportContentHash") == req.get("expectedContentHash")
    };
    match op {
        "capability.read" => dt == "capabilities",
        "resource.actions" => {
            if dt != "actions" || !same_canonical(&data["resource"], &req["resource"]) {
                return false;
            }
            let acts = data["actions"].as_array().unwrap();
            let roles = data["allowedMemberRoles"].as_array().unwrap();
            let core_r = data["corePermissions"]["read"].as_bool().unwrap_or(false);
            let core_w = data["corePermissions"]["write"].as_bool().unwrap_or(false);
            if version == StudyApiVersion::V4 {
                let is_study = data["resource"]["type"].as_str() == Some("study");
                let has_member = acts.iter().any(|a| a.as_str() == Some("member.set"));
                unique_str_array(acts)
                    && (is_study || (!core_r && !core_w))
                    && (if is_study && has_member {
                        !roles.is_empty()
                    } else {
                        roles.is_empty()
                    })
            } else {
                unique_str_array(acts) && !core_r && !core_w && roles.is_empty()
            }
        }
        "member.set" => {
            dt == "member"
                && data["studyId"] == req["target"]["id"]
                && req["target"]["expectedRevision"]
                    .as_i64()
                    .and_then(|n| n.checked_add(1))
                    .is_some_and(|next| data["studyRevision"].as_i64() == Some(next))
                && data["memberId"] == req["memberId"]
                && data["role"] == req["role"]
        }
        "comment.append" => {
            dt == "comment"
                && matches_report(&data["value"])
                && data["value"]["text"] == req["text"]
        }
        "review.record" => {
            let v = &data["value"];
            let st = &data["state"];
            dt == "review"
                && matches_report(v)
                && v["reviewClass"] == req["reviewClass"]
                && v["decision"] == req["decision"]
                && v["comment"] == req["comment"]
                && v["predecessorReviewId"] == req["predecessorReviewId"]
                && v["delegationId"] == req["delegationId"]
                && matches_report(st)
                && st["studyId"] == v["studyId"]
        }
        "review.delegation.issue" => {
            let v = &data["value"];
            dt == "delegation"
                && matches_report(v)
                && v["clientId"] == req["clientId"]
                && v["reviewClass"] == req["reviewClass"]
                && v["decision"] == req["decision"]
                && v["predecessorReviewId"] == req["predecessorReviewId"]
                && same_time_rfc3339(v["expiresAt"].as_str(), req["expiresAt"].as_str())
        }
        "review.delegation.revoke" => {
            let v = &data["value"];
            dt == "delegation"
                && v["delegationId"] == req["delegationId"]
                && !v["revokedAt"].is_null()
        }
        "report.finalize" => {
            let v = &data["value"];
            let st = &data["state"];
            dt == "finalization"
                && v["reportRevisionId"] == req["target"]["id"]
                && v["reportContentHash"] == req["expectedContentHash"]
                && v["expectedReviewStateHash"] == req["expectedReviewStateHash"]
                && v["profileId"] == req["profileId"]
                && same_canonical(&v["acceptedReviewIds"], &req["acceptedReviewIds"])
                && st["reportRevisionId"] == req["target"]["id"]
                && st["reportContentHash"] == req["expectedContentHash"]
                && st["reportRevision"] == req["target"]["expectedRevision"]
                && st["studyId"] == v["studyId"]
        }
        "report.current" => dt == "reportState" && matches_report(&data["value"]),
        "report.view" => {
            let st = &data["state"];
            let view = &data["view"];
            dt == "view"
                && data["share"].is_null()
                && matches_report(st)
                && view["report"]["studyId"] == st["studyId"]
                && view["report"]["reportRevisionId"] == st["reportRevisionId"]
                && view["report"]["contentHash"] == st["reportContentHash"]
        }
        "export.request" => {
            let v = &data["value"];
            let fin_hash_ok = version != StudyApiVersion::V6
                || v["finalization"]["expectedReviewStateHash"] == req["expectedReviewStateHash"];
            dt == "export"
                && matches_report(v)
                && v["finalization"]["finalizationId"] == req["finalizationId"]
                && v["finalization"]["reportContentHash"] == req["expectedContentHash"]
                && fin_hash_ok
        }
        "export.read" => dt == "export" && data["value"]["exportId"] == req["exportId"],
        "export.download" => {
            dt == "exportDownload" && data["export"]["exportId"] == req["exportId"]
        }
        "share.create" => {
            let v = &data["value"];
            dt == "share"
                && matches_report(v)
                && v["exportId"] == req["exportId"]
                && v["recipientId"] == req["recipientId"]
                && v["disclosurePolicyId"] == req["disclosurePolicyId"]
                && same_time_rfc3339(v["expiresAt"].as_str(), req["expiresAt"].as_str())
        }
        "share.read" | "share.revoke" => {
            let v = &data["value"];
            dt == "share"
                && v["shareId"] == req["shareId"]
                && (op != "share.revoke" || !v["revokedAt"].is_null())
        }
        "share.view" => {
            let sh = &data["share"];
            let vw = &data["view"];
            let st = &data["state"];
            dt == "view"
                && sh.is_object()
                && sh["shareId"] == req["shareId"]
                && sh["reportRevisionId"] == vw["report"]["reportRevisionId"]
                && sh["reportContentHash"] == vw["report"]["contentHash"]
                && sh["studyId"] == vw["report"]["studyId"]
                && st["reportRevisionId"] == sh["reportRevisionId"]
                && st["reportContentHash"] == sh["reportContentHash"]
        }
        "share.download" => dt == "download" && data["share"]["shareId"] == req["shareId"],
        "comment.list" | "review.list" | "review.delegation.list" | "share.list" => {
            let kind = if op == "review.delegation.list" {
                "delegation"
            } else {
                op.split('.').next().unwrap()
            };
            let id_key = match kind {
                "comment" => "commentId",
                "review" => "reviewId",
                "delegation" => "delegationId",
                _ => "shareId",
            };
            let items = data["items"].as_array().unwrap();
            let limit = req["limit"].as_u64().unwrap_or(0) as usize;
            let mut seen = BTreeSet::new();
            dt == "history"
                && matches_report(data)
                && data["kind"].as_str() == Some(kind)
                && items.len() <= limit
                && items.iter().all(|it| {
                    it["studyId"] == data["studyId"]
                        && matches_report(it)
                        && it
                            .get(id_key)
                            .and_then(Value::as_str)
                            .is_some_and(|id| seen.insert(id))
                })
        }
        _ => false,
    }
}

pub(crate) fn validate_response_for_request(
    version: StudyApiVersion,
    req: &Value,
    resp: &Value,
) -> Result<(), AppError> {
    if resp["schemaVersion"].as_str() != Some(version.api_schema())
        || resp["requestId"] != req["requestId"]
    {
        return Err(codec_err(
            "REFERENCE_MISMATCH",
            "Response envelope mismatch.",
        ));
    }
    if resp["ok"].as_bool() != Some(true) {
        return Ok(());
    }
    let op = req["operation"].as_str().unwrap_or("");
    let data = &resp["data"];
    let dt = data["type"].as_str().unwrap_or("");
    let valid = match version {
        StudyApiVersion::V2 => validate_v2_selection(op, req, data, dt),
        StudyApiVersion::V3 => match op {
            "capability.read" => dt == "capabilities",
            "analysis.request" => {
                dt == "analysis"
                    && data["value"]["studyId"] == req["studyId"]
                    && data["value"]["profileId"] == req["profileId"]
                    && data["value"]["configHash"] == req["configHash"]
                    && same_canonical(&data["value"]["config"], &req["config"])
            }
            "analysis.read" => dt == "analysis" && data["value"]["analysisId"] == req["analysisId"],
            "task.read" | "task.cancel" => {
                dt == "task"
                    && data["value"]["studyId"] == req["studyId"]
                    && same_canonical(&data["value"]["resource"], &req["resource"])
            }
            "study.resources.list" => {
                dt == "resourcePage"
                    && data["studyId"] == req["studyId"]
                    && data["kind"] == req["kind"]
                    && data["items"].as_array().unwrap().len()
                        <= req["limit"].as_u64().unwrap() as usize
            }
            "report.create" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["studyId"] == req["studyId"]
                    && v["parentReportRevisionId"] == req["parentReportRevisionId"]
                    && v["revision"].as_i64() == Some(1)
                    && v["status"].as_str() == Some("draft")
                    && same_canonical(&v["runIds"], &req["runIds"])
                    && same_canonical(&v["analysisIds"], &req["analysisIds"])
                    && v["templateId"] == req["templateId"]
            }
            "report.save" | "report.freeze" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["reportRevisionId"] == req["target"]["id"]
                    && req["target"]["expectedRevision"]
                        .as_i64()
                        .and_then(|n| n.checked_add(1))
                        .is_some_and(|next| v["revision"].as_i64() == Some(next))
                    && v["status"].as_str()
                        == Some(if op == "report.freeze" {
                            "frozen"
                        } else {
                            "draft"
                        })
                    && (op != "report.freeze" || v["contentHash"] == req["expectedContentHash"])
            }
            "report.read" => {
                dt == "reportRevision"
                    && data["value"]["reportRevisionId"] == req["reportRevisionId"]
            }
            "export.request" => {
                let v = &data["value"];
                dt == "export"
                    && v["reportRevisionId"] == req["reportRevisionId"]
                    && v["reportContentHash"] == req["expectedContentHash"]
                    && v["rendererVersion"] == req["rendererVersion"]
                    && v["viewModelVersion"] == req["viewModelVersion"]
            }
            "export.read" => dt == "export" && data["value"]["exportId"] == req["exportId"],
            "artifact.read" => {
                dt == "artifact"
                    && data["studyId"] == req["studyId"]
                    && same_canonical(&data["artifactRef"], &req["artifactRef"])
            }
            _ => false,
        },
        StudyApiVersion::V4 => validate_review_selection(StudyApiVersion::V4, req, data),
        StudyApiVersion::V5 => match op {
            "capability.read" => dt == "capabilities",
            "analysis.request" => {
                dt == "analysis"
                    && data["value"]["studyId"] == req["studyId"]
                    && data["value"]["profileId"] == req["profileId"]
                    && data["value"]["configHash"] == req["configHash"]
                    && same_canonical(&data["value"]["config"], &req["config"])
            }
            "analysis.parameters.read" => {
                dt == "parameterCatalog"
                    && data["studyId"] == req["studyId"]
                    && data["baselineRunId"] == req["baselineRunId"]
            }
            "analysis.read" => dt == "analysis" && data["value"]["analysisId"] == req["analysisId"],
            "task.read" | "task.cancel" => {
                dt == "task"
                    && data["value"]["studyId"] == req["studyId"]
                    && same_canonical(&data["value"]["resource"], &req["resource"])
            }
            "study.resources.list" => {
                dt == "resourcePage"
                    && data["studyId"] == req["studyId"]
                    && data["kind"] == req["kind"]
                    && data["items"].as_array().unwrap().len()
                        <= req["limit"].as_u64().unwrap() as usize
            }
            "report.create" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["studyId"] == req["studyId"]
                    && v["parentReportRevisionId"] == req["parentReportRevisionId"]
                    && v["revision"].as_i64() == Some(1)
                    && v["status"].as_str() == Some("draft")
                    && same_canonical(&v["runIds"], &req["runIds"])
                    && same_canonical(&v["analysisIds"], &req["analysisIds"])
                    && v["templateId"] == req["templateId"]
            }
            "report.save" | "report.freeze" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["reportRevisionId"] == req["target"]["id"]
                    && req["target"]["expectedRevision"]
                        .as_i64()
                        .and_then(|n| n.checked_add(1))
                        .is_some_and(|next| v["revision"].as_i64() == Some(next))
                    && v["status"].as_str()
                        == Some(if op == "report.freeze" {
                            "frozen"
                        } else {
                            "draft"
                        })
                    && (op != "report.freeze" || v["contentHash"] == req["expectedContentHash"])
            }
            "report.read" => {
                dt == "reportRevision"
                    && data["value"]["reportRevisionId"] == req["reportRevisionId"]
            }
            "artifact.read" => {
                dt == "artifact"
                    && data["studyId"] == req["studyId"]
                    && same_canonical(&data["artifactRef"], &req["artifactRef"])
            }
            _ => validate_review_selection(StudyApiVersion::V5, req, data),
        },
        StudyApiVersion::V6 => match op {
            "capability.read" => dt == "capabilities",
            "method.assessment.request" => {
                let v = &data["value"];
                dt == "methodAssessment"
                    && v["studyId"] == req["studyId"]
                    && v["profileId"] == req["profileId"]
                    && v["configHash"] == req["configHash"]
                    && same_canonical(&v["config"], &req["config"])
            }
            "method.assessment.read" => {
                dt == "methodAssessment" && data["value"]["assessmentId"] == req["assessmentId"]
            }
            "method.evidence.create" => {
                let v = &data["value"];
                dt == "methodEvidence"
                    && v["studyId"] == req["studyId"]
                    && v["requirementId"] == req["content"]["requirementId"]
                    && v["declaredKind"] == req["content"]["declaredKind"]
            }
            "method.evidence.read" => {
                dt == "methodEvidence" && data["value"]["evidenceId"] == req["evidenceId"]
            }
            "task.read" | "task.cancel" => {
                dt == "task"
                    && data["value"]["studyId"] == req["studyId"]
                    && same_canonical(&data["value"]["resource"], &req["resource"])
            }
            "study.resources.list" => {
                dt == "resourcePage"
                    && data["studyId"] == req["studyId"]
                    && data["kind"] == req["kind"]
                    && data["items"].as_array().unwrap().len()
                        <= req["limit"].as_u64().unwrap() as usize
            }
            "artifact.read" => {
                dt == "artifact"
                    && data["studyId"] == req["studyId"]
                    && same_canonical(&data["artifactRef"], &req["artifactRef"])
                    && data["bytes"].as_str().is_some_and(|s| {
                        base64_decoded_length(s) as u64
                            == req["artifactRef"]["byteSize"].as_u64().unwrap_or(u64::MAX)
                    })
            }
            "report.create" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["studyId"] == req["studyId"]
                    && v["parentReportRevisionId"] == req["parentReportRevisionId"]
                    && v["revision"].as_i64() == Some(1)
                    && v["status"].as_str() == Some("draft")
                    && same_canonical(&v["runIds"], &req["runIds"])
                    && same_canonical(&v["methodAssessmentIds"], &req["methodAssessmentIds"])
                    && v["templateId"] == req["templateId"]
            }
            "report.save" | "report.freeze" => {
                let v = &data["value"];
                dt == "reportRevision"
                    && v["reportRevisionId"] == req["target"]["id"]
                    && req["target"]["expectedRevision"]
                        .as_i64()
                        .and_then(|n| n.checked_add(1))
                        .is_some_and(|next| {
                            next <= MAX_SAFE_INT && v["revision"].as_i64() == Some(next)
                        })
                    && v["status"].as_str()
                        == Some(if op == "report.freeze" {
                            "frozen"
                        } else {
                            "draft"
                        })
                    && (op != "report.freeze" || v["contentHash"] == req["expectedContentHash"])
            }
            "report.read" => {
                dt == "reportRevision"
                    && data["value"]["reportRevisionId"] == req["reportRevisionId"]
            }
            _ => {
                let base = validate_review_selection(StudyApiVersion::V6, req, data);
                if !base {
                    false
                } else if dt == "exportDownload" {
                    data["bytes"].as_str().is_some_and(|s| {
                        base64_decoded_length(s) as u64
                            == data["export"]["bundleRef"]["byteSize"]
                                .as_u64()
                                .unwrap_or(u64::MAX)
                    })
                } else if dt == "download" {
                    data["bytes"].as_str().is_some_and(|s| {
                        base64_decoded_length(s) as u64
                            == data["share"]["bundleRef"]["byteSize"]
                                .as_u64()
                                .unwrap_or(u64::MAX)
                    })
                } else {
                    true
                }
            }
        },
    };
    if !valid {
        return Err(codec_err(
            "REFERENCE_MISMATCH",
            "Response does not match request selection.",
        ));
    }
    Ok(())
}

fn validate_v2_selection(op: &str, req: &Value, data: &Value, dt: &str) -> bool {
    match op {
        "task.read" | "task.cancel" => {
            dt == "task"
                && data["value"]["studyId"] == req["studyId"]
                && same_canonical(&data["value"]["resource"], &req["resource"])
        }
        "model.source.resolve" | "model.source.read" => {
            dt == "modelSourceAcquisition"
                && if op == "model.source.read" {
                    req["acquisitionId"] == data["value"]["acquisitionId"]
                } else {
                    req["studyId"] == data["value"]["studyId"]
                        && same_canonical(&req["originRef"], &data["value"]["originRef"])
                }
        }
        "artifact.read" => {
            dt == "artifact"
                && data["studyId"] == req["studyId"]
                && same_canonical(&data["artifactRef"], &req["artifactRef"])
        }
        "capability.read" => dt == "capabilities",
        "study.resources.list" => {
            dt == "resourcePage"
                && data["studyId"] == req["studyId"]
                && data["kind"] == req["kind"]
                && data["items"].as_array().unwrap().len()
                    <= req["limit"].as_u64().unwrap() as usize
        }
        "member.set" => dt == "study" && data["value"]["studyId"] == req["target"]["id"],
        _ => {
            let expected_type = if op == "study.list" {
                "studyPage"
            } else if op.starts_with("model.") {
                "modelPreparation"
            } else if op.starts_with("revision.") {
                "studyRevision"
            } else if op.starts_with("scenario.") {
                "scenarioRevision"
            } else if op.starts_with("report.") {
                "reportRevision"
            } else {
                op.split('.').next().unwrap_or("")
            };
            if dt != expected_type {
                return false;
            }
            if op == "study.list" {
                return data["items"].as_array().unwrap().len()
                    <= req["limit"].as_u64().unwrap() as usize;
            }
            let v = &data["value"];
            if op == "study.archive"
                && (v["status"].as_str() != Some("archived")
                    || req["target"]["expectedRevision"]
                        .as_i64()
                        .and_then(|n| n.checked_add(1))
                        .is_none_or(|next| {
                            next > MAX_SAFE_INT || v["revision"].as_i64() != Some(next)
                        }))
            {
                return false;
            }
            if matches!(op, "revision.create" | "revision.save")
                && (!same_canonical(&v["definition"], &req["definition"])
                    || v["modelPreparationId"] != req["modelPreparationId"]
                    || !same_canonical(&v["modelRef"], &req["modelRef"])
                    || v["status"].as_str() != Some("draft")
                    || v["validation"].as_str() != Some("not_checked"))
            {
                return false;
            }
            if op == "revision.freeze"
                && (v["status"].as_str() != Some("frozen")
                    || v["validation"].as_str() != Some("passed")
                    || v["contentHash"] != req["expectedContentHash"])
            {
                return false;
            }
            if matches!(op, "scenario.create" | "scenario.save")
                && (!same_canonical(&v["overrides"], &req["overrides"])
                    || v["status"].as_str() != Some("draft")
                    || !v["modelPreparationId"].is_null()
                    || !v["effectiveModelRef"].is_null())
            {
                return false;
            }
            if op == "scenario.create"
                && (v["studyRevisionId"] != req["studyRevisionId"]
                    || v["parentScenarioRevisionId"] != req["parentScenarioRevisionId"])
            {
                return false;
            }
            if op == "scenario.freeze"
                && (v["status"].as_str() != Some("frozen")
                    || v["contentHash"] != req["expectedContentHash"]
                    || v["modelPreparationId"] != req["modelPreparationId"]
                    || v["effectiveModelRef"].is_null())
            {
                return false;
            }
            if op == "study.select_revision" && v["currentRevisionId"] != req["revisionId"] {
                return false;
            }
            if op == "model.prepare" {
                if !same_canonical(&req["source"], &v["source"])
                    || req["profileId"] != v["profileId"]
                    || !same_canonical(&req["calculationContractRef"], &v["calculationContractRef"])
                {
                    return false;
                }
                if req.get("methodRefs").is_some()
                    && !same_canonical(&v["methodRefs"], &req["methodRefs"])
                {
                    return false;
                }
            }
            if op == "run.submit"
                && (req["studyRevisionId"] != v["studyRevisionId"]
                    || req["scenarioRevisionId"] != v["scenarioRevisionId"]
                    || req["expectedInputHash"] != v["inputHash"]
                    || req["profileId"] != v["profileId"]
                    || !same_canonical(
                        &req["calculationContractRef"],
                        &v["calculationContractRef"],
                    ))
            {
                return false;
            }
            if op.ends_with(".read") {
                for key in [
                    "studyId",
                    "revisionId",
                    "scenarioRevisionId",
                    "preparationId",
                    "runId",
                    "analysisId",
                    "reportRevisionId",
                    "exportId",
                    "shareId",
                ] {
                    if let Some(rv) = req.get(key)
                        && v.get(key) != Some(rv)
                    {
                        return false;
                    }
                }
            }
            if let Some(sid) = req.get("studyId")
                && v.get("studyId") != Some(sid)
            {
                return false;
            }
            if let Some(target) = req.get("target") {
                let key = match target["type"].as_str() {
                    Some("study") => "studyId",
                    Some("studyRevision") => "revisionId",
                    Some("scenarioRevision") => "scenarioRevisionId",
                    _ => "reportRevisionId",
                };
                if v.get(key) != target.get("id") {
                    return false;
                }
            }
            true
        }
    }
}

pub(crate) fn validate_v6_response_content_for_request(
    req: &Value,
    resp: &Value,
) -> Result<(), AppError> {
    validate_response_for_request(StudyApiVersion::V6, req, resp)?;
    let op = req["operation"].as_str().unwrap_or("");
    if op == "method.assessment.request"
        && method_config_hash(&req["config"])? != req["configHash"].as_str().unwrap_or("")
    {
        return Err(codec_err(
            "REFERENCE_MISMATCH",
            "Method config hash mismatch.",
        ));
    }
    if resp["ok"].as_bool() != Some(true) {
        return Ok(());
    }
    if op == "method.evidence.create" {
        let data = &resp["data"];
        let expected_hash = method_evidence_hash(&req["content"])?;
        let expected_len = canonical_bytes(&req["content"]).unwrap().len() as u64;
        if data["type"].as_str() != Some("methodEvidence")
            || data["value"]["artifactRef"]["contentHash"].as_str() != Some(expected_hash.as_str())
            || data["value"]["artifactRef"]["byteSize"].as_u64() != Some(expected_len)
        {
            return Err(codec_err("REFERENCE_MISMATCH", "Evidence bytes mismatch."));
        }
    }
    Ok(())
}

// --- Export bundle, receipt, Ed25519 signature verification & view bindings ---

fn validate_export_receipt(input: &Value) -> Result<(), AppError> {
    let fail = || {
        codec_err(
            "STUDY_EXPORT_VERIFICATION_FAILED",
            "Invalid export receipt.",
        )
    };
    let obj = input.as_object().ok_or_else(fail)?;
    if obj.len() != 5 {
        return Err(fail());
    }
    let sig = obj
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    let sig_ok = sig.len() == 86
        && sig.as_bytes()[..85]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        && matches!(sig.as_bytes()[85], b'A' | b'Q' | b'g' | b'w');
    if obj.get("schemaVersion").and_then(Value::as_str) != Some(EXPORT_RECEIPT_SCHEMA)
        || !obj
            .get("manifestHash")
            .and_then(Value::as_str)
            .is_some_and(is_hex64)
        || !obj
            .get("keyId")
            .and_then(Value::as_str)
            .is_some_and(is_study_id)
        || obj.get("algorithm").and_then(Value::as_str) != Some("Ed25519")
        || !sig_ok
    {
        return Err(fail());
    }
    Ok(())
}

pub(crate) fn canonical_receipt_bytes(input: &Value) -> Result<Vec<u8>, AppError> {
    validate_export_receipt(input)?;
    canonical_bytes(input)
}

pub(crate) fn parse_export_bundle(
    api_version: StudyApiVersion,
    bytes: &[u8],
) -> Result<ParsedExportBundle, AppError> {
    let fail = || codec_err("STUDY_EXPORT_VERIFICATION_FAILED", "Invalid export bundle.");
    let input = parse_canonical_bytes(bytes).map_err(|_| fail())?;
    let obj = input.as_object().ok_or_else(fail)?;
    if obj.len() != 4 {
        return Err(fail());
    }
    let sv = obj
        .get("schemaVersion")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    let allowed: &[&str] = match api_version {
        StudyApiVersion::V3 => &["lca.study-export-bundle.v1"],
        StudyApiVersion::V4 => &["lca.study-export-bundle.v1", "lca.study-export-bundle.v2"],
        StudyApiVersion::V5 => &[
            "lca.study-export-bundle.v1",
            "lca.study-export-bundle.v2",
            "lca.study-export-bundle.v3",
        ],
        StudyApiVersion::V6 => &[
            "lca.study-export-bundle.v1",
            "lca.study-export-bundle.v2",
            "lca.study-export-bundle.v3",
            "lca.study-export-bundle.v4",
        ],
        StudyApiVersion::V2 => return Err(fail()),
    };
    if !allowed.contains(&sv) {
        return Err(fail());
    }
    let manifest_b64 = obj
        .get("manifestBase64")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    if manifest_b64.len() > 262_144 {
        return Err(fail());
    }
    let manifest_bytes = decode_canonical_base64(manifest_b64).map_err(|_| fail())?;
    let receipt = obj.get("receipt").ok_or_else(fail)?.clone();
    validate_export_receipt(&receipt)?;
    let files_arr = obj
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(fail)?;
    if files_arr.len() != 2 {
        return Err(fail());
    }
    let mut files = Vec::with_capacity(2);
    for f in files_arr {
        let fo = f.as_object().ok_or_else(fail)?;
        if fo.len() != 3 {
            return Err(fail());
        }
        let path = fo.get("path").and_then(Value::as_str).ok_or_else(fail)?;
        if !matches!(path, "report.html" | "projection.json")
            || fo.get("encoding").and_then(Value::as_str) != Some("base64")
        {
            return Err(fail());
        }
        let b64 = fo.get("bytes").and_then(Value::as_str).ok_or_else(fail)?;
        let raw = decode_canonical_base64(b64).map_err(|_| fail())?;
        files.push(ExportFile {
            path: path.to_string(),
            bytes: raw,
        });
    }
    Ok(ParsedExportBundle {
        manifest_bytes,
        receipt,
        files,
    })
}

fn validate_export_trust_anchor(input: &Value) -> Result<(), AppError> {
    let fail = || {
        codec_err(
            "STUDY_EXPORT_VERIFICATION_FAILED",
            "Invalid export trust anchor.",
        )
    };
    let obj = input.as_object().ok_or_else(fail)?;
    if obj.len() != 6 {
        return Err(fail());
    }
    let spki = obj
        .get("publicKeySpki")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    let vf = obj
        .get("validFrom")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .ok_or_else(fail)?;
    let vu = obj
        .get("validUntil")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .ok_or_else(fail)?;
    let hashes = obj
        .get("rendererArtifactHashes")
        .and_then(Value::as_array)
        .ok_or_else(fail)?;
    if !obj
        .get("keyId")
        .and_then(Value::as_str)
        .is_some_and(is_study_id)
        || !obj
            .get("issuerId")
            .and_then(Value::as_str)
            .is_some_and(is_study_id)
        || spki.is_empty()
        || spki.len() > 128
        || vf >= vu
        || hashes.is_empty()
        || hashes.len() > 32
        || !hashes.iter().all(|h| h.as_str().is_some_and(is_hex64))
    {
        return Err(fail());
    }
    Ok(())
}

fn validate_export_manifest(manifest: &Value, expected_schema: &str) -> Result<(), AppError> {
    let fail = || {
        codec_err(
            "STUDY_EXPORT_VERIFICATION_FAILED",
            "Invalid export manifest.",
        )
    };
    let obj = manifest.as_object().ok_or_else(fail)?;
    let is_v1 = expected_schema == "lca.study-export-manifest.v1";
    let expected_keys = if is_v1 { 16 } else { 17 };
    if obj.len() != expected_keys
        || obj.get("schemaVersion").and_then(Value::as_str) != Some(expected_schema)
    {
        return Err(fail());
    }
    let (exp_rver, exp_vmver) = match expected_schema {
        "lca.study-export-manifest.v1" | "lca.study-export-manifest.v2" => {
            ("1.0.0", "lca.study-report-view.v1")
        }
        "lca.study-export-manifest.v3" => ("2.0.0", "lca.study-report-view.v2"),
        _ => ("3.0.0", "lca.study-report-view.v3"),
    };
    let check_id = |k: &str| obj.get(k).and_then(Value::as_str).is_some_and(is_study_id);
    let check_hash = |k: &str| obj.get(k).and_then(Value::as_str).is_some_and(is_hex64);
    let client_ok = match obj.get("clientId") {
        Some(Value::Null) => true,
        Some(Value::String(s)) => is_study_id(s),
        _ => false,
    };
    let grant_ok = obj
        .get("grantEpoch")
        .and_then(Value::as_i64)
        .is_some_and(|n| (1..=MAX_SAFE_INT).contains(&n));
    let gen_ms = obj
        .get("generatedAt")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .ok_or_else(fail)?;
    let val_snap = obj
        .get("validitySnapshot")
        .and_then(Value::as_object)
        .ok_or_else(fail)?;
    let val_ok = val_snap.len() == 3
        && matches!(
            val_snap.get("status").and_then(Value::as_str),
            Some("current" | "superseded" | "withdrawn" | "unknown")
        )
        && val_snap
            .get("checkedAt")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .is_some()
        && val_snap
            .get("reasonCodes")
            .and_then(Value::as_array)
            .is_some_and(|a| {
                a.len() <= 32 && a.iter().all(|c| c.as_str().is_some_and(is_study_id))
            });
    let rev_ids = obj
        .get("reviewIds")
        .and_then(Value::as_array)
        .ok_or_else(fail)?;
    let rev_ok = if is_v1 {
        rev_ids.is_empty()
    } else {
        rev_ids.len() <= 64 && rev_ids.iter().all(|r| r.as_str().is_some_and(is_study_id))
    };
    let renderer = obj
        .get("renderer")
        .and_then(Value::as_object)
        .ok_or_else(fail)?;
    let rend_ok = renderer.len() == 3
        && renderer.get("version").and_then(Value::as_str) == Some(exp_rver)
        && renderer.get("viewModelVersion").and_then(Value::as_str) == Some(exp_vmver)
        && renderer
            .get("artifactHash")
            .and_then(Value::as_str)
            .is_some_and(is_hex64);
    let files = obj
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(fail)?;
    if files.len() != 2 {
        return Err(fail());
    }
    let mut total_size = 0u64;
    for (idx, (exp_path, exp_media)) in [
        ("report.html", "text/html"),
        ("projection.json", "application/json"),
    ]
    .iter()
    .enumerate()
    {
        let f = files[idx].as_object().ok_or_else(fail)?;
        let bs = f.get("byteSize").and_then(Value::as_u64).ok_or_else(fail)?;
        if f.len() != 4
            || f.get("path").and_then(Value::as_str) != Some(*exp_path)
            || f.get("mediaType").and_then(Value::as_str) != Some(*exp_media)
            || !f
                .get("sha256")
                .and_then(Value::as_str)
                .is_some_and(is_hex64)
            || !(1..=4 * 1024 * 1024).contains(&bs)
        {
            return Err(fail());
        }
        total_size += bs;
    }
    if total_size > 4 * 1024 * 1024 {
        return Err(fail());
    }
    if !check_id("issuerId")
        || !check_id("exportId")
        || !check_id("studyId")
        || !check_id("reportRevisionId")
        || !check_hash("reportContentHash")
        || !check_id("actorId")
        || !client_ok
        || !grant_ok
        || obj.get("policyId").and_then(Value::as_str) != Some("lca.study-report-disclosure.v1")
        || !check_hash("disclosureContextHash")
        || !val_ok
        || !rev_ok
        || !rend_ok
    {
        return Err(fail());
    }
    if !is_v1 {
        let fin = obj.get("finalization").ok_or_else(fail)?;
        let fo = fin.as_object().ok_or_else(fail)?;
        let fin_ms = fo
            .get("finalizedAt")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .ok_or_else(fail)?;
        let acc = fo
            .get("acceptedReviewIds")
            .and_then(Value::as_array)
            .ok_or_else(fail)?;
        let prof = fo
            .get("profileId")
            .and_then(Value::as_str)
            .ok_or_else(fail)?;
        let prof_ok = matches!(
            prof,
            "lca.study-report-unreviewed.v1" | "lca.study-report-internal-review.v1"
        ) && (prof == "lca.study-report-unreviewed.v1") == acc.is_empty();
        if fo.len() != 9
            || !fo
                .get("finalizationId")
                .and_then(Value::as_str)
                .is_some_and(is_study_id)
            || !fo
                .get("actorId")
                .and_then(Value::as_str)
                .is_some_and(|s| is_uuid_lower_or_any(s) && s == s.to_ascii_lowercase())
            || !fo
                .get("expectedReviewStateHash")
                .and_then(Value::as_str)
                .is_some_and(is_hex64)
            || !unique_str_array(acc)
            || !prof_ok
            || fo.get("studyId") != obj.get("studyId")
            || fo.get("reportRevisionId") != obj.get("reportRevisionId")
            || fo.get("reportContentHash") != obj.get("reportContentHash")
            || acc != rev_ids
            || fin_ms > gen_ms
        {
            return Err(fail());
        }
    }
    Ok(())
}

pub(crate) fn validate_export_view_bindings(
    view: &Value,
    manifest: &Value,
) -> Result<(), AppError> {
    let fail = || {
        codec_err(
            "STUDY_EXPORT_RENDERER_MISMATCH",
            "Export view binding mismatch.",
        )
    };
    let sv = manifest["schemaVersion"].as_str().ok_or_else(fail)?;
    let rver = match sv {
        "lca.study-export-manifest.v1" | "lca.study-export-manifest.v2" => StudyRendererVersion::V1,
        "lca.study-export-manifest.v3" => StudyRendererVersion::V2,
        "lca.study-export-manifest.v4" => StudyRendererVersion::V3,
        _ => return Err(fail()),
    };
    validate_report_view(rver, view).map_err(|_| fail())?;
    let rev_ids = manifest["reviewIds"].as_array().ok_or_else(fail)?;
    let common_ok = view["schemaVersion"] == manifest["renderer"]["viewModelVersion"]
        && view["rendererVersion"] == manifest["renderer"]["version"]
        && view["report"]["studyId"] == manifest["studyId"]
        && view["report"]["reportRevisionId"] == manifest["reportRevisionId"]
        && view["report"]["contentHash"] == manifest["reportContentHash"]
        && view["report"]["generatedAt"] == manifest["generatedAt"]
        && view["snapshot"]["validity"] == manifest["validitySnapshot"]["status"]
        && view["snapshot"]["checkedAt"] == manifest["validitySnapshot"]["checkedAt"];
    let state_ok = if sv == "lca.study-export-manifest.v1" {
        view["snapshot"]["review"].as_str() == Some("unreviewed")
            && view["snapshot"]["reviewIds"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && view["snapshot"]["finalization"].as_str() == Some("not_finalized")
            && rev_ids.is_empty()
    } else {
        let expected_rev = if rev_ids.is_empty() {
            "unreviewed"
        } else {
            "reviewed"
        };
        view["snapshot"]["finalization"].as_str() == Some("finalized")
            && view["snapshot"]["review"].as_str() == Some(expected_rev)
            && view["snapshot"]["reviewIds"].as_array() == Some(rev_ids)
    };
    if !common_ok || !state_ok {
        return Err(fail());
    }
    Ok(())
}

pub(crate) fn verify_versioned_export(
    api_version: StudyApiVersion,
    manifest_bytes: &[u8],
    receipt: &Value,
    files: &[ExportFile],
    anchors: &[Value],
    expected: &ExportExpected,
) -> Result<Value, AppError> {
    let fail = || {
        codec_err(
            "STUDY_EXPORT_VERIFICATION_FAILED",
            "Export verification failed.",
        )
    };
    let manifest = parse_canonical_bytes(manifest_bytes).map_err(|_| fail())?;
    let sv = manifest
        .get("schemaVersion")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    let allowed: &[&str] = match api_version {
        StudyApiVersion::V3 => &["lca.study-export-manifest.v1"],
        StudyApiVersion::V4 => &[
            "lca.study-export-manifest.v1",
            "lca.study-export-manifest.v2",
        ],
        StudyApiVersion::V5 => &[
            "lca.study-export-manifest.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-manifest.v3",
        ],
        StudyApiVersion::V6 => &[
            "lca.study-export-manifest.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-manifest.v3",
            "lca.study-export-manifest.v4",
        ],
        StudyApiVersion::V2 => return Err(fail()),
    };
    if !allowed.contains(&sv) {
        return Err(fail());
    }
    validate_export_manifest(&manifest, sv)?;
    validate_export_receipt(receipt)?;
    if anchors.len() > 32 {
        return Err(fail());
    }
    let mut matching_anchors = Vec::new();
    for a in anchors {
        validate_export_trust_anchor(a)?;
        if a["keyId"] == receipt["keyId"] && a["issuerId"] == manifest["issuerId"] {
            matching_anchors.push(a);
        }
    }
    if matching_anchors.len() != 1
        || manifest["issuerId"].as_str() != Some(expected.issuer_id.as_str())
        || manifest["exportId"].as_str() != Some(expected.export_id.as_str())
        || manifest["studyId"].as_str() != Some(expected.study_id.as_str())
        || manifest["reportRevisionId"].as_str() != Some(expected.report_revision_id.as_str())
        || manifest["reportContentHash"].as_str() != Some(expected.report_content_hash.as_str())
    {
        return Err(fail());
    }
    let anchor = matching_anchors[0];
    let gen_ms = parse_rfc3339_ms(manifest["generatedAt"].as_str().unwrap()).unwrap();
    let vf_ms = parse_rfc3339_ms(anchor["validFrom"].as_str().unwrap()).unwrap();
    let vu_ms = parse_rfc3339_ms(anchor["validUntil"].as_str().unwrap()).unwrap();
    let art_hash = manifest["renderer"]["artifactHash"].as_str().unwrap();
    let allowed_renderers = anchor["rendererArtifactHashes"].as_array().unwrap();
    if gen_ms < vf_ms
        || gen_ms >= vu_ms
        || !allowed_renderers
            .iter()
            .any(|h| h.as_str() == Some(art_hash))
    {
        return Err(fail());
    }
    let signed = domain_bytes(EXPORT_SIGNATURE_DOMAIN, &manifest).unwrap();
    if sha256_hex(&signed) != receipt["manifestHash"].as_str().unwrap() {
        return Err(fail());
    }
    let spki =
        decode_base64_url(anchor["publicKeySpki"].as_str().unwrap(), 44).map_err(|_| fail())?;
    if spki[..12] != ED25519_SPKI_PREFIX {
        return Err(fail());
    }
    let sig = decode_base64_url(receipt["signature"].as_str().unwrap(), 64).unwrap();
    UnparsedPublicKey::new(&ED25519, &spki[12..44])
        .verify(&signed, &sig)
        .map_err(|_| fail())?;

    let descriptors = manifest["files"].as_array().unwrap();
    let unique_paths: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    if files.len() != descriptors.len() || unique_paths.len() != files.len() {
        return Err(fail());
    }
    for desc in descriptors {
        let p = desc["path"].as_str().unwrap();
        let file = files.iter().find(|f| f.path == p).ok_or_else(fail)?;
        if file.bytes.len() as u64 != desc["byteSize"].as_u64().unwrap()
            || sha256_hex(&file.bytes) != desc["sha256"].as_str().unwrap()
        {
            return Err(fail());
        }
    }
    if sv != "lca.study-export-manifest.v1" {
        let proj = files.iter().find(|f| f.path == "projection.json").unwrap();
        let proj_val = parse_canonical_bytes(&proj.bytes).map_err(|_| fail())?;
        validate_export_view_bindings(&proj_val, &manifest).map_err(|_| fail())?;
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    const V3_FIXTURE_RAW: &str =
        include_str!("../assets/study-renderer/v3/package/methodProtocol.fixture.json");
    const U1: &str = "11111111-1111-4111-8111-111111111111";
    const U2: &str = "22222222-2222-4222-8222-222222222222";
    const T0: &str = "2026-11-03T00:00:00Z";
    const T1: &str = "2026-11-03T00:10:00Z";

    fn h(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    fn ref_obj(ty: &str, sv: &str, sz: u64) -> Value {
        json!({
            "type": ty,
            "id": "art-1",
            "schemaVersion": sv,
            "mediaType": "application/json",
            "contentHash": h('a'),
            "digestScope": "artifact_bytes_sha256",
            "byteSize": sz,
        })
    }

    fn calc_ref() -> Value {
        json!({
            "kind": "calculation_contract",
            "schema": "lca.calculation-contract.v1",
            "sha256": h('c'),
        })
    }

    fn sample_v1_view(finalized: bool, reviewed: bool) -> Value {
        json!({
            "schemaVersion": "lca.study-report-view.v1",
            "rendererVersion": "1.0.0",
            "report": {
                "studyId": U1,
                "reportRevisionId": U2,
                "contentHash": h('a'),
                "title": "Report",
                "generatedAt": T0
            },
            "definition": {
                "goal": "Goal",
                "functionalUnit": { "amount": "1", "unit": "kg", "referenceFlowId": "f1" },
                "boundary": "Gate",
                "methodRefs": [{ "id": "m1", "version": "01.00.000", "name": "M", "unit": "kg" }]
            },
            "runs": [{
                "runId": U1,
                "scenarioRevisionId": U2,
                "label": "Base",
                "inputHash": h('b'),
                "profileId": "lca.study-explicit-v1",
                "calculationContractRef": calc_ref()
            }],
            "facts": [{
                "factId": "f1",
                "label": "L",
                "runIds": [U1],
                "methodRef": { "id": "m1", "version": "01.00.000" },
                "canonicalValue": "1",
                "unit": "kg",
                "coverage": "complete",
                "provenance": { "type": "runResult", "id": "rr1", "contentHash": h('d') }
            }],
            "sections": [],
            "tables": [],
            "charts": [],
            "citations": [],
            "assumptions": [],
            "cutoffs": [],
            "limitations": ["Lim"],
            "snapshot": {
                "validity": "current",
                "checkedAt": T0,
                "review": if reviewed { "reviewed" } else { "unreviewed" },
                "reviewIds": if reviewed { json!(["rev-1"]) } else { json!([]) },
                "finalization": if finalized { "finalized" } else { "not_finalized" }
            }
        })
    }

    #[test]
    fn study_contract_primitives_schema_and_hashes_cover_all_branches() {
        // StudyApiVersion helpers
        for (v, s, sc) in [
            (StudyApiVersion::V2, "v2", STUDY_API_V2),
            (StudyApiVersion::V3, "v3", STUDY_API_V3),
            (StudyApiVersion::V4, "v4", STUDY_API_V4),
            (StudyApiVersion::V5, "v5", STUDY_API_V5),
            (StudyApiVersion::V6, "v6", STUDY_API_V6),
        ] {
            assert_eq!(v.as_str(), s);
            assert_eq!(v.api_schema(), sc);
            assert_eq!(StudyApiVersion::from_schema(Some(sc)), Some(v));
        }
        assert_eq!(StudyApiVersion::from_schema(Some("bad")), None);
        assert_eq!(StudyApiVersion::from_schema(None), None);

        // Base64 & Base64Url
        for raw in [b"".as_slice(), b"a", b"ab", b"abc", &[0xfb, 0xff, 0xfe]] {
            let std_s = base64_std_encode(raw);
            assert!(is_canonical_base64(&std_s));
            assert_eq!(decode_canonical_base64(&std_s).unwrap(), raw);
            assert_eq!(base64_decoded_length(&std_s), raw.len());
            if !raw.is_empty() {
                let url_s = base64_url_encode(raw);
                assert_eq!(decode_base64_url(&url_s, raw.len()).unwrap(), raw);
            }
        }
        assert!(!is_canonical_base64("abc"));
        assert!(!is_canonical_base64("===="));
        assert!(!is_canonical_base64("ab!c"));
        assert!(!is_canonical_base64("AB=="));
        assert!(!is_canonical_base64("AAB="));
        assert!(decode_canonical_base64("bad").is_err());
        assert!(decode_base64_url("", 1).is_err());
        assert!(decode_base64_url("!", 1).is_err());
        assert!(decode_base64_url("a", 2).is_err());
        assert!(decode_base64_url("AB", 1).is_err());
        assert!(decode_base64_url("YQ", 2).is_err());

        // RFC 3339 timestamps (Z, +HH:MM, -HH:MM, fractional, leap years, errors)
        assert!(parse_rfc3339_ms("2024-02-29T23:59:59.123456Z").is_some());
        assert!(parse_rfc3339_ms("2000-02-29T00:00:00+02:30").is_some());
        assert!(parse_rfc3339_ms("2025-04-30T00:00:00-05:00").is_some());
        assert!(parse_rfc3339_ms("2025-02-28T00:00:00Z").is_some());
        assert!(parse_rfc3339_ms("short").is_none());
        assert!(parse_rfc3339_ms("2025/01/01T00:00:00Z").is_none());
        assert!(parse_rfc3339_ms("202a-01-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_ms("2025-13-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_ms("2025-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_ms("2025-01-01T00:00:00.Z").is_none());
        assert!(parse_rfc3339_ms("2025-01-01T00:00:00.1234567890Z").is_none());
        assert!(parse_rfc3339_ms("2025-01-01T00:00:00+25:00").is_none());
        assert!(parse_rfc3339_ms("2025-01-01T00:00:00+aa:00").is_none());
        assert!(parse_rfc3339_ms("2025-01-01T00:00:00X").is_none());

        // Decimals, plain report text, hex64, uuid
        assert!(is_canonical_decimal("0"));
        assert!(is_canonical_decimal("-12.34e-5"));
        assert!(!is_canonical_decimal(""));
        assert!(!is_canonical_decimal("abc"));
        assert!(!is_canonical_decimal("1e325"));
        assert!(!is_canonical_decimal("-0"));
        assert!(!is_canonical_decimal("0e1"));
        assert!(is_finite_canonical_number("1e320").is_none());
        assert!(is_finite_canonical_number("1.5").is_some());
        assert!(is_finite_canonical_number("bad").is_none());
        assert!(is_plain_report_text("Plain text"));
        assert!(!is_plain_report_text("<script>"));
        assert!(!is_plain_report_text("https://a"));
        assert!(is_hex64(&h('a')));
        assert!(!is_hex64("short"));
        assert!(is_uuid_lower_or_any(U1));
        assert!(!is_uuid_lower_or_any("short"));
        assert!(!is_uuid_lower_or_any(
            "11111111x1111-4111-8111-111111111111"
        ));
        assert!(!is_uuid_lower_or_any(
            "11111111-1111-4111-8111-11111111111z"
        ));

        // Canonical JSON & bytes
        let c = canonical_json(&json!({"b": true, "a": [null, false, 1, -2, "s"]})).unwrap();
        assert_eq!(c, r#"{"a":[null,false,1,-2,"s"],"b":true}"#);
        assert!(parse_canonical_bytes(c.as_bytes()).is_ok());
        assert!(parse_canonical_bytes(&vec![b' '; 4 * 1024 * 1024 + 1]).is_err());
        assert!(parse_canonical_bytes(&[0xff]).is_err());
        assert!(parse_canonical_bytes(b"{").is_err());
        assert!(parse_canonical_bytes(b"{\"b\":1,\"a\":2}").is_err());
        assert!(canonical_json(&json!(1.5)).is_err());
        assert!(canonical_json(&json!(u64::MAX)).is_err());
        assert!(canonical_json(&json!(i64::MAX)).is_err());
        // Depth > 64 & huge string > 4MiB
        let mut deep = json!(1);
        for _ in 0..70 {
            deep = json!([deep]);
        }
        assert!(canonical_json(&deep).is_err());
        assert!(canonical_json(&json!("a".repeat(4 * 1024 * 1024 + 1))).is_err());
        assert!(canonical_json(&json!(["a".repeat(2_200_000), "b".repeat(2_200_000)])).is_err());
        assert!(!same_canonical(&json!(1.5), &json!(2.5)));
        assert!(same_canonical(
            &json!({"b": 1, "a": 2}),
            &json!({"a": 2, "b": 1})
        ));

        // Schema engine all keywords
        assert_eq!(
            js_pattern_to_rust_regex(r"^\u0041\d\.$"),
            r"^\u{0041}[0-9]\.$"
        );
        assert!(matches_js_pattern(r"^\u0041\d$", "A5"));
        assert!(json_val_eq(
            &json!({"a": [1, 2.0]}),
            &json!({"a": [1.0, 2]})
        ));
        assert!(value_matches_type(&json!(null), "null"));
        assert!(value_matches_type(&json!(true), "boolean"));
        assert!(value_matches_type(&json!(1.5), "number"));
        assert!(value_matches_type(&json!(5u64), "integer"));
        assert!(!value_matches_type(&json!(u64::MAX), "integer"));
        assert!(!value_matches_type(&json!(1.5), "integer"));
        assert!(!value_matches_type(&json!(1), "unknown"));
        assert!(validate_schema_node(&json!(true), &json!(1)));
        assert!(!validate_schema_node(&json!(false), &json!(1)));
        assert!(!validate_schema_node(&json!({"type": 1}), &json!(1)));
        assert!(validate_schema_node(
            &json!({"type": ["string", "null"]}),
            &json!(null)
        ));
        assert!(!validate_schema_node(
            &json!({"type": ["string", "null"]}),
            &json!(1)
        ));
        assert!(!validate_schema_node(&json!({"const": "x"}), &json!("y")));
        assert!(!validate_schema_node(&json!({"enum": ["x"]}), &json!("y")));
        assert!(!validate_schema_node(&json!({"minLength": 3}), &json!("a")));
        assert!(!validate_schema_node(
            &json!({"maxLength": 1}),
            &json!("ab")
        ));
        assert!(!validate_schema_node(
            &json!({"pattern": "^a$"}),
            &json!("b")
        ));
        assert!(validate_schema_node(
            &json!({"format": "date-time"}),
            &json!(T0)
        ));
        assert!(!validate_schema_node(
            &json!({"format": "date-time"}),
            &json!("bad")
        ));
        assert!(validate_schema_node(&json!({"format": "uuid"}), &json!(U1)));
        assert!(!validate_schema_node(
            &json!({"format": "uuid"}),
            &json!("bad")
        ));
        assert!(validate_schema_node(
            &json!({"format": "custom"}),
            &json!("x")
        ));
        assert!(!validate_schema_node(&json!({"minimum": 5}), &json!(4)));
        assert!(!validate_schema_node(&json!({"maximum": 5}), &json!(6)));
        assert!(!validate_schema_node(&json!({"minItems": 2}), &json!([1])));
        assert!(!validate_schema_node(
            &json!({"maxItems": 1}),
            &json!([1, 2])
        ));
        assert!(!validate_schema_node(
            &json!({"items": {"type": "string"}}),
            &json!([1])
        ));
        assert!(!validate_schema_node(
            &json!({"required": ["a"]}),
            &json!({})
        ));
        assert!(!validate_schema_node(
            &json!({"properties": {"a": {"type": "string"}}}),
            &json!({"a": 1})
        ));
        assert!(!validate_schema_node(
            &json!({"additionalProperties": false}),
            &json!({"x": 1})
        ));
        assert!(validate_schema_node(
            &json!({"allOf": [{"type": "number"}, {"minimum": 1}]}),
            &json!(2)
        ));
        assert!(!validate_schema_node(
            &json!({"allOf": [{"minimum": 5}]}),
            &json!(2)
        ));
        assert!(!validate_schema_node(
            &json!({"anyOf": [{"const": 1}]}),
            &json!(2)
        ));
        assert!(validate_schema_node(
            &json!({"oneOf": [{"const": 1}, {"const": 2}]}),
            &json!(1)
        ));
        assert!(!validate_schema_node(
            &json!({"oneOf": [{"type": "number"}, {"minimum": 0}]}),
            &json!(1)
        ));

        // Report content refinements
        let good_rc = json!({
            "title": "Valid",
            "claims": [{ "claimId": "c1", "unit": "kg", "canonicalValue": "1.5" }],
            "sections": [{ "sectionId": "s1", "title": "S", "paragraphs": ["P"], "claimIds": ["c1"] }],
            "tables": [{ "tableId": "t1", "title": "T", "claimIds": ["c1"] }],
            "charts": [{ "chartId": "ch1", "title": "C", "claimIds": ["c1"] }],
            "additionalLimitations": ["L"]
        });
        assert!(validate_report_content_refinements(&good_rc));
        assert!(!validate_report_content_refinements(&json!(1)));
        for mut_fn in [
            Box::new(|v: &mut Value| v["title"] = json!("<bad>")) as Box<dyn Fn(&mut Value)>,
            Box::new(|v: &mut Value| v["claims"] = json!(1)),
            Box::new(|v: &mut Value| v["claims"][0]["claimId"] = json!(1)),
            Box::new(|v: &mut Value| {
                let c = v["claims"][0].clone();
                v["claims"].as_array_mut().unwrap().push(c);
            }),
            Box::new(|v: &mut Value| v["claims"][0]["unit"] = json!("http://x")),
            Box::new(|v: &mut Value| v["claims"][0]["canonicalValue"] = json!("bad")),
            Box::new(|v: &mut Value| v["sections"] = json!(1)),
            Box::new(|v: &mut Value| v["sections"][0]["sectionId"] = json!(1)),
            Box::new(|v: &mut Value| {
                let s = v["sections"][0].clone();
                v["sections"].as_array_mut().unwrap().push(s);
            }),
            Box::new(|v: &mut Value| v["sections"][0]["title"] = json!("<x>")),
            Box::new(|v: &mut Value| v["sections"][0]["paragraphs"] = json!(1)),
            Box::new(|v: &mut Value| v["sections"][0]["paragraphs"] = json!(["<x>"])),
            Box::new(|v: &mut Value| v["sections"][0]["claimIds"] = json!(1)),
            Box::new(|v: &mut Value| v["sections"][0]["claimIds"] = json!(["missing"])),
            Box::new(|v: &mut Value| v["additionalLimitations"] = json!(["<x>"])),
        ] {
            let mut copy = good_rc.clone();
            mut_fn(&mut copy);
            assert!(!validate_report_content_refinements(&copy));
        }

        // V3 & V5 analysis config refinements & hashes
        let v3_cfg = json!({
            "schemaVersion": "lca.study-analysis-config.v1",
            "kind": "contribution",
            "runIds": [U1]
        });
        assert!(analysis_config_hash(StudyApiVersion::V3, &v3_cfg).is_ok());
        assert!(validate_v3_analysis_config(&json!({
            "schemaVersion": "lca.study-analysis-config.v1",
            "kind": "comparison",
            "runIds": [U1, U2]
        })));
        assert!(!validate_v3_analysis_config(&json!(1)));
        assert!(!validate_v3_analysis_config(
            &json!({"schemaVersion": "x", "kind": "contribution", "runIds": [U1]})
        ));
        assert!(!validate_v3_analysis_config(
            &json!({"schemaVersion": "lca.study-analysis-config.v1", "kind": "bad", "runIds": [U1]})
        ));
        assert!(!validate_v3_analysis_config(
            &json!({"schemaVersion": "lca.study-analysis-config.v1", "kind": "contribution", "runIds": 1})
        ));
        assert!(analysis_config_hash(StudyApiVersion::V3, &json!({})).is_err());
        assert!(analysis_config_hash(StudyApiVersion::V2, &v3_cfg).is_err());

        let v5_cfg = json!({
            "schemaVersion": "lca.study-analysis-config.v2",
            "kind": "uncertainty",
            "baselineRunId": U1,
            "parameters": [{
                "path": "input/0/amount",
                "unit": "kg",
                "baselineAmount": "10",
                "low": "5",
                "high": "15"
            }],
            "design": {
                "kind": "jointEmpirical",
                "rows": [["6"], ["14"]]
            },
            "summary": { "quantiles": ["0.05", "0.5", "0.95"] }
        });
        assert!(validate_v5_analysis_config_refinements(&v5_cfg));
        assert!(!validate_v5_analysis_config_refinements(&json!(1)));
        assert!(!validate_v5_analysis_config_refinements(&json!({})));
        for mut_fn in [
            Box::new(|v: &mut Value| v["parameters"][0]["path"] = json!(1))
                as Box<dyn Fn(&mut Value)>,
            Box::new(|v: &mut Value| v["parameters"][0]["unit"] = json!(1)),
            Box::new(|v: &mut Value| v["parameters"][0]["path"] = json!("a".repeat(257))),
            Box::new(|v: &mut Value| v["parameters"][0]["low"] = json!("bad")),
            Box::new(|v: &mut Value| v["parameters"][0]["high"] = json!("bad")),
            Box::new(|v: &mut Value| v["parameters"][0]["baselineAmount"] = json!("bad")),
            Box::new(|v: &mut Value| v["parameters"][0]["low"] = json!("20")),
            Box::new(|v: &mut Value| v["design"]["rows"] = json!(1)),
            Box::new(|v: &mut Value| v["design"]["rows"] = json!([1])),
            Box::new(|v: &mut Value| v["design"]["rows"] = json!([["6", "7"]])),
            Box::new(|v: &mut Value| v["design"]["rows"] = json!([["bad"]])),
            Box::new(|v: &mut Value| v["design"]["rows"] = json!([["99"]])),
        ] {
            let mut c = v5_cfg.clone();
            mut_fn(&mut c);
            assert!(!validate_v5_analysis_config_refinements(&c));
        }
        assert!(analysis_config_hash(StudyApiVersion::V5, &json!({})).is_err());
        assert!(method_config_hash(&json!({})).is_err());
        assert!(method_evidence_hash(&json!({})).is_err());
        assert!(find_variant_in_node(&json!({}), "nope", "x").is_none());

        // Real V5 analysis config hash & V6 method_config_hash & method_evidence_hash
        let v5_oat_cfg = json!({
            "schemaVersion": "lca.study-analysis-config.v2",
            "kind": "sensitivityOat",
            "baselineRunId": U1,
            "parameters": [{
                "path": "/instances/p1/exchanges/e1/amount",
                "unit": "kg",
                "baselineAmount": "10",
                "low": "5",
                "high": "15"
            }]
        });
        assert!(analysis_config_hash(StudyApiVersion::V5, &v5_oat_cfg).is_ok());

        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let v3_view = fx["view"].clone();
        let summary = &v3_view["methodAssessment"];
        assert!(method_config_hash(&summary["config"]).is_ok());
        assert!(validate_method_view(&v3_view).is_ok());
        let good_ev = json!({
            "schemaVersion": "lca.study-method-evidence.v1",
            "requirementId": "PEF-01",
            "declaredKind": "sourceRecord",
            "title": "Evidence title",
            "statement": "Detailed evidence statement",
            "citations": []
        });
        assert!(method_evidence_hash(&good_ev).is_ok());
        let cjk_cit = json!({
            "kind": "document",
            "identity": "中".repeat(250),
            "version": "中".repeat(120),
            "contentHash": null,
            "locator": "中".repeat(500)
        });
        let huge_ev = json!({
            "schemaVersion": "lca.study-method-evidence.v1",
            "requirementId": "PEF-01",
            "declaredKind": "sourceRecord",
            "title": "Evidence title",
            "statement": "中".repeat(8000),
            "citations": vec![cjk_cit; 32]
        });
        assert!(method_evidence_hash(&huge_ev).is_err());
    }

    #[test]
    fn study_contract_method_relations_and_method_view_cover_all_branches() {
        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let v3_view = fx["view"].clone();
        let base_ma = v3_view["methodAssessment"].clone();

        // Build a synthetic `candidate_arithmetic_available` summary so ALL available branches run!
        let module = method_public_module();
        let mut avail = base_ma.clone();
        avail["methodSourceEvidence"]["frozenCMatchesVerifiedBundle"] = json!(true);
        let mut axes = Vec::new();
        for i in 0..25 {
            let c = &mut avail["categories"][i];
            let is_primary = c["role"].as_str() == Some("primary");
            axes.push(json!({
                "id": c["methodRef"]["id"],
                "version": c["methodRef"]["version"],
                "name": c["name"],
                "unit": c["unit"],
            }));
            c["selected"] = json!(true);
            c["sourceCompatible"] = json!(true);
            c["coverage"] = json!("complete");
            c["canonicalCharacterisedValue"] = json!("1");
            c["reasonCodes"] = json!([]);
            c["normalisationWeightingIncluded"] = json!(is_primary);
            let f = &mut avail["factCatalog"][i];
            f["canonicalValue"] = json!("1");
            f["coverage"] = json!("complete");
            f["reasonCodes"] = json!([]);
        }
        avail["frozenEvidence"]["methodAxes"] = Value::Array(axes);
        let mod_norm = module["normalisation"].as_array().unwrap();
        let mut nw_cats = Vec::new();
        for (i, n) in mod_norm.iter().enumerate() {
            let mref = &n["methodRef"];
            let prim = avail["categories"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| same_canonical(&c["methodRef"], mref))
                .unwrap()
                .clone();
            nw_cats.push(json!({
                "methodRef": mref,
                "canonicalCharacterisedValue": "1",
                "characterisedUnit": prim["unit"],
                "referenceQuantityId": prim["referenceQuantityId"],
                "sourceNormalisationFactor": n["sourceNormalisationFactor"],
                "sourceWeightFraction": n["sourceWeightFraction"],
                "sourceUnitLabel": n["sourceUnitLabel"],
                "sourceShortDescription": n["sourceShortDescription"],
                "canonicalNormalisedValue": "0.1",
                "canonicalWeightedValue": "0.01",
            }));
            for (off, val) in [(0usize, "0.1"), (1usize, "0.01")] {
                let f = &mut avail["factCatalog"][25 + i * 2 + off];
                f["canonicalValue"] = json!(val);
                f["coverage"] = json!("complete");
                f["reasonCodes"] = json!([]);
            }
        }
        avail["candidateNormalisationWeighting"]["status"] =
            json!("candidate_arithmetic_available");
        avail["candidateNormalisationWeighting"]["reasonCodes"] = json!([]);
        avail["candidateNormalisationWeighting"]["canonicalCandidateSingleScore"] = json!("0.16");
        avail["candidateNormalisationWeighting"]["categories"] = Value::Array(nw_cats);
        avail["factCatalog"][57]["canonicalValue"] = json!("0.16");
        avail["factCatalog"][57]["coverage"] = json!("complete");
        avail["factCatalog"][57]["reasonCodes"] = json!([]);
        assert_method_fact_relations(&avail).unwrap();

        // Error branches of assert_method_fact_relations (both unavailable & available)
        let bad_ma = |src: &Value, f: &dyn Fn(&mut Value)| {
            let mut copy = src.clone();
            f(&mut copy);
            assert!(assert_method_fact_relations(&copy).is_err());
        };
        bad_ma(&base_ma, &|m| m["categories"] = json!(1));
        bad_ma(&base_ma, &|m| m["categories"][0]["role"] = json!("other"));
        bad_ma(&base_ma, &|m| {
            m["factCatalog"][0]["assessmentId"] = json!("wrong")
        });
        bad_ma(&base_ma, &|m| m["categories"][0]["name"] = json!("wrong"));
        bad_ma(&base_ma, &|m| {
            m["requirements"][0]["sourceCheckKind"] = json!("wrong")
        });
        bad_ma(&base_ma, &|m| {
            m["factCatalog"][57]["context"]["kind"] = json!("wrong")
        });
        bad_ma(&base_ma, &|m| {
            m["factCatalog"][57]["context"]["primaryMethods"] = json!(1)
        });
        bad_ma(&base_ma, &|m| {
            m["categories"][0]["normalisationWeightingIncluded"] = json!(true)
        });
        bad_ma(&base_ma, &|m| {
            m["factCatalog"][57]["factId"] = json!("wrong")
        });
        bad_ma(&base_ma, &|m| m["factCatalog"][25]["unit"] = json!("wrong"));
        bad_ma(&avail, &|m| {
            m["candidateNormalisationWeighting"]["categories"][0]["sourceUnitLabel"] =
                json!("wrong")
        });
        bad_ma(&avail, &|m| {
            m["candidateNormalisationWeighting"]["reasonCodes"] = json!(["x"])
        });
        bad_ma(&avail, &|m| {
            m["factCatalog"][26]["unitIdentity"]["scalingFactor"] = json!("wrong")
        });

        // validate_method_view error branches
        assert!(validate_method_view(&json!({})).is_err());
        let mut mv = v3_view.clone();
        mv["assumptions"] = json!(vec!["a".repeat(8192); 250]);
        assert!(validate_method_view(&mv).is_err());
        let mut mv2 = v3_view.clone();
        mv2["methodAssessment"]["factsRef"]["id"] = json!(U2);
        assert!(validate_method_view(&mv2).is_err());
        let mut mv3 = v3_view.clone();
        mv3["report"]["studyId"] = json!(U2);
        assert!(validate_method_view(&mv3).is_err());
        let mut mv4 = v3_view.clone();
        mv4["facts"][0]["provenance"]["sourceFactId"] = json!("missing-fact");
        assert!(validate_method_view(&mv4).is_err());
        let mut mv5 = v3_view.clone();
        mv5["facts"][0]["unit"] = json!("wrong");
        assert!(validate_method_view(&mv5).is_err());
    }

    #[test]
    fn study_contract_requests_responses_selections_and_exports_cover_all_branches() {
        // parse_request v2..v6
        for v in [
            StudyApiVersion::V2,
            StudyApiVersion::V3,
            StudyApiVersion::V4,
            StudyApiVersion::V5,
            StudyApiVersion::V6,
        ] {
            let cap_req = json!({
                "schemaVersion": v.api_schema(),
                "requestId": U1,
                "operation": "capability.read"
            });
            assert!(parse_request(v, &cap_req).is_ok());
            assert!(parse_request(v, &json!({"schemaVersion": "wrong"})).is_err());
            assert!(parse_request(v, &json!({"schemaVersion": v.api_schema()})).is_err());
        }
        // V2 model.prepare & overrides semantic check
        let bad_v2_prep = json!({
            "schemaVersion": STUDY_API_V2,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "model.prepare",
            "studyId": U1,
            "source": { "type": "modelSourceSnapshot", "acquisitionId": U2, "snapshotHash": h('a') },
            "profileId": "p1",
            "calculationContractRef": calc_ref()
        });
        assert!(parse_request(StudyApiVersion::V2, &bad_v2_prep).is_err());
        // V3 analysis.request invalid config
        assert!(parse_request(StudyApiVersion::V3, &json!({
            "schemaVersion": STUDY_API_V3,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "analysis.request",
            "studyId": U1,
            "profileId": "lca.study-analysis.v1",
            "configHash": h('a'),
            "config": { "schemaVersion": "lca.study-analysis-config.v1", "kind": "comparison", "runIds": [U1] }
        })).is_err());
        // V4 review refinements
        assert!(!validate_review_request_refinements(
            json!({"operation": "comment.append", "text": "<bad>"})
                .as_object()
                .unwrap()
        ));
        assert!(!validate_review_request_refinements(json!({"operation": "review.record", "decision": "withdraw", "predecessorReviewId": null}).as_object().unwrap()));
        assert!(!validate_review_request_refinements(
            json!({"operation": "report.finalize"}).as_object().unwrap()
        ));
        assert!(!validate_review_request_refinements(
            json!({"operation": "report.finalize", "acceptedReviewIds": ["r1", "r1"]})
                .as_object()
                .unwrap()
        ));
        assert!(!validate_review_request_refinements(json!({"operation": "report.finalize", "profileId": "lca.study-report-unreviewed.v1", "acceptedReviewIds": ["r1"]}).as_object().unwrap()));
        assert!(validate_review_request_refinements(json!({"operation": "report.finalize", "profileId": "lca.study-report-unreviewed.v1", "acceptedReviewIds": []}).as_object().unwrap()));

        // V4..V6 record refinements
        assert!(validate_review_record_refinements(
            &json!({"authorityKind": "first_party_actor", "clientId": null, "delegationId": null, "comment": "ok"}),
            "review",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"authorityKind": "delegated", "clientId": null, "delegationId": null, "comment": "ok"}),
            "review",
            "",
            "",
            ""
        ));
        assert!(validate_review_record_refinements(
            &json!({"text": "ok"}),
            "comment",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"text": "<x>"}),
            "comment",
            "",
            "",
            ""
        ));
        assert!(validate_review_record_refinements(
            &json!({"issuedAt": T0, "expiresAt": T1}),
            "delegation",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"issuedAt": "bad", "expiresAt": T1}),
            "delegation",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"issuedAt": T0, "expiresAt": "bad"}),
            "delegation",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"issuedAt": T1, "expiresAt": T0}),
            "delegation",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"profileId": "lca.study-report-unreviewed.v1"}),
            "finalization",
            "",
            "",
            ""
        ));
        let fin_ok = json!({
            "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
            "profileId": "lca.study-report-unreviewed.v1", "acceptedReviewIds": []
        });
        assert!(validate_review_record_refinements(
            &fin_ok,
            "finalization",
            "",
            "",
            ""
        ));
        let rs_ok = json!({
            "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
            "currentReviewIds": ["r1"], "acceptedReviewIds": [],
            "acceptance": "finalized", "finalization": fin_ok
        });
        assert!(validate_review_record_refinements(
            &rs_ok,
            "reportState",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({}),
            "reportState",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"currentReviewIds": []}),
            "reportState",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"currentReviewIds": ["a", "a"], "acceptedReviewIds": []}),
            "reportState",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"currentReviewIds": [], "acceptedReviewIds": ["r1"]}),
            "reportState",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"currentReviewIds": [], "acceptedReviewIds": [], "acceptance": "not_finalized", "finalization": fin_ok}),
            "reportState",
            "",
            "",
            ""
        ));
        let mut rs_bad_fin = rs_ok.clone();
        rs_bad_fin["finalization"]["studyId"] = json!("other");
        assert!(!validate_review_record_refinements(
            &rs_bad_fin,
            "reportState",
            "",
            "",
            ""
        ));
        let sh_ok = json!({
            "createdAt": T0, "expiresAt": T1, "status": "active", "revokedAt": null,
            "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10),
            "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v2", 10)
        });
        assert!(validate_review_record_refinements(
            &sh_ok,
            "share",
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2"
        ));
        assert!(!validate_review_record_refinements(
            &json!({"createdAt": "bad"}),
            "share",
            "",
            "",
            ""
        ));
        assert!(!validate_review_record_refinements(
            &json!({"createdAt": T0, "expiresAt": "bad"}),
            "share",
            "",
            "",
            ""
        ));
        let exp_ok = json!({
            "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
            "finalization": fin_ok,
            "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10),
            "resourcesRef": ref_obj("renderResources", "lca.study-export-manifest.v2", 10),
            "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v2", 10)
        });
        assert!(validate_review_record_refinements(
            &exp_ok,
            "export",
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2"
        ));
        assert!(validate_review_record_refinements(
            &json!({}),
            "unknown_kind",
            "",
            "",
            ""
        ));

        // validate_review_response_data all branches
        let v4_cap_off = json!({
            "type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read"],
            "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []
        });
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &v4_cap_off,
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "capabilities"}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "capabilities", "operations": []}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read", "x"], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read"], "analysisProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read", "report.create"], "analysisProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read"], "methodProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": [], "limits": {"maxSelectedFactorRecords": 10}}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "capabilities", "runtimeEnabled": false, "operations": ["capability.read", "export.request"], "methodProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": [], "limits": {"maxSelectedFactorRecords": 10}}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "capabilities", "runtimeEnabled": true, "operations": ["capability.read"], "methodProfiles": ["p1"], "limits": {"maxSelectedFactorRecords": 0}}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "actions", "resource": {"type": "study"}, "actions": ["member.set"], "allowedMemberRoles": ["reviewer"]}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "actions", "resource": {"type": "report"}, "actions": [], "allowedMemberRoles": []}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "actions", "resource": {"type": "study"}, "actions": [], "allowedMemberRoles": []}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "actions"}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(!validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "actions", "actions": []}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "comment", "value": {"text": "ok"}}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "review", "value": {"authorityKind": "first_party_actor", "clientId": null, "delegationId": null, "comment": "ok"}, "state": rs_ok}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "view", "state": rs_ok, "share": null, "view": sample_v1_view(true, false)}),
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "view", "state": rs_ok, "share": sh_ok, "view": sample_v1_view(true, false)}),
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "exportDownload", "export": exp_ok, "bytes": "YQ=="}),
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "download", "share": sh_ok, "bytes": "YQ=="}),
            "lca.study-report-view.v1",
            "lca.study-export-manifest.v2",
            "lca.study-export-bundle.v2",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "history", "kind": "comment", "items": [{"text": "ok"}]}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "artifact", "bytes": "YQ=="}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "analysis", "value": {"profileId": "lca.study-sensitivity-oat.v1", "config": {"kind": "sensitivityOat", "parameters": []}}}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "analysis", "value": {"profileId": "lca.study-uncertainty-bounded.v1", "config": {"kind": "uncertainty", "parameters": []}}}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V5,
            &json!({"type": "reportRevision", "value": {"templateId": "lca.study-report.v2", "runIds": [U1], "contentRef": {"schemaVersion": "lca.study-report-content.v2"}}}),
            "",
            "",
            "",
            StudyRendererVersion::V2
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "methodAssessment", "value": {"execution": {"status": "completed"}, "factsRef": {"id": "f"}}}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "reportRevision", "value": {"contentHash": h('a'), "contentRef": {"contentHash": h('a')}}}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V6,
            &json!({"type": "resourcePage", "kind": "methodAssessment", "items": [{"type": "methodAssessment", "value": {"execution": {"status": "queued"}, "factsRef": null}}]}),
            "",
            "",
            "",
            StudyRendererVersion::V3
        ));
        assert!(validate_review_response_data(
            StudyApiVersion::V4,
            &json!({"type": "member"}),
            "",
            "",
            "",
            StudyRendererVersion::V1
        ));

        // parse_response error / ok=false / v2..v6
        assert!(parse_response(StudyApiVersion::V2, &json!({})).is_err());
        for v in [
            StudyApiVersion::V2,
            StudyApiVersion::V3,
            StudyApiVersion::V4,
            StudyApiVersion::V5,
            StudyApiVersion::V6,
        ] {
            let err_env = json!({
                "schemaVersion": v.api_schema(),
                "requestId": U1,
                "ok": false,
                "code": "NOT_FOUND",
                "message": "missing",
                "retryable": false,
                "issues": []
            });
            assert!(parse_response(v, &err_env).is_ok());
        }

        // validate_response_for_request & selection checks (v2..v6)
        assert!(
            validate_response_for_request(
                StudyApiVersion::V2,
                &json!({"requestId": U1}),
                &json!({"schemaVersion": "wrong", "requestId": U1})
            )
            .is_err()
        );
        assert!(
            validate_response_for_request(
                StudyApiVersion::V2,
                &json!({"requestId": U1}),
                &json!({"schemaVersion": STUDY_API_V2, "requestId": U1, "ok": false})
            )
            .is_ok()
        );
        let ok_resp = |v: StudyApiVersion, data: Value| json!({ "schemaVersion": v.api_schema(), "requestId": U1, "ok": true, "data": data });
        // V2 selection sweep
        let v2_cases: Vec<(Value, Value, bool)> = vec![
            (
                json!({"requestId": U1, "operation": "capability.read"}),
                json!({"type": "capabilities"}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "task.read", "studyId": U1, "resource": {"type": "run", "id": U2}}),
                json!({"type": "task", "value": {"studyId": U1, "resource": {"type": "run", "id": U2}}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "model.source.read", "acquisitionId": U2}),
                json!({"type": "modelSourceAcquisition", "value": {"acquisitionId": U2}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "model.source.resolve", "studyId": U1, "originRef": {"a": 1}}),
                json!({"type": "modelSourceAcquisition", "value": {"studyId": U1, "originRef": {"a": 1}}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "artifact.read", "studyId": U1, "artifactRef": {"id": "a"}}),
                json!({"type": "artifact", "studyId": U1, "artifactRef": {"id": "a"}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "study.resources.list", "studyId": U1, "kind": "run", "limit": 2}),
                json!({"type": "resourcePage", "studyId": U1, "kind": "run", "items": []}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "member.set", "target": {"id": U1}}),
                json!({"type": "study", "value": {"studyId": U1}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "study.list", "limit": 1}),
                json!({"type": "studyPage", "items": []}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "study.list", "limit": 1}),
                json!({"type": "wrong"}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "study.archive", "target": {"type": "study", "id": U1, "expectedRevision": 1}}),
                json!({"type": "study", "value": {"studyId": U1, "status": "archived", "revision": 2}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "study.archive", "target": {"type": "study", "id": U1, "expectedRevision": 1}}),
                json!({"type": "study", "value": {"studyId": U1, "status": "active", "revision": 2}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "study.select_revision", "revisionId": U2}),
                json!({"type": "study", "value": {"currentRevisionId": U2}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "study.select_revision", "revisionId": U2}),
                json!({"type": "study", "value": {"currentRevisionId": "other"}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "revision.create", "definition": {}, "modelPreparationId": U1, "modelRef": {}}),
                json!({"type": "studyRevision", "value": {"definition": {}, "modelPreparationId": U1, "modelRef": {}, "status": "draft", "validation": "not_checked"}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "revision.save", "definition": {}, "modelPreparationId": U1, "modelRef": {}, "target": {"type": "studyRevision", "id": U1}}),
                json!({"type": "studyRevision", "value": {"revisionId": U1, "definition": {}, "modelPreparationId": U1, "modelRef": {}, "status": "frozen", "validation": "not_checked"}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "revision.freeze", "expectedContentHash": h('a'), "target": {"type": "studyRevision", "id": U1}}),
                json!({"type": "studyRevision", "value": {"revisionId": U1, "status": "frozen", "validation": "passed", "contentHash": h('a')}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "revision.freeze", "expectedContentHash": h('a')}),
                json!({"type": "studyRevision", "value": {"status": "draft", "validation": "passed", "contentHash": h('a')}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "scenario.create", "overrides": [], "studyRevisionId": U1, "parentScenarioRevisionId": null}),
                json!({"type": "scenarioRevision", "value": {"overrides": [], "status": "draft", "modelPreparationId": null, "effectiveModelRef": null, "studyRevisionId": U1, "parentScenarioRevisionId": null}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "scenario.create", "overrides": [], "studyRevisionId": U1, "parentScenarioRevisionId": null}),
                json!({"type": "scenarioRevision", "value": {"overrides": [], "status": "draft", "modelPreparationId": null, "effectiveModelRef": null, "studyRevisionId": "other", "parentScenarioRevisionId": null}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "scenario.save", "overrides": [], "target": {"type": "scenarioRevision", "id": U1}}),
                json!({"type": "scenarioRevision", "value": {"scenarioRevisionId": U1, "overrides": [], "status": "frozen", "modelPreparationId": null, "effectiveModelRef": null}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "scenario.freeze", "expectedContentHash": h('a'), "modelPreparationId": U1}),
                json!({"type": "scenarioRevision", "value": {"status": "frozen", "contentHash": h('a'), "modelPreparationId": U1, "effectiveModelRef": {}}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "scenario.freeze", "expectedContentHash": h('a'), "modelPreparationId": U1}),
                json!({"type": "scenarioRevision", "value": {"status": "draft", "contentHash": h('a'), "modelPreparationId": U1, "effectiveModelRef": {}}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "model.prepare", "source": {}, "profileId": "p", "calculationContractRef": {}, "methodRefs": []}),
                json!({"type": "modelPreparation", "value": {"source": {}, "profileId": "p", "calculationContractRef": {}, "methodRefs": []}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "model.prepare", "source": {}, "profileId": "p", "calculationContractRef": {}, "methodRefs": []}),
                json!({"type": "modelPreparation", "value": {"source": {}, "profileId": "p", "calculationContractRef": {}, "methodRefs": [1]}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "model.prepare", "source": {"x": 1}, "profileId": "p", "calculationContractRef": {}}),
                json!({"type": "modelPreparation", "value": {"source": {}, "profileId": "p", "calculationContractRef": {}}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "run.submit", "studyRevisionId": U1, "scenarioRevisionId": U2, "expectedInputHash": h('a'), "profileId": "p", "calculationContractRef": {}}),
                json!({"type": "run", "value": {"studyRevisionId": U1, "scenarioRevisionId": U2, "inputHash": h('a'), "profileId": "p", "calculationContractRef": {}}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "run.submit", "studyRevisionId": U1, "scenarioRevisionId": U2, "expectedInputHash": h('a'), "profileId": "p", "calculationContractRef": {}}),
                json!({"type": "run", "value": {"studyRevisionId": "other"}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "report.read", "reportRevisionId": U1, "studyId": U2, "target": {"type": "reportRevision", "id": U1}}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "studyId": U2}}),
                true,
            ),
            (
                json!({"requestId": U1, "operation": "report.read", "reportRevisionId": U1}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": "other"}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "study.create", "studyId": U1}),
                json!({"type": "study", "value": {"studyId": "other"}}),
                false,
            ),
            (
                json!({"requestId": U1, "operation": "report.save", "target": {"type": "reportRevision", "id": U1}}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": "other"}}),
                false,
            ),
        ];
        for (req, data, expect_ok) in v2_cases {
            let res = validate_response_for_request(
                StudyApiVersion::V2,
                &req,
                &ok_resp(StudyApiVersion::V2, data),
            );
            assert_eq!(res.is_ok(), expect_ok, "v2 case {req}");
        }

        // V3, V4, V5, V6 selection sweep
        let v3_cases: Vec<(Value, Value)> = vec![
            (
                json!({"requestId": U1, "operation": "capability.read"}),
                json!({"type": "capabilities"}),
            ),
            (
                json!({"requestId": U1, "operation": "analysis.request", "studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}),
                json!({"type": "analysis", "value": {"studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}}),
            ),
            (
                json!({"requestId": U1, "operation": "analysis.read", "analysisId": U1}),
                json!({"type": "analysis", "value": {"analysisId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "task.read", "studyId": U1, "resource": {"type": "analysis", "id": U2}}),
                json!({"type": "task", "value": {"studyId": U1, "resource": {"type": "analysis", "id": U2}}}),
            ),
            (
                json!({"requestId": U1, "operation": "study.resources.list", "studyId": U1, "kind": "analysis", "limit": 2}),
                json!({"type": "resourcePage", "studyId": U1, "kind": "analysis", "items": []}),
            ),
            (
                json!({"requestId": U1, "operation": "report.create", "studyId": U1, "parentReportRevisionId": null, "runIds": [], "analysisIds": [], "templateId": "t"}),
                json!({"type": "reportRevision", "value": {"studyId": U1, "parentReportRevisionId": null, "revision": 1, "status": "draft", "runIds": [], "analysisIds": [], "templateId": "t"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.save", "target": {"id": U1, "expectedRevision": 1}}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "draft"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.freeze", "target": {"id": U1, "expectedRevision": 1}, "expectedContentHash": h('a')}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "frozen", "contentHash": h('a')}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.read", "reportRevisionId": U1}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.request", "reportRevisionId": U1, "expectedContentHash": h('a'), "rendererVersion": "1.0.0", "viewModelVersion": "v1"}),
                json!({"type": "export", "value": {"reportRevisionId": U1, "reportContentHash": h('a'), "rendererVersion": "1.0.0", "viewModelVersion": "v1"}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.read", "exportId": U1}),
                json!({"type": "export", "value": {"exportId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "artifact.read", "studyId": U1, "artifactRef": {"id": "a"}}),
                json!({"type": "artifact", "studyId": U1, "artifactRef": {"id": "a"}}),
            ),
        ];
        for (req, data) in v3_cases {
            validate_response_for_request(
                StudyApiVersion::V3,
                &req,
                &ok_resp(StudyApiVersion::V3, data),
            )
            .unwrap();
        }
        assert!(
            validate_response_for_request(
                StudyApiVersion::V3,
                &json!({"requestId": U1, "operation": "unknown"}),
                &ok_resp(StudyApiVersion::V3, json!({}))
            )
            .is_err()
        );

        // V4 review selection sweep
        let v4_cases: Vec<(Value, Value)> = vec![
            (
                json!({"requestId": U1, "operation": "capability.read"}),
                json!({"type": "capabilities"}),
            ),
            (
                json!({"requestId": U1, "operation": "resource.actions", "resource": {"type": "study", "id": U1}}),
                json!({"type": "actions", "resource": {"type": "study", "id": U1}, "actions": ["member.set"], "allowedMemberRoles": ["reviewer"], "corePermissions": {"read": true, "write": true}}),
            ),
            (
                json!({"requestId": U1, "operation": "resource.actions", "resource": {"type": "report", "id": U1}}),
                json!({"type": "actions", "resource": {"type": "report", "id": U1}, "actions": [], "allowedMemberRoles": [], "corePermissions": {"read": false, "write": false}}),
            ),
            (
                json!({"requestId": U1, "operation": "member.set", "target": {"id": U1, "expectedRevision": 1}, "memberId": U2, "role": "reviewer"}),
                json!({"type": "member", "studyId": U1, "studyRevision": 2, "memberId": U2, "role": "reviewer"}),
            ),
            (
                json!({"requestId": U1, "operation": "comment.append", "reportRevisionId": U2, "expectedContentHash": h('a'), "text": "hi"}),
                json!({"type": "comment", "value": {"reportRevisionId": U2, "reportContentHash": h('a'), "text": "hi"}}),
            ),
            (
                json!({"requestId": U1, "operation": "review.record", "reportRevisionId": U2, "expectedContentHash": h('a'), "reviewClass": "c", "decision": "approve", "comment": "ok", "predecessorReviewId": null, "delegationId": null}),
                json!({"type": "review", "value": {"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "reviewClass": "c", "decision": "approve", "comment": "ok", "predecessorReviewId": null, "delegationId": null}, "state": {"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a')}}),
            ),
            (
                json!({"requestId": U1, "operation": "review.delegation.issue", "reportRevisionId": U2, "expectedContentHash": h('a'), "clientId": "c1", "reviewClass": "c", "decision": "approve", "predecessorReviewId": null, "expiresAt": T1}),
                json!({"type": "delegation", "value": {"reportRevisionId": U2, "reportContentHash": h('a'), "clientId": "c1", "reviewClass": "c", "decision": "approve", "predecessorReviewId": null, "expiresAt": T1}}),
            ),
            (
                json!({"requestId": U1, "operation": "review.delegation.revoke", "delegationId": U2}),
                json!({"type": "delegation", "value": {"delegationId": U2, "revokedAt": T1}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.finalize", "target": {"id": U2, "expectedRevision": 1}, "expectedContentHash": h('a'), "expectedReviewStateHash": h('b'), "profileId": "p", "acceptedReviewIds": []}),
                json!({"type": "finalization", "value": {"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "expectedReviewStateHash": h('b'), "profileId": "p", "acceptedReviewIds": []}, "state": {"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "reportRevision": 1}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.current", "reportRevisionId": U2, "expectedContentHash": h('a')}),
                json!({"type": "reportState", "value": {"reportRevisionId": U2, "reportContentHash": h('a')}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.view", "reportRevisionId": U2, "expectedContentHash": h('a')}),
                json!({"type": "view", "share": null, "state": {"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a')}, "view": {"report": {"studyId": U1, "reportRevisionId": U2, "contentHash": h('a')}}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.request", "reportRevisionId": U2, "expectedContentHash": h('a'), "finalizationId": "f1"}),
                json!({"type": "export", "value": {"reportRevisionId": U2, "reportContentHash": h('a'), "finalization": {"finalizationId": "f1", "reportContentHash": h('a')}}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.read", "exportId": "e1"}),
                json!({"type": "export", "value": {"exportId": "e1"}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.download", "exportId": "e1"}),
                json!({"type": "exportDownload", "export": {"exportId": "e1"}}),
            ),
            (
                json!({"requestId": U1, "operation": "share.create", "reportRevisionId": U2, "expectedContentHash": h('a'), "exportId": "e1", "recipientId": U1, "disclosurePolicyId": "p", "expiresAt": T1}),
                json!({"type": "share", "value": {"reportRevisionId": U2, "reportContentHash": h('a'), "exportId": "e1", "recipientId": U1, "disclosurePolicyId": "p", "expiresAt": T1}}),
            ),
            (
                json!({"requestId": U1, "operation": "share.read", "shareId": "s1"}),
                json!({"type": "share", "value": {"shareId": "s1"}}),
            ),
            (
                json!({"requestId": U1, "operation": "share.revoke", "shareId": "s1"}),
                json!({"type": "share", "value": {"shareId": "s1", "revokedAt": T1}}),
            ),
            (
                json!({"requestId": U1, "operation": "share.view", "shareId": "s1"}),
                json!({"type": "view", "share": {"shareId": "s1", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a')}, "state": {"reportRevisionId": U2, "reportContentHash": h('a')}, "view": {"report": {"studyId": U1, "reportRevisionId": U2, "contentHash": h('a')}}}),
            ),
            (
                json!({"requestId": U1, "operation": "share.download", "shareId": "s1"}),
                json!({"type": "download", "share": {"shareId": "s1"}}),
            ),
            (
                json!({"requestId": U1, "operation": "comment.list", "reportRevisionId": U2, "expectedContentHash": h('a'), "limit": 2}),
                json!({"type": "history", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "kind": "comment", "items": [{"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "commentId": "c1"}]}),
            ),
            (
                json!({"requestId": U1, "operation": "review.list", "reportRevisionId": U2, "expectedContentHash": h('a'), "limit": 2}),
                json!({"type": "history", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "kind": "review", "items": [{"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "reviewId": "r1"}]}),
            ),
            (
                json!({"requestId": U1, "operation": "review.delegation.list", "reportRevisionId": U2, "expectedContentHash": h('a'), "limit": 2}),
                json!({"type": "history", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "kind": "delegation", "items": [{"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "delegationId": "d1"}]}),
            ),
            (
                json!({"requestId": U1, "operation": "share.list", "reportRevisionId": U2, "expectedContentHash": h('a'), "limit": 2}),
                json!({"type": "history", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "kind": "share", "items": [{"studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "shareId": "s1"}]}),
            ),
        ];
        for (req, data) in v4_cases {
            validate_response_for_request(
                StudyApiVersion::V4,
                &req,
                &ok_resp(StudyApiVersion::V4, data),
            )
            .unwrap();
        }
        assert!(!same_time_rfc3339(Some("bad"), Some(T0)));
        assert!(!validate_review_selection(
            StudyApiVersion::V4,
            &json!({"operation": "resource.actions", "resource": {}}),
            &json!({"type": "wrong"})
        ));
        assert!(!validate_review_selection(
            StudyApiVersion::V4,
            &json!({"operation": "unknown"}),
            &json!({})
        ));
        assert!(validate_review_selection(
            StudyApiVersion::V5,
            &json!({"operation": "resource.actions", "resource": {"type": "study"}}),
            &json!({"type": "actions", "resource": {"type": "study"}, "actions": [], "allowedMemberRoles": [], "corePermissions": {"read": false, "write": false}})
        ));

        // V5 & V6 selection + validate_v6_response_content_for_request
        for (req, data) in [
            (
                json!({"requestId": U1, "operation": "capability.read"}),
                json!({"type": "capabilities"}),
            ),
            (
                json!({"requestId": U1, "operation": "analysis.request", "studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}),
                json!({"type": "analysis", "value": {"studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}}),
            ),
            (
                json!({"requestId": U1, "operation": "analysis.parameters.read", "studyId": U1, "baselineRunId": U2}),
                json!({"type": "parameterCatalog", "studyId": U1, "baselineRunId": U2}),
            ),
            (
                json!({"requestId": U1, "operation": "analysis.read", "analysisId": U1}),
                json!({"type": "analysis", "value": {"analysisId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "task.read", "studyId": U1, "resource": {"type": "analysis", "id": U2}}),
                json!({"type": "task", "value": {"studyId": U1, "resource": {"type": "analysis", "id": U2}}}),
            ),
            (
                json!({"requestId": U1, "operation": "study.resources.list", "studyId": U1, "kind": "analysis", "limit": 2}),
                json!({"type": "resourcePage", "studyId": U1, "kind": "analysis", "items": []}),
            ),
            (
                json!({"requestId": U1, "operation": "report.create", "studyId": U1, "parentReportRevisionId": null, "runIds": [], "analysisIds": [], "templateId": "t"}),
                json!({"type": "reportRevision", "value": {"studyId": U1, "parentReportRevisionId": null, "revision": 1, "status": "draft", "runIds": [], "analysisIds": [], "templateId": "t"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.save", "target": {"id": U1, "expectedRevision": 1}}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "draft"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.freeze", "target": {"id": U1, "expectedRevision": 1}, "expectedContentHash": h('a')}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "frozen", "contentHash": h('a')}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.read", "reportRevisionId": U1}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "artifact.read", "studyId": U1, "artifactRef": {"id": "a"}}),
                json!({"type": "artifact", "studyId": U1, "artifactRef": {"id": "a"}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.read", "exportId": "e1"}),
                json!({"type": "export", "value": {"exportId": "e1"}}),
            ),
        ] {
            validate_response_for_request(
                StudyApiVersion::V5,
                &req,
                &ok_resp(StudyApiVersion::V5, data),
            )
            .unwrap();
        }
        for (req, data) in [
            (
                json!({"requestId": U1, "operation": "capability.read"}),
                json!({"type": "capabilities"}),
            ),
            (
                json!({"requestId": U1, "operation": "method.assessment.request", "studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}),
                json!({"type": "methodAssessment", "value": {"studyId": U1, "profileId": "p", "configHash": h('a'), "config": {}}}),
            ),
            (
                json!({"requestId": U1, "operation": "method.assessment.read", "assessmentId": U1}),
                json!({"type": "methodAssessment", "value": {"assessmentId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "method.evidence.create", "studyId": U1, "content": {"requirementId": "PEF-01", "declaredKind": "scope_declaration"}}),
                json!({"type": "methodEvidence", "value": {"studyId": U1, "requirementId": "PEF-01", "declaredKind": "scope_declaration"}}),
            ),
            (
                json!({"requestId": U1, "operation": "method.evidence.read", "evidenceId": U1}),
                json!({"type": "methodEvidence", "value": {"evidenceId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "task.read", "studyId": U1, "resource": {"type": "methodAssessment", "id": U2}}),
                json!({"type": "task", "value": {"studyId": U1, "resource": {"type": "methodAssessment", "id": U2}}}),
            ),
            (
                json!({"requestId": U1, "operation": "study.resources.list", "studyId": U1, "kind": "methodAssessment", "limit": 2}),
                json!({"type": "resourcePage", "studyId": U1, "kind": "methodAssessment", "items": []}),
            ),
            (
                json!({"requestId": U1, "operation": "artifact.read", "studyId": U1, "artifactRef": {"id": "a", "byteSize": 1}}),
                json!({"type": "artifact", "studyId": U1, "artifactRef": {"id": "a", "byteSize": 1}, "bytes": "YQ=="}),
            ),
            (
                json!({"requestId": U1, "operation": "report.create", "studyId": U1, "parentReportRevisionId": null, "runIds": [], "methodAssessmentIds": [], "templateId": "t"}),
                json!({"type": "reportRevision", "value": {"studyId": U1, "parentReportRevisionId": null, "revision": 1, "status": "draft", "runIds": [], "methodAssessmentIds": [], "templateId": "t"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.save", "target": {"id": U1, "expectedRevision": 1}}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "draft"}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.freeze", "target": {"id": U1, "expectedRevision": 1}, "expectedContentHash": h('a')}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1, "revision": 2, "status": "frozen", "contentHash": h('a')}}),
            ),
            (
                json!({"requestId": U1, "operation": "report.read", "reportRevisionId": U1}),
                json!({"type": "reportRevision", "value": {"reportRevisionId": U1}}),
            ),
            (
                json!({"requestId": U1, "operation": "export.download", "exportId": "e1"}),
                json!({"type": "exportDownload", "export": {"exportId": "e1", "bundleRef": {"byteSize": 1}}, "bytes": "YQ=="}),
            ),
            (
                json!({"requestId": U1, "operation": "share.download", "shareId": "s1"}),
                json!({"type": "download", "share": {"shareId": "s1", "bundleRef": {"byteSize": 1}}, "bytes": "YQ=="}),
            ),
            (
                json!({"requestId": U1, "operation": "export.read", "exportId": "e1"}),
                json!({"type": "export", "value": {"exportId": "e1"}}),
            ),
        ] {
            validate_response_for_request(
                StudyApiVersion::V6,
                &req,
                &ok_resp(StudyApiVersion::V6, data),
            )
            .unwrap();
        }
        assert!(
            validate_response_for_request(
                StudyApiVersion::V6,
                &json!({"requestId": U1, "operation": "unknown"}),
                &ok_resp(StudyApiVersion::V6, json!({}))
            )
            .is_err()
        );

        // validate_v6_response_content_for_request
        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let m_cfg = fx["view"]["methodAssessment"]["config"].clone();
        let m_hash = method_config_hash(&m_cfg).unwrap();
        let ma_req = json!({"requestId": U1, "operation": "method.assessment.request", "studyId": U1, "profileId": "p", "configHash": m_hash, "config": m_cfg});
        validate_v6_response_content_for_request(
            &ma_req,
            &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": false}),
        )
        .unwrap();
        let mut ma_req_bad = ma_req.clone();
        ma_req_bad["configHash"] = json!(h('0'));
        assert!(
            validate_v6_response_content_for_request(
                &ma_req_bad,
                &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": false})
            )
            .is_err()
        );
        let good_ev = json!({
            "schemaVersion": "lca.study-method-evidence.v1",
            "requirementId": "PEF-01",
            "declaredKind": "sourceRecord",
            "title": "Evidence title",
            "statement": "Detailed evidence statement",
            "citations": []
        });
        let ev_hash = method_evidence_hash(&good_ev).unwrap();
        let ev_len = canonical_bytes(&good_ev).unwrap().len() as u64;
        let ev_req = json!({"requestId": U1, "operation": "method.evidence.create", "studyId": U1, "content": good_ev});
        validate_v6_response_content_for_request(&ev_req, &ok_resp(StudyApiVersion::V6, json!({
            "type": "methodEvidence",
            "value": { "studyId": U1, "requirementId": "PEF-01", "declaredKind": "sourceRecord", "artifactRef": { "contentHash": ev_hash, "byteSize": ev_len } }
        }))).unwrap();
        assert!(validate_v6_response_content_for_request(&ev_req, &ok_resp(StudyApiVersion::V6, json!({
            "type": "methodEvidence",
            "value": { "studyId": U1, "requirementId": "PEF-01", "declaredKind": "sourceRecord", "artifactRef": { "contentHash": h('0'), "byteSize": ev_len } }
        }))).is_err());

        // Real Ed25519 signing + bundle parsing + export verification + view bindings
        let kp = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(kp.as_ref()).unwrap();
        let mut spki_der = Vec::from(ED25519_SPKI_PREFIX);
        spki_der.extend_from_slice(kp.public_key().as_ref());
        let spki_b64u = base64_url_encode(&spki_der);

        let sign_bundle = |manifest: &Value, html: &[u8], proj: &[u8], bundle_sv: &str| {
            let mbytes = canonical_bytes(manifest).unwrap();
            let signed = domain_bytes(EXPORT_SIGNATURE_DOMAIN, manifest).unwrap();
            let sig = kp.sign(&signed);
            let receipt = json!({
                "schemaVersion": EXPORT_RECEIPT_SCHEMA,
                "keyId": "k1",
                "algorithm": "Ed25519",
                "manifestHash": sha256_hex(&signed),
                "signature": base64_url_encode(sig.as_ref()),
            });
            let bundle = json!({
                "schemaVersion": bundle_sv,
                "manifestBase64": base64_std_encode(&mbytes),
                "receipt": receipt,
                "files": [
                    { "path": "report.html", "encoding": "base64", "bytes": base64_std_encode(html) },
                    { "path": "projection.json", "encoding": "base64", "bytes": base64_std_encode(proj) },
                ]
            });
            (mbytes, receipt, canonical_bytes(&bundle).unwrap())
        };

        let make_manifest = |sv: &str,
                             rver: &str,
                             vmver: &str,
                             html: &[u8],
                             proj: &[u8],
                             fin: Option<Value>| {
            let mut m = json!({
                "schemaVersion": sv,
                "issuerId": "iss-1",
                "exportId": "exp-1",
                "studyId": U1,
                "reportRevisionId": U2,
                "reportContentHash": h('a'),
                "actorId": "act-1",
                "clientId": "cli-1",
                "grantEpoch": 1,
                "policyId": "lca.study-report-disclosure.v1",
                "disclosureContextHash": h('e'),
                "generatedAt": T0,
                "validitySnapshot": { "status": "current", "checkedAt": T0, "reasonCodes": [] },
                "reviewIds": if fin.as_ref().is_some_and(|f| !f["acceptedReviewIds"].as_array().unwrap().is_empty()) { json!(["rev-1"]) } else { json!([]) },
                "renderer": { "version": rver, "viewModelVersion": vmver, "artifactHash": h('1') },
                "files": [
                    { "path": "report.html", "mediaType": "text/html", "sha256": sha256_hex(html), "byteSize": html.len() },
                    { "path": "projection.json", "mediaType": "application/json", "sha256": sha256_hex(proj), "byteSize": proj.len() },
                ]
            });
            if let Some(f) = fin {
                m["finalization"] = f;
            }
            m
        };

        let html = b"<html/>";
        let v1_proj = canonical_bytes(&sample_v1_view(false, false)).unwrap();
        let m1 = make_manifest(
            "lca.study-export-manifest.v1",
            "1.0.0",
            "lca.study-report-view.v1",
            html,
            &v1_proj,
            None,
        );
        let (m1_bytes, r1, b1_bytes) =
            sign_bundle(&m1, html, &v1_proj, "lca.study-export-bundle.v1");
        let parsed_b1 = parse_export_bundle(StudyApiVersion::V3, &b1_bytes).unwrap();
        assert_eq!(parsed_b1.manifest_bytes, m1_bytes);
        assert!(canonical_receipt_bytes(&r1).is_ok());

        let anchor = json!({
            "issuerId": "iss-1",
            "keyId": "k1",
            "publicKeySpki": spki_b64u,
            "validFrom": "2026-01-01T00:00:00Z",
            "validUntil": "2027-01-01T00:00:00Z",
            "rendererArtifactHashes": [h('1')]
        });
        let expected = ExportExpected {
            issuer_id: "iss-1".to_string(),
            export_id: "exp-1".to_string(),
            study_id: U1.to_string(),
            report_revision_id: U2.to_string(),
            report_content_hash: h('a'),
        };
        verify_versioned_export(
            StudyApiVersion::V3,
            &m1_bytes,
            &r1,
            &parsed_b1.files,
            std::slice::from_ref(&anchor),
            &expected,
        )
        .unwrap();
        validate_export_view_bindings(&sample_v1_view(false, false), &m1).unwrap();

        // Finalized v2 manifest (reviewed & unreviewed)
        let v2_proj = canonical_bytes(&sample_v1_view(true, true)).unwrap();
        let fin_rev = json!({
            "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
            "finalizationId": "fin-1", "actorId": U1,
            "profileId": "lca.study-report-internal-review.v1",
            "expectedReviewStateHash": h('f'),
            "acceptedReviewIds": ["rev-1"], "finalizedAt": T0
        });
        let m2 = make_manifest(
            "lca.study-export-manifest.v2",
            "1.0.0",
            "lca.study-report-view.v1",
            html,
            &v2_proj,
            Some(fin_rev),
        );
        let (m2_bytes, r2, b2_bytes) =
            sign_bundle(&m2, html, &v2_proj, "lca.study-export-bundle.v2");
        let parsed_b2 = parse_export_bundle(StudyApiVersion::V4, &b2_bytes).unwrap();
        verify_versioned_export(
            StudyApiVersion::V4,
            &m2_bytes,
            &r2,
            &parsed_b2.files,
            std::slice::from_ref(&anchor),
            &expected,
        )
        .unwrap();

        let mut v2_unrev_view = sample_v1_view(true, false);
        v2_unrev_view["schemaVersion"] = json!("lca.study-report-view.v2");
        v2_unrev_view["rendererVersion"] = json!("2.0.0");
        v2_unrev_view["facts"][0]["reasonCodes"] = json!([]);
        let v3_proj = canonical_bytes(&v2_unrev_view).unwrap();
        let fin_unrev = json!({
            "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
            "finalizationId": "fin-2", "actorId": U1,
            "profileId": "lca.study-report-unreviewed.v1",
            "expectedReviewStateHash": h('f'),
            "acceptedReviewIds": [], "finalizedAt": T0
        });
        let m3 = make_manifest(
            "lca.study-export-manifest.v3",
            "2.0.0",
            "lca.study-report-view.v2",
            html,
            &v3_proj,
            Some(fin_unrev),
        );
        let (m3_bytes, r3, b3_bytes) =
            sign_bundle(&m3, html, &v3_proj, "lca.study-export-bundle.v3");
        let parsed_b3 = parse_export_bundle(StudyApiVersion::V5, &b3_bytes).unwrap();
        verify_versioned_export(
            StudyApiVersion::V5,
            &m3_bytes,
            &r3,
            &parsed_b3.files,
            std::slice::from_ref(&anchor),
            &expected,
        )
        .unwrap();

        // Error branches of export receipt / bundle / anchor / manifest / bindings / verify
        assert!(validate_export_receipt(&json!(1)).is_err());
        assert!(validate_export_receipt(&json!({})).is_err());
        assert!(validate_export_receipt(&json!({"schemaVersion": "x", "manifestHash": h('a'), "keyId": "k", "algorithm": "Ed25519", "signature": "A".repeat(86)})).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V2, &b1_bytes).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V3, &b2_bytes).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, b"1").is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, b"{}").is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": "YQ==", "receipt": r1, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [1, 2], "manifestBase64": "YQ==", "receipt": r1, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [{}, {}], "manifestBase64": "YQ==", "receipt": r1, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [{"bytes": "YQ==", "encoding": "hex", "path": "report.html"}, {"bytes": "YQ==", "encoding": "base64", "path": "projection.json"}], "manifestBase64": "YQ==", "receipt": r1, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(validate_export_trust_anchor(&json!(1)).is_err());
        assert!(validate_export_trust_anchor(&json!({})).is_err());
        assert!(validate_export_trust_anchor(&json!({"issuerId": "", "keyId": "k1", "publicKeySpki": "x", "validFrom": T0, "validUntil": T1, "rendererArtifactHashes": [h('1')]})).is_err());
        assert!(validate_export_manifest(&json!(1), "lca.study-export-manifest.v1").is_err());
        assert!(validate_export_manifest(&json!({}), "lca.study-export-manifest.v1").is_err());
        let mut m1_bad = m1.clone();
        m1_bad["clientId"] = json!(1);
        assert!(validate_export_manifest(&m1_bad, "lca.study-export-manifest.v1").is_err());
        let mut m1_bad2 = m1.clone();
        m1_bad2["files"] = json!([]);
        assert!(validate_export_manifest(&m1_bad2, "lca.study-export-manifest.v1").is_err());
        let mut m1_bad3 = m1.clone();
        m1_bad3["files"][0]["path"] = json!("wrong");
        assert!(validate_export_manifest(&m1_bad3, "lca.study-export-manifest.v1").is_err());
        let mut m1_bad4 = m1.clone();
        m1_bad4["files"][0]["byteSize"] = json!(3 * 1024 * 1024);
        m1_bad4["files"][1]["byteSize"] = json!(3 * 1024 * 1024);
        assert!(validate_export_manifest(&m1_bad4, "lca.study-export-manifest.v1").is_err());
        let mut m2_bad = m2.clone();
        m2_bad["finalization"]["profileId"] = json!("bad");
        assert!(validate_export_manifest(&m2_bad, "lca.study-export-manifest.v2").is_err());
        assert!(
            validate_export_view_bindings(&json!({}), &json!({"schemaVersion": "wrong"})).is_err()
        );
        let mut bad_v1 = sample_v1_view(true, false);
        assert!(validate_export_view_bindings(&bad_v1, &m1).is_err());
        bad_v1["report"]["studyId"] = json!("other");
        assert!(validate_export_view_bindings(&bad_v1, &m2).is_err());

        // verify_versioned_export failure paths
        assert!(
            verify_versioned_export(
                StudyApiVersion::V2,
                &m1_bytes,
                &r1,
                &parsed_b1.files,
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m2_bytes,
                &r2,
                &parsed_b2.files,
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &parsed_b1.files,
                &vec![anchor.clone(); 33],
                &expected
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &parsed_b1.files,
                &[],
                &expected
            )
            .is_err()
        );
        let mut bad_win = anchor.clone();
        bad_win["validFrom"] = json!("2027-01-01T00:00:00Z");
        bad_win["validUntil"] = json!("2028-01-01T00:00:00Z");
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &parsed_b1.files,
                &[bad_win],
                &expected
            )
            .is_err()
        );
        let mut bad_r = r1.clone();
        bad_r["manifestHash"] = json!(h('0'));
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &bad_r,
                &parsed_b1.files,
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
        let mut bad_spki = anchor.clone();
        bad_spki["publicKeySpki"] = json!(base64_url_encode(&[0u8; 44]));
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &parsed_b1.files,
                &[bad_spki],
                &expected
            )
            .is_err()
        );
        let mut bad_sig = r1.clone();
        bad_sig["signature"] = json!(base64_url_encode(&[0u8; 64]));
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &bad_sig,
                &parsed_b1.files,
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &[],
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
        let tampered_files = vec![
            ExportFile {
                path: "report.html".to_string(),
                bytes: b"tampered".to_vec(),
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: v1_proj.clone(),
            },
        ];
        assert!(
            verify_versioned_export(
                StudyApiVersion::V3,
                &m1_bytes,
                &r1,
                &tampered_files,
                std::slice::from_ref(&anchor),
                &expected
            )
            .is_err()
        );
    }

    #[test]
    fn study_contract_remaining_branch_coverage() {
        // RFC3339 individual field failures & zero decimal
        for s in [
            "2025-xx-01T00:00:00Z",
            "2025-01-xxT00:00:00Z",
            "2025-01-01Txx:00:00Z",
            "2025-01-01T00:xx:00Z",
            "2025-01-01T00:00:xxZ",
            "2025-01-01T00:00:00+01:xx",
        ] {
            assert!(parse_rfc3339_ms(s).is_none());
        }
        assert_eq!(is_finite_canonical_number("0"), Some(0.0));

        // Canonical JSON/bytes/domain errors
        assert!(canonical_json(&json!({"a": 1.5})).is_err());
        assert!(canonical_json(&json!({"a".repeat(4 * 1024 * 1024 + 1): 1})).is_err());
        assert!(canonical_bytes(&json!(1.5)).is_err());
        assert!(parse_canonical_bytes(b"1.5").is_err());
        assert!(domain_bytes("d", &json!(1.5)).is_err());

        // assert_method_fact_relations & validate_method_view remaining missing-array & non-method fact paths
        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let v3_view = fx["view"].clone();
        let base_ma = v3_view["methodAssessment"].clone();
        for mut_fn in [
            Box::new(|m: &mut Value| m["requirements"] = json!(1)) as Box<dyn Fn(&mut Value)>,
            Box::new(|m: &mut Value| m["factCatalog"] = json!(1)),
            Box::new(|m: &mut Value| m["frozenEvidence"]["methodAxes"] = json!(1)),
            Box::new(|m: &mut Value| {
                m["candidateNormalisationWeighting"]["reasonCodes"] = json!(1)
            }),
            Box::new(|m: &mut Value| m["candidateNormalisationWeighting"]["categories"] = json!(1)),
            Box::new(|m: &mut Value| m["categories"][0]["methodRef"] = json!(1.5)),
            Box::new(|m: &mut Value| m["factCatalog"][0]["factId"] = json!(1)),
            Box::new(|m: &mut Value| {
                m["factCatalog"][57]["context"]["primaryMethods"][0] = json!(1.5)
            }),
        ] {
            let mut copy = base_ma.clone();
            mut_fn(&mut copy);
            assert!(assert_method_fact_relations(&copy).is_err());
        }
        // validate_method_view with > 2MB total (using valid facts or assumptions), failing assert_method_fact_relations, and a non-methodAssessmentFacts fact
        let mut mv_non_ma = v3_view.clone();
        let rid = mv_non_ma["runs"][0]["runId"].clone();
        mv_non_ma["facts"].as_array_mut().unwrap().push(json!({
            "factId": "extra-run",
            "label": "Extra",
            "runIds": [rid],
            "methodRef": null,
            "canonicalValue": "1",
            "unit": "kg",
            "coverage": "complete",
            "reasonCodes": [],
            "provenance": { "type": "runResult", "id": "rr-1", "contentHash": h('a') }
        }));
        validate_method_view(&mv_non_ma).unwrap();
        let mut mv_bad_ma = v3_view.clone();
        mv_bad_ma["methodAssessment"]["categories"][0]["name"] = json!("Wrong Name");
        assert!(validate_method_view(&mv_bad_ma).is_err());
        let mut mv_huge = v3_view.clone();
        mv_huge["assumptions"] = json!(vec!["a".repeat(4096); 256]);
        mv_huge["cutoffs"] = json!(vec!["c".repeat(4096); 256]);
        assert!(validate_method_view(&mv_huge).is_err());

        // Review request & record refinements remaining branches
        assert!(!validate_review_request_refinements(
            json!({"operation": "comment.append", "text": "a>b"})
                .as_object()
                .unwrap()
        ));
        assert!(!validate_review_record_refinements(
            &json!({"authorityKind": "delegated", "clientId": "c1", "delegationId": null, "comment": "ok"}),
            "review",
            "",
            "",
            ""
        ));

        // parse_request semantic refinements across V2/V3/V5/V6
        let v2_scen_req = json!({
            "schemaVersion": STUDY_API_V2,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "scenario.create",
            "studyRevisionId": U2,
            "parentScenarioRevisionId": null,
            "overrides": [
                { "path": "/instances/p1/exchanges/e1/amount", "value": 1 },
                { "path": "/instances/p1/exchanges/e1/amount", "value": 2 }
            ]
        });
        assert!(parse_request(StudyApiVersion::V2, &v2_scen_req).is_err());
        let v2_prep_ok = json!({
            "schemaVersion": STUDY_API_V2,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "model.prepare",
            "studyId": U1,
            "source": { "type": "modelSourceSnapshot", "snapshotId": "snap-1", "contentHash": h('a'), "digestScope": "artifact_bytes_sha256" },
            "profileId": "p1",
            "calculationContractRef": calc_ref(),
            "methodRefs": [{ "type": "datasetRevision", "datasetType": "lciamethod", "id": "m1", "version": "01.00.000" }]
        });
        assert!(parse_request(StudyApiVersion::V2, &v2_prep_ok).is_ok());
        let v2_an_req = json!({
            "schemaVersion": STUDY_API_V2,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "analysis.request",
            "profileId": "p1",
            "runIds": [U1],
            "configHash": h('a')
        });
        assert!(parse_request(StudyApiVersion::V2, &v2_an_req).is_ok());

        let v3_an_ok = json!({
            "schemaVersion": STUDY_API_V3,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "analysis.request",
            "studyId": U1,
            "profileId": "lca.study-analysis-explicit-v1",
            "configHash": h('a'),
            "config": { "schemaVersion": "lca.study-analysis-config.v1", "kind": "contribution", "runIds": [U1] }
        });
        assert!(parse_request(StudyApiVersion::V3, &v3_an_ok).is_ok());
        let v3_rep_bad = json!({
            "schemaVersion": STUDY_API_V3,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "report.create",
            "studyId": U1,
            "parentReportRevisionId": null,
            "templateId": "lca.study-report.v1",
            "runIds": [U1],
            "analysisIds": [U2],
            "content": {
                "schemaVersion": "lca.study-report-draft.v1",
                "title": "http://bad",
                "claims": [{ "claimId": "c1", "bundleRef": ref_obj("analysisFacts", "lca.study-analysis-facts.v1", 10), "factId": "f1", "canonicalValue": "1", "unit": "kg", "display": { "style": "exact" } }],
                "sections": [], "tables": [], "charts": [], "additionalLimitations": []
            }
        });
        assert!(parse_request(StudyApiVersion::V3, &v3_rep_bad).is_err());

        let v5_oat_req = json!({
            "schemaVersion": STUDY_API_V5,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "analysis.request",
            "studyId": U1,
            "profileId": "lca.study-sensitivity-oat.v1",
            "configHash": h('a'),
            "config": {
                "schemaVersion": "lca.study-analysis-config.v2",
                "kind": "sensitivityOat",
                "baselineRunId": U1,
                "parameters": [{ "path": "/instances/p1/exchanges/e1/amount", "unit": "kg", "baselineAmount": "10", "low": "5", "high": "15" }]
            }
        });
        assert!(parse_request(StudyApiVersion::V5, &v5_oat_req).is_ok());
        let v5_unc_req = json!({
            "schemaVersion": STUDY_API_V5,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "analysis.request",
            "studyId": U1,
            "profileId": "lca.study-uncertainty-bounded.v1",
            "configHash": h('a'),
            "config": {
                "schemaVersion": "lca.study-analysis-config.v2",
                "kind": "uncertainty",
                "baselineRunId": U1,
                "parameters": [{ "path": "/instances/p1/exchanges/e1/amount", "unit": "kg", "baselineAmount": "10", "low": "5", "high": "15" }],
                "design": { "kind": "jointEmpirical", "rows": [["6"], ["14"]] },
                "sampleCount": 10,
                "seedHex": h('a'),
                "generator": "study.uncertainty.hmac-drbg-sha256.v1"
            }
        });
        assert!(parse_request(StudyApiVersion::V5, &v5_unc_req).is_ok());
        let v5_art_req = json!({
            "schemaVersion": STUDY_API_V5,
            "requestId": U1,
            "operation": "artifact.read",
            "studyId": U1,
            "artifactRef": ref_obj("analysisFacts", "lca.study-analysis-facts.v2", 10)
        });
        assert!(parse_request(StudyApiVersion::V5, &v5_art_req).is_ok());
        let v5_rep_ok = json!({
            "schemaVersion": STUDY_API_V5,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "report.create",
            "studyId": U1,
            "parentReportRevisionId": null,
            "templateId": "lca.study-report.v2",
            "runIds": [U1],
            "analysisIds": [U2],
            "content": {
                "schemaVersion": "lca.study-report-draft.v2",
                "title": "Valid",
                "claims": [{ "claimId": "c1", "bundleRef": ref_obj("analysisFacts", "lca.study-analysis-facts.v2", 10), "factId": "f1", "canonicalValue": "1", "unit": "kg", "display": { "style": "exact" } }],
                "sections": [], "tables": [], "charts": [], "additionalLimitations": []
            }
        });
        assert!(parse_request(StudyApiVersion::V5, &v5_rep_ok).is_ok());

        let v6_ev_req = json!({
            "schemaVersion": STUDY_API_V6,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "method.evidence.create",
            "studyId": U1,
            "content": {
                "schemaVersion": "lca.study-method-evidence.v1",
                "requirementId": "PEF-01",
                "declaredKind": "sourceRecord",
                "title": "Title",
                "statement": "Statement",
                "citations": []
            }
        });
        assert!(parse_request(StudyApiVersion::V6, &v6_ev_req).is_ok());
        let v6_rep_ok = json!({
            "schemaVersion": STUDY_API_V6,
            "requestId": U1,
            "idempotencyKey": "k1",
            "operation": "report.create",
            "studyId": U1,
            "parentReportRevisionId": null,
            "templateId": "lca.study-method-report.v1",
            "runIds": [U1],
            "methodAssessmentIds": [U2],
            "content": {
                "schemaVersion": "lca.study-method-report-draft.v1",
                "title": "Valid",
                "claims": [{ "claimId": "c1", "bundleRef": { "type": "methodAssessmentFacts", "id": U1, "schemaVersion": "lca.study-method-assessment-facts.v1", "mediaType": "application/json", "contentHash": h('a'), "digestScope": "artifact_bytes_sha256", "byteSize": 10 }, "factId": "f1", "canonicalValue": "1", "unit": "kg", "display": { "style": "exact" } }],
                "sections": [], "tables": [], "charts": [], "additionalLimitations": []
            }
        });
        assert!(parse_request(StudyApiVersion::V6, &v6_rep_ok).is_ok());

        // parse_response ok=true across V2..V6
        let v2_cap_resp = json!({
            "schemaVersion": STUDY_API_V2, "requestId": U1, "ok": true,
            "data": {
                "type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read"],
                "profiles": [{ "profileId": "p1", "calculationContractRef": calc_ref() }]
            }
        });
        assert!(parse_response(StudyApiVersion::V2, &v2_cap_resp).is_ok());
        let mut v2_cap_dup = v2_cap_resp.clone();
        v2_cap_dup["data"]["operations"] = json!(["capability.read", "capability.read"]);
        assert!(parse_response(StudyApiVersion::V2, &v2_cap_dup).is_err());
        let v2_art_resp = json!({
            "schemaVersion": STUDY_API_V2, "requestId": U1, "ok": true,
            "data": { "type": "artifact", "studyId": U1, "artifactRef": ref_obj("runResult", "lca.study-run-result.v1", 1), "encoding": "base64", "bytes": "YQ==" }
        });
        assert!(parse_response(StudyApiVersion::V2, &v2_art_resp).is_ok());
        let v2_page_resp = json!({
            "schemaVersion": STUDY_API_V2, "requestId": U1, "ok": true,
            "data": { "type": "studyPage", "items": [], "nextCursor": null }
        });
        assert!(parse_response(StudyApiVersion::V2, &v2_page_resp).is_ok());

        let v3_an_val = json!({
            "analysisId": U1, "studyId": U2, "profileId": "lca.study-analysis-explicit-v1",
            "configHash": h('a'),
            "config": { "schemaVersion": "lca.study-analysis-config.v1", "kind": "contribution", "runIds": [U1] },
            "execution": { "jobId": "job-1", "status": "queued" },
            "comparability": { "status": "not_assessed", "reasonCodes": [] },
            "factsRef": null
        });
        let v3_fact_ref = ref_obj("analysisFacts", "lca.study-analysis-facts.v1", 10);
        let v3_rep_val = json!({
            "reportRevisionId": U1, "studyId": U2, "parentReportRevisionId": null, "authorId": U1,
            "revision": 1, "status": "draft", "contentHash": h('a'),
            "runIds": [U1], "analysisIds": [], "factsRefs": [v3_fact_ref],
            "contentRef": ref_obj("reportContent", "lca.study-report-content.v1", 10),
            "templateId": "lca.study-report.v1",
            "finalization": { "status": "not_finalized", "profileId": "lca.study-report-unreviewed.v1", "reviewRequirement": "none", "finalizedAt": null, "reviewIds": [] },
            "validitySnapshot": { "status": "current", "checkedAt": T0, "reasonCodes": [] }
        });
        let v3_exp_val = json!({
            "exportId": U1, "studyId": U2, "reportRevisionId": U1, "reportContentHash": h('a'),
            "status": "ready", "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10),
            "grantEpoch": 1, "factsRefs": [v3_fact_ref],
            "rendererVersion": "1.0.0", "viewModelVersion": "lca.study-report-view.v1",
            "resourcesRef": ref_obj("renderResources", "lca.study-export-manifest.v1", 10),
            "actorId": U1, "policyId": "lca.study-report-disclosure.v1",
            "disclosureContextHash": h('b'), "disclosureDecision": "allowed",
            "generatedAt": T0,
            "validitySnapshot": { "status": "current", "checkedAt": T0, "reasonCodes": [] },
            "reviewIds": [],
            "receipt": { "schemaVersion": EXPORT_RECEIPT_SCHEMA, "keyId": "k1", "algorithm": "Ed25519", "manifestHash": h('c'), "signature": "A".repeat(86) },
            "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v1", 10)
        });
        for data in [
            json!({"type": "analysis", "value": v3_an_val}),
            json!({"type": "reportRevision", "value": v3_rep_val}),
            json!({"type": "export", "value": v3_exp_val}),
            json!({"type": "artifact", "studyId": U1, "artifactRef": ref_obj("analysisFacts", "lca.study-analysis-facts.v1", 1), "encoding": "base64", "bytes": "YQ=="}),
            json!({"type": "resourcePage", "studyId": U2, "kind": "analysis", "items": [{"type": "analysis", "value": v3_an_val}], "nextCursor": null}),
            json!({"type": "capabilities", "contractVersion": "3.0.0", "runtimeEnabled": true, "operations": ["capability.read"], "analysisProfiles": [], "reportTemplates": []}),
        ] {
            assert!(
                parse_response(StudyApiVersion::V3, &json!({"schemaVersion": STUDY_API_V3, "requestId": U1, "ok": true, "data": data})).is_ok(),
                "v3 failed for {}",
                data["type"]
            );
        }
        assert!(parse_response(StudyApiVersion::V4, &json!({"schemaVersion": STUDY_API_V4, "requestId": U1, "ok": true, "data": {"type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": false, "operations": ["capability.read"], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}})).is_ok());
        assert!(parse_response(StudyApiVersion::V5, &json!({"schemaVersion": STUDY_API_V5, "requestId": U1, "ok": true, "data": {"type": "capabilities", "contractVersion": "5.0.0", "runtimeEnabled": false, "operations": ["capability.read"], "analysisProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}})).is_ok());
        assert!(parse_response(StudyApiVersion::V6, &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": true, "data": {"type": "capabilities", "contractVersion": "6.0.0", "runtimeEnabled": false, "operations": ["capability.read"], "methodProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": [], "limits": {"maxEvidenceRefs": 16, "maxSelectedFactorRecords": 10, "maxFactsBytes": 4194304, "maxProjectionBytes": 2000000}}})).is_ok());

        // Selection & V6 content error branches
        assert!(validate_review_selection(
            StudyApiVersion::V6,
            &json!({"operation": "export.request", "reportRevisionId": U2, "expectedContentHash": h('a'), "finalizationId": "f1", "expectedReviewStateHash": h('b')}),
            &json!({"type": "export", "value": {"reportRevisionId": U2, "reportContentHash": h('a'), "finalization": {"finalizationId": "f1", "reportContentHash": h('a'), "expectedReviewStateHash": h('b')}}})
        ));
        assert!(validate_v2_selection(
            "scenario.save",
            &json!({"overrides": [], "target": {"type": "scenarioRevision", "id": U1}}),
            &json!({"type": "scenarioRevision", "value": {"scenarioRevisionId": U1, "overrides": [], "status": "draft", "modelPreparationId": null, "effectiveModelRef": null}}),
            "scenarioRevision"
        ));
        validate_v6_response_content_for_request(&json!({"requestId": U1, "operation": "capability.read"}), &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": true, "data": {"type": "capabilities"}})).unwrap();
        assert!(
            validate_v6_response_content_for_request(
                &json!({"requestId": U1, "operation": "capability.read"}),
                &json!({"schemaVersion": "wrong", "requestId": U1})
            )
            .is_err()
        );
        assert!(
            validate_v6_response_content_for_request(
                &json!({"requestId": U1, "operation": "method.assessment.request", "config": {}}),
                &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": false})
            )
            .is_err()
        );
        assert!(validate_v6_response_content_for_request(&json!({"requestId": U1, "operation": "method.evidence.create", "studyId": U1, "content": {"requirementId": "PEF-01", "declaredKind": "sourceRecord"}}), &json!({"schemaVersion": STUDY_API_V6, "requestId": U1, "ok": true, "data": {"type": "methodEvidence", "value": {"studyId": U1, "requirementId": "PEF-01", "declaredKind": "sourceRecord"}}})).is_err());

        // Export receipt/bundle/anchor/manifest/bindings/verify remaining error branches + V6 v4 export
        assert!(canonical_receipt_bytes(&json!(1)).is_err());
        assert!(validate_export_receipt(&json!({"schemaVersion": EXPORT_RECEIPT_SCHEMA, "manifestHash": h('a'), "keyId": "k", "algorithm": "Ed25519", "signature": 1})).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, b"not-json").is_err());
        assert!(
            parse_export_bundle(
                StudyApiVersion::V6,
                &canonical_bytes(&json!({"a": 1, "b": 2, "c": 3, "d": 4})).unwrap()
            )
            .is_err()
        );
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": 1, "receipt": {}, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": "A".repeat(262_148), "receipt": {}, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": "bad", "receipt": {}, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": "YQ==", "receipt": {}, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());

        let kp = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(kp.as_ref()).unwrap();
        let mut spki_der = Vec::from(ED25519_SPKI_PREFIX);
        spki_der.extend_from_slice(kp.public_key().as_ref());
        let spki_b64u = base64_url_encode(&spki_der);
        let v3_proj = canonical_bytes(&v3_view).unwrap();
        let html = b"<html/>";
        let m4 = json!({
            "schemaVersion": "lca.study-export-manifest.v4",
            "issuerId": "iss-1",
            "exportId": "exp-1",
            "studyId": v3_view["report"]["studyId"],
            "reportRevisionId": v3_view["report"]["reportRevisionId"],
            "reportContentHash": v3_view["report"]["contentHash"],
            "actorId": "act-1",
            "clientId": null,
            "grantEpoch": 1,
            "policyId": "lca.study-report-disclosure.v1",
            "disclosureContextHash": h('e'),
            "generatedAt": v3_view["report"]["generatedAt"],
            "validitySnapshot": { "status": v3_view["snapshot"]["validity"], "checkedAt": v3_view["snapshot"]["checkedAt"], "reasonCodes": ["rc-1"] },
            "reviewIds": v3_view["snapshot"]["reviewIds"],
            "finalization": {
                "studyId": v3_view["report"]["studyId"],
                "reportRevisionId": v3_view["report"]["reportRevisionId"],
                "reportContentHash": v3_view["report"]["contentHash"],
                "finalizationId": "fin-4",
                "actorId": U1,
                "profileId": "lca.study-report-unreviewed.v1",
                "expectedReviewStateHash": h('f'),
                "acceptedReviewIds": v3_view["snapshot"]["reviewIds"],
                "finalizedAt": v3_view["report"]["generatedAt"]
            },
            "renderer": { "version": "3.0.0", "viewModelVersion": "lca.study-report-view.v3", "artifactHash": h('3') },
            "files": [
                { "path": "report.html", "mediaType": "text/html", "sha256": sha256_hex(html), "byteSize": html.len() },
                { "path": "projection.json", "mediaType": "application/json", "sha256": sha256_hex(&v3_proj), "byteSize": v3_proj.len() },
            ]
        });
        let m4_bytes = canonical_bytes(&m4).unwrap();
        let signed4 = domain_bytes(EXPORT_SIGNATURE_DOMAIN, &m4).unwrap();
        let r4 = json!({
            "schemaVersion": EXPORT_RECEIPT_SCHEMA,
            "keyId": "k1",
            "algorithm": "Ed25519",
            "manifestHash": sha256_hex(&signed4),
            "signature": base64_url_encode(kp.sign(&signed4).as_ref()),
        });
        let anchor4 = json!({
            "issuerId": "iss-1",
            "keyId": "k1",
            "publicKeySpki": spki_b64u,
            "validFrom": "2026-01-01T00:00:00Z",
            "validUntil": "2027-01-01T00:00:00Z",
            "rendererArtifactHashes": [h('3')]
        });
        let other_anchor = json!({
            "issuerId": "other-iss",
            "keyId": "k2",
            "publicKeySpki": spki_b64u,
            "validFrom": "2026-01-01T00:00:00Z",
            "validUntil": "2027-01-01T00:00:00Z",
            "rendererArtifactHashes": [h('3')]
        });
        let exp4 = ExportExpected {
            issuer_id: "iss-1".to_string(),
            export_id: "exp-1".to_string(),
            study_id: v3_view["report"]["studyId"].as_str().unwrap().to_string(),
            report_revision_id: v3_view["report"]["reportRevisionId"]
                .as_str()
                .unwrap()
                .to_string(),
            report_content_hash: v3_view["report"]["contentHash"]
                .as_str()
                .unwrap()
                .to_string(),
        };
        let files4 = vec![
            ExportFile {
                path: "report.html".to_string(),
                bytes: html.to_vec(),
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: v3_proj.clone(),
            },
        ];
        // V6 verify v4 manifest succeeds (note fixture has finalization: not_finalized -> update view snapshot so bindings pass!)
        let mut v3_fin = v3_view.clone();
        v3_fin["snapshot"]["finalization"] = json!("finalized");
        let v3_fin_proj = canonical_bytes(&v3_fin).unwrap();
        let mut m4_fin = m4.clone();
        m4_fin["files"][1]["sha256"] = json!(sha256_hex(&v3_fin_proj));
        m4_fin["files"][1]["byteSize"] = json!(v3_fin_proj.len());
        let m4_fin_bytes = canonical_bytes(&m4_fin).unwrap();
        let signed4_fin = domain_bytes(EXPORT_SIGNATURE_DOMAIN, &m4_fin).unwrap();
        let r4_fin = json!({
            "schemaVersion": EXPORT_RECEIPT_SCHEMA,
            "keyId": "k1",
            "algorithm": "Ed25519",
            "manifestHash": sha256_hex(&signed4_fin),
            "signature": base64_url_encode(kp.sign(&signed4_fin).as_ref()),
        });
        let files4_fin = vec![
            ExportFile {
                path: "report.html".to_string(),
                bytes: html.to_vec(),
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: v3_fin_proj.clone(),
            },
        ];
        verify_versioned_export(
            StudyApiVersion::V6,
            &m4_fin_bytes,
            &r4_fin,
            &files4_fin,
            &[other_anchor.clone(), anchor4.clone()],
            &exp4,
        )
        .unwrap();
        // Verify fails when projection view bindings fail (original unfinalized v3_proj against m4)
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_bytes,
                &r4,
                &files4,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );

        // Remaining bundle / anchor / manifest / bindings / verify failure checks
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": 1, "manifestBase64": "YQ==", "receipt": r4, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [{"bytes": "YQ==", "encoding": "base64", "path": 1}, {"bytes": "YQ==", "encoding": "base64", "path": "projection.json"}], "manifestBase64": "YQ==", "receipt": r4, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [{"bytes": 1, "encoding": "base64", "path": "report.html"}, {"bytes": "YQ==", "encoding": "base64", "path": "projection.json"}], "manifestBase64": "YQ==", "receipt": r4, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [{"bytes": "bad", "encoding": "base64", "path": "report.html"}, {"bytes": "YQ==", "encoding": "base64", "path": "projection.json"}], "manifestBase64": "YQ==", "receipt": r4, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        assert!(parse_export_bundle(StudyApiVersion::V6, &canonical_bytes(&json!({"files": [], "manifestBase64": "YQ==", "other": 1, "schemaVersion": "lca.study-export-bundle.v1"})).unwrap()).is_err());
        for field in [
            "publicKeySpki",
            "validFrom",
            "validUntil",
            "rendererArtifactHashes",
        ] {
            let mut a = anchor4.clone();
            a[field] = json!(1);
            assert!(validate_export_trust_anchor(&a).is_err());
        }
        for mut_fn in [
            Box::new(|m: &mut Value| m["generatedAt"] = json!(1)) as Box<dyn Fn(&mut Value)>,
            Box::new(|m: &mut Value| m["validitySnapshot"] = json!(1)),
            Box::new(|m: &mut Value| m["reviewIds"] = json!(1)),
            Box::new(|m: &mut Value| m["renderer"] = json!(1)),
            Box::new(|m: &mut Value| m["files"] = json!(1)),
            Box::new(|m: &mut Value| m["files"][0] = json!(1)),
            Box::new(|m: &mut Value| m["files"][0]["byteSize"] = json!("bad")),
            Box::new(|m: &mut Value| m["finalization"] = json!(1)),
            Box::new(|m: &mut Value| m["finalization"]["finalizedAt"] = json!(1)),
            Box::new(|m: &mut Value| m["finalization"]["acceptedReviewIds"] = json!(1)),
            Box::new(|m: &mut Value| m["finalization"]["profileId"] = json!(1)),
        ] {
            let mut copy = m4.clone();
            mut_fn(&mut copy);
            assert!(validate_export_manifest(&copy, "lca.study-export-manifest.v4").is_err());
        }
        let mut m4_no_fin = m4.clone();
        m4_no_fin.as_object_mut().unwrap().remove("finalization");
        m4_no_fin["extra"] = json!(1);
        assert!(validate_export_manifest(&m4_no_fin, "lca.study-export-manifest.v4").is_err());
        assert!(validate_export_view_bindings(&json!({}), &json!({})).is_err());
        assert!(validate_export_view_bindings(&json!({}), &m4).is_err());
        assert!(
            validate_export_view_bindings(
                &v3_fin,
                &json!({"schemaVersion": "lca.study-export-manifest.v4"})
            )
            .is_err()
        );

        // verify_versioned_export remaining errors
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                b"{",
                &r4,
                &files4,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                b"{}",
                &r4,
                &files4,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &canonical_bytes(&json!({"schemaVersion": "lca.study-export-manifest.v4"}))
                    .unwrap(),
                &r4,
                &files4,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_fin_bytes,
                &json!({}),
                &files4_fin,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_fin_bytes,
                &r4_fin,
                &files4_fin,
                &[json!({})],
                &exp4
            )
            .is_err()
        );
        let mut bad_spki_b64 = anchor4.clone();
        bad_spki_b64["publicKeySpki"] = json!("!");
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_fin_bytes,
                &r4_fin,
                &files4_fin,
                &[bad_spki_b64],
                &exp4
            )
            .is_err()
        );
        let mut bad_sig_b64 = r4_fin.clone();
        bad_sig_b64["signature"] = json!("A".repeat(85) + "w");
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_fin_bytes,
                &bad_sig_b64,
                &files4_fin,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        let wrong_names = vec![
            ExportFile {
                path: "other.html".to_string(),
                bytes: html.to_vec(),
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: v3_fin_proj.clone(),
            },
        ];
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_fin_bytes,
                &r4_fin,
                &wrong_names,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
        // Non-canonical projection.json with matching hash/size in manifest
        let bad_proj = b"{ }";
        let mut m4_badp = m4_fin.clone();
        m4_badp["files"][1]["sha256"] = json!(sha256_hex(bad_proj));
        m4_badp["files"][1]["byteSize"] = json!(bad_proj.len());
        let m4_badp_bytes = canonical_bytes(&m4_badp).unwrap();
        let s_badp = domain_bytes(EXPORT_SIGNATURE_DOMAIN, &m4_badp).unwrap();
        let r_badp = json!({
            "schemaVersion": EXPORT_RECEIPT_SCHEMA, "keyId": "k1", "algorithm": "Ed25519",
            "manifestHash": sha256_hex(&s_badp), "signature": base64_url_encode(kp.sign(&s_badp).as_ref()),
        });
        let files_badp = vec![
            ExportFile {
                path: "report.html".to_string(),
                bytes: html.to_vec(),
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: bad_proj.to_vec(),
            },
        ];
        assert!(
            verify_versioned_export(
                StudyApiVersion::V6,
                &m4_badp_bytes,
                &r_badp,
                &files_badp,
                std::slice::from_ref(&anchor4),
                &exp4
            )
            .is_err()
        );
    }
}
