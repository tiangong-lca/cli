use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use regex::Regex;
use serde_json::{Map, Value, json};
use url::Url;

use crate::NextAction;
use crate::dataset_local::{DatasetCommandContext, list_content_references, require_content};
use crate::dataset_remote::{load_remote_dataset_exact, read_exact_flow_name_evidence_remote};
use crate::dataset_write::{build_lifecyclemodel_result_group_plan, derive_lifecyclemodel_json_tg};
use crate::envelope::{
    AppError, CommandErrorCategory, CommandResult, content_digest, format_ecma_f64,
    format_utc_iso8601, json_f64, read_command_input_from, require_json_object, require_json_text,
    resolve_path, sha256_hex, sha256_json, write_command_output,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, assert_online, build_supabase_auth_headers,
    fetch_current_user, http_request_text, require_supabase_rest_runtime, resolve_access_token,
};
use crate::tidas_exec::run_document_analysis;
use crate::validation::{
    analyze_process_semantics_for_result, dataset_identity,
    populate_generated_process_flow_names_for_result, validate_process_payload_for_result,
};

const DEFAULT_DATASET_VERSION: &str = "00.00.001";
const EPSILON: f64 = 1e-10;
const ALLOCATION_SUM_TOLERANCE: f64 = 0.001_000_000_1;
const PERC_DENOMINATOR: f64 = 100.0;
const RESIDUAL_TOLERANCE: f64 = 1e-6;
const NEGATIVE_ACTIVITY_TOLERANCE: f64 = 1e-9;
const KERNEL_COMMIT: &str = "7f30060b07330b7ba44331e2ce822e1bb1eb21e3";
const PROTOCOL_MODEL_BUNDLE: &str = "model-bundle.v1";
const STAGE_VIRTUAL_PREFIX: &str = "/__tiangong_stage__";

// =========================================================================
// 1. Pure-Rust SHA-1 (RFC 3174) for UUIDv5 + Regexes + Decimal Conflict
// =========================================================================

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (idx, h) in [h0, h1, h2, h3, h4].iter().enumerate() {
        out[idx * 4..(idx + 1) * 4].copy_from_slice(&h.to_be_bytes());
    }
    out
}

fn hex_decode_uuid_namespace(model_id: &str) -> Vec<u8> {
    let clean: String = model_id.chars().filter(|&c| c != '-').collect();
    let bytes = clean.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16);
        let lo = (bytes[i + 1] as char).to_digit(16);
        if let (Some(h), Some(l)) = (hi, lo) {
            out.push(((h << 4) | l) as u8);
            i += 2;
        } else {
            break;
        }
    }
    out
}

fn stable_id(model_id: &str, key: &Value) -> String {
    let mut input = hex_decode_uuid_namespace(model_id);
    input.extend_from_slice(serde_json::to_string(key).unwrap().as_bytes());
    let hash = sha1_digest(&input);
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn random_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn re_uuid_v1_5() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .unwrap()
    })
}

fn re_member_uuid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$").unwrap())
}

fn re_process_uuid_loose() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[0-9a-f-]{36}$").unwrap())
}

fn re_filename_identity() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^([0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12})_(\d{2}\.\d{2}\.\d{3})\.json$",
        )
        .unwrap()
    })
}

fn re_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{2}\.\d{2}\.\d{3}$").unwrap())
}

fn re_digest() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{64}$").unwrap())
}

fn re_decimal_number() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([+-]?)(\d*)(?:\.(\d*))?(?:[eE]([+-]?\d+))?$").unwrap())
}

fn re_alloc_percent() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$").unwrap())
}

fn decimal_parts(value: Option<&Value>) -> Option<(String, i128)> {
    let token = match value? {
        Value::String(s) => s.clone(),
        Value::Number(n) => format_ecma_f64(n.as_f64().unwrap()),
        _ => return None,
    };
    let caps = re_decimal_number().captures(&token)?;
    let int_part = caps.get(2).map_or("", |m| m.as_str());
    let frac_part = caps.get(3).map_or("", |m| m.as_str());
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let combined = format!("{int_part}{frac_part}");
    let digits = combined.trim_start_matches('0');
    if digits.is_empty() {
        return Some(("0".to_string(), 0));
    }
    let trimmed = digits.trim_end_matches('0');
    let exp_raw: i128 = caps
        .get(4)
        .and_then(|m| m.as_str().parse::<i128>().ok())
        .unwrap_or(0);
    let sign = if caps.get(1).map_or("", |m| m.as_str()) == "-" {
        "-"
    } else {
        ""
    };
    let exp =
        exp_raw + (digits.len() as i128) - (trimmed.len() as i128) - (frac_part.len() as i128);
    Some((format!("{sign}{trimmed}"), exp))
}

fn has_exchange_amount_conflict(exchange: &Map<String, Value>) -> bool {
    if let Some(rv) = exchange.get("referenceToVariable")
        && !rv.is_null()
        && rv.as_str().is_none_or(|s| !s.trim().is_empty())
    {
        return false;
    }
    let Some(mean) = decimal_parts(exchange.get("meanAmount")) else {
        return false;
    };
    let Some(res) = decimal_parts(exchange.get("resultingAmount")) else {
        return false;
    };
    mean != res
}

fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn js_value_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => format_ecma_f64(n.as_f64().unwrap()),
        Some(Value::Bool(b)) => b.to_string(),
        _ => "[object Object]".to_string(),
    }
}

fn scalar_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => format_ecma_f64(n.as_f64().unwrap()),
        _ => String::new(),
    }
}

fn first_non_empty<'a>(values: &[Option<&'a Value>]) -> Option<&'a str> {
    for val in values {
        if let Some(s) = val.and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn ensure_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(other) => vec![other],
    }
}

fn to_finite_number(value: Option<&Value>, field_name: &str) -> Result<f64, AppError> {
    let val = match value {
        None | Some(Value::Null) => return Ok(0.0),
        Some(Value::String(s)) if s.is_empty() => return Ok(0.0),
        Some(v) => v,
    };
    let parsed = js_number(Some(val));
    if !parsed.is_finite() {
        return Err(AppError::cli_with_details(
            "LIFECYCLEMODEL_INVALID_NUMBER",
            format!("Expected a numeric value for {field_name}."),
            2,
            json!({ "fieldName": field_name, "value": val }),
        ));
    }
    Ok(parsed)
}

fn normalize_numeric_output(value: f64) -> f64 {
    if value.abs() < EPSILON {
        return 0.0;
    }
    format!("{value:.12}").parse().unwrap()
}

fn ensure_obj_mut<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    if !parent.get(key).is_some_and(Value::is_object) {
        parent.insert(key.to_string(), Value::Object(Map::new()));
    }
    parent.get_mut(key).unwrap().as_object_mut().unwrap()
}

fn json_deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| json_deep_equal(x, y))
        }
        (Value::Object(xo), Value::Object(yo)) => {
            xo.len() == yo.len()
                && xo
                    .iter()
                    .all(|(k, v)| yo.get(k).is_some_and(|yv| json_deep_equal(v, yv)))
        }
        _ => false,
    }
}

// =========================================================================
// 2. Pure-Rust Matrix Calculation Kernel (1:1 port of platform kernel)
// =========================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExchangeDirection {
    Input,
    Output,
}

impl ExchangeDirection {
    fn as_upper(self) -> &'static str {
        match self {
            Self::Input => "INPUT",
            Self::Output => "OUTPUT",
        }
    }

    fn as_tidas(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Output => "Output",
        }
    }
}

#[derive(Clone)]
struct KernelExchange {
    internal_id: String,
    direction: ExchangeDirection,
    flow_id: String,
    amount: Option<f64>,
    allocations: Option<Value>,
    raw: Value,
}

#[derive(Clone)]
struct KernelConnection {
    upstream_index: String,
    downstream_index: String,
    output_flow_id: String,
    input_flow_id: String,
    output_flow_version: Option<String>,
    input_flow_version: Option<String>,
    edge_id: String,
}

#[derive(Clone)]
struct KernelInstanceInput {
    instance_index: String,
    node_id: Option<String>,
    process_id: String,
    process_version: String,
    exchanges: Vec<KernelExchange>,
    ref_exchange_internal_id: Option<String>,
    connections: Vec<KernelConnection>,
}

struct KernelPayload {
    ref_instance_index: String,
    target_amount: f64,
    instances: Vec<KernelInstanceInput>,
}

struct CalculationIssue {
    code: &'static str,
    allocation_reason: Option<&'static str>,
    instance_index: Option<String>,
    node_id: Option<String>,
    flow_id: Option<String>,
    exchange_internal_id: Option<String>,
    edge_id: Option<String>,
}

impl CalculationIssue {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            allocation_reason: None,
            instance_index: None,
            node_id: None,
            flow_id: None,
            exchange_internal_id: None,
            edge_id: None,
        }
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("code".to_string(), json!(self.code));
        if let Some(r) = self.allocation_reason {
            m.insert("allocationReason".to_string(), json!(r));
        }
        if let Some(ref v) = self.instance_index {
            m.insert("instanceIndex".to_string(), json!(v));
        }
        if let Some(ref v) = self.node_id {
            m.insert("nodeId".to_string(), json!(v));
        }
        if let Some(ref v) = self.flow_id {
            m.insert("flowId".to_string(), json!(v));
        }
        if let Some(ref v) = self.exchange_internal_id {
            m.insert("exchangeInternalId".to_string(), json!(v));
        }
        if let Some(ref v) = self.edge_id {
            m.insert("edgeId".to_string(), json!(v));
        }
        Value::Object(m)
    }
}

struct CalculationError {
    code: &'static str,
    issues: Vec<CalculationIssue>,
}

impl CalculationError {
    fn new(code: &'static str, issues: Vec<CalculationIssue>) -> Self {
        Self { code, issues }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AllocationShape {
    Single,
    Legacy,
    Standard,
}

#[derive(Clone)]
enum ParsedAllocation {
    None,
    LegacyShare(f64),
    Targeted(Vec<(String, f64)>),
    Invalid,
}

impl ParsedAllocation {
    fn target_fraction(&self, target: &str) -> Option<f64> {
        match self {
            Self::Targeted(entries) => entries.iter().find(|(k, _)| k == target).map(|(_, v)| *v),
            _ => None,
        }
    }
}

fn parse_perc_fraction(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => Some(n.as_f64().unwrap() / PERC_DENOMINATOR),
        Value::String(s) => {
            let mut trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Some(stripped) = trimmed.strip_suffix('%') {
                trimmed = stripped.trim();
            }
            if trimmed.is_empty() {
                return None;
            }
            let parsed = trimmed.parse::<f64>().ok()?;
            if !parsed.is_finite() {
                return None;
            }
            Some(parsed / PERC_DENOMINATOR)
        }
        _ => None,
    }
}

fn parse_exchange_allocation(
    exchange: &KernelExchange,
    valid_exchange_ids: &BTreeSet<String>,
) -> ParsedAllocation {
    let Some(alloc_obj) = exchange.allocations.as_ref().and_then(Value::as_object) else {
        return ParsedAllocation::None;
    };
    let Some(allocation) = alloc_obj.get("allocation") else {
        return ParsedAllocation::None;
    };
    if allocation.is_null() {
        return ParsedAllocation::None;
    }

    if let Some(arr) = allocation.as_array() {
        if arr.is_empty() {
            return ParsedAllocation::Invalid;
        }
        let mut entries = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(obj) = item.as_object() else {
                return ParsedAllocation::Invalid;
            };
            entries.push(obj);
        }
        let has_target = entries.iter().any(|e| {
            e.get("@internalReferenceToCoProduct")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        });
        let missing_target = entries.iter().any(|e| {
            !e.get("@internalReferenceToCoProduct")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        });
        if entries.len() == 1 && !has_target {
            return match parse_perc_fraction(entries[0].get("@allocatedFraction")) {
                Some(f) => ParsedAllocation::LegacyShare(f),
                None => ParsedAllocation::Invalid,
            };
        }
        if missing_target {
            return ParsedAllocation::Invalid;
        }
        let mut fractions: Vec<(String, f64)> = Vec::with_capacity(entries.len());
        for entry in entries {
            let target = entry
                .get("@internalReferenceToCoProduct")
                .and_then(Value::as_str)
                .unwrap()
                .trim()
                .to_string();
            if !valid_exchange_ids.contains(&target)
                || fractions.iter().any(|(existing, _)| existing == &target)
            {
                return ParsedAllocation::Invalid;
            }
            let Some(f) = parse_perc_fraction(entry.get("@allocatedFraction")) else {
                return ParsedAllocation::Invalid;
            };
            if !(0.0..=1.0).contains(&f) {
                return ParsedAllocation::Invalid;
            }
            fractions.push((target, f));
        }
        return ParsedAllocation::Targeted(fractions);
    }

    let Some(obj) = allocation.as_object() else {
        return ParsedAllocation::Invalid;
    };
    if obj.is_empty() {
        return ParsedAllocation::None;
    }
    if let Some(target_str) = obj
        .get("@internalReferenceToCoProduct")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !valid_exchange_ids.contains(target_str) {
            return ParsedAllocation::Invalid;
        }
        let Some(f) = parse_perc_fraction(obj.get("@allocatedFraction")) else {
            return ParsedAllocation::Invalid;
        };
        if !(0.0..=1.0).contains(&f) {
            return ParsedAllocation::Invalid;
        }
        return ParsedAllocation::Targeted(vec![(target_str.to_string(), f)]);
    }
    match parse_perc_fraction(obj.get("@allocatedFraction")) {
        Some(f) => ParsedAllocation::LegacyShare(f),
        None => ParsedAllocation::Invalid,
    }
}

fn validate_calculation_payload(payload: &KernelPayload) -> Result<(), CalculationError> {
    let mut issues = Vec::new();
    if payload.instances.is_empty() {
        issues.push(CalculationIssue::new("EMPTY_MODEL"));
        return Err(CalculationError::new("EMPTY_MODEL", issues));
    }

    let mut inst_by_idx: BTreeMap<&str, &KernelInstanceInput> = BTreeMap::new();
    for inst in &payload.instances {
        inst_by_idx.insert(inst.instance_index.as_str(), inst);
    }
    if !inst_by_idx.contains_key(payload.ref_instance_index.as_str()) {
        issues.push(CalculationIssue::new("INVALID_REFERENCE"));
    }
    if !payload.target_amount.is_finite() || payload.target_amount <= 0.0 {
        issues.push(CalculationIssue::new("INVALID_TARGET_AMOUNT"));
    }

    let mut providers_order: Vec<String> = Vec::new();
    let mut providers_map: BTreeMap<String, Vec<&KernelConnection>> = BTreeMap::new();
    for inst in &payload.instances {
        for conn in &inst.connections {
            let Some(downstream) = inst_by_idx.get(conn.downstream_index.as_str()) else {
                let mut iss = CalculationIssue::new("INVALID_CONNECTION");
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.edge_id = Some(conn.edge_id.clone());
                issues.push(iss);
                continue;
            };
            if !inst_by_idx.contains_key(conn.upstream_index.as_str()) {
                let mut iss = CalculationIssue::new("INVALID_CONNECTION");
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.edge_id = Some(conn.edge_id.clone());
                issues.push(iss);
                continue;
            }
            if conn.output_flow_id != conn.input_flow_id {
                let mut iss = CalculationIssue::new("INVALID_CONNECTION");
                iss.instance_index = Some(conn.downstream_index.clone());
                iss.node_id = downstream.node_id.clone();
                iss.flow_id = Some(conn.input_flow_id.clone());
                iss.edge_id = Some(conn.edge_id.clone());
                issues.push(iss);
                continue;
            }
            if let (Some(ov), Some(iv)) = (&conn.output_flow_version, &conn.input_flow_version)
                && ov != iv
            {
                let mut iss = CalculationIssue::new("INCOMPATIBLE_FLOW");
                iss.instance_index = Some(conn.downstream_index.clone());
                iss.node_id = downstream.node_id.clone();
                iss.flow_id = Some(conn.input_flow_id.clone());
                iss.edge_id = Some(conn.edge_id.clone());
                issues.push(iss);
            }
            let pkey = format!("{}\u{0000}{}", conn.downstream_index, conn.input_flow_id);
            if !providers_map.contains_key(&pkey) {
                providers_order.push(pkey.clone());
            }
            providers_map.entry(pkey).or_default().push(conn);
        }
    }

    for pkey in &providers_order {
        let conns = &providers_map[pkey];
        let distinct: BTreeSet<&str> = conns.iter().map(|c| c.upstream_index.as_str()).collect();
        if distinct.len() > 1 {
            let (down_idx, flow_id) = pkey.split_once('\u{0000}').unwrap();
            let mut iss = CalculationIssue::new("MULTIPLE_PROVIDERS");
            iss.instance_index = Some(down_idx.to_string());
            iss.node_id = inst_by_idx[down_idx].node_id.clone();
            iss.flow_id = Some(flow_id.to_string());
            iss.edge_id = Some(conns[0].edge_id.clone());
            issues.push(iss);
        }
    }

    for inst in &payload.instances {
        for ex in &inst.exchanges {
            if ex.amount.is_none() {
                let mut iss = CalculationIssue::new("INVALID_EXCHANGE_AMOUNT");
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.flow_id = Some(ex.flow_id.clone());
                iss.exchange_internal_id = Some(ex.internal_id.clone());
                issues.push(iss);
            }
        }
        let ref_ex = inst
            .ref_exchange_internal_id
            .as_deref()
            .and_then(|rid| inst.exchanges.iter().find(|e| e.internal_id == rid));
        if inst.ref_exchange_internal_id.is_none()
            || ref_ex.is_none()
            || ref_ex.and_then(|e| e.amount).is_none_or(|a| a == 0.0)
        {
            let mut iss = CalculationIssue::new("INVALID_REFERENCE_EXCHANGE");
            iss.instance_index = Some(inst.instance_index.clone());
            iss.node_id = inst.node_id.clone();
            iss.exchange_internal_id = inst.ref_exchange_internal_id.clone();
            issues.push(iss);
        }
    }

    if !issues.is_empty() {
        return Err(CalculationError::new(issues[0].code, issues));
    }
    Ok(())
}

#[derive(Clone)]
struct CompiledExchange {
    payload: KernelExchange,
    allocation: ParsedAllocation,
}

struct CompiledInstance {
    instance_index: String,
    node_id: Option<String>,
    process_id: String,
    process_version: String,
    exchanges: Vec<CompiledExchange>,
    ref_exchange_id: Option<String>,
    allocation_shape: AllocationShape,
    allocation_target_ids: Vec<String>,
    outgoing: Vec<KernelConnection>,
}

impl CompiledInstance {
    fn exchange_by_id(&self, id: &str) -> Option<&CompiledExchange> {
        self.exchanges.iter().find(|e| e.payload.internal_id == id)
    }
}

#[derive(Clone)]
struct CompiledView {
    id: String,
    instance_index: String,
    pivot_exchange_id: String,
    pivot_direction: ExchangeDirection,
    pivot_flow_id: String,
    pivot_amount: f64,
    is_reference: bool,
    column_index: usize,
}

struct CompiledEdge {
    connection: KernelConnection,
    supplier_view_id: String,
    consumptions: Vec<(String, f64)>,
}

struct MatrixEntry {
    row: usize,
    col: usize,
    value: f64,
}

struct Compilation {
    instances: Vec<CompiledInstance>,
    views: Vec<CompiledView>,
    edges: Vec<CompiledEdge>,
    entries: Vec<MatrixEntry>,
    demand: Vec<f64>,
    fractions_by_view: BTreeMap<String, BTreeMap<String, f64>>,
    ref_view_id: String,
}

impl Compilation {
    fn instance(&self, idx: &str) -> &CompiledInstance {
        self.instances
            .iter()
            .find(|i| i.instance_index == idx)
            .unwrap()
    }

    fn view(&self, id: &str) -> &CompiledView {
        self.views.iter().find(|v| v.id == id).unwrap()
    }
}

fn resolve_fraction(
    instance: &CompiledInstance,
    view: &CompiledView,
    exchange: &CompiledExchange,
) -> f64 {
    match instance.allocation_shape {
        AllocationShape::Single => 1.0,
        AllocationShape::Legacy => {
            if let Some(pivot) = instance.exchange_by_id(&view.pivot_exchange_id)
                && let ParsedAllocation::LegacyShare(f) = pivot.allocation
            {
                return f;
            }
            if instance.ref_exchange_id.as_deref() == Some(view.pivot_exchange_id.as_str()) {
                1.0
            } else {
                0.0
            }
        }
        AllocationShape::Standard => match &exchange.allocation {
            ParsedAllocation::Targeted(_) => exchange
                .allocation
                .target_fraction(&view.pivot_exchange_id)
                .unwrap_or(0.0),
            _ => {
                if instance.ref_exchange_id.as_deref() == Some(view.pivot_exchange_id.as_str()) {
                    1.0
                } else {
                    0.0
                }
            }
        },
    }
}

fn resolve_consumption(
    instance: &CompiledInstance,
    view: &CompiledView,
    input_flow_id: &str,
) -> f64 {
    let Some(exchange) = instance.exchanges.iter().find(|e| {
        e.payload.direction == ExchangeDirection::Input && e.payload.flow_id == input_flow_id
    }) else {
        return 0.0;
    };
    if exchange.payload.internal_id == view.pivot_exchange_id {
        return 1.0;
    }
    let amount = exchange.payload.amount.unwrap_or(0.0);
    let fraction = resolve_fraction(instance, view, exchange);
    (amount * fraction) / view.pivot_amount
}

fn compile_model(payload: &KernelPayload) -> Result<Compilation, CalculationError> {
    let mut issues: Vec<CalculationIssue> = Vec::new();
    let mut instances: Vec<CompiledInstance> = Vec::with_capacity(payload.instances.len());

    for inst in &payload.instances {
        let valid_ids: BTreeSet<String> = inst
            .exchanges
            .iter()
            .map(|e| e.internal_id.clone())
            .collect();
        let exchanges: Vec<CompiledExchange> = inst
            .exchanges
            .iter()
            .map(|e| CompiledExchange {
                payload: e.clone(),
                allocation: parse_exchange_allocation(e, &valid_ids),
            })
            .collect();
        let output_ids: Vec<String> = exchanges
            .iter()
            .filter(|e| e.payload.direction == ExchangeDirection::Output)
            .map(|e| e.payload.internal_id.clone())
            .collect();
        let has_targeted = exchanges
            .iter()
            .any(|e| matches!(e.allocation, ParsedAllocation::Targeted(_)));
        let has_legacy = exchanges
            .iter()
            .any(|e| matches!(e.allocation, ParsedAllocation::LegacyShare(_)));
        let mut has_invalid = exchanges
            .iter()
            .any(|e| matches!(e.allocation, ParsedAllocation::Invalid));

        let allocation_shape = if has_invalid || (has_targeted && has_legacy) {
            has_invalid = true;
            AllocationShape::Standard
        } else if has_targeted {
            AllocationShape::Standard
        } else if has_legacy {
            AllocationShape::Legacy
        } else {
            AllocationShape::Single
        };

        if has_invalid {
            let mut iss = CalculationIssue::new("INVALID_ALLOCATION");
            iss.instance_index = Some(inst.instance_index.clone());
            iss.node_id = inst.node_id.clone();
            iss.exchange_internal_id = exchanges
                .iter()
                .find(|e| matches!(e.allocation, ParsedAllocation::Invalid))
                .map(|e| e.payload.internal_id.clone());
            issues.push(iss);
        }

        let mut allocation_target_ids: Vec<String> = Vec::new();
        match allocation_shape {
            AllocationShape::Legacy => {
                for eid in &output_ids {
                    if let Some(ex) = exchanges.iter().find(|e| &e.payload.internal_id == eid)
                        && matches!(ex.allocation, ParsedAllocation::LegacyShare(_))
                        && !ex.payload.flow_id.is_empty()
                        && !allocation_target_ids.contains(eid)
                    {
                        allocation_target_ids.push(eid.clone());
                    }
                }
            }
            AllocationShape::Standard => {
                for ex in &exchanges {
                    if let ParsedAllocation::Targeted(ref map) = ex.allocation
                        && !ex.payload.flow_id.is_empty()
                    {
                        for (target, _) in map {
                            if exchanges.iter().any(|candidate| {
                                &candidate.payload.internal_id == target
                                    && candidate.payload.direction == ExchangeDirection::Output
                            }) && !allocation_target_ids.contains(target)
                            {
                                allocation_target_ids.push(target.clone());
                            }
                        }
                    }
                }
            }
            AllocationShape::Single => {}
        }

        instances.push(CompiledInstance {
            instance_index: inst.instance_index.clone(),
            node_id: inst.node_id.clone(),
            process_id: inst.process_id.clone(),
            process_version: inst.process_version.clone(),
            exchanges,
            ref_exchange_id: inst.ref_exchange_internal_id.clone(),
            allocation_shape,
            allocation_target_ids,
            outgoing: Vec::new(),
        });
    }

    let mut all_connections: Vec<KernelConnection> = Vec::new();
    let mut seen_conn_ids: BTreeSet<String> = BTreeSet::new();
    for inst in &payload.instances {
        for conn in &inst.connections {
            if seen_conn_ids.insert(conn.edge_id.clone()) {
                all_connections.push(conn.clone());
            }
        }
    }
    for inst in &mut instances {
        for conn in &all_connections {
            if conn.upstream_index == inst.instance_index {
                inst.outgoing.push(conn.clone());
            }
        }
    }

    if !issues.is_empty() {
        return Err(CalculationError::new(issues[0].code, issues));
    }

    // Legacy closure & input-share validation
    for inst in &instances {
        if inst.allocation_shape != AllocationShape::Legacy {
            continue;
        }
        let output_count = inst
            .exchanges
            .iter()
            .filter(|e| e.payload.direction == ExchangeDirection::Output)
            .count();
        if output_count <= 1 {
            continue;
        }
        let mut share_sum = 0.0;
        for ex in &inst.exchanges {
            if ex.payload.direction == ExchangeDirection::Output
                && let ParsedAllocation::LegacyShare(f) = ex.allocation
            {
                share_sum += f;
            }
        }
        if (share_sum - 1.0).abs() > ALLOCATION_SUM_TOLERANCE / PERC_DENOMINATOR {
            let mut iss = CalculationIssue::new("INVALID_ALLOCATION");
            iss.instance_index = Some(inst.instance_index.clone());
            iss.node_id = inst.node_id.clone();
            issues.push(iss);
        }
        for ex in &inst.exchanges {
            if ex.payload.direction == ExchangeDirection::Input
                && matches!(ex.allocation, ParsedAllocation::LegacyShare(_))
            {
                let mut iss = CalculationIssue::new("INVALID_ALLOCATION");
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.exchange_internal_id = Some(ex.payload.internal_id.clone());
                issues.push(iss);
            }
        }
    }

    // Standard closure validation
    for inst in &instances {
        if inst.allocation_shape != AllocationShape::Standard {
            continue;
        }
        for ex in &inst.exchanges {
            if let ParsedAllocation::Targeted(ref fracs) = ex.allocation {
                let sum: f64 = fracs.iter().map(|(_, f)| *f).sum();
                if (sum - 1.0).abs() > ALLOCATION_SUM_TOLERANCE / PERC_DENOMINATOR {
                    let mut iss = CalculationIssue::new("INVALID_ALLOCATION");
                    iss.instance_index = Some(inst.instance_index.clone());
                    iss.node_id = inst.node_id.clone();
                    iss.exchange_internal_id = Some(ex.payload.internal_id.clone());
                    issues.push(iss);
                }
            }
        }
    }

    if !issues.is_empty() {
        return Err(CalculationError::new(issues[0].code, issues));
    }

    // Build active views
    let mut views: Vec<CompiledView> = Vec::new();
    let mut view_idx_by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut supplier_view_by_edge: BTreeMap<String, String> = BTreeMap::new();

    fn add_view(
        views: &mut Vec<CompiledView>,
        view_idx_by_id: &mut BTreeMap<String, usize>,
        issues: &mut Vec<CalculationIssue>,
        inst: &CompiledInstance,
        pivot_exchange_id: &str,
        is_reference: bool,
    ) -> String {
        let vid = format!("{}::{pivot_exchange_id}", inst.instance_index);
        if view_idx_by_id.contains_key(&vid) {
            return vid;
        }
        let pivot = inst.exchange_by_id(pivot_exchange_id).unwrap();
        let pivot_amount = pivot.payload.amount.unwrap().abs();
        if pivot_amount == 0.0 {
            let mut iss = CalculationIssue::new("INVALID_EXCHANGE_AMOUNT");
            iss.instance_index = Some(inst.instance_index.clone());
            iss.node_id = inst.node_id.clone();
            iss.flow_id = Some(pivot.payload.flow_id.clone());
            iss.exchange_internal_id = Some(pivot.payload.internal_id.clone());
            issues.push(iss);
        }
        let col = views.len();
        views.push(CompiledView {
            id: vid.clone(),
            instance_index: inst.instance_index.clone(),
            pivot_exchange_id: pivot_exchange_id.to_string(),
            pivot_direction: pivot.payload.direction,
            pivot_flow_id: pivot.payload.flow_id.clone(),
            pivot_amount,
            is_reference,
            column_index: col,
        });
        view_idx_by_id.insert(vid.clone(), col);
        vid
    }

    let ref_inst = instances
        .iter()
        .find(|i| i.instance_index == payload.ref_instance_index)
        .unwrap();
    let ref_ex_id = ref_inst.ref_exchange_id.as_deref().unwrap();
    let ref_view_id = add_view(
        &mut views,
        &mut view_idx_by_id,
        &mut issues,
        ref_inst,
        ref_ex_id,
        true,
    );

    for inst in &instances {
        for conn in &inst.outgoing {
            let Some(out_ex) = inst.exchanges.iter().find(|e| {
                e.payload.direction == ExchangeDirection::Output
                    && e.payload.flow_id == conn.output_flow_id
            }) else {
                let mut iss = CalculationIssue::new("INVALID_CONNECTION");
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.flow_id = Some(conn.output_flow_id.clone());
                iss.edge_id = Some(conn.edge_id.clone());
                issues.push(iss);
                continue;
            };
            let vid = add_view(
                &mut views,
                &mut view_idx_by_id,
                &mut issues,
                inst,
                &out_ex.payload.internal_id,
                false,
            );
            supplier_view_by_edge.insert(conn.edge_id.clone(), vid);
        }
        for eid in &inst.allocation_target_ids {
            add_view(
                &mut views,
                &mut view_idx_by_id,
                &mut issues,
                inst,
                eid,
                false,
            );
        }
    }

    for inst in &instances {
        if inst.instance_index == payload.ref_instance_index {
            continue;
        }
        let rid = inst.ref_exchange_id.as_ref().unwrap();
        add_view(
            &mut views,
            &mut view_idx_by_id,
            &mut issues,
            inst,
            rid,
            false,
        );
    }

    if !issues.is_empty() {
        return Err(CalculationError::new(issues[0].code, issues));
    }

    // Check missing product/reference allocation
    for inst in &instances {
        for view in views
            .iter()
            .filter(|v| v.instance_index == inst.instance_index)
        {
            let missing_product = inst.allocation_shape == AllocationShape::Single
                && inst.ref_exchange_id.as_deref() != Some(view.pivot_exchange_id.as_str());
            let missing_ref = inst.allocation_shape == AllocationShape::Legacy
                && view.pivot_direction == ExchangeDirection::Output
                && inst.ref_exchange_id.as_deref() == Some(view.pivot_exchange_id.as_str())
                && !inst.allocation_target_ids.contains(&view.pivot_exchange_id);
            if missing_product || missing_ref {
                let mut iss = CalculationIssue::new("INVALID_ALLOCATION");
                iss.allocation_reason = Some(if missing_product {
                    "MISSING_PRODUCT_ALLOCATION"
                } else {
                    "MISSING_REFERENCE_ALLOCATION"
                });
                iss.instance_index = Some(inst.instance_index.clone());
                iss.node_id = inst.node_id.clone();
                iss.flow_id = Some(view.pivot_flow_id.clone());
                iss.exchange_internal_id = Some(view.pivot_exchange_id.clone());
                issues.push(iss);
            }
        }
    }

    if !issues.is_empty() {
        return Err(CalculationError::new(issues[0].code, issues));
    }

    // Attribution fractions table
    let mut fractions_by_view: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    for view in &views {
        let inst = instances
            .iter()
            .find(|i| i.instance_index == view.instance_index)
            .unwrap();
        let mut fracs = BTreeMap::new();
        for ex in &inst.exchanges {
            if ex.payload.internal_id == view.pivot_exchange_id {
                continue;
            }
            fracs.insert(
                ex.payload.internal_id.clone(),
                resolve_fraction(inst, view, ex),
            );
        }
        fractions_by_view.insert(view.id.clone(), fracs);
    }

    // Edges & sparse A entries
    let mut edges: Vec<CompiledEdge> = Vec::with_capacity(all_connections.len());
    let mut entry_order: Vec<(usize, usize)> = Vec::new();
    let mut entry_map: BTreeMap<(usize, usize), f64> = BTreeMap::new();

    for conn in all_connections {
        let inst = instances
            .iter()
            .find(|i| i.instance_index == conn.downstream_index)
            .unwrap();
        let supplier_view_id = supplier_view_by_edge[&conn.edge_id].clone();
        let supplier_col = view_idx_by_id[&supplier_view_id];
        let mut consumptions = Vec::new();
        for view in &views {
            if view.instance_index != inst.instance_index {
                continue;
            }
            let attr = resolve_consumption(inst, view, &conn.input_flow_id);
            consumptions.push((view.id.clone(), attr));
            let key = (supplier_col, view.column_index);
            if !entry_map.contains_key(&key) {
                entry_order.push(key);
            }
            *entry_map.entry(key).or_insert(0.0) += attr;
        }
        edges.push(CompiledEdge {
            connection: conn,
            supplier_view_id,
            consumptions,
        });
    }

    let entries: Vec<MatrixEntry> = entry_order
        .into_iter()
        .map(|(row, col)| MatrixEntry {
            row,
            col,
            value: entry_map[&(row, col)],
        })
        .collect();
    let demand: Vec<f64> = views
        .iter()
        .map(|v| {
            if v.is_reference {
                payload.target_amount
            } else {
                0.0
            }
        })
        .collect();

    Ok(Compilation {
        instances,
        views,
        edges,
        entries,
        demand,
        fractions_by_view,
        ref_view_id,
    })
}

/// Exact JAMA/Crout LU decomposition with partial pivoting matching `ml-matrix` `LuDecomposition`.
fn lu_solve(n: usize, matrix: &[f64], rhs: &[f64]) -> Result<Vec<f64>, &'static str> {
    let mut lu = matrix.to_vec();
    let mut pivot_vector: Vec<usize> = (0..n).collect();
    let mut lu_col_j = vec![0.0; n];

    for j in 0..n {
        for i in 0..n {
            lu_col_j[i] = lu[i * n + j];
        }
        for i in 0..n {
            let kmax = i.min(j);
            let mut s = 0.0;
            for k in 0..kmax {
                s += lu[i * n + k] * lu_col_j[k];
            }
            lu_col_j[i] -= s;
            lu[i * n + j] = lu_col_j[i];
        }
        let mut p = j;
        for i in (j + 1)..n {
            if lu_col_j[i].abs() > lu_col_j[p].abs() {
                p = i;
            }
        }
        if p != j {
            for k in 0..n {
                lu.swap(p * n + k, j * n + k);
            }
            pivot_vector.swap(p, j);
        }
        let diag = lu[j * n + j];
        if diag != 0.0 {
            for i in (j + 1)..n {
                lu[i * n + j] /= diag;
            }
        }
    }

    for j in 0..n {
        if lu[j * n + j] == 0.0 {
            return Err("MODEL_NOT_SOLVABLE");
        }
    }

    let mut x: Vec<f64> = pivot_vector.iter().map(|&idx| rhs[idx]).collect();
    for k in 0..n {
        for i in (k + 1)..n {
            x[i] -= x[k] * lu[i * n + k];
        }
    }
    for k in (0..n).rev() {
        x[k] /= lu[k * n + k];
        for i in 0..k {
            x[i] -= x[k] * lu[i * n + k];
        }
    }
    Ok(x)
}

fn solve_system(
    views: &[CompiledView],
    instances: &[CompiledInstance],
    entries: &[MatrixEntry],
    demand: &[f64],
) -> Result<Vec<f64>, CalculationError> {
    let n = views.len();
    let mut matrix = vec![0.0; n * n];
    for i in 0..n {
        matrix[i * n + i] = 1.0;
    }
    for entry in entries {
        matrix[entry.row * n + entry.col] -= entry.value;
    }

    let x = lu_solve(n, &matrix, demand).map_err(|code| CalculationError::new(code, Vec::new()))?;

    if x.iter().any(|v| !v.is_finite()) {
        return Err(CalculationError::new("NUMERIC_RESULT_INVALID", Vec::new()));
    }

    let mut scale = 1.0_f64;
    for &v in x.iter().chain(demand.iter()) {
        scale = scale.max(v.abs());
    }

    for row in 0..n {
        let mut residual = demand[row];
        for col in 0..n {
            residual -= matrix[row * n + col] * x[col];
        }
        if residual.abs() > RESIDUAL_TOLERANCE * scale {
            return Err(CalculationError::new("NUMERIC_RESULT_INVALID", Vec::new()));
        }
    }

    let mut negative_issues = Vec::new();
    for (idx, &val) in x.iter().enumerate() {
        if val < -NEGATIVE_ACTIVITY_TOLERANCE * scale {
            let view = &views[idx];
            let mut iss = CalculationIssue::new("NEGATIVE_ACTIVITY");
            iss.instance_index = Some(view.instance_index.clone());
            iss.node_id = instances
                .iter()
                .find(|i| i.instance_index == view.instance_index)
                .and_then(|i| i.node_id.clone());
            iss.flow_id = Some(view.pivot_flow_id.clone());
            iss.exchange_internal_id = Some(view.pivot_exchange_id.clone());
            negative_issues.push(iss);
        }
    }
    if !negative_issues.is_empty() {
        return Err(CalculationError::new("NEGATIVE_ACTIVITY", negative_issues));
    }

    Ok(x.into_iter()
        .map(|v| if v < 0.0 { 0.0 } else { v })
        .collect())
}

struct KernelGroupExchange {
    direction: ExchangeDirection,
    flow_id: String,
    amount: f64,
    quantitative_reference: bool,
    template: KernelExchange,
}

struct KernelResultGroup {
    role: &'static str,
    root_instance_index: String,
    pivot_flow_id: String,
    pivot_direction: ExchangeDirection,
    exchanges: Vec<KernelGroupExchange>,
    ref_processes: Vec<(String, String)>,
}

struct ProductSystemInstance {
    instance_index: String,
    source_instance_index: String,
    source_exchange_id: String,
    materialize: bool,
    multiplier: f64,
    ref_exchange_internal_id: String,
    exchanges: Vec<KernelExchange>,
    connections: Vec<KernelConnection>,
}

struct KernelResult {
    ref_instance_index: String,
    product_system_instances: Vec<ProductSystemInstance>,
    groups: Vec<KernelResultGroup>,
}

fn build_product_system(
    compilation: &Compilation,
    solution: &[f64],
) -> (String, Vec<ProductSystemInstance>) {
    let mut used_ids: BTreeSet<String> = compilation
        .instances
        .iter()
        .map(|i| i.instance_index.clone())
        .collect();
    let mut next_id = 1usize;
    let mut allocate_id = || -> String {
        while used_ids.contains(&next_id.to_string()) {
            next_id += 1;
        }
        let id = next_id.to_string();
        next_id += 1;
        used_ids.insert(id.clone());
        id
    };

    let mut instances_out: Vec<ProductSystemInstance> = Vec::new();
    let mut idx_by_view_id: BTreeMap<String, usize> = BTreeMap::new();

    for source in &compilation.instances {
        let views: Vec<&CompiledView> = compilation
            .views
            .iter()
            .filter(|v| v.instance_index == source.instance_index)
            .collect();
        let retained_view_id = views
            .iter()
            .find(|v| source.ref_exchange_id.as_deref() == Some(v.pivot_exchange_id.as_str()))
            .map(|v| v.id.as_str());

        for view in &views {
            let materialize = source.allocation_shape != AllocationShape::Single;
            let exchanges = if materialize {
                let mut out = Vec::new();
                for ex in &source.exchanges {
                    let is_pivot = ex.payload.internal_id == view.pivot_exchange_id;
                    if !is_pivot
                        && views
                            .iter()
                            .any(|other| other.pivot_exchange_id == ex.payload.internal_id)
                    {
                        continue;
                    }
                    let amount = if is_pivot {
                        1.0
                    } else {
                        (ex.payload.amount.unwrap() * resolve_fraction(source, view, ex))
                            / view.pivot_amount
                    };
                    if !is_pivot && amount == 0.0 {
                        continue;
                    }
                    let mut cloned = ex.payload.clone();
                    cloned.amount = Some(amount);
                    cloned.allocations = None;
                    out.push(cloned);
                }
                out
            } else {
                source.exchanges.iter().map(|e| e.payload.clone()).collect()
            };
            let inst_idx = if retained_view_id == Some(view.id.as_str()) {
                source.instance_index.clone()
            } else {
                allocate_id()
            };
            let pos = instances_out.len();
            instances_out.push(ProductSystemInstance {
                instance_index: inst_idx,
                source_instance_index: source.instance_index.clone(),
                source_exchange_id: view.pivot_exchange_id.clone(),
                materialize,
                multiplier: solution[view.column_index]
                    / if materialize { 1.0 } else { view.pivot_amount },
                ref_exchange_internal_id: view.pivot_exchange_id.clone(),
                exchanges,
                connections: Vec::new(),
            });
            idx_by_view_id.insert(view.id.clone(), pos);
        }
    }

    for edge in &compilation.edges {
        let sup_pos = idx_by_view_id[&edge.supplier_view_id];
        let sup_inst_idx = instances_out[sup_pos].instance_index.clone();
        for (cons_view_id, amount) in &edge.consumptions {
            if *amount == 0.0 {
                continue;
            }
            let cons_inst_idx = instances_out[idx_by_view_id[cons_view_id]]
                .instance_index
                .clone();
            let mut conn = edge.connection.clone();
            conn.upstream_index = sup_inst_idx.clone();
            conn.downstream_index = cons_inst_idx.clone();
            conn.edge_id = format!("{sup_inst_idx}->{cons_inst_idx}:{}", conn.output_flow_id);
            instances_out[sup_pos].connections.push(conn);
        }
    }

    let ref_instance_index = instances_out[idx_by_view_id[&compilation.ref_view_id]]
        .instance_index
        .clone();
    (ref_instance_index, instances_out)
}

fn assemble_result(
    compilation: &Compilation,
    solution: &[f64],
) -> Result<KernelResult, CalculationError> {
    let mut supplier_by_consumer_input: BTreeMap<(String, String), String> = BTreeMap::new();
    for edge in &compilation.edges {
        supplier_by_consumer_input.insert(
            (
                edge.connection.downstream_index.clone(),
                edge.connection.input_flow_id.clone(),
            ),
            edge.supplier_view_id.clone(),
        );
    }

    let build_group = |root_view: &CompiledView,
                       role: &'static str,
                       target_amount: f64|
     -> Result<KernelResultGroup, CalculationError> {
        let mut member_ids: Vec<String> = Vec::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        visited.insert(root_view.id.clone());
        queue.push_back(root_view.id.clone());
        while let Some(vid) = queue.pop_front() {
            member_ids.push(vid.clone());
            for edge in &compilation.edges {
                if !edge
                    .consumptions
                    .iter()
                    .any(|(cv, amt)| cv == &vid && *amt != 0.0)
                {
                    continue;
                }
                if visited.insert(edge.supplier_view_id.clone()) {
                    queue.push_back(edge.supplier_view_id.clone());
                }
            }
        }

        let members: Vec<CompiledView> = member_ids
            .iter()
            .enumerate()
            .map(|(col, id)| {
                let mut v = compilation.view(id).clone();
                v.column_index = col;
                v
            })
            .collect();
        let member_index: BTreeMap<&str, usize> = members
            .iter()
            .enumerate()
            .map(|(i, v)| (v.id.as_str(), i))
            .collect();

        let mut sub_entries = Vec::new();
        for edge in &compilation.edges {
            let Some(&row) = member_index.get(edge.supplier_view_id.as_str()) else {
                continue;
            };
            for (cv, amt) in &edge.consumptions {
                if let Some(&col) = member_index.get(cv.as_str()) {
                    sub_entries.push(MatrixEntry {
                        row,
                        col,
                        value: *amt,
                    });
                }
            }
        }
        let sub_demand: Vec<f64> = members
            .iter()
            .map(|v| {
                if v.id == root_view.id {
                    target_amount
                } else {
                    0.0
                }
            })
            .collect();
        let sub_x = solve_system(&members, &compilation.instances, &sub_entries, &sub_demand)?;
        let scenario_activity = |vid: &str| -> f64 { sub_x[member_index[vid]] };

        let mut aggregated: BTreeMap<String, KernelGroupExchange> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut root_ref_key = String::new();

        let flow_version_of = |ex: &KernelExchange| -> String {
            ex.raw
                .get("referenceToFlowDataSet")
                .and_then(|r| r.get("@version"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };

        for view in &members {
            let inst = compilation.instance(&view.instance_index);
            let activity = scenario_activity(&view.id);
            for ex in &inst.exchanges {
                let payload = &ex.payload;
                let is_pivot = payload.internal_id == view.pivot_exchange_id;
                if payload.direction == ExchangeDirection::Output
                    && !is_pivot
                    && compilation.views.iter().any(|cand| {
                        cand.instance_index == view.instance_index
                            && cand.pivot_exchange_id == payload.internal_id
                    })
                {
                    continue;
                }
                let mut amount = if is_pivot && payload.direction == ExchangeDirection::Output {
                    let mut in_group = 0.0;
                    for edge in &compilation.edges {
                        if edge.supplier_view_id != view.id {
                            continue;
                        }
                        for (cv, attr) in &edge.consumptions {
                            if visited.contains(cv) {
                                in_group += attr * scenario_activity(cv);
                            }
                        }
                    }
                    activity - in_group
                } else {
                    let fraction = if is_pivot {
                        1.0
                    } else {
                        compilation.fractions_by_view[&view.id][&payload.internal_id]
                    };
                    (payload.amount.unwrap() * fraction * activity) / view.pivot_amount
                };

                let fver = flow_version_of(payload);
                if view.id == root_view.id && is_pivot {
                    root_ref_key = format!(
                        "{}\u{0000}{}\u{0000}{fver}",
                        payload.direction.as_upper(),
                        payload.flow_id
                    );
                }

                if payload.direction == ExchangeDirection::Input {
                    if let Some(sup_vid) = supplier_by_consumer_input
                        .get(&(view.instance_index.clone(), payload.flow_id.clone()))
                        && visited.contains(sup_vid)
                    {
                        continue;
                    }
                    amount = -amount.abs();
                }

                if amount == 0.0 {
                    continue;
                }
                let akey = format!(
                    "{}\u{0000}{}\u{0000}{fver}",
                    payload.direction.as_upper(),
                    payload.flow_id
                );
                if let Some(existing) = aggregated.get_mut(&akey) {
                    existing.amount += amount;
                } else {
                    order.push(akey.clone());
                    aggregated.insert(
                        akey,
                        KernelGroupExchange {
                            direction: payload.direction,
                            flow_id: payload.flow_id.clone(),
                            amount,
                            quantitative_reference: false,
                            template: payload.clone(),
                        },
                    );
                }
            }
        }

        if let Some(ref_ex) = aggregated.get_mut(&root_ref_key) {
            ref_ex.quantitative_reference = true;
        }
        if role == "primary" && root_view.pivot_direction == ExchangeDirection::Output {
            let tol = RESIDUAL_TOLERANCE * target_amount.abs().max(1.0);
            let valid_ref = aggregated.get(&root_ref_key).is_some_and(|r| {
                r.direction == root_view.pivot_direction
                    && r.flow_id == root_view.pivot_flow_id
                    && r.amount >= target_amount - tol
            });
            if !valid_ref {
                let mut iss = CalculationIssue::new("NUMERIC_RESULT_INVALID");
                iss.instance_index = Some(root_view.instance_index.clone());
                iss.node_id = compilation
                    .instance(&root_view.instance_index)
                    .node_id
                    .clone();
                iss.flow_id = Some(root_view.pivot_flow_id.clone());
                iss.exchange_internal_id = Some(root_view.pivot_exchange_id.clone());
                return Err(CalculationError::new("NUMERIC_RESULT_INVALID", vec![iss]));
            }
        }

        let mut seen_procs: BTreeSet<(String, String)> = BTreeSet::new();
        let mut ref_processes = Vec::new();
        for v in &members {
            let inst = compilation.instance(&v.instance_index);
            let pair = (inst.process_id.clone(), inst.process_version.clone());
            if seen_procs.insert(pair.clone()) {
                ref_processes.push(pair);
            }
        }

        let exchanges: Vec<KernelGroupExchange> = order
            .into_iter()
            .map(|k| aggregated.remove(&k).unwrap())
            .collect();

        Ok(KernelResultGroup {
            role,
            root_instance_index: root_view.instance_index.clone(),
            pivot_flow_id: root_view.pivot_flow_id.clone(),
            pivot_direction: root_view.pivot_direction,
            exchanges,
            ref_processes,
        })
    };

    let mut groups = Vec::new();
    let ref_view = compilation.view(&compilation.ref_view_id);
    groups.push(build_group(
        ref_view,
        "primary",
        compilation.demand[ref_view.column_index],
    )?);
    for view in &compilation.views {
        if view.is_reference {
            continue;
        }
        groups.push(build_group(view, "secondary", view.pivot_amount)?);
    }

    let (ref_instance_index, product_system_instances) =
        build_product_system(compilation, solution);
    Ok(KernelResult {
        ref_instance_index,
        product_system_instances,
        groups,
    })
}

fn run_matrix_calculation(payload: &KernelPayload) -> Result<KernelResult, CalculationError> {
    validate_calculation_payload(payload)?;
    let compilation = compile_model(payload)?;
    let solution = solve_system(
        &compilation.views,
        &compilation.instances,
        &compilation.entries,
        &compilation.demand,
    )?;
    assemble_result(&compilation, &solution)
}

// =========================================================================
// 3. Resulting Process Builder (`dataset model build-resulting-process`)
// =========================================================================

fn lifecyclemodel_root(model: &Value) -> &Map<String, Value> {
    model
        .get("lifeCycleModelDataSet")
        .and_then(Value::as_object)
        .unwrap_or_else(|| model.as_object().unwrap())
}

fn process_dataset_root(payload: &Value) -> Result<&Map<String, Value>, AppError> {
    if let Some(ds) = payload.get("processDataSet").and_then(Value::as_object) {
        return Ok(ds);
    }
    for key in ["json_ordered", "json"] {
        if let Some(ds) = payload
            .get(key)
            .and_then(|v| v.get("processDataSet"))
            .and_then(Value::as_object)
        {
            return Ok(ds);
        }
    }
    Err(AppError::cli(
        "LIFECYCLEMODEL_PROCESS_DATASET_REQUIRED",
        "Process payload does not contain processDataSet.",
        2,
    ))
}

fn process_dataset_root_mut(payload: &mut Value) -> &mut Map<String, Value> {
    payload
        .get_mut("processDataSet")
        .and_then(Value::as_object_mut)
        .unwrap()
}

fn resolve_name_field(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Array(arr) => arr.iter().find_map(|item| resolve_name_field(Some(item))),
        Value::Object(obj) => {
            if let Some(direct) =
                first_non_empty(&[obj.get("@index"), obj.get("#text"), obj.get("text")])
            {
                return Some(direct.to_string());
            }
            for key in ["baseName", "shortName", "name"] {
                if let Some(nested) = obj.get(key) {
                    if let Some(nobj) = nested.as_object()
                        && let Some(t) = first_non_empty(&[
                            nobj.get("@index"),
                            nobj.get("#text"),
                            nobj.get("text"),
                        ])
                    {
                        return Some(t.to_string());
                    }
                    if let Some(t) = first_non_empty(&[Some(nested)]) {
                        return Some(t.to_string());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn normalized_name_info(name_payload: Option<&Value>, fallback_text: &str) -> Value {
    if let Some(obj) = name_payload.and_then(Value::as_object)
        && !obj.is_empty()
    {
        return Value::Object(obj.clone());
    }
    json!({
        "baseName": [{
            "@xml:lang": "en",
            "#text": resolve_name_field(name_payload).unwrap_or_else(|| fallback_text.to_string()),
        }]
    })
}

fn multilang_from_text(en_text: String, zh_text: String) -> Value {
    json!([
        { "@xml:lang": "en", "#text": en_text },
        { "@xml:lang": "zh", "#text": zh_text },
    ])
}

fn model_dataset_version(model: &Value) -> Option<&str> {
    let root = lifecyclemodel_root(model);
    let admin = root
        .get("administrativeInformation")
        .and_then(Value::as_object);
    let pub_own = admin
        .and_then(|a| {
            a.get("publicationAndOwnership")
                .or_else(|| a.get("common:publicationAndOwnership"))
        })
        .and_then(Value::as_object);
    first_non_empty(&[pub_own.and_then(|p| p.get("common:dataSetVersion"))])
}

struct ModelIdentity {
    id: String,
    version: String,
    name: String,
}

fn model_identifier(model: &Value, source_model: &Map<String, Value>) -> ModelIdentity {
    let root = lifecyclemodel_root(model);
    let data_info = root
        .get("lifeCycleModelInformation")
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object);
    let id = first_non_empty(&[
        source_model.get("id"),
        data_info.and_then(|d| d.get("common:UUID")),
        root.get("@id"),
        root.get("id"),
        data_info.and_then(|d| d.get("identifierOfSubDataSet")),
    ])
    .map(ToString::to_string)
    .unwrap_or_else(|| {
        let digest = sha256_hex(serde_json::to_string(model).unwrap().as_bytes());
        format!("lm-{}", &digest[..12])
    });
    let version = first_non_empty(&[
        source_model.get("version"),
        model_dataset_version(model).map(|_| &Value::Null).and(None),
    ])
    .map(ToString::to_string)
    .or_else(|| model_dataset_version(model).map(ToString::to_string))
    .or_else(|| {
        first_non_empty(&[
            root.get("@version"),
            root.get("version"),
            data_info.and_then(|d| d.get("@version")),
        ])
        .map(ToString::to_string)
    })
    .unwrap_or_else(|| DEFAULT_DATASET_VERSION.to_string());
    let name = first_non_empty(&[source_model.get("name")])
        .map(ToString::to_string)
        .or_else(|| resolve_name_field(data_info.and_then(|d| d.get("name"))))
        .or_else(|| first_non_empty(&[root.get("name")]).map(ToString::to_string))
        .unwrap_or_else(|| id.clone());
    ModelIdentity { id, version, name }
}

#[derive(Clone)]
struct ProcessInstance {
    instance_id: String,
    process_id: String,
    process_version: String,
    label: String,
    multiplication_factor: f64,
    reference_to_process: Value,
    raw: Value,
}

#[derive(Clone)]
struct ModelEdge {
    edge_id: String,
    from: String,
    to: String,
    exchange_id: Option<String>,
    flow_uuid: Option<String>,
    upstream_flow_uuid: Option<Value>,
    downstream_flow_uuid: Option<Value>,
    upstream_flow_version: Option<Value>,
    downstream_flow_version: Option<Value>,
}

impl ModelEdge {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("edge_id".to_string(), json!(self.edge_id));
        m.insert("from".to_string(), json!(self.from));
        m.insert("to".to_string(), json!(self.to));
        m.insert("exchange_id".to_string(), json!(self.exchange_id));
        m.insert("flow_uuid".to_string(), json!(self.flow_uuid));
        if let Some(ref v) = self.upstream_flow_uuid {
            m.insert("upstream_flow_uuid".to_string(), v.clone());
        }
        if let Some(ref v) = self.downstream_flow_uuid {
            m.insert("downstream_flow_uuid".to_string(), v.clone());
        }
        if let Some(ref v) = self.upstream_flow_version {
            m.insert("upstream_flow_version".to_string(), v.clone());
        }
        if let Some(ref v) = self.downstream_flow_version {
            m.insert("downstream_flow_version".to_string(), v.clone());
        }
        Value::Object(m)
    }
}

#[derive(Clone)]
struct ProcessRecord {
    process_uuid: String,
    version: String,
    raw: Value,
    reference_exchange_internal_id: String,
    reference_amount: f64,
}

fn extract_process_instances(model: &Value) -> Result<Vec<ProcessInstance>, AppError> {
    let root = lifecyclemodel_root(model);
    let info = root
        .get("lifeCycleModelInformation")
        .and_then(Value::as_object);
    let technology = info
        .and_then(|i| i.get("technology"))
        .or_else(|| root.get("technology"))
        .and_then(Value::as_object);
    let processes = technology
        .and_then(|t| t.get("processes"))
        .and_then(Value::as_object);
    let raw_list = ensure_list(processes.and_then(|p| p.get("processInstance")));

    let mut out = Vec::new();
    for (idx, item) in raw_list
        .into_iter()
        .filter_map(Value::as_object)
        .enumerate()
    {
        let ref_obj = item
            .get("referenceToProcess")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let raw_factor = item.get("@multiplicationFactor");
        if raw_factor.is_none()
            || raw_factor.is_some_and(Value::is_null)
            || raw_factor
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().is_empty())
        {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_MULTIPLIER_REQUIRED",
                "A process instance requires an explicit multiplication factor.",
                2,
            ));
        }
        let rf = raw_factor.unwrap();
        if !rf.is_string() && !rf.is_number() {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_INVALID_NUMBER",
                "A process instance multiplication factor must be a numeric scalar.",
                2,
            ));
        }
        let factor = to_finite_number(Some(rf), "processInstance.@multiplicationFactor")?;
        if factor < 0.0 {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_INVALID_NUMBER",
                "A process instance multiplication factor must be nonnegative.",
                2,
            ));
        }
        let instance_id = first_non_empty(&[
            item.get("@dataSetInternalID"),
            item.get("@id"),
            item.get("id"),
        ])
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("pi-{}", idx + 1));
        let process_id = first_non_empty(&[
            ref_obj.get("@refObjectId"),
            ref_obj.get("id"),
            ref_obj.get("processId"),
        ])
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("proc-{}", idx + 1));
        let process_version = first_non_empty(&[ref_obj.get("@version"), ref_obj.get("version")])
            .map(ToString::to_string)
            .unwrap_or_else(|| DEFAULT_DATASET_VERSION.to_string());
        let label = resolve_name_field(ref_obj.get("common:shortDescription"))
            .or_else(|| resolve_name_field(ref_obj.get("shortDescription")))
            .or_else(|| resolve_name_field(ref_obj.get("name")))
            .or_else(|| first_non_empty(&[ref_obj.get("@refObjectId")]).map(ToString::to_string))
            .unwrap_or_else(|| format!("process-{}", idx + 1));
        out.push(ProcessInstance {
            instance_id,
            process_id,
            process_version,
            label,
            multiplication_factor: factor,
            reference_to_process: Value::Object(ref_obj),
            raw: Value::Object(item.clone()),
        });
    }
    Ok(out)
}

fn extract_edges(instances: &[ProcessInstance]) -> Vec<ModelEdge> {
    let mut edges = Vec::new();
    for inst in instances {
        let outputs = ensure_list(
            inst.raw
                .get("connections")
                .and_then(|c| c.get("outputExchange")),
        );
        for (edge_idx, ex) in outputs.into_iter().filter_map(Value::as_object).enumerate() {
            let downstreams = ensure_list(ex.get("downstreamProcess"));
            for (ds_idx, ds) in downstreams
                .into_iter()
                .filter_map(Value::as_object)
                .enumerate()
            {
                let Some(ds_id) = first_non_empty(&[
                    ds.get("@refObjectId"),
                    ds.get("@id"),
                    ds.get("id"),
                    ex.get("downstreamProcessId"),
                ]) else {
                    continue;
                };
                let exchange_id =
                    first_non_empty(&[ex.get("@id"), ex.get("id")]).map(ToString::to_string);
                let edge_id = exchange_id.clone().unwrap_or_else(|| {
                    format!("{}-edge-{}-{}", inst.instance_id, edge_idx + 1, ds_idx + 1)
                });
                let flow_uuid = first_non_empty(&[
                    ex.get("@flowUUID"),
                    ds.get("@flowUUID"),
                    ex.get("flowUUID"),
                ])
                .map(ToString::to_string);
                let upstream_flow_uuid =
                    ex.get("@flowUUID").or_else(|| ex.get("flowUUID")).cloned();
                let downstream_flow_uuid = ds.get("@flowUUID").cloned();
                let upstream_flow_version = ex.get("@version").cloned();
                let downstream_flow_version = ds.get("@version").cloned();
                edges.push(ModelEdge {
                    edge_id,
                    from: inst.instance_id.clone(),
                    to: ds_id.to_string(),
                    exchange_id,
                    flow_uuid,
                    upstream_flow_uuid,
                    downstream_flow_uuid,
                    upstream_flow_version,
                    downstream_flow_version,
                });
            }
        }
    }
    edges
}

fn has_allocation_declaration(exchange: &Map<String, Value>) -> bool {
    let Some(val) = exchange
        .get("allocations")
        .and_then(|a| a.get("allocation"))
    else {
        return false;
    };
    if let Some(obj) = val.as_object() {
        !obj.is_empty()
    } else {
        !val.is_null()
    }
}

fn assert_static_exchange_amount(
    exchange: &Map<String, Value>,
    source: &str,
    allocated: bool,
) -> Result<(), AppError> {
    if let Some(rv) = exchange.get("referenceToVariable")
        && !rv.is_null()
        && !js_value_string(Some(rv)).trim().is_empty()
    {
        return Err(AppError::cli(
            "LIFECYCLEMODEL_VARIABLE_INVENTORY_UNSUPPORTED",
            format!(
                "Variable-dependent inventory is unsupported at {source}; supply an explicitly evaluated static inventory."
            ),
            2,
        ));
    }
    let conflict = has_exchange_amount_conflict(exchange);
    let alloc_mismatch = allocated
        && exchange.contains_key("resultingAmount")
        && js_number(exchange.get("meanAmount")) != js_number(exchange.get("resultingAmount"));
    if conflict || alloc_mismatch {
        return Err(AppError::cli_with_details(
            if allocated {
                "LIFECYCLEMODEL_ALLOCATION_QUANTITY_BASIS_CONFLICT"
            } else {
                "LIFECYCLEMODEL_QUANTITY_BASIS_CONFLICT"
            },
            format!(
                "Conflicting quantity basis at {source}: meanAmount={}, resultingAmount={}",
                js_value_string(exchange.get("meanAmount")),
                js_value_string(exchange.get("resultingAmount")),
            ),
            2,
            json!({
                "source": source,
                "meanAmount": exchange.get("meanAmount"),
                "resultingAmount": exchange.get("resultingAmount"),
            }),
        ));
    }
    Ok(())
}

fn parse_process_record(
    payload: &Value,
    expected_id: &str,
    expected_ver: &str,
) -> Result<ProcessRecord, AppError> {
    let dataset = process_dataset_root(payload)?;
    let info = dataset.get("processInformation").and_then(Value::as_object);
    let data_info = info
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object);
    let pub_own = dataset
        .get("administrativeInformation")
        .and_then(|a| a.get("publicationAndOwnership"))
        .and_then(Value::as_object);
    let process_uuid = first_non_empty(&[data_info.and_then(|d| d.get("common:UUID"))])
        .unwrap_or(expected_id)
        .to_string();
    let version = first_non_empty(&[pub_own.and_then(|p| p.get("common:dataSetVersion"))])
        .unwrap_or(expected_ver)
        .to_string();
    let ref_id = first_non_empty(&[info
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceFlow"))]);
    let exchanges: Vec<&Map<String, Value>> =
        ensure_list(dataset.get("exchanges").and_then(|e| e.get("exchange")))
            .into_iter()
            .filter_map(Value::as_object)
            .collect();
    let ref_ex = exchanges
        .iter()
        .find(|ex| scalar_string(ex.get("@dataSetInternalID")) == ref_id.unwrap_or(""))
        .copied()
        .ok_or_else(|| {
            AppError::cli(
                "LIFECYCLEMODEL_REFERENCE_EXCHANGE_NOT_FOUND",
                format!(
                    "reference exchange {} not found for process {process_uuid}",
                    ref_id.unwrap_or("(missing)")
                ),
                2,
            )
        })?;
    for (idx, ex) in exchanges.iter().enumerate() {
        let flow_uuid = first_non_empty(&[ex
            .get("referenceToFlowDataSet")
            .and_then(|r| r.get("@refObjectId"))]);
        if flow_uuid.is_none() {
            continue;
        }
        assert_static_exchange_amount(
            ex,
            &format!("{process_uuid}@{version}/exchanges.exchange[{idx}].resultingAmount"),
            has_allocation_declaration(ex),
        )?;
        let _ = to_finite_number(
            ex.get("meanAmount").or_else(|| ex.get("resultingAmount")),
            "exchange amount",
        )?;
    }
    let ref_amount = normalize_numeric_output(
        to_finite_number(
            ref_ex
                .get("meanAmount")
                .or_else(|| ref_ex.get("resultingAmount")),
            "reference amount",
        )
        .unwrap(),
    );
    Ok(ProcessRecord {
        process_uuid,
        version,
        raw: json!({ "processDataSet": Value::Object(dataset.clone()) }),
        reference_exchange_internal_id: ref_id.unwrap_or("").to_string(),
        reference_amount: ref_amount,
    })
}

fn resolve_request_file(
    file_val: Option<&Value>,
    input_path: &str,
    cwd: &Path,
) -> Result<PathBuf, AppError> {
    let raw = require_json_text(file_val, "file reference")?;
    if input_path == "-" && !Path::new(raw).is_absolute() {
        return Err(AppError::input(
            "PATH_ABSOLUTE_REQUIRED",
            "Stdin file references must be absolute.",
        ));
    }
    let base = resolve_path(cwd, input_path);
    let parent = base.parent().unwrap_or(cwd);
    Ok(resolve_path(parent, raw))
}

fn unwrap_dataset_payload(value: &Map<String, Value>) -> Value {
    for key in ["json_ordered", "json"] {
        if let Some(nested) = value.get(key)
            && nested.is_object()
        {
            return nested.clone();
        }
    }
    Value::Object(value.clone())
}

fn load_model_input(
    source: &Map<String, Value>,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
) -> Result<(Value, Value), AppError> {
    let count = usize::from(source.contains_key("json_ordered"))
        + usize::from(source.contains_key("json_ordered_path"))
        + usize::from(source.contains_key("remote"));
    if count != 1 {
        return Err(AppError::input(
            "MODEL_INPUT_AMBIGUOUS",
            "Choose exactly one Model content, file or explicit remote identity.",
        ));
    }
    if let Some(c) = source.get("json_ordered") {
        let _ = require_content("model", Some(c))?;
        return Ok((c.clone(), json!({ "observationSource": "local_content" })));
    }
    if let Some(f) = source.get("json_ordered_path") {
        let p = resolve_request_file(Some(f), input_path, ctx.cwd)?;
        let text = fs::read_to_string(&p).map_err(|_| {
            AppError::input("INPUT_READ_FAILED", "Could not read the model input file.")
        })?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| AppError::input("INPUT_INVALID_JSON", "Input must contain valid JSON."))?;
        let _ = require_content("model", Some(&parsed))?;
        return Ok((parsed, json!({ "observationSource": "local_file" })));
    }
    let remote = require_json_object(source.get("remote"), "remote")?;
    let id = require_json_text(remote.get("id"), "remote.id")?;
    let ver = require_json_text(remote.get("version"), "remote.version")?;
    if ver == "latest" {
        return Err(AppError::input(
            "EXACT_VERSION_REQUIRED",
            "Model operations require an exact version.",
        ));
    }
    let (doc_opt, env_url) = load_remote_dataset_exact(
        "model",
        id,
        ver,
        ctx.cwd,
        ctx.env,
        ctx.offline,
        ctx.http_transport,
    )?;
    let selected = doc_opt.ok_or_else(|| {
        AppError::input(
            "MODEL_NOT_FOUND",
            "Exact Model identity not found or not visible.",
        )
    })?;
    Ok((
        selected,
        json!({
            "environment": env_url,
            "subjects": [{ "type": "model", "id": id, "version": ver }],
            "observationSource": "remote_exact_input",
        }),
    ))
}

struct StagedBinding {
    id: String,
    version: String,
    digest: String,
    source: String,
    staged_virtual: String,
    payload: Value,
}

fn stage_model_processes(
    sources: &Map<String, Value>,
    model: &Value,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
) -> Result<Vec<StagedBinding>, AppError> {
    let references: Vec<Value> = list_content_references(model)
        .into_iter()
        .filter(|r| {
            r.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| p.ends_with("/referenceToProcess"))
        })
        .collect();
    if references.len() > 1000
        || references.iter().any(|r| {
            let id_ok = r
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let ver_ok = r
                .get("version")
                .and_then(Value::as_str)
                .is_some_and(|v| re_version().is_match(v));
            !id_ok || !ver_ok
        })
    {
        return Err(AppError::input(
            "EXACT_REFERENCE_REQUIRED",
            "Every Model Process reference must bind an exact id/version, within 1000 occurrences.",
        ));
    }
    if sources
        .get("run_dirs")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return Err(AppError::input(
            "WORKFLOW_INPUT_UNSUPPORTED",
            "Use explicit Process content/files/catalog, not production run directories.",
        ));
    }
    let files = match sources.get("process_json_files") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => {
            return Err(AppError::input(
                "PROCESS_INPUT_INVALID",
                "Process files and directories must be arrays.",
            ));
        }
    };
    let directories = match sources.get("process_json_dirs") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => {
            return Err(AppError::input(
                "PROCESS_INPUT_INVALID",
                "Process files and directories must be arrays.",
            ));
        }
    };
    let remote = sources.get("allow_remote_lookup") == Some(&Value::Bool(true));
    let has_catalog = sources
        .get("process_catalog_path")
        .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty()));
    if remote && (!files.is_empty() || !directories.is_empty() || has_catalog) {
        return Err(AppError::input(
            "PROCESS_INPUT_AMBIGUOUS",
            "Choose explicit local Process inputs or remote exact lookup.",
        ));
    }

    let mut bindings: Vec<StagedBinding> = Vec::new();
    let mut index_by_key: BTreeMap<String, usize> = BTreeMap::new();

    let mut stage_one = |val: &Value,
                         source_label: String,
                         file_id: Option<(String, String)>|
     -> Result<(), AppError> {
        let obj = require_json_object(Some(val), "Process input")?;
        let unwrapped = unwrap_dataset_payload(obj);
        let _ = require_content("process", Some(&unwrapped))?;
        let uobj = unwrapped.as_object().unwrap();
        let (id_opt, ver_opt) = dataset_identity(&Map::new(), uobj, Some("process"));
        let (Some(id), Some(version)) = (id_opt, ver_opt) else {
            return Err(AppError::input(
                "PROCESS_IDENTITY_INVALID",
                "Process content requires its own UUID and exact version.",
            ));
        };
        if !re_process_uuid_loose().is_match(&id) || !re_version().is_match(&version) {
            return Err(AppError::input(
                "PROCESS_IDENTITY_INVALID",
                "Process content requires its own UUID and exact version.",
            ));
        }
        if let Some((fid, fver)) = file_id
            && (fid != id || fver != version)
        {
            return Err(AppError::input(
                "LIFECYCLEMODEL_PROCESS_IDENTITY_MISMATCH",
                format!(
                    "Local Process identity mismatch: filename selects {fid}@{fver}, content declares {id}@{version}."
                ),
            ));
        }
        let key = format!("{id}@{version}");
        let digest = content_digest(&unwrapped);
        if let Some(&existing_idx) = index_by_key.get(&key) {
            if bindings[existing_idx].digest != digest {
                return Err(AppError::input(
                    "PROCESS_CONTENT_CONFLICT",
                    "Duplicate Process identity has conflicting content.",
                ));
            }
            return Ok(());
        }
        let staged_virtual = format!("{STAGE_VIRTUAL_PREFIX}/{id}_{version}.json");
        let idx = bindings.len();
        bindings.push(StagedBinding {
            id,
            version,
            digest,
            source: source_label,
            staged_virtual,
            payload: unwrapped,
        });
        index_by_key.insert(key, idx);
        Ok(())
    };

    type StageFn<'a> =
        dyn FnMut(&Value, String, Option<(String, String)>) -> Result<(), AppError> + 'a;
    let stage_file =
        |file_val: &Value, origin: &str, stage_one: &mut StageFn<'_>| -> Result<(), AppError> {
            let abs = resolve_request_file(Some(file_val), origin, ctx.cwd)?;
            let fname = abs.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let fid = re_filename_identity()
                .captures(fname)
                .map(|c| (c[1].to_string(), c[2].to_string()));
            let text = fs::read_to_string(&abs).map_err(|_| {
                AppError::input("INPUT_READ_FAILED", "Could not read process input file.")
            })?;
            let parsed: Value = serde_json::from_str(&text).map_err(|_| {
                AppError::input(
                    "INPUT_INVALID_JSON",
                    "Process file must contain valid JSON.",
                )
            })?;
            stage_one(&parsed, abs.to_string_lossy().to_string(), fid)
        };

    for file in &files {
        stage_file(file, input_path, &mut stage_one)?;
    }
    for dir_val in &directories {
        let folder = resolve_request_file(Some(dir_val), input_path, ctx.cwd)?;
        let mut names: Vec<String> = fs::read_dir(&folder)
            .map_err(|_| AppError::input("INPUT_READ_FAILED", "Could not read process directory."))?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.ends_with(".json").then_some(n)
            })
            .collect();
        names.sort();
        for name in names {
            let full = folder.join(name);
            stage_file(&json!(full.to_string_lossy()), input_path, &mut stage_one)?;
        }
    }
    if has_catalog {
        let cat_path =
            resolve_request_file(sources.get("process_catalog_path"), input_path, ctx.cwd)?;
        let text = fs::read_to_string(&cat_path)
            .map_err(|_| AppError::input("INPUT_READ_FAILED", "Could not read process catalog."))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|_| {
            AppError::input("INPUT_INVALID_JSON", "Catalog must contain valid JSON.")
        })?;
        let Some(items) = parsed.as_array() else {
            return Err(AppError::input(
                "PROCESS_CATALOG_INVALID",
                "Process catalog must be an array of content objects or {file} records.",
            ));
        };
        let cat_origin = cat_path.to_string_lossy().to_string();
        for item in items {
            let entry = require_json_object(Some(item), "catalog entry")?;
            if let Some(f) = entry
                .get("file")
                .filter(|v| !v.is_null() && v.as_str() != Some(""))
            {
                stage_file(f, &cat_origin, &mut stage_one)?;
            } else {
                let content = entry.get("content").unwrap_or(item);
                stage_one(content, cat_origin.clone(), None)?;
            }
        }
    }
    if remote {
        let mut fetched_keys = BTreeSet::new();
        for r in &references {
            let id = r["id"].as_str().unwrap();
            let ver = r["version"].as_str().unwrap();
            let key = format!("{id}@{ver}");
            if !fetched_keys.insert(key) {
                continue;
            }
            let (doc_opt, environment) = load_remote_dataset_exact(
                "process",
                id,
                ver,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.http_transport,
            )?;
            let content = doc_opt.ok_or_else(|| {
                AppError::input(
                    "PROCESS_NOT_FOUND",
                    "Exact Process input not found or not visible.",
                )
            })?;
            stage_one(&content, format!("{environment}:process:{id}@{ver}"), None)?;
        }
    }

    Ok(bindings)
}

fn sanitize_staged_paths(value: Value, bindings: &[StagedBinding]) -> Value {
    match value {
        Value::String(s) if s.starts_with(STAGE_VIRTUAL_PREFIX) => {
            if let Some(b) = bindings.iter().find(|b| b.staged_virtual == s) {
                Value::String(format!(
                    "snapshot:process:{}@{}:{}",
                    b.id, b.version, b.digest
                ))
            } else {
                Value::String("local-snapshot".to_string())
            }
        }
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|v| sanitize_staged_paths(v, bindings))
                .collect(),
        ),
        Value::Object(obj) => Value::Object(
            obj.into_iter()
                .map(|(k, v)| (k, sanitize_staged_paths(v, bindings)))
                .collect(),
        ),
        other => other,
    }
}

fn apply_model_declarations(
    model: &Map<String, Value>,
    process: &mut Map<String, Value>,
    preserve_existing_comment: bool,
) {
    let model_info = model
        .get("lifeCycleModelInformation")
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object);
    if let Some(mi) = model_info {
        for key in [
            "common:generalComment",
            "classificationInformation",
            "referenceToExternalDocumentation",
        ] {
            if let Some(val) = mi.get(key) {
                let pi = ensure_obj_mut(process, "processInformation");
                let di = ensure_obj_mut(pi, "dataSetInformation");
                di.insert(key.to_string(), val.clone());
            }
        }
        if !mi.contains_key("common:generalComment")
            && !preserve_existing_comment
            && let Some(di) = process
                .get_mut("processInformation")
                .and_then(|i| i.get_mut("dataSetInformation"))
                .and_then(Value::as_object_mut)
        {
            di.shift_remove("common:generalComment");
        }
    } else if !preserve_existing_comment
        && let Some(di) = process
            .get_mut("processInformation")
            .and_then(|i| i.get_mut("dataSetInformation"))
            .and_then(Value::as_object_mut)
    {
        di.shift_remove("common:generalComment");
    }

    if let Some(advice) = model
        .get("modellingAndValidation")
        .and_then(|m| m.get("dataSourcesTreatmentEtc"))
        .and_then(|t| t.get("useAdviceForDataSet"))
    {
        let mv = ensure_obj_mut(process, "modellingAndValidation");
        let tr = ensure_obj_mut(mv, "dataSourcesTreatmentAndRepresentativeness");
        if advice.as_array().is_some_and(Vec::is_empty) {
            tr.shift_remove("useAdviceForDataSet");
        } else {
            tr.insert("useAdviceForDataSet".to_string(), advice.clone());
        }
    }

    let model_admin = model
        .get("administrativeInformation")
        .and_then(Value::as_object);
    if let Some(goal) = model_admin
        .and_then(|a| a.get("common:commissionerAndGoal"))
        .and_then(Value::as_object)
        && let Some(apps) = goal.get("common:intendedApplications")
    {
        let adm = ensure_obj_mut(process, "administrativeInformation");
        let pg = ensure_obj_mut(adm, "common:commissionerAndGoal");
        pg.insert("common:intendedApplications".to_string(), apps.clone());
        if let Some(comm) = goal.get("common:referenceToCommissioner") {
            pg.insert("common:referenceToCommissioner".to_string(), comm.clone());
        }
    }

    let rights_fields = [
        "common:referenceToOwnershipOfDataSet",
        "common:copyright",
        "common:licenseType",
        "common:accessRestrictions",
    ];
    if let Some(mr) = model_admin
        .and_then(|a| a.get("publicationAndOwnership"))
        .and_then(Value::as_object)
        && rights_fields.iter().any(|k| mr.contains_key(*k))
    {
        let adm = ensure_obj_mut(process, "administrativeInformation");
        let pub_own = ensure_obj_mut(adm, "publicationAndOwnership");
        for key in rights_fields {
            pub_own.shift_remove(key);
            if let Some(val) = mr.get(key) {
                if key == "common:accessRestrictions" && val.as_array().is_some_and(Vec::is_empty) {
                    continue;
                }
                pub_own.insert(key.to_string(), val.clone());
            }
        }
    }
}

struct ResultIdentity<'a> {
    source_model: Option<&'a Map<String, Value>>,
    retained_source: bool,
    source_model_id: &'a str,
    source_model_version: &'a str,
    source_model_name_info: &'a Value,
    process_id: &'a str,
    process_version: &'a str,
    role: &'static str,
    projection_signature: &'a str,
    process_instances: &'a [ProcessInstance],
    edges: &'a [ModelEdge],
    metadata_overrides: &'a Map<String, Value>,
    attach_graph_snapshot_uri: Option<&'a str>,
}

fn materialize_result_process(
    source: &Value,
    exchange_items: Vec<Value>,
    reference_exchange_internal_id: &str,
    opts: &ResultIdentity<'_>,
) -> Value {
    let mut final_process = source.clone();
    let ds = process_dataset_root_mut(&mut final_process);
    if let Some(sm) = opts.source_model {
        apply_model_declarations(sm, ds, opts.retained_source);
    }

    let pi = ensure_obj_mut(ds, "processInformation");
    let di = ensure_obj_mut(pi, "dataSetInformation");
    di.insert("common:UUID".to_string(), json!(opts.process_id));
    di.insert("name".to_string(), opts.source_model_name_info.clone());

    let has_comment = ensure_list(di.get("common:generalComment"))
        .into_iter()
        .any(|item| {
            item.as_object()
                .is_some_and(|o| first_non_empty(&[o.get("#text")]).is_some())
        });
    if !has_comment {
        let comment = if opts.role == "primary" {
            multilang_from_text(
                format!(
                    "Local {} resulting process generated from lifecycle model {}; exchanges are aggregated from included processes with internal linked flows cancelled.",
                    opts.role, opts.source_model_id
                ),
                format!(
                    "本地为生命周期模型 {} 生成的 {} resulting process；其 exchanges 由包含过程聚合并抵消内部连接 flow 后得到。",
                    opts.source_model_id, opts.role
                ),
            )
        } else {
            multilang_from_text(
                format!(
                    "Local {} process generated from lifecycle model {}.",
                    opts.role, opts.source_model_id
                ),
                format!(
                    "为生命周期模型 {} 生成的 {} 过程。",
                    opts.source_model_id, opts.role
                ),
            )
        };
        di.insert("common:generalComment".to_string(), comment);
    }

    let qr = ensure_obj_mut(pi, "quantitativeReference");
    qr.insert(
        "referenceToReferenceFlow".to_string(),
        json!(reference_exchange_internal_id),
    );

    let tech = ensure_obj_mut(pi, "technology");
    let included: Vec<Value> = opts
        .process_instances
        .iter()
        .map(|i| i.reference_to_process.clone())
        .collect();
    if included.len() == 1 {
        tech.insert(
            "referenceToIncludedProcesses".to_string(),
            included[0].clone(),
        );
    } else if !included.is_empty() {
        tech.insert(
            "referenceToIncludedProcesses".to_string(),
            Value::Array(included),
        );
    }

    ds.insert(
        "exchanges".to_string(),
        json!({ "exchange": exchange_items }),
    );

    let adm = ensure_obj_mut(ds, "administrativeInformation");
    let pub_own = ensure_obj_mut(adm, "publicationAndOwnership");
    pub_own.insert(
        "common:dataSetVersion".to_string(),
        json!(opts.process_version),
    );
    let existing_uri =
        first_non_empty(&[pub_own.get("common:permanentDataSetURI")]).map(ToString::to_string);
    let canonical_uri = format!(
        "https://lcdn.tiangong.earth/datasetdetail/process.xhtml?uuid={}&version={}",
        opts.process_id, opts.process_version
    );
    let chosen_uri = match existing_uri {
        Some(ref u)
            if !u.contains("local.tiangong.invalid")
                && u.contains(opts.process_id)
                && (!u.contains("version=")
                    || u.contains(&format!("version={}", opts.process_version))) =>
        {
            u.clone()
        }
        _ => canonical_uri,
    };
    pub_own.insert("common:permanentDataSetURI".to_string(), json!(chosen_uri));

    let mv = ensure_obj_mut(ds, "modellingAndValidation");
    let lci = ensure_obj_mut(mv, "LCIMethodAndAllocation");
    let type_of_ds = first_non_empty(&[opts.metadata_overrides.get("type_of_data_set")])
        .unwrap_or("Partly terminated system")
        .to_string();
    lci.insert("typeOfDataSet".to_string(), json!(type_of_ds));

    let mut metadata = Map::new();
    metadata.insert(
        "generated_from_lifecyclemodel_id".to_string(),
        json!(opts.source_model_id),
    );
    metadata.insert(
        "generated_from_lifecyclemodel_version".to_string(),
        json!(opts.source_model_version),
    );
    metadata.insert("projection_role".to_string(), json!(opts.role));
    metadata.insert(
        "projection_signature".to_string(),
        json!(opts.projection_signature),
    );
    metadata.insert("type_of_data_set".to_string(), json!(type_of_ds));
    for (k, v) in opts.metadata_overrides {
        metadata.insert(k.clone(), v.clone());
    }
    if let Some(uri) = opts.attach_graph_snapshot_uri {
        metadata.insert("graph_snapshot_uri".to_string(), json!(uri));
    }

    let root_obj = final_process.as_object_mut().unwrap();
    root_obj.insert("projectionMetadata".to_string(), Value::Object(metadata));
    root_obj.insert(
        "topologySummary".to_string(),
        json!({
            "process_instance_count": opts.process_instances.len(),
            "edge_count": opts.edges.len(),
        }),
    );
    final_process
}

fn allocation_aggregation_key(exchange: &Map<String, Value>) -> String {
    let fref = exchange
        .get("referenceToFlowDataSet")
        .and_then(Value::as_object);
    let val = json!([
        fref.and_then(|r| r.get("@refObjectId"))
            .cloned()
            .unwrap_or(Value::Null),
        exchange
            .get("exchangeDirection")
            .cloned()
            .unwrap_or(Value::Null),
        fref.and_then(|r| r.get("@version"))
            .cloned()
            .unwrap_or(Value::Null),
        exchange
            .get("referenceToFlowPropertyDataSet")
            .cloned()
            .unwrap_or(Value::Null),
        exchange
            .get("referenceToUnitGroupDataSet")
            .cloned()
            .unwrap_or(Value::Null),
        exchange
            .get("referenceToUnit")
            .cloned()
            .unwrap_or(Value::Null),
        exchange.get("unit").cloned().unwrap_or(Value::Null),
        exchange.get("functionType").cloned().unwrap_or(Value::Null),
        exchange.get("location").cloned().unwrap_or(Value::Null),
    ]);
    serde_json::to_string(&val).unwrap()
}

struct AllocationContribution {
    source: String,
    instance: String,
    already_allocated: bool,
    fallback_allocations: Option<Vec<(String, f64)>>,
    exchange: Map<String, Value>,
    amount: f64,
}

struct QuantizationEntry {
    target_id: String,
    percentage_error: f64,
    amount_error: f64,
}

struct AllocationGroup {
    key: String,
    amount: f64,
    exchange: Map<String, Value>,
    contributions: Vec<AllocationContribution>,
    quantization: Vec<QuantizationEntry>,
}

fn alloc_fail(source: &str, reason: &str) -> AppError {
    AppError::cli(
        "LIFECYCLEMODEL_ALLOCATION_TRANSFORMATION_UNSUPPORTED",
        format!(
            "Allocation transformation unsupported at {source}: {reason}. Supply an unallocated inventory with explicit compatible declarations."
        ),
        2,
    )
}

fn reconcile_resulting_allocations(
    groups: &mut [AllocationGroup],
    source_targets: &BTreeMap<String, usize>,
    final_ids: &BTreeMap<usize, String>,
    active_indices: &[usize],
) -> Result<(), AppError> {
    for &gidx in active_indices {
        let has_any = groups[gidx]
            .contributions
            .iter()
            .any(|c| has_allocation_declaration(&c.exchange));
        if !has_any {
            continue;
        }
        let gkey = groups[gidx].key.clone();
        let gamount = groups[gidx].amount;
        if gamount <= 0.0 || !gamount.is_finite() {
            return Err(alloc_fail(&gkey, "zero or signed denominator"));
        }
        let mut quantities: BTreeMap<String, f64> = BTreeMap::new();
        for contrib in &groups[gidx].contributions {
            let ex_used: Map<String, Value> = if has_allocation_declaration(&contrib.exchange) {
                contrib.exchange.clone()
            } else {
                let Some(ref fb) = contrib.fallback_allocations else {
                    return Err(alloc_fail(&gkey, "mixed declared and undeclared inventory"));
                };
                let mut cloned = contrib.exchange.clone();
                let allocs: Vec<Value> = fb
                    .iter()
                    .map(|(tid, frac)| {
                        json!({
                            "@internalReferenceToCoProduct": tid,
                            "@allocatedFraction": format_ecma_f64(*frac),
                        })
                    })
                    .collect();
                cloned.insert("allocations".to_string(), json!({ "allocation": allocs }));
                cloned
            };
            if contrib.amount < 0.0 || !contrib.amount.is_finite() {
                return Err(alloc_fail(
                    &contrib.source,
                    "signed or nonfinite contribution",
                ));
            }
            let raw_decl = ex_used.get("allocations").and_then(|a| a.get("allocation"));
            let vector = ensure_list(raw_decl);
            if vector.is_empty() {
                return Err(alloc_fail(&contrib.source, "empty allocation vector"));
            }
            let mut seen = BTreeSet::new();
            let mut total = 0.0;
            for entry in vector {
                let item = entry.as_object();
                let target = item
                    .and_then(|o| o.get("@internalReferenceToCoProduct"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        alloc_fail(
                            &contrib.source,
                            "targetless legacy shares require an explicit source allocation mode",
                        )
                    })?;
                if !seen.insert(target.to_string()) {
                    return Err(alloc_fail(
                        &contrib.source,
                        &format!("duplicate target {target}"),
                    ));
                }
                let pct_str = item
                    .and_then(|o| o.get("@allocatedFraction"))
                    .and_then(Value::as_str)
                    .filter(|s| re_alloc_percent().is_match(s))
                    .ok_or_else(|| alloc_fail(&contrib.source, "invalid percentage"))?;
                let frac = pct_str.parse::<f64>().unwrap_or(f64::NAN);
                if !frac.is_finite() || !(0.0..=100.0).contains(&frac) {
                    return Err(alloc_fail(&contrib.source, "fraction outside 0–100"));
                }
                total += frac;
                let ident = serde_json::to_string(&json!([contrib.instance, target])).unwrap();
                let final_id = source_targets
                    .get(&ident)
                    .and_then(|ti| final_ids.get(ti))
                    .ok_or_else(|| {
                        alloc_fail(
                            &contrib.source,
                            &format!("missing or eliminated target {target}"),
                        )
                    })?;
                *quantities.entry(final_id.clone()).or_insert(0.0) +=
                    (contrib.amount * frac) / 100.0;
            }
            if (total - 100.0).abs() > ALLOCATION_SUM_TOLERANCE {
                return Err(alloc_fail(&contrib.source, "fractions do not total 100"));
            }
        }

        struct Share {
            target: String,
            target_num: u64,
            units: i64,
            remainder: f64,
            exact_units: f64,
        }
        let mut shares: Vec<Share> = quantities
            .into_iter()
            .map(|(target, qty)| {
                let target_num = target.parse::<u64>().unwrap_or(0);
                let exact_units = (100_000.0 * qty) / gamount;
                let units = exact_units.floor() as i64;
                Share {
                    target,
                    target_num,
                    units,
                    remainder: exact_units - (units as f64),
                    exact_units,
                }
            })
            .collect();
        shares.sort_by_key(|s| s.target_num);
        let exact_sum: f64 = shares.iter().map(|s| s.exact_units).sum();
        let unit_sum: i64 = shares.iter().map(|s| s.units).sum();
        let residual = (exact_sum.round() as i64) - unit_sum;
        let mut order: Vec<usize> = (0..shares.len()).collect();
        order.sort_by(|&a, &b| {
            shares[b]
                .remainder
                .total_cmp(&shares[a].remainder)
                .then_with(|| shares[a].target_num.cmp(&shares[b].target_num))
        });
        for &idx in order.iter().take(residual.max(0) as usize) {
            shares[idx].units += 1;
        }
        let alloc_values: Vec<Value> = shares
            .iter()
            .map(|s| {
                json!({
                    "@internalReferenceToCoProduct": s.target,
                    "@allocatedFraction": format_ecma_f64((s.units as f64) / 1000.0),
                })
            })
            .collect();
        groups[gidx].quantization = shares
            .iter()
            .map(|s| QuantizationEntry {
                target_id: s.target.clone(),
                percentage_error: ((s.units as f64) - s.exact_units).abs() / 1000.0,
                amount_error: (((s.units as f64) - s.exact_units).abs() * gamount) / 100_000.0,
            })
            .collect();
        let mut allocs_wrapper = groups[gidx]
            .exchange
            .get("allocations")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        allocs_wrapper.insert(
            "allocation".to_string(),
            if alloc_values.len() == 1 {
                alloc_values[0].clone()
            } else {
                Value::Array(alloc_values)
            },
        );
        groups[gidx]
            .exchange
            .insert("allocations".to_string(), Value::Object(allocs_wrapper));
    }
    Ok(())
}

fn reference_to_resulting_process(model: &Value) -> (Option<String>, Option<String>) {
    let root = lifecyclemodel_root(model);
    let r = root
        .get("lifeCycleModelInformation")
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(|d| d.get("referenceToResultingProcess"))
        .and_then(Value::as_object);
    (
        first_non_empty(&[
            r.and_then(|o| o.get("@refObjectId")),
            r.and_then(|o| o.get("id")),
        ])
        .map(ToString::to_string),
        first_non_empty(&[
            r.and_then(|o| o.get("@version")),
            r.and_then(|o| o.get("version")),
        ])
        .map(ToString::to_string),
    )
}

fn reference_process_instance_id(model: &Value) -> Result<Option<String>, AppError> {
    let root = lifecyclemodel_root(model);
    let Some(ref_val) = root
        .get("lifeCycleModelInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceProcess"))
    else {
        return Ok(None);
    };
    let val = if let Some(obj) = ref_val.as_object() {
        obj.get("@refObjectId").or_else(|| obj.get("id"))
    } else {
        Some(ref_val)
    };
    if let Some(n) = val.and_then(Value::as_i64) {
        return Ok(Some(n.to_string()));
    }
    if let Some(s) = first_non_empty(&[val]) {
        return Ok(Some(s.to_string()));
    }
    Err(AppError::cli(
        "LIFECYCLEMODEL_REFERENCE_INSTANCE_INVALID",
        "The declared reference process instance is invalid.",
        2,
    ))
}

fn choose_reference_instance<'a>(
    instances: &'a [ProcessInstance],
    requested: Option<&str>,
) -> Result<&'a ProcessInstance, AppError> {
    if instances.is_empty() {
        return Err(AppError::cli(
            "LIFECYCLEMODEL_PROCESS_INSTANCES_REQUIRED",
            "Lifecycle model does not contain any process instances.",
            2,
        ));
    }
    let mut ids = BTreeSet::new();
    for inst in instances {
        if !ids.insert(inst.instance_id.as_str()) {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_REFERENCE_INSTANCE_AMBIGUOUS",
                format!("Duplicate process instance ID {}", inst.instance_id),
                2,
            ));
        }
    }
    if let Some(req_id) = requested {
        if let Some(found) = instances.iter().find(|i| i.instance_id == req_id) {
            return Ok(found);
        }
        return Err(AppError::cli(
            "LIFECYCLEMODEL_REFERENCE_INSTANCE_NOT_FOUND",
            format!("Reference process instance {req_id} was not found."),
            2,
        ));
    }
    if let Some(scaled) = instances.iter().find(|i| i.multiplication_factor > 0.0) {
        return Ok(scaled);
    }
    Ok(&instances[0])
}

fn clone_exchange_with_amount(
    exchange: &Map<String, Value>,
    amount: f64,
    internal_id: &str,
    quantitative_reference: bool,
) -> Value {
    let mut cloned = exchange.clone();
    cloned.insert("@dataSetInternalID".to_string(), json!(internal_id));
    let norm = format_ecma_f64(normalize_numeric_output(amount));
    cloned.insert("meanAmount".to_string(), json!(norm));
    if cloned.contains_key("resultingAmount") {
        cloned.insert("resultingAmount".to_string(), json!(norm));
    }
    cloned.insert(
        "quantitativeReference".to_string(),
        json!(quantitative_reference),
    );
    Value::Object(cloned)
}

#[allow(clippy::too_many_arguments)]
fn build_primary_resulting_process_payload(
    source_model: &Map<String, Value>,
    identity: &ModelIdentity,
    source_model_name_info: &Value,
    process_id: &str,
    process_version: &str,
    projection_signature: &str,
    instances: &[ProcessInstance],
    edges: &[ModelEdge],
    records: &BTreeMap<String, ProcessRecord>,
    ref_instance_id: Option<&str>,
    metadata_overrides: &Map<String, Value>,
    attach_graph_snapshot_uri: Option<&str>,
    flow_docs: &[Value],
    ctx: &DatasetCommandContext<'_>,
) -> Result<(Value, Map<String, Value>), AppError> {
    let chosen_instance = choose_reference_instance(instances, ref_instance_id)?;
    let final_record = &records[&format!(
        "{}@{}",
        chosen_instance.process_id, chosen_instance.process_version
    )];

    let mut groups: Vec<AllocationGroup> = Vec::new();
    let mut group_idx_by_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut source_targets: BTreeMap<String, usize> = BTreeMap::new();
    let mut source_target_order: Vec<(String, usize)> = Vec::new();
    let mut instances_with_alloc: BTreeSet<String> = BTreeSet::new();

    for inst in instances {
        if inst.multiplication_factor == 0.0 {
            continue;
        }
        let rec = &records[&format!("{}@{}", inst.process_id, inst.process_version)];
        let ds = process_dataset_root(&rec.raw).unwrap();
        let exchanges: Vec<&Map<String, Value>> =
            ensure_list(ds.get("exchanges").and_then(|e| e.get("exchange")))
                .into_iter()
                .filter_map(Value::as_object)
                .collect();
        let already_allocated = ds
            .get("modellingAndValidation")
            .and_then(|m| m.get("LCIMethodAndAllocation"))
            .and_then(|l| l.get("typeOfDataSet"))
            .and_then(Value::as_str)
            == Some("LCI result");
        let semantics = analyze_process_semantics_for_result(
            rec.raw.as_object().unwrap(),
            flow_docs,
            ctx.cwd,
            ctx.env,
            ctx.tidas_runner,
        )?;
        let sem_status = semantics
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("failed");
        if exchanges.iter().any(|e| e.contains_key("allocations")) && sem_status != "passed" {
            let issue_list: Vec<String> = semantics
                .get("issues")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|i| {
                            format!(
                                "{}: {}",
                                i.get("path").and_then(Value::as_str).unwrap_or(""),
                                i.get("code").and_then(Value::as_str).unwrap_or("")
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Err(AppError::cli(
                "LIFECYCLEMODEL_SOURCE_ALLOCATION_INVALID",
                format!(
                    "Source allocation semantics failed at {}: {}",
                    inst.instance_id,
                    issue_list.join("; ")
                ),
                2,
            ));
        }
        let interps = semantics.get("interpretations").and_then(Value::as_array);
        let ref_ids: Vec<&str> = semantics
            .get("reference")
            .and_then(|r| r.get("ids"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        for ex in exchanges {
            let flow_uuid = first_non_empty(&[ex
                .get("referenceToFlowDataSet")
                .and_then(|r| r.get("@refObjectId"))]);
            let direction = first_non_empty(&[ex.get("exchangeDirection")]);
            if flow_uuid.is_none() || !matches!(direction, Some("Input" | "Output")) {
                continue;
            }
            let ex_id = js_value_string(ex.get("@dataSetInternalID"));
            let interp = interps.and_then(|arr| {
                arr.iter().find(|item| {
                    item.get("exchangeId").and_then(Value::as_str) == Some(ex_id.as_str())
                })
            });
            let mode = interp.and_then(|i| i.get("mode")).and_then(Value::as_str);
            let compat_vec = interp
                .filter(|_| mode.is_some_and(|m| m.starts_with("legacy-")))
                .and_then(|i| i.get("allocations"))
                .and_then(Value::as_array);
            if mode == Some("legacy-output-share")
                && let Some(cv) = compat_vec
                && !cv.iter().any(|item| {
                    item.get("targetId").and_then(Value::as_str)
                        == Some(rec.reference_exchange_internal_id.as_str())
                })
            {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_ALLOCATION_COMPATIBILITY_UNREPRESENTABLE",
                    format!(
                        "Legacy Output-share compatibility has default-one reference outside the declared targets at {}; no conservative explicit-vector conversion is available.",
                        inst.instance_id
                    ),
                    2,
                ));
            }
            let contrib_ex = if let Some(cv) = compat_vec {
                let mut c = ex.clone();
                let allocs: Vec<Value> = cv
                    .iter()
                    .map(|item| {
                        json!({
                            "@internalReferenceToCoProduct": item["targetId"],
                            "@allocatedFraction": format_ecma_f64(item["fraction"].as_f64().unwrap()),
                        })
                    })
                    .collect();
                c.insert("allocations".to_string(), json!({ "allocation": allocs }));
                c
            } else {
                ex.clone()
            };
            let fallback_allocs = if sem_status == "passed"
                && matches!(mode, Some("undeclared" | "legacy-scalar-empty"))
                && ref_ids.len() == 1
            {
                Some(vec![(ref_ids[0].to_string(), 100.0)])
            } else {
                None
            };

            let key = allocation_aggregation_key(ex);
            let source = format!("{}/{ex_id}", inst.instance_id);
            let source_key = serde_json::to_string(&json!([inst.instance_id, ex_id])).unwrap();
            if source_targets.contains_key(&source_key) {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_ALLOCATION_ID_AMBIGUOUS",
                    format!("Duplicate exchange identity {source}"),
                    2,
                ));
            }
            if has_allocation_declaration(ex) {
                instances_with_alloc.insert(inst.instance_id.clone());
                if already_allocated {
                    return Err(AppError::cli(
                        "LIFECYCLEMODEL_ALLOCATION_ALREADY_APPLIED",
                        format!(
                            "Already allocated inventory cannot declare allocation at {source}"
                        ),
                        2,
                    ));
                }
            }
            let base_amt = to_finite_number(
                ex.get("meanAmount").or_else(|| ex.get("resultingAmount")),
                "exchange amount",
            )
            .unwrap();
            let scaled = base_amt * inst.multiplication_factor;
            if !scaled.is_finite() {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_INVALID_NUMBER",
                    format!("Scaled exchange amount is not finite at {source}"),
                    2,
                ));
            }
            if has_allocation_declaration(&contrib_ex) && scaled <= 0.0 {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_ALLOCATION_TRANSFORMATION_UNSUPPORTED",
                    format!("Zero or signed allocated contribution at {source}"),
                    2,
                ));
            }

            let contrib = AllocationContribution {
                source,
                instance: inst.instance_id.clone(),
                already_allocated,
                fallback_allocations: fallback_allocs,
                exchange: contrib_ex,
                amount: scaled,
            };
            let gidx = if let Some(&existing_idx) = group_idx_by_key.get(&key) {
                groups[existing_idx].amount += scaled;
                groups[existing_idx].contributions.push(contrib);
                existing_idx
            } else {
                let idx = groups.len();
                groups.push(AllocationGroup {
                    key: key.clone(),
                    amount: scaled,
                    exchange: ex.clone(),
                    contributions: vec![contrib],
                    quantization: Vec::new(),
                });
                group_idx_by_key.insert(key, idx);
                idx
            };
            source_targets.insert(source_key.clone(), gidx);
            source_target_order.push((source_key, gidx));
        }
    }

    for group in &mut groups {
        group.contributions.sort_by(|a, b| {
            let ka =
                serde_json::to_string(&json!([a.instance, a.exchange.get("@dataSetInternalID")]))
                    .unwrap();
            let kb =
                serde_json::to_string(&json!([b.instance, b.exchange.get("@dataSetInternalID")]))
                    .unwrap();
            ka.cmp(&kb)
        });
        let sum: f64 = group.contributions.iter().map(|c| c.amount).sum();
        group.amount = normalize_numeric_output(sum);
        let allocated = group
            .contributions
            .iter()
            .any(|c| has_allocation_declaration(&c.exchange));
        if allocated {
            if group.amount <= 0.0 {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_ALLOCATION_TRANSFORMATION_UNSUPPORTED",
                    format!("Zero or signed allocated quantity basis at {}", group.key),
                    2,
                ));
            }
            for item in &group.contributions {
                if item.already_allocated {
                    return Err(AppError::cli(
                        "LIFECYCLEMODEL_ALLOCATION_ALREADY_APPLIED",
                        format!(
                            "Already allocated inventory cannot participate in declared allocation at {}",
                            item.source
                        ),
                        2,
                    ));
                }
            }
        }
        for item in &group.contributions {
            assert_static_exchange_amount(&item.exchange, &item.source, allocated)?;
        }
    }

    let inst_by_id: BTreeMap<&str, &ProcessInstance> = instances
        .iter()
        .map(|i| (i.instance_id.as_str(), i))
        .collect();
    let mut sorted_edges: Vec<&ModelEdge> = edges.iter().collect();
    sorted_edges.sort_by(|a, b| {
        let ka = serde_json::to_string(&json!([a.from, a.to, a.flow_uuid, a.edge_id])).unwrap();
        let kb = serde_json::to_string(&json!([b.from, b.to, b.flow_uuid, b.edge_id])).unwrap();
        ka.cmp(&kb)
    });

    for edge in sorted_edges {
        let Some(down_inst) = inst_by_id.get(edge.to.as_str()) else {
            continue;
        };
        if down_inst.multiplication_factor == 0.0
            || inst_by_id
                .get(edge.from.as_str())
                .is_some_and(|i| i.multiplication_factor == 0.0)
        {
            continue;
        }
        for (ep_key, val_opt) in [
            ("upstream_flow_uuid", edge.upstream_flow_uuid.as_ref()),
            ("downstream_flow_uuid", edge.downstream_flow_uuid.as_ref()),
        ] {
            if let Some(val) = val_opt {
                let s = first_non_empty(&[Some(val)]);
                if s.is_none() || s != edge.flow_uuid.as_deref() {
                    return Err(AppError::cli_with_details(
                        "LIFECYCLEMODEL_CONNECTION_MAPPING_UNSUPPORTED",
                        format!(
                            "Unsupported connection Flow mapping at {}: {ep_key} does not match {}. The builder requires the same exact Flow at both endpoints; display dominance does not define a numerical conversion.",
                            edge.edge_id,
                            edge.flow_uuid.as_deref().unwrap_or("(missing)")
                        ),
                        2,
                        json!({ "edge_id": edge.edge_id, "endpoint": ep_key, "declared": val }),
                    ));
                }
            }
        }
        let Some(ref ef) = edge.flow_uuid else {
            continue;
        };
        let mut down_cands: Vec<(usize, usize)> = Vec::new();
        let mut up_cands: Vec<(usize, usize)> = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            for (ci, c) in g.contributions.iter().enumerate() {
                let fid = c
                    .exchange
                    .get("referenceToFlowDataSet")
                    .and_then(|r| r.get("@refObjectId"))
                    .and_then(Value::as_str);
                let dir = c.exchange.get("exchangeDirection").and_then(Value::as_str);
                if c.instance == edge.to && fid == Some(ef.as_str()) && dir == Some("Input") {
                    down_cands.push((gi, ci));
                }
                if c.instance == edge.from && fid == Some(ef.as_str()) && dir == Some("Output") {
                    up_cands.push((gi, ci));
                }
            }
        }
        let affected_alloc = down_cands.iter().chain(up_cands.iter()).any(|&(gi, _)| {
            groups[gi]
                .contributions
                .iter()
                .any(|c| has_allocation_declaration(&c.exchange))
        });
        let allocated = instances_with_alloc.contains(&edge.from)
            || instances_with_alloc.contains(&edge.to)
            || affected_alloc;
        let competing = edges.iter().any(|other| {
            !std::ptr::eq(other, edge)
                && inst_by_id
                    .get(other.from.as_str())
                    .is_none_or(|i| i.multiplication_factor != 0.0)
                && inst_by_id
                    .get(other.to.as_str())
                    .is_none_or(|i| i.multiplication_factor != 0.0)
                && other.flow_uuid.as_deref() == Some(ef.as_str())
                && (other.from == edge.from || other.to == edge.to)
        });
        let basis_ok = !competing
            && down_cands.len() == 1
            && up_cands.len() == 1
            && groups[up_cands[0].0].key.replace("\"Output\"", "\"Input\"")
                == groups[down_cands[0].0].key
            && groups[down_cands[0].0].contributions[down_cands[0].1].amount >= 0.0
            && groups[up_cands[0].0].contributions[up_cands[0].1].amount >= 0.0;
        if !basis_ok {
            return Err(AppError::cli(
                if allocated {
                    "LIFECYCLEMODEL_ALLOCATION_CANCELLATION_AMBIGUOUS"
                } else {
                    "LIFECYCLEMODEL_CANCELLATION_BASIS_AMBIGUOUS"
                },
                format!(
                    "{} at {}; retain unique exact endpoint exchanges and explicit connection quantities.",
                    if allocated {
                        "Allocation cancellation has no unique source lineage"
                    } else {
                        "Mixed exact Flow/basis cancellation or competing connection"
                    },
                    edge.edge_id
                ),
                2,
            ));
        }

        let (dgi, dci) = down_cands[0];
        let (ugi, uci) = up_cands[0];
        for (ep_name, decl_opt, gi, ci) in [
            (
                "outputExchange",
                edge.upstream_flow_version.as_ref(),
                ugi,
                uci,
            ),
            (
                "downstreamProcess",
                edge.downstream_flow_version.as_ref(),
                dgi,
                dci,
            ),
        ] {
            if let Some(decl) = decl_opt {
                let actual = groups[gi].contributions[ci]
                    .exchange
                    .get("referenceToFlowDataSet")
                    .and_then(|r| r.get("@version"));
                let ok = decl
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .is_some_and(|s| actual.and_then(Value::as_str) == Some(s));
                if !ok {
                    return Err(AppError::cli_with_details(
                        "LIFECYCLEMODEL_CONNECTION_VERSION_MISMATCH",
                        format!(
                            "Connection version mismatch at {}/{ep_name}: declared {}, inventory {}.",
                            edge.edge_id,
                            js_value_string(Some(decl)),
                            js_value_string(actual),
                        ),
                        2,
                        json!({
                            "edge_id": edge.edge_id,
                            "endpoint": ep_name,
                            "declaredVersion": decl,
                            "actualVersion": actual,
                        }),
                    ));
                }
            }
        }
        let internal_amt = groups[dgi].contributions[dci]
            .amount
            .min(groups[ugi].contributions[uci].amount);
        groups[dgi].contributions[dci].amount =
            normalize_numeric_output(groups[dgi].contributions[dci].amount - internal_amt);
        groups[dgi].amount = normalize_numeric_output(groups[dgi].amount - internal_amt);
        groups[ugi].contributions[uci].amount =
            normalize_numeric_output(groups[ugi].contributions[uci].amount - internal_amt);
        groups[ugi].amount = normalize_numeric_output(groups[ugi].amount - internal_amt);
    }

    let mut sorted_group_indices: Vec<usize> = (0..groups.len()).collect();
    sorted_group_indices.sort_by(|&a, &b| groups[a].key.cmp(&groups[b].key));

    let mut final_ids: BTreeMap<usize, String> = BTreeMap::new();
    let mut active_indices: Vec<usize> = Vec::new();
    for &gi in &sorted_group_indices {
        if groups[gi].amount > 0.0 {
            let next = (final_ids.len() + 1).to_string();
            final_ids.insert(gi, next);
            active_indices.push(gi);
        }
    }

    reconcile_resulting_allocations(&mut groups, &source_targets, &final_ids, &active_indices)?;

    let mut evidence = Map::new();
    evidence.insert(
        "profile".to_string(),
        json!("tiangong.resulting-process-allocation.v1"),
    );
    evidence.insert(
        "inventory_mode".to_string(),
        json!("allocation-not-applied-by-builder"),
    );
    evidence.insert("allocation_percentage_precision".to_string(), json!(3));
    evidence.insert(
        "allocation_percentage_error_bound".to_string(),
        json!(0.001),
    );
    evidence.insert(
        "allocation_absolute_amount_error_bound_factor".to_string(),
        json!(0.00001),
    );
    let mut quant_rows = Vec::new();
    for (gi, g) in groups.iter().enumerate() {
        for q in &g.quantization {
            quant_rows.push(json!({
                "targetId": q.target_id,
                "percentage_error": json_f64(q.percentage_error),
                "amount_error": json_f64(q.amount_error),
                "final_exchange_id": final_ids.get(&gi),
            }));
        }
    }
    evidence.insert(
        "allocation_quantization".to_string(),
        Value::Array(quant_rows),
    );
    evidence.insert(
        "source_processes".to_string(),
        Value::Array(
            instances
                .iter()
                .map(|i| {
                    let rec = &records[&format!("{}@{}", i.process_id, i.process_version)];
                    json!({
                        "instance_id": i.instance_id,
                        "process_id": i.process_id,
                        "version": i.process_version,
                        "content_sha256": sha256_json(&rec.raw),
                        "multiplier": json_f64(i.multiplication_factor),
                    })
                })
                .collect(),
        ),
    );
    evidence.insert(
        "provenance".to_string(),
        Value::Array(
            source_target_order
                .iter()
                .map(|(ident, gi)| {
                    json!({
                        "identity": serde_json::from_str::<Value>(ident).unwrap(),
                        "final_exchange_id": final_ids.get(gi),
                    })
                })
                .collect(),
        ),
    );
    let mut contrib_rows = Vec::new();
    for (gi, g) in groups.iter().enumerate() {
        for c in &g.contributions {
            contrib_rows.push(json!({
                "source": c.source,
                "instance": c.instance,
                "remaining_amount": json_f64(c.amount),
                "final_exchange_id": final_ids.get(&gi),
            }));
        }
    }
    evidence.insert("contributions".to_string(), Value::Array(contrib_rows));

    let chosen_key = serde_json::to_string(&json!([
        chosen_instance.instance_id,
        final_record.reference_exchange_internal_id
    ]))
    .unwrap();
    let chosen_target = source_targets.get(&chosen_key).copied();

    let mut exchange_items = Vec::new();
    let mut next_internal_id = 1usize;
    let mut ref_exchange_internal_id = String::new();
    for &gi in &sorted_group_indices {
        if groups[gi].amount <= 0.0 {
            continue;
        }
        let is_qref = chosen_target == Some(gi) && ref_exchange_internal_id.is_empty();
        let iid = next_internal_id.to_string();
        next_internal_id += 1;
        if is_qref {
            ref_exchange_internal_id = iid.clone();
        }
        exchange_items.push(clone_exchange_with_amount(
            &groups[gi].exchange,
            groups[gi].amount,
            &iid,
            is_qref,
        ));
    }

    if ref_exchange_internal_id.is_empty() {
        return Err(AppError::cli(
            "LIFECYCLEMODEL_REFERENCE_OUTPUT_REQUIRED",
            format!(
                "Could not build resulting process reference exchange for lifecycle model {}.",
                identity.id
            ),
            2,
        ));
    }

    let materialized = materialize_result_process(
        &final_record.raw,
        exchange_items,
        &ref_exchange_internal_id,
        &ResultIdentity {
            source_model: Some(source_model),
            retained_source: false,
            source_model_id: &identity.id,
            source_model_version: &identity.version,
            source_model_name_info,
            process_id,
            process_version,
            role: "primary",
            projection_signature,
            process_instances: instances,
            edges,
            metadata_overrides,
            attach_graph_snapshot_uri,
        },
    );
    Ok((materialized, evidence))
}

struct ExistingGroup<'a> {
    members: &'a [Value],
    processes: &'a [Value],
}

struct ResultProduct {
    role: &'static str,
    id: String,
    version: String,
    final_id: Option<Value>,
    json_ordered: Value,
}

struct SolvedGroupOutput {
    products: Vec<ResultProduct>,
    model: Value,
    reference_quantity: Value,
}

fn rg_fail(message: impl Into<String>, details: Option<Value>) -> AppError {
    match details {
        Some(d) => AppError::cli_with_details("LIFECYCLEMODEL_RESULT_GROUP_INVALID", message, 2, d),
        None => AppError::cli("LIFECYCLEMODEL_RESULT_GROUP_INVALID", message, 2),
    }
}

fn strip_scientific_claims(payload: &mut Value, retained: Option<&Value>) {
    let ds = process_dataset_root_mut(payload);
    if let Some(pi) = ds
        .get_mut("processInformation")
        .and_then(Value::as_object_mut)
    {
        pi.shift_remove("mathematicalRelations");
    }
    ds.shift_remove("LCIAResults");

    let old_val = retained
        .and_then(|r| process_dataset_root(r).ok())
        .and_then(|d| d.get("modellingAndValidation"))
        .and_then(|m| m.get("validation"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let reviews: Vec<Value> = ensure_list(old_val.get("review"))
        .into_iter()
        .filter_map(Value::as_object)
        .map(|rev| {
            let mut m = Map::new();
            m.insert("@type".to_string(), json!("Not reviewed"));
            for (k, v) in rev {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        })
        .collect();
    let mut new_val = old_val;
    new_val.insert(
        "review".to_string(),
        if reviews.is_empty() {
            json!({ "@type": "Not reviewed" })
        } else {
            Value::Array(reviews)
        },
    );
    let mv = ensure_obj_mut(ds, "modellingAndValidation");
    mv.insert("validation".to_string(), Value::Object(new_val));

    if let Some(comp) = mv
        .get_mut("complianceDeclarations")
        .and_then(Value::as_object_mut)
        .and_then(|c| c.get_mut("compliance"))
    {
        let items: Vec<&mut Map<String, Value>> = match comp {
            Value::Array(arr) => arr.iter_mut().filter_map(Value::as_object_mut).collect(),
            Value::Object(obj) => vec![obj],
            _ => Vec::new(),
        };
        for item in items {
            for key in [
                "common:approvalOfOverallCompliance",
                "common:nomenclatureCompliance",
                "common:methodologicalCompliance",
                "common:reviewCompliance",
                "common:documentationCompliance",
                "common:qualityCompliance",
            ] {
                item.insert(key.to_string(), json!("Not defined"));
            }
        }
    }
}

fn exchange_payload_for_solved(
    template: &Value,
    direction: ExchangeDirection,
    quantity: f64,
    pivot: bool,
    index: usize,
) -> Value {
    let mut item = template.as_object().cloned().unwrap_or_default();
    for key in [
        "allocations",
        "allocatedFraction",
        "referenceToVariable",
        "minimumAmount",
        "maximumAmount",
        "uncertaintyDistributionType",
        "relativeStandardDeviation95In",
    ] {
        item.shift_remove(key);
    }
    let q_str = format_ecma_f64(quantity);
    item.insert(
        "@dataSetInternalID".to_string(),
        json!((index + 1).to_string()),
    );
    item.insert("exchangeDirection".to_string(), json!(direction.as_tidas()));
    item.insert("meanAmount".to_string(), json!(q_str));
    item.insert("resultingAmount".to_string(), json!(q_str));
    item.insert("quantitativeReference".to_string(), json!(pivot));
    item.insert("dataDerivationTypeStatus".to_string(), json!("Calculated"));
    Value::Object(item)
}

#[allow(clippy::too_many_arguments)]
fn build_solved_result_group(
    model_root: &Map<String, Value>,
    identity: &ModelIdentity,
    model_name_info: &Value,
    reference_instance_id: Option<&str>,
    primary_id: &str,
    primary_version: &str,
    instances: &[ProcessInstance],
    edges: &[ModelEdge],
    records: &BTreeMap<String, ProcessRecord>,
    signature: &str,
    metadata_overrides: &Map<String, Value>,
    target_amount_override: Option<f64>,
    existing: Option<&ExistingGroup<'_>>,
) -> Result<SolvedGroupOutput, AppError> {
    let inst_by_id: BTreeMap<&str, &ProcessInstance> = instances
        .iter()
        .map(|i| (i.instance_id.as_str(), i))
        .collect();
    let source_for = |inst: &ProcessInstance| -> &ProcessRecord {
        &records[&format!("{}@{}", inst.process_id, inst.process_version)]
    };
    let reference = reference_instance_id
        .and_then(|id| inst_by_id.get(id).copied())
        .ok_or_else(|| {
            rg_fail(
                "Select an exact reference instance before calculating all results.",
                None,
            )
        })?;
    let ref_source = source_for(reference);
    let target_amount = target_amount_override
        .unwrap_or(ref_source.reference_amount * reference.multiplication_factor);

    let mut kernel_instances = Vec::with_capacity(instances.len());
    for inst in instances {
        let src = source_for(inst);
        let ds = process_dataset_root(&src.raw).unwrap();
        let raw_exchanges = ensure_list(ds.get("exchanges").and_then(|e| e.get("exchange")));
        let mut kex = Vec::with_capacity(raw_exchanges.len());
        for val in raw_exchanges {
            let ex = val.as_object().cloned().unwrap_or_default();
            let dir_upper = scalar_string(ex.get("exchangeDirection")).to_uppercase();
            let direction = match dir_upper.as_str() {
                "INPUT" => ExchangeDirection::Input,
                "OUTPUT" => ExchangeDirection::Output,
                _ => {
                    return Err(rg_fail(
                        format!(
                            "Invalid direction in exact Process {}@{}",
                            src.process_uuid, src.version
                        ),
                        None,
                    ));
                }
            };
            let picked = [
                ex.get("resultingAmount"),
                ex.get("meanAmount"),
                ex.get("meanValue"),
            ]
            .into_iter()
            .flatten()
            .find(|v| !v.is_null() && v.as_str() != Some(""));
            let amt_num = match picked {
                Some(v) => js_number(Some(v)),
                None => f64::NAN,
            };
            kex.push(KernelExchange {
                internal_id: scalar_string(ex.get("@dataSetInternalID")),
                direction,
                flow_id: scalar_string(
                    ex.get("referenceToFlowDataSet")
                        .and_then(|r| r.get("@refObjectId")),
                ),
                amount: amt_num.is_finite().then_some(amt_num),
                allocations: ex.get("allocations").cloned(),
                raw: Value::Object(ex),
            });
        }
        let mut kconns = Vec::new();
        for ox in ensure_list(
            inst.raw
                .get("connections")
                .and_then(|c| c.get("outputExchange")),
        ) {
            let ox_obj = ox.as_object();
            let flow = scalar_string(ox_obj.and_then(|o| o.get("@flowUUID")));
            let ov = scalar_string(ox_obj.and_then(|o| o.get("@version")));
            for (idx, ds_val) in ensure_list(ox_obj.and_then(|o| o.get("downstreamProcess")))
                .into_iter()
                .enumerate()
            {
                let ds_obj = ds_val.as_object();
                let target = scalar_string(
                    ds_obj.and_then(|o| o.get("@id").or_else(|| o.get("@refObjectId"))),
                );
                let in_flow = scalar_string(ds_obj.and_then(|o| o.get("@flowUUID")));
                let iv = scalar_string(ds_obj.and_then(|o| o.get("@version")));
                kconns.push(KernelConnection {
                    upstream_index: inst.instance_index_str(),
                    downstream_index: target.clone(),
                    output_flow_id: flow.clone(),
                    input_flow_id: if in_flow.is_empty() {
                        flow.clone()
                    } else {
                        in_flow
                    },
                    output_flow_version: (!ov.is_empty()).then_some(ov.clone()),
                    input_flow_version: (!iv.is_empty()).then_some(iv),
                    edge_id: format!("{}:{target}:{flow}:{idx}", inst.instance_id),
                });
            }
        }
        kernel_instances.push(KernelInstanceInput {
            instance_index: inst.instance_id.clone(),
            node_id: None,
            process_id: inst.process_id.clone(),
            process_version: inst.process_version.clone(),
            exchanges: kex,
            ref_exchange_internal_id: (!src.reference_exchange_internal_id.is_empty())
                .then(|| src.reference_exchange_internal_id.clone()),
            connections: kconns,
        });
    }

    let kernel_res = run_matrix_calculation(&KernelPayload {
        ref_instance_index: reference.instance_id.clone(),
        target_amount,
        instances: kernel_instances,
    })
    .map_err(|err| {
        let issues: Vec<Value> = err.issues.iter().map(CalculationIssue::to_json).collect();
        rg_fail(
            format!("Model calculation failed: {}", err.code),
            Some(Value::Array(issues)),
        )
    })?;

    let make_product = |role: &'static str,
                        inst: &ProcessInstance,
                        final_id: Value,
                        exchange_items: Vec<Value>,
                        included: &[ProcessInstance]|
     -> Result<ResultProduct, AppError> {
        let fid_obj = final_id.as_object().unwrap();
        let old: Vec<&Value> = existing
            .map(|ex| {
                ex.members
                    .iter()
                    .filter(|item| {
                        if item.get("type").and_then(Value::as_str) != Some(role) {
                            return false;
                        }
                        if role == "primary" {
                            return true;
                        }
                        let old_fid = item.get("finalId").and_then(Value::as_object);
                        fid_obj
                            .iter()
                            .all(|(k, v)| old_fid.and_then(|o| o.get(k)) == Some(v))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if old.len() > 1 {
            return Err(rg_fail(
                "More than one stored result matches a calculated product.",
                Some(final_id),
            ));
        }
        let prior = old.first().copied();
        let id = match prior {
            Some(p) => scalar_string(p.get("id")),
            None if role == "primary" => primary_id.to_string(),
            None => {
                let mut key_map = Map::new();
                key_map.insert("type".to_string(), json!(role));
                for (k, v) in fid_obj {
                    key_map.insert(k.clone(), v.clone());
                }
                stable_id(&identity.id, &Value::Object(key_map))
            }
        };
        let version = match prior {
            Some(p) => scalar_string(p.get("version")),
            None if role == "primary" => primary_version.to_string(),
            None => identity.version.clone(),
        };
        let retained = prior.and_then(|_| {
            existing
                .and_then(|ex| {
                    ex.processes.iter().find(|p| {
                        p.get("id").and_then(Value::as_str) == Some(id.as_str())
                            && p.get("version").and_then(Value::as_str) == Some(version.as_str())
                    })
                })
                .and_then(|p| p.get("json_ordered"))
                .filter(|v| v.is_object())
        });
        if prior.is_some() && retained.is_none() {
            return Err(rg_fail(
                "A declared result has no verified stored payload.",
                Some(json!({ "id": id, "version": version })),
            ));
        }
        let pivot = exchange_items
            .iter()
            .find(|e| e.get("quantitativeReference") == Some(&Value::Bool(true)))
            .unwrap();
        let pivot_iid = scalar_string(pivot.get("@dataSetInternalID"));
        let generated_name = if role == "primary" {
            model_name_info.clone()
        } else {
            let mut nm = model_name_info.as_object().cloned().unwrap_or_default();
            if let Some(desc) = pivot
                .get("referenceToFlowDataSet")
                .and_then(|r| r.get("common:shortDescription"))
                .filter(|v| !v.is_null())
            {
                nm.insert("baseName".to_string(), desc.clone());
            }
            Value::Object(nm)
        };
        let mut overrides = metadata_overrides.clone();
        if role == "allocated" {
            overrides.insert(
                "type_of_data_set".to_string(),
                json!("Unit process, single operation"),
            );
        }
        let use_retained = retained.is_some() && role != "allocated";
        let src_rec = source_for(inst);
        let mut json_ordered = materialize_result_process(
            if use_retained {
                retained.unwrap()
            } else {
                &src_rec.raw
            },
            exchange_items,
            &pivot_iid,
            &ResultIdentity {
                source_model: (role != "allocated").then_some(model_root),
                retained_source: use_retained,
                source_model_id: &identity.id,
                source_model_version: &identity.version,
                source_model_name_info: &generated_name,
                process_id: &id,
                process_version: &version,
                role,
                projection_signature: signature,
                process_instances: included,
                edges,
                metadata_overrides: &overrides,
                attach_graph_snapshot_uri: None,
            },
        );
        let source_cls = process_dataset_root(&src_rec.raw)
            .unwrap()
            .get("processInformation")
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("classificationInformation"))
            .cloned();
        let model_cls = model_root
            .get("lifeCycleModelInformation")
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("classificationInformation"))
            .cloned();
        let result_di = process_dataset_root_mut(&mut json_ordered)
            .get_mut("processInformation")
            .and_then(|i| i.get_mut("dataSetInformation"))
            .and_then(Value::as_object_mut)
            .unwrap();
        let chosen_cls = model_cls
            .or_else(|| result_di.get("classificationInformation").cloned())
            .or(source_cls);
        if let Some(cls) = chosen_cls {
            result_di.insert("classificationInformation".to_string(), cls);
        }
        strip_scientific_claims(&mut json_ordered, retained);
        Ok(ResultProduct {
            role,
            id,
            version,
            final_id: Some(final_id),
            json_ordered,
        })
    };

    let mut products: Vec<ResultProduct> = Vec::new();
    for group in &kernel_res.groups {
        let inst = inst_by_id[group.root_instance_index.as_str()];
        let final_id = json!({
            "nodeId": inst.instance_id,
            "processId": inst.process_id,
            "allocatedExchangeFlowId": group.pivot_flow_id,
            "allocatedExchangeDirection": group.pivot_direction.as_upper(),
        });
        let included: Vec<ProcessInstance> = instances
            .iter()
            .filter(|src| {
                group
                    .ref_processes
                    .iter()
                    .any(|(pid, pver)| pid == &src.process_id && pver == &src.process_version)
            })
            .cloned()
            .collect();
        let ex_items: Vec<Value> = group
            .exchanges
            .iter()
            .enumerate()
            .map(|(idx, ex)| {
                let qty = if ex.direction == ExchangeDirection::Input {
                    -ex.amount
                } else {
                    ex.amount
                };
                exchange_payload_for_solved(
                    &ex.template.raw,
                    ex.direction,
                    qty,
                    ex.quantitative_reference,
                    idx,
                )
            })
            .collect();
        products.push(make_product(
            group.role, inst, final_id, ex_items, &included,
        )?);
    }

    let mut model = Value::Object(model_root.clone());
    let mut ps_instances_json = Vec::with_capacity(kernel_res.product_system_instances.len());
    for view in &kernel_res.product_system_instances {
        let inst = inst_by_id[view.source_instance_index.as_str()];
        let mut src_obj = inst.raw.as_object().cloned().unwrap_or_default();
        if view.materialize {
            let pivot = view
                .exchanges
                .iter()
                .find(|e| e.internal_id == view.ref_exchange_internal_id)
                .unwrap();
            let final_id = json!({
                "nodeId": inst.instance_id,
                "processId": inst.process_id,
                "sourceVersion": inst.process_version,
                "exchangeId": view.source_exchange_id,
                "allocatedExchangeFlowId": pivot.flow_id,
                "allocatedExchangeDirection": pivot.direction.as_upper(),
            });
            let ex_items: Vec<Value> = view
                .exchanges
                .iter()
                .enumerate()
                .map(|(idx, ex)| {
                    exchange_payload_for_solved(
                        &ex.raw,
                        ex.direction,
                        ex.amount.unwrap(),
                        ex.internal_id == view.ref_exchange_internal_id,
                        idx,
                    )
                })
                .collect();
            let provider = make_product(
                "allocated",
                inst,
                final_id,
                ex_items,
                std::slice::from_ref(inst),
            )?;
            let mut ref_proc = Map::new();
            ref_proc.insert("@type".to_string(), json!("process data set"));
            ref_proc.insert("@refObjectId".to_string(), json!(provider.id));
            ref_proc.insert("@version".to_string(), json!(provider.version));
            ref_proc.insert(
                "@uri".to_string(),
                json!(format!("../processes/{}.xml", provider.id)),
            );
            if let Some(desc) = pivot
                .raw
                .get("referenceToFlowDataSet")
                .and_then(|r| r.get("common:shortDescription"))
            {
                ref_proc.insert("common:shortDescription".to_string(), desc.clone());
            }
            src_obj.insert("referenceToProcess".to_string(), Value::Object(ref_proc));
            src_obj.shift_remove("parameters");
            products.push(provider);
        }

        let mut flow_order: Vec<String> = Vec::new();
        let mut flow_outputs: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        for conn in &view.connections {
            let fkey = format!(
                "{}@{}",
                conn.output_flow_id,
                conn.output_flow_version.as_deref().unwrap_or("")
            );
            if !flow_outputs.contains_key(&fkey) {
                flow_order.push(fkey.clone());
                let mut entry = Map::new();
                entry.insert("@flowUUID".to_string(), json!(conn.output_flow_id));
                if let Some(ref ov) = conn.output_flow_version {
                    entry.insert("@version".to_string(), json!(ov));
                }
                entry.insert("downstreamProcess".to_string(), json!([]));
                flow_outputs.insert(fkey.clone(), entry);
            }
            let mut ds_entry = Map::new();
            ds_entry.insert("@id".to_string(), json!(conn.downstream_index));
            ds_entry.insert("@flowUUID".to_string(), json!(conn.input_flow_id));
            if let Some(ref iv) = conn.input_flow_version {
                ds_entry.insert("@version".to_string(), json!(iv));
            }
            flow_outputs
                .get_mut(&fkey)
                .unwrap()
                .get_mut("downstreamProcess")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(Value::Object(ds_entry));
        }
        let ox_arr: Vec<Value> = flow_order
            .into_iter()
            .map(|k| Value::Object(flow_outputs.remove(&k).unwrap()))
            .collect();
        src_obj.insert("@dataSetInternalID".to_string(), json!(view.instance_index));
        src_obj.insert(
            "@multiplicationFactor".to_string(),
            json!(format_ecma_f64(view.multiplier)),
        );
        src_obj.insert(
            "connections".to_string(),
            json!({ "outputExchange": ox_arr }),
        );
        ps_instances_json.push(Value::Object(src_obj));
    }

    let minfo = ensure_obj_mut(model.as_object_mut().unwrap(), "lifeCycleModelInformation");
    let tech = ensure_obj_mut(minfo, "technology");
    let procs = ensure_obj_mut(tech, "processes");
    procs.insert(
        "processInstance".to_string(),
        Value::Array(ps_instances_json),
    );
    let ref_num: Value = kernel_res
        .ref_instance_index
        .parse::<i64>()
        .map(|n| json!(n))
        .unwrap_or_else(|_| json!(kernel_res.ref_instance_index));
    let mqr = ensure_obj_mut(minfo, "quantitativeReference");
    mqr.insert("referenceToReferenceProcess".to_string(), ref_num);

    let mut result_refs = Vec::new();
    for p in products
        .iter()
        .filter(|p| p.role == "primary")
        .chain(products.iter().filter(|p| p.role == "secondary"))
    {
        let base_name = process_dataset_root(&p.json_ordered)
            .unwrap()
            .get("processInformation")
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("name"))
            .and_then(|n| n.get("baseName"))
            .cloned()
            .unwrap();
        let mut r = Map::new();
        r.insert("@type".to_string(), json!("process data set"));
        r.insert("@refObjectId".to_string(), json!(p.id));
        r.insert("@version".to_string(), json!(p.version));
        r.insert(
            "@uri".to_string(),
            json!(format!("../processes/{}.xml", p.id)),
        );
        r.insert("common:shortDescription".to_string(), base_name);
        result_refs.push(Value::Object(r));
    }
    let mdi = ensure_obj_mut(minfo, "dataSetInformation");
    mdi.insert(
        "referenceToResultingProcess".to_string(),
        Value::Array(result_refs),
    );

    Ok(SolvedGroupOutput {
        products,
        model,
        reference_quantity: json!({
            "instanceId": reference.instance_id,
            "originalAmount": json_f64(ref_source.reference_amount),
            "targetAmount": json_f64(target_amount),
        }),
    })
}

impl ProcessInstance {
    fn instance_index_str(&self) -> String {
        self.instance_id.clone()
    }
}

fn supplied_flow_documents(semantic_context: Option<&Value>) -> Vec<Value> {
    semantic_context
        .and_then(|sc| sc.get("flow_documents"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default()
}

fn run_build_resulting_process_inner(
    request: &Map<String, Value>,
    input_path: &str,
    existing: Option<&ExistingGroup<'_>>,
    ctx: &DatasetCommandContext<'_>,
) -> Result<Value, AppError> {
    let source_model_req = require_json_object(request.get("source_model"), "source_model")?;
    let process_sources_req =
        require_json_object(request.get("process_sources"), "process_sources")?;
    if request.contains_key("publish") {
        return Err(AppError::input(
            "PUBLISH_UNSUPPORTED",
            "Model result generation does not accept publish intent.",
        ));
    }

    let proj_raw = request
        .get("projection")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mode = first_non_empty(&[proj_raw.get("mode")]).unwrap_or("primary-only");
    if mode != "primary-only" && mode != "all-subproducts" {
        return Err(AppError::cli_with_details(
            "LIFECYCLEMODEL_INVALID_PROJECTION_MODE",
            "projection.mode must be primary-only or all-subproducts.",
            2,
            proj_raw.get("mode").cloned().unwrap_or(Value::Null),
        ));
    }
    let target_amount = match proj_raw.get("target_amount") {
        None => None,
        Some(v) => {
            let f = v.as_f64().unwrap_or(f64::NAN);
            if !f.is_finite() || f <= 0.0 {
                return Err(AppError::cli(
                    "LIFECYCLEMODEL_TARGET_AMOUNT_INVALID",
                    "projection.target_amount must be finite and positive.",
                    2,
                ));
            }
            Some(f)
        }
    };
    let metadata_overrides = match proj_raw.get("metadata_overrides") {
        None => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_INVALID_METADATA_OVERRIDES",
                "projection.metadata_overrides must be a JSON object when provided.",
                2,
            ));
        }
    };
    let attach_uri = first_non_empty(&[proj_raw.get("attach_graph_snapshot_uri")]).map(|s| {
        if s.starts_with("file:") || s.contains("://") {
            s.to_string()
        } else {
            resolve_path(
                resolve_path(ctx.cwd, input_path)
                    .parent()
                    .unwrap_or(ctx.cwd),
                s,
            )
            .to_string_lossy()
            .to_string()
        }
    });

    let (selected_model, source_context) = load_model_input(source_model_req, input_path, ctx)?;
    let staged = stage_model_processes(process_sources_req, &selected_model, input_path, ctx)?;

    let root = lifecyclemodel_root(&selected_model);
    let model_data_info = root
        .get("lifeCycleModelInformation")
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object);
    let identity = model_identifier(&selected_model, source_model_req);
    let source_model_name_info =
        normalized_name_info(model_data_info.and_then(|d| d.get("name")), &identity.name);
    let process_instances = extract_process_instances(&selected_model)?;
    let edges = extract_edges(&process_instances);

    // Resolve required process pairs from staged bindings
    let mut seen_pairs = BTreeSet::new();
    let mut required_pairs = Vec::new();
    for inst in &process_instances {
        let key = format!("{}@{}", inst.process_id, inst.process_version);
        if seen_pairs.insert(key) {
            required_pairs.push((inst.process_id.clone(), inst.process_version.clone()));
        }
    }
    let mut records: BTreeMap<String, ProcessRecord> = BTreeMap::new();
    let mut resolution_items: Vec<Value> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for (pid, ver) in &required_pairs {
        let key = format!("{pid}@{ver}");
        if let Some(binding) = staged.iter().find(|b| &b.id == pid && &b.version == ver) {
            let rec = parse_process_record(&binding.payload, pid, ver)?;
            records.insert(key, rec);
            resolution_items.push(json!({
                "process_id": pid,
                "version": ver,
                "resolution": "local_file",
                "source_path": binding.staged_virtual,
            }));
        } else {
            missing.push(key);
        }
    }
    if !missing.is_empty() {
        return Err(AppError::cli(
            "LIFECYCLEMODEL_PROCESS_RESOLUTION_FAILED",
            format!(
                "Could not resolve referenced process datasets for lifecycle model: {}.",
                missing.join(", ")
            ),
            2,
        ));
    }
    let resolution_summary = json!({
        "required_process_count": required_pairs.len(),
        "resolved_process_count": records.len(),
        "local_process_dir_count": 0,
        "explicit_process_file_count": staged.len(),
        "remote_resolution_count": 0,
        "items": resolution_items,
    });

    let (ref_rp_id, ref_rp_ver) = reference_to_resulting_process(&selected_model);
    let ref_proc_inst = reference_process_instance_id(&selected_model)?;
    let sig_seed = json!({
        "source_model_id": identity.id,
        "source_model_version": identity.version,
        "projection_mode": mode,
        "process_instances": process_instances.iter().map(|i| json!({
            "instance_id": i.instance_id,
            "process_id": i.process_id,
            "process_version": i.process_version,
        })).collect::<Vec<_>>(),
        "edges": edges.iter().map(ModelEdge::to_json).collect::<Vec<_>>(),
    });
    let projection_signature = format!(
        "sha256:{}",
        sha256_hex(serde_json::to_string(&sig_seed).unwrap().as_bytes())
    );
    let primary_process_id = first_non_empty(&[proj_raw.get("process_id")])
        .map(ToString::to_string)
        .or_else(|| ref_rp_id.clone())
        .unwrap_or_else(|| {
            if mode == "all-subproducts" {
                identity.id.clone()
            } else {
                format!("{}-resulting-process", identity.id)
            }
        });
    let primary_process_version = first_non_empty(&[proj_raw.get("process_version")])
        .map(ToString::to_string)
        .or_else(|| ref_rp_ver.clone())
        .unwrap_or_else(|| identity.version.clone());

    let semantic_context_raw = request.get("semantic_context");
    let supplied_flows = supplied_flow_documents(semantic_context_raw);
    let mut transformation_evidence = Map::new();

    let (mut products, solved_extra) = if mode == "all-subproducts" {
        let solved = build_solved_result_group(
            root,
            &identity,
            &source_model_name_info,
            ref_proc_inst.as_deref(),
            &primary_process_id,
            &primary_process_version,
            &process_instances,
            &edges,
            &records,
            &projection_signature,
            &metadata_overrides,
            target_amount,
            existing,
        )?;
        (
            solved.products,
            Some((solved.model, solved.reference_quantity)),
        )
    } else {
        let (primary_payload, ev) = build_primary_resulting_process_payload(
            root,
            &identity,
            &source_model_name_info,
            &primary_process_id,
            &primary_process_version,
            &projection_signature,
            &process_instances,
            &edges,
            &records,
            ref_proc_inst.as_deref(),
            &metadata_overrides,
            attach_uri.as_deref(),
            &supplied_flows,
            ctx,
        )?;
        transformation_evidence = ev;
        (
            vec![ResultProduct {
                role: "primary",
                id: primary_process_id.clone(),
                version: primary_process_version.clone(),
                final_id: None,
                json_ordered: primary_payload,
            }],
            None,
        )
    };

    let read_remote_flows =
        process_sources_req.get("allow_remote_lookup") == Some(&Value::Bool(true));
    let flow_name_docs: Vec<Value> = if read_remote_flows {
        let mut unresolved = Vec::new();
        for product in &products {
            let probe = run_document_analysis(
                &json!({
                    "operation": "process_flow_references",
                    "document": product.json_ordered,
                    "flowDocuments": [],
                }),
                ctx.cwd,
                ctx.env,
                ctx.tidas_runner,
                None,
            )?;
            if let Some(cov) = probe["result"]["coverage"].as_array() {
                for entry in cov {
                    if entry.get("status").and_then(Value::as_str) == Some("unresolved")
                        && let (Some(u), Some(v)) = (
                            entry.get("uuid").and_then(Value::as_str),
                            entry.get("version").and_then(Value::as_str),
                        )
                    {
                        let p = entry
                            .get("path")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        unresolved.push((u.to_string(), v.to_string(), p));
                    }
                }
            }
        }
        let (remote_ev, failures) = read_exact_flow_name_evidence_remote(
            &unresolved,
            ctx.cwd,
            ctx.env,
            ctx.offline,
            ctx.http_transport,
            2,
            200,
        )?;
        if !failures.is_empty() {
            let first = &failures[0];
            return Err(AppError::cli(
                "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED",
                format!(
                    "Could not read the selected Flow {}@{} for exchange name verification.",
                    first.uuid, first.version
                ),
                1,
            ));
        }
        let mut readable = BTreeSet::new();
        let mut bound = Vec::new();
        for ev in remote_ev {
            if ev.document.is_object() {
                readable.insert((ev.uuid, ev.version));
                bound.push(ev.document);
            }
        }
        for doc in &supplied_flows {
            let (di, dv) = dataset_identity(
                doc.as_object().unwrap(),
                doc.as_object().unwrap(),
                Some("flow"),
            );
            if let (Some(u), Some(v)) = (di, dv)
                && readable.contains(&(u, v))
            {
                bound.push(doc.clone());
            }
        }
        bound
    } else {
        supplied_flows.clone()
    };

    let mut validations = Vec::with_capacity(products.len());
    for product in &mut products {
        populate_generated_process_flow_names_for_result(
            &mut product.json_ordered,
            &flow_name_docs,
            ctx.cwd,
            ctx.env,
            ctx.tidas_runner,
        )?;
        let val = validate_process_payload_for_result(
            product.json_ordered.as_object().unwrap(),
            semantic_context_raw,
            &flow_name_docs,
            ctx.cwd,
            ctx.env,
            ctx.tidas_runner,
        )?;
        validations.push(json!({
            "id": product.id,
            "version": product.version,
            "validation": val,
        }));
    }
    if solved_extra.is_none() {
        transformation_evidence.insert(
            "candidate_sha256".to_string(),
            json!(sha256_json(&products[0].json_ordered)),
        );
    }

    let publish_ready = validations.iter().all(|v| {
        v["validation"]["ok"].as_bool() == Some(true)
            && v["validation"]["flow_reference_names"]["status"].as_str() == Some("passed")
    });
    let draft_ready = solved_extra.as_ref().map(|_| {
        validations.iter().all(|v| {
            let val = &v["validation"];
            let layers = &val["validation_layers"];
            let allowed_auth = layers["authoring_evidence"]["issues"]
                .as_array()
                .is_some_and(|arr| {
                    arr.iter().all(|iss| {
                        matches!(
                            iss.get("code").and_then(Value::as_str),
                            Some(
                                "annual_supply_or_production_volume_not_annualized"
                                    | "annual_volume_basis_unsupported"
                                    | "annual_volume_basis_missing"
                            )
                        )
                    })
                });
            layers["schema"]["status"].as_str() == Some("passed")
                && layers["content"]["status"].as_str() == Some("passed")
                && allowed_auth
                && val["flow_reference_names"]["status"].as_str() == Some("passed")
                && val["allocation_semantics"]["status"].as_str() == Some("passed")
        })
    });
    let qual_status = if publish_ready {
        "qualified"
    } else if validations.iter().all(|v| {
        let val = &v["validation"];
        (val["ok"].as_bool() == Some(true)
            && val["flow_reference_names"]["status"].as_str() != Some("failed"))
            || val["allocation_semantics"]["status"].as_str() == Some("unresolved")
    }) {
        "unresolved"
    } else {
        "failed"
    };
    let mut qualification = Map::new();
    qualification.insert("status".to_string(), json!(qual_status));
    qualification.insert("publish_ready".to_string(), json!(publish_ready));
    if let Some(dr) = draft_ready {
        qualification.insert("draft_ready".to_string(), json!(dr));
    }

    let source_model_summary = json!({
        "id": identity.id,
        "version": identity.version,
        "name": identity.name,
        "json_ordered_path": Value::Null,
        "reference_to_resulting_process_id": ref_rp_id,
        "reference_to_resulting_process_version": ref_rp_ver,
        "reference_process_instance_id": ref_proc_inst,
        "resolved_process_summary": resolution_summary,
    });
    let notes = json!([
        "This command materializes a deterministic resulting processDataSet by aggregating included process exchanges and cancelling internal linked flows.",
        "Remote writes remain gated behind an explicit publish layer.",
    ]);

    let mut report = Map::new();
    report.insert(
        "generated_at".to_string(),
        json!(format_utc_iso8601(SystemTime::now())),
    );
    report.insert(
        "validation".to_string(),
        validations[0]["validation"].clone(),
    );
    if solved_extra.is_some() {
        report.insert("member_validation".to_string(), Value::Array(validations));
        report.insert("calculation_kernel".to_string(), json!(KERNEL_COMMIT));
        report.insert("expected_member_count".to_string(), json!(products.len()));
        report.insert("emitted_member_count".to_string(), json!(products.len()));
        report.insert("missing_members".to_string(), json!([]));
    }
    report.insert(
        "qualification".to_string(),
        Value::Object(qualification.clone()),
    );
    report.insert(
        "allocation_transformation".to_string(),
        Value::Object(transformation_evidence.clone()),
    );
    report.insert("status".to_string(), json!("prepared_local_bundle"));
    report.insert("source_model".to_string(), source_model_summary.clone());
    report.insert("projection_mode".to_string(), json!(mode));
    report.insert("node_count".to_string(), json!(process_instances.len()));
    report.insert("edge_count".to_string(), json!(edges.len()));
    report.insert(
        "reference_process_instance_id".to_string(),
        json!(ref_proc_inst),
    );
    report.insert(
        "process_instance_preview".to_string(),
        Value::Array(
            process_instances
                .iter()
                .take(10)
                .map(|i| {
                    json!({
                        "instance_id": i.instance_id,
                        "process_id": i.process_id,
                        "label": i.label,
                    })
                })
                .collect(),
        ),
    );
    report.insert(
        "edge_preview".to_string(),
        Value::Array(edges.iter().take(10).map(ModelEdge::to_json).collect()),
    );
    report.insert(
        "projection_signature".to_string(),
        json!(projection_signature),
    );
    report.insert("attach_graph_snapshot_uri".to_string(), json!(attach_uri));
    report.insert("resolved_process_summary".to_string(), resolution_summary);
    report.insert("projected_process_count".to_string(), json!(products.len()));
    report.insert("notes".to_string(), notes);
    let report_val = Value::Object(report);

    let mut bundle = Map::new();
    bundle.insert("source_model".to_string(), source_model_summary);
    if let Some((solved_model, ref_qty)) = solved_extra {
        let mut mc = selected_model.as_object().cloned().unwrap_or_default();
        mc.insert("lifeCycleModelDataSet".to_string(), solved_model);
        bundle.insert("model_candidate".to_string(), Value::Object(mc));
        bundle.insert("editor_model".to_string(), selected_model);
        bundle.insert("reference_quantity".to_string(), ref_qty);
    }
    let projected_processes: Vec<Value> = products
        .iter()
        .map(|p| {
            let mut m = Map::new();
            m.insert("role".to_string(), json!(p.role));
            m.insert("id".to_string(), json!(p.id));
            m.insert("version".to_string(), json!(p.version));
            m.insert("name".to_string(), json!(identity.name));
            m.insert("json_ordered".to_string(), p.json_ordered.clone());
            m.insert(
                "metadata".to_string(),
                p.json_ordered["projectionMetadata"].clone(),
            );
            if let Some(ref fid) = p.final_id {
                m.insert("finalId".to_string(), fid.clone());
            }
            if let Some(sc) = semantic_context_raw {
                m.insert("semantic_context".to_string(), sc.clone());
            }
            m.insert(
                "allocation_transformation".to_string(),
                Value::Object(transformation_evidence.clone()),
            );
            Value::Object(m)
        })
        .collect();
    let relations: Vec<Value> = products
        .iter()
        .map(|p| {
            json!({
                "lifecyclemodel_id": identity.id,
                "lifecyclemodel_version": identity.version,
                "resulting_process_id": p.id,
                "resulting_process_version": p.version,
                "projection_role": p.role,
                "projection_signature": projection_signature,
                "is_primary": p.role == "primary",
            })
        })
        .collect();
    bundle.insert(
        "projected_processes".to_string(),
        Value::Array(projected_processes),
    );
    bundle.insert("relations".to_string(), Value::Array(relations));
    bundle.insert("report".to_string(), report_val.clone());
    bundle.insert(
        "projection".to_string(),
        json!({
            "mode": mode,
            "metadata_overrides": Value::Object(metadata_overrides),
            "attach_graph_snapshot_uri": attach_uri,
        }),
    );

    let input_bindings: Vec<Value> = staged
        .iter()
        .map(|b| {
            json!({
                "id": b.id,
                "version": b.version,
                "digest": b.digest,
                "source": b.source,
            })
        })
        .collect();

    Ok(json!({
        "status": "prepared_local_bundle",
        "qualification": Value::Object(qualification),
        "sourceContext": source_context,
        "projectedProcessCount": products.len(),
        "inputBindings": input_bindings,
        "projection": sanitize_staged_paths(report_val, &staged),
        "bundle": sanitize_staged_paths(Value::Object(bundle), &staged),
    }))
}

pub fn apply_dataset_model_build_resulting_process_action(
    request: &Map<String, Value>,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let data = run_build_resulting_process_inner(request, input_path, None, ctx)?;
    if data["qualification"]["status"].as_str() != Some("qualified") {
        local.status = "partial".to_string();
    }
    local.data = data.clone();
    local.summary =
        "model build-resulting-process completed; remote dataset content was not saved."
            .to_string();
    local.outcome = "content_processed".to_string();
    Ok(data)
}

// =========================================================================
// 4. Guarded Model Result Group (`dataset model result-group`)
// =========================================================================

fn mrg_invalid(message: impl Into<String>) -> AppError {
    AppError::input("MODEL_RESULT_GROUP_INVALID", message)
}

fn read_objects<'a>(
    value: Option<&'a Value>,
    field: &str,
) -> Result<Vec<&'a Map<String, Value>>, AppError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Err(mrg_invalid(format!(
            "{field} is not a complete record set."
        )));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(mrg_invalid(format!(
                "{field} is not a complete record set."
            )));
        };
        out.push(obj);
    }
    Ok(out)
}

fn member_key(row: &Map<String, Value>) -> String {
    format!(
        "{}@{}",
        js_value_string(row.get("id")),
        js_value_string(row.get("version"))
    )
}

fn sorted_members(members: &[Value]) -> Vec<Value> {
    let mut copy = members.to_vec();
    copy.sort_by(|a, b| {
        let ka = a.as_object().map(member_key).unwrap_or_default();
        let kb = b.as_object().map(member_key).unwrap_or_default();
        ka.cmp(&kb)
    });
    copy
}

fn canonical_result_references(
    model: &Map<String, Value>,
) -> Result<Vec<&Map<String, Value>>, AppError> {
    let mut cur: &Map<String, Value> = model;
    for field in [
        "json_ordered",
        "lifeCycleModelDataSet",
        "lifeCycleModelInformation",
        "dataSetInformation",
    ] {
        let Some(next) = cur.get(field).and_then(Value::as_object) else {
            return Ok(Vec::new());
        };
        cur = next;
    }
    let Some(raw) = cur
        .get("referenceToResultingProcess")
        .filter(|v| !v.is_null())
    else {
        return Ok(Vec::new());
    };
    let list: Vec<&Value> = match raw {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let Some(obj) = item.as_object() else {
            return Err(mrg_invalid(
                "Canonical Model result references is not a complete record set.",
            ));
        };
        out.push(obj);
    }
    Ok(out)
}

fn verify_member_declarations(
    model: &Map<String, Value>,
    members: &[Value],
) -> Result<(), AppError> {
    let references = canonical_result_references(model)?;
    let graph = model.get("json_tg").and_then(Value::as_object);
    let mut declared: Vec<Value> = match graph.and_then(|g| g.get("submodels")) {
        None => Vec::new(),
        Some(v) => read_objects(Some(v), "Model submodels")?
            .into_iter()
            .map(|o| Value::Object(o.clone()))
            .collect(),
    };
    let mut referenced_keys = BTreeSet::new();
    let roles_by_key: BTreeMap<String, Option<&str>> = members
        .iter()
        .filter_map(Value::as_object)
        .map(|m| (member_key(m), m.get("type").and_then(Value::as_str)))
        .collect();

    for (idx, r) in references.iter().enumerate() {
        let (Some(id), Some(ver)) = (
            r.get("@refObjectId").and_then(Value::as_str),
            r.get("@version").and_then(Value::as_str),
        ) else {
            return Err(mrg_invalid(format!(
                "Canonical Model result reference at index {idx} needs a Process ID and version."
            )));
        };
        let rk = format!("{id}@{ver}");
        if !referenced_keys.insert(rk.clone()) {
            return Err(mrg_invalid(format!(
                "Canonical Model result reference at index {idx} duplicates an exact result."
            )));
        }
        let role = roles_by_key.get(&rk).copied().flatten();
        if !matches!(role, Some("primary" | "secondary")) {
            return Err(mrg_invalid(format!(
                "Canonical Model result reference at index {idx} does not identify a declared primary or secondary member."
            )));
        }
    }

    if declared.is_empty() && references.len() == 1 {
        declared.push(json!({
            "id": references[0]["@refObjectId"],
            "version": references[0]["@version"],
            "type": "primary",
        }));
    }

    let primaries: Vec<&Map<String, Value>> = members
        .iter()
        .filter_map(Value::as_object)
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("primary"))
        .collect();
    let valid_primary = members.is_empty()
        || (primaries.len() == 1 && referenced_keys.contains(&member_key(primaries[0])));
    if !valid_primary
        || !json_deep_equal(
            &Value::Array(sorted_members(members)),
            &Value::Array(sorted_members(&declared)),
        )
    {
        return Err(mrg_invalid(
            "The stored Model members or their roles disagree with the Model declarations.",
        ));
    }
    Ok(())
}

struct ObservedSnapshot {
    revision: String,
    model: Map<String, Value>,
    members: Vec<Value>,
    processes: Vec<Value>,
}

impl ObservedSnapshot {
    fn to_json(&self) -> Value {
        json!({
            "revision": self.revision,
            "model": Value::Object(self.model.clone()),
            "members": Value::Array(self.members.clone()),
            "processes": Value::Array(self.processes.clone()),
        })
    }
}

fn snapshot_of(
    reply: &Map<String, Value>,
    model_id: &str,
    version: &str,
) -> Result<Option<ObservedSnapshot>, AppError> {
    if reply.get("status").and_then(Value::as_str) != Some("observed") {
        return Err(mrg_invalid(
            "The service did not return an observed snapshot.",
        ));
    }
    if reply.get("snapshot") == Some(&Value::Null) {
        return Ok(None);
    }
    let observed = require_json_object(reply.get("snapshot"), "snapshot")?;
    let model = require_json_object(observed.get("model"), "snapshot Model")?;
    let revision = require_json_text(observed.get("revision"), "revision")?;
    if !re_digest().is_match(revision)
        || model.get("id").and_then(Value::as_str) != Some(model_id)
        || model.get("version").and_then(Value::as_str) != Some(version)
    {
        return Err(mrg_invalid("The snapshot identity or revision is invalid."));
    }
    let members_objs = read_objects(observed.get("members"), "members")?;
    let processes_objs = read_objects(observed.get("processes"), "processes")?;
    let proc_by_key: BTreeMap<String, &Map<String, Value>> =
        processes_objs.iter().map(|p| (member_key(p), *p)).collect();
    let member_keys: BTreeSet<String> = members_objs.iter().map(|m| member_key(m)).collect();
    if member_keys.len() != members_objs.len()
        || proc_by_key.len() != processes_objs.len()
        || members_objs.len() != processes_objs.len()
    {
        return Err(mrg_invalid(
            "The stored Model member set contains missing, extra, or duplicate identities.",
        ));
    }

    for m in &members_objs {
        let (Some(id), Some(ver), Some(role)) = (
            m.get("id").and_then(Value::as_str),
            m.get("version").and_then(Value::as_str),
            m.get("type").and_then(Value::as_str),
        ) else {
            return Err(mrg_invalid(
                "The stored Model members must have exact Process identities and recognized roles.",
            ));
        };
        if !re_member_uuid().is_match(id)
            || !re_version().is_match(ver)
            || !matches!(role, "primary" | "secondary" | "allocated")
        {
            return Err(mrg_invalid(
                "The stored Model members must have exact Process identities and recognized roles.",
            ));
        }
        let mk = member_key(m);
        let proc = proc_by_key.get(&mk).copied();
        let assoc_ok = proc.is_some_and(|p| {
            p.get("id").and_then(Value::as_str) == Some(id)
                && p.get("version").and_then(Value::as_str) == Some(ver)
                && p.get("model_id").and_then(Value::as_str) == Some(model_id)
                && p.get("model_version").and_then(Value::as_str) == Some(version)
        });
        if !assoc_ok {
            return Err(mrg_invalid(format!(
                "Model member {mk} lacks the expected persisted association to {model_id}@{version}."
            )));
        }
    }

    let members: Vec<Value> = members_objs
        .into_iter()
        .map(|o| Value::Object(o.clone()))
        .collect();
    let processes: Vec<Value> = processes_objs
        .into_iter()
        .map(|o| Value::Object(o.clone()))
        .collect();
    verify_member_declarations(model, &members)?;
    Ok(Some(ObservedSnapshot {
        revision: revision.to_string(),
        model: model.clone(),
        members,
        processes,
    }))
}

fn default_result_group_state_dir(env: &BTreeMap<String, String>) -> PathBuf {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local")
        .join("state")
        .join("tiangong-lca")
        .join("model-result-groups")
}

type ResultGroupCallResult =
    Result<Map<String, Value>, Box<(Option<Map<String, Value>>, AppError)>>;

fn post_result_group(
    functions_base_url: &str,
    publishable_key: &str,
    access_token: &str,
    body: &Value,
    http_transport: &dyn HttpTransport,
) -> ResultGroupCallResult {
    let mut headers = build_supabase_auth_headers(publishable_key, access_token);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    let body_text = serde_json::to_string(body).unwrap();
    let resp = http_request_text(
        http_transport,
        "POST",
        &format!("{functions_base_url}/save_lifecycle_model_bundle"),
        &headers,
        Some(&body_text),
        HttpRequestOptions {
            timeout_ms: 20_000,
            allow_redirects: false,
            max_bytes: None,
        },
    )
    .map_err(|e| Box::new((None, e)))?;

    let parsed: Option<Value> = serde_json::from_str(&resp.body).ok();
    if !(200..300).contains(&resp.status) {
        let payload_obj = parsed.and_then(|v| v.as_object().cloned());
        return Err(Box::new((
            payload_obj,
            AppError::cli(
                "HTTP_REQUEST_FAILED",
                format!("HTTP request failed with status {}.", resp.status),
                1,
            ),
        )));
    }
    let Some(obj) = parsed.and_then(|v| v.as_object().cloned()) else {
        return Err(Box::new((
            None,
            mrg_invalid(
                "The service did not acknowledge guarded Model result groups. Verify the server version.",
            ),
        )));
    };
    if obj.get("ok") != Some(&Value::Bool(true))
        || obj.get("protocol").and_then(Value::as_str) != Some(PROTOCOL_MODEL_BUNDLE)
    {
        return Err(Box::new((
            None,
            mrg_invalid(
                "The service did not acknowledge guarded Model result groups. Verify the server version.",
            ),
        )));
    }
    Ok(obj)
}

pub fn apply_dataset_model_result_group_action(
    request: &Map<String, Value>,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let data = run_model_result_group_inner(
        request,
        input_path,
        ctx,
        &default_result_group_state_dir(ctx.env),
    )?;
    let status_str = data
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("observed");
    match status_str {
        "unknown" => local.status = "unknown".to_string(),
        "committed_readback_unverified" | "draft_validation_failed" => {
            local.status = "partial".to_string()
        }
        _ => {}
    }
    local.outcome = status_str.to_string();
    local.summary = match status_str {
        "verified" => "Model and complete result group verified after saving.",
        "committed_readback_unverified" => {
            "The original save committed, but the current group does not match its receipt."
        }
        "unknown" => "The original save has not been confirmed.",
        "draft_validation_failed" => "Result group draft validation failed before any write.",
        _ => "Model result group observed without writing.",
    }
    .to_string();
    if let Some(rec_file) = data.get("recoveryFile").and_then(Value::as_str) {
        local.next_actions.push(NextAction {
            description: "Read the original operation receipt using the saved recovery input."
                .to_string(),
            command: format!(
                "tiangong-lca dataset model result-group --input {} --json",
                serde_json::to_string(rec_file).unwrap()
            ),
        });
    }
    local.data = data.clone();
    Ok(data)
}

fn run_model_result_group_inner(
    request: &Map<String, Value>,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
    state_dir: &Path,
) -> Result<Value, AppError> {
    let model_id = require_json_text(request.get("modelId"), "modelId")?;
    let version = require_json_text(request.get("version"), "version")?;
    let action = request.get("action").and_then(Value::as_str).unwrap_or("");
    if !re_uuid_v1_5().is_match(model_id) || !re_version().is_match(version) {
        return Err(mrg_invalid("Select an exact Model UUID and version."));
    }
    let allowed_fields: &[&str] = match action {
        "inspect" => &["action", "modelId", "version"],
        "save" => &[
            "action",
            "modelId",
            "version",
            "baseline",
            "generation",
            "expectedActor",
            "expectedEnvironment",
        ],
        "recover" => &[
            "action",
            "modelId",
            "version",
            "operationId",
            "expectedActor",
            "expectedEnvironment",
        ],
        _ => &[],
    };
    if allowed_fields.is_empty()
        || request
            .keys()
            .any(|k| !allowed_fields.contains(&k.as_str()))
    {
        return Err(mrg_invalid(
            "Select inspect, save, or recover and the corresponding documented inputs.",
        ));
    }

    assert_online(ctx.offline)?;
    let runtime = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
    let access_token = resolve_access_token(&runtime, ctx.http_transport, false)?;
    let environment = Url::parse(&runtime.functions_base_url)
        .unwrap()
        .origin()
        .ascii_serialization();
    let (actor_id, _actor_email) = fetch_current_user(
        &environment,
        &runtime.publishable_key,
        &access_token,
        20_000,
        ctx.http_transport,
    )?;

    if action != "inspect"
        && (request.get("expectedActor").and_then(Value::as_str) != Some(actor_id.as_str())
            || request.get("expectedEnvironment").and_then(Value::as_str)
                != Some(environment.as_str()))
    {
        return Err(mrg_invalid(
            "The signed-in actor or project differs from this original request.",
        ));
    }

    let call = |body_extra: Map<String, Value>| -> ResultGroupCallResult {
        let mut full = Map::new();
        full.insert("protocol".to_string(), json!(PROTOCOL_MODEL_BUNDLE));
        full.insert("modelId".to_string(), json!(model_id));
        full.insert("version".to_string(), json!(version));
        for (k, v) in body_extra {
            full.insert(k, v);
        }
        post_result_group(
            &runtime.functions_base_url,
            &runtime.publishable_key,
            &access_token,
            &Value::Object(full),
            ctx.http_transport,
        )
    };

    let inspect_now = || -> Result<Option<ObservedSnapshot>, AppError> {
        let mut body = Map::new();
        body.insert("action".to_string(), json!("inspect"));
        let reply = call(body).map_err(|e| e.1)?;
        snapshot_of(&reply, model_id, version)
    };

    if action == "inspect" {
        let snap = inspect_now()?;
        return Ok(json!({
            "status": "observed",
            "modelId": model_id,
            "version": version,
            "expectedActor": actor_id,
            "expectedEnvironment": environment,
            "snapshot": snap.map(|s| s.to_json()),
        }));
    }

    let outcome =
        |reply: &Map<String, Value>, operation_id: &str, recovery_file: Option<&str>| -> Value {
            let rev = reply.get("revision").and_then(Value::as_str);
            if reply.get("status").and_then(Value::as_str) != Some("committed")
                || reply.get("operationId").and_then(Value::as_str) != Some(operation_id)
                || reply.get("modelId").and_then(Value::as_str) != Some(model_id)
                || reply.get("version").and_then(Value::as_str) != Some(version)
                || rev.is_none_or(|r| !re_digest().is_match(r))
            {
                let mut m = Map::new();
                m.insert("status".to_string(), json!("unknown"));
                m.insert("modelId".to_string(), json!(model_id));
                m.insert("version".to_string(), json!(version));
                m.insert("operationId".to_string(), json!(operation_id));
                if let Some(rf) = recovery_file {
                    m.insert("recoveryFile".to_string(), json!(rf));
                }
                return Value::Object(m);
            }
            let receipt = json!({
                "operationId": operation_id,
                "revision": rev.unwrap(),
                "savedAt": reply.get("savedAt").cloned().unwrap_or(Value::Null),
                "members": reply.get("members").cloned().unwrap_or(Value::Null),
            });
            if let Ok(Some(current)) = inspect_now()
                && let Ok(receipt_members) = read_objects(reply.get("members"), "receipt members")
            {
                let rm_vals: Vec<Value> = receipt_members
                    .into_iter()
                    .map(|o| Value::Object(o.clone()))
                    .collect();
                if current.revision == rev.unwrap()
                    && json_deep_equal(
                        &Value::Array(sorted_members(&current.members)),
                        &Value::Array(sorted_members(&rm_vals)),
                    )
                {
                    return json!({
                        "status": "verified",
                        "modelId": model_id,
                        "version": version,
                        "receipt": receipt,
                        "snapshot": current.to_json(),
                    });
                }
            }
            let mut m = Map::new();
            m.insert("status".to_string(), json!("committed_readback_unverified"));
            m.insert("modelId".to_string(), json!(model_id));
            m.insert("version".to_string(), json!(version));
            m.insert("receipt".to_string(), receipt);
            if let Some(rf) = recovery_file {
                m.insert("recoveryFile".to_string(), json!(rf));
            }
            Value::Object(m)
        };

    if action == "recover" {
        let operation_id = require_json_text(request.get("operationId"), "operationId")?;
        if !re_uuid_v1_5().is_match(operation_id) {
            return Err(mrg_invalid("Use the original operation UUID."));
        }
        let mut body = Map::new();
        body.insert("action".to_string(), json!("recover"));
        body.insert("operationId".to_string(), json!(operation_id));
        let reply = call(body).map_err(|e| e.1)?;
        return Ok(outcome(&reply, operation_id, None));
    }

    // action == "save"
    let baseline_path = match request.get("baseline") {
        Some(Value::Null) => None,
        other => Some(resolve_request_file(other, input_path, ctx.cwd)?),
    };
    let base: Option<Value> = match baseline_path {
        Some(ref p) => {
            let mut empty: &[u8] = &[];
            Some(read_command_input_from(
                ctx.cwd,
                &p.to_string_lossy(),
                &mut empty,
            )?)
        }
        None => None,
    };
    let current = inspect_now()?;
    if let Some(ref base_val) = base {
        let base_ok = base_val.get("modelId").and_then(Value::as_str) == Some(model_id)
            && base_val.get("version").and_then(Value::as_str) == Some(version)
            && base_val.get("expectedActor").and_then(Value::as_str) == Some(actor_id.as_str())
            && base_val.get("expectedEnvironment").and_then(Value::as_str)
                == Some(environment.as_str())
            && base_val
                .get("snapshot")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_str)
                .is_some_and(|r| current.as_ref().is_some_and(|c| c.revision == r))
            && current
                .as_ref()
                .is_some_and(|c| c.model.get("state_code").and_then(Value::as_i64) == Some(0));
        if !base_ok {
            return Err(AppError::input_cat(
                "MODEL_BUNDLE_CONFLICT",
                "The Model, graph, or result group changed after inspection.",
                CommandErrorCategory::Conflict,
            ));
        }
    } else if current.is_some() {
        return Err(AppError::input_cat(
            "MODEL_BUNDLE_CONFLICT",
            "This exact Model already exists. Inspect it before updating.",
            CommandErrorCategory::Conflict,
        ));
    }

    let mut generation = require_json_object(request.get("generation"), "generation")?.clone();
    let mut proj = generation
        .get("projection")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    proj.insert("mode".to_string(), json!("all-subproducts"));
    generation.insert("projection".to_string(), Value::Object(proj));

    let existing_ref = current.as_ref().map(|c| ExistingGroup {
        members: &c.members,
        processes: &c.processes,
    });
    let artifacts =
        run_build_resulting_process_inner(&generation, input_path, existing_ref.as_ref(), ctx)?;
    let qualification = artifacts["qualification"].as_object().unwrap();
    if qualification.get("draft_ready") != Some(&Value::Bool(true)) {
        return Ok(json!({
            "status": "draft_validation_failed",
            "modelId": model_id,
            "version": version,
            "qualification": Value::Object(qualification.clone()),
            "validation": artifacts["projection"]["member_validation"],
        }));
    }

    let bundle = artifacts["bundle"].as_object().unwrap();
    let src_model = bundle["source_model"].as_object().unwrap();
    if src_model.get("id").and_then(Value::as_str) != Some(model_id)
        || src_model.get("version").and_then(Value::as_str) != Some(version)
    {
        return Err(mrg_invalid(
            "Generated Model identity does not match the requested target.",
        ));
    }
    let generated: Vec<&Map<String, Value>> = bundle["projected_processes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_object().unwrap())
        .collect();
    let members: Vec<Value> = generated
        .iter()
        .map(|g| {
            json!({
                "id": g.get("id").cloned().unwrap_or(Value::Null),
                "version": g.get("version").cloned().unwrap_or(Value::Null),
                "type": g.get("role").cloned().unwrap_or(Value::Null),
                "finalId": g.get("finalId").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let saved_keys: BTreeSet<String> = current
        .as_ref()
        .map(|c| {
            c.members
                .iter()
                .filter_map(Value::as_object)
                .map(member_key)
                .collect()
        })
        .unwrap_or_default();
    let next_keys: BTreeSet<String> = members
        .iter()
        .filter_map(Value::as_object)
        .map(member_key)
        .collect();

    let mut mutations: Vec<Value> = generated
        .iter()
        .map(|m| {
            let mk = member_key(m);
            let pds = m
                .get("json_ordered")
                .and_then(|j| j.get("processDataSet"))
                .cloned()
                .unwrap_or(Value::Null);
            json!({
                "op": if saved_keys.contains(&mk) { "update" } else { "create" },
                "id": m["id"],
                "version": m["version"],
                "modelId": model_id,
                "jsonOrdered": { "processDataSet": pds },
                "ruleVerification": false,
            })
        })
        .collect();
    if let Some(ref c) = current {
        for m in c.members.iter().filter_map(Value::as_object) {
            if !next_keys.contains(&member_key(m)) {
                mutations.push(json!({
                    "op": "delete",
                    "id": m["id"],
                    "version": m["version"],
                }));
            }
        }
    }

    let mut graph = current
        .as_ref()
        .and_then(|c| c.model.get("json_tg"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let candidate = bundle.get("model_candidate").unwrap();
    let editor_model = bundle.get("editor_model").unwrap();
    let mut source_xflow = derive_lifecyclemodel_json_tg(editor_model)["xflow"].clone();
    let stored_nodes: Vec<&Map<String, Value>> = graph
        .get("xflow")
        .and_then(|x| x.get("nodes"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let qty = bundle["reference_quantity"].as_object().unwrap();
    let qty_inst = qty.get("instanceId");
    let orig_amt = js_number(qty.get("originalAmount"));
    let targ_amt = js_number(qty.get("targetAmount"));
    let mut node_ids: BTreeMap<String, Value> = BTreeMap::new();

    for node in source_xflow["nodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter_map(Value::as_object_mut)
    {
        let index = node.get("id").cloned().unwrap_or(Value::Null);
        let index_str = scalar_string(Some(&index));
        if let Some(prev) = stored_nodes.iter().find(|v| {
            v.get("id") == Some(&index)
                || v.get("data").and_then(|d| d.get("index")) == Some(&index)
        }) {
            let prev_id = prev.get("id").cloned().unwrap_or(Value::Null);
            node.insert("id".to_string(), prev_id.clone());
            node_ids.insert(index_str, prev_id);
            for field in ["x", "y", "width", "height", "angle", "position", "size"] {
                if let Some(fv) = prev.get(field) {
                    node.insert(field.to_string(), fv.clone());
                }
            }
        }
        let is_ref = qty_inst == Some(&index);
        let mut data_obj = node
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        data_obj.insert("index".to_string(), index);
        data_obj.insert(
            "quantitativeReference".to_string(),
            json!(if is_ref { "1" } else { "0" }),
        );
        if is_ref {
            data_obj.insert("originalAmount".to_string(), json_f64(orig_amt));
            data_obj.insert("targetAmount".to_string(), json_f64(targ_amt));
            data_obj.insert("scalingFactor".to_string(), json_f64(targ_amt / orig_amt));
        }
        node.insert("data".to_string(), Value::Object(data_obj));
    }
    for edge in source_xflow["edges"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter_map(Value::as_object_mut)
    {
        let mut updates: Vec<(&'static str, Value)> = Vec::new();
        for (ep, field) in [("source", "sourceNodeID"), ("target", "targetNodeID")] {
            let link = edge[ep].as_object_mut().unwrap();
            let cur_cell = link.get("cell").cloned().unwrap_or(Value::Null);
            let mapped = node_ids
                .get(&scalar_string(Some(&cur_cell)))
                .cloned()
                .unwrap_or(cur_cell);
            link.insert("cell".to_string(), mapped.clone());
            updates.push((field, mapped));
        }
        let conn_node = edge["data"]["node"].as_object_mut().unwrap();
        for (field, val) in updates {
            conn_node.insert(field.to_string(), val);
        }
    }

    graph.insert("xflow".to_string(), source_xflow);
    graph.insert("submodels".to_string(), Value::Array(members));
    let plan = build_lifecyclemodel_result_group_plan(
        model_id,
        version,
        if current.is_some() {
            "update"
        } else {
            "create"
        },
        candidate,
        &graph,
        mutations,
        false,
    )
    .unwrap();

    let operation_id = random_uuid_v4();
    let recovery_path = state_dir.join(format!("{operation_id}.json"));
    let recovery_str = recovery_path.to_string_lossy().to_string();
    write_command_output(
        ctx.cwd,
        &recovery_str,
        &json!({
            "action": "recover",
            "modelId": model_id,
            "version": version,
            "expectedActor": actor_id,
            "expectedEnvironment": environment,
            "operationId": operation_id,
        }),
        false,
    )?;

    let mut save_body = Map::new();
    save_body.insert("action".to_string(), json!("save"));
    save_body.insert("operationId".to_string(), json!(operation_id));
    save_body.insert("plan".to_string(), plan);
    save_body.insert(
        "expectedRevision".to_string(),
        match current {
            Some(ref c) => json!(c.revision),
            None => Value::Null,
        },
    );

    let reply = match call(save_body) {
        Ok(r) => r,
        Err(boxed) => {
            let (payload_opt, _) = *boxed;
            if let Some(code) = payload_opt
                .as_ref()
                .and_then(|p| p.get("code"))
                .and_then(Value::as_str)
                && matches!(
                    code,
                    "MODEL_BUNDLE_CONFLICT"
                        | "MODEL_MEMBERSHIP_INVALID"
                        | "MODEL_OPERATION_CONFLICT"
                        | "MODEL_MEMBERSHIP_BUSY"
                        | "VERSION_CONFLICT"
                        | "PROCESS_NOT_FOUND"
                        | "MODEL_NOT_FOUND"
                        | "FORBIDDEN"
                        | "AUTH_REQUIRED"
                        | "INVALID_PAYLOAD"
                )
            {
                return Err(AppError::input_cat(
                    code,
                    "The service rejected the Model group save; inspect the current Model.",
                    CommandErrorCategory::Conflict,
                ));
            }
            let mut rec_body = Map::new();
            rec_body.insert("action".to_string(), json!("recover"));
            rec_body.insert("operationId".to_string(), json!(operation_id));
            call(rec_body).unwrap_or_default()
        }
    };

    let mut out = outcome(&reply, &operation_id, Some(&recovery_str));
    out.as_object_mut().unwrap().insert(
        "qualification".to_string(),
        Value::Object(qualification.clone()),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset_local::{DatasetCommandContext, run_dataset_command};
    use crate::model_calc::SystemModelEngineRunner;
    use crate::supabase_http::{HttpRequestOptions, HttpTransport, RawHttpResponse};
    use crate::tidas_exec::{
        DOCUMENT_ANALYSIS_PROTOCOL, INVOCATION_CONTEXT_SCHEMA, OPERATION_REPORT_SCHEMA,
        TidasProcessOutput, TidasRunner,
    };
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(prefix: &str) -> PathBuf {
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiangong_mr_test_{prefix}_{}_{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct QueueHttp {
        responses: RefCell<VecDeque<Result<RawHttpResponse, AppError>>>,
        auth_user: Option<Value>,
    }

    impl QueueHttp {
        fn new(items: Vec<Result<RawHttpResponse, AppError>>) -> Self {
            Self {
                responses: RefCell::new(items.into()),
                auth_user: None,
            }
        }

        fn with_auth(user: Value, items: Vec<Result<RawHttpResponse, AppError>>) -> Self {
            Self {
                responses: RefCell::new(items.into()),
                auth_user: Some(user),
            }
        }
    }

    impl HttpTransport for QueueHttp {
        fn request_raw(
            &self,
            _method: &str,
            url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            if url.ends_with("/auth/v1/user")
                && let Some(ref u) = self.auth_user
            {
                return http_json(200, u.clone());
            }
            self.responses
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err(AppError::cli("MOCK_EMPTY", "no response", 1)))
        }
    }

    fn http_json(status: u16, body: Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: body.to_string().into_bytes(),
        })
    }

    struct MockTidas {
        schema_ok: bool,
        sem_status_pass: bool,
        sem_complete: bool,
        sem_interps: Value,
        sem_ref: Value,
        flow_cov: Value,
        flow_complete: bool,
    }

    impl Default for MockTidas {
        fn default() -> Self {
            Self {
                schema_ok: true,
                sem_status_pass: true,
                sem_complete: true,
                sem_interps: json!([]),
                sem_ref: json!({ "type": "Reference flow(s)", "ids": ["1"], "calculationApplicability": "single-reference" }),
                flow_cov: json!([]),
                flow_complete: true,
            }
        }
    }

    impl TidasRunner for MockTidas {
        fn run(
            &self,
            _executable: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            self.run_with_stdin(_executable, _args, _cwd, _env, &[])
        }

        fn run_with_stdin(
            &self,
            _executable: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            stdin_bytes: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            let req: Value = serde_json::from_slice(stdin_bytes).unwrap_or_else(|_| json!({}));
            let op = req.get("operation").and_then(Value::as_str).unwrap_or("");
            let analysis = match op {
                "process_semantics" => json!({
                    "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                    "operation": "process_semantics",
                    "result": {
                        "profile": "tidas.process-allocation-reference.v1",
                        "tolerance": 0.0010000001,
                        "complete": self.sem_complete,
                        "valid": self.sem_status_pass,
                        "validationIssues": if self.sem_status_pass { json!([]) } else { json!([{"path": ["exchanges"], "code": "alloc_err", "message": "bad"}]) },
                        "reference": self.sem_ref,
                        "interpretations": self.sem_interps,
                        "coverage": [],
                    }
                }),
                "process_flow_references" => json!({
                    "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                    "operation": "process_flow_references",
                    "result": {
                        "profile": "tidas.process-flow-reference-name.v1",
                        "complete": self.flow_complete,
                        "coverage": self.flow_cov,
                        "validationIssues": if self.flow_complete { json!([]) } else { json!([{"path": ["exchanges"], "code": "flow_mismatch", "message": "mismatch"}]) },
                    }
                }),
                "validate_schema" => {
                    let items = req["items"].as_array().map_or(&[][..], Vec::as_slice);
                    let results: Vec<Value> = items
                        .iter()
                        .map(|_| {
                            json!({
                                "ok": self.schema_ok,
                                "issues": if self.schema_ok { json!([]) } else { json!([{"path": [], "code": "custom", "message": "schema bad"}]) },
                            })
                        })
                        .collect();
                    json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "validate_schema",
                        "results": results,
                    })
                }
                "validate_document_bundle" => {
                    let items = req["items"].as_array().map_or(&[][..], Vec::as_slice);
                    let results: Vec<Value> = items
                        .iter()
                        .map(|_| {
                            json!({
                                "schema": {
                                    "ok": self.schema_ok,
                                    "issues": if self.schema_ok { json!([]) } else { json!([{"path": ["processDataSet"], "code": "custom", "message": "schema bad"}]) },
                                },
                                "processSemantics": {
                                    "profile": "tidas.process-allocation-reference.v1",
                                    "tolerance": 0.0010000001,
                                    "complete": self.sem_complete,
                                    "valid": self.sem_status_pass,
                                    "validationIssues": if self.sem_status_pass { json!([]) } else { json!([{"path": ["exchanges"], "code": "alloc_err", "message": "bad"}]) },
                                    "reference": self.sem_ref,
                                    "interpretations": self.sem_interps,
                                    "coverage": [],
                                },
                            })
                        })
                        .collect();
                    json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "validate_document_bundle",
                        "results": results,
                    })
                }
                _ => json!({
                    "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                    "operation": op,
                    "result": {},
                }),
            };
            let report = json!({
                "schema_version": OPERATION_REPORT_SCHEMA,
                "command": "validate",
                "status": "succeeded",
                "exit_class": "success",
                "completeness": "complete",
                "invocation": {
                    "schema_version": INVOCATION_CONTEXT_SCHEMA,
                    "input_policy": "explicit-path-or-dash",
                    "report_destination": "stdout",
                    "diagnostic_destination": "stderr",
                },
                "summary": { "analysis": analysis },
                "diagnostics": [],
                "artifacts": [],
                "next_actions": [],
            });
            Ok(TidasProcessOutput {
                status: Some(0),
                signal: None,
                stdout: report.to_string(),
                stderr: String::new(),
            })
        }
    }

    fn test_env(home: &Path) -> BTreeMap<String, String> {
        let tidas_stub = home.join("mock-tidas");
        let _ = fs::write(&tidas_stub, "#!/bin/sh\n");
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().to_string());
        env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "https://example.supabase.co".to_string(),
        );
        env.insert(
            "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
            "sb_publishable_test".to_string(),
        );
        env.insert(
            "TIANGONG_LCA_AUTH_MODE".to_string(),
            "access-token".to_string(),
        );
        env.insert(
            "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
            "tok-test".to_string(),
        );
        env.insert(
            "TIDAS_BIN".to_string(),
            tidas_stub.to_string_lossy().to_string(),
        );
        env
    }

    fn valid_process_doc(uuid: &str, ver: &str, exchanges: Vec<Value>, ref_id: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("test/fixtures/tidas-sdk/test-data/process-annual-volume.json");
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let ds = doc["processDataSet"].as_object_mut().unwrap();
        let di = ds["processInformation"]["dataSetInformation"]
            .as_object_mut()
            .unwrap();
        di.insert("common:UUID".to_string(), json!(uuid));
        di.insert(
            "common:generalComment".to_string(),
            json!([{ "@xml:lang": "en", "#text": "Clean real comment" }]),
        );
        ds["processInformation"]["quantitativeReference"]["referenceToReferenceFlow"] =
            json!(ref_id);
        ds["administrativeInformation"]["publicationAndOwnership"]["common:dataSetVersion"] =
            json!(ver);
        ds["administrativeInformation"]["publicationAndOwnership"]["common:permanentDataSetURI"] =
            json!(format!(
                "https://lcdn.tiangong.earth/datasetdetail/process.xhtml?uuid={uuid}&version={ver}"
            ));
        ds["exchanges"]["exchange"] = Value::Array(exchanges);
        doc
    }

    fn ex_item(id: &str, dir: &str, flow_id: &str, ver: &str, amt: &str, qref: bool) -> Value {
        json!({
            "@dataSetInternalID": id,
            "exchangeDirection": dir,
            "meanAmount": amt,
            "resultingAmount": amt,
            "quantitativeReference": qref,
            "referenceToFlowDataSet": {
                "@type": "flow data set",
                "@refObjectId": flow_id,
                "@version": ver,
                "@uri": format!("../flows/{flow_id}.xml"),
                "common:shortDescription": [{ "@xml:lang": "en", "#text": "Flow desc" }],
            },
        })
    }

    fn valid_flow_doc(uuid: &str, ver: &str) -> Value {
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": uuid,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Flow" }] },
                    }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                },
            }
        })
    }

    #[test]
    fn sha1_decimal_helpers_and_matrix_kernel_cover_all_branches() {
        // SHA-1 RFC 3174 test vectors + UUIDv5 + UUIDv4
        let hex_of = |d: [u8; 20]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex_of(sha1_digest(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex_of(sha1_digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_of(sha1_digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(hex_decode_uuid_namespace("11-zz"), vec![0x11]);
        let sid = stable_id("11111111-1111-4111-8111-111111111110", &json!({"a": 1}));
        assert_eq!(sid.len(), 36);
        assert_eq!(random_uuid_v4().len(), 36);

        // decimal_parts & has_exchange_amount_conflict
        assert_eq!(decimal_parts(None), None);
        assert_eq!(decimal_parts(Some(&json!(true))), None);
        assert_eq!(decimal_parts(Some(&json!(""))), None);
        assert_eq!(decimal_parts(Some(&json!("."))), None);
        assert_eq!(
            decimal_parts(Some(&json!("0.00"))),
            Some(("0".to_string(), 0))
        );
        assert_eq!(
            decimal_parts(Some(&json!("-1.20e+2"))),
            Some(("-12".to_string(), 1))
        );
        assert_eq!(
            decimal_parts(Some(&json!(120))),
            Some(("12".to_string(), 1))
        );
        assert!(!has_exchange_amount_conflict(
            json!({"referenceToVariable": "v1", "meanAmount": "1", "resultingAmount": "2"})
                .as_object()
                .unwrap()
        ));
        assert!(!has_exchange_amount_conflict(
            json!({"meanAmount": "x", "resultingAmount": "2"})
                .as_object()
                .unwrap()
        ));
        assert!(!has_exchange_amount_conflict(
            json!({"meanAmount": "1", "resultingAmount": "x"})
                .as_object()
                .unwrap()
        ));
        assert!(has_exchange_amount_conflict(
            json!({"meanAmount": "1", "resultingAmount": "2"})
                .as_object()
                .unwrap()
        ));
        assert!(!has_exchange_amount_conflict(
            json!({"meanAmount": "1.0", "resultingAmount": 1})
                .as_object()
                .unwrap()
        ));

        // js_number, js_value_string, scalar_string, to_finite_number, normalize_numeric_output, json_deep_equal
        assert_eq!(js_number(None), 0.0);
        assert_eq!(js_number(Some(&json!(true))), 1.0);
        assert_eq!(js_number(Some(&json!(false))), 0.0);
        assert_eq!(js_number(Some(&json!("  "))), 0.0);
        assert!(js_number(Some(&json!("bad"))).is_nan());
        assert!(js_number(Some(&json!([]))).is_nan());
        assert_eq!(js_value_string(None), "undefined");
        assert_eq!(js_value_string(Some(&Value::Null)), "null");
        assert_eq!(js_value_string(Some(&json!("hi"))), "hi");
        assert_eq!(js_value_string(Some(&json!(3.5))), "3.5");
        assert_eq!(js_value_string(Some(&json!(true))), "true");
        assert_eq!(js_value_string(Some(&json!({}))), "[object Object]");
        assert_eq!(scalar_string(Some(&json!(42))), "42");
        assert_eq!(scalar_string(Some(&json!(true))), "");
        assert_eq!(to_finite_number(None, "f").unwrap(), 0.0);
        assert_eq!(to_finite_number(Some(&json!("")), "f").unwrap(), 0.0);
        assert!(to_finite_number(Some(&json!("nan")), "f").is_err());
        assert_eq!(normalize_numeric_output(1e-12), 0.0);
        assert_eq!(normalize_numeric_output(-0.0), 0.0);
        assert_eq!(normalize_numeric_output(1.25), 1.25);
        assert!(json_deep_equal(&json!(null), &json!(null)));
        assert!(json_deep_equal(&json!(true), &json!(true)));
        assert!(json_deep_equal(&json!("a"), &json!("a")));
        assert!(json_deep_equal(&json!(1), &json!(1.0)));
        assert!(json_deep_equal(&json!([1]), &json!([1])));
        assert!(json_deep_equal(&json!({"a": 1}), &json!({"a": 1})));
        assert!(!json_deep_equal(&json!(1), &json!("1")));

        // CalculationIssue::to_json full fields
        let mut full_iss = CalculationIssue::new("INVALID_ALLOCATION");
        full_iss.allocation_reason = Some("MISSING_PRODUCT_ALLOCATION");
        full_iss.instance_index = Some("1".to_string());
        full_iss.node_id = Some("n1".to_string());
        full_iss.flow_id = Some("f1".to_string());
        full_iss.exchange_internal_id = Some("e1".to_string());
        full_iss.edge_id = Some("ed1".to_string());
        let ij = full_iss.to_json();
        assert_eq!(ij["allocationReason"], "MISSING_PRODUCT_ALLOCATION");
        assert_eq!(ij["edgeId"], "ed1");

        // parse_perc_fraction & parse_exchange_allocation edge cases
        assert_eq!(parse_perc_fraction(Some(&json!(50))), Some(0.5));
        assert_eq!(parse_perc_fraction(Some(&json!("60%"))), Some(0.6));
        assert_eq!(parse_perc_fraction(Some(&json!(""))), None);
        assert_eq!(parse_perc_fraction(Some(&json!("%"))), None);
        assert_eq!(parse_perc_fraction(Some(&json!("inf"))), None);
        assert_eq!(parse_perc_fraction(Some(&json!(true))), None);

        let valid_ids: BTreeSet<String> = ["1".to_string(), "2".to_string()].into();
        let mk_ex = |alloc: Option<Value>| KernelExchange {
            internal_id: "3".to_string(),
            direction: ExchangeDirection::Output,
            flow_id: "f3".to_string(),
            amount: Some(1.0),
            allocations: alloc,
            raw: json!({}),
        };
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(None), &valid_ids),
            ParsedAllocation::None
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({}))), &valid_ids),
            ParsedAllocation::None
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({"allocation": null}))), &valid_ids),
            ParsedAllocation::None
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({"allocation": []}))), &valid_ids),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({"allocation": [1]}))), &valid_ids),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(json!({"allocation": [{"@allocatedFraction": "40%"}]}))),
                &valid_ids
            ),
            ParsedAllocation::LegacyShare(_)
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(json!({"allocation": [{"@allocatedFraction": "bad"}]}))),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "50"}, {"@allocatedFraction": "50"}]})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": [{"@internalReferenceToCoProduct": "99", "@allocatedFraction": "50"}]})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "bad"}]})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "150"}]})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({"allocation": "bad"}))), &valid_ids),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(&mk_ex(Some(json!({"allocation": {}}))), &valid_ids),
            ParsedAllocation::None
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": {"@internalReferenceToCoProduct": "99", "@allocatedFraction": "100"}})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "bad"}})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "200"}})
                )),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(
                    json!({"allocation": {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}})
                )),
                &valid_ids
            ),
            ParsedAllocation::Targeted(_)
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(json!({"allocation": {"@allocatedFraction": "bad"}}))),
                &valid_ids
            ),
            ParsedAllocation::Invalid
        ));
        assert!(matches!(
            parse_exchange_allocation(
                &mk_ex(Some(json!({"allocation": {"@allocatedFraction": "50"}}))),
                &valid_ids
            ),
            ParsedAllocation::LegacyShare(_)
        ));
        assert_eq!(ParsedAllocation::None.target_fraction("1"), None);

        // validate_calculation_payload all error codes
        assert_eq!(
            run_matrix_calculation(&KernelPayload {
                ref_instance_index: "1".to_string(),
                target_amount: 1.0,
                instances: vec![],
            })
            .err()
            .unwrap()
            .code,
            "EMPTY_MODEL"
        );
        let mk_inst = |idx: &str,
                       exs: Vec<KernelExchange>,
                       ref_id: Option<&str>,
                       conns: Vec<KernelConnection>| KernelInstanceInput {
            instance_index: idx.to_string(),
            node_id: Some(format!("n-{idx}")),
            process_id: format!("p-{idx}"),
            process_version: "01.00.000".to_string(),
            exchanges: exs,
            ref_exchange_internal_id: ref_id.map(ToString::to_string),
            connections: conns,
        };
        let ke = |id: &str,
                  dir: ExchangeDirection,
                  flow: &str,
                  amt: Option<f64>,
                  alloc: Option<Value>| KernelExchange {
            internal_id: id.to_string(),
            direction: dir,
            flow_id: flow.to_string(),
            amount: amt,
            allocations: alloc,
            raw: json!({ "referenceToFlowDataSet": { "@version": "01.00.000" } }),
        };
        let bad_payload = KernelPayload {
            ref_instance_index: "missing".to_string(),
            target_amount: 0.0,
            instances: vec![
                mk_inst(
                    "1",
                    vec![ke("1", ExchangeDirection::Output, "f1", None, None)],
                    Some("1"),
                    vec![
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "missing-down".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-bad-down".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "missing-up".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-bad-up".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f-other".to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-bad-flow".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: Some("01.00.000".to_string()),
                            input_flow_version: Some("02.00.000".to_string()),
                            edge_id: "e-incompat".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "3".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-dup-prov".to_string(),
                        },
                    ],
                ),
                mk_inst("2", vec![], None, vec![]),
                mk_inst(
                    "3",
                    vec![ke("1", ExchangeDirection::Output, "f1", Some(1.0), None)],
                    Some("1"),
                    vec![],
                ),
            ],
        };
        let verr = validate_calculation_payload(&bad_payload).err().unwrap();
        assert!(verr.issues.iter().any(|i| i.code == "INVALID_REFERENCE"));
        assert!(
            verr.issues
                .iter()
                .any(|i| i.code == "INVALID_TARGET_AMOUNT")
        );
        assert!(verr.issues.iter().any(|i| i.code == "INVALID_CONNECTION"));
        assert!(verr.issues.iter().any(|i| i.code == "INCOMPATIBLE_FLOW"));
        assert!(verr.issues.iter().any(|i| i.code == "MULTIPLE_PROVIDERS"));
        assert!(
            verr.issues
                .iter()
                .any(|i| i.code == "INVALID_EXCHANGE_AMOUNT")
        );
        assert!(
            verr.issues
                .iter()
                .any(|i| i.code == "INVALID_REFERENCE_EXCHANGE")
        );

        // compile_model error cases: mixed targeted+legacy, bad legacy sum/input, bad targeted sum,
        // missing output flow, zero pivot amount, missing product/ref allocation
        let mixed_err = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), Some(json!({"allocation": {"@allocatedFraction": "50"}}))),
                    ke("2", ExchangeDirection::Output, "f2", Some(1.0), Some(json!({"allocation": {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}}))),
                ],
                Some("1"),
                vec![],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(mixed_err.code, "INVALID_ALLOCATION");

        let bad_legacy = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke(
                        "1",
                        ExchangeDirection::Output,
                        "f1",
                        Some(1.0),
                        Some(json!({"allocation": {"@allocatedFraction": "50"}})),
                    ),
                    ke(
                        "2",
                        ExchangeDirection::Output,
                        "f2",
                        Some(1.0),
                        Some(json!({"allocation": {"@allocatedFraction": "20"}})),
                    ),
                    ke(
                        "3",
                        ExchangeDirection::Input,
                        "f3",
                        Some(1.0),
                        Some(json!({"allocation": {"@allocatedFraction": "10"}})),
                    ),
                ],
                Some("1"),
                vec![],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(bad_legacy.code, "INVALID_ALLOCATION");

        let bad_std = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    ke("2", ExchangeDirection::Output, "f2", Some(1.0), Some(json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "60"}]}))),
                ],
                Some("1"),
                vec![],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(bad_std.code, "INVALID_ALLOCATION");

        let bad_conn_and_zero_pivot = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    ke(
                        "2",
                        ExchangeDirection::Output,
                        "f2",
                        Some(0.0),
                        Some(json!({"allocation": {"@allocatedFraction": "100"}})),
                    ),
                ],
                Some("1"),
                vec![KernelConnection {
                    upstream_index: "1".to_string(),
                    downstream_index: "1".to_string(),
                    output_flow_id: "missing-out".to_string(),
                    input_flow_id: "missing-out".to_string(),
                    output_flow_version: None,
                    input_flow_version: None,
                    edge_id: "e-no-out".to_string(),
                }],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(bad_conn_and_zero_pivot.code, "INVALID_CONNECTION");

        let missing_prod_alloc = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "2".to_string(),
            target_amount: 1.0,
            instances: vec![
                mk_inst(
                    "1",
                    vec![
                        ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                        ke("2", ExchangeDirection::Output, "f2", Some(1.0), None),
                    ],
                    Some("1"),
                    vec![KernelConnection {
                        upstream_index: "1".to_string(),
                        downstream_index: "2".to_string(),
                        output_flow_id: "f2".to_string(),
                        input_flow_id: "f2".to_string(),
                        output_flow_version: None,
                        input_flow_version: None,
                        edge_id: "e-unalloc-coprod".to_string(),
                    }],
                ),
                mk_inst(
                    "2",
                    vec![
                        ke("1", ExchangeDirection::Output, "f3", Some(1.0), None),
                        ke("2", ExchangeDirection::Input, "f2", Some(1.0), None),
                    ],
                    Some("1"),
                    vec![],
                ),
            ],
        })
        .err()
        .unwrap();
        assert_eq!(
            missing_prod_alloc.issues[0].allocation_reason,
            Some("MISSING_PRODUCT_ALLOCATION")
        );

        let missing_ref_alloc = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    ke(
                        "2",
                        ExchangeDirection::Output,
                        "f2",
                        Some(1.0),
                        Some(json!({"allocation": {"@allocatedFraction": "100"}})),
                    ),
                ],
                Some("1"),
                vec![],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(
            missing_ref_alloc.issues[0].allocation_reason,
            Some("MISSING_REFERENCE_ALLOCATION")
        );

        // Legacy 2-coproduct + single-output legacy + input-reference + feedback cycle + duplicate edge dedupe + allocate_id collision
        let ok_legacy = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "2".to_string(),
            target_amount: 2.0,
            instances: vec![
                mk_inst(
                    "1",
                    vec![
                        ke(
                            "1",
                            ExchangeDirection::Output,
                            "f1",
                            Some(2.0),
                            Some(json!({"allocation": {"@allocatedFraction": "60%"}})),
                        ),
                        ke(
                            "2",
                            ExchangeDirection::Output,
                            "f2",
                            Some(1.0),
                            Some(json!({"allocation": {"@allocatedFraction": "40%"}})),
                        ),
                        ke("3", ExchangeDirection::Output, "f_em", Some(0.0), None),
                        ke("4", ExchangeDirection::Input, "f_in", Some(5.0), None),
                        ke("5", ExchangeDirection::Input, "f_fb", Some(0.2), None),
                    ],
                    Some("1"),
                    vec![
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: Some("01.00.000".to_string()),
                            input_flow_version: Some("01.00.000".to_string()),
                            edge_id: "e12".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: "f1".to_string(),
                            input_flow_id: "f1".to_string(),
                            output_flow_version: Some("01.00.000".to_string()),
                            input_flow_version: Some("01.00.000".to_string()),
                            edge_id: "e12".to_string(), // duplicate edge dedupe
                        },
                    ],
                ),
                mk_inst(
                    "2",
                    vec![
                        ke(
                            "1",
                            ExchangeDirection::Output,
                            "f_fb",
                            Some(1.0),
                            Some(json!({"allocation": {"@allocatedFraction": "100"}})),
                        ),
                        ke("2", ExchangeDirection::Input, "f1", Some(0.5), None),
                        ke("3", ExchangeDirection::Input, "f_in", Some(2.0), None),
                    ],
                    Some("1"),
                    vec![KernelConnection {
                        upstream_index: "2".to_string(),
                        downstream_index: "1".to_string(),
                        output_flow_id: "f_fb".to_string(),
                        input_flow_id: "f_fb".to_string(),
                        output_flow_version: None,
                        input_flow_version: None,
                        edge_id: "e21".to_string(),
                    }],
                ),
                mk_inst(
                    "3",
                    vec![
                        ke("1", ExchangeDirection::Input, "f_treat", Some(1.0), None),
                        ke(
                            "2",
                            ExchangeDirection::Output,
                            "f_out3",
                            Some(1.0),
                            Some(json!({"allocation": {"@allocatedFraction": "100"}})),
                        ),
                    ],
                    Some("1"),
                    vec![],
                ),
            ],
        })
        .ok()
        .unwrap();
        assert!(ok_legacy.groups.len() >= 4);
        assert!(ok_legacy.product_system_instances.len() >= 4);

        // Input-pivot consumption + non-ref undeclared exchange in Standard shape + zero consumption edge + legacy undeclared non-ref view
        let ok_std_extra = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![
                mk_inst(
                    "1",
                    vec![
                        ke("1", ExchangeDirection::Input, "f_in_ref", Some(1.0), None),
                        ke("2", ExchangeDirection::Output, "f_aux", Some(1.0), None),
                        ke("3", ExchangeDirection::Output, "f_cop", Some(1.0), Some(json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "50"}, {"@internalReferenceToCoProduct": "3", "@allocatedFraction": "50"}]}))),
                    ],
                    Some("1"),
                    vec![],
                ),
                mk_inst(
                    "2",
                    vec![
                        ke("1", ExchangeDirection::Output, "f_in_ref", Some(1.0), None),
                    ],
                    Some("1"),
                    vec![KernelConnection {
                        upstream_index: "2".to_string(),
                        downstream_index: "1".to_string(),
                        output_flow_id: "f_in_ref".to_string(),
                        input_flow_id: "f_in_ref".to_string(),
                        output_flow_version: None,
                        input_flow_version: None,
                        edge_id: "e_in_pivot".to_string(),
                    }],
                ),
            ],
        })
        .ok()
        .unwrap();
        assert!(!ok_std_extra.groups.is_empty());

        // Singular matrix (self-loop = 1.0 -> I - A = 0) & Negative activity (self-loop = 2.0 -> x = -1)
        let singular_err = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    ke("2", ExchangeDirection::Input, "f1", Some(1.0), None),
                ],
                Some("1"),
                vec![KernelConnection {
                    upstream_index: "1".to_string(),
                    downstream_index: "1".to_string(),
                    output_flow_id: "f1".to_string(),
                    input_flow_id: "f1".to_string(),
                    output_flow_version: None,
                    input_flow_version: None,
                    edge_id: "e-sing".to_string(),
                }],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(singular_err.code, "MODEL_NOT_SOLVABLE");

        let neg_err = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![mk_inst(
                "1",
                vec![
                    ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    ke("2", ExchangeDirection::Input, "f1", Some(2.0), None),
                ],
                Some("1"),
                vec![KernelConnection {
                    upstream_index: "1".to_string(),
                    downstream_index: "1".to_string(),
                    output_flow_id: "f1".to_string(),
                    input_flow_id: "f1".to_string(),
                    output_flow_version: None,
                    input_flow_version: None,
                    edge_id: "e-neg".to_string(),
                }],
            )],
        })
        .err()
        .unwrap();
        assert_eq!(neg_err.code, "NEGATIVE_ACTIVITY");

        // Pivoting swap in lu_solve + residual/non-finite/snap checks in solve_system + primary OUTPUT lower bound violation
        let swapped = lu_solve(2, &[0.0, 1.0, 1.0, 0.0], &[3.0, 5.0]).unwrap();
        assert_eq!(swapped, vec![5.0, 3.0]);
        let dummy_view = CompiledView {
            id: "1::1".to_string(),
            instance_index: "1".to_string(),
            pivot_exchange_id: "1".to_string(),
            pivot_direction: ExchangeDirection::Output,
            pivot_flow_id: "f1".to_string(),
            pivot_amount: 1.0,
            is_reference: true,
            column_index: 0,
        };
        assert_eq!(
            solve_system(std::slice::from_ref(&dummy_view), &[], &[], &[f64::NAN])
                .err()
                .unwrap()
                .code,
            "NUMERIC_RESULT_INVALID"
        );
        // Tiny negative noise snapped to 0
        let snapped = solve_system(std::slice::from_ref(&dummy_view), &[], &[], &[-1e-13])
            .ok()
            .unwrap();
        assert_eq!(snapped, vec![0.0]);
        // Ill-conditioned 2x2 matrix with non-dyadic elimination triggers residual > 1e-6 * scale
        let v2 = CompiledView {
            id: "2::1".to_string(),
            instance_index: "2".to_string(),
            column_index: 1,
            is_reference: false,
            ..dummy_view.clone()
        };
        assert_eq!(
            solve_system(
                &[dummy_view.clone(), v2],
                &[],
                &[
                    MatrixEntry {
                        row: 0,
                        col: 0,
                        value: 1.0 - 3.0e14
                    },
                    MatrixEntry {
                        row: 0,
                        col: 1,
                        value: 7.0e14
                    },
                    MatrixEntry {
                        row: 1,
                        col: 0,
                        value: -1.0e14
                    },
                    MatrixEntry {
                        row: 1,
                        col: 1,
                        value: 1.0 - (-(7.0e14 / 3.0) + 1.0)
                    },
                ],
                &[1.0, 1.0]
            )
            .err()
            .unwrap()
            .code,
            "NUMERIC_RESULT_INVALID"
        );
        // Missing input flow in resolve_consumption returns 0.0; legacy non-ref undeclared returns 0.0
        let dummy_ci = CompiledInstance {
            instance_index: "1".to_string(),
            node_id: None,
            process_id: "p1".to_string(),
            process_version: "01.00.000".to_string(),
            exchanges: vec![CompiledExchange {
                payload: ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                allocation: ParsedAllocation::None,
            }],
            ref_exchange_id: Some("99".to_string()),
            allocation_shape: AllocationShape::Legacy,
            allocation_target_ids: vec![],
            outgoing: vec![],
        };
        assert_eq!(
            resolve_fraction(&dummy_ci, &dummy_view, &dummy_ci.exchanges[0]),
            0.0
        );
        assert_eq!(
            resolve_consumption(&dummy_ci, &dummy_view, "no-such-input"),
            0.0
        );
        // Primary OUTPUT lower-bound check via assemble_result with negative self-consumption > demand
        let bad_comp = Compilation {
            instances: vec![CompiledInstance {
                instance_index: "1".to_string(),
                node_id: Some("n1".to_string()),
                process_id: "p1".to_string(),
                process_version: "01.00.000".to_string(),
                exchanges: vec![CompiledExchange {
                    payload: ke("1", ExchangeDirection::Output, "f1", Some(1.0), None),
                    allocation: ParsedAllocation::None,
                }],
                ref_exchange_id: Some("1".to_string()),
                allocation_shape: AllocationShape::Single,
                allocation_target_ids: vec![],
                outgoing: vec![],
            }],
            views: vec![dummy_view],
            edges: vec![],
            entries: vec![],
            demand: vec![0.0],
            fractions_by_view: BTreeMap::new(),
            ref_view_id: "1::1".to_string(),
        };
        // demand=0 -> amount=0 filtered out -> primary OUTPUT ref missing -> NUMERIC_RESULT_INVALID
        let lb_err = assemble_result(&bad_comp, &[0.0]).err().unwrap();
        assert_eq!(lb_err.code, "NUMERIC_RESULT_INVALID");
    }

    #[test]
    fn build_resulting_process_and_allocation_reconciliation_cover_all_branches() {
        let dir = temp_dir("brp");
        let env = test_env(&dir);
        let ver = "01.00.000";
        let m_id = "11111111-1111-4111-8111-111111111110";
        let p1_id = "11111111-1111-4111-8111-111111111111";
        let p2_id = "11111111-1111-4111-8111-111111111112";
        let f1_id = "22222222-2222-4222-8222-222222222221";
        let f2_id = "22222222-2222-4222-8222-222222222222";
        let f3_id = "22222222-2222-4222-8222-222222222223";

        // Helper edge branches: process_dataset_root, resolve_name_field, normalized_name_info, model_dataset_version, model_identifier
        assert!(process_dataset_root(&json!({"json_ordered": {"processDataSet": {}}})).is_ok());
        assert!(process_dataset_root(&json!({"json": {"processDataSet": {}}})).is_ok());
        assert!(process_dataset_root(&json!({})).is_err());
        assert_eq!(resolve_name_field(Some(&json!("  "))), None);
        assert_eq!(
            resolve_name_field(Some(&json!(["", "Alpha"]))),
            Some("Alpha".to_string())
        );
        assert_eq!(
            resolve_name_field(Some(&json!({"#text": "Direct"}))),
            Some("Direct".to_string())
        );
        assert_eq!(
            resolve_name_field(Some(&json!({"baseName": {"#text": "Nested"}}))),
            Some("Nested".to_string())
        );
        assert_eq!(
            resolve_name_field(Some(&json!({"baseName": "Flat"}))),
            Some("Flat".to_string())
        );
        assert_eq!(resolve_name_field(Some(&json!({"other": 1}))), None);
        assert_eq!(resolve_name_field(Some(&json!(123))), None);
        assert!(normalized_name_info(Some(&json!("StrName")), "fb")["baseName"].is_array());
        assert_eq!(
            model_dataset_version(
                &json!({"administrativeInformation": {"common:publicationAndOwnership": {"common:dataSetVersion": "02.00.000"}}})
            ),
            Some("02.00.000")
        );
        let fallback_id = model_identifier(&json!({}), &Map::new());
        assert!(fallback_id.id.starts_with("lm-"));
        assert_eq!(fallback_id.version, DEFAULT_DATASET_VERSION);

        // extract_process_instances & extract_edges & parse_process_record errors
        assert!(
            extract_process_instances(
                &json!({"technology": {"processes": {"processInstance": [{}]}}})
            )
            .is_err()
        );
        assert!(extract_process_instances(&json!({"technology": {"processes": {"processInstance": [{"@multiplicationFactor": true}]}}})).is_err());
        assert!(extract_process_instances(&json!({"technology": {"processes": {"processInstance": [{"@multiplicationFactor": "-1"}]}}})).is_err());
        let insts_edge = extract_process_instances(&json!({
            "technology": {"processes": {"processInstance": [{
                "@multiplicationFactor": "1",
                "connections": {"outputExchange": [
                    {"flowUUID": f1_id, "downstreamProcess": [{}, {"@id": "2", "@version": ver}]}
                ]}
            }]}}
        }))
        .unwrap();
        assert_eq!(extract_edges(&insts_edge).len(), 1);

        assert!(parse_process_record(&json!({"processDataSet": {}}), p1_id, ver).is_err());
        assert!(parse_process_record(&valid_process_doc(p1_id, ver, vec![
            ex_item("1", "Output", f1_id, ver, "1", true),
            json!({"@dataSetInternalID": "2", "exchangeDirection": "Output"}),
            json!({"@dataSetInternalID": "3", "exchangeDirection": "Output", "referenceToVariable": "v", "meanAmount": "1", "referenceToFlowDataSet": {"@refObjectId": f2_id}}),
        ], "1"), p1_id, ver).is_err());
        assert!(
            assert_static_exchange_amount(
                json!({"meanAmount": "1", "resultingAmount": "2"})
                    .as_object()
                    .unwrap(),
                "s",
                false
            )
            .is_err()
        );
        assert!(
            assert_static_exchange_amount(
                json!({"meanAmount": "1", "resultingAmount": "2"})
                    .as_object()
                    .unwrap(),
                "s",
                true
            )
            .is_err()
        );
        assert!(!has_allocation_declaration(
            json!({"allocations": {"allocation": {}}})
                .as_object()
                .unwrap()
        ));
        assert!(!has_allocation_declaration(
            json!({"allocations": {"allocation": null}})
                .as_object()
                .unwrap()
        ));

        // reference_process_instance_id & choose_reference_instance edges
        assert_eq!(reference_process_instance_id(&json!({"lifeCycleModelInformation": {"quantitativeReference": {"referenceToReferenceProcess": 2}}})).unwrap(), Some("2".to_string()));
        assert_eq!(reference_process_instance_id(&json!({"lifeCycleModelInformation": {"quantitativeReference": {"referenceToReferenceProcess": {"@refObjectId": "3"}}}})).unwrap(), Some("3".to_string()));
        assert!(reference_process_instance_id(&json!({"lifeCycleModelInformation": {"quantitativeReference": {"referenceToReferenceProcess": null}}})).is_err());
        assert!(choose_reference_instance(&[], None).is_err());
        let dup_inst = insts_edge[0].clone();
        assert!(choose_reference_instance(&[dup_inst.clone(), dup_inst.clone()], None).is_err());
        assert!(
            choose_reference_instance(std::slice::from_ref(&dup_inst), Some("missing")).is_err()
        );
        assert_eq!(
            choose_reference_instance(std::slice::from_ref(&dup_inst), None)
                .unwrap()
                .instance_id,
            "pi-1"
        );
        let mut zero_inst = dup_inst.clone();
        zero_inst.multiplication_factor = 0.0;
        assert_eq!(
            choose_reference_instance(&[zero_inst], None)
                .unwrap()
                .instance_id,
            "pi-1"
        );

        // apply_model_declarations full branches
        let mut proc_ds = Map::new();
        proc_ds.insert("processInformation".to_string(), json!({"dataSetInformation": {"common:generalComment": [{"@xml:lang": "en", "#text": "old"}]}}));
        apply_model_declarations(&Map::new(), &mut proc_ds, false);
        assert!(
            !proc_ds["processInformation"]["dataSetInformation"]
                .as_object()
                .unwrap()
                .contains_key("common:generalComment")
        );
        let model_with_decls = json!({
            "lifeCycleModelInformation": {"dataSetInformation": {"classificationInformation": {"x": 1}}},
            "modellingAndValidation": {"dataSourcesTreatmentEtc": {"useAdviceForDataSet": []}},
            "administrativeInformation": {
                "common:commissionerAndGoal": {
                    "common:intendedApplications": [{"@xml:lang": "en", "#text": "App"}],
                    "common:referenceToCommissioner": {"@refObjectId": "c1"},
                },
                "publicationAndOwnership": {
                    "common:copyright": "true",
                    "common:accessRestrictions": [],
                }
            }
        });
        apply_model_declarations(model_with_decls.as_object().unwrap(), &mut proc_ds, false);
        let model_with_advice = json!({
            "modellingAndValidation": {"dataSourcesTreatmentEtc": {"useAdviceForDataSet": [{"@xml:lang": "en", "#text": "Advice"}]}}
        });
        apply_model_declarations(model_with_advice.as_object().unwrap(), &mut proc_ds, true);

        // reconcile_resulting_allocations all error & rounding branches
        let mk_group =
            |amt: f64, alloc: Value, fb: Option<Vec<(String, f64)>>, c_amt: f64| AllocationGroup {
                key: "g".to_string(),
                amount: amt,
                exchange: json!({}).as_object().unwrap().clone(),
                contributions: vec![AllocationContribution {
                    source: "1/1".to_string(),
                    instance: "1".to_string(),
                    already_allocated: false,
                    fallback_allocations: fb,
                    exchange: json!({"allocations": {"allocation": alloc}})
                        .as_object()
                        .unwrap()
                        .clone(),
                    amount: c_amt,
                }],
                quantization: vec![],
            };
        let mut st = BTreeMap::new();
        st.insert(serde_json::to_string(&json!(["1", "t1"])).unwrap(), 1);
        st.insert(serde_json::to_string(&json!(["1", "t2"])).unwrap(), 2);
        let mut fids = BTreeMap::new();
        fids.insert(1, "1".to_string());
        fids.insert(2, "2".to_string());
        // Zero denominator
        let mut g_zero = vec![mk_group(
            0.0,
            json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "100"}]),
            None,
            1.0,
        )];
        assert!(reconcile_resulting_allocations(&mut g_zero, &st, &fids, &[0]).is_err());
        // Mixed declared + undeclared without fallback
        let mut g_mix = vec![AllocationGroup {
            key: "g".to_string(),
            amount: 2.0,
            exchange: Map::new(),
            contributions: vec![
                AllocationContribution { source: "1/1".to_string(), instance: "1".to_string(), already_allocated: false, fallback_allocations: None, exchange: json!({"allocations": {"allocation": [{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "100"}]}}).as_object().unwrap().clone(), amount: 1.0 },
                AllocationContribution { source: "1/2".to_string(), instance: "1".to_string(), already_allocated: false, fallback_allocations: None, exchange: Map::new(), amount: 1.0 },
            ],
            quantization: vec![],
        }];
        assert!(reconcile_resulting_allocations(&mut g_mix, &st, &fids, &[0]).is_err());
        // Mixed with fallback + largest-remainder tie-break (3 targets -> 33.333 / 33.333 / 33.334)
        st.insert(serde_json::to_string(&json!(["1", "t3"])).unwrap(), 3);
        fids.insert(3, "3".to_string());
        g_mix[0].contributions[1].fallback_allocations = Some(vec![("t2".to_string(), 100.0)]);
        g_mix[0].contributions[0].exchange = json!({"allocations": {"allocation": [
            {"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "33.333"},
            {"@internalReferenceToCoProduct": "t2", "@allocatedFraction": "33.333"},
            {"@internalReferenceToCoProduct": "t3", "@allocatedFraction": "33.334"},
        ]}})
        .as_object()
        .unwrap()
        .clone();
        g_mix[0].amount = 3.0;
        g_mix[0].contributions[0].amount = 2.0;
        g_mix[0].contributions[1].amount = 1.0;
        reconcile_resulting_allocations(&mut g_mix, &st, &fids, &[0]).unwrap();
        assert!(g_mix[0].exchange["allocations"]["allocation"].is_array());
        // Single target allocation collapses to object
        let mut g_one = vec![mk_group(
            1.0,
            json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "100"}]),
            None,
            1.0,
        )];
        reconcile_resulting_allocations(&mut g_one, &st, &fids, &[0]).unwrap();
        assert!(g_one[0].exchange["allocations"]["allocation"].is_object());
        // Negative contrib, empty vector, targetless, duplicate target, invalid pct, out of range, missing target, sum != 100
        for bad_g in [
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "100"}]),
                None,
                -1.0,
            ),
            mk_group(1.0, json!([]), None, 1.0),
            mk_group(1.0, json!([{"@allocatedFraction": "100"}]), None, 1.0),
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "50"}, {"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "50"}]),
                None,
                1.0,
            ),
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "bad"}]),
                None,
                1.0,
            ),
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "150"}]),
                None,
                1.0,
            ),
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "missing", "@allocatedFraction": "100"}]),
                None,
                1.0,
            ),
            mk_group(
                1.0,
                json!([{"@internalReferenceToCoProduct": "t1", "@allocatedFraction": "90"}]),
                None,
                1.0,
            ),
        ] {
            let mut v = vec![bad_g];
            assert!(reconcile_resulting_allocations(&mut v, &st, &fids, &[0]).is_err());
        }

        // End-to-end build-resulting-process via CLI + file/dir/catalog/remote + errors
        let p1 = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "2", true),
                ex_item("2", "Output", f2_id, ver, "4", false),
            ],
            "1",
        );
        let p2 = valid_process_doc(
            p2_id,
            ver,
            vec![
                ex_item("1", "Output", f3_id, ver, "1", true),
                ex_item("2", "Input", f1_id, ver, "2", false),
                ex_item("3", "Output", f2_id, ver, "3", false),
            ],
            "1",
        );
        let pdir = dir.join("procs");
        fs::create_dir_all(&pdir).unwrap();
        let p1_path = pdir.join(format!("{p1_id}_{ver}.json"));
        let p2_path = pdir.join(format!("{p2_id}_{ver}.json"));
        fs::write(&p1_path, p1.to_string()).unwrap();
        fs::write(&p2_path, p2.to_string()).unwrap();
        let cat_path = dir.join("cat.json");
        fs::write(
            &cat_path,
            json!([
                { "file": p1_path.to_string_lossy() },
                { "content": p2 },
                p2
            ])
            .to_string(),
        )
        .unwrap();
        let model_doc = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": {
                        "common:UUID": m_id,
                        "name": {
                            "baseName": [{ "@xml:lang": "en", "#text": "M" }],
                            "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "Std" }],
                            "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "Mix" }],
                        },
                    },
                    "quantitativeReference": { "referenceToReferenceProcess": "2" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                {
                                    "@dataSetInternalID": "1",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@refObjectId": p1_id, "@version": ver },
                                    "connections": { "outputExchange": [{ "@flowUUID": f1_id, "@version": ver, "downstreamProcess": [{ "@id": "2", "@flowUUID": f1_id, "@version": ver }] }] }
                                },
                                {
                                    "@dataSetInternalID": "2",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@refObjectId": p2_id, "@version": ver },
                                    "connections": { "outputExchange": [] }
                                }
                            ]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": ver } }
            }
        });
        let model_file = dir.join("model.json");
        fs::write(&model_file, model_doc.to_string()).unwrap();

        let flow_docs = vec![
            valid_flow_doc(f1_id, ver),
            valid_flow_doc(f2_id, ver),
            valid_flow_doc(f3_id, ver),
        ];
        let mock_tidas = MockTidas {
            flow_cov: json!([{
                "path": ["processDataSet", "exchanges", "exchange", 0, "referenceToFlowDataSet"],
                "uuid": f3_id,
                "version": ver,
                "status": "passed",
                "expectedDescription": [{ "@xml:lang": "en", "#text": "Populated Flow" }],
            }, {
                "path": ["processDataSet", "exchanges"],
                "uuid": f3_id,
                "version": ver,
                "status": "passed",
            }]),
            ..Default::default()
        };
        let http = QueueHttp::new(vec![]);
        let run_brp = |req: Value,
                       inp: &str,
                       tidas: &dyn TidasRunner,
                       tr: &dyn HttpTransport|
         -> Result<Value, AppError> {
            let mut empty: &[u8] = &[];
            let ctx = DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: None,
                stdin: &mut empty,
                model_runner: &SystemModelEngineRunner,
                tidas_runner: tidas,
                http_transport: tr,
            };
            let mut local = CommandResult::new("dataset model build-resulting-process");
            apply_dataset_model_build_resulting_process_action(
                req.as_object().unwrap(),
                inp,
                &ctx,
                &mut local,
            )
        };

        // Catalog + file model input + attach_graph_snapshot_uri (both relative & file: URI) + qualified primary-only
        let res_ok = run_brp(
            json!({
                "source_model": { "json_ordered_path": "model.json" },
                "projection": {
                    "mode": "primary-only",
                    "process_id": "11111111-1111-4111-8111-111111111188",
                    "attach_graph_snapshot_uri": "graph.json",
                    "metadata_overrides": { "type_of_data_set": "Partly terminated system" }
                },
                "process_sources": {
                    "process_json_dirs": ["procs"],
                    "process_catalog_path": "cat.json"
                },
                "semantic_context": { "flow_documents": flow_docs }
            }),
            dir.join("req.json").to_str().unwrap(),
            &mock_tidas,
            &http,
        )
        .unwrap();
        assert_eq!(
            res_ok["qualification"]["status"], "qualified",
            "issues: {}",
            res_ok["projection"]["validation"]["issues"]
        );

        // File URI attach + sanitize unmatched branch
        assert_eq!(
            sanitize_staged_paths(json!(format!("{STAGE_VIRTUAL_PREFIX}/unknown.json")), &[]),
            json!("local-snapshot")
        );

        // Request validation errors
        for bad_req in [
            json!({"source_model": {}, "process_sources": {}, "publish": {}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {}, "projection": {"mode": "bad"}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {}, "projection": {"target_amount": 0}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {}, "projection": {"metadata_overrides": "bad"}}),
            json!({"source_model": {}, "process_sources": {}}),
            json!({"source_model": {"json_ordered_path": "relative.json"}, "process_sources": {}}),
            json!({"source_model": {"json_ordered_path": dir.join("missing.json")}, "process_sources": {}}),
            json!({"source_model": {"remote": {"id": m_id, "version": "latest"}}, "process_sources": {}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"run_dirs": ["/x"]}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": "bad"}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_dirs": "bad"}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"allow_remote_lookup": true, "process_json_files": ["a"]}}),
            json!({"source_model": {"json_ordered": model_doc}, "process_sources": {}}), // missing process resolution
        ] {
            assert!(run_brp(bad_req, "-", &mock_tidas, &http).is_err());
        }

        // Bad JSON model file + inexact model ref + bad process dir/catalog/identity/conflict
        let bad_json_file = dir.join("bad.json");
        fs::write(&bad_json_file, "{").unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered_path": bad_json_file}, "process_sources": {}}), "-", &mock_tidas, &http).is_err());
        let inexact_model = json!({"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"technology": {"processes": {"processInstance": [{"@multiplicationFactor": "1", "referenceToProcess": {"@refObjectId": p1_id, "@version": "bad"}}]}}}}} );
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": inexact_model}, "process_sources": {}}),
                "-",
                &mock_tidas,
                &http
            )
            .is_err()
        );
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [dir.join("missing.json")]}}), "-", &mock_tidas, &http).is_err());
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [bad_json_file]}}), "-", &mock_tidas, &http).is_err());
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_dirs": [dir.join("no-dir")]}}), "-", &mock_tidas, &http).is_err());
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_catalog_path": dir.join("no-cat.json")}}), "-", &mock_tidas, &http).is_err());
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_catalog_path": bad_json_file}}), "-", &mock_tidas, &http).is_err());
        let bad_cat_obj = dir.join("bad-cat.json");
        fs::write(&bad_cat_obj, "{}").unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_catalog_path": bad_cat_obj}}), "-", &mock_tidas, &http).is_err());
        // Missing process identity / bad uuid / filename mismatch / content conflict
        let no_id_proc = dir.join("noid.json");
        fs::write(&no_id_proc, json!({"processDataSet": {}}).to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [no_id_proc]}}), "-", &mock_tidas, &http).is_err());
        let bad_id_proc = dir.join("badid.json");
        fs::write(
            &bad_id_proc,
            valid_process_doc("short", ver, vec![], "1").to_string(),
        )
        .unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [bad_id_proc]}}), "-", &mock_tidas, &http).is_err());
        let mm_proc = dir.join(format!("{p2_id}_{ver}.json"));
        fs::write(&mm_proc, p1.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [mm_proc]}}), "-", &mock_tidas, &http).is_err());
        let mut p1_mod = p1.clone();
        p1_mod["processDataSet"]["processInformation"]["dataSetInformation"]["common:generalComment"] =
            json!([{"@xml:lang": "en", "#text": "Diff"}]);
        let p1_mod_path = dir.join("p1-conflict.json");
        fs::write(&p1_mod_path, p1_mod.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p1_path.clone(), p1_mod_path]}}), "-", &mock_tidas, &http).is_err());

        // Remote model + remote process lookup + remote flow name lookup (success & failure) + unresolved/failed qualification
        let auth_u = json!({"id": "11111111-1111-4111-8111-111111111119", "email": "a@example.com", "role": "authenticated"});
        let remote_http = QueueHttp::with_auth(
            auth_u.clone(),
            vec![
                http_json(
                    200,
                    json!([{"id": m_id, "version": ver, "json": model_doc}]),
                ),
                http_json(200, json!([{"id": p1_id, "version": ver, "json": p1}])),
                http_json(200, json!([{"id": p2_id, "version": ver, "json": p2}])),
                http_json(
                    200,
                    json!([{"id": f3_id, "version": ver, "json_ordered": flow_docs[2]}]),
                ),
            ],
        );
        let unresolved_tidas = MockTidas {
            flow_cov: json!([{"path": "exchanges", "uuid": f3_id, "version": ver, "status": "unresolved"}]),
            flow_complete: false,
            sem_complete: false,
            ..Default::default()
        };
        let r_rem = run_brp(
            json!({
                "source_model": { "remote": { "id": m_id, "version": ver } },
                "projection": { "mode": "primary-only", "attach_graph_snapshot_uri": "file:///tmp/g.json" },
                "process_sources": { "allow_remote_lookup": true },
                "semantic_context": { "flow_documents": flow_docs }
            }),
            "-",
            &unresolved_tidas,
            &remote_http,
        )
        .unwrap();
        assert_eq!(r_rem["qualification"]["status"], "unresolved");

        // Remote model not found / process not found / flow lookup failure
        let http_m_empty = QueueHttp::with_auth(auth_u.clone(), vec![http_json(200, json!([]))]);
        assert!(run_brp(json!({"source_model": {"remote": {"id": m_id, "version": ver}}, "process_sources": {}}), "-", &mock_tidas, &http_m_empty).is_err());
        let http_p_empty = QueueHttp::with_auth(auth_u.clone(), vec![http_json(200, json!([]))]);
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"allow_remote_lookup": true}}), "-", &mock_tidas, &http_p_empty).is_err());
        let http_flow_err = QueueHttp::with_auth(
            auth_u,
            vec![
                http_json(200, json!([{"id": p1_id, "version": ver, "json": p1}])),
                http_json(200, json!([{"id": p2_id, "version": ver, "json": p2}])),
                http_json(403, json!({"code": "42501", "message": "denied"})),
            ],
        );
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"allow_remote_lookup": true}}), "-", &unresolved_tidas, &http_flow_err).is_err());

        // Primary payload edge cases: zero multiplier, legacy-output-share unrepresentable, compat vector,
        // already-allocated, duplicate exchange ID, zero allocated contrib, edge mapping/competing/version errors, missing ref output
        let mut p_alloc = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "2", true),
                json!({
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "4",
                    "resultingAmount": "4",
                    "referenceToFlowDataSet": {"@refObjectId": f2_id, "@version": ver},
                    "allocations": {"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}]}
                }),
            ],
            "1",
        );
        let p_alloc_file = dir.join("p_alloc.json");
        fs::write(&p_alloc_file, p_alloc.to_string()).unwrap();
        let bad_sem_tidas = MockTidas {
            sem_status_pass: false,
            ..Default::default()
        };
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_alloc_file.clone(), p2_path.clone()]}}), "-", &bad_sem_tidas, &http).is_err());
        let unrep_tidas = MockTidas {
            sem_interps: json!([{"exchangeId": "2", "mode": "legacy-output-share", "allocations": [{"targetId": "99", "fraction": 100}]}]),
            ..Default::default()
        };
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_alloc_file.clone(), p2_path.clone()]}}), "-", &unrep_tidas, &http).is_err());
        let compat_tidas = MockTidas {
            sem_interps: json!([
                {"exchangeId": "1", "mode": "undeclared"},
                {"exchangeId": "2", "mode": "legacy-output-share", "allocations": [{"targetId": "1", "fraction": 100}]}
            ]),
            ..Default::default()
        };
        let mut model_single = model_doc.clone();
        model_single["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["quantitativeReference"]
            ["referenceToReferenceProcess"] = json!("1");
        model_single["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([
            model_doc["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"][0].clone()
        ]);
        model_single["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"][0]
            .as_object_mut()
            .unwrap()
            .shift_remove("connections");
        assert!(run_brp(json!({"source_model": {"json_ordered": model_single}, "process_sources": {"process_json_files": [p_alloc_file.clone()]}}), "-", &compat_tidas, &http).is_ok());

        // Already allocated LCI result cannot declare allocation
        p_alloc["processDataSet"]["modellingAndValidation"]["LCIMethodAndAllocation"]["typeOfDataSet"] =
            json!("LCI result");
        let p_lci_file = dir.join("p_lci.json");
        fs::write(&p_lci_file, p_alloc.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_lci_file, p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        // Duplicate exchange internal ID
        let p_dup_ex = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "2", true),
                ex_item("1", "Output", f2_id, ver, "1", false),
            ],
            "1",
        );
        let p_dup_file = dir.join("p_dup.json");
        fs::write(&p_dup_file, p_dup_ex.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_dup_file, p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        // Zero allocated contribution & zero group basis & already-allocated participant in allocated group
        let p_zero_alloc = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "2", true),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Output", "meanAmount": "0", "resultingAmount": "0",
                    "referenceToFlowDataSet": {"@refObjectId": f2_id, "@version": ver},
                    "allocations": {"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}]}
                }),
            ],
            "1",
        );
        let p_za_file = dir.join("p_za.json");
        fs::write(&p_za_file, p_zero_alloc.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_za_file, p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        let mut p2_lci = p2.clone();
        p2_lci["processDataSet"]["modellingAndValidation"]["LCIMethodAndAllocation"]["typeOfDataSet"] =
            json!("LCI result");
        let p2_lci_file = dir.join("p2_lci.json");
        fs::write(&p2_lci_file, p2_lci.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "process_sources": {"process_json_files": [p_alloc_file.clone(), p2_lci_file]}}), "-", &mock_tidas, &http).is_err());

        // Edge errors: flow mapping mismatch, version mismatch, competing edges, zero-multiplier skip, missing downstream skip, missing ref output
        let mut m_map_bad = model_doc.clone();
        m_map_bad["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][0]["connections"]["outputExchange"][0]["downstreamProcess"][0]["@flowUUID"] =
            json!(f2_id);
        assert!(run_brp(json!({"source_model": {"json_ordered": m_map_bad}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        let mut m_ver_bad = model_doc.clone();
        m_ver_bad["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][0]["connections"]["outputExchange"][0]["@version"] =
            json!("99.00.000");
        assert!(run_brp(json!({"source_model": {"json_ordered": m_ver_bad}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        let mut m_comp = model_doc.clone();
        m_comp["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"]
            [0]["connections"]["outputExchange"][0]["downstreamProcess"] = json!([
            {"@id": "2", "@flowUUID": f1_id, "@version": ver},
            {"@id": "2", "@flowUUID": f1_id, "@version": ver}
        ]);
        assert!(run_brp(json!({"source_model": {"json_ordered": m_comp}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());
        assert!(run_brp(json!({"source_model": {"json_ordered": m_comp}, "process_sources": {"process_json_files": [p_alloc_file.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        let mut m_zero_mul = model_doc.clone();
        m_zero_mul["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][0]["@multiplicationFactor"] = json!("0");
        m_zero_mul["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][1]["connections"]["outputExchange"] = json!([
            {"downstreamProcess": [{"@id": "missing-node"}]},
            {"downstreamProcess": [{"@id": "2"}]}
        ]);
        assert!(run_brp(json!({"source_model": {"json_ordered": m_zero_mul}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_ok());

        let mut m_no_ref_out = model_doc.clone();
        m_no_ref_out["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][1]["@multiplicationFactor"] = json!("0");
        assert!(run_brp(json!({"source_model": {"json_ordered": m_no_ref_out}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        // Solved result group edge cases: missing ref instance, invalid direction, kernel error, existing retained/conflict, strip_scientific_claims
        let mut m_no_ref = model_doc.clone();
        m_no_ref["lifeCycleModelDataSet"]["lifeCycleModelInformation"]
            .as_object_mut()
            .unwrap()
            .shift_remove("quantitativeReference");
        assert!(run_brp(json!({"source_model": {"json_ordered": m_no_ref}, "projection": {"mode": "all-subproducts"}, "process_sources": {"process_json_files": [p1_path.clone(), p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        let mut p_bad_dir = p1.clone();
        p_bad_dir["processDataSet"]["exchanges"]["exchange"][1]["exchangeDirection"] =
            json!("Sideways");
        let p_bd_file = dir.join("p_bd.json");
        fs::write(&p_bd_file, p_bad_dir.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": model_doc}, "projection": {"mode": "all-subproducts"}, "process_sources": {"process_json_files": [p_bd_file, p2_path.clone()]}}), "-", &mock_tidas, &http).is_err());

        // strip_scientific_claims with review array + compliance array
        let mut sc_doc = p1.clone();
        sc_doc["processDataSet"]["processInformation"]["mathematicalRelations"] = json!({});
        sc_doc["processDataSet"]["LCIAResults"] = json!({});
        sc_doc["processDataSet"]["modellingAndValidation"]["complianceDeclarations"]["compliance"] =
            json!([{"common:approvalOfOverallCompliance": "Fully compliant"}]);
        let mut ret_doc = p1.clone();
        ret_doc["processDataSet"]["modellingAndValidation"]["validation"] =
            json!({"review": [{"@scope": "x"}]});
        strip_scientific_claims(&mut sc_doc, Some(&ret_doc));
        assert!(sc_doc["processDataSet"].get("LCIAResults").is_none());

        // Test build_solved_result_group existing duplicate match & missing retained payload
        let p1_rec = parse_process_record(&p1, p1_id, ver).unwrap();
        let p2_rec = parse_process_record(&p2, p2_id, ver).unwrap();
        let mut recs = BTreeMap::new();
        recs.insert(format!("{p1_id}@{ver}"), p1_rec);
        recs.insert(format!("{p2_id}@{ver}"), p2_rec);
        let insts = extract_process_instances(&model_doc).unwrap();
        let eds = extract_edges(&insts);
        let ident = model_identifier(&model_doc, &Map::new());
        let name_info = normalized_name_info(None, "M");
        let dup_ex = ExistingGroup {
            members: &[
                json!({"type": "primary", "id": m_id, "version": ver}),
                json!({"type": "primary", "id": m_id, "version": ver}),
            ],
            processes: &[],
        };
        assert!(
            build_solved_result_group(
                lifecyclemodel_root(&model_doc),
                &ident,
                &name_info,
                Some("2"),
                m_id,
                ver,
                &insts,
                &eds,
                &recs,
                "sig",
                &Map::new(),
                None,
                Some(&dup_ex)
            )
            .is_err()
        );
        let no_ret_ex = ExistingGroup {
            members: &[json!({"type": "primary", "id": m_id, "version": ver})],
            processes: &[],
        };
        assert!(
            build_solved_result_group(
                lifecyclemodel_root(&model_doc),
                &ident,
                &name_info,
                Some("2"),
                m_id,
                ver,
                &insts,
                &eds,
                &recs,
                "sig",
                &Map::new(),
                None,
                Some(&no_ret_ex)
            )
            .is_err()
        );

        // CLI run_dataset_command dispatch for aggregate + --output
        let req_file = dir.join("cli-brp.json");
        let out_file = dir.join("cli-brp-out.json");
        fs::write(
            &req_file,
            json!({
                "source_model": {"json_ordered": model_doc},
                "projection": {"mode": "all-subproducts"},
                "process_sources": {"process_json_files": [p1_path, p2_path]},
                "semantic_context": {"flow_documents": flow_docs}
            })
            .to_string(),
        )
        .unwrap();
        let mut empty: &[u8] = &[];
        let mut cli_ctx = DatasetCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut empty,
            model_runner: &SystemModelEngineRunner,
            tidas_runner: &mock_tidas,
            http_transport: &http,
        };
        let cli_res = run_dataset_command(
            &[
                "model".to_string(),
                "aggregate".to_string(),
                "--input".to_string(),
                req_file.to_string_lossy().to_string(),
                "--output".to_string(),
                out_file.to_string_lossy().to_string(),
                "--json".to_string(),
            ],
            &mut cli_ctx,
        );
        assert_eq!(cli_res.exit_code, 0, "{}", cli_res.stdout);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn result_group_actions_snapshots_and_recovery_cover_all_branches() {
        let dir = temp_dir("mrg");
        let env = test_env(&dir);
        let ver = "01.00.000";
        let m_id = "11111111-1111-4111-8111-111111111110";
        let p1_id = "11111111-1111-4111-8111-111111111111";
        let prim_id = "11111111-1111-4111-8111-111111111113";
        let old_id = "11111111-1111-4111-8111-111111111114";
        let actor_id = "11111111-1111-4111-8111-111111111119";
        let op_id = "11111111-1111-4111-8111-111111111118";
        let f1_id = "22222222-2222-4222-8222-222222222221";
        let f2_id = "22222222-2222-4222-8222-222222222222";
        let rev = "a".repeat(64);

        // default_result_group_state_dir without HOME/USERPROFILE
        assert!(default_result_group_state_dir(&BTreeMap::new()).ends_with("model-result-groups"));

        // read_objects, canonical_result_references, verify_member_declarations, snapshot_of error paths
        assert!(read_objects(Some(&json!("x")), "f").is_err());
        assert!(read_objects(Some(&json!([1])), "f").is_err());
        assert_eq!(canonical_result_references(&Map::new()).unwrap().len(), 0);
        assert!(canonical_result_references(json!({"json_ordered": {"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"dataSetInformation": {"referenceToResultingProcess": [1]}}}}}).as_object().unwrap()).is_err());

        let mk_snap_model = |refs: Value, submodels: Option<Value>| {
            let mut tg = Map::new();
            if let Some(s) = submodels {
                tg.insert("submodels".to_string(), s);
            }
            json!({
                "id": m_id, "version": ver, "state_code": 0,
                "json_ordered": {"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"dataSetInformation": {"referenceToResultingProcess": refs}}}},
                "json_tg": Value::Object(tg),
            })
        };
        let p_mem = json!({"id": prim_id, "version": ver, "type": "primary"});
        // Legacy single primary without submodels passes
        verify_member_declarations(
            mk_snap_model(json!({"@refObjectId": prim_id, "@version": ver}), None)
                .as_object()
                .unwrap(),
            std::slice::from_ref(&p_mem),
        )
        .unwrap();
        // Missing id/ver in ref, duplicate ref, wrong role, mismatched submodels
        assert!(
            verify_member_declarations(
                mk_snap_model(json!([{}]), Some(json!([])))
                    .as_object()
                    .unwrap(),
                &[]
            )
            .is_err()
        );
        assert!(verify_member_declarations(mk_snap_model(json!([{"@refObjectId": prim_id, "@version": ver}, {"@refObjectId": prim_id, "@version": ver}]), Some(json!([p_mem]))).as_object().unwrap(), std::slice::from_ref(&p_mem)).is_err());
        let alloc_mem = json!({"id": prim_id, "version": ver, "type": "allocated"});
        assert!(
            verify_member_declarations(
                mk_snap_model(
                    json!([{"@refObjectId": prim_id, "@version": ver}]),
                    Some(json!([alloc_mem]))
                )
                .as_object()
                .unwrap(),
                std::slice::from_ref(&alloc_mem)
            )
            .is_err()
        );
        assert!(
            verify_member_declarations(
                mk_snap_model(
                    json!([{"@refObjectId": prim_id, "@version": ver}]),
                    Some(json!([{"id": old_id, "version": ver, "type": "primary"}]))
                )
                .as_object()
                .unwrap(),
                std::slice::from_ref(&p_mem)
            )
            .is_err()
        );

        // snapshot_of errors
        assert!(snapshot_of(json!({"status": "other"}).as_object().unwrap(), m_id, ver).is_err());
        assert!(
            snapshot_of(
                json!({"status": "observed", "snapshot": null})
                    .as_object()
                    .unwrap(),
                m_id,
                ver
            )
            .unwrap()
            .is_none()
        );
        assert!(snapshot_of(json!({"status": "observed", "snapshot": {"model": {"id": "wrong", "version": ver}, "revision": rev, "members": [], "processes": []}}).as_object().unwrap(), m_id, ver).is_err());
        assert!(snapshot_of(json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": [p_mem], "processes": []}}).as_object().unwrap(), m_id, ver).is_err());
        assert!(snapshot_of(json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": [{"id": 1}], "processes": [{}]}}).as_object().unwrap(), m_id, ver).is_err());
        assert!(snapshot_of(json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": [{"id": "bad", "version": ver, "type": "primary"}], "processes": [{"id": "bad", "version": ver}]}}).as_object().unwrap(), m_id, ver).is_err());
        assert!(snapshot_of(json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": [p_mem], "processes": [{"id": prim_id, "version": ver, "model_id": "other", "model_version": ver}]}}).as_object().unwrap(), m_id, ver).is_err());

        // post_result_group error paths
        let http_err = QueueHttp::new(vec![
            Err(AppError::cli("NET", "down", 1)),
            http_json(500, json!({"code": "ERR"})),
            Ok(RawHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: b"not-json".to_vec(),
            }),
            http_json(200, json!({"ok": false})),
        ]);
        for _ in 0..4 {
            assert!(post_result_group("https://x", "k", "t", &json!({}), &http_err).is_err());
        }

        // Helper to run result-group CLI command
        let p1 = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "2", true),
                ex_item("2", "Output", f2_id, ver, "1", false),
            ],
            "1",
        );
        let p1_file = dir.join(format!("{p1_id}_{ver}.json"));
        fs::write(&p1_file, p1.to_string()).unwrap();
        let model_doc = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": {
                        "common:UUID": m_id,
                        "name": {
                            "baseName": [{ "@xml:lang": "en", "#text": "M" }],
                            "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "Std" }],
                            "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "Mix" }],
                        },
                    },
                    "quantitativeReference": { "referenceToReferenceProcess": "1" },
                    "technology": {
                        "processes": {
                            "processInstance": [{
                                "@dataSetInternalID": "1",
                                "@multiplicationFactor": "1",
                                "referenceToProcess": { "@refObjectId": p1_id, "@version": ver },
                                "connections": { "outputExchange": [] }
                            }]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": ver } }
            }
        });
        let flow_docs = vec![valid_flow_doc(f1_id, ver), valid_flow_doc(f2_id, ver)];
        let mock_tidas = MockTidas::default();
        let auth_u = json!({"id": actor_id, "email": "a@example.com", "role": "authenticated"});
        let with_auth = |items: Vec<Result<RawHttpResponse, AppError>>| {
            QueueHttp::with_auth(auth_u.clone(), items)
        };
        let ok_bundle = |v: Value| {
            let mut m = v.as_object().unwrap().clone();
            m.insert("ok".to_string(), json!(true));
            m.insert("protocol".to_string(), json!(PROTOCOL_MODEL_BUNDLE));
            http_json(200, Value::Object(m))
        };

        let run_mrg = |req: Value,
                       tidas: &dyn TidasRunner,
                       tr: &dyn HttpTransport|
         -> Result<(CommandResult, Value), AppError> {
            let mut empty: &[u8] = &[];
            let ctx = DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: None,
                stdin: &mut empty,
                model_runner: &SystemModelEngineRunner,
                tidas_runner: tidas,
                http_transport: tr,
            };
            let mut local = CommandResult::new("dataset model result-group");
            let data = apply_dataset_model_result_group_action(
                req.as_object().unwrap(),
                "-",
                &ctx,
                &mut local,
            )?;
            Ok((local, data))
        };

        // Validation errors: bad uuid/ver, bad action/extra fields, actor/env mismatch, bad recover opId
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": "bad", "version": ver}),
                &mock_tidas,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        assert!(
            run_mrg(
                json!({"action": "bad", "modelId": m_id, "version": ver}),
                &mock_tidas,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver, "extra": 1}),
                &mock_tidas,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        assert!(run_mrg(json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": op_id, "expectedActor": "wrong", "expectedEnvironment": "https://example.supabase.co"}), &mock_tidas, &with_auth(vec![])).is_err());
        assert!(run_mrg(json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": "bad", "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), &mock_tidas, &with_auth(vec![])).is_err());

        // Recover -> unknown, committed_readback_unverified, verified
        let (l_unk, _) = run_mrg(
            json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": op_id, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![ok_bundle(json!({"status": "pending"}))]),
        ).unwrap();
        assert_eq!(l_unk.status, "unknown");

        let (l_unv, _) = run_mrg(
            json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": op_id, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![
                ok_bundle(json!({"status": "committed", "operationId": op_id, "modelId": m_id, "version": ver, "revision": rev, "savedAt": "2027-01-01T00:00:00Z", "members": []})),
                ok_bundle(json!({"status": "observed", "snapshot": null})),
            ]),
        ).unwrap();
        assert_eq!(l_unv.status, "partial");
        assert_eq!(l_unv.outcome, "committed_readback_unverified");

        let snap_existing = json!({
            "revision": rev,
            "members": [
                {"id": m_id, "version": ver, "type": "primary"},
                {"id": old_id, "version": ver, "type": "allocated"},
            ],
            "processes": [
                {"id": m_id, "version": ver, "model_id": m_id, "model_version": ver, "json_ordered": p1},
                {"id": old_id, "version": ver, "model_id": m_id, "model_version": ver, "json_ordered": p1},
            ],
            "model": {
                "id": m_id, "version": ver, "state_code": 0,
                "json_ordered": {"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"dataSetInformation": {"referenceToResultingProcess": {"@refObjectId": m_id, "@version": ver}}}}},
                "json_tg": {
                    "submodels": [
                        {"id": m_id, "version": ver, "type": "primary"},
                        {"id": old_id, "version": ver, "type": "allocated"},
                    ],
                    "xflow": {"nodes": [{"id": "existing-node-1", "x": 123, "data": {"index": "1"}}]}
                }
            }
        });
        let (l_ver, _) = run_mrg(
            json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": op_id, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![
                ok_bundle(json!({"status": "committed", "operationId": op_id, "modelId": m_id, "version": ver, "revision": rev, "savedAt": "2027-01-01T00:00:00Z", "members": snap_existing["members"]})),
                ok_bundle(json!({"status": "observed", "snapshot": snap_existing})),
            ]),
        ).unwrap();
        assert_eq!(l_ver.outcome, "verified");

        // Save: baseline conflict + update preserving existing-node-1 + delete old_id + draft_validation_failed + model identity mismatch + HTTP conflict + transport fallback
        let base_file = dir.join("base.json");
        fs::write(
            &base_file,
            json!({
                "modelId": m_id, "version": ver,
                "expectedActor": actor_id,
                "expectedEnvironment": "https://example.supabase.co",
                "snapshot": snap_existing,
            })
            .to_string(),
        )
        .unwrap();

        let gen_req = json!({
            "source_model": {"json_ordered": model_doc},
            "process_sources": {"process_json_files": [p1_file]},
            "semantic_context": {"flow_documents": flow_docs}
        });
        // Baseline conflict when server snapshot is null
        assert!(run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": base_file, "generation": gen_req, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": null}))]),
        ).is_err());

        // Draft validation failed
        let bad_schema = MockTidas {
            schema_ok: false,
            ..Default::default()
        };
        let (l_dvf, _) = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_req, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &bad_schema,
            &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": null}))]),
        ).unwrap();
        assert_eq!(l_dvf.outcome, "draft_validation_failed");

        // Generated model identity mismatch
        let mut wrong_gen = gen_req.clone();
        wrong_gen["source_model"]["id"] = json!("99999999-9999-4999-8999-999999999999");
        assert!(run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": wrong_gen, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": null}))]),
        ).is_err());

        // Save update with baseline -> HTTP 409 conflict allowlist
        let conf_err = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": base_file, "generation": gen_req, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![
                ok_bundle(json!({"status": "observed", "snapshot": snap_existing})),
                http_json(409, json!({"code": "MODEL_BUNDLE_CONFLICT"})),
            ]),
        ).unwrap_err();
        assert_eq!(conf_err.code, "MODEL_BUNDLE_CONFLICT");

        // Save update with baseline -> transport error -> fallback recover -> unknown (with recoveryFile nextAction!)
        let (l_fb_unk, _) = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": base_file, "generation": gen_req, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            &mock_tidas,
            &with_auth(vec![
                ok_bundle(json!({"status": "observed", "snapshot": snap_existing})),
                Err(AppError::cli("NET", "timeout", 1)),
                Err(AppError::cli("NET", "still down", 1)),
            ]),
        ).unwrap();
        assert_eq!(l_fb_unk.status, "unknown");
        assert_eq!(l_fb_unk.next_actions.len(), 1);

        // Full CLI dispatch for result-group inspect
        let mrg_in = dir.join("mrg-cli.json");
        fs::write(
            &mrg_in,
            json!({"action": "inspect", "modelId": m_id, "version": ver}).to_string(),
        )
        .unwrap();
        let http_cli = with_auth(vec![ok_bundle(
            json!({"status": "observed", "snapshot": null}),
        )]);
        let mut empty: &[u8] = &[];
        let mut cli_ctx = DatasetCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut empty,
            model_runner: &SystemModelEngineRunner,
            tidas_runner: &mock_tidas,
            http_transport: &http_cli,
        };
        let cli_out = run_dataset_command(
            &[
                "model".to_string(),
                "result-group".to_string(),
                "--input".to_string(),
                mrg_in.to_string_lossy().to_string(),
                "--json".to_string(),
            ],
            &mut cli_ctx,
        );
        assert_eq!(cli_out.exit_code, 0, "{}", cli_out.stdout);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_result_final_coverage_sweep() {
        let dir = temp_dir("mr-cov");
        let env = test_env(&dir);
        let m_id = "11111111-1111-4111-8111-111111111191";
        let p1_id = "22222222-2222-4222-8222-222222222291";
        let p2_id = "33333333-3333-4333-8333-333333333391";
        let f1_id = "44444444-4444-4444-8444-444444444491";
        let f2_id = "55555555-5555-4555-8555-555555555591";
        let f3_id = "66666666-6666-4666-8666-666666666691";
        let f4_id = "77777777-7777-4777-8777-777777777791";
        let actor_id = "88888888-8888-4888-8888-888888888891";
        let ver = "01.00.000";
        let rev = "a".repeat(64);

        // 1. Direct helper edges: ExchangeDirection::Input::as_upper, CalculationIssue::to_json (all fields),
        //    parse_perc_fraction(None), unwrap_dataset_payload({json_ordered}), quantize tie-break [1/3,1/3,1/3],
        //    ensure_obj_mut, strip_scientific_claims non-array/non-object compliance, materialize_result_process valid URI
        assert_eq!(ExchangeDirection::Input.as_upper(), "INPUT");
        let full_iss = CalculationIssue {
            code: "X",
            allocation_reason: Some("R"),
            instance_index: Some("1".to_string()),
            node_id: Some("n1".to_string()),
            flow_id: Some("f1".to_string()),
            exchange_internal_id: Some("e1".to_string()),
            edge_id: Some("ed1".to_string()),
        }
        .to_json();
        assert_eq!(full_iss["edgeId"], "ed1");
        assert_eq!(parse_perc_fraction(None), None);
        assert_eq!(
            unwrap_dataset_payload(json!({"json_ordered": {"a": 1}}).as_object().unwrap()),
            json!({"a": 1})
        );
        // Equal fractional remainders tie-break in reconcile_resulting_allocations
        let tie_proc = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                ex_item("2", "Output", f2_id, ver, "1", false),
                json!({
                    "@dataSetInternalID": "3",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "1",
                    "referenceToFlowDataSet": { "@refObjectId": f3_id, "@version": ver },
                    "allocations": {
                        "allocation": [
                            { "@internalReferenceToCoProduct": "1", "@allocatedFraction": "50" },
                            { "@internalReferenceToCoProduct": "2", "@allocatedFraction": "50" }
                        ]
                    }
                }),
            ],
            "1",
        );
        let tie_p_path = dir.join("p_tie.json");
        fs::write(&tie_p_path, tie_proc.to_string()).unwrap();
        let mut minimal_proc = json!({
            "processDataSet": {
                "administrativeInformation": {
                    "publicationAndOwnership": {
                        "common:permanentDataSetURI": format!("https://lcdn.tiangong.earth/datasetdetail/process.xhtml?uuid={p1_id}&version={ver}")
                    }
                },
                "modellingAndValidation": {
                    "complianceDeclarations": { "compliance": "weird-scalar" }
                }
            }
        });
        strip_scientific_claims(&mut minimal_proc, None);
        let mat_min = materialize_result_process(
            &minimal_proc,
            vec![],
            "1",
            &ResultIdentity {
                source_model: Some(
                    json!({
                        "lifeCycleModelInformation": { "dataSetInformation": { "common:generalComment": [{"@xml:lang":"en","#text":"c"}] } },
                        "modellingAndValidation": { "dataSourcesTreatmentEtc": { "useAdviceForDataSet": [{"@xml:lang":"en","#text":"u"}] } },
                        "administrativeInformation": {
                            "common:commissionerAndGoal": { "common:intendedApplications": [{"@xml:lang":"en","#text":"a"}] },
                            "publicationAndOwnership": { "common:copyright": "false" }
                        }
                    })
                    .as_object()
                    .unwrap(),
                ),
                retained_source: false,
                source_model_id: m_id,
                source_model_version: ver,
                source_model_name_info: &json!({}),
                process_id: p1_id,
                process_version: ver,
                role: "secondary",
                projection_signature: "sig",
                process_instances: &[],
                edges: &[],
                metadata_overrides: &Map::new(),
                attach_graph_snapshot_uri: None,
            },
        );
        assert!(
            mat_min["processDataSet"]["administrativeInformation"]["publicationAndOwnership"]["common:permanentDataSetURI"]
                .as_str()
                .unwrap()
                .contains(p1_id)
        );
        assert!(parse_process_record(&json!({}), p1_id, ver).is_err());

        // 2. Multi-product upstream coproduct -> downstream reference process: exercises
        //    all-subproducts allocated provider materialization, secondary group, negative input amount,
        //    existing_submodel finalId preservation, and save with xflow edge remapping!
        let p_up = valid_process_doc(
            p1_id,
            ver,
            vec![
                json!({
                    "@dataSetInternalID": "1",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "1",
                    "quantitativeReference": true,
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f1_id, "@version": ver, "@uri": format!("../flows/{f1_id}.xml"), "common:shortDescription": [{"@xml:lang": "en", "#text": "CoA"}] },
                    "allocations": { "allocation": { "@allocatedFraction": "60" } }
                }),
                json!({
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "2",
                    "resultingAmount": "2",
                    "quantitativeReference": false,
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f2_id, "@version": ver, "@uri": format!("../flows/{f2_id}.xml"), "common:shortDescription": [{"@xml:lang": "en", "#text": "CoB"}] },
                    "allocations": { "allocation": { "@allocatedFraction": "40" } }
                }),
                ex_item("3", "Input", f4_id, ver, "5", false),
            ],
            "1",
        );
        let p_dn = valid_process_doc(
            p2_id,
            ver,
            vec![
                ex_item("1", "Output", f3_id, ver, "1", true),
                ex_item("2", "Input", f1_id, ver, "0.5", false),
            ],
            "1",
        );
        let p_up_path = dir.join("p_up.json");
        let p_dn_path = dir.join("p_dn.json");
        fs::write(&p_up_path, p_up.to_string()).unwrap();
        fs::write(&p_dn_path, p_dn.to_string()).unwrap();
        let flow_docs = vec![
            valid_flow_doc(f1_id, ver),
            valid_flow_doc(f2_id, ver),
            valid_flow_doc(f3_id, ver),
            valid_flow_doc(f4_id, ver),
        ];
        let model_cop = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": {
                        "common:UUID": m_id,
                        "name": { "baseName": [{"@xml:lang": "en", "#text": "CopModel"}] }
                    },
                    "quantitativeReference": { "referenceToReferenceProcess": "2" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                {
                                    "@dataSetInternalID": "1",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@type": "process data set", "@refObjectId": p1_id, "@version": ver },
                                    "connections": {
                                        "outputExchange": [{
                                            "@flowUUID": f1_id,
                                            "@version": ver,
                                            "downstreamProcess": { "@id": "2", "@flowUUID": f1_id, "@version": ver }
                                        }]
                                    }
                                },
                                {
                                    "@dataSetInternalID": "2",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@type": "process data set", "@refObjectId": p2_id, "@version": ver }
                                }
                            ]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": ver } }
            }
        });

        let mock_tidas = MockTidas::default();
        assert!(crate::tidas_exec::TidasRunner::run(&mock_tidas, "", &[], &dir, &env).is_ok());
        let http_empty = QueueHttp::new(vec![]);
        let run_brp = |req: Value,
                       tidas: &dyn TidasRunner,
                       tr: &dyn HttpTransport|
         -> Result<Value, AppError> {
            let mut empty: &[u8] = &[];
            let ctx = DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: None,
                stdin: &mut empty,
                model_runner: &SystemModelEngineRunner,
                tidas_runner: tidas,
                http_transport: tr,
            };
            let mut local = CommandResult::new("dataset model build-resulting-process");
            apply_dataset_model_build_resulting_process_action(
                req.as_object().unwrap(),
                "-",
                &ctx,
                &mut local,
            )
        };

        let all_res = run_brp(
            json!({
                "source_model": { "json_ordered": model_cop },
                "projection": { "mode": "all-subproducts" },
                "process_sources": { "process_json_files": [p_up_path.clone(), p_dn_path.clone()] },
                "semantic_context": { "flow_documents": flow_docs.clone() }
            }),
            &mock_tidas,
            &http_empty,
        )
        .unwrap();
        let projs = all_res["bundle"]["projected_processes"].as_array().unwrap();
        assert!(projs.iter().any(|p| p["role"] == "allocated"));
        assert!(projs.iter().any(|p| p["role"] == "secondary"));

        // Model calculation failure in all-subproducts -> rg_fail
        let mut model_sing = model_cop.clone();
        model_sing["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"][1]["connections"] = json!({
            "outputExchange": [{ "@flowUUID": f1_id, "downstreamProcess": { "@id": "1", "@flowUUID": f1_id } }]
        });
        let p_bad_loop = valid_process_doc(
            p2_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                ex_item("2", "Input", f1_id, ver, "1", false),
            ],
            "1",
        );
        let p_loop_path = dir.join("p_loop.json");
        fs::write(&p_loop_path, p_bad_loop.to_string()).unwrap();
        let mut m_loop = model_cop.clone();
        m_loop["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([{
            "@dataSetInternalID": "2", "@multiplicationFactor": "1",
            "referenceToProcess": { "@refObjectId": p2_id, "@version": ver },
            "connections": { "outputExchange": [{ "@flowUUID": f1_id, "downstreamProcess": { "@id": "2", "@flowUUID": f1_id } }] }
        }]);
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_loop },
                    "projection": { "mode": "all-subproducts" },
                    "process_sources": { "process_json_files": [p_loop_path] }
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );

        // Primary-only: non-finite scaled amount, zero allocated group basis (+1 and -1), competing edges on shared `to`,
        // remote lookup dedupe when two instances reference the same process, and process without flow_uuid/direction
        let p_huge = valid_process_doc(
            p2_id,
            ver,
            vec![ex_item("1", "Output", f3_id, ver, "1e308", true)],
            "1",
        );
        let p_huge_path = dir.join("p_huge.json");
        fs::write(&p_huge_path, p_huge.to_string()).unwrap();
        let mut m_huge = model_cop.clone();
        m_huge["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([{
            "@dataSetInternalID": "2", "@multiplicationFactor": "10",
            "referenceToProcess": { "@refObjectId": p2_id, "@version": ver }
        }]);
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_huge },
                    "process_sources": { "process_json_files": [p_huge_path] }
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        // Zero allocated group basis (+2 allocated + -2 unallocated in same flow/direction group)
        let p_zgrp = valid_process_doc(
            p2_id,
            ver,
            vec![
                ex_item("1", "Output", f3_id, ver, "1", true),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Output", "meanAmount": "2", "resultingAmount": "2",
                    "referenceToFlowDataSet": { "@refObjectId": f2_id, "@version": ver },
                    "allocations": { "allocation": [{ "@internalReferenceToCoProduct": "1", "@allocatedFraction": "100" }] }
                }),
                ex_item("3", "Output", f2_id, ver, "-2", false),
                json!({ "@dataSetInternalID": "4", "exchangeDirection": "Other" }), // skipped missing flow/dir
            ],
            "1",
        );
        let p_zgrp_path = dir.join("p_zgrp.json");
        fs::write(&p_zgrp_path, p_zgrp.to_string()).unwrap();
        let mut m_one = model_cop.clone();
        m_one["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([{
            "@dataSetInternalID": "2", "@multiplicationFactor": "1",
            "referenceToProcess": { "@refObjectId": p2_id, "@version": ver }
        }]);
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_one },
                    "process_sources": { "process_json_files": [p_zgrp_path] }
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        // Run tie_proc (50/50 exact same remainder 0.0 -> exercises tie-breaker `.then_with`)
        let mut m_tie = model_cop.clone();
        m_tie["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["quantitativeReference"]["referenceToReferenceProcess"] =
            json!("1");
        m_tie["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([{
            "@dataSetInternalID": "1", "@multiplicationFactor": "1",
            "referenceToProcess": { "@refObjectId": p1_id, "@version": ver }
        }]);
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_tie },
                    "process_sources": { "process_json_files": [tie_p_path] }
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_ok()
        );

        // Competing edges sharing the same `to` instance + same flow
        let mut m_comp = model_cop.clone();
        m_comp["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"] = json!([
            { "@dataSetInternalID": "1", "@multiplicationFactor": "1", "referenceToProcess": { "@refObjectId": p1_id, "@version": ver }, "connections": { "outputExchange": [{ "@flowUUID": f1_id, "downstreamProcess": { "@id": "2", "@flowUUID": f1_id } }] } },
            { "@dataSetInternalID": "3", "@multiplicationFactor": "1", "referenceToProcess": { "@refObjectId": p1_id, "@version": ver }, "connections": { "outputExchange": [{ "@flowUUID": f1_id, "downstreamProcess": { "@id": "2", "@flowUUID": f1_id } }] } },
            { "@dataSetInternalID": "2", "@multiplicationFactor": "1", "referenceToProcess": { "@refObjectId": p2_id, "@version": ver } }
        ]);
        let auth_u = json!({"id": actor_id, "role": "authenticated", "email": "a@b.c"});
        let http_dedupe = QueueHttp::with_auth(
            auth_u.clone(),
            vec![
                http_json(200, json!([{"id": p1_id, "version": ver, "json": p_up}])),
                http_json(200, json!([{"id": p2_id, "version": ver, "json": p_dn}])),
            ],
        );
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_comp },
                    "process_sources": { "allow_remote_lookup": true }
                }),
                &mock_tidas,
                &http_dedupe,
            )
            .is_err()
        );

        // 3. result-group save: create (current == None), update (with xflow edge remapping + retained member
        //    matching finalId -> "update" + committed_readback_unverified with recoveryFile),
        //    conflict when current.is_some() with baseline: null, and offline / missing-field errors!
        let ok_bundle = |mut body: Value| {
            let m = body.as_object_mut().unwrap();
            m.insert("ok".to_string(), json!(true));
            m.insert("protocol".to_string(), json!(PROTOCOL_MODEL_BUNDLE));
            http_json(200, body)
        };
        let with_auth = |resps: Vec<Result<RawHttpResponse, AppError>>| {
            QueueHttp::with_auth(auth_u.clone(), resps)
        };
        let run_mrg = |req: Value,
                       offline: bool,
                       tr: &dyn HttpTransport|
         -> Result<(CommandResult, Value), AppError> {
            let mut empty: &[u8] = &[];
            let ctx = DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline,
                is_windows: false,
                package_root: None,
                stdin: &mut empty,
                model_runner: &SystemModelEngineRunner,
                tidas_runner: &mock_tidas,
                http_transport: tr,
            };
            let mut local = CommandResult::new("dataset model result-group");
            let v = apply_dataset_model_result_group_action(
                req.as_object().unwrap(),
                "-",
                &ctx,
                &mut local,
            )?;
            Ok((local, v))
        };

        let gen_cop = json!({
            "source_model": { "json_ordered": model_cop },
            "process_sources": { "process_json_files": [p_up_path, p_dn_path] },
            "semantic_context": { "flow_documents": flow_docs }
        });
        // Offline error + missing modelId/version/operationId/generation + snapshot error arms
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver}),
                true,
                &http_empty
            )
            .is_err()
        );
        assert!(run_mrg(json!({"action": "inspect"}), false, &http_empty).is_err());
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id}),
                false,
                &http_empty
            )
            .is_err()
        );
        assert!(run_mrg(json!({"action": "recover", "modelId": m_id, "version": ver, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), false, &with_auth(vec![])).is_err());
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver}),
                false,
                &with_auth(vec![ok_bundle(
                    json!({"status": "observed", "snapshot": {"model": null}})
                )])
            )
            .is_err()
        );

        // Save create (current == None) -> verified? No, test committed_readback_unverified WITH recoveryFile!
        let (l_unv, v_unv) = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            false,
            &with_auth(vec![
                ok_bundle(json!({"status": "observed", "snapshot": null})),
                ok_bundle(json!({"status": "committed", "operationId": "00000000-0000-4000-8000-000000000000", "modelId": m_id, "version": ver, "revision": rev, "members": []})),
            ]),
        )
        .unwrap();
        assert_eq!(l_unv.outcome, "unknown");
        assert!(v_unv["recoveryFile"].is_string());

        // Save create when server already has snapshot -> MODEL_BUNDLE_CONFLICT
        let existing_members: Vec<Value> = projs
            .iter()
            .map(|p| {
                json!({
                    "id": p["id"],
                    "version": p["version"],
                    "type": p["role"],
                    "finalId": p["finalId"]
                })
            })
            .collect();
        let existing_procs: Vec<Value> = projs
            .iter()
            .map(|p| {
                json!({
                    "id": p["id"],
                    "version": p["version"],
                    "model_id": m_id,
                    "model_version": ver,
                    "json_ordered": p["json_ordered"]
                })
            })
            .collect();
        let model_existing = json!({
            "id": m_id,
            "version": ver,
            "state_code": 0,
            "json_ordered": all_res["bundle"]["model_candidate"].clone(),
            "json_tg": {
                "submodels": existing_members,
                "xflow": {
                    "nodes": [
                        { "id": "preserved-node-1", "x": 10, "y": 20, "data": { "index": "1" } },
                        { "id": "preserved-node-2", "x": 30, "y": 40, "data": { "index": "2" } }
                    ],
                    "edges": []
                }
            }
        });
        let snap_cop = json!({
            "revision": rev,
            "model": model_existing,
            "members": existing_members,
            "processes": existing_procs
        });
        let conflict_exists = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            false,
            &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": snap_cop}))]),
        )
        .unwrap_err();
        assert_eq!(conflict_exists.code, "MODEL_BUNDLE_CONFLICT");

        // Save update WITH baseline + preserved members ("update" op + finalId match) + xflow edge remapping!
        let base_cop = dir.join("base-cop.json");
        fs::write(
            &base_cop,
            json!({
                "modelId": m_id, "version": ver,
                "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co",
                "snapshot": snap_cop
            })
            .to_string(),
        )
        .unwrap();
        let http_upd = with_auth(vec![
            ok_bundle(json!({"status": "observed", "snapshot": snap_cop})),
            http_json(409, json!({"code": "MODEL_BUNDLE_CONFLICT"})),
        ]);
        let upd_err = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": base_cop, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            false,
            &http_upd,
        )
        .unwrap_err();
        assert_eq!(upd_err.code, "MODEL_BUNDLE_CONFLICT");
        // Also verify canonical_result_references empty-path branch
        assert!(canonical_result_references(&Map::new()).unwrap().is_empty());

        // 4. Exhaustive remaining branch sweep for 100.00% LLVM Regions/Functions/Lines:
        //    - json_deep_equal mismatch, CalculationIssue::new empty to_json, QueueHttp empty
        assert!(!json_deep_equal(&json!([1]), &json!([2])));
        assert!(!json_deep_equal(&json!({"a": 1}), &json!({"a": 2})));
        assert!(!json_deep_equal(&json!(1), &json!("1")));
        assert_eq!(
            CalculationIssue::new("EMPTY").to_json(),
            json!({"code": "EMPTY"})
        );
        assert!(
            http_empty
                .request_raw(
                    "GET",
                    "https://example.supabase.co",
                    &[],
                    None,
                    HttpRequestOptions::default()
                )
                .is_err()
        );

        //    - compile_model: INVALID_ALLOCATION with node_id, non-ref instance without ref_exchange_id,
        //      and duplicate (supplier_col, view.column_index) entry accumulation via 2 flows
        let inv_alloc = compile_model(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![
                KernelInstanceInput {
                    instance_index: "1".to_string(),
                    node_id: Some("n1".to_string()),
                    process_id: p1_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: Some("1".to_string()),
                    exchanges: vec![KernelExchange {
                        internal_id: "1".to_string(),
                        direction: ExchangeDirection::Output,
                        flow_id: f1_id.to_string(),
                        amount: Some(1.0),
                        allocations: Some(
                            json!({"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "bad"}]}),
                        ),
                        raw: json!({}),
                    }],
                    connections: vec![],
                },
                KernelInstanceInput {
                    instance_index: "2".to_string(),
                    node_id: None,
                    process_id: p2_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: None,
                    exchanges: vec![KernelExchange {
                        internal_id: "1".to_string(),
                        direction: ExchangeDirection::Output,
                        flow_id: f2_id.to_string(),
                        amount: Some(1.0),
                        allocations: None,
                        raw: json!({}),
                    }],
                    connections: vec![],
                },
            ],
        });
        assert!(inv_alloc.is_err());
        let dup_pair = compile_model(&KernelPayload {
            ref_instance_index: "2".to_string(),
            target_amount: 1.0,
            instances: vec![
                KernelInstanceInput {
                    instance_index: "1".to_string(),
                    node_id: None,
                    process_id: p1_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: Some("1".to_string()),
                    exchanges: vec![KernelExchange {
                        internal_id: "1".to_string(),
                        direction: ExchangeDirection::Output,
                        flow_id: f1_id.to_string(),
                        amount: Some(1.0),
                        allocations: None,
                        raw: json!({}),
                    }],
                    connections: vec![
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: f1_id.to_string(),
                            input_flow_id: f1_id.to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-a".to_string(),
                        },
                        KernelConnection {
                            upstream_index: "1".to_string(),
                            downstream_index: "2".to_string(),
                            output_flow_id: f1_id.to_string(),
                            input_flow_id: f2_id.to_string(),
                            output_flow_version: None,
                            input_flow_version: None,
                            edge_id: "e-b".to_string(),
                        },
                    ],
                },
                KernelInstanceInput {
                    instance_index: "2".to_string(),
                    node_id: None,
                    process_id: p2_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: Some("1".to_string()),
                    exchanges: vec![
                        KernelExchange {
                            internal_id: "1".to_string(),
                            direction: ExchangeDirection::Output,
                            flow_id: f3_id.to_string(),
                            amount: Some(1.0),
                            allocations: None,
                            raw: json!({}),
                        },
                        KernelExchange {
                            internal_id: "2".to_string(),
                            direction: ExchangeDirection::Input,
                            flow_id: f1_id.to_string(),
                            amount: Some(0.5),
                            allocations: None,
                            raw: json!({}),
                        },
                        KernelExchange {
                            internal_id: "3".to_string(),
                            direction: ExchangeDirection::Input,
                            flow_id: f2_id.to_string(),
                            amount: Some(0.5),
                            allocations: None,
                            raw: json!({}),
                        },
                    ],
                    connections: vec![],
                },
            ],
        });
        assert!(dup_pair.is_ok());

        //    - model_identity fallback @version inside dataSetInformation + invalid multiplicationFactor
        let m_di_ver = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": m_id, "@version": ver },
                    "quantitativeReference": { "referenceToReferenceProcess": "inst-a" },
                    "technology": {
                        "processes": {
                            "processInstance": [{
                                "@dataSetInternalID": "inst-a",
                                "@multiplicationFactor": "not-a-num",
                                "referenceToProcess": { "@refObjectId": p1_id, "@version": ver }
                            }]
                        }
                    }
                }
            }
        });
        assert!(extract_process_instances(&m_di_ver).is_err());

        //    - parse_process_record errors (bad meanAmount, bad ref meanAmount) & resultingAmount fallback
        let p_bad_amt = valid_process_doc(
            p1_id,
            ver,
            vec![ex_item("1", "Output", f1_id, ver, "bad", true)],
            "1",
        );
        assert!(parse_process_record(&p_bad_amt, p1_id, ver).is_err());
        let p_res_amt = valid_process_doc(
            p1_id,
            ver,
            vec![json!({
                "@dataSetInternalID": "1",
                "exchangeDirection": "Output",
                "resultingAmount": "2",
                "quantitativeReference": true,
                "referenceToFlowDataSet": { "id": f1_id, "version": ver }
            })],
            "1",
        );
        assert!(parse_process_record(&p_res_amt, p1_id, ver).is_ok());
        assert_eq!(
            reference_to_resulting_process(&json!({
                "lifeCycleModelDataSet": {
                    "lifeCycleModelInformation": {
                        "dataSetInformation": { "referenceToResultingProcess": { "id": p1_id, "version": ver } }
                    }
                }
            })),
            (Some(p1_id.to_string()), Some(ver.to_string()))
        );
        assert_eq!(
            reference_process_instance_id(&json!({
                "lifeCycleModelDataSet": {
                    "lifeCycleModelInformation": {
                        "quantitativeReference": { "referenceToReferenceProcess": { "id": "1" } }
                    }
                }
            }))
            .unwrap(),
            Some("1".to_string())
        );

        //    - load_source_model & stage_model_processes error branches
        assert!(resolve_request_file(Some(&json!(123)), "-", &dir).is_err());
        for bad_brp in [
            json!({"source_model": {"json_ordered": {}}, "process_sources": {}}),
            json!({"source_model": {"remote": "bad"}, "process_sources": {}}),
            json!({"source_model": {"remote": {}}, "process_sources": {}}),
            json!({"source_model": {"remote": {"id": m_id}}, "process_sources": {}}),
            json!({"source_model": {"json_ordered": model_cop}}),
            json!({"source_model": {"json_ordered": m_di_ver}, "process_sources": {}}),
        ] {
            assert!(run_brp(bad_brp, &mock_tidas, &http_empty).is_err());
        }
        let empty_obj_file = dir.join("empty-obj.json");
        fs::write(&empty_obj_file, "{}").unwrap();
        let bad_cat_item = dir.join("bad-cat-item.json");
        fs::write(&bad_cat_item, "[123]").unwrap();
        let bad_cat_file = dir.join("bad-cat-file.json");
        fs::write(
            &bad_cat_file,
            json!([{"file": "missing-in-cat.json"}]).to_string(),
        )
        .unwrap();
        let bad_cat_content = dir.join("bad-cat-content.json");
        fs::write(&bad_cat_content, json!([{"content": {}}]).to_string()).unwrap();
        let bad_pdir = dir.join("bad-pdir");
        fs::create_dir_all(&bad_pdir).unwrap();
        fs::write(bad_pdir.join("x.json"), "{}").unwrap();
        for bad_src in [
            json!({"source_model": {"json_ordered_path": empty_obj_file}, "process_sources": {}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_json_files": [123]}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_json_files": [empty_obj_file]}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_json_dirs": [123]}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_json_dirs": [bad_pdir]}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_catalog_path": 123}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_catalog_path": bad_cat_item}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_catalog_path": bad_cat_file}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"process_catalog_path": bad_cat_content}}),
            json!({"source_model": {"remote": {"id": m_id, "version": ver}}, "process_sources": {}}),
            json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"allow_remote_lookup": true}}),
        ] {
            assert!(run_brp(bad_src, &mock_tidas, &http_empty).is_err());
        }
        // Remote fetch returning invalid process content -> stage_one err at L2562
        let http_bad_proc = QueueHttp::with_auth(
            auth_u.clone(),
            vec![http_json(
                200,
                json!([{"id": p1_id, "version": ver, "json": {"processDataSet": {}}, "json_ordered": {"processDataSet": {}}}]),
            )],
        );
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": model_cop}, "process_sources": {"allow_remote_lookup": true}}),
                &mock_tidas,
                &http_bad_proc,
            )
            .is_err()
        );

        //    - primary-only errors: bad ref_instance_id, non-numeric exchange amount, conflict mean/resulting,
        //      allocation fractions not summing to 100, resultingAmount fallback, tidas failure in semantics/validate
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": model_cop},
                    "projection": {"reference_process_instance_id": "999"},
                    "process_sources": {"process_json_files": [p_up_path.clone(), p_dn_path.clone()]}
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        let p_bad_amt_path = dir.join("p_bad_amt.json");
        fs::write(&p_bad_amt_path, p_bad_amt.to_string()).unwrap();
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": m_tie},
                    "process_sources": {"process_json_files": [p_bad_amt_path]}
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        let p_conflict_amt = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                json!({
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "2",
                    "referenceToFlowDataSet": { "@refObjectId": f2_id, "@version": ver },
                    "allocations": { "allocation": [{ "@internalReferenceToCoProduct": "1", "@allocatedFraction": "100" }] }
                }),
            ],
            "1",
        );
        let p_conf_path = dir.join("p_conf.json");
        fs::write(&p_conf_path, p_conflict_amt.to_string()).unwrap();
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": m_tie},
                    "process_sources": {"process_json_files": [p_conf_path]}
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        let p_bad_sum = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                json!({
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "1",
                    "referenceToFlowDataSet": { "@refObjectId": f2_id, "@version": ver },
                    "allocations": { "allocation": [{ "@internalReferenceToCoProduct": "1", "@allocatedFraction": "50" }] }
                }),
            ],
            "1",
        );
        let p_bsum_path = dir.join("p_bsum.json");
        fs::write(&p_bsum_path, p_bad_sum.to_string()).unwrap();
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": m_tie},
                    "process_sources": {"process_json_files": [p_bsum_path]}
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );

        //    - all-subproducts extras: non-integer ref_instance_index ("inst-a"), outputExchange without @version,
        //      @refObjectId on downstreamProcess, missing input @flowUUID fallback, missing meanAmount (None -> NaN),
        //      missing classificationInformation & shortDescription, target_amount override, file:// attach_graph_snapshot_uri,
        //      annual_volume authoring issue allowed in draft_ready, unresolved flow_reference_names -> qual_status "unresolved",
        //      and MockTidas sem_status_pass: false in validate_document_bundle!
        let mut p_min_up = valid_process_doc(
            p1_id,
            ver,
            vec![
                json!({
                    "@dataSetInternalID": "1", "exchangeDirection": "Output", "meanAmount": "1", "quantitativeReference": true,
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f1_id, "@version": ver },
                    "allocations": { "allocation": { "@allocatedFraction": "60" } }
                }),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Output", "meanAmount": "1", "quantitativeReference": false,
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f2_id, "@version": ver },
                    "allocations": { "allocation": { "@allocatedFraction": "40" } }
                }),
            ],
            "1",
        );
        p_min_up["processDataSet"]["processInformation"]["dataSetInformation"]
            .as_object_mut()
            .unwrap()
            .shift_remove("classificationInformation");
        p_min_up["processDataSet"]["processInformation"]["dataSetInformation"]["name"]
            .as_object_mut()
            .unwrap()
            .shift_remove("baseName");
        p_min_up["processDataSet"]["modellingAndValidation"]["dataSourcesTreatmentAndRepresentativeness"]
            ["annualSupplyOrProductionVolume"] = json!([{"@xml:lang": "en", "#text": "100 kg"}]);
        let mut p_min_dn = valid_process_doc(
            p2_id,
            ver,
            vec![
                json!({
                    "@dataSetInternalID": "1", "exchangeDirection": "Output", "meanAmount": "1", "quantitativeReference": true,
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f3_id, "@version": ver }
                }),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Input", "meanAmount": "0.5",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": f1_id, "@version": ver }
                }),
            ],
            "1",
        );
        p_min_dn["processDataSet"]["processInformation"]["dataSetInformation"]
            .as_object_mut()
            .unwrap()
            .shift_remove("classificationInformation");
        p_min_dn["processDataSet"]["modellingAndValidation"]["dataSourcesTreatmentAndRepresentativeness"]
            ["annualSupplyOrProductionVolume"] = json!([{"@xml:lang": "en", "#text": "100 kg"}]);
        let p_min_up_path = dir.join("p_min_up.json");
        let p_min_dn_path = dir.join("p_min_dn.json");
        fs::write(&p_min_up_path, p_min_up.to_string()).unwrap();
        fs::write(&p_min_dn_path, p_min_dn.to_string()).unwrap();
        let m_str_ref = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": m_id, "name": {} },
                    "quantitativeReference": { "referenceToReferenceProcess": "inst-b" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                {
                                    "@dataSetInternalID": "inst-a",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@refObjectId": p1_id, "@version": ver },
                                    "connections": {
                                        "outputExchange": [{
                                            "@flowUUID": f1_id,
                                            "downstreamProcess": { "@refObjectId": "inst-b" }
                                        }]
                                    }
                                },
                                {
                                    "@dataSetInternalID": "inst-b",
                                    "@multiplicationFactor": "1",
                                    "referenceToProcess": { "@refObjectId": p2_id, "@version": ver }
                                }
                            ]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": ver } }
            }
        });
        let all_min = run_brp(
            json!({
                "source_model": { "json_ordered": m_str_ref },
                "projection": {
                    "mode": "all-subproducts",
                    "target_amount": 2.0,
                    "attach_graph_snapshot_uri": format!("file://{}", dir.join("g.json").display())
                },
                "process_sources": { "process_json_files": [p_min_up_path, p_min_dn_path] }
            }),
            &mock_tidas,
            &http_empty,
        )
        .unwrap();
        assert_eq!(all_min["qualification"]["draft_ready"], true);

        // Unresolved flow_reference_names -> qual_status "unresolved" via ok == true && flow_reference_names != failed
        let flow_unres_tidas = MockTidas {
            flow_complete: false,
            ..Default::default()
        };
        let res_flow_unres = run_brp(
            json!({
                "source_model": { "json_ordered": m_one },
                "process_sources": { "process_json_files": [p_dn_path.clone()] }
            }),
            &flow_unres_tidas,
            &http_empty,
        )
        .unwrap();
        assert_eq!(res_flow_unres["qualification"]["status"], "unresolved");
        // Test sem_status_pass: false inside validate_document_bundle
        let bad_sem_tidas = MockTidas {
            sem_status_pass: false,
            ..Default::default()
        };
        let res_bad_sem = run_brp(
            json!({
                "source_model": { "json_ordered": m_one },
                "process_sources": { "process_json_files": [p_dn_path.clone()] }
            }),
            &bad_sem_tidas,
            &http_empty,
        )
        .unwrap();
        assert_eq!(res_bad_sem["qualification"]["status"], "failed");
        // None amount in all-subproducts -> NaN -> INVALID_EXCHANGE_AMOUNT
        let mut p_no_amt = p_dn.clone();
        p_no_amt["processDataSet"]["exchanges"]["exchange"][1]
            .as_object_mut()
            .unwrap()
            .shift_remove("meanAmount");
        p_no_amt["processDataSet"]["exchanges"]["exchange"][1]
            .as_object_mut()
            .unwrap()
            .shift_remove("resultingAmount");
        let p_no_amt_path = dir.join("p_no_amt.json");
        fs::write(&p_no_amt_path, p_no_amt.to_string()).unwrap();
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_one },
                    "projection": { "mode": "all-subproducts" },
                    "process_sources": { "process_json_files": [p_no_amt_path] }
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        // Failing TidasRunner propagates through primary-only & all-subproducts
        struct ErrTidas;
        impl TidasRunner for ErrTidas {
            fn run(
                &self,
                _e: &str,
                _a: &[String],
                _c: &Path,
                _env: &BTreeMap<String, String>,
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("E", "e", 1))
            }
            fn run_with_stdin(
                &self,
                _e: &str,
                _a: &[String],
                _c: &Path,
                _env: &BTreeMap<String, String>,
                _s: &[u8],
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("E", "e", 1))
            }
        }
        assert!(ErrTidas.run("", &[], &dir, &env).is_err());
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_tie },
                    "process_sources": { "process_json_files": [p_dn_path.clone()] }
                }),
                &ErrTidas,
                &http_empty,
            )
            .is_err()
        );
        assert!(
            run_brp(
                json!({
                    "source_model": { "json_ordered": m_one },
                    "projection": { "mode": "all-subproducts" },
                    "process_sources": { "process_json_files": [p_dn_path.clone()] }
                }),
                &ErrTidas,
                &http_empty,
            )
            .is_err()
        );

        //    - result-group remaining branches: canonical_result_references non-object, verify_member_declarations bad submodels,
        //      snapshot_of missing revision/members/processes/bad decl, inspect with non-null snapshot & HTTP err,
        //      recover HTTP err, save bad baseline / unreadable baseline / inspect_now err / missing generation / gen err,
        //      save committed_readback_unverified WITH recoveryFile, missing runtime env / bad token / fetch_current_user err
        let m_bad_ref = json!({
            "json_ordered": {
                "lifeCycleModelDataSet": {
                    "lifeCycleModelInformation": { "dataSetInformation": { "referenceToResultingProcess": [123] } }
                }
            }
        });
        assert!(verify_member_declarations(m_bad_ref.as_object().unwrap(), &[]).is_err());
        assert!(
            verify_member_declarations(
                json!({"json_tg": {"submodels": 123}}).as_object().unwrap(),
                &[]
            )
            .is_err()
        );
        for bad_snap in [
            json!({"status": "observed", "snapshot": 123}),
            json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}}}),
            json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": 123}}),
            json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver}, "revision": rev, "members": [], "processes": 123}}),
            json!({"status": "observed", "snapshot": {"model": {"id": m_id, "version": ver, "json_tg": {"submodels": 123}}, "revision": rev, "members": [], "processes": []}}),
        ] {
            assert!(snapshot_of(bad_snap.as_object().unwrap(), m_id, ver).is_err());
        }
        // Inspect with non-null snapshot (L5377) + inspect HTTP err + recover HTTP err
        let (_, v_insp) = run_mrg(
            json!({"action": "inspect", "modelId": m_id, "version": ver}),
            false,
            &with_auth(vec![ok_bundle(
                json!({"status": "observed", "snapshot": snap_cop}),
            )]),
        )
        .unwrap();
        assert!(v_insp["snapshot"].is_object());
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver}),
                false,
                &with_auth(vec![Err(AppError::cli("NET", "err", 1))])
            )
            .is_err()
        );
        assert!(run_mrg(json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": "11111111-1111-4111-8111-111111111111", "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), false, &with_auth(vec![Err(AppError::cli("NET", "err", 1))])).is_err());
        // Save errors: bad baseline type, missing baseline file, inspect_now err, missing generation, generation err
        for bad_save in [
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": 123, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": dir.join("missing-base.json"), "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
        ] {
            assert!(run_mrg(bad_save, false, &with_auth(vec![])).is_err());
        }
        assert!(run_mrg(json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), false, &with_auth(vec![Err(AppError::cli("NET", "err", 1))])).is_err());
        assert!(run_mrg(json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), false, &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": null}))])).is_err());
        assert!(run_mrg(json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": {}, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}), false, &with_auth(vec![ok_bundle(json!({"status": "observed", "snapshot": null}))])).is_err());
        // Save -> committed with matching operationId read from request body -> readback fails -> committed_readback_unverified WITH recoveryFile!
        struct EchoOpHttp(std::sync::Mutex<usize>, Value, String, String, String);
        impl HttpTransport for EchoOpHttp {
            fn request_raw(
                &self,
                _m: &str,
                url: &str,
                _h: &[(String, String)],
                body: Option<&[u8]>,
                _opts: HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError> {
                if url.ends_with("/auth/v1/user") {
                    return http_json(200, self.1.clone());
                }
                let mut step = self.0.lock().unwrap();
                *step += 1;
                if *step == 1 {
                    return http_json(
                        200,
                        json!({"ok": true, "protocol": PROTOCOL_MODEL_BUNDLE, "status": "observed", "snapshot": null}),
                    );
                }
                if *step == 2 {
                    let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
                    return http_json(
                        200,
                        json!({
                            "ok": true, "protocol": PROTOCOL_MODEL_BUNDLE, "status": "committed",
                            "operationId": req["operationId"], "modelId": self.2, "version": self.3,
                            "revision": self.4, "savedAt": "2027-01-01T00:00:00Z", "members": []
                        }),
                    );
                }
                Err(AppError::cli("NET", "readback down", 1))
            }
        }
        let echo_http = EchoOpHttp(
            std::sync::Mutex::new(0),
            auth_u.clone(),
            m_id.to_string(),
            ver.to_string(),
            rev.clone(),
        );
        let (l_crv, v_crv) = run_mrg(
            json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            false,
            &echo_http,
        )
        .unwrap();
        assert_eq!(l_crv.outcome, "committed_readback_unverified");
        assert!(v_crv["recoveryFile"].is_string());

        // Missing env / bad token / fetch_current_user failure in result-group
        let mut empty_in: &[u8] = &[];
        let no_env = BTreeMap::new();
        let mut local_e = CommandResult::new("dataset model result-group");
        let ctx_no_env = DatasetCommandContext {
            cwd: &dir,
            env: &no_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut empty_in,
            model_runner: &SystemModelEngineRunner,
            tidas_runner: &mock_tidas,
            http_transport: &http_empty,
        };
        assert!(
            apply_dataset_model_result_group_action(
                json!({"action": "inspect", "modelId": m_id, "version": ver})
                    .as_object()
                    .unwrap(),
                "-",
                &ctx_no_env,
                &mut local_e
            )
            .is_err()
        );
        let http_bad_auth = QueueHttp::new(vec![http_json(401, json!({"error": "bad"}))]);
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver}),
                false,
                &http_bad_auth
            )
            .is_err()
        );
        let http_user_fail = QueueHttp::new(vec![
            http_json(200, auth_u.clone()),
            http_json(500, json!({"error": "boom"})),
        ]);
        assert!(
            run_mrg(
                json!({"action": "inspect", "modelId": m_id, "version": ver}),
                false,
                &http_user_fail
            )
            .is_err()
        );

        // 5. Final precision assertions for remaining ~20 regions:
        //    - first_non_empty whitespace-only, strip_scientific_claims without complianceDeclarations,
        //      clone_exchange_with_amount without resultingAmount, canonical_result_references missing field
        assert_eq!(first_non_empty(&[Some(&json!("   "))]), None);
        let mut no_comp = json!({"processDataSet": {}});
        strip_scientific_claims(&mut no_comp, None);
        let cloned_no_res = clone_exchange_with_amount(
            json!({"meanAmount": "1"}).as_object().unwrap(),
            2.0,
            "1",
            false,
        );
        assert!(cloned_no_res.get("resultingAmount").is_none());
        assert!(
            canonical_result_references(
                json!({"json_ordered": {"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"dataSetInformation": {}}}}})
                    .as_object()
                    .unwrap()
            )
            .unwrap()
            .is_empty()
        );

        //    - Disconnected secondary component with self-loop=2.0 -> global x=[1,0] OK, secondary sub_x=[-1] -> Err (L1585 & L1739!)
        let sec_fail = run_matrix_calculation(&KernelPayload {
            ref_instance_index: "1".to_string(),
            target_amount: 1.0,
            instances: vec![
                KernelInstanceInput {
                    instance_index: "1".to_string(),
                    node_id: None,
                    process_id: p1_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: Some("1".to_string()),
                    exchanges: vec![KernelExchange {
                        internal_id: "1".to_string(),
                        direction: ExchangeDirection::Output,
                        flow_id: f1_id.to_string(),
                        amount: Some(1.0),
                        allocations: None,
                        raw: json!({}),
                    }],
                    connections: vec![],
                },
                KernelInstanceInput {
                    instance_index: "2".to_string(),
                    node_id: None,
                    process_id: p2_id.to_string(),
                    process_version: ver.to_string(),
                    ref_exchange_internal_id: Some("1".to_string()),
                    exchanges: vec![
                        KernelExchange {
                            internal_id: "1".to_string(),
                            direction: ExchangeDirection::Output,
                            flow_id: f2_id.to_string(),
                            amount: Some(1.0),
                            allocations: None,
                            raw: json!({}),
                        },
                        KernelExchange {
                            internal_id: "2".to_string(),
                            direction: ExchangeDirection::Input,
                            flow_id: f2_id.to_string(),
                            amount: Some(2.0),
                            allocations: None,
                            raw: json!({}),
                        },
                    ],
                    connections: vec![KernelConnection {
                        upstream_index: "2".to_string(),
                        downstream_index: "2".to_string(),
                        output_flow_id: f2_id.to_string(),
                        input_flow_id: f2_id.to_string(),
                        output_flow_version: None,
                        input_flow_version: None,
                        edge_id: "e-loop2".to_string(),
                    }],
                },
            ],
        });
        assert_eq!(sec_fail.err().unwrap().code, "NEGATIVE_ACTIVITY");

        //    - stage_model_processes non-object catalog content & remote HTTP 500 fetch error
        let non_obj_cat = dir.join("non-obj-cat.json");
        fs::write(&non_obj_cat, json!([{"content": 123}]).to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": m_one}, "process_sources": {"process_catalog_path": non_obj_cat}}), &mock_tidas, &http_empty).is_err());
        let http_500_proc = QueueHttp::with_auth(
            auth_u.clone(),
            vec![http_json(500, json!({"message": "err"}))],
        );
        assert!(run_brp(json!({"source_model": {"json_ordered": m_one}, "process_sources": {"allow_remote_lookup": true}}), &mock_tidas, &http_500_proc).is_err());

        //    - primary-only: choose_reference_instance unknown ref_instance_id, edge without @version,
        //      compat_vec static amount conflict, analyze_process_semantics_for_result error, invalid referenceToReferenceProcess
        let mut m_missing_ref = m_one.clone();
        m_missing_ref["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["quantitativeReference"]
            ["referenceToReferenceProcess"] = json!("999");
        assert!(run_brp(json!({"source_model": {"json_ordered": m_missing_ref}, "process_sources": {"process_json_files": [p_dn_path.clone()]}}), &mock_tidas, &http_empty).is_err());
        let mut m_no_ver_edge = model_cop.clone();
        m_no_ver_edge["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"][0]["connections"]["outputExchange"][0].as_object_mut().unwrap().shift_remove("@version");
        m_no_ver_edge["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]["processInstance"][0]["connections"]["outputExchange"][0]["downstreamProcess"].as_object_mut().unwrap().shift_remove("@version");
        let p_up_noalloc = valid_process_doc(
            p1_id,
            ver,
            vec![ex_item("1", "Output", f1_id, ver, "1", true)],
            "1",
        );
        let p_up_na_path = dir.join("p_up_na.json");
        fs::write(&p_up_na_path, p_up_noalloc.to_string()).unwrap();
        assert!(run_brp(json!({"source_model": {"json_ordered": m_no_ver_edge}, "process_sources": {"process_json_files": [p_up_na_path.clone(), p_dn_path.clone()]}}), &mock_tidas, &http_empty).is_ok());
        // compat_vec turning non-allocated conflicting exchange into allocated -> assert_static_exchange_amount error at L3413
        let p_compat_conf = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Output",
                    "meanAmount": "1", "resultingAmount": "2",
                    "referenceToFlowDataSet": {"@refObjectId": f2_id, "@version": ver}
                }),
            ],
            "1",
        );
        let p_cc_path = dir.join("p_cc.json");
        fs::write(&p_cc_path, p_compat_conf.to_string()).unwrap();
        let compat_tidas2 = MockTidas {
            sem_interps: json!([{"exchangeId": "2", "mode": "legacy-output-share", "allocations": [{"targetId": "1", "fraction": 100}]}]),
            ..Default::default()
        };
        assert!(run_brp(json!({"source_model": {"json_ordered": m_tie}, "process_sources": {"process_json_files": [p_cc_path]}}), &compat_tidas2, &http_empty).is_err());
        // ErrTidas inside build_primary (m_one + p_dn_path hits L3207!)
        assert!(run_brp(json!({"source_model": {"json_ordered": m_one}, "process_sources": {"process_json_files": [p_dn_path.clone()]}}), &ErrTidas, &http_empty).is_err());
        // Invalid referenceToReferenceProcess -> L4477
        let mut m_bad_refp = m_one.clone();
        m_bad_refp["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["quantitativeReference"]
            ["referenceToReferenceProcess"] = json!("");
        assert!(run_brp(json!({"source_model": {"json_ordered": m_bad_refp}, "process_sources": {"process_json_files": [p_dn_path.clone()]}}), &mock_tidas, &http_empty).is_err());

        //    - all-subproducts: allocated provider missing retained payload (L4210), two connections same output flow (L4248),
        //      and product without baseName (L4312)
        let alloc_member = existing_members
            .iter()
            .find(|m| m["type"] == "allocated")
            .unwrap()
            .clone();
        let snap_missing_alloc = ExistingGroup {
            members: std::slice::from_ref(&alloc_member),
            processes: &[],
        };
        let mut empty_in2: &[u8] = &[];
        let ctx_ok = DatasetCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut empty_in2,
            model_runner: &SystemModelEngineRunner,
            tidas_runner: &mock_tidas,
            http_transport: &http_empty,
        };
        assert!(
            run_build_resulting_process_inner(
                json!({
                    "source_model": {"json_ordered": model_cop},
                    "projection": {"mode": "all-subproducts"},
                    "process_sources": {"process_json_files": [p_up_path.clone(), p_dn_path.clone()]}
                })
                .as_object()
                .unwrap(),
                "-",
                Some(&snap_missing_alloc),
                &ctx_ok,
            )
            .is_err()
        );
        // Two downstream processes consuming the SAME output flow from instance 1 (L4248) + model without baseName (L4312)
        let p_dn2 = valid_process_doc(
            p2_id,
            ver,
            vec![
                ex_item("1", "Output", f3_id, ver, "1", true),
                ex_item("2", "Input", f1_id, ver, "0.5", false),
            ],
            "1",
        );
        let mut p_dn2_noname = p_dn2.clone();
        p_dn2_noname["processDataSet"]["processInformation"]["dataSetInformation"]["name"] =
            json!({});
        let p_dn2_path = dir.join("p_dn2.json");
        fs::write(&p_dn2_path, p_dn2_noname.to_string()).unwrap();
        let mut m_two_out = model_cop.clone();
        m_two_out["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["dataSetInformation"]["name"] =
            json!({});
        m_two_out["lifeCycleModelDataSet"]["lifeCycleModelInformation"]["technology"]["processes"]
            ["processInstance"] = json!([
            {
                "@dataSetInternalID": "1", "@multiplicationFactor": "1",
                "referenceToProcess": {"@refObjectId": p1_id, "@version": ver},
                "connections": {
                    "outputExchange": [{
                        "@flowUUID": f1_id, "@version": ver,
                        "downstreamProcess": [
                            {"@id": "2", "@flowUUID": f1_id, "@version": ver},
                            {"@id": "3", "@flowUUID": f1_id, "@version": ver}
                        ]
                    }]
                }
            },
            {"@dataSetInternalID": "2", "@multiplicationFactor": "1", "referenceToProcess": {"@refObjectId": p2_id, "@version": ver}},
            {"@dataSetInternalID": "3", "@multiplicationFactor": "1", "referenceToProcess": {"@refObjectId": p2_id, "@version": ver}}
        ]);
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": m_two_out},
                    "projection": {"mode": "all-subproducts"},
                    "process_sources": {"process_json_files": [p_up_na_path.clone(), p_dn2_path]}
                }),
                &mock_tidas,
                &http_empty,
            )
            .is_ok()
        );

        //    - read_remote_flows branches (L4576, L4591, L4593, L4603, L4621) + validate_process_payload_for_result err (L4656):
        //      FailAfterNTidas succeeds N calls then returns Err!
        struct FailAfterNTidas {
            inner: MockTidas,
            remaining: std::cell::Cell<usize>,
        }
        impl TidasRunner for FailAfterNTidas {
            fn run(
                &self,
                _e: &str,
                _a: &[String],
                _c: &Path,
                _env: &BTreeMap<String, String>,
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("E", "e", 1))
            }
            fn run_with_stdin(
                &self,
                e: &str,
                a: &[String],
                c: &Path,
                env: &BTreeMap<String, String>,
                s: &[u8],
            ) -> Result<TidasProcessOutput, AppError> {
                let r = self.remaining.get();
                if r == 0 {
                    return Err(AppError::cli("TIDAS_FAIL_N", "fail after N", 1));
                }
                self.remaining.set(r - 1);
                self.inner.run_with_stdin(e, a, c, env, s)
            }
        }
        let f_probe_err = FailAfterNTidas {
            inner: MockTidas::default(),
            remaining: std::cell::Cell::new(1),
        };
        assert!(f_probe_err.run("", &[], &dir, &env).is_err());
        // L4576: allow_remote_lookup with probe failure (after 1st semantics call in primary-only succeeds)
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_one}, "process_sources": {"allow_remote_lookup": true}}),
                &f_probe_err,
                &QueueHttp::with_auth(auth_u.clone(), vec![http_json(200, json!([{"id": p2_id, "version": ver, "json": p_dn}]))]),
            )
            .is_err()
        );
        // L4656: fail inside validate_process_payload_for_result (after semantics=1 + populate=1 succeed -> remaining=2)
        let f_val_err = FailAfterNTidas {
            inner: MockTidas::default(),
            remaining: std::cell::Cell::new(2),
        };
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_one}, "process_sources": {"process_json_files": [p_dn_path.clone()]}}),
                &f_val_err,
                &http_empty,
            )
            .is_err()
        );
        // L4591, L4593, L4621: allow_remote_lookup with coverage having both "resolved" and "unresolved", plus supplied flow matching readable & non-matching!
        let mixed_cov_tidas = MockTidas {
            flow_cov: json!([
                {"status": "resolved", "uuid": f3_id, "version": ver, "path": "p0"},
                {"status": "unresolved", "uuid": f1_id, "version": ver, "path": "p1"}
            ]),
            ..Default::default()
        };
        let http_rem_flows = QueueHttp::with_auth(
            auth_u.clone(),
            vec![
                http_json(200, json!([{"id": p2_id, "version": ver, "json": p_dn}])),
                http_json(
                    200,
                    json!([{"id": f1_id, "version": ver, "json": valid_flow_doc(f1_id, ver)}]),
                ),
            ],
        );
        assert!(
            run_brp(
                json!({
                    "source_model": {"json_ordered": m_one},
                    "process_sources": {"allow_remote_lookup": true},
                    "semantic_context": {"flow_documents": [valid_flow_doc(f1_id, ver), valid_flow_doc(f4_id, ver)]}
                }),
                &mixed_cov_tidas,
                &http_rem_flows,
            )
            .is_ok()
        );
        // L4603: read_exact_flow_name_evidence_remote returns Err when offline (with local process_json_files? No, allow_remote_lookup + offline=true fails on remote lookup; fail on bad env during flow fetch!)
        let mut bad_url_env = env.clone();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-valid-url".to_string(),
        );
        // L5303: require_supabase_rest_runtime error in result-group!
        let mut empty_in3: &[u8] = &[];
        let mut local_bad = CommandResult::new("dataset model result-group");
        let ctx_bad_env = DatasetCommandContext {
            cwd: &dir,
            env: &bad_url_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut empty_in3,
            model_runner: &SystemModelEngineRunner,
            tidas_runner: &mock_tidas,
            http_transport: &http_empty,
        };
        assert!(
            apply_dataset_model_result_group_action(
                json!({"action": "inspect", "modelId": m_id, "version": ver})
                    .as_object()
                    .unwrap(),
                "-",
                &ctx_bad_env,
                &mut local_bad
            )
            .is_err()
        );
        // L4603: read_exact_flow_name_evidence_remote returns Err when offline=true & model has zero remote process fetches (all processes already staged? Wait: allow_remote_lookup + process_json_files is rejected, so use remote process with offline=false and auth_fail on flow fetch!)
        let http_flow_auth_fail = QueueHttp::new(vec![
            http_json(200, auth_u.clone()),
            http_json(200, json!([{"id": p2_id, "version": ver, "json": p_dn}])),
            http_json(401, json!({"error": "expired"})),
        ]);
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_one}, "process_sources": {"allow_remote_lookup": true}}),
                &mixed_cov_tidas,
                &http_flow_auth_fail,
            )
            .is_err()
        );

        //    - L5410: outcome readback revision mismatch (inspect succeeds & members match, but revision differs) -> committed_readback_unverified!
        let (l_mm, _) = run_mrg(
            json!({"action": "recover", "modelId": m_id, "version": ver, "operationId": "11111111-1111-4111-8111-111111111111", "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
            false,
            &with_auth(vec![
                ok_bundle(json!({"status": "committed", "operationId": "11111111-1111-4111-8111-111111111111", "modelId": m_id, "version": ver, "revision": "b".repeat(64), "savedAt": "2027-01-01T00:00:00Z", "members": existing_members})),
                ok_bundle(json!({"status": "observed", "snapshot": snap_cop})),
            ]),
        )
        .unwrap();
        assert_eq!(l_mm.outcome, "committed_readback_unverified");

        //    - Final 3 regions: resultingAmount fallback in build_primary (L3324),
        //      variable-backed exchange joining an allocated group (L3415), and null probe coverage (L4595)
        let p_res_only = valid_process_doc(
            p1_id,
            ver,
            vec![json!({
                "@dataSetInternalID": "1",
                "exchangeDirection": "Output",
                "resultingAmount": "2",
                "quantitativeReference": true,
                "referenceToFlowDataSet": { "@refObjectId": f1_id, "@version": ver }
            })],
            "1",
        );
        let p_res_only_path = dir.join("p_res_only.json");
        fs::write(&p_res_only_path, p_res_only.to_string()).unwrap();
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_tie}, "process_sources": {"process_json_files": [p_res_only_path]}}),
                &mock_tidas,
                &http_empty,
            )
            .is_ok()
        );
        let p_var_alloc = valid_process_doc(
            p1_id,
            ver,
            vec![
                ex_item("1", "Output", f1_id, ver, "1", true),
                json!({
                    "@dataSetInternalID": "2", "exchangeDirection": "Output",
                    "meanAmount": "2", "resultingAmount": "2",
                    "referenceToFlowDataSet": {"@refObjectId": f2_id, "@version": ver},
                    "allocations": {"allocation": [{"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}]}
                }),
                json!({
                    "@dataSetInternalID": "3", "exchangeDirection": "Output",
                    "resultingAmount": "1",
                    "referenceToFlowDataSet": {"@refObjectId": f2_id, "@version": ver}
                }),
            ],
            "1",
        );
        let p_va_path = dir.join("p_va.json");
        fs::write(&p_va_path, p_var_alloc.to_string()).unwrap();
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_tie}, "process_sources": {"process_json_files": [p_va_path]}}),
                &mock_tidas,
                &http_empty,
            )
            .is_err()
        );
        let null_cov_tidas = MockTidas {
            flow_cov: Value::Null,
            ..Default::default()
        };
        assert!(
            run_brp(
                json!({"source_model": {"json_ordered": m_one}, "process_sources": {"allow_remote_lookup": true}}),
                &null_cov_tidas,
                &QueueHttp::with_auth(auth_u.clone(), vec![http_json(200, json!([{"id": p2_id, "version": ver, "json": p_dn}]))]),
            )
            .is_ok()
        );

        //    - L5701: write_command_output error when state_dir is read-only
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let state_dir = default_result_group_state_dir(&env);
            fs::create_dir_all(&state_dir).unwrap();
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o500)).unwrap();
            let ro_res = run_mrg(
                json!({"action": "save", "modelId": m_id, "version": ver, "baseline": null, "generation": gen_cop, "expectedActor": actor_id, "expectedEnvironment": "https://example.supabase.co"}),
                false,
                &with_auth(vec![ok_bundle(
                    json!({"status": "observed", "snapshot": null}),
                )]),
            );
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(ro_res.is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
