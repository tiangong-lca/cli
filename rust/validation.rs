use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use crate::CliResult;
use crate::dataset_local::{json_deep_equal, require_content};
use crate::elementary_directions::{
    FactorKind, assert_no_competing_dataset_wrapper, collect_flow_reference_property_issues,
    collect_unitgroup_content_issues, decode_evidence_for_local_checks,
    elementary_direction_summary, flow_property_factor, parse_elementary_direction_bindings,
    parse_elementary_flow_direction_scope, run_validate_elementary_directions,
    validate_evidence_envelope_list,
};
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, ParsedOptions,
    assert_separate_command_files, content_digest, optional_text, parse_strict_options,
    read_command_input_from, require_text, resolve_path, sha256_hex, sha256_json, stringify_json,
    write_json_artifact,
};
use crate::tidas_exec::{TidasRunner, run_document_analysis};

pub const PROCESS_UNKNOWN_ANNUAL_POLICY: &str = "process-metadata-unknown-annual.v1";
pub const PROCESS_ADMIT_SCHEMA: &str = "tiangong.cli.process-admit.v1";
pub const INVENTORY_TRIAGE_CONTRACT: &str = "inventory_triage.v1";

const PROCESS_SCHEMA_VALIDATOR: &str =
    "@tiangong-lca/tidas-sdk/ProcessSchema+tiangong/process-authoring-required-fields";
const ANNUAL_SUPPLY_FIELD: &str = "processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness.annualSupplyOrProductionVolume";
const DATA_SOURCES_TREATMENT_FIELD: &str =
    "processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness";
const ANNUAL_METHOD_FIELD: &str = "processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness.dataTreatmentAndExtrapolationsPrinciples";
const COMMISSIONER_FIELD: &str = "processDataSet.administrativeInformation.common:commissionerAndGoal.common:referenceToCommissioner";

const EXPECTED_PUBLIC_SOURCE_COMMIT: &str = "894bd1710c37dcfeffb19aee6a52a7cb941a9975";
const EXPECTED_PUBLIC_SOURCE_VERSION: &str = "2026.09.20";
const EXPECTED_PUBLIC_INDEX_SHA256: &str =
    "462310e9e59b01484379ae2d9db8dd8c765acd03e291040249d3b856ebdea9a4";
const EXPECTED_PUBLIC_SCHEMA_SHA256: &str =
    "552a8c5fb87300dbe4ff5021d3d09a2b2d369999e887c223bc5c9738a99549f5";

const REQUIRED_COMPLIANCE_FIELDS: &[&str] = &[
    "common:approvalOfOverallCompliance",
    "common:nomenclatureCompliance",
    "common:methodologicalCompliance",
    "common:reviewCompliance",
    "common:documentationCompliance",
    "common:qualityCompliance",
];

const TRIAGE_RUN_OPTION_KEYS: &[&str] = &[
    "activity",
    "boundary",
    "numberOfItemsReference",
    "standardAirFlowDocuments",
    "characterizedDirections",
    "otherFlowUses",
];

const TRIAGE_REQUEST_KEYS: &[&str] = &[
    "normalized",
    "document",
    "report",
    "referenceDocuments",
    "activity",
    "boundary",
    "numberOfItemsReference",
    "standardAirFlowDocuments",
    "characterizedDirections",
    "otherFlowUses",
    "apply",
];

const DOCUMENT_ONLY_TRIAGE_KEYS: &[&str] = &[
    "report",
    "referenceDocuments",
    "activity",
    "boundary",
    "numberOfItemsReference",
    "standardAirFlowDocuments",
    "characterizedDirections",
    "otherFlowUses",
];

const ALLOWED_WATER_BOUNDARIES: &[&str] = &[
    "seawater",
    "biological_growth",
    "brine",
    "concentration",
    "refining",
    "high_purity",
    "high_energy",
];

const ALLOWED_FLOW_TYPES: &[&str] = &["Product", "Waste", "Elementary", "Other"];

const ALLOWED_FINDING_STATES: &[&str] =
    &["deterministic_fix_hint", "review_required", "advisory_log"];

const ALLOWED_REPORT_STATES: &[&str] = &[
    "pass",
    "deterministic_fix_hint",
    "review_required",
    "advisory_log",
];

const SUPPORTED_PACKAGE_CATEGORIES: &[&str] = &[
    "contacts",
    "flowproperties",
    "flows",
    "lciamethods",
    "lifecyclemodels",
    "processes",
    "sources",
    "unitgroups",
];

const TIDAS_LANGUAGE_CODES: &[&str] = &[
    "aa", "ab", "ae", "af", "ak", "am", "an", "ar", "as", "av", "ay", "az", "ba", "be", "bg", "bh",
    "bi", "bm", "bn", "bo", "br", "bs", "ca", "ce", "ch", "co", "cr", "cs", "cu", "cv", "cy", "da",
    "de", "dv", "dz", "ee", "el", "en", "eo", "es", "et", "eu", "fa", "ff", "fi", "fj", "fo", "fr",
    "fy", "ga", "gd", "gl", "gn", "gu", "gv", "ha", "he", "hi", "ho", "hr", "ht", "hu", "hy", "hz",
    "ia", "id", "ie", "ig", "ii", "ik", "io", "is", "it", "iu", "ja", "jv", "ka", "kg", "ki", "kj",
    "kk", "kl", "km", "kn", "ko", "kr", "ks", "ku", "kv", "kw", "ky", "la", "lb", "lg", "li", "ln",
    "lo", "lt", "lu", "lv", "mg", "mh", "mi", "mk", "ml", "mn", "mo", "mr", "ms", "mt", "my", "na",
    "nb", "nd", "ne", "ng", "nl", "nn", "no", "nr", "nv", "ny", "oc", "oj", "om", "or", "os", "pa",
    "pi", "pl", "ps", "pt", "qu", "rm", "rn", "ro", "ru", "rw", "sa", "sc", "sd", "se", "sg", "si",
    "sk", "sl", "sm", "sn", "so", "sq", "sr", "ss", "st", "su", "sv", "sw", "ta", "te", "tg", "th",
    "ti", "tk", "tl", "tn", "to", "tr", "ts", "tt", "tw", "ty", "ug", "uk", "ur", "uz", "ve", "vi",
    "vo", "wa", "wo", "xh", "yi", "yo", "za", "zh", "zu",
];

// =========================================================================
// Shared regexes & dataset kind mappings
// =========================================================================

fn re_local_path() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)(^|[\s"'`])(?:/users/|/home/|[a-z]:\\)"#).unwrap())
}

fn re_placeholder_uuid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"00000000-0000-0000-0000-0000000000[0-9a-f]{2}").unwrap())
}

fn re_annual_period() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:/\s*(?:year|yr|a)\b|\bper\s+(?:year|annum)\b|/\s*年|每年|年度|年供应|年产)",
        )
        .unwrap()
    })
}

fn re_annual_unit_period() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:/\s*(?:year|yr|a|年)|\s+per\s+(?:year|annum))$").unwrap())
}

fn re_annual_parentheses() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([^()（）]+?)(?:\(([^()（）]+)\)|（([^()（）]+)）)?$").unwrap())
}

fn re_unit_token() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}µμ°%][\p{L}\p{N}µμ°%·*.^_-]*$").unwrap())
}

fn re_quantity() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?)\s+(.+)$").unwrap()
    })
}

fn re_strict_number() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?$").unwrap()
    })
}

fn re_numeric_with_suffix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([Ee][+-]?[0-9]+)?\s+\S.*$").unwrap()
    })
}

fn re_annual_unavailable() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:source\s+)?(?:production\s+)?volume\s+(?:unavailable|unknown|not\s+available)\b").unwrap()
    })
}

fn re_annual_missing_marker() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^9999\s+(?:missing-data-sentinel/year|缺失数据占位值/年)$").unwrap()
    })
}

fn re_unknown_annual_prose() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:not specified\.?|not declared in source package\.?|(?:source )?(?:production )?volume (?:unavailable|unknown|not available)\.?)$").unwrap()
    })
}

fn re_basis_en() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^For this dataset only, annual quantity is ([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?) ([^\s]+)/(?:year|yr), assuming one reference batch per year \(([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?) ([^\s]+) per batch\); actual annual production is unknown\.$").unwrap()
    })
}

fn re_basis_zh() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^仅适用于本数据集：年度量为([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?) ([^\s]+)/年，假设每年一个参考批次（每批([+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?) ([^\s]+)）；实际年产量未知。$").unwrap()
    })
}

fn is_uuid_lower(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b[0..8]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && b[9..13]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && b[14..18]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && b[19..23]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && b[24..36]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_uuid_ci(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b[0..8].iter().all(u8::is_ascii_hexdigit)
        && b[9..13].iter().all(u8::is_ascii_hexdigit)
        && b[14..18].iter().all(u8::is_ascii_hexdigit)
        && b[19..23].iter().all(u8::is_ascii_hexdigit)
        && b[24..36].iter().all(u8::is_ascii_hexdigit)
}

fn is_exact_version(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 9
        && b[2] == b'.'
        && b[5] == b'.'
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
}

fn is_sha256_lower(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn has_chinese_char(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        )
    })
}

fn canonical_kind(dataset_type: &str) -> &'static str {
    match dataset_type {
        "contact" => "contact",
        "flow" => "flow",
        "flowproperty" => "flowproperty",
        "lciamethod" => "lciamethod",
        "model" | "lifecyclemodel" => "lifecyclemodel",
        "process" => "process",
        "source" => "source",
        _ => "unitgroup",
    }
}

fn tidas_category(kind: &str) -> &'static str {
    match kind {
        "contact" => "contacts",
        "flow" => "flows",
        "flowproperty" => "flowproperties",
        "lciamethod" => "lciamethods",
        "model" | "lifecyclemodel" => "lifecyclemodels",
        "process" => "processes",
        "source" => "sources",
        _ => "unitgroups",
    }
}

fn schema_export_prefix(dataset_type: &str) -> &'static str {
    match dataset_type {
        "contact" => "Contact",
        "flow" => "Flow",
        "flowproperty" => "FlowProperty",
        "lciamethod" => "LCIAMethod",
        "model" | "lifecyclemodel" => "LifeCycleModel",
        "process" => "Process",
        "source" => "Source",
        _ => "UnitGroup",
    }
}

fn schema_file_for_kind(kind: &str) -> &'static str {
    match kind {
        "contact" => "tidas_contacts.json",
        "flow" => "tidas_flows.json",
        "flowproperty" => "tidas_flowproperties.json",
        "lciamethod" => "tidas_lciamethods.json",
        "lifecyclemodel" => "tidas_lifecyclemodels.json",
        "process" => "tidas_processes.json",
        "source" => "tidas_sources.json",
        _ => "tidas_unitgroups.json",
    }
}

fn methodology_file_for_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "flow" => Some("tidas_flows.yaml"),
        "process" => Some("tidas_processes.yaml"),
        _ => None,
    }
}

fn kind_wrapper_and_info(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "contact" => ("contactDataSet", "contactInformation"),
        "flow" => ("flowDataSet", "flowInformation"),
        "flowproperty" => ("flowPropertyDataSet", "flowPropertiesInformation"),
        "lciamethod" => ("LCIAMethodDataSet", "LCIAMethodInformation"),
        "lifecyclemodel" => ("lifeCycleModelDataSet", "lifeCycleModelInformation"),
        "process" => ("processDataSet", "processInformation"),
        "source" => ("sourceDataSet", "sourceInformation"),
        _ => ("unitGroupDataSet", "unitGroupInformation"),
    }
}

fn as_vec(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn first_non_empty(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn dataset_root<'a>(payload: &'a Map<String, Value>, kind: &str) -> &'a Map<String, Value> {
    let (wrapper, _) = kind_wrapper_and_info(kind);
    payload
        .get(wrapper)
        .and_then(Value::as_object)
        .unwrap_or(payload)
}

fn unwrap_dataset_payload(row: &Map<String, Value>) -> &Map<String, Value> {
    for key in [
        "json_ordered",
        "jsonOrdered",
        "json",
        "payload",
        "flow",
        "process",
        "lifecyclemodel",
        "contact",
        "source",
        "unitgroup",
        "flowproperty",
    ] {
        if let Some(obj) = row.get(key).and_then(Value::as_object) {
            return obj;
        }
    }
    row
}

fn detect_dataset_kind(row: &Map<String, Value>) -> Option<&'static str> {
    let payload = unwrap_dataset_payload(row);
    for (wrapper, kind) in [
        ("contactDataSet", "contact"),
        ("flowDataSet", "flow"),
        ("flowPropertyDataSet", "flowproperty"),
        ("processDataSet", "process"),
        ("lifeCycleModelDataSet", "lifecyclemodel"),
        ("sourceDataSet", "source"),
        ("unitGroupDataSet", "unitgroup"),
    ] {
        if payload.get(wrapper).is_some_and(Value::is_object) {
            return Some(kind);
        }
    }
    [
        "contact",
        "flow",
        "flowproperty",
        "process",
        "lifecyclemodel",
        "source",
        "unitgroup",
    ]
    .into_iter()
    .find(|&key| row.get(key).is_some_and(Value::is_object))
}

pub fn dataset_identity(
    row: &Map<String, Value>,
    payload: &Map<String, Value>,
    kind: Option<&str>,
) -> (Option<String>, Option<String>) {
    let outer_id = first_non_empty(row.get("id"));
    let outer_ver = first_non_empty(row.get("version"));
    let Some(k) = kind else {
        return (outer_id, outer_ver);
    };
    let (_, info_key) = kind_wrapper_and_info(k);
    let root = dataset_root(payload, k);
    let inner_id = first_non_empty(
        root.get(info_key)
            .and_then(|v| v.get("dataSetInformation"))
            .and_then(|v| v.get("common:UUID")),
    );
    let inner_ver = first_non_empty(
        root.get("administrativeInformation")
            .and_then(|v| v.get("publicationAndOwnership"))
            .and_then(|v| v.get("common:dataSetVersion")),
    );
    (outer_id.or(inner_id), outer_ver.or(inner_ver))
}

pub fn parse_csv_selection(
    raw: &str,
    supported: &[&str],
    label: &str,
) -> Result<Vec<String>, AppError> {
    let parts: Vec<&str> = raw.split(',').collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(parts.len());
    for item in parts {
        if !supported.contains(&item) || !seen.insert(item) {
            return Err(AppError::input(
                "SELECTION_INVALID",
                format!(
                    "{label}: choose unique values from {}.",
                    supported.join(",")
                ),
            ));
        }
        out.push(item.to_string());
    }
    Ok(out)
}

fn normalize_issue_path(path: Option<&Value>) -> String {
    let Some(arr) = path.and_then(Value::as_array) else {
        return "<root>".to_string();
    };
    if arr.is_empty() {
        return "<root>".to_string();
    }
    arr.iter()
        .map(|seg| match seg {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn to_slash_location(path: Option<&Value>) -> String {
    let Some(arr) = path.and_then(Value::as_array) else {
        return "<root>".to_string();
    };
    if arr.is_empty() {
        return "<root>".to_string();
    }
    arr.iter()
        .map(|seg| match seg {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

// =========================================================================
// A. Bundled public rulesets + `dataset <type> contract`
// =========================================================================

fn load_verified_public_rules(
    package_root: Option<&Path>,
) -> Result<(Value, Vec<Value>), AppError> {
    let Some(root) = package_root else {
        return Err(AppError::cli(
            "PUBLIC_RULES_ASSET_NOT_FOUND",
            "Unable to resolve bundled TIDAS public-rule assets (missing package root).",
            1,
        ));
    };
    let dir = root.join("assets").join("tidas-public-rules");
    let index_bytes = fs::read(dir.join("public-rules.v1.json")).map_err(|_| {
        AppError::cli(
            "PUBLIC_RULES_ASSET_NOT_FOUND",
            "Unable to resolve bundled TIDAS public-rule asset public-rules.v1.json.",
            1,
        )
    })?;
    let schema_bytes = fs::read(dir.join("public-rules.v1.schema.json")).map_err(|_| {
        AppError::cli(
            "PUBLIC_RULES_ASSET_NOT_FOUND",
            "Unable to resolve bundled TIDAS public-rule asset public-rules.v1.schema.json.",
            1,
        )
    })?;
    let source_text =
        fs::read_to_string(dir.join("public-rules.source.v1.json")).map_err(|_| {
            AppError::cli(
                "PUBLIC_RULES_ASSET_NOT_FOUND",
                "Unable to resolve bundled TIDAS public-rule asset public-rules.source.v1.json.",
                1,
            )
        })?;
    let source: Value = serde_json::from_str(&source_text).map_err(|_| {
        AppError::cli(
            "PUBLIC_RULES_SOURCE_INVALID",
            "Bundled TIDAS public-rule source identity or digest is stale.",
            1,
        )
    })?;
    let expected = json!({
        "schema_version": "tidas.public-rules-source.v1",
        "repository": "https://github.com/tiangong-lca/tidas-spec.git",
        "commit": EXPECTED_PUBLIC_SOURCE_COMMIT,
        "rules_version": EXPECTED_PUBLIC_SOURCE_VERSION,
        "status": "released",
        "index_sha256": EXPECTED_PUBLIC_INDEX_SHA256,
        "schema_sha256": EXPECTED_PUBLIC_SCHEMA_SHA256,
    });
    if !json_deep_equal(&source, &expected)
        || sha256_hex(&index_bytes) != EXPECTED_PUBLIC_INDEX_SHA256
        || sha256_hex(&schema_bytes) != EXPECTED_PUBLIC_SCHEMA_SHA256
    {
        return Err(AppError::cli(
            "PUBLIC_RULES_SOURCE_INVALID",
            "Bundled TIDAS public-rule source identity or digest is stale.",
            1,
        ));
    }
    let index: Value = serde_json::from_slice(&index_bytes).unwrap();
    let rules = index
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok((source, rules))
}

fn get_cli_contract_ruleset(
    kind: &str,
    package_root: Option<&Path>,
) -> Result<Option<Value>, AppError> {
    if !matches!(kind, "process" | "flow") {
        return Ok(None);
    }
    let (source, all_rules) = load_verified_public_rules(package_root)?;
    let rules: Vec<Value> = all_rules
        .into_iter()
        .filter(|r| r.get("dataset_type").and_then(Value::as_str) == Some(kind))
        .collect();
    Ok(Some(json!({
        "schema_version": 1,
        "ruleset_version": source["rules_version"],
        "purpose": "Released TIDAS public definitions for content discovery; not proof that these rules have been executed.",
        "source": source,
        "rules": rules,
    })))
}

fn artifact_manifest(name: &str, content: &str) -> Value {
    json!({
        "name": name,
        "sha256": sha256_hex(content.as_bytes()),
        "bytes": content.len(),
    })
}

pub fn apply_dataset_contract_action(
    dataset_type: &str,
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    package_root: Option<&Path>,
    runner: &dyn TidasRunner,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let raw_include = optional_text(parsed.singles.get("include"), "--include")?
        .unwrap_or_else(|| "schema,methodology,ruleset".to_string());
    let includes = parse_csv_selection(
        &raw_include,
        &["schema", "methodology", "ruleset"],
        "--include",
    )?;
    let kind = canonical_kind(dataset_type);
    let tidas_includes: Vec<&str> = includes
        .iter()
        .map(String::as_str)
        .filter(|&item| matches!(item, "schema" | "methodology"))
        .collect();

    let (schema_text, methodology_text) = if tidas_includes.is_empty() {
        (None, None)
    } else {
        let analysis = run_document_analysis(
            &json!({
                "operation": "contract_pack",
                "category": tidas_category(kind),
                "include": tidas_includes,
            }),
            cwd,
            env,
            runner,
            None,
        )?;
        let res = &analysis["result"];
        (
            res.get("schemaText")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            res.get("methodologyText")
                .and_then(Value::as_str)
                .map(ToString::to_string),
        )
    };

    let runtime_ruleset = if includes.iter().any(|item| item == "ruleset") {
        get_cli_contract_ruleset(kind, package_root)?
    } else {
        None
    };

    let schema_manifest = schema_text
        .as_deref()
        .map(|s| artifact_manifest(schema_file_for_kind(kind), s))
        .unwrap_or(Value::Null);
    let methodology_manifest = match (methodology_text.as_deref(), methodology_file_for_kind(kind))
    {
        (Some(text), Some(file)) => artifact_manifest(file, text),
        _ => Value::Null,
    };
    let ruleset_manifest = runtime_ruleset
        .as_ref()
        .map(|r| {
            artifact_manifest(
                "public_rules.json",
                &serde_json::to_string_pretty(r).unwrap(),
            )
        })
        .unwrap_or(Value::Null);

    let manifest = json!({
        "schema_version": 1,
        "kind": kind,
        "profile": "default",
        "includes": includes,
        "sdk_package": "@tiangong-lca/tidas-sdk",
        "schema": schema_manifest,
        "methodology": methodology_manifest,
        "ruleset": ruleset_manifest,
    });

    let unavailable: Vec<String> = includes
        .iter()
        .filter(|item| match item.as_str() {
            "schema" => schema_text.is_none(),
            "methodology" => methodology_text.is_none(),
            _ => runtime_ruleset.is_none(),
        })
        .cloned()
        .collect();

    let comp_schema = schema_text.map(Value::String).unwrap_or(Value::Null);
    let comp_meth = methodology_text.map(Value::String).unwrap_or(Value::Null);
    let comp_rule = runtime_ruleset.unwrap_or(Value::Null);

    let full_contract = json!({
        "source": "sdk-contract-api",
        "manifest": manifest,
        "components": {
            "schema": comp_schema,
            "methodology": comp_meth,
            "ruleset": comp_rule,
        },
        "unavailable": unavailable,
    });

    let mut projected_components = Map::new();
    for (name, component) in full_contract["components"].as_object().unwrap() {
        let entry = if component.is_null() {
            json!({ "available": false, "bytes": Value::Null, "digest": Value::Null })
        } else {
            let bytes = match component {
                Value::String(s) => s.len(),
                other => serde_json::to_string(other).unwrap().len(),
            };
            json!({
                "available": true,
                "bytes": bytes,
                "digest": content_digest(component),
            })
        };
        projected_components.insert(name.clone(), entry);
    }

    local.data = json!({
        "source": full_contract["source"],
        "manifest": full_contract["manifest"],
        "components": Value::Object(projected_components),
        "unavailable": full_contract["unavailable"],
    });
    let has_output = parsed.singles.contains_key("output");
    local.completeness = json!({
        "scope": "contract_component_metadata",
        "detailsInArtifact": has_output,
    });
    if !has_output {
        local.next_actions.push(crate::NextAction {
            description: "Use --output to write the selected complete contract components."
                .to_string(),
            command: String::new(),
        });
    }
    local.summary = format!("{dataset_type} content contract and component availability read.");
    local.outcome = "contract_read".to_string();
    Ok(full_contract)
}

// =========================================================================
// B. Content hygiene, Process required fields, Annual volume & Layers
// =========================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssueItem {
    pub path: String,
    pub message: String,
    pub code: String,
}

impl ValidationIssueItem {
    fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "message": self.message,
            "code": self.code,
        })
    }
}

fn format_path_segments(segments: &[String]) -> String {
    if segments.is_empty() {
        "<root>".to_string()
    } else {
        segments.join(".")
    }
}

fn collect_import_content_walk(
    value: &Value,
    segments: &mut Vec<String>,
    issues: &mut Vec<ValidationIssueItem>,
) {
    match value {
        Value::String(text) => {
            let normalized = text.trim().to_lowercase();
            let last = segments.last().map(String::as_str);
            if (last == Some("common:referenceYear") && normalized == "9999")
                || normalized.contains("tidas_import_placeholder")
                || normalized.contains("tidas_import_trace_v1")
                || normalized.contains("not declared in source package")
                || normalized.contains("source package metadata not declared")
                || normalized == "<null>"
                || re_local_path().is_match(text)
            {
                issues.push(ValidationIssueItem {
                    path: format_path_segments(segments),
                    message: "Dataset payload contains import placeholder, trace, local path, or sentinel content that must be repaired before import.".to_string(),
                    code: "dataset_import_placeholder_content".to_string(),
                });
            }
        }
        Value::Number(num) => {
            if segments.last().map(String::as_str) == Some("common:referenceYear")
                && num.as_f64() == Some(9999.0)
            {
                issues.push(ValidationIssueItem {
                    path: format_path_segments(segments),
                    message: "Dataset payload contains import placeholder, trace, local path, or sentinel content that must be repaired before import.".to_string(),
                    code: "dataset_import_placeholder_content".to_string(),
                });
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                segments.push(idx.to_string());
                collect_import_content_walk(item, segments, issues);
                segments.pop();
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                segments.push(key.clone());
                collect_import_content_walk(child, segments, issues);
                segments.pop();
            }
        }
        _ => {}
    }
}

pub fn collect_dataset_content_issues(
    payload: &Map<String, Value>,
    kind: &str,
) -> Vec<ValidationIssueItem> {
    let mut issues = Vec::new();
    let mut segments = Vec::new();
    collect_import_content_walk(&Value::Object(payload.clone()), &mut segments, &mut issues);
    if kind == "flow" {
        for item in collect_flow_reference_property_issues(payload) {
            issues.push(ValidationIssueItem {
                path: item.path,
                message: item.message,
                code: item.code.to_string(),
            });
        }
    }
    if kind == "unitgroup" {
        for item in collect_unitgroup_content_issues(payload) {
            issues.push(ValidationIssueItem {
                path: item.path,
                message: item.message,
                code: item.code.to_string(),
            });
        }
    }
    issues
}

fn collect_process_placeholder_walk(
    value: &Value,
    segments: &mut Vec<String>,
    issues: &mut Vec<ValidationIssueItem>,
) {
    match value {
        Value::String(text) => {
            let normalized = text.trim().to_lowercase();
            let last = segments.last().map(String::as_str);
            if (last == Some("common:referenceYear") && normalized == "9999")
                || normalized.contains("tidas_import_placeholder")
                || normalized.contains("tidas_import_trace_v1")
                || normalized.contains("not declared in source package")
                || normalized.contains("source package metadata not declared")
                || normalized == "<null>"
                || re_local_path().is_match(text)
                || normalized.contains("placeholder.example")
                || normalized.contains("pending confirmation")
                || re_placeholder_uuid().is_match(&normalized)
            {
                issues.push(ValidationIssueItem {
                    code: "process_placeholder_content".to_string(),
                    message: "Process payload contains placeholder or pending-confirmation content that must be replaced before save or publish.".to_string(),
                    path: segments.join("."),
                });
            }
        }
        Value::Number(num) => {
            if segments.last().map(String::as_str) == Some("common:referenceYear")
                && num.as_f64() == Some(9999.0)
            {
                issues.push(ValidationIssueItem {
                    code: "process_placeholder_content".to_string(),
                    message: "Process payload contains placeholder or pending-confirmation content that must be replaced before save or publish.".to_string(),
                    path: segments.join("."),
                });
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                segments.push(idx.to_string());
                collect_process_placeholder_walk(item, segments, issues);
                segments.pop();
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                segments.push(key.clone());
                collect_process_placeholder_walk(child, segments, issues);
                segments.pop();
            }
        }
        _ => {}
    }
}

pub fn collect_process_placeholder_issues(
    payload: &Map<String, Value>,
) -> Vec<ValidationIssueItem> {
    let root = dataset_root(payload, "process");
    let mut issues = Vec::new();
    let mut segments = vec!["processDataSet".to_string()];
    collect_process_placeholder_walk(&Value::Object(root.clone()), &mut segments, &mut issues);
    issues
}

// --- Annual unit & decimal identity ---

fn unit_identity(unit: &str) -> &str {
    match unit {
        "tonne" | "tonnes" | "metric tonne" | "metric tonnes" | "吨" | "公吨" => "t",
        "kilogram" | "kilograms" | "千克" | "公斤" => "kg",
        "立方米" | "m³" => "m3",
        "千瓦时" => "kWh",
        "兆瓦时" => "MWh",
        "吉瓦时" => "GWh",
        "太瓦时" => "TWh",
        "百万车辆公里" => "Mio.vkm",
        other => other,
    }
}

fn is_annotation_unit(unit: &str) -> bool {
    matches!(
        unit,
        "t" | "kg"
            | "m3"
            | "kWh"
            | "MWh"
            | "GWh"
            | "TWh"
            | "Mio.vkm"
            | "g"
            | "m"
            | "m2"
            | "km"
            | "MJ"
            | "GJ"
            | "vkm"
    )
}

fn parse_unit_token(text: &str) -> Option<String> {
    let token = text.trim();
    if token == "missing-data-sentinel" || token == "缺失数据占位值" {
        return None;
    }
    let mapped = unit_identity(token);
    if mapped != token {
        return Some(mapped.to_string());
    }
    if re_unit_token().is_match(token) {
        Some(token.to_string())
    } else {
        None
    }
}

enum AnnualUnitReading {
    Explicit(String),
    Conflict,
    Unsupported,
}

fn parse_annual_unit(suffix: &str) -> AnnualUnitReading {
    let Some(caps) = re_annual_parentheses().captures(suffix) else {
        return AnnualUnitReading::Unsupported;
    };
    let primary = caps.get(1).unwrap().as_str().trim();
    if !re_annual_unit_period().is_match(primary) {
        return AnnualUnitReading::Unsupported;
    }
    let stripped = re_annual_unit_period().replace(primary, "");
    let Some(unit) = parse_unit_token(&stripped) else {
        return AnnualUnitReading::Unsupported;
    };
    if let Some(label_match) = caps.get(2).or_else(|| caps.get(3)) {
        let label_stripped = re_annual_unit_period().replace(label_match.as_str().trim(), "");
        let Some(annotation) = parse_unit_token(&label_stripped) else {
            return AnnualUnitReading::Unsupported;
        };
        if !is_annotation_unit(&annotation) {
            return AnnualUnitReading::Unsupported;
        }
        if annotation != unit {
            return AnnualUnitReading::Conflict;
        }
    }
    AnnualUnitReading::Explicit(unit)
}

pub fn decimal_identity(text: &str) -> Option<String> {
    if !re_strict_number().is_match(text) {
        return None;
    }
    let parsed = text.parse::<f64>().unwrap();
    if !parsed.is_finite() || parsed <= 0.0 {
        return None;
    }
    let lower = text.strip_prefix('+').unwrap_or(text).to_lowercase();
    let (mantissa, exp_str) = match lower.split_once('e') {
        Some((m, e)) => (m, e),
        None => (lower.as_str(), "0"),
    };
    let exp: i64 = exp_str.parse().unwrap();
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    let combined = format!("{int_part}{frac_part}");
    let all = combined.trim_start_matches('0');
    let digits = all.trim_end_matches('0');
    let final_exp = exp - (frac_part.len() as i64) + (all.len() as i64) - (digits.len() as i64);
    Some(format!("{digits}e{final_exp}"))
}

fn is_annual_supply_missing_marker(text: &str) -> bool {
    re_annual_missing_marker().is_match(text.trim())
}

fn is_explicit_unknown_annual_supply(value: Option<&Value>) -> bool {
    value.and_then(Value::as_array).is_some_and(Vec::is_empty)
}

fn is_unknown_annual_supply_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.iter().all(|entry| {
            entry.as_object().is_some_and(|o| {
                o.get("@xml:lang")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                    && o.get("#text").is_some_and(Value::is_string)
                    && is_unknown_annual_supply_value(Some(entry))
            })
        }),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            trimmed.is_empty()
                || is_annual_supply_missing_marker(trimmed)
                || re_unknown_annual_prose().is_match(trimmed)
        }
        Some(Value::Object(map)) => match map.get("#text").and_then(Value::as_str) {
            Some(s) => {
                let trimmed = s.trim();
                trimmed.is_empty()
                    || is_annual_supply_missing_marker(trimmed)
                    || re_unknown_annual_prose().is_match(trimmed)
            }
            None => false,
        },
        _ => false,
    }
}

fn parse_localized_entries(value: Option<&Value>) -> Option<Vec<(String, String)>> {
    let items = as_vec(value);
    if items.is_empty() {
        return None;
    }
    let mut out: Vec<(String, String)> = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object()?;
        let lang = obj
            .get("@xml:lang")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_lowercase();
        let text = obj.get("#text").and_then(Value::as_str)?.trim().to_string();
        if out.iter().any(|(l, _)| l == &lang) {
            return None;
        }
        out.push((lang, text));
    }
    Some(out)
}

fn collect_process_required_field_issues(
    payload: &Map<String, Value>,
    allow_unknown_annual: bool,
) -> Vec<ValidationIssueItem> {
    let root = dataset_root(payload, "process");
    let modelling = root
        .get("modellingAndValidation")
        .and_then(Value::as_object);
    let Some(data_sources) = modelling
        .and_then(|m| m.get("dataSourcesTreatmentAndRepresentativeness"))
        .and_then(Value::as_object)
    else {
        return vec![ValidationIssueItem {
            code: "process_data_sources_treatment_missing".to_string(),
            message: "Process payload must include dataSourcesTreatmentAndRepresentativeness."
                .to_string(),
            path: DATA_SOURCES_TREATMENT_FIELD.to_string(),
        }];
    };

    let mut issues = Vec::new();
    let review_valid = as_vec(
        modelling
            .and_then(|m| m.get("validation"))
            .and_then(|v| v.get("review")),
    )
    .into_iter()
    .any(|item| {
        item.as_object()
            .and_then(|o| first_non_empty(o.get("@type")))
            .is_some()
    });
    if !review_valid {
        issues.push(ValidationIssueItem {
            code: "process_validation_review_missing".to_string(),
            message: "Process payload must include modellingAndValidation.validation.review."
                .to_string(),
            path: "processDataSet.modellingAndValidation.validation.review".to_string(),
        });
    }

    let compliance_valid = as_vec(
        modelling
            .and_then(|m| m.get("complianceDeclarations"))
            .and_then(|c| c.get("compliance")),
    )
    .into_iter()
    .any(|item| {
        let Some(obj) = item.as_object() else {
            return false;
        };
        let has_sys = obj
            .get("common:referenceToComplianceSystem")
            .and_then(Value::as_object)
            .and_then(|s| first_non_empty(s.get("@refObjectId")))
            .is_some();
        has_sys
            && REQUIRED_COMPLIANCE_FIELDS
                .iter()
                .all(|&f| first_non_empty(obj.get(f)).is_some())
    });
    if !compliance_valid {
        issues.push(ValidationIssueItem {
            code: "process_compliance_declaration_missing".to_string(),
            message: "Process payload must include modellingAndValidation.complianceDeclarations.compliance.".to_string(),
            path: "processDataSet.modellingAndValidation.complianceDeclarations.compliance"
                .to_string(),
        });
    }

    // Commissioner check.
    let comm_goal = root
        .get("administrativeInformation")
        .and_then(Value::as_object)
        .and_then(|a| a.get("common:commissionerAndGoal"))
        .and_then(Value::as_object);
    match comm_goal.and_then(|g| g.get("common:referenceToCommissioner")) {
        None | Some(Value::Null) => {
            issues.push(ValidationIssueItem {
                code: "process_commissioner_missing".to_string(),
                message: "Process payload must include administrativeInformation.common:commissionerAndGoal.common:referenceToCommissioner.".to_string(),
                path: COMMISSIONER_FIELD.to_string(),
            });
        }
        Some(Value::Array(arr)) if arr.is_empty() => {
            issues.push(ValidationIssueItem {
                code: "process_commissioner_empty".to_string(),
                message: "Process payload must include at least one non-empty contact reference in common:referenceToCommissioner.".to_string(),
                path: COMMISSIONER_FIELD.to_string(),
            });
        }
        Some(val) => {
            let valid = as_vec(Some(val)).into_iter().all(|item| {
                let Some(obj) = item.as_object() else {
                    return false;
                };
                if first_non_empty(obj.get("@refObjectId")).is_none() {
                    return false;
                }
                match first_non_empty(obj.get("@type")) {
                    None => true,
                    Some(t) => t.to_lowercase() == "contact data set",
                }
            });
            if !valid {
                issues.push(ValidationIssueItem {
                    code: "process_commissioner_invalid".to_string(),
                    message: "Process common:referenceToCommissioner entries must be contact data set references with non-empty @refObjectId.".to_string(),
                    path: COMMISSIONER_FIELD.to_string(),
                });
            }
        }
    }

    let annual_supply = data_sources.get("annualSupplyOrProductionVolume");
    let raw_list = as_vec(annual_supply);
    let typed_items: Vec<(&str, &str)> = raw_list
        .iter()
        .filter_map(|item| {
            let o = item.as_object()?;
            let text = o.get("#text").and_then(Value::as_str)?;
            let lang = o.get("@xml:lang").and_then(Value::as_str)?;
            Some((lang, text))
        })
        .collect();
    let unique_langs: BTreeSet<String> =
        typed_items.iter().map(|(l, _)| l.to_lowercase()).collect();
    let valid_annual = !typed_items.is_empty()
        && typed_items.len() == raw_list.len()
        && unique_langs.len() == typed_items.len()
        && typed_items.iter().enumerate().all(|(idx, (_, text))| {
            let trimmed = text.trim();
            !is_unknown_annual_supply_value(Some(raw_list[idx]))
                && !re_annual_unavailable().is_match(trimmed)
                && re_numeric_with_suffix().is_match(trimmed)
                && re_annual_period().is_match(trimmed)
        });

    if valid_annual || (allow_unknown_annual && is_explicit_unknown_annual_supply(annual_supply)) {
        return issues;
    }

    if typed_items.is_empty()
        || raw_list
            .iter()
            .any(|entry| is_unknown_annual_supply_value(Some(entry)))
        || typed_items
            .iter()
            .any(|(_, text)| re_annual_unavailable().is_match(text.trim()))
    {
        issues.push(ValidationIssueItem {
            code: "annual_supply_or_production_volume_missing".to_string(),
            message: "Process payload must include annualSupplyOrProductionVolume as numeric text with a unit or context suffix.".to_string(),
            path: ANNUAL_SUPPLY_FIELD.to_string(),
        });
        return issues;
    }

    if typed_items
        .iter()
        .all(|(_, text)| re_numeric_with_suffix().is_match(text.trim()))
        && typed_items
            .iter()
            .any(|(_, text)| !re_annual_period().is_match(text.trim()))
    {
        issues.push(ValidationIssueItem {
            code: "annual_supply_or_production_volume_not_annualized".to_string(),
            message: "annualSupplyOrProductionVolume must express an annualized amount such as \"3.6 MJ/year\" or \"3.6 MJ/年\", not a reference-flow description.".to_string(),
            path: ANNUAL_SUPPLY_FIELD.to_string(),
        });
        return issues;
    }

    issues.push(ValidationIssueItem {
        code: "annual_supply_or_production_volume_invalid".to_string(),
        message: "annualSupplyOrProductionVolume must start with a real number followed by a unit or context suffix.".to_string(),
        path: ANNUAL_SUPPLY_FIELD.to_string(),
    });
    issues
}

// --- Reference unit resolution (using pre-validated schema results from `tidas`) ---

struct RefUnitPassed<'a> {
    unit: String,
    exchange: &'a Map<String, Value>,
    dependencies: Vec<Value>,
}

enum RefUnitOutcome<'a> {
    Passed(RefUnitPassed<'a>),
    Unresolved {
        message: String,
        dependencies: Vec<Value>,
    },
    Failed {
        message: String,
        dependencies: Vec<Value>,
    },
}

fn resolve_process_reference_unit<'a>(
    payload: &'a Map<String, Value>,
    documents: &[Value],
    ref_schema_ok: &BTreeMap<String, bool>,
) -> RefUnitOutcome<'a> {
    let mut dependencies: Vec<Value> = Vec::new();
    let root = dataset_root(payload, "process");
    let quant_ref = root
        .get("processInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(Value::as_object);
    let ids = as_vec(quant_ref.and_then(|q| q.get("referenceToReferenceFlow")));
    let ref_type_ok = quant_ref
        .and_then(|q| q.get("@type"))
        .and_then(Value::as_str)
        == Some("Reference flow(s)");
    let ref_id = ids
        .first()
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()));
    if !ref_type_ok || ids.len() != 1 || ref_id.is_none() {
        return RefUnitOutcome::Failed {
            message: "Annual projection requires one explicit quantitative reference exchange."
                .to_string(),
            dependencies,
        };
    }
    let ref_id = ref_id.unwrap();
    let exchanges: Vec<&Map<String, Value>> =
        as_vec(root.get("exchanges").and_then(|e| e.get("exchange")))
            .into_iter()
            .filter_map(Value::as_object)
            .collect();
    let matches: Vec<&Map<String, Value>> = exchanges
        .into_iter()
        .filter(|x| x.get("@dataSetInternalID").and_then(Value::as_str) == Some(ref_id))
        .collect();
    if matches.len() != 1 {
        return RefUnitOutcome::Failed {
            message: "Quantitative reference exchange is missing or ambiguous.".to_string(),
            dependencies,
        };
    }
    let exchange = matches[0];

    let read_ref = |value: Option<&Value>,
                    kind: &str,
                    deps: &mut Vec<Value>|
     -> Result<&Map<String, Value>, (bool, String)> {
        let (wrapper, info_key) = kind_wrapper_and_info(kind);
        let expected_ref_type = match kind {
            "flow" => "flow data set",
            "flowproperty" => "flow property data set",
            _ => "unit group data set",
        };
        let refs = as_vec(value);
        let Some(ref_obj) = refs.first().and_then(|v| v.as_object()) else {
            return Err((
                false,
                format!("Annual projection requires one exact {kind} reference."),
            ));
        };
        let id = ref_obj.get("@refObjectId").and_then(Value::as_str);
        let ver = ref_obj.get("@version").and_then(Value::as_str);
        if refs.len() != 1
            || ref_obj.get("@type").and_then(Value::as_str) != Some(expected_ref_type)
            || !id.is_some_and(is_uuid_lower)
            || !ver.is_some_and(is_exact_version)
        {
            return Err((
                false,
                format!("Annual projection requires one exact {kind} reference."),
            ));
        }
        let id = id.unwrap();
        let ver = ver.unwrap();
        let matched: Vec<&Value> = documents
            .iter()
            .filter(|doc| {
                let Some(ds) = doc.get(wrapper).and_then(Value::as_object) else {
                    return false;
                };
                ds.get(info_key)
                    .and_then(|i| i.get("dataSetInformation"))
                    .and_then(|d| d.get("common:UUID"))
                    .and_then(Value::as_str)
                    == Some(id)
                    && ds
                        .get("administrativeInformation")
                        .and_then(|a| a.get("publicationAndOwnership"))
                        .and_then(|p| p.get("common:dataSetVersion"))
                        .and_then(Value::as_str)
                        == Some(ver)
            })
            .collect();
        if matched.is_empty() {
            return Err((
                true,
                format!("Provide exact {kind} {id}@{ver} for annual evidence."),
            ));
        }
        let hash = sha256_json(matched[0]);
        let schema_ok = ref_schema_ok
            .get(&format!("{kind}:{hash}"))
            .copied()
            .unwrap_or(false);
        if matched.len() != 1 || !schema_ok {
            return Err((
                false,
                format!("Exact {kind} evidence is ambiguous or schema-invalid."),
            ));
        }
        deps.push(json!({
            "type": kind,
            "id": id,
            "version": ver,
            "content_sha256": hash,
        }));
        Ok(matched[0].as_object().unwrap())
    };

    let flow = match read_ref(
        exchange.get("referenceToFlowDataSet"),
        "flow",
        &mut dependencies,
    ) {
        Ok(doc) => doc,
        Err((true, message)) => {
            return RefUnitOutcome::Unresolved {
                message,
                dependencies,
            };
        }
        Err((false, message)) => {
            return RefUnitOutcome::Failed {
                message,
                dependencies,
            };
        }
    };
    if !collect_flow_reference_property_issues(flow).is_empty() {
        return RefUnitOutcome::Failed {
            message: "Reference Flow property factors or internal identities are invalid."
                .to_string(),
            dependencies,
        };
    }
    let flow_root = dataset_root(flow, "flow");
    let flow_type = flow_root
        .get("modellingAndValidation")
        .and_then(|m| m.get("LCIMethod"))
        .and_then(|l| l.get("typeOfDataSet"))
        .and_then(Value::as_str);
    if !matches!(flow_type, Some("Product flow" | "Waste flow")) {
        return RefUnitOutcome::Failed {
            message: "Annual batch reference must be a Product or Waste Flow.".to_string(),
            dependencies,
        };
    }
    let prop_id = flow_root
        .get("flowInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceFlowProperty"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let prop = as_vec(
        flow_root
            .get("flowProperties")
            .and_then(|p| p.get("flowProperty")),
    )
    .into_iter()
    .filter_map(Value::as_object)
    .find(|p| p.get("@dataSetInternalID").and_then(Value::as_str) == Some(prop_id))
    .unwrap();
    let prop_doc = match read_ref(
        prop.get("referenceToFlowPropertyDataSet"),
        "flowproperty",
        &mut dependencies,
    ) {
        Ok(doc) => doc,
        Err((true, message)) => {
            return RefUnitOutcome::Unresolved {
                message,
                dependencies,
            };
        }
        Err((false, message)) => {
            return RefUnitOutcome::Failed {
                message,
                dependencies,
            };
        }
    };
    let prop_root = dataset_root(prop_doc, "flowproperty");
    let group_doc = match read_ref(
        prop_root
            .get("flowPropertiesInformation")
            .and_then(|i| i.get("quantitativeReference"))
            .and_then(|q| q.get("referenceToReferenceUnitGroup")),
        "unitgroup",
        &mut dependencies,
    ) {
        Ok(doc) => doc,
        Err((true, message)) => {
            return RefUnitOutcome::Unresolved {
                message,
                dependencies,
            };
        }
        Err((false, message)) => {
            return RefUnitOutcome::Failed {
                message,
                dependencies,
            };
        }
    };
    if !collect_unitgroup_content_issues(group_doc).is_empty() {
        return RefUnitOutcome::Failed {
            message: "Reference UnitGroup has invalid internal identities.".to_string(),
            dependencies,
        };
    }
    let group_root = dataset_root(group_doc, "unitgroup");
    let unit_id = group_root
        .get("unitGroupInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceUnit"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let units: Vec<&Map<String, Value>> =
        as_vec(group_root.get("units").and_then(|u| u.get("unit")))
            .into_iter()
            .filter_map(Value::as_object)
            .collect();
    let unit = units
        .iter()
        .copied()
        .find(|u| u.get("@dataSetInternalID").and_then(Value::as_str) == Some(unit_id))
        .unwrap();
    let unit_name = unit
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    if units
        .iter()
        .any(|u| flow_property_factor(u.get("meanValue")) == FactorKind::Invalid)
        || flow_property_factor(unit.get("meanValue")) != FactorKind::One
        || unit_name.is_none()
    {
        return RefUnitOutcome::Failed {
            message: "Reference unit must have a finite factor of exactly one; all unit factors must be positive.".to_string(),
            dependencies,
        };
    }
    RefUnitOutcome::Passed(RefUnitPassed {
        unit: unit_name.unwrap().to_string(),
        exchange,
        dependencies,
    })
}

fn value_as_js_string(val: Option<&Value>) -> String {
    match val {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

struct AnnualVolumeReport {
    status: &'static str,
    issues: Vec<ValidationIssueItem>,
    json: Value,
}

fn analyze_process_annual_volume(
    payload: &Map<String, Value>,
    documents: &[Value],
    ref_schema_ok: &BTreeMap<String, bool>,
    allow_unknown_annual: bool,
) -> AnnualVolumeReport {
    let payload_val = Value::Object(payload.clone());
    let candidate_sha256 = sha256_json(&payload_val);
    let root = dataset_root(payload, "process");
    let sources = root
        .get("modellingAndValidation")
        .and_then(|m| m.get("dataSourcesTreatmentAndRepresentativeness"))
        .and_then(Value::as_object);
    let annual_val = sources.and_then(|s| s.get("annualSupplyOrProductionVolume"));

    if allow_unknown_annual && is_explicit_unknown_annual_supply(annual_val) {
        return AnnualVolumeReport {
            status: "accepted_unknown",
            issues: Vec::new(),
            json: json!({
                "status": "accepted_unknown",
                "policy": PROCESS_UNKNOWN_ANNUAL_POLICY,
                "representation": "unknown_annual_opt_in",
                "ruleVerification": false,
                "candidate_sha256": candidate_sha256,
                "issues": [],
            }),
        };
    }

    let make = |status: &'static str,
                code: Option<&str>,
                message: Option<&str>,
                path: &str,
                extra: Option<(&str, Value)>|
     -> AnnualVolumeReport {
        let issues = match (code, message) {
            (Some(c), Some(m)) => vec![ValidationIssueItem {
                code: c.to_string(),
                message: m.to_string(),
                path: path.to_string(),
            }],
            _ => Vec::new(),
        };
        let mut obj = Map::new();
        obj.insert("status".to_string(), json!(status));
        obj.insert("candidate_sha256".to_string(), json!(candidate_sha256));
        obj.insert(
            "issues".to_string(),
            Value::Array(issues.iter().map(ValidationIssueItem::to_json).collect()),
        );
        if let Some((k, v)) = extra {
            obj.insert(k.to_string(), v);
        }
        AnnualVolumeReport {
            status,
            issues,
            json: Value::Object(obj),
        }
    };

    let values = parse_localized_entries(annual_val);
    if values
        .as_ref()
        .is_some_and(|list| list.iter().any(|(_, t)| is_annual_supply_missing_marker(t)))
    {
        return make(
            "failed",
            Some("annual_supply_or_production_volume_missing"),
            Some("An explicit missing-data marker cannot establish an annual quantity."),
            ANNUAL_SUPPLY_FIELD,
            None,
        );
    }
    let Some(values) = values else {
        return make("not_applicable", None, None, ANNUAL_SUPPLY_FIELD, None);
    };
    if values.iter().any(|(_, t)| !re_quantity().is_match(t)) {
        return if values.iter().any(|(_, t)| re_annual_period().is_match(t)) {
            make(
                "failed",
                Some("annual_volume_format_unsupported"),
                Some(
                    "Use a complete annual quantity and unit. A parenthetical unit label must match the stated unit.",
                ),
                ANNUAL_SUPPLY_FIELD,
                None,
            )
        } else {
            make("not_applicable", None, None, ANNUAL_SUPPLY_FIELD, None)
        };
    }

    let numbers: Vec<Option<String>> = values
        .iter()
        .map(|(_, t)| {
            let caps = re_quantity().captures(t).unwrap();
            decimal_identity(caps.get(1).unwrap().as_str())
        })
        .collect();
    if numbers.iter().any(|n| n.is_none() || n != &numbers[0]) {
        return make(
            "failed",
            Some("annual_volume_quantity_conflict"),
            Some("Annual quantities must be finite, positive and equivalent across languages."),
            ANNUAL_SUPPLY_FIELD,
            None,
        );
    }
    let num0 = numbers[0].as_deref().unwrap();

    let mut units: BTreeMap<String, String> = BTreeMap::new();
    for (lang, text) in &values {
        if !re_annual_period().is_match(text) {
            continue;
        }
        let suffix = re_quantity()
            .captures(text)
            .unwrap()
            .get(2)
            .unwrap()
            .as_str();
        match parse_annual_unit(suffix) {
            AnnualUnitReading::Unsupported => {
                return make(
                    "failed",
                    Some("annual_volume_format_unsupported"),
                    Some(
                        "Use a complete annual quantity and unit. A parenthetical unit label must match the stated unit.",
                    ),
                    ANNUAL_SUPPLY_FIELD,
                    None,
                );
            }
            AnnualUnitReading::Conflict => {
                return make(
                    "failed",
                    Some("annual_volume_unit_conflict"),
                    Some("The parenthetical label conflicts with the annual unit."),
                    ANNUAL_SUPPLY_FIELD,
                    None,
                );
            }
            AnnualUnitReading::Explicit(unit) => {
                units.insert(lang.clone(), unit);
            }
        }
    }
    let distinct_units: BTreeSet<&str> = units.values().map(String::as_str).collect();
    if distinct_units.len() > 1 {
        return make(
            "failed",
            Some("annual_volume_unit_conflict"),
            Some("Annual units must agree across languages."),
            ANNUAL_SUPPLY_FIELD,
            None,
        );
    }
    if units.len() == values.len() {
        return make(
            "passed",
            None,
            None,
            ANNUAL_SUPPLY_FIELD,
            Some(("representation", json!("explicit_annual"))),
        );
    }

    let ds_type = root
        .get("modellingAndValidation")
        .and_then(|m| m.get("LCIMethodAndAllocation"))
        .and_then(|l| l.get("typeOfDataSet"))
        .and_then(Value::as_str);
    if !matches!(
        ds_type,
        Some("Unit process, single operation" | "Unit process, black box")
    ) {
        return make(
            "failed",
            Some("annual_volume_basis_unsupported"),
            Some(
                "One-reference-batch fallback applies only to an explicitly declared unit process.",
            ),
            ANNUAL_METHOD_FIELD,
            None,
        );
    }
    let basis = parse_localized_entries(
        sources.and_then(|s| s.get("dataTreatmentAndExtrapolationsPrinciples")),
    );
    let Some(basis) = basis.filter(|b| {
        b.len() == values.len()
            && b.iter()
                .all(|(bl, _)| values.iter().any(|(vl, _)| vl == bl))
    }) else {
        return make(
            "failed",
            Some("annual_volume_basis_missing"),
            Some(
                "Platform projection requires matching localized annual derivation in dataTreatmentAndExtrapolationsPrinciples.",
            ),
            ANNUAL_METHOD_FIELD,
            None,
        );
    };

    let mut parsed_basis = Vec::with_capacity(basis.len());
    for (lang, text) in &basis {
        let caps = match lang.as_str() {
            "en" => re_basis_en().captures(text),
            "zh" => re_basis_zh().captures(text),
            _ => None,
        };
        let Some(c) = caps else {
            return make(
                "failed",
                Some("annual_volume_basis_unsupported"),
                Some(
                    "Use the documented one-reference-batch-per-year declaration; arbitrary prose, negations and unsupported fallback assumptions cannot establish annual evidence.",
                ),
                ANNUAL_METHOD_FIELD,
                None,
            );
        };
        parsed_basis.push((
            c.get(1).unwrap().as_str().to_string(),
            c.get(2).unwrap().as_str().to_string(),
            c.get(3).unwrap().as_str().to_string(),
            c.get(4).unwrap().as_str().to_string(),
        ));
    }

    let resolved = match resolve_process_reference_unit(payload, documents, ref_schema_ok) {
        RefUnitOutcome::Passed(ok) => ok,
        RefUnitOutcome::Unresolved {
            message,
            dependencies,
        } => {
            return make(
                "unresolved",
                Some("annual_volume_reference_unresolved"),
                Some(&message),
                ANNUAL_SUPPLY_FIELD,
                Some(("dependencies", Value::Array(dependencies))),
            );
        }
        RefUnitOutcome::Failed {
            message,
            dependencies,
        } => {
            return make(
                "failed",
                Some("annual_volume_reference_unresolved"),
                Some(&message),
                ANNUAL_SUPPLY_FIELD,
                Some(("dependencies", Value::Array(dependencies))),
            );
        }
    };

    let mean = decimal_identity(&value_as_js_string(resolved.exchange.get("meanAmount")));
    let resulting = resolved.exchange.get("resultingAmount");
    if mean.is_none()
        || (resulting.is_some()
            && decimal_identity(&value_as_js_string(resulting)).as_deref() != mean.as_deref())
    {
        return make(
            "failed",
            Some("annual_volume_reference_amount_conflict"),
            Some("Reference batch amount must be positive and unambiguous."),
            ANNUAL_SUPPLY_FIELD,
            None,
        );
    }
    let mean = mean.unwrap();
    let ref_flow = as_vec(resolved.exchange.get("referenceToFlowDataSet"))
        .into_iter()
        .find_map(Value::as_object);
    let descriptions = parse_localized_entries(
        resolved
            .exchange
            .get("functionalUnitOrOther")
            .or_else(|| ref_flow.and_then(|r| r.get("common:shortDescription"))),
    );
    let canonical_unit = unit_identity(&resolved.unit);

    for (idx, (lang, _)) in basis.iter().enumerate() {
        let (m1, m2, m3, m4) = &parsed_basis[idx];
        if decimal_identity(m1).as_deref() != Some(num0)
            || decimal_identity(m3).as_deref() != Some(mean.as_str())
            || num0 != mean
            || unit_identity(m2) != canonical_unit
            || unit_identity(m4) != canonical_unit
        {
            return make(
                "failed",
                Some("annual_volume_basis_conflict"),
                Some(
                    "Annual value, reference batch, units and one-batch derivation must agree in every language.",
                ),
                ANNUAL_METHOD_FIELD,
                None,
            );
        }
        let text = &values.iter().find(|(vl, _)| vl == lang).unwrap().1;
        if let Some(explicit_unit) = units.get(lang) {
            if explicit_unit != canonical_unit {
                return make(
                    "failed",
                    Some("annual_volume_unit_conflict"),
                    Some("Annual unit differs from the exact reference unit."),
                    ANNUAL_SUPPLY_FIELD,
                    None,
                );
            }
        } else {
            let suffix = re_quantity()
                .captures(text)
                .unwrap()
                .get(2)
                .unwrap()
                .as_str();
            let desc = descriptions
                .as_ref()
                .and_then(|ds| ds.iter().find(|(dl, _)| dl == lang))
                .map(|(_, t)| t.as_str());
            let expected_prefixed = desc.map(|d| format!("{} {d}", resolved.unit));
            if desc.is_none_or(|d| suffix != d && expected_prefixed.as_deref() != Some(suffix)) {
                return make(
                    "failed",
                    Some("annual_volume_projection_mismatch"),
                    Some(
                        "Display suffix must match this reference exchange’s localized functional unit or Flow description.",
                    ),
                    ANNUAL_SUPPLY_FIELD,
                    None,
                );
            }
        }
    }

    let amount_str = re_quantity()
        .captures(&values[0].1)
        .unwrap()
        .get(1)
        .unwrap()
        .as_str()
        .to_string();
    let methodology: Vec<Value> = basis
        .iter()
        .map(|(lang, text)| {
            json!({
                "language": lang,
                "path": ANNUAL_METHOD_FIELD,
                "text_sha256": sha256_json(&Value::String(text.clone())),
            })
        })
        .collect();
    AnnualVolumeReport {
        status: "passed",
        issues: Vec::new(),
        json: json!({
            "status": "passed",
            "candidate_sha256": candidate_sha256,
            "issues": [],
            "representation": "platform_projection",
            "unit": resolved.unit,
            "amount": amount_str,
            "period": "year",
            "basis": "one_reference_batch_per_year",
            "dependencies": resolved.dependencies,
            "methodology": methodology,
        }),
    }
}

// --- Validation layers ---

fn is_duplicate_language_raw_issue(issue: &Value) -> bool {
    issue.get("code").and_then(Value::as_str) == Some("duplicate_language_entry")
        || issue
            .get("params")
            .and_then(|p| p.get("validationCode"))
            .and_then(Value::as_str)
            == Some("duplicate_language_entry")
}

fn normalize_raw_schema_issue(issue: &Value) -> ValidationIssueItem {
    let raw_code = issue
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("custom");
    let custom = issue
        .get("params")
        .and_then(|p| p.get("validationCode"))
        .and_then(Value::as_str);
    let code = if raw_code == "custom" {
        custom.unwrap_or("custom")
    } else {
        raw_code
    };
    ValidationIssueItem {
        path: normalize_issue_path(issue.get("path")),
        message: issue
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Validation failed")
            .to_string(),
        code: code.to_string(),
    }
}

fn extract_language_issues(raw_issues: &[Value]) -> Vec<ValidationIssueItem> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for issue in raw_issues {
        let projected = normalize_raw_schema_issue(issue);
        let last_is_lang = issue
            .get("path")
            .and_then(Value::as_array)
            .and_then(|arr| arr.last())
            .and_then(Value::as_str)
            == Some("@xml:lang");
        if is_duplicate_language_raw_issue(issue)
            || last_is_lang
            || projected.code.starts_with("localized_text_")
        {
            let key =
                serde_json::to_string(&json!([projected.path, projected.code, projected.message]))
                    .unwrap();
            if seen.insert(key) {
                out.push(projected);
            }
        }
    }
    out
}

fn build_layer_json(passed: bool, issues: &[ValidationIssueItem]) -> Value {
    json!({
        "status": if passed { "passed" } else { "failed" },
        "issue_count": issues.len(),
        "issues": issues.iter().map(ValidationIssueItem::to_json).collect::<Vec<_>>(),
    })
}

struct ValidationLayersOutput {
    payload_sha256: String,
    schema_passed: bool,
    authoring_passed: bool,
    content_passed: bool,
    multilingual_passed: bool,
    schema_issues: Vec<ValidationIssueItem>,
    multilingual_issues: Vec<ValidationIssueItem>,
    json: Value,
}

fn build_dataset_validation_layers(
    payload: &Map<String, Value>,
    schema_ok: bool,
    raw_schema_issues: &[Value],
    authoring_issues: &[ValidationIssueItem],
    content_issues: &[ValidationIssueItem],
) -> ValidationLayersOutput {
    let schema_issues: Vec<ValidationIssueItem> = raw_schema_issues
        .iter()
        .map(normalize_raw_schema_issue)
        .collect();
    let multilingual_issues = extract_language_issues(raw_schema_issues);
    let payload_sha256 = sha256_json(&Value::Object(payload.clone()));
    let json_val = json!({
        "schema": build_layer_json(schema_ok, &schema_issues),
        "authoring_evidence": build_layer_json(authoring_issues.is_empty(), authoring_issues),
        "content": build_layer_json(content_issues.is_empty(), content_issues),
        "multilingual": build_layer_json(multilingual_issues.is_empty(), &multilingual_issues),
    });
    ValidationLayersOutput {
        payload_sha256,
        schema_passed: schema_ok,
        authoring_passed: authoring_issues.is_empty(),
        content_passed: content_issues.is_empty(),
        multilingual_passed: multilingual_issues.is_empty(),
        schema_issues,
        multilingual_issues,
        json: json_val,
    }
}

// --- Process semantics + flow reference names ---

struct ParsedSemanticContext {
    invalid_bindings: Vec<String>,
    candidate_sha256: Option<String>,
    allocation_transformation: Option<Map<String, Value>>,
    flow_documents: Vec<Value>,
}

fn semantic_context_from_input(row: &Map<String, Value>) -> ParsedSemanticContext {
    let mut invalid_bindings = Vec::new();
    let supplied = row.get("semantic_context");
    if supplied.is_some() && !supplied.unwrap().is_object() {
        invalid_bindings.push("semantic_context".to_string());
    }
    let ctx = supplied.and_then(Value::as_object);
    if let Some(raw_inv) = ctx.and_then(|c| c.get("invalid_bindings")) {
        if let Some(arr) = raw_inv.as_array()
            && arr.iter().all(Value::is_string)
        {
            invalid_bindings.extend(arr.iter().map(|v| v.as_str().unwrap().to_string()));
        } else {
            invalid_bindings.push("semantic_context.invalid_bindings".to_string());
        }
    }
    let mut flow_documents = Vec::new();
    if let Some(raw_flows) = ctx.and_then(|c| c.get("flow_documents")) {
        if let Some(arr) = raw_flows.as_array()
            && arr.iter().all(Value::is_object)
        {
            flow_documents.extend(arr.iter().cloned());
        } else {
            invalid_bindings.push("semantic_context.flow_documents".to_string());
            if let Some(arr) = raw_flows.as_array() {
                flow_documents.extend(arr.iter().filter(|v| v.is_object()).cloned());
            }
        }
    }
    let mut candidate_sha256 = None;
    if let Some(raw_sha) = ctx.and_then(|c| c.get("candidate_sha256")) {
        match raw_sha.as_str() {
            Some(s) if is_sha256_lower(s) => candidate_sha256 = Some(s.to_string()),
            Some(s) => {
                invalid_bindings.push("semantic_context.candidate_sha256".to_string());
                candidate_sha256 = Some(s.to_string());
            }
            None => invalid_bindings.push("semantic_context.candidate_sha256".to_string()),
        }
    }
    let top = row.get("allocation_transformation");
    let nested = ctx.and_then(|c| c.get("allocation_transformation"));
    let transformation = match (top, nested) {
        (None, None) => None,
        (None, Some(n)) => Some(n.as_object().cloned().unwrap_or_default()),
        (Some(t), None) => Some(t.as_object().cloned().unwrap_or_default()),
        (Some(t), Some(n)) => {
            if sha256_json(t) != sha256_json(n) {
                Some(Map::new())
            } else {
                Some(t.as_object().cloned().unwrap_or_default())
            }
        }
    };
    ParsedSemanticContext {
        invalid_bindings,
        candidate_sha256,
        allocation_transformation: transformation,
        flow_documents,
    }
}

fn distinct_reference_documents(documents: &[Value]) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for doc in documents {
        let hash = sha256_json(doc);
        if seen.insert(hash) {
            out.push(doc.clone());
        }
    }
    out
}

fn prepare_flow_evidence(
    flow_docs: &[Value],
    ref_schema_ok: &BTreeMap<String, bool>,
) -> (Vec<Value>, Vec<ValidationIssueItem>) {
    let mut valid_evidence = Vec::new();
    let mut issues = Vec::new();
    for (idx, doc) in flow_docs.iter().enumerate() {
        let hash = sha256_json(doc);
        if !ref_schema_ok
            .get(&format!("flow:{hash}"))
            .copied()
            .unwrap_or(false)
        {
            issues.push(ValidationIssueItem {
                path: format!("semantic_context.flow_documents.{idx}"),
                code: "allocation_flow_document_schema_invalid".to_string(),
                message: "Exact Flow evidence must satisfy the pinned Flow schema.".to_string(),
            });
            continue;
        }
        let root = doc.get("flowDataSet").and_then(Value::as_object);
        let uuid = root
            .and_then(|r| r.get("flowInformation"))
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("common:UUID"))
            .and_then(Value::as_str);
        let version = root
            .and_then(|r| r.get("administrativeInformation"))
            .and_then(|a| a.get("publicationAndOwnership"))
            .and_then(|p| p.get("common:dataSetVersion"))
            .and_then(Value::as_str);
        let ftype = root
            .and_then(|r| r.get("modellingAndValidation"))
            .and_then(|m| m.get("LCIMethod"))
            .and_then(|l| l.get("typeOfDataSet"))
            .and_then(Value::as_str);
        match (uuid, version, ftype) {
            (Some(u), Some(v), Some(t)) => {
                valid_evidence.push(json!({
                    "uuid": u,
                    "version": v,
                    "type": t,
                    "contentHash": hash,
                }));
            }
            _ => {
                issues.push(ValidationIssueItem {
                    path: format!("semantic_context.flow_documents.{idx}"),
                    code: "allocation_flow_document_invalid".to_string(),
                    message: "Complete exact Flow identity, version and type are required."
                        .to_string(),
                });
            }
        }
    }
    (valid_evidence, issues)
}

fn finalize_allocation_semantics(
    payload: &Map<String, Value>,
    sem_ctx: &ParsedSemanticContext,
    raw_analysis: &Value,
    valid_flow_evidence: &[Value],
    flow_context_issues: &[ValidationIssueItem],
) -> (String, Vec<ValidationIssueItem>, Value) {
    let candidate_sha256 = sha256_json(&Value::Object(payload.clone()));
    let mut context_issues = Vec::new();
    for path in &sem_ctx.invalid_bindings {
        context_issues.push(ValidationIssueItem {
            path: path.clone(),
            code: "allocation_semantic_binding_invalid".to_string(),
            message: "A supplied semantic evidence binding has an invalid shape or value."
                .to_string(),
        });
    }
    if let Some(expected_sha) = sem_ctx.candidate_sha256.as_deref()
        && expected_sha != candidate_sha256
    {
        context_issues.push(ValidationIssueItem {
            path: "<root>".to_string(),
            code: "allocation_candidate_evidence_stale".to_string(),
            message: "Semantic context belongs to different candidate bytes.".to_string(),
        });
    }
    if let Some(tx) = &sem_ctx.allocation_transformation
        && (tx.get("profile").and_then(Value::as_str)
            != Some("tiangong.resulting-process-allocation.v1")
            || tx.get("candidate_sha256").and_then(Value::as_str)
                != Some(candidate_sha256.as_str()))
    {
        context_issues.push(ValidationIssueItem {
            path: "allocation_transformation".to_string(),
            code: "allocation_transformation_evidence_stale".to_string(),
            message: "Generated candidate changed after provenance qualification; rebuild against the exact source instances.".to_string(),
        });
    }
    context_issues.extend(flow_context_issues.iter().cloned());

    let mut issues = context_issues.clone();
    if let Some(raw_issues) = raw_analysis
        .get("validationIssues")
        .and_then(Value::as_array)
    {
        for raw in raw_issues {
            issues.push(ValidationIssueItem {
                code: raw
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("custom")
                    .to_string(),
                message: raw
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Semantic validation failed")
                    .to_string(),
                path: normalize_issue_path(raw.get("path")),
            });
        }
    }
    let complete = raw_analysis
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let valid = raw_analysis
        .get("valid")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status = if !context_issues.is_empty() {
        "failed"
    } else if !complete {
        "unresolved"
    } else if valid {
        "passed"
    } else {
        "failed"
    };
    let profile = raw_analysis
        .get("profile")
        .cloned()
        .unwrap_or_else(|| json!("tidas.process-allocation-reference.v1"));
    let tolerance = raw_analysis
        .get("tolerance")
        .cloned()
        .unwrap_or_else(|| json!(0.0010000001));
    let deps: Vec<Value> = valid_flow_evidence
        .iter()
        .map(|f| {
            json!({
                "uuid": f["uuid"],
                "version": f["version"],
                "content_sha256": f["contentHash"],
            })
        })
        .collect();
    let options_sha256 = sha256_json(&json!({
        "profile": profile,
        "tolerance": tolerance,
    }));
    let mut obj = Map::new();
    obj.insert("status".to_string(), json!(status));
    obj.insert("issue_count".to_string(), json!(issues.len()));
    obj.insert(
        "issues".to_string(),
        Value::Array(issues.iter().map(ValidationIssueItem::to_json).collect()),
    );
    obj.insert("profile".to_string(), profile);
    obj.insert("tolerance".to_string(), tolerance);
    obj.insert("candidate_sha256".to_string(), json!(candidate_sha256));
    obj.insert("dependencies".to_string(), Value::Array(deps));
    obj.insert("options_sha256".to_string(), json!(options_sha256));
    obj.insert(
        "coverage".to_string(),
        raw_analysis
            .get("coverage")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    if let Some(r) = raw_analysis.get("reference") {
        obj.insert("reference".to_string(), r.clone());
    }
    if let Some(interp) = raw_analysis.get("interpretations") {
        obj.insert("interpretations".to_string(), interp.clone());
    }
    (status.to_string(), issues, Value::Object(obj))
}

fn finalize_flow_reference_names(
    payload: &Map<String, Value>,
    raw_refs: &Value,
    flow_docs: &[Value],
) -> (String, Vec<ValidationIssueItem>, Value) {
    let coverage = raw_refs
        .get("coverage")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let complete = raw_refs
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let any_invalid = coverage
        .iter()
        .any(|c| c.get("status").and_then(Value::as_str) == Some("invalid"));
    let status = if any_invalid {
        "failed"
    } else if complete {
        "passed"
    } else {
        "unresolved"
    };
    let cov_keys: BTreeSet<(String, String)> = coverage
        .iter()
        .filter_map(|c| {
            Some((
                c.get("uuid")?.as_str()?.to_string(),
                c.get("version")?.as_str()?.to_string(),
            ))
        })
        .collect();
    let deps: Vec<Value> = flow_docs
        .iter()
        .filter_map(|doc| {
            let root = doc.get("flowDataSet")?.as_object()?;
            let uuid = root
                .get("flowInformation")?
                .get("dataSetInformation")?
                .get("common:UUID")?
                .as_str()?;
            let ver = root
                .get("administrativeInformation")?
                .get("publicationAndOwnership")?
                .get("common:dataSetVersion")?
                .as_str()?;
            if cov_keys.contains(&(uuid.to_string(), ver.to_string())) {
                Some(json!({
                    "uuid": uuid,
                    "version": ver,
                    "content_sha256": sha256_json(doc),
                }))
            } else {
                None
            }
        })
        .collect();
    let mut normalized_issues = Vec::new();
    let mut issue_values = Vec::new();
    if let Some(raw_issues) = raw_refs.get("validationIssues").and_then(Value::as_array) {
        for raw in raw_issues {
            let path = normalize_issue_path(raw.get("path"));
            let code = raw
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("custom")
                .to_string();
            let message = raw
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Flow reference name mismatch")
                .to_string();
            let mut copy = raw.as_object().cloned().unwrap_or_default();
            copy.insert("path".to_string(), json!(path));
            issue_values.push(Value::Object(copy));
            normalized_issues.push(ValidationIssueItem {
                path,
                code,
                message,
            });
        }
    }
    let report = json!({
        "profile": raw_refs.get("profile").cloned().unwrap_or_else(|| json!("tidas.process-flow-reference-name.v1")),
        "complete": complete,
        "status": status,
        "coverage_count": coverage.len(),
        "issue_count": issue_values.len(),
        "coverage": coverage,
        "issues": issue_values,
        "candidate_sha256": sha256_json(&Value::Object(payload.clone())),
        "dependencies": deps,
    });
    (status.to_string(), normalized_issues, report)
}

fn prevalidate_reference_documents(
    ref_docs: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<BTreeMap<String, bool>, AppError> {
    let mut schema_items = Vec::new();
    let mut keys = Vec::new();
    let mut seen = BTreeSet::new();
    for doc in ref_docs {
        let Some(obj) = doc.as_object() else {
            continue;
        };
        for (wrapper, kind) in [
            ("flowDataSet", "flow"),
            ("flowPropertyDataSet", "flowproperty"),
            ("unitGroupDataSet", "unitgroup"),
        ] {
            if obj.get(wrapper).is_some_and(Value::is_object) {
                let key = format!("{kind}:{}", sha256_json(doc));
                if seen.insert(key.clone()) {
                    keys.push(key);
                    schema_items.push(json!({
                        "category": tidas_category(kind),
                        "document": doc,
                    }));
                }
            }
        }
    }
    let mut map = BTreeMap::new();
    if schema_items.is_empty() {
        return Ok(map);
    }
    let analysis = run_document_analysis(
        &json!({
            "operation": "validate_schema",
            "items": schema_items,
        }),
        cwd,
        env,
        runner,
        None,
    )?;
    if let Some(results) = analysis.get("results").and_then(Value::as_array) {
        for (key, res) in keys.into_iter().zip(results.iter()) {
            map.insert(key, res.get("ok").and_then(Value::as_bool).unwrap_or(false));
        }
    }
    Ok(map)
}

// =========================================================================
// C. Inventory Triage validation, summaries & `dataset process|flow triage`
// =========================================================================

fn triage_err(message: impl Into<String>) -> AppError {
    AppError::cli("TRIAGE_INPUT_INVALID", message, 2)
}

fn validate_triage_subject(
    value: Option<&Value>,
    expected_kind: &str,
    label: &str,
) -> Result<(), AppError> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err(triage_err(format!(
            "{label} must declare kind \"{expected_kind}\" with non-empty id and version."
        )));
    };
    if obj.get("kind").and_then(Value::as_str) != Some(expected_kind)
        || first_non_empty(obj.get("id")).is_none()
        || first_non_empty(obj.get("version")).is_none()
    {
        return Err(triage_err(format!(
            "{label} must declare kind \"{expected_kind}\" with non-empty id and version."
        )));
    }
    Ok(())
}

fn validate_triage_flow_evidence(value: Option<&Value>, label: &str) -> Result<(), AppError> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err(triage_err(format!("{label} must be a JSON object.")));
    };
    validate_triage_subject(obj.get("subject"), "flow", &format!("{label}.subject"))?;
    if !obj
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| ALLOWED_FLOW_TYPES.contains(&t))
    {
        return Err(triage_err(format!(
            "{label}.type must be Product, Waste, Elementary, or Other."
        )));
    }
    if !obj.get("unit").is_some_and(Value::is_string) {
        return Err(triage_err(format!("{label}.unit must be a string.")));
    }
    Ok(())
}

fn validate_triage_exchange_evidence(value: Option<&Value>, label: &str) -> Result<(), AppError> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err(triage_err(format!("{label} must be a JSON object.")));
    };
    if first_non_empty(obj.get("id")).is_none() {
        return Err(triage_err(format!(
            "{label}.id must be a non-empty string."
        )));
    }
    if !obj
        .get("pointer")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with('/'))
    {
        return Err(triage_err(format!(
            "{label}.pointer must be a JSON Pointer starting with \"/\"."
        )));
    }
    if !matches!(
        obj.get("direction").and_then(Value::as_str),
        Some("Input" | "Output")
    ) {
        return Err(triage_err(format!(
            "{label}.direction must be \"Input\" or \"Output\"."
        )));
    }
    if !obj.get("flowReference").is_some_and(Value::is_object) {
        return Err(triage_err(format!(
            "{label}.flowReference must be a JSON object."
        )));
    }
    validate_triage_flow_evidence(obj.get("flow"), &format!("{label}.flow"))
}

fn validate_normalized_triage_input(
    dataset_type: &str,
    value: Option<&Value>,
) -> Result<Value, AppError> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err(triage_err(
            "normalized must be an InventoryTriageInput JSON object.",
        ));
    };
    validate_triage_subject(obj.get("subject"), dataset_type, "normalized.subject")?;
    if let Some(other) = obj.get("otherFlowUses") {
        let Some(arr) = other.as_array() else {
            return Err(triage_err(
                "normalized.otherFlowUses must be an array of exchange evidence objects.",
            ));
        };
        for (idx, entry) in arr.iter().enumerate() {
            validate_triage_exchange_evidence(
                Some(entry),
                &format!("normalized.otherFlowUses[{idx}]"),
            )?;
        }
    }
    if dataset_type == "flow" {
        validate_triage_flow_evidence(obj.get("flow"), "normalized.flow")?;
        return Ok(value.unwrap().clone());
    }
    if !matches!(obj.get("referenceId"), Some(Value::Null | Value::String(_))) {
        return Err(triage_err(
            "normalized.referenceId must be a string or null.",
        ));
    }
    let Some(exchanges) = obj.get("exchanges").and_then(Value::as_array) else {
        return Err(triage_err(
            "normalized.exchanges must be an array of exchange evidence objects.",
        ));
    };
    for (idx, entry) in exchanges.iter().enumerate() {
        validate_triage_exchange_evidence(Some(entry), &format!("normalized.exchanges[{idx}]"))?;
    }
    Ok(value.unwrap().clone())
}

fn is_valid_short_desc_item(val: &Value) -> bool {
    val.as_object().is_some_and(|o| {
        first_non_empty(o.get("@xml:lang")).is_some() && first_non_empty(o.get("#text")).is_some()
    })
}

fn is_complete_flow_property_ref(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("@type").and_then(Value::as_str) != Some("flow property data set")
        || !first_non_empty(obj.get("@refObjectId")).is_some_and(|s| is_uuid_ci(&s))
        || !first_non_empty(obj.get("@version")).is_some_and(|s| is_exact_version(&s))
        || first_non_empty(obj.get("@uri")).is_none()
    {
        return false;
    }
    match obj.get("common:shortDescription") {
        Some(Value::Array(arr)) => !arr.is_empty() && arr.iter().all(is_valid_short_desc_item),
        Some(other) => is_valid_short_desc_item(other),
        None => false,
    }
}

fn extract_tidas_triage_run_options(
    source: &Map<String, Value>,
) -> Result<Map<String, Value>, AppError> {
    let mut out = Map::new();
    if let Some(act) = source.get("activity") {
        if !matches!(act.as_str(), Some("ground" | "aviation")) {
            return Err(triage_err("activity must be \"ground\" or \"aviation\"."));
        }
        out.insert("activity".to_string(), act.clone());
    }
    if let Some(bnd) = source.get("boundary") {
        if !bnd
            .as_str()
            .is_some_and(|s| ALLOWED_WATER_BOUNDARIES.contains(&s))
        {
            return Err(triage_err(
                "boundary must be one of seawater, biological_growth, brine, concentration, refining, high_purity, high_energy.",
            ));
        }
        out.insert("boundary".to_string(), bnd.clone());
    }
    if let Some(fp_ref) = source.get("numberOfItemsReference") {
        if !is_complete_flow_property_ref(fp_ref) {
            return Err(triage_err(
                "numberOfItemsReference must be a complete schema-valid flow property data set GlobalReference.",
            ));
        }
        out.insert("numberOfItemsReference".to_string(), fp_ref.clone());
    }
    if let Some(air) = source.get("standardAirFlowDocuments") {
        let Some(arr) = air.as_array().filter(|a| a.iter().all(Value::is_object)) else {
            return Err(triage_err(
                "standardAirFlowDocuments must be an array of Flow objects.",
            ));
        };
        out.insert(
            "standardAirFlowDocuments".to_string(),
            Value::Array(arr.clone()),
        );
    }
    if let Some(dirs) = source.get("characterizedDirections") {
        let Some(map) = dirs.as_object() else {
            return Err(triage_err(
                "characterizedDirections must be a map of uuid@version to direction.",
            ));
        };
        for val in map.values() {
            if !matches!(val.as_str(), Some("Input" | "Output")) {
                return Err(triage_err(
                    "characterizedDirections values must be \"Input\" or \"Output\".",
                ));
            }
        }
        out.insert("characterizedDirections".to_string(), dirs.clone());
    }
    if let Some(other) = source.get("otherFlowUses") {
        let Some(arr) = other.as_array() else {
            return Err(triage_err(
                "otherFlowUses must be an array of exchange evidence objects.",
            ));
        };
        for (idx, entry) in arr.iter().enumerate() {
            validate_triage_exchange_evidence(Some(entry), &format!("otherFlowUses[{idx}]"))?;
        }
        out.insert("otherFlowUses".to_string(), other.clone());
    }
    Ok(out)
}

fn validate_prior_triage_report(dataset_type: &str, value: &Value) -> Result<Value, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(triage_err(
            "report must be a valid inventory_triage.v1 report object.",
        ));
    };
    if obj.get("contract").and_then(Value::as_str) != Some(INVENTORY_TRIAGE_CONTRACT)
        || !obj
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(|s| ALLOWED_REPORT_STATES.contains(&s))
        || !obj.get("findings").is_some_and(Value::is_array)
    {
        return Err(triage_err(
            "report must be a valid inventory_triage.v1 report object.",
        ));
    }
    validate_triage_subject(obj.get("subject"), dataset_type, "report.subject")?;
    for (idx, entry) in obj["findings"].as_array().unwrap().iter().enumerate() {
        let valid = entry.as_object().is_some_and(|f| {
            first_non_empty(f.get("rule")).is_some()
                && f.get("state")
                    .and_then(Value::as_str)
                    .is_some_and(|s| ALLOWED_FINDING_STATES.contains(&s))
                && f.get("subject").is_some_and(Value::is_object)
                && f.get("evidence").is_some_and(Value::is_object)
                && f.get("operations")
                    .and_then(Value::as_array)
                    .is_some_and(|ops| {
                        ops.iter().all(|op| {
                            op.as_object().is_some_and(|o| {
                                matches!(
                                    o.get("op").and_then(Value::as_str),
                                    Some("test" | "replace")
                                ) && o.get("path").is_some_and(Value::is_string)
                            })
                        })
                    })
        });
        if !valid {
            return Err(triage_err(format!(
                "report.findings[{idx}] is not a valid inventory_triage.v1 finding."
            )));
        }
    }
    Ok(value.clone())
}

fn paths_overlap(left: &str, right: &str) -> bool {
    left == right
        || left.starts_with(&format!("{right}/"))
        || right.starts_with(&format!("{left}/"))
}

fn actionable_triage_findings(report: &Value) -> Vec<Value> {
    report
        .get("findings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|f| {
                    f.get("state").and_then(Value::as_str) == Some("deterministic_fix_hint")
                        && f.get("operations")
                            .and_then(Value::as_array)
                            .is_some_and(|ops| !ops.is_empty())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub fn triage_report_summary(report: &Value) -> Value {
    let findings = report
        .get("findings")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut review_required = 0usize;
    let mut deterministic_fix_hint = 0usize;
    let mut advisory_log = 0usize;
    for f in findings {
        match f.get("state").and_then(Value::as_str) {
            Some("review_required") => review_required += 1,
            Some("deterministic_fix_hint") => deterministic_fix_hint += 1,
            Some("advisory_log") => advisory_log += 1,
            _ => {}
        }
    }
    let head: Vec<Value> = findings
        .iter()
        .take(5)
        .map(|f| {
            let ev = f.get("evidence").and_then(Value::as_object);
            let ops_len = f
                .get("operations")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            json!({
                "rule": f["rule"],
                "state": f["state"],
                "subject": f["subject"],
                "exchangeIds": ev.and_then(|e| e.get("exchange_ids")).cloned().unwrap_or(json!([])),
                "detail": ev.and_then(|e| e.get("detail")).cloned().unwrap_or(Value::Null),
                "operationCount": ops_len,
            })
        })
        .collect();
    json!({
        "contract": report["contract"],
        "subject": report["subject"],
        "state": report["state"],
        "findingCount": findings.len(),
        "countsByState": {
            "review_required": review_required,
            "deterministic_fix_hint": deterministic_fix_hint,
            "advisory_log": advisory_log,
        },
        "findings": head,
    })
}

pub fn triage_command_summary(data: &Value) -> Value {
    let mut summary = crate::dataset_local::artifact_summary(data)
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(triage) = summary.get("triage").cloned() {
        summary.insert("triage".to_string(), triage_report_summary(&triage));
    }
    Value::Object(summary)
}

pub fn apply_dataset_triage_action(
    dataset_type: &str,
    request: &Map<String, Value>,
    apply_flag: bool,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    for key in request.keys() {
        if !TRIAGE_REQUEST_KEYS.contains(&key.as_str()) {
            return Err(triage_err(format!(
                "Unsupported triage request field \"{key}\"."
            )));
        }
    }
    let apply = apply_flag || request.get("apply").and_then(Value::as_bool) == Some(true);
    let has_normalized = request.contains_key("normalized");
    let has_document = request.contains_key("document");
    if has_normalized == has_document {
        return Err(triage_err(
            "Specify exactly one of \"normalized\" or \"document\" in the triage request.",
        ));
    }

    let data = if has_normalized {
        if apply {
            return Err(AppError::cli(
                "TRIAGE_APPLY_DOCUMENT_REQUIRED",
                "--apply requires a raw TIDAS \"document\" payload, not \"normalized\".",
                2,
            ));
        }
        for &key in DOCUMENT_ONLY_TRIAGE_KEYS {
            if request.contains_key(key) {
                return Err(triage_err(format!(
                    "\"{key}\" cannot be combined with \"normalized\" triage input."
                )));
            }
        }
        let normalized = validate_normalized_triage_input(dataset_type, request.get("normalized"))?;
        let analysis = run_document_analysis(
            &json!({
                "operation": "inventory_triage",
                "mode": "normalized",
                "input": normalized,
            }),
            cwd,
            env,
            runner,
            None,
        )?;
        json!({
            "triage": analysis["result"],
            "mutatesData": false,
            "hintsApplied": false,
            "savedRemotely": false,
        })
    } else {
        let Some(doc_obj) = request.get("document").and_then(Value::as_object) else {
            return Err(triage_err(
                "document must be a canonical TIDAS JSON object.",
            ));
        };
        let (wrapper, other_wrapper) = if dataset_type == "process" {
            ("processDataSet", "flowDataSet")
        } else {
            ("flowDataSet", "processDataSet")
        };
        if !doc_obj.get(wrapper).is_some_and(Value::is_object)
            || doc_obj.contains_key(other_wrapper)
        {
            return Err(triage_err(format!(
                "document must contain only a {wrapper} object."
            )));
        }
        let mut tidas_opts = extract_tidas_triage_run_options(request)?;
        if let Some(refs) = request.get("referenceDocuments") {
            let Some(arr) = refs.as_array().filter(|a| a.iter().all(Value::is_object)) else {
                return Err(triage_err(
                    "referenceDocuments must be an array of dataset objects.",
                ));
            };
            tidas_opts.insert("referenceDocuments".to_string(), Value::Array(arr.clone()));
        }
        tidas_opts.insert("document".to_string(), Value::Object(doc_obj.clone()));
        let fresh_analysis = run_document_analysis(
            &json!({
                "operation": "inventory_triage",
                "mode": "tidas",
                "options": Value::Object(tidas_opts),
            }),
            cwd,
            env,
            runner,
            None,
        )?;
        let fresh_report = fresh_analysis["result"].clone();

        if !apply {
            if request.contains_key("report") {
                return Err(triage_err(
                    "\"report\" is accepted only with --apply to verify and apply prior hints.",
                ));
            }
            json!({
                "triage": fresh_report,
                "mutatesData": false,
                "hintsApplied": false,
                "savedRemotely": false,
            })
        } else {
            let target_report = match request.get("report") {
                Some(prior) => validate_prior_triage_report(dataset_type, prior)?,
                None => fresh_report.clone(),
            };
            let actionable = actionable_triage_findings(&target_report);
            let mut apply_result: Option<Value> = None;

            if actionable.is_empty() {
                // Handle no deterministic hints below after stale check.
            } else {
                // Phase 1: preflight each finding against exact original snapshot + duplicate-target check.
                let mut seen_replace_paths: Vec<String> = Vec::new();
                for finding in &actionable {
                    let ops = finding["operations"].as_array().unwrap();
                    let check = run_document_analysis(
                        &json!({
                            "operation": "inventory_triage",
                            "mode": "apply",
                            "document": Value::Object(doc_obj.clone()),
                            "operations": ops,
                        }),
                        cwd,
                        env,
                        runner,
                        None,
                    )?;
                    let step = &check["result"];
                    if step["applied"].as_bool() != Some(true) {
                        apply_result = Some(json!({
                            "triage": fresh_report,
                            "mutatesData": false,
                            "hintsApplied": false,
                            "applyRejected": true,
                            "reason": step["reason"],
                            "failedRule": finding["rule"],
                            "failedOperationIndex": step["failedOperationIndex"],
                            "path": step["path"],
                            "savedRemotely": false,
                        }));
                        break;
                    }
                    for (op_idx, op) in ops.iter().enumerate() {
                        if op.get("op").and_then(Value::as_str) != Some("replace") {
                            continue;
                        }
                        let path = op.get("path").and_then(Value::as_str).unwrap_or("");
                        if seen_replace_paths
                            .iter()
                            .any(|existing| paths_overlap(existing, path))
                        {
                            apply_result = Some(json!({
                                "triage": fresh_report,
                                "mutatesData": false,
                                "hintsApplied": false,
                                "applyRejected": true,
                                "reason": "duplicate_target",
                                "failedRule": finding["rule"],
                                "failedOperationIndex": op_idx,
                                "path": path,
                                "savedRemotely": false,
                            }));
                            break;
                        }
                        seen_replace_paths.push(path.to_string());
                    }
                    if apply_result.is_some() {
                        break;
                    }
                }
            }

            if let Some(rejected) = apply_result {
                rejected
            } else if request.contains_key("report")
                && (!json_deep_equal(&target_report["subject"], &fresh_report["subject"])
                    || !json_deep_equal(
                        &Value::Array(actionable.clone()),
                        &Value::Array(actionable_triage_findings(&fresh_report)),
                    ))
            {
                json!({
                    "triage": fresh_report,
                    "mutatesData": false,
                    "hintsApplied": false,
                    "applyRejected": true,
                    "reason": "report_stale",
                    "savedRemotely": false,
                })
            } else if actionable.is_empty() {
                json!({
                    "triage": fresh_report,
                    "mutatesData": false,
                    "hintsApplied": false,
                    "reason": "no_deterministic_hints",
                    "document": Value::Object(doc_obj.clone()),
                    "savedRemotely": false,
                })
            } else {
                // Phase 2: commit sequentially onto a clone.
                let mut current = Value::Object(doc_obj.clone());
                let mut total_ops = 0u64;
                let mut failed_phase2 = None;
                for finding in &actionable {
                    let ops = finding["operations"].as_array().unwrap();
                    let res = run_document_analysis(
                        &json!({
                            "operation": "inventory_triage",
                            "mode": "apply",
                            "document": current,
                            "operations": ops,
                        }),
                        cwd,
                        env,
                        runner,
                        None,
                    )?;
                    let step = &res["result"];
                    if step["applied"].as_bool() != Some(true) {
                        failed_phase2 = Some(json!({
                            "triage": fresh_report,
                            "mutatesData": false,
                            "hintsApplied": false,
                            "applyRejected": true,
                            "reason": step["reason"],
                            "failedRule": finding["rule"],
                            "failedOperationIndex": step["failedOperationIndex"],
                            "path": step["path"],
                            "savedRemotely": false,
                        }));
                        break;
                    }
                    current = step["document"].clone();
                    total_ops += step["appliedOperations"].as_u64().unwrap_or(0);
                }
                failed_phase2.unwrap_or_else(|| {
                    json!({
                        "triage": fresh_report,
                        "mutatesData": false,
                        "hintsApplied": true,
                        "appliedFindingCount": actionable.len(),
                        "appliedOperations": total_ops,
                        "document": current,
                        "savedRemotely": false,
                    })
                })
            }
        }
    };

    local.data = data.clone();
    let triage = &local.data["triage"];
    let state_str = triage.get("state").and_then(Value::as_str).unwrap_or("");
    let contract_str = triage.get("contract").and_then(Value::as_str).unwrap_or("");
    if local.data.get("applyRejected").and_then(Value::as_bool) == Some(true) {
        let reason = local
            .data
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        local.status = "failed".to_string();
        local.outcome = "triage_apply_rejected".to_string();
        local.summary = format!(
            "Inventory triage hint application rejected ({reason}); no dataset was mutated."
        );
        local.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Precondition,
            code: "TRIAGE_PREIMAGE_FAILED".to_string(),
            message: local.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
    } else if local.data.get("hintsApplied").and_then(Value::as_bool) == Some(true) {
        local.outcome = "triage_hints_applied".to_string();
        local.summary = format!(
            "Applied {} deterministic inventory triage hint(s) ({} operation(s)) locally; remote dataset was not saved.",
            local.data["appliedFindingCount"], local.data["appliedOperations"]
        );
    } else if local.data.get("reason").and_then(Value::as_str) == Some("no_deterministic_hints") {
        local.outcome = "triage_no_deterministic_hints".to_string();
        local.summary = format!(
            "{dataset_type} inventory triage ({state_str}): no deterministic fix hints to apply; document unchanged."
        );
    } else {
        local.outcome = "triage_completed".to_string();
        local.summary = format!(
            "{dataset_type} inventory triage completed ({state_str}); read-only diagnostic performed no save."
        );
    }
    local.completeness = json!({
        "scope": "local_inventory_triage",
        "contract": contract_str,
        "networkUsed": false,
        "truncated": false,
    });
    Ok(data)
}

// =========================================================================
// D. `dataset <type> validate` + `validation_summary`
// =========================================================================

pub fn validation_summary(report: &Value) -> Value {
    let Some(obj) = report.as_object() else {
        return report.clone();
    };
    let mut summary = obj.clone();
    for name in ["issues", "checks", "blockers", "coverage", "dependencies"] {
        if let Some(Value::Array(arr)) = summary.get(name) {
            summary.insert(
                name.to_string(),
                Value::Array(arr.iter().take(5).cloned().collect()),
            );
        }
    }
    if let Some(Value::Object(layers)) = obj.get("validation_layers") {
        let mut proj = Map::new();
        for (name, layer) in layers {
            if let Some(lobj) = layer.as_object() {
                proj.insert(
                    name.clone(),
                    json!({
                        "status": lobj.get("status").cloned().unwrap_or(Value::Null),
                        "issue_count": lobj.get("issue_count").cloned().unwrap_or(Value::Null),
                    }),
                );
            } else {
                proj.insert(name.clone(), layer.clone());
            }
        }
        summary.insert("validation_layers".to_string(), Value::Object(proj));
    }
    for nested in ["references", "local", "flow_reference_names"] {
        if let Some(val) = obj.get(nested).filter(|v| v.is_object()) {
            summary.insert(nested.to_string(), validation_summary(val));
        }
    }
    if let Some(triage) = obj.get("inventory_triage").filter(|v| v.is_object()) {
        summary.insert(
            "inventory_triage".to_string(),
            triage_report_summary(triage),
        );
    }
    if let Some(ed) = obj
        .get("elementary_flow_directions")
        .filter(|v| v.is_object())
    {
        summary.insert(
            "elementary_flow_directions".to_string(),
            elementary_direction_summary(ed),
        );
    }
    Value::Object(summary)
}

#[allow(clippy::too_many_arguments)]
fn annual_projection_required(payload: &Map<String, Value>) -> bool {
    let root = dataset_root(payload, "process");
    let annual_val = root
        .get("modellingAndValidation")
        .and_then(|m| m.get("dataSourcesTreatmentAndRepresentativeness"))
        .and_then(|s| s.get("annualSupplyOrProductionVolume"));
    parse_localized_entries(annual_val).is_some_and(|entries| {
        entries.iter().any(|(_, txt)| {
            re_numeric_with_suffix().is_match(txt) && !re_annual_period().is_match(txt)
        })
    })
}

fn next_needed_annual_reference(
    payload: &Map<String, Value>,
    documents: &[Value],
) -> Option<(String, String, String)> {
    let root = dataset_root(payload, "process");
    let quant_ref = root
        .get("processInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(Value::as_object)?;
    let ids = as_vec(quant_ref.get("referenceToReferenceFlow"));
    if quant_ref.get("@type").and_then(Value::as_str) != Some("Reference flow(s)") || ids.len() != 1
    {
        return None;
    }
    let ref_id = ids[0].as_str()?;
    let exchanges: Vec<&Map<String, Value>> =
        as_vec(root.get("exchanges").and_then(|e| e.get("exchange")))
            .into_iter()
            .filter_map(Value::as_object)
            .filter(|x| x.get("@dataSetInternalID").and_then(Value::as_str) == Some(ref_id))
            .collect();
    if exchanges.len() != 1 {
        return None;
    }
    let find_doc = |wrapper: &str, info_k: &str, id: &str, ver: &str| {
        documents.iter().find(|doc| {
            doc.get(wrapper)
                .and_then(Value::as_object)
                .is_some_and(|ds| {
                    ds.get(info_k)
                        .and_then(|i| i.get("dataSetInformation"))
                        .and_then(|d| d.get("common:UUID"))
                        .and_then(Value::as_str)
                        == Some(id)
                        && ds
                            .get("administrativeInformation")
                            .and_then(|a| a.get("publicationAndOwnership"))
                            .and_then(|p| p.get("common:dataSetVersion"))
                            .and_then(Value::as_str)
                            == Some(ver)
                })
        })
    };
    let check_ref =
        |val: Option<&Value>, dtype: &str, expected_type: &str| -> Option<(String, String)> {
            let obj = val?.as_object()?;
            if obj.get("@type").and_then(Value::as_str) != Some(expected_type) {
                return None;
            }
            let id = obj.get("@refObjectId").and_then(Value::as_str)?;
            let ver = obj.get("@version").and_then(Value::as_str)?;
            if !is_uuid_lower(id) || !is_exact_version(ver) {
                return None;
            }
            let _ = dtype;
            Some((id.to_string(), ver.to_string()))
        };
    let (flow_id, flow_ver) = check_ref(
        exchanges[0].get("referenceToFlowDataSet"),
        "flow",
        "flow data set",
    )?;
    let Some(flow_doc) = find_doc("flowDataSet", "flowInformation", &flow_id, &flow_ver) else {
        return Some(("flow".to_string(), flow_id, flow_ver));
    };
    let f_root = dataset_root(flow_doc.as_object().unwrap(), "flow");
    let f_qr = f_root
        .get("flowInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceFlowProperty"))
        .and_then(Value::as_str)?;
    let fps: Vec<&Map<String, Value>> = as_vec(
        f_root
            .get("flowProperties")
            .and_then(|f| f.get("flowProperty")),
    )
    .into_iter()
    .filter_map(Value::as_object)
    .filter(|fp| fp.get("@dataSetInternalID").and_then(Value::as_str) == Some(f_qr))
    .collect();
    if fps.len() != 1 {
        return None;
    }
    let (fp_id, fp_ver) = check_ref(
        fps[0].get("referenceToFlowPropertyDataSet"),
        "flowproperty",
        "flow property data set",
    )?;
    let Some(fp_doc) = find_doc(
        "flowPropertyDataSet",
        "flowPropertiesInformation",
        &fp_id,
        &fp_ver,
    ) else {
        return Some(("flowproperty".to_string(), fp_id, fp_ver));
    };
    let fp_root = dataset_root(fp_doc.as_object().unwrap(), "flowproperty");
    let (ug_id, ug_ver) = check_ref(
        fp_root
            .get("flowPropertiesInformation")
            .and_then(|i| i.get("quantitativeReference"))
            .and_then(|q| q.get("referenceToReferenceUnitGroup")),
        "unitgroup",
        "unit group data set",
    )?;
    if find_doc("unitGroupDataSet", "unitGroupInformation", &ug_id, &ug_ver).is_none() {
        return Some(("unitgroup".to_string(), ug_id, ug_ver));
    }
    None
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_validate_action(
    dataset_type: &str,
    parsed: &ParsedOptions,
    raw_request: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    stdin: &mut dyn Read,
    runner: &dyn TidasRunner,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let http_transport = crate::supabase_http::UreqTransport;
    apply_dataset_validate_action_with_http(
        dataset_type,
        parsed,
        raw_request,
        cwd,
        env,
        false,
        stdin,
        runner,
        &http_transport,
        local,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_validate_action_with_http(
    dataset_type: &str,
    parsed: &ParsedOptions,
    raw_request: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    stdin: &mut dyn Read,
    runner: &dyn TidasRunner,
    http_transport: &dyn crate::supabase_http::HttpTransport,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let default_checks = if dataset_type == "lciamethod" {
        "schema"
    } else {
        "schema,business"
    };
    let checks_raw = optional_text(parsed.singles.get("checks"), "--checks")?
        .unwrap_or_else(|| default_checks.to_string());
    let checks = parse_csv_selection(
        &checks_raw,
        &["schema", "references", "business"],
        "--checks",
    )?;
    if dataset_type == "lciamethod" && checks != ["schema"] {
        return Err(AppError::input(
            "CHECKS_UNSUPPORTED",
            "LCIA Method currently supports schema checks only.",
        ));
    }

    let triage_flag = parsed.flags.contains("inventory-triage");
    let triage_input_path = optional_text(
        parsed.singles.get("inventory-triage-input"),
        "--inventory-triage-input",
    )?;
    if triage_input_path.is_some() && !triage_flag {
        return Err(AppError::input(
            "TRIAGE_INPUT_INVALID",
            "--inventory-triage-input requires --inventory-triage.",
        ));
    }
    if triage_flag && !matches!(dataset_type, "process" | "flow") {
        return Err(AppError::input(
            "CAPABILITY_UNSUPPORTED",
            "--inventory-triage is supported only for process and flow validation.",
        ));
    }
    if triage_flag && !checks.iter().any(|c| c == "schema" || c == "business") {
        return Err(AppError::input(
            "CHECKS_UNSUPPORTED",
            "--inventory-triage requires local schema or business checks.",
        ));
    }

    let elem_flag = parsed.flags.contains("elementary-directions");
    let elem_scope_path = optional_text(
        parsed.singles.get("elementary-direction-scope"),
        "--elementary-direction-scope",
    )?;
    let elem_bindings_path = optional_text(
        parsed.singles.get("elementary-direction-bindings"),
        "--elementary-direction-bindings",
    )?;
    if (elem_scope_path.is_some() || elem_bindings_path.is_some()) && !elem_flag {
        return Err(AppError::input(
            "ELEMENTARY_DIRECTION_INPUT_INVALID",
            "--elementary-direction-scope and --elementary-direction-bindings require --elementary-directions.",
        ));
    }
    if elem_flag && dataset_type != "process" {
        return Err(AppError::input(
            "CAPABILITY_UNSUPPORTED",
            "--elementary-directions is supported only for process validation.",
        ));
    }
    if elem_flag && !checks.iter().any(|c| c == "business") {
        return Err(AppError::input(
            "CHECKS_UNSUPPORTED",
            "--elementary-directions requires business in --checks.",
        ));
    }
    if elem_flag && checks.iter().any(|c| c == "references") {
        return Err(AppError::input(
            "CHECKS_UNSUPPORTED",
            "--elementary-directions is strictly offline and cannot be combined with remote references checks.",
        ));
    }

    let wants_references = checks.iter().any(|c| c == "references");

    let canonical_val = require_content(dataset_type, Some(raw_request))?;
    let canonical_obj = canonical_val.as_object().unwrap();
    let output_path = parsed.singles.get("output").map(String::as_str);

    // Resolve --inventory-triage-input and --reference-documents.
    let mut normalized_triage: Option<Value> = None;
    let mut tidas_triage_extra: Option<Map<String, Value>> = None;
    if let Some(tip) = &triage_input_path {
        if let Some(out) = output_path {
            assert_separate_command_files(cwd, out, Some(tip))?;
        }
        let payload = read_command_input_from(cwd, tip, stdin)?;
        let pobj = payload.as_object().unwrap();
        if pobj.len() != 1 || !pobj.contains_key("normalized") {
            return Err(AppError::input(
                "TRIAGE_INPUT_INVALID",
                "--inventory-triage-input must be a JSON object with only a \"normalized\" InventoryTriageInput field.",
            ));
        }
        let norm = validate_normalized_triage_input(dataset_type, pobj.get("normalized"))?;
        let (canon_id, canon_ver) = dataset_identity(
            &Map::new(),
            canonical_obj,
            Some(canonical_kind(dataset_type)),
        );
        if norm["subject"]["id"].as_str() != canon_id.as_deref()
            || norm["subject"]["version"].as_str() != canon_ver.as_deref()
        {
            return Err(AppError::input(
                "TRIAGE_INPUT_INVALID",
                "Normalized inventory triage subject id and version must match the canonical candidate dataset.",
            ));
        }
        normalized_triage = Some(norm);
    }

    let mut reference_documents: Option<Vec<Value>> = None;
    if let Some(ref_flag) = parsed.singles.get("reference-documents") {
        let ref_path = require_text(Some(ref_flag), "--reference-documents")?;
        if let Some(out) = output_path {
            assert_separate_command_files(cwd, out, Some(&ref_path))?;
        }
        let ref_payload = read_command_input_from(cwd, &ref_path, stdin)?;
        let robj = ref_payload.as_object().unwrap();
        let allowed_for_refs =
            (dataset_type == "process" && checks.iter().any(|c| c == "business")) || triage_flag;
        let supplied = robj.get("documents").and_then(Value::as_array);
        if !allowed_for_refs || supplied.is_none_or(|arr| arr.iter().any(|x| !x.is_object())) {
            return Err(AppError::input(
                "ANNUAL_REFERENCE_INPUT_INVALID",
                "Process business validation or --inventory-triage accepts --reference-documents as {documents: [...]} of exact Flow, FlowProperty and UnitGroup datasets.",
            ));
        }
        reference_documents = Some(supplied.unwrap().clone());
        if triage_flag {
            for key in robj.keys() {
                if key != "documents" && !TRIAGE_RUN_OPTION_KEYS.contains(&key.as_str()) {
                    return Err(AppError::input(
                        "TRIAGE_INPUT_INVALID",
                        format!(
                            "Unsupported triage option \"{key}\" in --reference-documents. Use --inventory-triage-input for normalized evidence."
                        ),
                    ));
                }
            }
            let extra = extract_tidas_triage_run_options(robj)?;
            if !extra.is_empty() {
                if triage_input_path.is_some() {
                    return Err(AppError::input(
                        "TRIAGE_INPUT_INVALID",
                        "Raw triage options in --reference-documents cannot be combined with --inventory-triage-input.",
                    ));
                }
                tidas_triage_extra = Some(extra);
            }
        }
    }

    // Resolve --elementary-directions options.
    let mut elem_scope = None;
    let mut elem_bindings = None;
    if elem_flag {
        assert_no_competing_dataset_wrapper(canonical_obj, "candidate")?;
        if let Some(ref docs) = reference_documents {
            let _ =
                validate_evidence_envelope_list(&Value::Array(docs.clone()), "referenceDocuments")?;
        }
        if let Some(sp) = &elem_scope_path {
            if let Some(out) = output_path {
                assert_separate_command_files(cwd, out, Some(sp))?;
            }
            let sv = read_command_input_from(cwd, sp, stdin)?;
            elem_scope = Some(parse_elementary_flow_direction_scope(&sv)?);
        }
        if let Some(bp) = &elem_bindings_path {
            if let Some(out) = output_path {
                assert_separate_command_files(cwd, out, Some(bp))?;
            }
            let bv = read_command_input_from(cwd, bp, stdin)?;
            elem_bindings = Some(parse_elementary_direction_bindings(&bv)?);
        }
    }

    let kind = canonical_kind(dataset_type);
    let category = tidas_category(kind);

    let mut online_flow_reference_names: Option<Value> = None;
    let mut online_flow_docs_override: Option<Vec<Value>> = None;
    if wants_references {
        let supplied_refs = reference_documents.as_deref().unwrap_or(&[]);
        let supplied_flows: Vec<Value> = supplied_refs
            .iter()
            .filter(|d| d.get("flowDataSet").is_some_and(Value::is_object))
            .cloned()
            .collect();
        let mut observed_remote_docs: Vec<Value> = Vec::new();
        if dataset_type == "process" {
            let probe = run_document_analysis(
                &json!({
                    "operation": "process_flow_references",
                    "document": canonical_val,
                    "flowDocuments": [],
                }),
                cwd,
                env,
                runner,
                None,
            )?;
            let mut unresolved = Vec::new();
            if let Some(cov) = probe["result"]["coverage"].as_array() {
                for entry in cov {
                    if entry.get("status").and_then(Value::as_str) == Some("unresolved")
                        && let (Some(u), Some(v), Some(p)) = (
                            entry.get("uuid").and_then(Value::as_str),
                            entry.get("version").and_then(Value::as_str),
                            entry.get("path").and_then(Value::as_str),
                        )
                    {
                        unresolved.push((u.to_string(), v.to_string(), p.to_string()));
                    }
                }
            }
            let (remote_ev, failures) =
                crate::dataset_remote::read_exact_flow_name_evidence_remote(
                    &unresolved,
                    cwd,
                    env,
                    offline,
                    http_transport,
                    2,
                    200,
                )?;
            let mut readable_keys: BTreeSet<(String, String)> = BTreeSet::new();
            for ev in &remote_ev {
                if ev.document.is_object() {
                    readable_keys.insert((ev.uuid.clone(), ev.version.clone()));
                    observed_remote_docs.push(ev.document.clone());
                }
            }
            let bound_supplied: Vec<Value> = supplied_flows
                .iter()
                .filter(|doc| {
                    let (i, v) = dataset_identity(
                        doc.as_object().unwrap(),
                        doc.as_object().unwrap(),
                        Some("flow"),
                    );
                    readable_keys.contains(&(i.unwrap(), v.unwrap()))
                })
                .cloned()
                .collect();
            let bound_flows = distinct_reference_documents(
                &[observed_remote_docs.as_slice(), bound_supplied.as_slice()].concat(),
            );
            if !failures.is_empty() {
                let first = &failures[0];
                let fail_keys: BTreeSet<(String, String)> = failures
                    .iter()
                    .map(|f| (f.uuid.clone(), f.version.clone()))
                    .collect();
                let raw_rep = run_document_analysis(
                    &json!({
                        "operation": "process_flow_references",
                        "document": canonical_val,
                        "flowDocuments": bound_flows,
                    }),
                    cwd,
                    env,
                    runner,
                    None,
                )?["result"]
                    .clone();
                let (_, _, mut fn_json) =
                    finalize_flow_reference_names(canonical_obj, &raw_rep, &bound_flows);
                let issues = fn_json["issues"].as_array_mut().unwrap();
                for issue in issues {
                    let u = issue
                        .get("params")
                        .and_then(|p| p.get("uuid"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let v = issue
                        .get("params")
                        .and_then(|p| p.get("version"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if fail_keys.contains(&(u.to_string(), v.to_string())) {
                        issue["code"] = json!("flow_reference_evidence_lookup_failed");
                        issue["message"] = json!("The exact Flow name evidence request failed.");
                    }
                }
                let failure_rows: Vec<Value> = failures
                    .iter()
                    .map(|f| {
                        let mut m = Map::new();
                        m.insert("uuid".to_string(), json!(f.uuid));
                        m.insert("version".to_string(), json!(f.version));
                        m.insert("stage".to_string(), json!("exact_flow_name_read"));
                        m.insert("attempts".to_string(), json!(f.attempts));
                        m.insert(
                            "occurrences".to_string(),
                            Value::Array(f.occurrences.clone()),
                        );
                        if let Some(hs) = f.http_status {
                            m.insert("httpStatus".to_string(), json!(hs));
                        }
                        if let Some(ref sc) = f.service_code {
                            m.insert("serviceCode".to_string(), json!(sc));
                        }
                        Value::Object(m)
                    })
                    .collect();
                let val_payload = json!({
                    "status": "failed",
                    "lookup_failures": failure_rows,
                    "flow_reference_names": fn_json,
                });
                return Err(AppError::cli_with_details(
                    "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED",
                    format!(
                        "Could not read the selected Flow {}@{} for exchange name verification.",
                        first.uuid, first.version
                    ),
                    1,
                    json!({ "validation": val_payload }),
                ));
            }
            let raw_rep = run_document_analysis(
                &json!({
                    "operation": "process_flow_references",
                    "document": canonical_val,
                    "flowDocuments": bound_flows,
                }),
                cwd,
                env,
                runner,
                None,
            )?["result"]
                .clone();
            let (_, _, fn_json) =
                finalize_flow_reference_names(canonical_obj, &raw_rep, &bound_flows);
            online_flow_reference_names = Some(fn_json);

            let annual_evidence = if checks.iter().any(|c| c == "business")
                && annual_projection_required(canonical_obj)
            {
                crate::dataset_remote::fetch_process_annual_evidence_remote(
                    supplied_refs,
                    &observed_remote_docs,
                    &mut |docs| next_needed_annual_reference(canonical_obj, docs),
                    cwd,
                    env,
                    offline,
                    http_transport,
                )?
            } else {
                supplied_refs.to_vec()
            };
            let non_flows: Vec<Value> = annual_evidence
                .iter()
                .filter(|d| !d.get("flowDataSet").is_some_and(Value::is_object))
                .cloned()
                .collect();
            let local_flow_docs = bound_flows;
            let combined_refs = distinct_reference_documents(
                &[non_flows.as_slice(), local_flow_docs.as_slice()].concat(),
            );
            reference_documents = Some(combined_refs);
            online_flow_docs_override = Some(local_flow_docs);
        }
    }

    let local_checks: Vec<String> = checks
        .iter()
        .filter(|c| c.as_str() != "references")
        .cloned()
        .collect();
    let triage_spec = if triage_flag && matches!(dataset_type, "process" | "flow") {
        if let Some(ref norm) = normalized_triage {
            Some(json!({ "mode": "normalized", "payload": norm }))
        } else {
            let mut opts = tidas_triage_extra.unwrap_or_default();
            opts.insert("document".to_string(), canonical_val.clone());
            if let Some(ref docs) = reference_documents {
                opts.insert("referenceDocuments".to_string(), Value::Array(docs.clone()));
            }
            Some(json!({ "mode": "tidas", "payload": Value::Object(opts) }))
        }
    } else {
        None
    };

    let local_validation: Option<Value> = if local_checks.is_empty() {
        None
    } else if local_checks.iter().any(|c| c == "business") && dataset_type != "lciamethod" {
        let local_refs: Vec<Value> = reference_documents
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|doc| {
                if elem_flag {
                    decode_evidence_for_local_checks(doc)
                } else {
                    doc.clone()
                }
            })
            .collect();
        let sem_ctx = semantic_context_from_input(canonical_obj);
        let flow_docs = if let Some(override_flows) = online_flow_docs_override {
            override_flows
        } else {
            let supplied_flows: Vec<Value> = local_refs
                .iter()
                .filter(|d| d.get("flowDataSet").is_some_and(Value::is_object))
                .cloned()
                .collect();
            let mut combined_flow_input = supplied_flows;
            combined_flow_input.extend(sem_ctx.flow_documents.iter().cloned());
            distinct_reference_documents(&combined_flow_input)
        };

        let mut all_refs_to_precheck = local_refs.clone();
        all_refs_to_precheck.extend(flow_docs.iter().cloned());
        let ref_schema_ok = if kind == "process" {
            prevalidate_reference_documents(&all_refs_to_precheck, cwd, env, runner)?
        } else {
            BTreeMap::new()
        };

        let (valid_flow_ev, flow_ctx_issues) = if kind == "process" {
            prepare_flow_evidence(&flow_docs, &ref_schema_ok)
        } else {
            (Vec::new(), Vec::new())
        };

        let mut item_spec = Map::new();
        item_spec.insert("category".to_string(), json!(category));
        item_spec.insert("document".to_string(), canonical_val.clone());
        if kind == "process" {
            item_spec.insert("runProcessSemantics".to_string(), json!(true));
            item_spec.insert("runProcessFlowReferences".to_string(), json!(true));
        }
        if let Some(ts) = triage_spec {
            item_spec.insert("inventoryTriage".to_string(), ts);
        }

        // Note: `validate_document_bundle` expects raw flow documents for flow_reference_names
        // and valid flows for process_semantics. If any flow_doc failed schema validation,
        // run `process_semantics` with only schema-valid flows!
        let bundle_req = json!({
            "operation": "validate_document_bundle",
            "items": [Value::Object(item_spec)],
            "flowDocuments": if flow_ctx_issues.is_empty() { flow_docs.clone() } else { valid_flow_ev.clone() },
            "referenceDocuments": reference_documents.as_deref().unwrap_or(&[]),
        });
        let bundle_analysis = run_document_analysis(&bundle_req, cwd, env, runner, None)?;
        let entry = &bundle_analysis["results"][0];
        let schema_ok = entry["schema"]["ok"].as_bool().unwrap_or(false);
        let raw_schema_issues = entry["schema"]["issues"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let triage_report = entry.get("inventoryTriage").cloned();
        let (id, version) = dataset_identity(canonical_obj, canonical_obj, Some(kind));

        if kind == "process" {
            let raw_flow_refs = if flow_ctx_issues.is_empty() {
                entry["processFlowReferences"].clone()
            } else {
                // Re-run flow reference names against ALL supplied flow docs (matching TS).
                run_document_analysis(
                    &json!({
                        "operation": "process_flow_references",
                        "document": canonical_val,
                        "flowDocuments": flow_docs,
                    }),
                    cwd,
                    env,
                    runner,
                    None,
                )?["result"]
                    .clone()
            };
            let (sem_status, sem_issues, sem_json) = finalize_allocation_semantics(
                canonical_obj,
                &sem_ctx,
                &entry["processSemantics"],
                &valid_flow_ev,
                &flow_ctx_issues,
            );
            let (fn_status, _fn_issues, fn_json) =
                finalize_flow_reference_names(canonical_obj, &raw_flow_refs, &flow_docs);
            let annual =
                analyze_process_annual_volume(canonical_obj, &local_refs, &ref_schema_ok, false);
            let mut required_issues: Vec<ValidationIssueItem> =
                collect_process_required_field_issues(canonical_obj, false)
                    .into_iter()
                    .filter(|issue| {
                        !(issue.code == "annual_supply_or_production_volume_not_annualized"
                            && annual.status == "passed")
                            && !annual
                                .issues
                                .iter()
                                .any(|a| a.code == issue.code && a.path == issue.path)
                    })
                    .collect();
            required_issues.extend(annual.issues.iter().cloned());
            let placeholder_issues = collect_process_placeholder_issues(canonical_obj);
            let layers = build_dataset_validation_layers(
                canonical_obj,
                schema_ok,
                raw_schema_issues,
                &required_issues,
                &placeholder_issues,
            );
            let mut all_issues: Vec<Value> = sem_issues
                .iter()
                .map(ValidationIssueItem::to_json)
                .collect();
            if fn_status == "failed" {
                all_issues.extend(fn_json["issues"].as_array().unwrap().iter().cloned());
            }
            all_issues.extend(
                layers
                    .schema_issues
                    .iter()
                    .map(ValidationIssueItem::to_json),
            );
            all_issues.extend(required_issues.iter().map(ValidationIssueItem::to_json));
            all_issues.extend(placeholder_issues.iter().map(ValidationIssueItem::to_json));

            let elem_report = if elem_flag {
                Some(run_validate_elementary_directions(
                    raw_request,
                    Vec::new(),
                    reference_documents.clone().unwrap_or_default(),
                    elem_scope,
                    elem_bindings.as_ref(),
                ))
            } else {
                None
            };
            if let Some(ref er) = elem_report {
                for finding in er["findings"].as_array().unwrap() {
                    let cat = finding["category"].as_str().unwrap_or("");
                    if matches!(cat, "candidate_semantic_defect" | "background_conflict") {
                        let primary = &finding["locators"][0];
                        let path_label = if cat == "candidate_semantic_defect" {
                            primary["exchangePath"]
                                .as_str()
                                .unwrap_or("processDataSet")
                                .to_string()
                        } else {
                            format!(
                                "scope:background/{}@{}{}",
                                primary["processId"].as_str().unwrap_or(""),
                                primary["processVersion"].as_str().unwrap_or(""),
                                primary["exchangePath"].as_str().unwrap_or("")
                            )
                        };
                        all_issues.push(json!({
                            "path": path_label,
                            "message": finding["message"].as_str().unwrap_or(""),
                            "code": finding["code"].as_str().unwrap_or(""),
                        }));
                    }
                }
            }

            let unresolved_annual_only = annual.status == "unresolved"
                && required_issues.iter().all(|i| {
                    matches!(
                        i.code.as_str(),
                        "annual_volume_reference_unresolved"
                            | "annual_supply_or_production_volume_not_annualized"
                    )
                });
            let sem_cov_invalid = sem_json["coverage"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|c| c["status"].as_str() == Some("invalid")));
            let elem_hard = elem_report.as_ref().is_some_and(|er| {
                er["counts"]["candidateSemanticDefects"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0
                    || er["counts"]["backgroundConflicts"].as_u64().unwrap_or(0) > 0
            });
            let elem_incomplete = elem_report
                .as_ref()
                .is_some_and(|er| er["status"].as_str() != Some("ready"));
            let hard_failed = !layers.schema_passed
                || !layers.content_passed
                || (!layers.authoring_passed && !unresolved_annual_only)
                || fn_status == "failed"
                || sem_status == "failed"
                || sem_cov_invalid
                || elem_hard;
            let incomplete = !hard_failed
                && (fn_status == "unresolved"
                    || sem_status == "unresolved"
                    || unresolved_annual_only
                    || elem_incomplete);
            let final_status = if hard_failed {
                "failed"
            } else if incomplete {
                "incomplete"
            } else {
                "passed"
            };
            let mut not_checked = vec!["remote_references".to_string()];
            if fn_status == "unresolved" {
                not_checked.push("process_exchange_flow_reference_names".to_string());
            }
            if sem_status == "unresolved" {
                not_checked.push("process_allocation_semantics".to_string());
            }
            if let Some(ref er) = elem_report {
                not_checked.push("publication_reference_closure".to_string());
                if er["completeness"]["scopeEvaluated"].as_bool() != Some(true) {
                    not_checked.push("elementary_flow_direction_scope".to_string());
                }
            }

            let mut out = Map::new();
            out.insert("index".to_string(), json!(0));
            out.insert("id".to_string(), json!(id));
            out.insert("version".to_string(), json!(version));
            out.insert("type".to_string(), json!("process"));
            out.insert("status".to_string(), json!(final_status));
            out.insert("ok".to_string(), json!(!hard_failed && !incomplete));
            out.insert("validator".to_string(), json!(PROCESS_SCHEMA_VALIDATOR));
            out.insert("issue_count".to_string(), json!(all_issues.len()));
            out.insert("issues".to_string(), Value::Array(all_issues));
            out.insert("payload_sha256".to_string(), json!(layers.payload_sha256));
            out.insert("validation_layers".to_string(), layers.json);
            out.insert("allocation_semantics".to_string(), sem_json);
            out.insert("flow_reference_names".to_string(), fn_json);
            out.insert("annual_volume".to_string(), annual.json);
            if let Some(tr) = triage_report {
                out.insert("inventory_triage".to_string(), tr);
            }
            if let Some(er) = elem_report {
                out.insert("elementary_flow_directions".to_string(), er);
            }
            out.insert("checks".to_string(), json!(local_checks));
            out.insert("notChecked".to_string(), json!(not_checked));
            Some(Value::Object(out))
        } else {
            let content_issues = collect_dataset_content_issues(canonical_obj, kind);
            let layers = build_dataset_validation_layers(
                canonical_obj,
                schema_ok,
                raw_schema_issues,
                &[],
                &content_issues,
            );
            let mut all_issues = layers.schema_issues.clone();
            all_issues.extend(content_issues);
            let hard_failed = !layers.schema_passed || !layers.content_passed;
            let validator_name = format!(
                "@tiangong-lca/tidas-sdk/{}Schema",
                schema_export_prefix(dataset_type)
            );
            let mut out = Map::new();
            out.insert("index".to_string(), json!(0));
            out.insert("id".to_string(), json!(id));
            out.insert("version".to_string(), json!(version));
            out.insert("type".to_string(), json!(kind));
            out.insert(
                "status".to_string(),
                json!(if hard_failed { "failed" } else { "passed" }),
            );
            out.insert("validator".to_string(), json!(validator_name));
            out.insert("issue_count".to_string(), json!(all_issues.len()));
            out.insert(
                "issues".to_string(),
                Value::Array(
                    all_issues
                        .iter()
                        .map(ValidationIssueItem::to_json)
                        .collect(),
                ),
            );
            out.insert("payload_sha256".to_string(), json!(layers.payload_sha256));
            out.insert("validation_layers".to_string(), layers.json);
            if let Some(tr) = triage_report {
                out.insert("inventory_triage".to_string(), tr);
            }
            out.insert("checks".to_string(), json!(local_checks));
            out.insert("notChecked".to_string(), json!(["remote_references"]));
            Some(Value::Object(out))
        }
    } else {
        // Schema-only validation (plus optional inventory_triage).
        let mut item_spec = Map::new();
        item_spec.insert("category".to_string(), json!(category));
        item_spec.insert("document".to_string(), canonical_val.clone());
        if let Some(ts) = triage_spec {
            item_spec.insert("inventoryTriage".to_string(), ts);
        }
        let analysis = run_document_analysis(
            &json!({
                "operation": "validate_document_bundle",
                "items": [Value::Object(item_spec)],
                "referenceDocuments": reference_documents.as_deref().unwrap_or(&[]),
            }),
            cwd,
            env,
            runner,
            None,
        )?;
        let entry = &analysis["results"][0];
        let ok = entry["schema"]["ok"].as_bool().unwrap_or(false);
        let issues = if ok {
            Value::Array(Vec::new())
        } else {
            entry["schema"]["issues"].clone()
        };
        let mut not_checked = vec!["business".to_string(), "remote_references".to_string()];
        if dataset_type == "process" {
            not_checked.push("process_exchange_flow_reference_names".to_string());
        }
        let mut out = Map::new();
        out.insert(
            "status".to_string(),
            json!(if ok { "passed" } else { "failed" }),
        );
        out.insert(
            "validator".to_string(),
            json!(format!(
                "@tiangong-lca/tidas-sdk/{}Schema",
                schema_export_prefix(dataset_type)
            )),
        );
        out.insert("checks".to_string(), json!(local_checks));
        out.insert("issues".to_string(), issues);
        if let Some(tr) = entry.get("inventoryTriage") {
            out.insert("inventory_triage".to_string(), tr.clone());
        }
        out.insert("notChecked".to_string(), json!(not_checked));
        Some(Value::Object(out))
    };

    let validation = if !wants_references {
        local_validation.unwrap()
    } else {
        let references = crate::dataset_remote::check_dataset_references(
            canonical_val,
            cwd,
            env,
            offline,
            http_transport,
        )?;
        let local_status = local_validation
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(Value::as_str);
        let fn_status = online_flow_reference_names
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(Value::as_str);
        let combined_status = if references["status"].as_str()
            == Some("blocked_remote_verification")
            || local_status == Some("failed")
            || fn_status == Some("failed")
        {
            "failed"
        } else if local_status == Some("incomplete") || fn_status == Some("unresolved") {
            "incomplete"
        } else {
            "passed"
        };
        let mut not_checked: Vec<String> = match local_validation.as_ref() {
            Some(loc) => loc["notChecked"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|c| {
                            !matches!(
                                *c,
                                "remote_references" | "process_exchange_flow_reference_names"
                            )
                        })
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            None => vec!["schema".to_string(), "business".to_string()],
        };
        if fn_status == Some("unresolved") {
            not_checked.push("process_exchange_flow_reference_names".to_string());
        }
        not_checked.push("scientific_reference_suitability".to_string());
        not_checked.push("cross_dataset_quantitative_consistency".to_string());
        let mut combined = Map::new();
        combined.insert("status".to_string(), json!(combined_status));
        combined.insert("checks".to_string(), json!(checks));
        combined.insert("local".to_string(), local_validation.unwrap_or(Value::Null));
        combined.insert("warnings".to_string(), references["warnings"].clone());
        combined.insert("references".to_string(), references);
        if let Some(fn_rep) = online_flow_reference_names {
            combined.insert("flow_reference_names".to_string(), fn_rep);
        }
        combined.insert("notChecked".to_string(), json!(not_checked));
        combined.insert(
            "scope".to_string(),
            json!("existing_exact_reference_admission_and_requested_local_checks"),
        );
        Value::Object(combined)
    };

    let status_str = validation["status"]
        .as_str()
        .unwrap_or("failed")
        .to_string();
    local.data = json!({ "validation": validation.clone() });
    local.outcome = format!("validation_{status_str}");
    local.summary = format!(
        "{dataset_type} validation {status_str}; checks: {}.",
        checks.join(",")
    );
    local.context["effectiveInput"] = json!({
        "checks": checks,
        "contentDigest": content_digest(raw_request),
    });
    if !parsed.singles.contains_key("checks") {
        local.context["defaultedInputs"] = json!({ "checks": checks });
    }
    local.completeness = json!({
        "scope": if wants_references {
            "local_and_remote_reference_admission"
        } else {
            "local_validation"
        },
        "notChecked": validation["notChecked"],
        "truncated": false,
    });
    Ok(validation)
}

pub fn assert_flow_reference_property_write_admission(
    payload: &Map<String, Value>,
) -> Result<(), AppError> {
    let issues = collect_flow_reference_property_issues(payload);
    if !issues.is_empty() {
        let issues_json: Vec<Value> = issues
            .into_iter()
            .map(|item| {
                json!({
                    "code": item.code,
                    "path": item.path,
                    "message": item.message,
                })
            })
            .collect();
        return Err(AppError::cli_with_details(
            "FLOW_REFERENCE_PROPERTY_INVALID",
            "Flow reference property validation blocked the dataset write.",
            1,
            json!({ "issues": issues_json }),
        ));
    }
    Ok(())
}

pub fn assert_process_flow_name_write_admission(
    canonical_val: &Value,
    supplied_flows: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    runner: &dyn TidasRunner,
    http_transport: &dyn crate::supabase_http::HttpTransport,
) -> Result<Vec<Value>, AppError> {
    let canonical_obj = canonical_val.as_object().unwrap();
    let probe = run_document_analysis(
        &json!({
            "operation": "process_flow_references",
            "document": canonical_val,
            "flowDocuments": [],
        }),
        cwd,
        env,
        runner,
        None,
    )?;
    let mut unresolved = Vec::new();
    if let Some(cov) = probe["result"]["coverage"].as_array() {
        for entry in cov {
            if entry.get("status").and_then(Value::as_str) == Some("unresolved")
                && let (Some(u), Some(v), Some(p)) = (
                    entry.get("uuid").and_then(Value::as_str),
                    entry.get("version").and_then(Value::as_str),
                    entry.get("path").and_then(Value::as_str),
                )
            {
                unresolved.push((u.to_string(), v.to_string(), p.to_string()));
            }
        }
    }
    let (remote_ev, failures) = crate::dataset_remote::read_exact_flow_name_evidence_remote(
        &unresolved,
        cwd,
        env,
        offline,
        http_transport,
        2,
        200,
    )?;
    let mut readable_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut observed_remote_docs = Vec::new();
    for ev in &remote_ev {
        if ev.document.is_object() {
            readable_keys.insert((ev.uuid.clone(), ev.version.clone()));
            observed_remote_docs.push(ev.document.clone());
        }
    }
    let bound_supplied: Vec<Value> = supplied_flows
        .iter()
        .filter(|doc| {
            let (i, v) = dataset_identity(
                doc.as_object().unwrap(),
                doc.as_object().unwrap(),
                Some("flow"),
            );
            readable_keys.contains(&(i.unwrap(), v.unwrap()))
        })
        .cloned()
        .collect();
    let bound_flows = distinct_reference_documents(
        &[observed_remote_docs.as_slice(), bound_supplied.as_slice()].concat(),
    );
    if !failures.is_empty() {
        let first = &failures[0];
        let fail_keys: BTreeSet<(String, String)> = failures
            .iter()
            .map(|f| (f.uuid.clone(), f.version.clone()))
            .collect();
        let raw_rep = run_document_analysis(
            &json!({
                "operation": "process_flow_references",
                "document": canonical_val,
                "flowDocuments": bound_flows,
            }),
            cwd,
            env,
            runner,
            None,
        )?["result"]
            .clone();
        let (_, _, mut fn_json) =
            finalize_flow_reference_names(canonical_obj, &raw_rep, &bound_flows);
        let issues = fn_json["issues"].as_array_mut().unwrap();
        for issue in issues {
            let u = issue
                .get("params")
                .and_then(|p| p.get("uuid"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let v = issue
                .get("params")
                .and_then(|p| p.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if fail_keys.contains(&(u.to_string(), v.to_string())) {
                issue["code"] = json!("flow_reference_evidence_lookup_failed");
                issue["message"] = json!("The exact Flow name evidence request failed.");
            }
        }
        let failure_rows: Vec<Value> = failures
            .iter()
            .map(|f| {
                let mut m = Map::new();
                m.insert("uuid".to_string(), json!(f.uuid));
                m.insert("version".to_string(), json!(f.version));
                m.insert("stage".to_string(), json!("exact_flow_name_read"));
                m.insert("attempts".to_string(), json!(f.attempts));
                m.insert(
                    "occurrences".to_string(),
                    Value::Array(f.occurrences.clone()),
                );
                if let Some(hs) = f.http_status {
                    m.insert("httpStatus".to_string(), json!(hs));
                }
                if let Some(ref sc) = f.service_code {
                    m.insert("serviceCode".to_string(), json!(sc));
                }
                Value::Object(m)
            })
            .collect();
        let val_payload = json!({
            "status": "failed",
            "lookup_failures": failure_rows,
            "flow_reference_names": fn_json,
        });
        return Err(AppError::cli_with_details(
            "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED",
            format!(
                "Could not read the selected Flow {}@{} for exchange name verification.",
                first.uuid, first.version
            ),
            1,
            json!({ "validation": val_payload }),
        ));
    }
    let raw_rep = run_document_analysis(
        &json!({
            "operation": "process_flow_references",
            "document": canonical_val,
            "flowDocuments": bound_flows,
        }),
        cwd,
        env,
        runner,
        None,
    )?["result"]
        .clone();
    let (fn_status, _, fn_json) =
        finalize_flow_reference_names(canonical_obj, &raw_rep, &bound_flows);
    if fn_status != "passed" {
        let first_path = fn_json["issues"]
            .get(0)
            .and_then(|i| i.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("processDataSet.exchanges.exchange");
        return Err(AppError::cli_with_details(
            "PROCESS_FLOW_NAME_ADMISSION_BLOCKED",
            format!(
                "Process exchange Flow name check {fn_status} at {first_path}. Supply a readable exact Flow version or correct the description."
            ),
            1,
            json!({ "validation": { "flow_reference_names": fn_json } }),
        ));
    }
    Ok(distinct_reference_documents(&observed_remote_docs))
}

#[allow(clippy::too_many_arguments)]
pub fn assert_process_allocation_write_admission(
    canonical_val: &Value,
    extra_data: Option<&Map<String, Value>>,
    current_flow_docs: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<(), AppError> {
    let canonical_obj = canonical_val.as_object().unwrap();
    let sem_ctx = extra_data
        .map(semantic_context_from_input)
        .unwrap_or_else(|| semantic_context_from_input(canonical_obj));
    fn to_list(v: &Value) -> Vec<&Value> {
        match v {
            Value::Array(arr) => arr.iter().collect(),
            other => vec![other],
        }
    }
    let exchanges: Vec<&Map<String, Value>> = canonical_obj
        .get("processDataSet")
        .and_then(|v| v.get("exchanges"))
        .and_then(|v| v.get("exchange"))
        .map(to_list)
        .unwrap_or_default()
        .into_iter()
        .filter_map(Value::as_object)
        .collect();
    let mut selected_ids = BTreeSet::new();
    for ex in &exchanges {
        for alloc in ex
            .get("allocations")
            .and_then(|v| v.get("allocation"))
            .map(to_list)
            .unwrap_or_default()
        {
            if let Some(id_val) = alloc.get("@internalReferenceToCoProduct") {
                if let Some(s) = id_val.as_str() {
                    selected_ids.insert(s.to_string());
                } else if let Some(n) = id_val.as_i64() {
                    selected_ids.insert(n.to_string());
                }
            }
        }
    }
    let mut refs: BTreeMap<(String, String), ()> = BTreeMap::new();
    for ex in &exchanges {
        let eid = match ex.get("@dataSetInternalID") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if selected_ids.contains(&eid)
            && let Some(r) = ex.get("referenceToFlowDataSet").and_then(Value::as_object)
            && let (Some(uuid), Some(ver)) = (
                r.get("@refObjectId").and_then(Value::as_str),
                r.get("@version").and_then(Value::as_str),
            )
        {
            refs.insert((uuid.to_string(), ver.to_string()), ());
        }
    }
    let mut by_key: BTreeMap<(String, String), &Value> = BTreeMap::new();
    for doc in current_flow_docs {
        let (id, ver) = dataset_identity(
            doc.as_object().unwrap(),
            doc.as_object().unwrap(),
            Some("flow"),
        );
        by_key.insert((id.unwrap(), ver.unwrap()), doc);
    }
    let mut documents = Vec::new();
    for (uuid, ver) in refs.keys() {
        let Some(doc) = by_key.get(&(uuid.clone(), ver.clone())) else {
            return Err(AppError::cli(
                "PROCESS_ALLOCATION_WRITE_EVIDENCE_UNRESOLVED",
                format!(
                    "Exact Flow {uuid}@{ver} is unavailable or ambiguous under the current actor."
                ),
                1,
            ));
        };
        let supplied: Vec<&Value> = sem_ctx
            .flow_documents
            .iter()
            .filter(|cand| {
                let (cid, cver) = dataset_identity(
                    cand.as_object().unwrap(),
                    cand.as_object().unwrap(),
                    Some("flow"),
                );
                cid.as_deref() == Some(uuid.as_str()) && cver.as_deref() == Some(ver.as_str())
            })
            .collect();
        if !supplied.is_empty()
            && (supplied.len() != 1 || sha256_json(supplied[0]) != sha256_json(doc))
        {
            return Err(AppError::cli(
                "PROCESS_ALLOCATION_WRITE_EVIDENCE_STALE",
                format!(
                    "Exact Flow {uuid}@{ver} changed after local semantic qualification. Refresh its explicit evidence and revalidate."
                ),
                1,
            ));
        }
        documents.push((*doc).clone());
    }
    let ref_schema_ok = prevalidate_reference_documents(&documents, cwd, env, runner)?;
    let (valid_flow_ev, flow_ctx_issues) = prepare_flow_evidence(&documents, &ref_schema_ok);
    let raw_sem = run_document_analysis(
        &json!({
            "operation": "process_semantics",
            "document": canonical_val,
            "flowDocuments": valid_flow_ev,
        }),
        cwd,
        env,
        runner,
        None,
    )?["result"]
        .clone();
    let (sem_status, _, sem_json) = finalize_allocation_semantics(
        canonical_obj,
        &sem_ctx,
        &raw_sem,
        &valid_flow_ev,
        &flow_ctx_issues,
    );
    if sem_status != "passed" {
        return Err(AppError::cli_with_details(
            "PROCESS_ALLOCATION_WRITE_SEMANTICS_BLOCKED",
            "Process allocation admission requires complete current-user exact Flow evidence.",
            1,
            sem_json,
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn qualify_dataset_write(
    dataset_type: &str,
    canonical_val: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    runner: &dyn TidasRunner,
    http_transport: &dyn crate::supabase_http::HttpTransport,
) -> Result<(Vec<crate::envelope::WarningRecord>, Vec<Value>), AppError> {
    let canonical_obj = canonical_val.as_object().unwrap();
    let mut flow_evidence = Vec::new();
    let mut all_evidence = Vec::new();
    if dataset_type == "process" {
        let annual_ev = if annual_projection_required(canonical_obj) {
            crate::dataset_remote::fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut |docs| next_needed_annual_reference(canonical_obj, docs),
                cwd,
                env,
                offline,
                http_transport,
            )?
        } else {
            Vec::new()
        };
        flow_evidence = assert_process_flow_name_write_admission(
            canonical_val,
            &[],
            cwd,
            env,
            offline,
            runner,
            http_transport,
        )?;
        all_evidence = distinct_reference_documents(
            &[annual_ev.as_slice(), flow_evidence.as_slice()].concat(),
        );
    }

    let mut dummy_res = crate::envelope::CommandResult::new("dataset qualify");
    let mut empty_stdin: &[u8] = &[];
    let mut parsed = ParsedOptions::default();
    parsed
        .singles
        .insert("checks".to_string(), "schema,business".to_string());
    let temp_ref_file = if !all_evidence.is_empty() {
        static QUALIFY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = QUALIFY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-qualify-refs-{}-{seq}.json",
            std::process::id(),
        ));
        fs::write(
            &p,
            serde_json::to_string(&json!({ "documents": all_evidence })).unwrap(),
        )
        .unwrap();
        parsed.singles.insert(
            "reference-documents".to_string(),
            p.to_string_lossy().into_owned(),
        );
        Some(p)
    } else {
        None
    };
    let val_res = apply_dataset_validate_action_with_http(
        dataset_type,
        &parsed,
        canonical_val,
        cwd,
        env,
        offline,
        &mut empty_stdin,
        runner,
        http_transport,
        &mut dummy_res,
    );
    if let Some(p) = temp_ref_file {
        let _ = fs::remove_file(p);
    }
    let validation = val_res?;
    if validation.get("status").and_then(Value::as_str) != Some("passed") {
        return Err(AppError::input(
            "VALIDATION_REQUIRED",
            "Candidate content has failed or incomplete local checks. Run validate and resolve findings before writing.",
        ));
    }
    let references = crate::dataset_remote::check_dataset_references(
        canonical_val,
        cwd,
        env,
        offline,
        http_transport,
    )?;
    if references.get("status").and_then(Value::as_str) != Some("passed_remote_verification") {
        return Err(AppError::input_with_details(
            "REFERENCE_CHECK_FAILED",
            "Candidate reference admission failed; no mutation was dispatched.",
            json!({ "references": references["blockers"] }),
        ));
    }
    let warnings = references["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| crate::envelope::WarningRecord {
            code: w["code"].as_str().unwrap().to_string(),
            message: w["message"].as_str().unwrap().to_string(),
        })
        .collect();
    Ok((warnings, flow_evidence))
}

// =========================================================================
// E. `dataset process admit`
// =========================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathKind {
    Missing,
    Symlink,
    Dir,
    File,
}

fn classify_symlink_meta(
    res: std::io::Result<fs::Metadata>,
    path: &Path,
    err_code: &'static str,
    exit_code: u8,
) -> Result<PathKind, AppError> {
    match res {
        Ok(meta) => {
            let ft = meta.file_type();
            if ft.is_symlink() {
                Ok(PathKind::Symlink)
            } else if ft.is_dir() {
                Ok(PathKind::Dir)
            } else {
                Ok(PathKind::File)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(PathKind::Missing),
        Err(_) => Err(AppError::cli(
            err_code,
            format!("Could not inspect path: {}", path.display()),
            exit_code,
        )),
    }
}

fn inspect_path_os(
    path: &Path,
    err_code: &'static str,
    exit_code: u8,
) -> Result<PathKind, AppError> {
    classify_symlink_meta(fs::symlink_metadata(path), path, err_code, exit_code)
}

struct StrictDirEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
    is_symlink: bool,
}

type RawDirListing =
    std::io::Result<Vec<std::io::Result<(String, PathBuf, std::io::Result<fs::FileType>)>>>;

fn parse_strict_dir_listing(
    dir: &Path,
    raw: RawDirListing,
    code: &'static str,
    exit_code: u8,
) -> Result<Vec<StrictDirEntry>, AppError> {
    let items = raw.map_err(|_| {
        AppError::cli(
            code,
            format!("Could not read directory: {}", dir.display()),
            exit_code,
        )
    })?;
    let mut entries = Vec::with_capacity(items.len());
    for item_res in items {
        let (name, path, ft_res) = item_res.map_err(|_| {
            AppError::cli(
                code,
                format!("Could not read directory entry in: {}", dir.display()),
                exit_code,
            )
        })?;
        let ft = ft_res.map_err(|_| {
            AppError::cli(
                code,
                format!("Could not inspect directory entry: {}", path.display()),
                exit_code,
            )
        })?;
        entries.push(StrictDirEntry {
            name,
            path,
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
            is_symlink: ft.is_symlink(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

fn read_dir_entries_os(
    dir: &Path,
    code: &'static str,
    exit_code: u8,
) -> Result<Vec<StrictDirEntry>, AppError> {
    let raw: RawDirListing = fs::read_dir(dir).map(|rd| {
        rd.map(|res| {
            res.map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                    entry.file_type(),
                )
            })
        })
        .collect()
    });
    parse_strict_dir_listing(dir, raw, code, exit_code)
}

fn collect_json_files_with(
    target: &Path,
    empty_code: &str,
    inspect_path: &dyn Fn(&Path) -> Result<PathKind, AppError>,
    read_dir: &dyn Fn(&Path) -> Result<Vec<StrictDirEntry>, AppError>,
) -> Result<Vec<PathBuf>, AppError> {
    match inspect_path(target)? {
        PathKind::Missing => {
            return Err(AppError::cli(
                "INPUT_NOT_FOUND",
                format!("Input path not found: {}", target.display()),
                2,
            ));
        }
        PathKind::Symlink => {
            return Err(AppError::cli(
                "INPUT_READ_FAILED",
                format!("Symlink input path is not allowed: {}", target.display()),
                2,
            ));
        }
        PathKind::File => return Ok(vec![target.to_path_buf()]),
        PathKind::Dir => {}
    }
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, bool)> = vec![(target.to_path_buf(), true)];
    while let Some((item, is_dir)) = stack.pop() {
        if is_dir {
            let dir_entries = read_dir(&item)?;
            for entry in dir_entries.into_iter().rev() {
                if entry.is_dir {
                    stack.push((entry.path, true));
                } else if entry.is_file {
                    let lower = entry.name.to_lowercase();
                    if lower.ends_with(".json") || lower.ends_with(".jsonl") {
                        stack.push((entry.path, false));
                    }
                }
            }
        } else {
            files.push(item);
        }
    }
    if files.is_empty() {
        return Err(AppError::cli(
            empty_code,
            format!(
                "Input directory contains no .json or .jsonl files: {}",
                target.display()
            ),
            2,
        ));
    }
    Ok(files)
}

fn collect_json_files_recursive(target: &Path, empty_code: &str) -> Result<Vec<PathBuf>, AppError> {
    collect_json_files_with(
        target,
        empty_code,
        &|p| inspect_path_os(p, "INPUT_READ_FAILED", 2),
        &|dir| read_dir_entries_os(dir, "INPUT_READ_FAILED", 2),
    )
}

fn read_dataset_rows_from_file(file: &Path) -> Result<Vec<Map<String, Value>>, AppError> {
    let lower = file.to_string_lossy().to_lowercase();
    if lower.ends_with(".jsonl") {
        let f = fs::File::open(file).map_err(|_| {
            AppError::cli(
                "INPUT_NOT_FOUND",
                format!("Input file not found: {}", file.display()),
                2,
            )
        })?;
        let reader = BufReader::new(f);
        let mut rows = Vec::new();
        let mut row_idx = 0usize;
        for line_res in reader.lines() {
            let line = line_res.map_err(|_| {
                AppError::cli(
                    "INPUT_READ_FAILED",
                    format!("Could not read JSONL file: {}", file.display()),
                    2,
                )
            })?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
                AppError::cli(
                    "INPUT_INVALID_JSONL",
                    format!(
                        "Input file contains invalid JSONL at line {}: {}",
                        row_idx + 1,
                        file.display()
                    ),
                    2,
                )
            })?;
            let Some(obj) = parsed.as_object() else {
                return Err(AppError::cli(
                    "INPUT_INVALID_JSONL_ROW",
                    format!(
                        "Expected JSON object rows in JSONL input: {} (line {})",
                        file.display(),
                        row_idx + 1
                    ),
                    2,
                ));
            };
            rows.push(obj.clone());
            row_idx += 1;
        }
        return Ok(rows);
    }

    let text = fs::read_to_string(file).map_err(|_| {
        AppError::cli(
            "INPUT_READ_FAILED",
            format!("Could not read input file: {}", file.display()),
            2,
        )
    })?;
    let parsed: Value = serde_json::from_str(&text).map_err(|_| {
        AppError::cli(
            "INPUT_INVALID_JSON",
            format!("Input file is not valid JSON: {}", file.display()),
            2,
        )
    })?;
    let list = match parsed {
        Value::Object(ref map) if map.get("rows").is_some_and(Value::is_array) => {
            map["rows"].as_array().unwrap().clone()
        }
        Value::Array(arr) => arr,
        other => vec![other],
    };
    let mut rows = Vec::with_capacity(list.len());
    for (idx, item) in list.into_iter().enumerate() {
        let Value::Object(obj) = item else {
            return Err(AppError::cli(
                "DATASET_INPUT_INVALID_ROW",
                format!(
                    "Expected JSON object rows in dataset input: {} (index {idx})",
                    file.display()
                ),
                2,
            ));
        };
        rows.push(obj);
    }
    Ok(rows)
}

fn read_admit_reference_json_file(file: &Path) -> Result<Vec<Value>, AppError> {
    let text = fs::read_to_string(file).map_err(|_| {
        AppError::cli(
            "INPUT_READ_FAILED",
            format!("Could not read input file: {}", file.display()),
            2,
        )
    })?;
    let parsed: Value = serde_json::from_str(&text).map_err(|_| {
        AppError::cli(
            "INPUT_INVALID_JSON",
            format!("Input file is not valid JSON: {}", file.display()),
            2,
        )
    })?;
    match parsed {
        Value::Object(ref map) if map.get("documents").is_some_and(Value::is_array) => {
            let arr = map["documents"].as_array().unwrap();
            if arr.iter().any(|x| !x.is_object()) {
                return Err(AppError::cli(
                    "ANNUAL_REFERENCE_INPUT_INVALID",
                    "Reference documents file must contain JSON objects under {documents: [...]}.",
                    2,
                ));
            }
            Ok(arr.clone())
        }
        Value::Array(arr) => {
            if arr.iter().any(|x| !x.is_object()) {
                return Err(AppError::cli(
                    "ANNUAL_REFERENCE_INPUT_INVALID",
                    "Reference documents array must contain JSON objects.",
                    2,
                ));
            }
            Ok(arr)
        }
        Value::Object(_) => Ok(vec![parsed]),
        _ => Err(AppError::cli(
            "ANNUAL_REFERENCE_INPUT_INVALID",
            "Reference documents must be JSON objects, an array, or {documents: [...]}.",
            2,
        )),
    }
}

fn load_admit_reference_documents(reference_path: &Path) -> Result<Vec<Value>, AppError> {
    let files = collect_json_files_recursive(reference_path, "ANNUAL_REFERENCE_INPUT_INVALID")?;
    let mut docs = Vec::new();
    for file in files {
        if file.to_string_lossy().to_lowercase().ends_with(".jsonl") {
            for row in read_dataset_rows_from_file(&file)? {
                docs.push(Value::Object(row));
            }
            continue;
        }
        docs.extend(read_admit_reference_json_file(&file)?);
    }
    Ok(docs)
}

pub fn apply_dataset_process_admit_action(
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    local: &mut CommandResult,
) -> Result<Value, AppError> {
    let input_raw = require_text(parsed.singles.get("input"), "--input")?;
    let ref_raw = optional_text(
        parsed.singles.get("reference-documents"),
        "--reference-documents",
    )?;
    let allow_unknown_annual = parsed.flags.contains("allow-unknown-annual");
    if let Some(out) = parsed.singles.get("output") {
        assert_separate_command_files(cwd, out, Some(&input_raw))?;
        if let Some(ref r) = ref_raw {
            assert_separate_command_files(cwd, out, Some(r))?;
        }
    }

    let resolved_input = resolve_path(cwd, &input_raw);
    let input_files = collect_json_files_recursive(&resolved_input, "ADMIT_INPUT_EMPTY")?;
    let reference_documents = match &ref_raw {
        Some(rp) => {
            distinct_reference_documents(&load_admit_reference_documents(&resolve_path(cwd, rp))?)
        }
        None => Vec::new(),
    };
    let shared_flow_docs: Vec<Value> = reference_documents
        .iter()
        .filter(|d| d.get("flowDataSet").is_some_and(Value::is_object))
        .cloned()
        .collect();

    struct PendingRow {
        index: usize,
        source: String,
        payload: Map<String, Value>,
        kind: Option<&'static str>,
        id: Option<String>,
        version: Option<String>,
        payload_sha256: String,
        sem_ctx: Option<ParsedSemanticContext>,
    }

    let mut pending: Vec<PendingRow> = Vec::new();
    let mut all_ref_docs_for_precheck = reference_documents.clone();

    for file in &input_files {
        let start_idx = pending.len();
        let rows = read_dataset_rows_from_file(file)?;
        let row_count = rows.len();
        for (row_idx, row) in rows.into_iter().enumerate() {
            let payload = unwrap_dataset_payload(&row).clone();
            let kind = detect_dataset_kind(&row);
            let (id, version) = dataset_identity(&row, &payload, kind);
            let payload_sha256 = sha256_json(&Value::Object(payload.clone()));
            let sem_ctx = if kind == Some("process") {
                let sc = semantic_context_from_input(&row);
                all_ref_docs_for_precheck.extend(sc.flow_documents.iter().cloned());
                Some(sc)
            } else {
                None
            };
            pending.push(PendingRow {
                index: pending.len(),
                source: format!("{}#{row_idx}", file.display()),
                payload,
                kind,
                id,
                version,
                payload_sha256,
                sem_ctx,
            });
        }
        if row_count == 1 {
            pending[start_idx].source = if input_files.len() == 1 {
                resolved_input.to_string_lossy().into_owned()
            } else {
                file.to_string_lossy().into_owned()
            };
        }
    }

    let ref_schema_ok =
        prevalidate_reference_documents(&all_ref_docs_for_precheck, cwd, env, runner)?;
    let (shared_valid_flow_ev, shared_flow_ctx_issues) =
        prepare_flow_evidence(&shared_flow_docs, &ref_schema_ok);

    // Batch all process rows without custom row-level `semantic_context.flow_documents` into ONE tidas spawn!
    let mut shared_batch_indices: Vec<usize> = Vec::new();
    let mut shared_batch_items: Vec<Value> = Vec::new();
    for (idx, p) in pending.iter().enumerate() {
        if p.kind == Some("process")
            && p.sem_ctx
                .as_ref()
                .is_none_or(|sc| sc.flow_documents.is_empty())
        {
            shared_batch_indices.push(idx);
            shared_batch_items.push(json!({
                "category": "processes",
                "document": Value::Object(p.payload.clone()),
                "runProcessSemantics": true,
                "runProcessFlowReferences": shared_flow_ctx_issues.is_empty(),
            }));
        }
    }

    let mut bundle_results: BTreeMap<usize, Value> = BTreeMap::new();
    if !shared_batch_items.is_empty() {
        let resp = run_document_analysis(
            &json!({
                "operation": "validate_document_bundle",
                "items": shared_batch_items,
                "flowDocuments": if shared_flow_ctx_issues.is_empty() {
                    shared_flow_docs.clone()
                } else {
                    shared_valid_flow_ev.clone()
                },
            }),
            cwd,
            env,
            runner,
            None,
        )?;
        for (idx, res) in shared_batch_indices
            .into_iter()
            .zip(resp["results"].as_array().unwrap().iter().cloned())
        {
            bundle_results.insert(idx, res);
        }
    }

    let mut items: Vec<Map<String, Value>> = Vec::with_capacity(pending.len());
    for (idx, p) in pending.iter().enumerate() {
        if p.kind != Some("process") {
            let mut item = Map::new();
            item.insert("index".to_string(), json!(p.index));
            item.insert("source".to_string(), json!(p.source));
            item.insert("id".to_string(), json!(p.id));
            item.insert("version".to_string(), json!(p.version));
            item.insert("payloadSha256".to_string(), json!(p.payload_sha256));
            item.insert("status".to_string(), json!("rejected"));
            item.insert("ruleVerification".to_string(), json!(false));
            item.insert("annualVolumePolicy".to_string(), Value::Null);
            item.insert(
                "checks".to_string(),
                json!({
                    "schema": "failed",
                    "contentHygiene": "passed",
                    "authoringEvidence": "failed",
                    "multilingual": "passed",
                    "flowReferenceNames": "unresolved",
                    "allocationSemantics": "unresolved",
                    "annualVolume": "not_applicable",
                    "batchCollision": "passed",
                }),
            );
            item.insert("issueCount".to_string(), json!(1));
            item.insert(
                "issues".to_string(),
                json!([{
                    "layer": "schema",
                    "code": "process_wrapper_required",
                    "path": "<root>",
                    "message": "Expected a TIDAS processDataSet JSON object.",
                }]),
            );
            items.push(item);
            continue;
        }

        let sem_ctx = p.sem_ctx.as_ref().unwrap();
        let (merged_flows, valid_flow_ev, flow_ctx_issues, entry, raw_flow_refs) =
            if let Some(cached) = bundle_results.get(&idx) {
                let fn_raw = if shared_flow_ctx_issues.is_empty() {
                    cached["processFlowReferences"].clone()
                } else {
                    run_document_analysis(
                        &json!({
                            "operation": "process_flow_references",
                            "document": Value::Object(p.payload.clone()),
                            "flowDocuments": shared_flow_docs,
                        }),
                        cwd,
                        env,
                        runner,
                        None,
                    )?["result"]
                        .clone()
                };
                (
                    shared_flow_docs.clone(),
                    shared_valid_flow_ev.clone(),
                    shared_flow_ctx_issues.clone(),
                    cached.clone(),
                    fn_raw,
                )
            } else {
                let mut combined = shared_flow_docs.clone();
                combined.extend(sem_ctx.flow_documents.iter().cloned());
                let merged = distinct_reference_documents(&combined);
                let (vfe, fci) = prepare_flow_evidence(&merged, &ref_schema_ok);
                let resp = run_document_analysis(
                    &json!({
                        "operation": "validate_document_bundle",
                        "items": [{
                            "category": "processes",
                            "document": Value::Object(p.payload.clone()),
                            "runProcessSemantics": true,
                            "runProcessFlowReferences": fci.is_empty(),
                        }],
                        "flowDocuments": if fci.is_empty() { merged.clone() } else { vfe.clone() },
                    }),
                    cwd,
                    env,
                    runner,
                    None,
                )?;
                let ent = resp["results"][0].clone();
                let fn_raw = if fci.is_empty() {
                    ent["processFlowReferences"].clone()
                } else {
                    run_document_analysis(
                        &json!({
                            "operation": "process_flow_references",
                            "document": Value::Object(p.payload.clone()),
                            "flowDocuments": merged,
                        }),
                        cwd,
                        env,
                        runner,
                        None,
                    )?["result"]
                        .clone()
                };
                (merged, vfe, fci, ent, fn_raw)
            };

        let schema_ok = entry["schema"]["ok"].as_bool().unwrap_or(false);
        let raw_schema_issues = entry["schema"]["issues"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let (sem_status, sem_issues, _) = finalize_allocation_semantics(
            &p.payload,
            sem_ctx,
            &entry["processSemantics"],
            &valid_flow_ev,
            &flow_ctx_issues,
        );
        let (fn_status, fn_issues, _) =
            finalize_flow_reference_names(&p.payload, &raw_flow_refs, &merged_flows);
        let annual = analyze_process_annual_volume(
            &p.payload,
            &reference_documents,
            &ref_schema_ok,
            allow_unknown_annual,
        );
        let mut required_issues: Vec<ValidationIssueItem> =
            collect_process_required_field_issues(&p.payload, allow_unknown_annual)
                .into_iter()
                .filter(|issue| {
                    !(issue.code == "annual_supply_or_production_volume_not_annualized"
                        && annual.status == "passed")
                        && !annual
                            .issues
                            .iter()
                            .any(|a| a.code == issue.code && a.path == issue.path)
                })
                .collect();
        required_issues.extend(annual.issues.iter().cloned());
        let placeholder_issues = collect_process_placeholder_issues(&p.payload);
        let layers = build_dataset_validation_layers(
            &p.payload,
            schema_ok,
            raw_schema_issues,
            &required_issues,
            &placeholder_issues,
        );

        let annual_keys: BTreeSet<(String, String)> = annual
            .issues
            .iter()
            .map(|i| (i.code.clone(), i.path.clone()))
            .collect();
        let mut issues: Vec<Value> = Vec::new();
        for i in &layers.schema_issues {
            issues.push(
                json!({"layer": "schema", "code": i.code, "path": i.path, "message": i.message}),
            );
        }
        for i in &placeholder_issues {
            issues.push(json!({"layer": "content_hygiene", "code": i.code, "path": i.path, "message": i.message}));
        }
        for i in &required_issues {
            if !annual_keys.contains(&(i.code.clone(), i.path.clone())) {
                issues.push(json!({"layer": "authoring_evidence", "code": i.code, "path": i.path, "message": i.message}));
            }
        }
        for i in &layers.multilingual_issues {
            issues.push(json!({"layer": "multilingual", "code": i.code, "path": i.path, "message": i.message}));
        }
        for i in &annual.issues {
            issues.push(json!({"layer": "annual_volume", "code": i.code, "path": i.path, "message": i.message}));
        }
        for i in &sem_issues {
            issues.push(json!({"layer": "allocation_semantics", "code": i.code, "path": i.path, "message": i.message}));
        }
        if fn_status != "passed" {
            for i in &fn_issues {
                issues.push(json!({"layer": "flow_reference_names", "code": i.code, "path": i.path, "message": i.message}));
            }
        }

        let mut batch_collision = "passed";
        if p.id.is_none() || p.version.is_none() {
            batch_collision = "failed";
            issues.push(json!({
                "layer": "batch_collision",
                "code": "process_identity_missing",
                "path": "processDataSet",
                "message": "Process dataset must declare non-empty UUID and dataSetVersion.",
            }));
        }

        let hard_failed = !layers.schema_passed
            || !layers.content_passed
            || !layers.authoring_passed
            || !layers.multilingual_passed
            || fn_status == "failed"
            || sem_status == "failed"
            || annual.status == "failed"
            || batch_collision == "failed";
        let incomplete = !hard_failed
            && (fn_status == "unresolved"
                || sem_status == "unresolved"
                || annual.status == "unresolved");
        let used_unknown = annual.status == "accepted_unknown";
        let status = if hard_failed {
            "rejected"
        } else if incomplete {
            "incomplete"
        } else if used_unknown {
            "admitted_with_unknown_annual"
        } else {
            "admitted"
        };

        let mut item = Map::new();
        item.insert("index".to_string(), json!(p.index));
        item.insert("source".to_string(), json!(p.source));
        item.insert("id".to_string(), json!(p.id));
        item.insert("version".to_string(), json!(p.version));
        item.insert("payloadSha256".to_string(), json!(p.payload_sha256));
        item.insert("status".to_string(), json!(status));
        item.insert("ruleVerification".to_string(), json!(status == "admitted"));
        item.insert(
            "annualVolumePolicy".to_string(),
            if used_unknown {
                json!(PROCESS_UNKNOWN_ANNUAL_POLICY)
            } else {
                Value::Null
            },
        );
        item.insert(
            "checks".to_string(),
            json!({
                "schema": if layers.schema_passed { "passed" } else { "failed" },
                "contentHygiene": if layers.content_passed { "passed" } else { "failed" },
                "authoringEvidence": if layers.authoring_passed { "passed" } else { "failed" },
                "multilingual": if layers.multilingual_passed { "passed" } else { "failed" },
                "flowReferenceNames": fn_status,
                "allocationSemantics": sem_status,
                "annualVolume": annual.status,
                "batchCollision": batch_collision,
            }),
        );
        item.insert("issueCount".to_string(), json!(issues.len()));
        item.insert("issues".to_string(), Value::Array(issues));
        items.push(item);
    }

    // Batch collision detection preserving insertion order.
    let mut pair_order: Vec<(String, String)> = Vec::new();
    let mut by_pair: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut id_order: Vec<String> = Vec::new();
    let mut by_id: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        let is_non_proc = item["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"].as_str() == Some("process_wrapper_required"));
        if is_non_proc {
            continue;
        }
        if let (Some(id), Some(ver)) = (
            item["id"].as_str().map(ToString::to_string),
            item["version"].as_str().map(ToString::to_string),
        ) {
            let key = (id, ver);
            if !by_pair.contains_key(&key) {
                pair_order.push(key.clone());
            }
            by_pair.entry(key).or_default().push(idx);
        }
        if let Some(id) = item["id"].as_str().map(ToString::to_string) {
            if !by_id.contains_key(&id) {
                id_order.push(id.clone());
            }
            by_id.entry(id).or_default().push(idx);
        }
    }

    let mut duplicate_identity_versions = Vec::new();
    for pair in pair_order {
        let group = &by_pair[&pair];
        if group.len() < 2 {
            continue;
        }
        let sources: Vec<String> = group
            .iter()
            .map(|&i| items[i]["source"].as_str().unwrap().to_string())
            .collect();
        duplicate_identity_versions.push(json!({
            "id": pair.0,
            "version": pair.1,
            "sources": sources,
        }));
        let group_len = group.len();
        for &i in group {
            items[i]["checks"]
                .as_object_mut()
                .unwrap()
                .insert("batchCollision".to_string(), json!("failed"));
            items[i].insert("status".to_string(), json!("rejected"));
            items[i].insert("ruleVerification".to_string(), json!(false));
            let issues_arr = items[i]["issues"].as_array_mut().unwrap();
            issues_arr.push(json!({
                "layer": "batch_collision",
                "code": "batch_duplicate_identity_version",
                "path": "processDataSet",
                "message": format!("Duplicate process identity {}@{} appears {group_len} times in batch.", pair.0, pair.1),
            }));
            let count = issues_arr.len();
            items[i].insert("issueCount".to_string(), json!(count));
        }
    }

    let mut same_id_multiple_versions = Vec::new();
    for id in id_order {
        let group = &by_id[&id];
        let versions: Vec<String> = group
            .iter()
            .filter_map(|&i| items[i]["version"].as_str().map(ToString::to_string))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if versions.len() > 1 {
            let sources: Vec<String> = group
                .iter()
                .map(|&i| items[i]["source"].as_str().unwrap().to_string())
                .collect();
            same_id_multiple_versions.push(json!({
                "id": id,
                "versions": versions,
                "sources": sources,
            }));
        }
    }

    let admitted = items
        .iter()
        .filter(|i| i["status"].as_str() == Some("admitted"))
        .count();
    let admitted_unknown = items
        .iter()
        .filter(|i| i["status"].as_str() == Some("admitted_with_unknown_annual"))
        .count();
    let incomplete_count = items
        .iter()
        .filter(|i| i["status"].as_str() == Some("incomplete"))
        .count();
    let rejected = items
        .iter()
        .filter(|i| i["status"].as_str() == Some("rejected"))
        .count();
    let total_issues: u64 = items
        .iter()
        .map(|i| i["issueCount"].as_u64().unwrap_or(0))
        .sum();
    let admit_status = if rejected > 0 {
        "failed"
    } else if incomplete_count > 0 {
        "incomplete"
    } else {
        "passed"
    };

    let admission = json!({
        "schemaVersion": PROCESS_ADMIT_SCHEMA,
        "mode": "offline",
        "networkUsed": false,
        "policy": {
            "allowUnknownAnnual": allow_unknown_annual,
            "unknownAnnualPolicy": if allow_unknown_annual { json!(PROCESS_UNKNOWN_ANNUAL_POLICY) } else { Value::Null },
        },
        "inputPath": resolved_input.to_string_lossy(),
        "referenceDocumentCount": reference_documents.len(),
        "status": admit_status,
        "counts": {
            "total": items.len(),
            "admitted": admitted,
            "admittedWithUnknownAnnual": admitted_unknown,
            "incomplete": incomplete_count,
            "rejected": rejected,
            "duplicateIdentityVersions": duplicate_identity_versions.len(),
            "totalIssues": total_issues,
        },
        "collisions": {
            "duplicateIdentityVersions": duplicate_identity_versions,
            "sameIdMultipleVersions": same_id_multiple_versions,
        },
        "items": items.into_iter().map(Value::Object).collect::<Vec<_>>(),
    });

    local.data = json!({ "admission": admission.clone() });
    if admit_status == "failed" {
        local.status = "failed".to_string();
    } else if admit_status == "incomplete" {
        local.status = "partial".to_string();
    }
    local.outcome = format!("process_admit_{admit_status}");
    local.summary = format!(
        "process offline admission {admit_status}: {} dataset(s), {admitted} admitted, {admitted_unknown} admitted_with_unknown_annual, {incomplete_count} incomplete, {rejected} rejected.",
        admission["counts"]["total"]
    );
    let mut eff = Map::new();
    eff.insert("inputPath".to_string(), json!(input_raw));
    if let Some(ref rp) = ref_raw {
        eff.insert("referenceDocumentsPath".to_string(), json!(rp));
    }
    eff.insert(
        "allowUnknownAnnual".to_string(),
        json!(allow_unknown_annual),
    );
    local.context["effectiveInput"] = Value::Object(eff);
    if !allow_unknown_annual {
        local.context["defaultedInputs"] = json!({ "allowUnknownAnnual": false });
    }
    local.completeness = json!({
        "scope": "offline_process_admission",
        "networkUsed": false,
        "truncated": false,
    });
    Ok(admission)
}

// =========================================================================
// F. `validation run` (8-category TIDAS package directory validation)
// =========================================================================

fn render_validation_help() -> &'static str {
    "Usage:
  tiangong-lca validation run --input-dir <dir> [options]

Options:
  --input-dir <dir>    TIDAS package directory
  --engine <mode>      auto | sdk (default: auto)
  --report-file <file> Write the structured validation report to a file
  --json               Print compact JSON
  -h, --help"
}

fn pkg_issue(
    category: &str,
    file_path: &str,
    location: &str,
    message: String,
    issue_code: &str,
    context: Value,
) -> Value {
    json!({
        "issue_code": issue_code,
        "severity": "error",
        "category": category,
        "file_path": file_path,
        "message": message,
        "location": location,
        "context": context,
    })
}

fn summarize_pkg_issues(issues: &[Value]) -> Value {
    let error_count = issues
        .iter()
        .filter(|i| i["severity"].as_str() == Some("error"))
        .count();
    let warning_count = issues
        .iter()
        .filter(|i| i["severity"].as_str() == Some("warning"))
        .count();
    let info_count = issues
        .iter()
        .filter(|i| i["severity"].as_str() == Some("info"))
        .count();
    json!({
        "issue_count": issues.len(),
        "error_count": error_count,
        "warning_count": warning_count,
        "info_count": info_count,
    })
}

fn level_as_f64(item: &Map<String, Value>) -> Option<f64> {
    match item.get("@level") {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn js_str_field(item: &Map<String, Value>, key: &str) -> String {
    match item.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn process_l0_to_l1_valid(parent: &str, child: &str) -> bool {
    match parent {
        "A" => matches!(child, "01" | "02" | "03"),
        "B" => matches!(child, "05" | "06" | "07" | "08" | "09"),
        "C" => child.len().eq(&2) && child.parse::<u32>().is_ok_and(|n| (10..=33).contains(&n)),
        "D" => child == "35",
        "E" => matches!(child, "36" | "37" | "38" | "39"),
        "F" => matches!(child, "41" | "42" | "43"),
        "G" => matches!(child, "46" | "47"),
        "H" => matches!(child, "49" | "50" | "51" | "52" | "53"),
        "I" => matches!(child, "55" | "56"),
        "J" => matches!(child, "58" | "59" | "60"),
        "K" => matches!(child, "61" | "62" | "63"),
        "L" => matches!(child, "64" | "65" | "66"),
        "M" => child == "68",
        "N" => matches!(child, "69" | "70" | "71" | "72" | "73" | "74" | "75"),
        "O" => matches!(child, "77" | "78" | "79" | "80" | "81" | "82"),
        "P" => child == "84",
        "Q" => child == "85",
        "R" => matches!(child, "86" | "87" | "88"),
        "S" => matches!(child, "90" | "91" | "92" | "93"),
        "T" => matches!(child, "94" | "95" | "96"),
        "U" => matches!(child, "97" | "98"),
        "V" => child == "99",
        _ => false,
    }
}

fn validate_pkg_classification_issues(
    json_item: &Value,
    category: &str,
    file_path: &str,
) -> Vec<Value> {
    let mut messages: Vec<String> = Vec::new();
    match category {
        "flows" => {
            let fds = json_item.get("flowDataSet").and_then(Value::as_object);
            let ds_type = fds
                .and_then(|f| f.get("modellingAndValidation"))
                .and_then(|m| m.get("LCIMethod"))
                .and_then(|l| l.get("typeOfDataSet"))
                .and_then(Value::as_str);
            let ci = fds
                .and_then(|f| f.get("flowInformation"))
                .and_then(|i| i.get("dataSetInformation"))
                .and_then(|d| d.get("classificationInformation"));
            if matches!(ds_type, Some("Product flow" | "Waste flow")) {
                if let Some(arr) = ci
                    .and_then(|c| c.get("common:classification"))
                    .and_then(|c| c.get("common:class"))
                    .and_then(Value::as_array)
                {
                    let items: Vec<&Map<String, Value>> =
                        arr.iter().filter_map(Value::as_object).collect();
                    for (idx, item) in items.iter().enumerate() {
                        let lvl = level_as_f64(item);
                        if lvl != Some(idx as f64) {
                            let disp = lvl.map_or_else(|| "NaN".to_string(), |v| v.to_string());
                            messages.push(format!(
                                "Product flow classification level sorting error: at index {idx}, expected level {idx}, got {disp}"
                            ));
                        }
                    }
                    for idx in 1..items.len() {
                        let parent_id = js_str_field(items[idx - 1], "@classId");
                        let child_id = js_str_field(items[idx], "@classId");
                        if !child_id.starts_with(&parent_id) {
                            messages.push(format!(
                                "Product flow classification code error: child code '{child_id}' does not start with parent code '{parent_id}'"
                            ));
                        }
                    }
                }
            } else if ds_type == Some("Elementary flow")
                && let Some(arr) = ci
                    .and_then(|c| c.get("common:elementaryFlowCategorization"))
                    .and_then(|c| c.get("common:category"))
                    .and_then(Value::as_array)
            {
                let items: Vec<&Map<String, Value>> =
                    arr.iter().filter_map(Value::as_object).collect();
                for (idx, item) in items.iter().enumerate() {
                    let lvl = level_as_f64(item);
                    if lvl != Some(idx as f64) {
                        let disp = lvl.map_or_else(|| "NaN".to_string(), |v| v.to_string());
                        messages.push(format!(
                            "Elementary flow classification level sorting error: at index {idx}, expected level {idx}, got {disp}"
                        ));
                    }
                }
                for idx in 1..items.len() {
                    let parent_id = js_str_field(items[idx - 1], "@catId");
                    let child_id = js_str_field(items[idx], "@catId");
                    if !child_id.starts_with(&parent_id) {
                        messages.push(format!(
                            "Elementary flow classification code error: child code '{child_id}' does not start with parent code '{parent_id}'"
                        ));
                    }
                }
            }
        }
        "processes" | "lifecyclemodels" => {
            let classes = if category == "processes" {
                json_item
                    .get("processDataSet")
                    .and_then(|p| p.get("processInformation"))
                    .and_then(|i| i.get("dataSetInformation"))
                    .and_then(|d| d.get("classificationInformation"))
                    .and_then(|c| c.get("common:classification"))
                    .and_then(|c| c.get("common:class"))
                    .and_then(Value::as_array)
            } else {
                json_item
                    .get("lifecycleModelDataSet")
                    .and_then(|p| p.get("lifecycleModelInformation"))
                    .and_then(|i| i.get("dataSetInformation"))
                    .and_then(|d| d.get("classificationInformation"))
                    .and_then(|c| c.get("common:classification"))
                    .and_then(|c| c.get("common:class"))
                    .and_then(Value::as_array)
            };
            if let Some(arr) = classes {
                let items: Vec<&Map<String, Value>> =
                    arr.iter().filter_map(Value::as_object).collect();
                for (idx, item) in items.iter().enumerate() {
                    let lvl = level_as_f64(item);
                    if lvl != Some(idx as f64) {
                        let disp = lvl.map_or_else(|| "NaN".to_string(), |v| v.to_string());
                        messages.push(format!(
                            "Processes classification level sorting error: at index {idx}, expected level {idx}, got {disp}"
                        ));
                    }
                }
                for idx in 1..items.len() {
                    let p_lvl = level_as_f64(items[idx - 1]);
                    let c_lvl = level_as_f64(items[idx]);
                    let parent_id = js_str_field(items[idx - 1], "@classId");
                    let child_id = js_str_field(items[idx], "@classId");
                    if p_lvl == Some(0.0) && c_lvl == Some(1.0) {
                        if !process_l0_to_l1_valid(&parent_id, &child_id) {
                            messages.push(format!(
                                "Processes classification code error: level 1 code '{child_id}' does not correspond to level 0 code '{parent_id}'"
                            ));
                        }
                    } else if !child_id.starts_with(&parent_id) {
                        messages.push(format!(
                            "Processes classification code error: child code '{child_id}' does not start with parent code '{parent_id}'"
                        ));
                    }
                }
            }
        }
        "sources" => {
            let raw = json_item
                .get("sourceDataSet")
                .and_then(|s| s.get("sourceInformation"))
                .and_then(|i| i.get("dataSetInformation"))
                .and_then(|d| d.get("classificationInformation"))
                .and_then(|c| c.get("common:classification"))
                .and_then(|c| c.get("common:class"));
            let items: Vec<&Map<String, Value>> = as_vec(raw)
                .into_iter()
                .filter_map(Value::as_object)
                .collect();
            for (idx, item) in items.iter().enumerate() {
                match level_as_f64(item) {
                    None => messages.push(format!(
                        "Sources classification level parsing error: missing or invalid '@level' at index {idx}"
                    )),
                    Some(lvl) if lvl != idx as f64 => messages.push(format!(
                        "Sources classification level sorting error: at index {idx}, expected level {idx}, got {lvl}"
                    )),
                    _ => {}
                }
            }
            for idx in 1..items.len() {
                match (
                    items[idx - 1].get("@classId").and_then(Value::as_str),
                    items[idx].get("@classId").and_then(Value::as_str),
                ) {
                    (Some(p), Some(c)) => {
                        if !c.starts_with(p) {
                            messages.push(format!(
                                "Sources classification code error: child code '{c}' does not start with parent code '{p}'"
                            ));
                        }
                    }
                    _ => messages.push(format!(
                        "Sources classification code error: missing '@classId' for parent index {} or child index {idx}",
                        idx - 1
                    )),
                }
            }
        }
        _ => {}
    }
    messages
        .into_iter()
        .map(|msg| {
            pkg_issue(
                category,
                file_path,
                "<root>",
                msg,
                "classification_hierarchy_error",
                json!({}),
            )
        })
        .collect()
}

fn validate_pkg_localized_walk(
    node: &Value,
    current_path: &str,
    category: &str,
    file_path: &str,
    out: &mut Vec<Value>,
) {
    match node {
        Value::Object(map) => {
            let loc = if current_path.is_empty() {
                "<root>"
            } else {
                current_path
            };
            if let Some(lang) = map.get("@xml:lang").and_then(Value::as_str) {
                if !TIDAS_LANGUAGE_CODES.contains(&lang) {
                    out.push(pkg_issue(
                        category,
                        file_path,
                        loc,
                        format!("Localized text error at {loc}: @xml:lang '{lang}' is not a TIDAS Languages enumeration value"),
                        "localized_text_language_not_in_tidas_enum",
                        json!({}),
                    ));
                }
                if let Some(text) = map.get("#text").and_then(Value::as_str) {
                    let has_zh = has_chinese_char(text);
                    if lang == "zh" && !has_zh {
                        out.push(pkg_issue(
                            category,
                            file_path,
                            loc,
                            format!("Localized text error at {loc}: @xml:lang '{lang}' must include at least one Chinese character"),
                            "localized_text_language_error",
                            json!({}),
                        ));
                    }
                    if lang == "en" && has_zh {
                        out.push(pkg_issue(
                            category,
                            file_path,
                            loc,
                            format!("Localized text error at {loc}: @xml:lang '{lang}' must not contain Chinese characters"),
                            "localized_text_language_error",
                            json!({}),
                        ));
                    }
                }
            }
            for (k, v) in map {
                let child = if current_path.is_empty() {
                    k.clone()
                } else {
                    format!("{current_path}/{k}")
                };
                validate_pkg_localized_walk(v, &child, category, file_path, out);
            }
        }
        Value::Array(items) => {
            for (idx, v) in items.iter().enumerate() {
                let child = if current_path.is_empty() {
                    idx.to_string()
                } else {
                    format!("{current_path}/{idx}")
                };
                validate_pkg_localized_walk(v, &child, category, file_path, out);
            }
        }
        _ => {}
    }
}

fn collect_pkg_flow_schema_gap_issues(
    json_item: &Value,
    category: &str,
    file_path: &str,
) -> Vec<Value> {
    if category != "flows" {
        return Vec::new();
    }
    let fds = json_item.get("flowDataSet").and_then(Value::as_object);
    let ds_type = fds
        .and_then(|f| f.get("modellingAndValidation"))
        .and_then(|m| m.get("LCIMethod"))
        .and_then(|l| l.get("typeOfDataSet"))
        .and_then(Value::as_str);
    let ci = fds
        .and_then(|f| f.get("flowInformation"))
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(|d| d.get("classificationInformation"));

    let (items_opt, base, req_id) = match ds_type {
        Some("Product flow") => (
            ci.and_then(|c| c.get("common:classification"))
                .and_then(|c| c.get("common:class"))
                .and_then(Value::as_array),
            "flowDataSet/flowInformation/dataSetInformation/classificationInformation/common:classification/common:class",
            "@classId",
        ),
        Some("Elementary flow") => (
            ci.and_then(|c| c.get("common:elementaryFlowCategorization"))
                .and_then(|c| c.get("common:category"))
                .and_then(Value::as_array),
            "flowDataSet/flowInformation/dataSetInformation/classificationInformation/common:elementaryFlowCategorization/common:category",
            "@catId",
        ),
        _ => return Vec::new(),
    };
    let Some(items) = items_opt else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let Some(rec) = item.as_object() else {
            continue;
        };
        for field in ["@level", req_id, "#text"] {
            if !rec.contains_key(field) {
                let loc = format!("{base}/{idx}");
                out.push(pkg_issue(
                    category,
                    file_path,
                    &loc,
                    format!("Schema Error at {loc}: '{field}' is a required property"),
                    "schema_error",
                    json!({}),
                ));
            }
        }
    }
    out
}

pub fn run_validation_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    emit_json_stdout: bool,
) -> CliResult {
    run_validation_command_with(args, cwd, env, runner, emit_json_stdout, &|p| {
        inspect_path_os(p, "VALIDATION_IO_FAILED", 1)
    })
}

fn run_validation_command_with(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    emit_json_stdout: bool,
    inspect_path: &dyn Fn(&Path) -> Result<PathKind, AppError>,
) -> CliResult {
    let sub = args.first().map(String::as_str);
    if sub.is_none() || matches!(sub, Some("--help" | "-h")) {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_validation_help()),
            stderr: String::new(),
        };
    }
    if sub != Some("run") {
        return crate::cli_failure(
            "UNKNOWN_COMMAND",
            "Unknown package tool action.".to_string(),
            2,
            emit_json_stdout,
            None,
        );
    }
    let parsed = match parse_strict_options(
        &args[1..],
        &["help", "json", "input-dir", "engine", "report-file"],
        &["help", "json"],
        &[],
        "Invalid validation run arguments.",
    ) {
        Ok(p) => p,
        Err(err) => {
            return crate::cli_failure("INVALID_ARGS", err.message, 2, emit_json_stdout, None);
        }
    };
    if parsed.flags.contains("help") {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_validation_help()),
            stderr: String::new(),
        };
    }

    let result = (|| -> Result<Value, AppError> {
        let input_dir_raw = parsed
            .singles
            .get("input-dir")
            .map(String::as_str)
            .unwrap_or("");
        if input_dir_raw.is_empty() {
            return Err(AppError::cli(
                "VALIDATION_INPUT_DIR_REQUIRED",
                "Missing required --input-dir value.",
                2,
            ));
        }
        let resolved_dir = resolve_path(cwd, input_dir_raw);
        match inspect_path(&resolved_dir)? {
            PathKind::Missing => {
                return Err(AppError::cli(
                    "VALIDATION_INPUT_DIR_NOT_FOUND",
                    format!(
                        "Validation input directory not found: {}",
                        resolved_dir.display()
                    ),
                    2,
                ));
            }
            PathKind::Symlink | PathKind::File => {
                return Err(AppError::cli(
                    "VALIDATION_INPUT_NOT_DIRECTORY",
                    format!(
                        "Validation input path is not a directory: {}",
                        resolved_dir.display()
                    ),
                    2,
                ));
            }
            PathKind::Dir => {}
        }
        let mode = match parsed.singles.get("engine").map(String::as_str) {
            None => "auto",
            Some("auto") => "auto",
            Some("sdk") => "sdk",
            Some(_) => {
                return Err(AppError::cli(
                    "VALIDATION_INVALID_ENGINE",
                    "Expected --engine to be one of auto or sdk.",
                    2,
                ));
            }
        };

        let started = Instant::now();
        struct CatFile {
            category_idx: usize,
            category: &'static str,
            file_path: String,
            parsed: Option<Value>,
            parse_err: Option<String>,
            schema_batch_idx: Option<usize>,
        }
        let mut active_categories: Vec<&'static str> = Vec::new();
        let mut cat_files: Vec<CatFile> = Vec::new();
        let mut schema_batch: Vec<Value> = Vec::new();

        for &cat in SUPPORTED_PACKAGE_CATEGORIES {
            let cat_dir = resolved_dir.join(cat);
            match inspect_path(&cat_dir)? {
                PathKind::Missing => continue,
                PathKind::Symlink => {
                    return Err(AppError::cli(
                        "VALIDATION_IO_FAILED",
                        format!(
                            "Symlink category directory is not allowed: {}",
                            cat_dir.display()
                        ),
                        1,
                    ));
                }
                PathKind::Dir | PathKind::File => {}
            }
            let cat_idx = active_categories.len();
            active_categories.push(cat);
            let dir_entries = read_dir_entries_os(&cat_dir, "VALIDATION_IO_FAILED", 1)?;
            let names: Vec<String> = dir_entries
                .into_iter()
                .filter(|e| !e.is_symlink && e.name.ends_with(".json"))
                .map(|e| e.name)
                .collect();
            for name in names {
                let full_path = cat_dir.join(&name);
                let fp_str = full_path.to_string_lossy().into_owned();
                let raw = fs::read_to_string(&full_path).map_err(|_| {
                    AppError::cli(
                        "VALIDATION_IO_FAILED",
                        format!("Could not read file: {fp_str}"),
                        1,
                    )
                })?;
                match serde_json::from_str::<Value>(&raw) {
                    Ok(doc) => {
                        let b_idx = schema_batch.len();
                        schema_batch.push(json!({
                            "category": cat,
                            "document": doc,
                        }));
                        cat_files.push(CatFile {
                            category_idx: cat_idx,
                            category: cat,
                            file_path: fp_str,
                            parsed: Some(doc),
                            parse_err: None,
                            schema_batch_idx: Some(b_idx),
                        });
                    }
                    Err(err) => {
                        cat_files.push(CatFile {
                            category_idx: cat_idx,
                            category: cat,
                            file_path: fp_str,
                            parsed: None,
                            parse_err: Some(format!("Invalid JSON: SyntaxError: {err}")),
                            schema_batch_idx: None,
                        });
                    }
                }
            }
        }

        let schema_results = if schema_batch.is_empty() {
            Vec::new()
        } else {
            run_document_analysis(
                &json!({
                    "operation": "validate_schema",
                    "items": schema_batch,
                }),
                cwd,
                env,
                runner,
                None,
            )?["results"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };

        let mut per_cat_issues: Vec<Vec<Value>> = vec![Vec::new(); active_categories.len()];
        for cf in &cat_files {
            if let Some(ref err_msg) = cf.parse_err {
                per_cat_issues[cf.category_idx].push(pkg_issue(
                    cf.category,
                    &cf.file_path,
                    "<root>",
                    err_msg.clone(),
                    "invalid_json",
                    json!({}),
                ));
                continue;
            }
            let doc = cf.parsed.as_ref().unwrap();
            let mut item_issues = Vec::new();
            if let Some(b_idx) = cf.schema_batch_idx
                && let Some(sres) = schema_results.get(b_idx)
                && sres["ok"].as_bool() != Some(true)
            {
                let raw_issues = sres["issues"].as_array().map_or(&[][..], Vec::as_slice);
                if raw_issues.is_empty() {
                    item_issues.push(pkg_issue(
                        cf.category,
                        &cf.file_path,
                        "<root>",
                        "Validation error: Schema validation failed".to_string(),
                        "validation_error",
                        json!({}),
                    ));
                } else {
                    for raw in raw_issues {
                        let loc = to_slash_location(raw.get("path"));
                        let msg = raw
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Validation failed");
                        let code = if is_duplicate_language_raw_issue(raw) {
                            "duplicate_language_entry"
                        } else {
                            "schema_error"
                        };
                        let validator = raw.get("code").and_then(Value::as_str).unwrap_or("custom");
                        item_issues.push(pkg_issue(
                            cf.category,
                            &cf.file_path,
                            &loc,
                            format!("Schema Error at {loc}: {msg}"),
                            code,
                            json!({ "validator": validator }),
                        ));
                    }
                }
            }
            if cf.category == "flows"
                && let Some(obj) = doc.as_object()
            {
                for issue in collect_flow_reference_property_issues(obj) {
                    item_issues.push(pkg_issue(
                        cf.category,
                        &cf.file_path,
                        &issue.path.replace('.', "/"),
                        issue.message,
                        issue.code,
                        json!({}),
                    ));
                }
            }
            if cf.category == "unitgroups"
                && let Some(obj) = doc.as_object()
            {
                for issue in collect_unitgroup_content_issues(obj) {
                    item_issues.push(pkg_issue(
                        cf.category,
                        &cf.file_path,
                        &issue.path.replace('.', "/"),
                        issue.message,
                        issue.code,
                        json!({}),
                    ));
                }
            }
            item_issues.extend(collect_pkg_flow_schema_gap_issues(
                doc,
                cf.category,
                &cf.file_path,
            ));
            validate_pkg_localized_walk(doc, "", cf.category, &cf.file_path, &mut item_issues);
            item_issues.extend(validate_pkg_classification_issues(
                doc,
                cf.category,
                &cf.file_path,
            ));

            // Deduplicate per file.
            let mut seen = BTreeSet::new();
            for issue in item_issues {
                let key = format!(
                    "{}|{}|{}|{}",
                    issue["issue_code"].as_str().unwrap_or(""),
                    issue["file_path"].as_str().unwrap_or(""),
                    issue["location"].as_str().unwrap_or(""),
                    issue["message"].as_str().unwrap_or(""),
                );
                if seen.insert(key) {
                    per_cat_issues[cf.category_idx].push(issue);
                }
            }
        }

        let mut category_reports = Vec::with_capacity(active_categories.len());
        let mut all_issues = Vec::new();
        for (cat, issues) in active_categories.into_iter().zip(per_cat_issues) {
            all_issues.extend(issues.iter().cloned());
            let summary = summarize_pkg_issues(&issues);
            category_reports.push(json!({
                "category": cat,
                "ok": issues.is_empty(),
                "summary": summary,
                "issues": issues,
            }));
        }
        let pkg_summary_base = summarize_pkg_issues(&all_issues);
        let pkg_ok = all_issues.is_empty();
        let pkg_report = json!({
            "input_dir": resolved_dir.to_string_lossy(),
            "ok": pkg_ok,
            "summary": {
                "category_count": category_reports.len(),
                "issue_count": pkg_summary_base["issue_count"],
                "error_count": pkg_summary_base["error_count"],
                "warning_count": pkg_summary_base["warning_count"],
                "info_count": pkg_summary_base["info_count"],
            },
            "categories": category_reports,
            "issues": all_issues,
        });
        let exec_report = json!({
            "engine": "sdk",
            "ok": pkg_ok,
            "duration_ms": started.elapsed().as_millis() as u64,
            "location": "@tiangong-lca/tidas-sdk",
            "report": pkg_report,
        });

        let report_file = parsed
            .singles
            .get("report-file")
            .map(|p| resolve_path(cwd, p));
        let final_report = json!({
            "input_dir": resolved_dir.to_string_lossy(),
            "mode": mode,
            "ok": pkg_ok,
            "summary": {
                "engine_count": 1,
                "ok_count": usize::from(pkg_ok),
                "failed_count": usize::from(!pkg_ok),
            },
            "files": {
                "report": report_file.as_ref().map(|p| p.to_string_lossy().into_owned()),
            },
            "reports": [exec_report],
            "comparison": Value::Null,
        });

        if let Some(rf) = &report_file {
            write_json_artifact(rf, &final_report, false).map_err(|_| {
                AppError::cli(
                    "VALIDATION_REPORT_WRITE_FAILED",
                    format!("Could not write validation report file: {}", rf.display()),
                    1,
                )
            })?;
        }
        Ok(final_report)
    })();

    match result {
        Ok(report) => CliResult {
            exit_code: if report["ok"].as_bool() == Some(true) {
                0
            } else {
                1
            },
            stdout: stringify_json(&report, parsed.flags.contains("json")),
            stderr: String::new(),
        },
        Err(err) => crate::cli_failure(
            &err.code,
            err.message,
            err.exit_code.unwrap_or(1),
            emit_json_stdout,
            None,
        ),
    }
}

pub fn analyze_process_semantics_for_result(
    payload: &Map<String, Value>,
    flow_docs: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<Value, AppError> {
    let ref_schema_ok = prevalidate_reference_documents(flow_docs, cwd, env, runner)?;
    let (valid_flow_ev, flow_ctx_issues) = prepare_flow_evidence(flow_docs, &ref_schema_ok);
    let raw_sem = run_document_analysis(
        &json!({
            "operation": "process_semantics",
            "document": Value::Object(payload.clone()),
            "flowDocuments": valid_flow_ev,
        }),
        cwd,
        env,
        runner,
        None,
    )?["result"]
        .clone();
    let sem_ctx = ParsedSemanticContext {
        invalid_bindings: Vec::new(),
        candidate_sha256: None,
        allocation_transformation: None,
        flow_documents: flow_docs.to_vec(),
    };
    let (_, _, sem_json) = finalize_allocation_semantics(
        payload,
        &sem_ctx,
        &raw_sem,
        &valid_flow_ev,
        &flow_ctx_issues,
    );
    Ok(sem_json)
}

pub fn populate_generated_process_flow_names_for_result(
    payload: &mut Value,
    flow_docs: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<(), AppError> {
    let raw = run_document_analysis(
        &json!({
            "operation": "process_flow_references",
            "document": payload.clone(),
            "flowDocuments": flow_docs,
        }),
        cwd,
        env,
        runner,
        None,
    )?["result"]
        .clone();
    if let Some(cov) = raw.get("coverage").and_then(Value::as_array) {
        for entry in cov {
            let Some(expected) = entry.get("expectedDescription").filter(|v| !v.is_null()) else {
                continue;
            };
            let Some(segments) = entry.get("path").and_then(Value::as_array) else {
                continue;
            };
            let mut cursor: Option<&mut Value> = Some(payload);
            for seg in segments {
                cursor = match (cursor, seg) {
                    (Some(Value::Object(obj)), Value::String(k)) => obj.get_mut(k),
                    (Some(Value::Array(arr)), Value::Number(n)) => {
                        n.as_u64().and_then(|idx| arr.get_mut(idx as usize))
                    }
                    _ => None,
                };
            }
            if let Some(Value::Object(ref_obj)) = cursor {
                ref_obj.insert("common:shortDescription".to_string(), expected.clone());
            }
        }
    }
    Ok(())
}

pub fn validate_process_payload_for_result(
    payload: &Map<String, Value>,
    semantic_context_raw: Option<&Value>,
    flow_name_docs: &[Value],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<Value, AppError> {
    let mut wrapper = Map::new();
    if let Some(sc) = semantic_context_raw {
        wrapper.insert("semantic_context".to_string(), sc.clone());
    }
    let sem_ctx = semantic_context_from_input(&wrapper);
    let sc_obj = semantic_context_raw.and_then(Value::as_object);
    let allow_unknown_annual = sc_obj
        .and_then(|o| o.get("allow_unknown_annual"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ref_docs: Vec<Value> = sc_obj
        .and_then(|o| o.get("reference_documents"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default();
    let all_docs = distinct_reference_documents(
        &[ref_docs.as_slice(), sem_ctx.flow_documents.as_slice()].concat(),
    );
    let ref_schema_ok = prevalidate_reference_documents(&all_docs, cwd, env, runner)?;
    let (valid_flow_ev, flow_ctx_issues) =
        prepare_flow_evidence(&sem_ctx.flow_documents, &ref_schema_ok);
    let canonical_val = Value::Object(payload.clone());
    let bundle_req = json!({
        "operation": "validate_document_bundle",
        "items": [{
            "category": "processes",
            "document": canonical_val,
            "runProcessSemantics": true,
            "runProcessFlowReferences": false,
        }],
        "flowDocuments": if flow_ctx_issues.is_empty() { sem_ctx.flow_documents.clone() } else { valid_flow_ev.clone() },
        "referenceDocuments": ref_docs,
    });
    let bundle_analysis = run_document_analysis(&bundle_req, cwd, env, runner, None)?;
    let entry = &bundle_analysis["results"][0];
    let schema_ok = entry["schema"]["ok"].as_bool().unwrap_or(false);
    let raw_schema_issues = entry["schema"]["issues"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let (sem_status, sem_issues, sem_json) = finalize_allocation_semantics(
        payload,
        &sem_ctx,
        &entry["processSemantics"],
        &valid_flow_ev,
        &flow_ctx_issues,
    );
    let raw_flow_refs = run_document_analysis(
        &json!({
            "operation": "process_flow_references",
            "document": canonical_val,
            "flowDocuments": flow_name_docs,
        }),
        cwd,
        env,
        runner,
        None,
    )?["result"]
        .clone();
    let (fn_status, _fn_issues, fn_json) =
        finalize_flow_reference_names(payload, &raw_flow_refs, flow_name_docs);
    let annual =
        analyze_process_annual_volume(payload, &ref_docs, &ref_schema_ok, allow_unknown_annual);
    let mut required_issues: Vec<ValidationIssueItem> =
        collect_process_required_field_issues(payload, allow_unknown_annual)
            .into_iter()
            .filter(|issue| {
                !(issue.code == "annual_supply_or_production_volume_not_annualized"
                    && annual.status == "passed")
                    && !annual
                        .issues
                        .iter()
                        .any(|a| a.code == issue.code && a.path == issue.path)
            })
            .collect();
    required_issues.extend(annual.issues.iter().cloned());
    let placeholder_issues = collect_process_placeholder_issues(payload);
    let layers = build_dataset_validation_layers(
        payload,
        schema_ok,
        raw_schema_issues,
        &required_issues,
        &placeholder_issues,
    );
    let ok = sem_status == "passed"
        && fn_status != "failed"
        && schema_ok
        && required_issues.is_empty()
        && placeholder_issues.is_empty();
    let mut out = Map::new();
    out.insert("ok".to_string(), json!(ok));
    out.insert("validator".to_string(), json!(PROCESS_SCHEMA_VALIDATOR));
    if ok {
        out.insert("issue_count".to_string(), json!(0));
        out.insert("issues".to_string(), json!([]));
    } else {
        let mut issues: Vec<Value> = sem_issues
            .iter()
            .map(ValidationIssueItem::to_json)
            .collect();
        if fn_status == "failed" {
            issues.extend(fn_json["issues"].as_array().unwrap().iter().cloned());
        }
        issues.extend(
            layers
                .schema_issues
                .iter()
                .map(ValidationIssueItem::to_json),
        );
        issues.extend(required_issues.iter().map(ValidationIssueItem::to_json));
        issues.extend(placeholder_issues.iter().map(ValidationIssueItem::to_json));
        out.insert("issue_count".to_string(), json!(issues.len()));
        out.insert("issues".to_string(), Value::Array(issues));
    }
    out.insert("payload_sha256".to_string(), json!(layers.payload_sha256));
    out.insert("validation_layers".to_string(), layers.json);
    if annual.status == "accepted_unknown" {
        out.insert("rule_verification".to_string(), json!(false));
        out.insert(
            "annual_volume_policy".to_string(),
            json!(PROCESS_UNKNOWN_ANNUAL_POLICY),
        );
    }
    out.insert("allocation_semantics".to_string(), sem_json);
    out.insert("flow_reference_names".to_string(), fn_json);
    out.insert("annual_volume".to_string(), annual.json);
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidas_exec::{
        DOCUMENT_ANALYSIS_PROTOCOL, INVOCATION_CONTEXT_SCHEMA, OPERATION_REPORT_SCHEMA,
        TidasProcessOutput,
    };
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-val-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn wrap_analysis(analysis: Value) -> TidasProcessOutput {
        TidasProcessOutput {
            status: Some(0),
            signal: None,
            stdout: json!({
                "schema_version": OPERATION_REPORT_SCHEMA,
                "command": "validate",
                "status": "succeeded",
                "exit_class": "success",
                "completeness": "complete",
                "invocation": {
                    "schema_version": INVOCATION_CONTEXT_SCHEMA,
                    "input_policy": "explicit-path-or-dash",
                    "report_destination": "stdout",
                    "diagnostic_destination": "stderr"
                },
                "summary": { "analysis": analysis },
                "diagnostics": [],
                "artifacts": [],
                "next_actions": []
            })
            .to_string(),
            stderr: String::new(),
        }
    }

    struct QueueRunner {
        queue: RefCell<Vec<Result<TidasProcessOutput, AppError>>>,
    }

    impl QueueRunner {
        fn new(items: Vec<Value>) -> Self {
            Self {
                queue: RefCell::new(items.into_iter().map(|v| Ok(wrap_analysis(v))).collect()),
            }
        }
    }

    impl TidasRunner for QueueRunner {
        fn run(
            &self,
            _exe: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            Err(AppError::cli("UNUSED", "unused", 1))
        }
        fn run_with_stdin(
            &self,
            _exe: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            _stdin: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            self.queue.borrow_mut().remove(0)
        }
    }

    fn real_repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn sample_unitgroup(id: &str, unit_name: &str, mean: &str) -> Value {
        json!({
            "unitGroupDataSet": {
                "unitGroupInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": { "referenceToReferenceUnit": "0" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "units": {
                    "unit": [{ "@dataSetInternalID": "0", "name": unit_name, "meanValue": mean }]
                }
            }
        })
    }

    fn sample_flowproperty(id: &str, ug_id: &str) -> Value {
        json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": {
                        "referenceToReferenceUnitGroup": {
                            "@type": "unit group data set",
                            "@refObjectId": ug_id,
                            "@version": "01.00.000"
                        }
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        })
    }

    fn sample_flow(id: &str, ftype: &str, fp_id: &str) -> Value {
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": ftype } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "flowProperties": {
                    "flowProperty": [{
                        "@dataSetInternalID": "0",
                        "meanValue": "1",
                        "referenceToFlowPropertyDataSet": {
                            "@type": "flow property data set",
                            "@refObjectId": fp_id,
                            "@version": "01.00.000"
                        }
                    }]
                }
            }
        })
    }

    fn sample_process(
        id: &str,
        ver: &str,
        flow_id: &str,
        annual_val: Value,
        basis_val: Option<Value>,
        ds_type: &str,
    ) -> Value {
        let mut ds = Map::new();
        ds.insert("annualSupplyOrProductionVolume".to_string(), annual_val);
        if let Some(b) = basis_val {
            ds.insert("dataTreatmentAndExtrapolationsPrinciples".to_string(), b);
        }
        json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": {
                        "@type": "Reference flow(s)",
                        "referenceToReferenceFlow": "0"
                    }
                },
                "modellingAndValidation": {
                    "LCIMethodAndAllocation": { "typeOfDataSet": ds_type },
                    "dataSourcesTreatmentAndRepresentativeness": Value::Object(ds),
                    "validation": { "review": [{ "@type": "Independent external review" }] },
                    "complianceDeclarations": {
                        "compliance": [{
                            "common:referenceToComplianceSystem": { "@refObjectId": "c1" },
                            "common:approvalOfOverallCompliance": "Fully compliant",
                            "common:nomenclatureCompliance": "Fully compliant",
                            "common:methodologicalCompliance": "Fully compliant",
                            "common:reviewCompliance": "Fully compliant",
                            "common:documentationCompliance": "Fully compliant",
                            "common:qualityCompliance": "Fully compliant"
                        }]
                    }
                },
                "administrativeInformation": {
                    "common:commissionerAndGoal": {
                        "common:referenceToCommissioner": {
                            "@type": "contact data set",
                            "@refObjectId": "11111111-1111-4111-8111-111111111111"
                        }
                    },
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                },
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "exchangeDirection": "Output",
                        "meanAmount": "1",
                        "resultingAmount": "1",
                        "referenceToFlowDataSet": {
                            "@type": "flow data set",
                            "@refObjectId": flow_id,
                            "@version": "01.00.000",
                            "common:shortDescription": [
                                { "@xml:lang": "en", "#text": "Steel" },
                                { "@xml:lang": "zh", "#text": "钢材" }
                            ]
                        }
                    }]
                }
            }
        })
    }

    #[test]
    fn validation_helpers_rulesets_contract_content_and_annual_volume() {
        let dir = temp_dir("helpers");
        let env = BTreeMap::new();
        assert!(QueueRunner::new(vec![]).run("t", &[], &dir, &env).is_err());

        // Kind / file / path helpers across all 8 types.
        for dt in [
            "contact",
            "flow",
            "flowproperty",
            "lciamethod",
            "model",
            "lifecyclemodel",
            "process",
            "source",
            "unitgroup",
        ] {
            let k = canonical_kind(dt);
            let _ = tidas_category(k);
            let _ = schema_export_prefix(dt);
            let _ = schema_file_for_kind(k);
            let _ = methodology_file_for_kind(k);
            let _ = kind_wrapper_and_info(k);
        }
        assert_eq!(normalize_issue_path(None), "<root>");
        assert_eq!(normalize_issue_path(Some(&json!([]))), "<root>");
        assert_eq!(
            normalize_issue_path(Some(&json!(["a", 1, true]))),
            "a.1.true"
        );
        assert_eq!(to_slash_location(None), "<root>");
        assert_eq!(to_slash_location(Some(&json!([]))), "<root>");
        assert_eq!(to_slash_location(Some(&json!(["a", 1, true]))), "a/1/true");
        assert_eq!(format_path_segments(&[]), "<root>");
        assert_eq!(value_as_js_string(None), "undefined");
        assert_eq!(value_as_js_string(Some(&Value::Null)), "null");
        assert_eq!(value_as_js_string(Some(&json!(true))), "true");
        assert_eq!(value_as_js_string(Some(&json!(42))), "42");
        assert_eq!(value_as_js_string(Some(&json!({}))), "{}");

        for key in [
            "json_ordered",
            "contact",
            "flow",
            "flowproperty",
            "process",
            "lifecyclemodel",
            "source",
            "unitgroup",
        ] {
            let mut m = Map::new();
            m.insert(key.to_string(), json!({}));
            let _ = unwrap_dataset_payload(&m);
            let _ = detect_dataset_kind(&m);
        }
        for (wrapper, expected) in [
            ("contactDataSet", Some("contact")),
            ("flowDataSet", Some("flow")),
            ("flowPropertyDataSet", Some("flowproperty")),
            ("processDataSet", Some("process")),
            ("lifeCycleModelDataSet", Some("lifecyclemodel")),
            ("sourceDataSet", Some("source")),
            ("unitGroupDataSet", Some("unitgroup")),
        ] {
            let mut m = Map::new();
            m.insert(wrapper.to_string(), json!({}));
            assert_eq!(detect_dataset_kind(&m), expected);
        }
        assert_eq!(detect_dataset_kind(&Map::new()), None);
        assert_eq!(
            dataset_identity(&Map::new(), &Map::new(), None),
            (None, None)
        );
        assert!(parse_csv_selection("schema,schema", &["schema"], "--x").is_err());

        // Public rulesets: missing root, missing files, bad JSON, stale digest, bad index, valid.
        assert!(load_verified_public_rules(None).is_err());
        assert!(load_verified_public_rules(Some(&dir)).is_err());
        let assets = dir.join("assets/tidas-public-rules");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("public-rules.v1.json"), "{}").unwrap();
        assert!(load_verified_public_rules(Some(&dir)).is_err());
        fs::write(assets.join("public-rules.v1.schema.json"), "{}").unwrap();
        assert!(load_verified_public_rules(Some(&dir)).is_err());
        fs::write(assets.join("public-rules.source.v1.json"), "{").unwrap();
        assert!(load_verified_public_rules(Some(&dir)).is_err());
        fs::write(assets.join("public-rules.source.v1.json"), "{}").unwrap();
        assert!(load_verified_public_rules(Some(&dir)).is_err());
        let repo = real_repo_root();
        assert!(
            get_cli_contract_ruleset("process", Some(&repo))
                .unwrap()
                .is_some()
        );
        assert!(
            get_cli_contract_ruleset("flow", Some(&repo))
                .unwrap()
                .is_some()
        );
        assert!(
            get_cli_contract_ruleset("contact", Some(&repo))
                .unwrap()
                .is_none()
        );

        // Contract action: ruleset-only, full, unavailable methodology, with --output, runner err.
        let mut local = CommandResult::new("dataset process contract");
        let parsed = parse_strict_options(
            &s(&["--include", "ruleset"]),
            &["include", "output"],
            &[],
            &[],
            "err",
        )
        .unwrap();
        let art = apply_dataset_contract_action(
            "process",
            &parsed,
            &dir,
            &env,
            Some(&repo),
            &QueueRunner::new(vec![]),
            &mut local,
        )
        .unwrap();
        assert!(art["components"]["ruleset"].is_object());
        assert!(art["components"]["schema"].is_null());

        let parsed_full = parse_strict_options(
            &s(&["--output", "out.json"]),
            &["include", "output"],
            &[],
            &[],
            "err",
        )
        .unwrap();
        let mut local2 = CommandResult::new("dataset process contract");
        let runner_c = QueueRunner::new(vec![json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "contract_pack",
            "result": {
                "category": "processes",
                "schemaText": "{}",
                "methodologyText": "rules: []"
            }
        })]);
        let art2 = apply_dataset_contract_action(
            "process",
            &parsed_full,
            &dir,
            &env,
            Some(&repo),
            &runner_c,
            &mut local2,
        )
        .unwrap();
        assert_eq!(art2["unavailable"], json!([]));
        let mut local3 = CommandResult::new("dataset contact contract");
        let runner_c2 = QueueRunner::new(vec![json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "contract_pack",
            "result": { "category": "contacts", "schemaText": null, "methodologyText": null }
        })]);
        let art3 = apply_dataset_contract_action(
            "contact",
            &parsed_full,
            &dir,
            &env,
            Some(&repo),
            &runner_c2,
            &mut local3,
        )
        .unwrap();
        assert_eq!(
            art3["unavailable"],
            json!(["schema", "methodology", "ruleset"])
        );

        // Content issues & placeholder issues.
        let bad_content = json!({
            "flowDataSet": {
                "arr": [
                    { "common:referenceYear": "9999" },
                    { "common:referenceYear": 9999 },
                    "tidas_import_placeholder",
                    "tidas_import_trace_v1",
                    "not declared in source package",
                    "source package metadata not declared",
                    "<null>",
                    "file at /users/alice/a.json",
                    "path C:\\temp\\x",
                    true
                ]
            }
        });
        assert!(
            collect_dataset_content_issues(bad_content.as_object().unwrap(), "flow").len() >= 10
        );
        let bad_ug = json!({ "unitGroupDataSet": {} });
        assert!(
            !collect_dataset_content_issues(bad_ug.as_object().unwrap(), "unitgroup").is_empty()
        );

        let bad_proc_ph = json!({
            "processDataSet": {
                "common:referenceYear": 9999,
                "a": "9999",
                "b": ["placeholder.example", "pending confirmation", "00000000-0000-0000-0000-0000000000ab", true]
            }
        });
        assert!(collect_process_placeholder_issues(bad_proc_ph.as_object().unwrap()).len() >= 4);

        // Unit & decimal helpers.
        for u in [
            "tonne",
            "tonnes",
            "metric tonne",
            "metric tonnes",
            "吨",
            "公吨",
            "kilogram",
            "kilograms",
            "千克",
            "公斤",
            "立方米",
            "m³",
            "千瓦时",
            "兆瓦时",
            "吉瓦时",
            "太瓦时",
            "百万车辆公里",
            "MJ",
        ] {
            let id = unit_identity(u);
            assert!(is_annotation_unit(id));
        }
        assert!(matches!(
            parse_annual_unit("bad((paren"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("kg"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("missing-data-sentinel/year"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("123/year"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("kg/year (not a unit)"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("kg/year (xyz)"),
            AnnualUnitReading::Unsupported
        ));
        assert!(matches!(
            parse_annual_unit("kg/year (t)"),
            AnnualUnitReading::Conflict
        ));
        assert!(matches!(
            parse_annual_unit("kg/year (千克)"),
            AnnualUnitReading::Explicit(_)
        ));
        assert!(matches!(
            parse_annual_unit("t/年（吨）"),
            AnnualUnitReading::Explicit(_)
        ));
        assert_eq!(decimal_identity("abc"), None);
        assert_eq!(decimal_identity("0"), None);
        assert_eq!(decimal_identity("1e999"), None);
        assert_eq!(decimal_identity("+1.500e2"), Some("15e1".to_string()));
        assert_eq!(decimal_identity("100"), Some("1e2".to_string()));
        assert!(is_unknown_annual_supply_value(None));
        assert!(is_unknown_annual_supply_value(Some(
            &json!([{"@xml:lang":"en","#text":"not specified"}])
        )));
        assert!(is_unknown_annual_supply_value(Some(&json!(
            "9999 missing-data-sentinel/year"
        ))));
        assert!(!is_unknown_annual_supply_value(Some(&json!({}))));
        assert!(!is_unknown_annual_supply_value(Some(&json!(42))));

        // Required fields: every branch.
        assert_eq!(
            collect_process_required_field_issues(
                json!({"processDataSet":{}}).as_object().unwrap(),
                false
            )[0]
            .code,
            "process_data_sources_treatment_missing"
        );
        let p_miss_all = json!({
            "processDataSet": {
                "modellingAndValidation": {
                    "dataSourcesTreatmentAndRepresentativeness": {
                        "annualSupplyOrProductionVolume": [
                            { "@xml:lang": "en", "#text": "10 kg/year" },
                            { "@xml:lang": "en", "#text": "10 kg/year" }
                        ]
                    },
                    "complianceDeclarations": { "compliance": [1] }
                },
                "administrativeInformation": {
                    "common:commissionerAndGoal": { "common:referenceToCommissioner": [] }
                }
            }
        });
        let rf_issues =
            collect_process_required_field_issues(p_miss_all.as_object().unwrap(), false);
        assert!(
            rf_issues
                .iter()
                .any(|i| i.code == "process_commissioner_empty")
        );
        let p_bad_comm = json!({
            "processDataSet": {
                "modellingAndValidation": {
                    "dataSourcesTreatmentAndRepresentativeness": {
                        "annualSupplyOrProductionVolume": [{ "@xml:lang": "en", "#text": "source volume unavailable" }]
                    }
                },
                "administrativeInformation": {
                    "common:commissionerAndGoal": {
                        "common:referenceToCommissioner": [1, {"@refObjectId":""}, {"@refObjectId":"x","@type":"flow data set"}]
                    }
                }
            }
        });
        let rf_issues2 =
            collect_process_required_field_issues(p_bad_comm.as_object().unwrap(), false);
        assert!(
            rf_issues2
                .iter()
                .any(|i| i.code == "process_commissioner_invalid")
        );
        let p_no_comm_type = json!({
            "processDataSet": {
                "modellingAndValidation": {
                    "dataSourcesTreatmentAndRepresentativeness": {
                        "annualSupplyOrProductionVolume": [{ "@xml:lang": "en", "#text": "10 kg" }]
                    }
                },
                "administrativeInformation": {
                    "common:commissionerAndGoal": {
                        "common:referenceToCommissioner": { "@refObjectId": "c1" }
                    }
                }
            }
        });
        let rf_issues3 =
            collect_process_required_field_issues(p_no_comm_type.as_object().unwrap(), false);
        assert!(
            rf_issues3
                .iter()
                .any(|i| i.code == "annual_supply_or_production_volume_not_annualized")
        );
        let p_invalid_ann = json!({
            "processDataSet": {
                "modellingAndValidation": {
                    "dataSourcesTreatmentAndRepresentativeness": {
                        "annualSupplyOrProductionVolume": [{ "@xml:lang": "en", "#text": "abc" }]
                    }
                }
            }
        });
        assert!(
            collect_process_required_field_issues(p_invalid_ann.as_object().unwrap(), false)
                .iter()
                .any(|i| i.code == "annual_supply_or_production_volume_invalid")
        );

        // Annual volume & reference unit resolution: every branch.
        let f_id = "11111111-1111-4111-8111-111111111111";
        let fp_id = "22222222-2222-4222-8222-222222222222";
        let ug_id = "33333333-3333-4333-8333-333333333333";
        let p_id = "44444444-4444-4444-8444-444444444444";
        let ug = sample_unitgroup(ug_id, "kg", "1");
        let fp = sample_flowproperty(fp_id, ug_id);
        let fl = sample_flow(f_id, "Product flow", fp_id);
        let mut ref_ok = BTreeMap::new();
        ref_ok.insert(format!("flow:{}", sha256_json(&fl)), true);
        ref_ok.insert(format!("flowproperty:{}", sha256_json(&fp)), true);
        ref_ok.insert(format!("unitgroup:{}", sha256_json(&ug)), true);
        let docs = vec![fl.clone(), fp.clone(), ug.clone()];

        // 1. accepted_unknown
        let p_unk = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_unk.as_object().unwrap(), &docs, &ref_ok, true).status,
            "accepted_unknown"
        );
        assert_eq!(
            analyze_process_annual_volume(p_unk.as_object().unwrap(), &docs, &ref_ok, false).status,
            "not_applicable"
        );
        // 2. missing marker
        let p_m = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"9999 missing-data-sentinel/year"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_m.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        // 3. non-quantity with and without annual period
        let p_nq1 = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"approx per year"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_nq1.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        let p_nq2 = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"some text"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_nq2.as_object().unwrap(), &docs, &ref_ok, false).status,
            "not_applicable"
        );
        // 4. quantity conflict
        let p_qc = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year"},{"@xml:lang":"zh","#text":"2 kg/年"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_qc.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        // 5. unit unsupported, parenthetical conflict, cross-lang conflict, explicit_annual
        let p_uu = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 bad unit/year"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_uu.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        let p_uc1 = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year (t)"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_uc1.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        let p_uc2 = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year"},{"@xml:lang":"zh","#text":"1 t/年"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_uc2.as_object().unwrap(), &docs, &ref_ok, false).status,
            "failed"
        );
        let p_exp = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year"},{"@xml:lang":"zh","#text":"1 千克/年"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_exp.as_object().unwrap(), &docs, &ref_ok, false).status,
            "passed"
        );

        // 6. platform projection branches
        let basis_ok = json!([
            { "@xml:lang": "en", "#text": "For this dataset only, annual quantity is 1 kg/year, assuming one reference batch per year (1 kg per batch); actual annual production is unknown." },
            { "@xml:lang": "zh", "#text": "仅适用于本数据集：年度量为1 kg/年，假设每年一个参考批次（每批1 kg）；实际年产量未知。" }
        ]);
        let ann_proj = json!([
            { "@xml:lang": "en", "#text": "1 kg Steel" },
            { "@xml:lang": "zh", "#text": "1 钢材" }
        ]);
        // Non-unit-process
        let p_nonunit = sample_process(
            p_id,
            "01.00.000",
            f_id,
            ann_proj.clone(),
            Some(basis_ok.clone()),
            "LCI result",
        );
        assert_eq!(
            analyze_process_annual_volume(p_nonunit.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        // Missing basis
        let p_nobasis = sample_process(
            p_id,
            "01.00.000",
            f_id,
            ann_proj.clone(),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_nobasis.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        // Unsupported basis prose & unsupported language
        let p_badbasis = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"fr","#text":"1 kg Steel"}]),
            Some(json!([{"@xml:lang":"fr","#text":"other"}])),
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_badbasis.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        // Full passing platform_projection!
        let p_proj_ok = sample_process(
            p_id,
            "01.00.000",
            f_id,
            ann_proj.clone(),
            Some(basis_ok.clone()),
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_proj_ok.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "passed"
        );
        // Mixed explicit + display with unit conflict
        let p_proj_unit_conf = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 t/year"},{"@xml:lang":"zh","#text":"1 钢材"}]),
            Some(basis_ok.clone()),
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_unit_conf.as_object().unwrap(),
                &docs,
                &ref_ok,
                false
            )
            .status,
            "failed"
        );
        // Mixed explicit matching unit + display suffix mismatch
        let p_proj_suf_mis = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year"},{"@xml:lang":"zh","#text":"1 wrong"}]),
            Some(basis_ok.clone()),
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_suf_mis.as_object().unwrap(),
                &docs,
                &ref_ok,
                false
            )
            .status,
            "failed"
        );
        // Basis conflict
        let basis_conf = json!([
            { "@xml:lang": "en", "#text": "For this dataset only, annual quantity is 2 kg/year, assuming one reference batch per year (1 kg per batch); actual annual production is unknown." },
            { "@xml:lang": "zh", "#text": "仅适用于本数据集：年度量为1 kg/年，假设每年一个参考批次（每批1 kg）；实际年产量未知。" }
        ]);
        let p_bconf = sample_process(
            p_id,
            "01.00.000",
            f_id,
            ann_proj.clone(),
            Some(basis_conf),
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(p_bconf.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        // Reference amount conflict
        let mut p_amt_conf = p_proj_ok.clone();
        p_amt_conf["processDataSet"]["exchanges"]["exchange"][0]["resultingAmount"] = json!("2");
        assert_eq!(
            analyze_process_annual_volume(p_amt_conf.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );

        // Reference unit failure / unresolved branches.
        assert_eq!(
            analyze_process_annual_volume(p_proj_ok.as_object().unwrap(), &[], &ref_ok, false)
                .status,
            "unresolved"
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                std::slice::from_ref(&fl),
                &ref_ok,
                false
            )
            .status,
            "unresolved"
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &[fl.clone(), fp.clone()],
                &ref_ok,
                false
            )
            .status,
            "unresolved"
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &docs,
                &BTreeMap::new(),
                false
            )
            .status,
            "failed"
        );
        let mut ref_no_fp = ref_ok.clone();
        ref_no_fp.insert(format!("flowproperty:{}", sha256_json(&fp)), false);
        assert_eq!(
            analyze_process_annual_volume(p_proj_ok.as_object().unwrap(), &docs, &ref_no_fp, false)
                .status,
            "failed"
        );
        let mut ref_no_ug = ref_ok.clone();
        ref_no_ug.insert(format!("unitgroup:{}", sha256_json(&ug)), false);
        assert_eq!(
            analyze_process_annual_volume(p_proj_ok.as_object().unwrap(), &docs, &ref_no_ug, false)
                .status,
            "failed"
        );

        let mut p_bad_qref = p_proj_ok.clone();
        p_bad_qref["processDataSet"]["processInformation"]["quantitativeReference"]["@type"] =
            json!("Other");
        assert_eq!(
            analyze_process_annual_volume(p_bad_qref.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        let mut p_miss_exch = p_proj_ok.clone();
        p_miss_exch["processDataSet"]["exchanges"]["exchange"] = json!([]);
        assert_eq!(
            analyze_process_annual_volume(p_miss_exch.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        let mut p_bad_fref = p_proj_ok.clone();
        p_bad_fref["processDataSet"]["exchanges"]["exchange"][0]["referenceToFlowDataSet"] =
            json!(1);
        assert_eq!(
            analyze_process_annual_volume(p_bad_fref.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );
        let mut p_bad_fref2 = p_proj_ok.clone();
        p_bad_fref2["processDataSet"]["exchanges"]["exchange"][0]["referenceToFlowDataSet"]["@version"] =
            json!("bad");
        assert_eq!(
            analyze_process_annual_volume(p_bad_fref2.as_object().unwrap(), &docs, &ref_ok, false)
                .status,
            "failed"
        );

        // Bad flow ref property, elementary flow, bad unitgroup issues, bad unit factor.
        let mut fl_bad_prop = fl.clone();
        fl_bad_prop["flowDataSet"]["flowProperties"]["flowProperty"][0]["meanValue"] = json!("2");
        let mut ro1 = ref_ok.clone();
        ro1.insert(format!("flow:{}", sha256_json(&fl_bad_prop)), true);
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &[fl_bad_prop, fp.clone(), ug.clone()],
                &ro1,
                false
            )
            .status,
            "failed"
        );

        let fl_elem = sample_flow(f_id, "Elementary flow", fp_id);
        let mut ro2 = ref_ok.clone();
        ro2.insert(format!("flow:{}", sha256_json(&fl_elem)), true);
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &[fl_elem, fp.clone(), ug.clone()],
                &ro2,
                false
            )
            .status,
            "failed"
        );

        let mut ug_dup = ug.clone();
        ug_dup["unitGroupDataSet"]["units"]["unit"] = json!([{"@dataSetInternalID":"0","name":"kg","meanValue":"1"},{"@dataSetInternalID":"0","name":"g","meanValue":"1"}]);
        let mut ro3 = ref_ok.clone();
        ro3.insert(format!("unitgroup:{}", sha256_json(&ug_dup)), true);
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &[fl.clone(), fp.clone(), ug_dup],
                &ro3,
                false
            )
            .status,
            "failed"
        );

        let ug_bad_mean = sample_unitgroup(ug_id, "kg", "2");
        let mut ro4 = ref_ok.clone();
        ro4.insert(format!("unitgroup:{}", sha256_json(&ug_bad_mean)), true);
        assert_eq!(
            analyze_process_annual_volume(
                p_proj_ok.as_object().unwrap(),
                &[fl.clone(), fp.clone(), ug_bad_mean],
                &ro4,
                false
            )
            .status,
            "failed"
        );

        // Layers + semantic context + flow ref names + validation summary.
        let raw_issues = vec![
            json!({"code": "custom", "path": ["a", "@xml:lang"], "message": "dup", "params": {"validationCode": "duplicate_language_entry"}}),
            json!({"code": "custom", "path": ["a", "@xml:lang"], "message": "dup", "params": {"validationCode": "duplicate_language_entry"}}),
            json!({"code": "localized_text_bad", "path": ["b"], "message": "bad"}),
        ];
        let layers = build_dataset_validation_layers(
            p_proj_ok.as_object().unwrap(),
            false,
            &raw_issues,
            &[],
            &[],
        );
        assert_eq!(layers.multilingual_issues.len(), 2);

        let sem_row = json!({
            "semantic_context": "not-obj",
            "allocation_transformation": { "profile": "other" }
        });
        let sc1 = semantic_context_from_input(sem_row.as_object().unwrap());
        assert!(!sc1.invalid_bindings.is_empty());
        let sem_row2 = json!({
            "semantic_context": {
                "invalid_bindings": ["b1"],
                "flow_documents": [1, {"flowDataSet": {}}],
                "candidate_sha256": "not-a-sha",
                "allocation_transformation": { "profile": "a" }
            },
            "allocation_transformation": { "profile": "b" }
        });
        let sc2 = semantic_context_from_input(sem_row2.as_object().unwrap());
        assert!(sc2.invalid_bindings.len() >= 3);
        let sem_row3 = json!({
            "semantic_context": {
                "invalid_bindings": 1,
                "candidate_sha256": 1,
                "allocation_transformation": { "profile": "tiangong.resulting-process-allocation.v1" }
            },
            "allocation_transformation": { "profile": "tiangong.resulting-process-allocation.v1" }
        });
        let sc3 = semantic_context_from_input(sem_row3.as_object().unwrap());
        let mut fake_ok = BTreeMap::new();
        let bad_fl = json!({"flowDataSet": {}});
        fake_ok.insert(format!("flow:{}", sha256_json(&bad_fl)), true);
        let (vfe, fci) = prepare_flow_evidence(&[fl.clone(), bad_fl], &fake_ok);
        assert_eq!(vfe.len(), 0);
        assert_eq!(fci.len(), 2);
        let (st, _, _) = finalize_allocation_semantics(
            p_proj_ok.as_object().unwrap(),
            &sc3,
            &json!({"complete": true, "valid": true, "validationIssues": [{"code":"c","path":["p"],"message":"m"}], "reference": {"ids":[]}, "interpretations": []}),
            &vfe,
            &fci,
        );
        assert_eq!(st, "failed");
        let (st2, _, _) = finalize_allocation_semantics(
            p_proj_ok.as_object().unwrap(),
            &semantic_context_from_input(&Map::new()),
            &json!({"complete": false, "valid": false, "validationIssues": []}),
            &[],
            &[],
        );
        assert_eq!(st2, "unresolved");
        let (st3, _, _) = finalize_allocation_semantics(
            p_proj_ok.as_object().unwrap(),
            &semantic_context_from_input(&Map::new()),
            &json!({"complete": true, "valid": false, "validationIssues": []}),
            &[],
            &[],
        );
        assert_eq!(st3, "failed");
        let (st4, _, _) = finalize_allocation_semantics(
            p_proj_ok.as_object().unwrap(),
            &semantic_context_from_input(&Map::new()),
            &json!({"complete": true, "valid": true, "validationIssues": []}),
            &[
                json!({"uuid": f_id, "version": "01.00.000", "type": "Product flow", "contentHash": "h"}),
            ],
            &[],
        );
        assert_eq!(st4, "passed");

        let (fn_st, _, _) = finalize_flow_reference_names(
            p_proj_ok.as_object().unwrap(),
            &json!({"complete": false, "coverage": [{"uuid": f_id, "version": "01.00.000", "status": "invalid"}], "validationIssues": [{"code":"m","path":["p"],"message":"bad"}]}),
            &[fl.clone(), json!({})],
        );
        assert_eq!(fn_st, "failed");

        // validation_summary non-object + nested objects
        assert_eq!(validation_summary(&json!(1)), json!(1));
        let vs = validation_summary(&json!({
            "issues": [1,2,3,4,5,6],
            "validation_layers": { "schema": { "status": "passed", "issue_count": 0 }, "other": 1 },
            "references": { "issues": [] },
            "local": { "issues": [] },
            "flow_reference_names": { "issues": [] },
            "inventory_triage": { "contract": "inventory_triage.v1", "subject": {}, "state": "pass", "findings": [
                {"rule":"r1","state":"review_required","subject":{},"evidence":{"exchange_ids":[],"detail":"d"},"operations":[]},
                {"rule":"r2","state":"deterministic_fix_hint","subject":{},"evidence":{"exchange_ids":[],"detail":"d"},"operations":[]},
                {"rule":"r3","state":"advisory_log","subject":{},"evidence":{"exchange_ids":[],"detail":"d"},"operations":[]},
                {"rule":"r4","state":"other","subject":{},"evidence":{"exchange_ids":[],"detail":"d"},"operations":[]}
            ]},
            "elementary_flow_directions": {
                "schemaVersion":"v1","ruleVersion":"r","workerContractVersion":"w","runtimeVersion":"0.5.0",
                "status":"ready","calculationReadiness":"ready","scopeIdentity":{},"completeness":{},"counts":{},
                "inputHashes":{"reportInputDigest":"d"},"candidates":[],"flows":[],"findings":[]
            }
        }));
        assert_eq!(vs["issues"].as_array().unwrap().len(), 5);
        assert_eq!(
            triage_command_summary(
                &json!({"triage": {"contract":"c","subject":{},"state":"pass","findings":[]}})
            )["triage"]["findingCount"],
            json!(0)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn triage_validate_admit_and_package_validation_cover_all_branches() {
        let dir = temp_dir("actions");
        let env = BTreeMap::new();
        let f_id = "11111111-1111-4111-8111-111111111111";
        let fp_id = "22222222-2222-4222-8222-222222222222";
        let ug_id = "33333333-3333-4333-8333-333333333333";
        let p_id = "44444444-4444-4444-8444-444444444444";
        let fl = sample_flow(f_id, "Product flow", fp_id);
        let fp = sample_flowproperty(fp_id, ug_id);
        let ug = sample_unitgroup(ug_id, "kg", "1");
        let proc_doc = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"10 kg/year"}]),
            None,
            "Unit process, single operation",
        );

        // --- 1. Triage guards & --apply phases ---
        let mut local = CommandResult::new("dataset process triage");
        let run_triage = |dt: &str, req: Value, apply: bool, responses: Vec<Value>| {
            let mut res = CommandResult::new(format!("dataset {dt} triage"));
            let r = QueueRunner::new(responses);
            let out = apply_dataset_triage_action(
                dt,
                req.as_object().unwrap(),
                apply,
                &dir,
                &env,
                &r,
                &mut res,
            );
            (out, res)
        };
        let valid_exch = json!({
            "id": "0",
            "pointer": "/processDataSet/exchanges/exchange/0",
            "direction": "Output",
            "flowReference": {},
            "flow": {
                "subject": {"kind":"flow","id":f_id,"version":"01.00.000"},
                "type": "Product",
                "unit": "kg"
            }
        });
        let valid_norm_proc = json!({
            "subject": {"kind":"process","id":p_id,"version":"01.00.000"},
            "referenceId": "0",
            "exchanges": [valid_exch],
            "otherFlowUses": [valid_exch]
        });
        let valid_fp_ref = json!({
            "@type": "flow property data set",
            "@refObjectId": fp_id,
            "@version": "01.00.000",
            "@uri": "../flowproperties/fp.xml",
            "common:shortDescription": [{ "@xml:lang": "en", "#text": "Number of items" }]
        });
        let valid_fp_ref_single = json!({
            "@type": "flow property data set",
            "@refObjectId": fp_id,
            "@version": "01.00.000",
            "@uri": "../flowproperties/fp.xml",
            "common:shortDescription": { "@xml:lang": "en", "#text": "Number of items" }
        });
        for bad_req in [
            json!({"unknownField": 1}),
            json!({}),
            json!({"normalized": {}, "document": {}}),
            json!({"normalized": valid_norm_proc, "apply": true}),
            json!({"normalized": valid_norm_proc, "activity": "ground"}),
            json!({"normalized": 1}),
            json!({"normalized": {"subject": 1}}),
            json!({"normalized": {"subject": {"kind":"flow","id":"x","version":"01.00.000"}}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "otherFlowUses": 1}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "otherFlowUses": [1]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": 1, "exchanges": []}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": 1}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":""}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"no-slash"}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"/a","direction":"Bad"}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"/a","direction":"Input","flowReference":1}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"/a","direction":"Input","flowReference":{},"flow":1}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"/a","direction":"Input","flowReference":{},"flow":{"subject":{"kind":"flow","id":f_id,"version":"01.00.000"},"type":"Bad"}}]}}),
            json!({"normalized": {"subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "referenceId": null, "exchanges": [{"id":"0","pointer":"/a","direction":"Input","flowReference":{},"flow":{"subject":{"kind":"flow","id":f_id,"version":"01.00.000"},"type":"Product","unit":1}}]}}),
            json!({"document": 1}),
            json!({"document": {"flowDataSet": {}}}),
            json!({"document": proc_doc, "referenceDocuments": 1}),
            json!({"document": proc_doc, "activity": "bad"}),
            json!({"document": proc_doc, "boundary": "bad"}),
            json!({"document": proc_doc, "numberOfItemsReference": 1}),
            json!({"document": proc_doc, "numberOfItemsReference": {"@type":"bad"}}),
            json!({"document": proc_doc, "numberOfItemsReference": {"@type":"flow property data set","@refObjectId":fp_id,"@version":"01.00.000","@uri":"u"}}),
            json!({"document": proc_doc, "standardAirFlowDocuments": 1}),
            json!({"document": proc_doc, "characterizedDirections": 1}),
            json!({"document": proc_doc, "characterizedDirections": {"k": "Bad"}}),
            json!({"document": proc_doc, "otherFlowUses": 1}),
        ] {
            assert!(run_triage("process", bad_req, false, vec![]).0.is_err());
        }
        assert!(is_complete_flow_property_ref(&valid_fp_ref_single));

        let pass_triage_rep = json!({
            "contract": INVENTORY_TRIAGE_CONTRACT,
            "subject": {"kind":"process","id":p_id,"version":"01.00.000"},
            "state": "pass",
            "findings": []
        });
        let hint_finding = |path: &str| {
            json!({
                "rule": "water_direction",
                "state": "deterministic_fix_hint",
                "subject": {"kind":"process","id":p_id,"version":"01.00.000"},
                "evidence": {"exchange_ids": ["0"], "detail": "d"},
                "operations": [
                    {"op": "test", "path": path, "value": "Input"},
                    {"op": "replace", "path": path, "value": "Output"}
                ]
            })
        };
        let hint_triage_rep = json!({
            "contract": INVENTORY_TRIAGE_CONTRACT,
            "subject": {"kind":"process","id":p_id,"version":"01.00.000"},
            "state": "deterministic_fix_hint",
            "findings": [hint_finding("/a/b")]
        });
        let dup_hint_rep = json!({
            "contract": INVENTORY_TRIAGE_CONTRACT,
            "subject": {"kind":"process","id":p_id,"version":"01.00.000"},
            "state": "deterministic_fix_hint",
            "findings": [hint_finding("/a/b"), hint_finding("/a/b/c")]
        });
        // Read-only with all valid options + report rejection without --apply.
        let full_doc_req = json!({
            "document": proc_doc,
            "referenceDocuments": [fl],
            "activity": "ground",
            "boundary": "seawater",
            "numberOfItemsReference": valid_fp_ref,
            "standardAirFlowDocuments": [fl],
            "characterizedDirections": { "k": "Output" },
            "otherFlowUses": [valid_exch]
        });
        assert!(
            run_triage(
                "process",
                full_doc_req.clone(),
                false,
                vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": pass_triage_rep})],
            )
            .0
            .is_ok()
        );
        let mut req_with_rep = full_doc_req.clone();
        req_with_rep["report"] = pass_triage_rep.clone();
        assert!(
            run_triage(
                "process",
                req_with_rep,
                false,
                vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": pass_triage_rep})],
            )
            .0
            .is_err()
        );
        // Invalid prior reports with --apply.
        for bad_rep in [
            json!(1),
            json!({"contract":"bad"}),
            json!({"contract": INVENTORY_TRIAGE_CONTRACT, "subject": {"kind":"process","id":p_id,"version":"01.00.000"}, "state":"pass", "findings":[1]}),
        ] {
            let mut r = json!({"document": proc_doc, "report": bad_rep});
            r["apply"] = json!(true);
            assert!(
                run_triage(
                    "process",
                    r,
                    true,
                    vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": pass_triage_rep})],
                )
                .0
                .is_err()
            );
        }
        // --apply: no hints, phase1 fail, duplicate target, stale report, phase2 fail, full success!
        let (_, r_nohint) = run_triage(
            "process",
            json!({"document": proc_doc}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": pass_triage_rep}),
            ],
        );
        assert_eq!(r_nohint.outcome, "triage_no_deterministic_hints");
        let (_, r_p1fail) = run_triage(
            "process",
            json!({"document": proc_doc}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":false,"reason":"preimage_mismatch","failedOperationIndex":0,"path":"/a/b"}}),
            ],
        );
        assert_eq!(r_p1fail.outcome, "triage_apply_rejected");
        let (_, r_dup) = run_triage(
            "process",
            json!({"document": proc_doc}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": dup_hint_rep}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}),
            ],
        );
        assert_eq!(r_dup.data["reason"], json!("duplicate_target"));
        let (_, r_stale) = run_triage(
            "process",
            json!({"document": proc_doc, "report": pass_triage_rep}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}),
            ],
        );
        assert_eq!(r_stale.data["reason"], json!("report_stale"));
        let (_, r_p2fail) = run_triage(
            "process",
            json!({"document": proc_doc}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":false,"reason":"path_missing","failedOperationIndex":1,"path":"/a/b"}}),
            ],
        );
        assert_eq!(r_p2fail.outcome, "triage_apply_rejected");
        let (_, r_ok) = run_triage(
            "process",
            json!({"document": proc_doc, "report": hint_triage_rep}),
            true,
            vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}),
            ],
        );
        assert_eq!(r_ok.outcome, "triage_hints_applied");

        // --- 2. dataset validate: all flag guards + business/schema/triage/elementary paths ---
        let parse_val = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &[
                    "checks",
                    "reference-documents",
                    "inventory-triage",
                    "inventory-triage-input",
                    "elementary-directions",
                    "elementary-direction-scope",
                    "elementary-direction-bindings",
                    "output",
                ],
                &["inventory-triage", "elementary-directions"],
                &[],
                "err",
            )
            .unwrap()
        };
        let mut empty_stdin = std::io::Cursor::new(Vec::<u8>::new());
        for (dt, args) in [
            ("lciamethod", vec!["--checks", "schema,business"]),
            ("process", vec!["--inventory-triage-input", "t.json"]),
            ("contact", vec!["--inventory-triage"]),
            (
                "process",
                vec!["--checks", "references", "--inventory-triage"],
            ),
            ("process", vec!["--elementary-direction-scope", "s.json"]),
            ("flow", vec!["--elementary-directions"]),
            (
                "process",
                vec!["--checks", "schema", "--elementary-directions"],
            ),
            (
                "process",
                vec!["--checks", "business,references", "--elementary-directions"],
            ),
        ] {
            assert!(
                apply_dataset_validate_action(
                    dt,
                    &parse_val(&args),
                    &proc_doc,
                    &dir,
                    &env,
                    &mut empty_stdin,
                    &QueueRunner::new(vec![]),
                    &mut local,
                )
                .is_err()
            );
        }

        // Write helper files for validate options.
        let tip_bad1 = dir.join("tip-bad1.json");
        fs::write(&tip_bad1, r#"{"normalized":{},"extra":1}"#).unwrap();
        let tip_mismatch = dir.join("tip-mis.json");
        fs::write(
            &tip_mismatch,
            json!({
                "normalized": {
                    "subject": {"kind":"process","id":"99999999-9999-4999-8999-999999999999","version":"01.00.000"},
                    "referenceId": null,
                    "exchanges": []
                }
            })
            .to_string(),
        )
        .unwrap();
        let tip_ok = dir.join("tip-ok.json");
        fs::write(&tip_ok, json!({"normalized": valid_norm_proc}).to_string()).unwrap();
        let refs_bad1 = dir.join("refs-bad1.json");
        fs::write(&refs_bad1, r#"{"documents":[1]}"#).unwrap();
        let refs_bad_opt = dir.join("refs-bad-opt.json");
        fs::write(&refs_bad_opt, r#"{"documents":[],"bogus":1}"#).unwrap();
        let refs_with_act = dir.join("refs-act.json");
        fs::write(
            &refs_with_act,
            json!({"documents":[fl, fp, ug],"activity":"ground"}).to_string(),
        )
        .unwrap();
        let refs_ok = dir.join("refs-ok.json");
        fs::write(&refs_ok, json!({"documents":[fl, fp, ug]}).to_string()).unwrap();
        let scope_file = dir.join("scope.json");
        fs::write(&scope_file, json!({"scopeKind":"public_release","projectRef":"p","manifestId":"m","scanComplete":true,"entries":[]}).to_string()).unwrap();
        let bind_file = dir.join("bind.json");
        fs::write(
            &bind_file,
            json!({"expectedRuleVersion":"tiangong.elementary-flow-direction-rules.v1"})
                .to_string(),
        )
        .unwrap();

        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--inventory-triage-input",
                    tip_bad1.to_str().unwrap(),
                    "--output",
                    dir.join("o.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut local
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--inventory-triage-input",
                    tip_mismatch.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut local
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--reference-documents",
                    refs_bad1.to_str().unwrap(),
                    "--output",
                    dir.join("o.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut local
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--reference-documents",
                    refs_bad_opt.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut local
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--inventory-triage-input",
                    tip_ok.to_str().unwrap(),
                    "--reference-documents",
                    refs_with_act.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut local
            )
            .is_err()
        );

        // Business process validate with --inventory-triage --elementary-directions + invalid flow schema re-run + background conflict!
        let co2_id = "55555555-5555-4555-8555-555555555555";
        let co2_flow = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": co2_id,
                        "classificationInformation": {
                            "common:elementaryFlowCategorization": {
                                "common:category": [
                                    {"@level":"0","@catId":"1","#text":"Emissions"},
                                    {"@level":"1","@catId":"1.3","#text":"Emissions to air"}
                                ]
                            }
                        }
                    },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Elementary flow" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": { "flowProperty": [{ "@dataSetInternalID": "0", "meanValue": "1", "referenceToFlowPropertyDataSet": { "@type": "flow property data set", "@refObjectId": fp_id, "@version": "01.00.000" } }] }
            }
        });
        let mut proc_elem_bad = proc_doc.clone();
        proc_elem_bad["processDataSet"]["exchanges"]["exchange"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "@dataSetInternalID": "1",
                "exchangeDirection": "Input",
                "meanAmount": "2",
                "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
            }));
        let mut bg_proc = proc_doc.clone();
        bg_proc["processDataSet"]["processInformation"]["dataSetInformation"]["common:UUID"] =
            json!("66666666-6666-4666-8666-666666666666");
        bg_proc["processDataSet"]["exchanges"]["exchange"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "@dataSetInternalID": "1",
                "exchangeDirection": "Output",
                "meanAmount": "2",
                "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
            }));
        let scope_bg = dir.join("scope-bg.json");
        fs::write(
            &scope_bg,
            json!({
                "scopeKind": "public_release",
                "projectRef": "p",
                "manifestId": "m",
                "scanComplete": true,
                "entries": [{
                    "processId": "66666666-6666-4666-8666-666666666666",
                    "processVersion": "01.00.000",
                    "stateCode": 100,
                    "payload": bg_proc
                }]
            })
            .to_string(),
        )
        .unwrap();
        let refs_elem = dir.join("refs-elem.json");
        fs::write(
            &refs_elem,
            json!({"documents": [fl, co2_flow, fp, ug]}).to_string(),
        )
        .unwrap();
        let v_elem_runner = QueueRunner::new(vec![
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":false},{"ok":true},{"ok":true},{"ok":true}]}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "processSemantics": {"complete": false, "valid": false, "coverage": [], "validationIssues": []},
                "processFlowReferences": {"complete": false, "coverage": [], "validationIssues": []},
                "inventoryTriage": pass_triage_rep
            }]}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": false, "coverage": [], "validationIssues": []}}),
        ]);
        let v_elem = apply_dataset_validate_action(
            "process",
            &parse_val(&[
                "--reference-documents",
                refs_elem.to_str().unwrap(),
                "--inventory-triage",
                "--inventory-triage-input",
                tip_ok.to_str().unwrap(),
                "--elementary-directions",
                "--elementary-direction-scope",
                scope_bg.to_str().unwrap(),
                "--elementary-direction-bindings",
                bind_file.to_str().unwrap(),
                "--output",
                dir.join("vo.json").to_str().unwrap(),
            ]),
            &proc_elem_bad,
            &dir,
            &env,
            &mut empty_stdin,
            &v_elem_runner,
            &mut local,
        )
        .unwrap();
        assert_eq!(v_elem["status"], json!("failed"));

        // Process validate incomplete (unresolved semantics/flow names + no scope elementary directions) & non-process business + schema-only with triage.
        let v_incomp = apply_dataset_validate_action(
            "process",
            &parse_val(&["--elementary-directions", "--reference-documents", refs_ok.to_str().unwrap()]),
            &proc_doc,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true}]}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                    "schema": {"ok": true, "issues": []},
                    "processSemantics": {"complete": false, "valid": false, "coverage": [], "validationIssues": []},
                    "processFlowReferences": {"complete": false, "coverage": [], "validationIssues": []}
                }]}),
            ]),
            &mut local,
        )
        .unwrap();
        assert_eq!(v_incomp["status"], json!("incomplete"));

        let v_flow_biz = apply_dataset_validate_action(
            "flow",
            &parse_val(&["--inventory-triage", "--reference-documents", refs_with_act.to_str().unwrap()]),
            &fl,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "inventoryTriage": pass_triage_rep
            }]})]),
            &mut local,
        )
        .unwrap();
        assert_eq!(v_flow_biz["status"], json!("passed"));

        let v_schema_only = apply_dataset_validate_action(
            "process",
            &parse_val(&["--checks", "schema", "--inventory-triage"]),
            &proc_doc,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "inventoryTriage": pass_triage_rep
            }]})]),
            &mut local,
        )
        .unwrap();
        assert_eq!(v_schema_only["status"], json!("passed"));

        // --- 3. dataset process admit: dirs, jsonl, errors, collisions, custom semantic_context ---
        let parse_admit = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &[
                    "input",
                    "reference-documents",
                    "allow-unknown-annual",
                    "output",
                ],
                &["allow-unknown-annual"],
                &[],
                "err",
            )
            .unwrap()
        };
        let empty_dir = dir.join("empty-dir");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(collect_json_files_recursive(&dir.join("nope"), "ADMIT_INPUT_EMPTY").is_err());
        assert!(collect_json_files_recursive(&empty_dir, "ADMIT_INPUT_EMPTY").is_err());
        let bad_jsonl = dir.join("bad.jsonl");
        fs::write(&bad_jsonl, "\n{\n").unwrap();
        assert!(read_dataset_rows_from_file(&bad_jsonl).is_err());
        let bad_jsonl2 = dir.join("bad2.jsonl");
        fs::write(&bad_jsonl2, "123\n").unwrap();
        assert!(read_dataset_rows_from_file(&bad_jsonl2).is_err());
        let bad_json = dir.join("bad.json");
        fs::write(&bad_json, "{").unwrap();
        assert!(read_dataset_rows_from_file(&bad_json).is_err());
        let bad_json_row = dir.join("bad-row.json");
        fs::write(&bad_json_row, r#"{"rows":[1]}"#).unwrap();
        assert!(read_dataset_rows_from_file(&bad_json_row).is_err());
        assert!(read_dataset_rows_from_file(&dir.join("no.jsonl")).is_err());
        assert!(read_dataset_rows_from_file(&dir.join("no.json")).is_err());

        // Reference loader formats + errors.
        let ref_dir = dir.join("ref-dir");
        fs::create_dir_all(&ref_dir).unwrap();
        fs::write(ref_dir.join("a.jsonl"), format!("{}\n", fl)).unwrap();
        fs::write(ref_dir.join("b.json"), json!([fp]).to_string()).unwrap();
        fs::write(ref_dir.join("c.json"), ug.to_string()).unwrap();
        assert_eq!(load_admit_reference_documents(&ref_dir).unwrap().len(), 3);
        for (name, body) in [
            ("e1.json", "{"),
            ("e2.json", r#"{"documents":[1]}"#),
            ("e3.json", "[1]"),
            ("e4.json", "42"),
        ] {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            assert!(load_admit_reference_documents(&p).is_err());
        }

        // Full admit batch: valid + v2 + dup + unknown annual + missing id + custom semantic_context + non-process.
        let admit_dir = dir.join("admit-dir");
        fs::create_dir_all(admit_dir.join("sub")).unwrap();
        let p_v2 = sample_process(
            p_id,
            "01.00.001",
            f_id,
            json!([{"@xml:lang":"en","#text":"10 kg/year"}]),
            None,
            "Unit process, single operation",
        );
        let p_unk = sample_process(
            "77777777-7777-4777-8777-777777777777",
            "01.00.000",
            f_id,
            json!([]),
            None,
            "Unit process, single operation",
        );
        let mut p_noid = proc_doc.clone();
        p_noid["processDataSet"]["processInformation"]["dataSetInformation"]["common:UUID"] =
            json!("");
        let mut p_custom = sample_process(
            "88888888-8888-4888-8888-888888888888",
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"10 kg/year"}]),
            None,
            "Unit process, single operation",
        );
        p_custom["semantic_context"] = json!({"flow_documents": [fl]});

        fs::write(admit_dir.join("01.json"), proc_doc.to_string()).unwrap();
        fs::write(admit_dir.join("02.json"), proc_doc.to_string()).unwrap();
        fs::write(admit_dir.join("03.json"), p_v2.to_string()).unwrap();
        fs::write(
            admit_dir.join("sub/04.jsonl"),
            format!("{}\n{}\n{}\n", p_unk, p_noid, p_custom),
        )
        .unwrap();
        fs::write(admit_dir.join("sub/05.json"), fl.to_string()).unwrap();

        let ok_bundle_entry = json!({
            "schema": {"ok": true, "issues": []},
            "processSemantics": {"complete": true, "valid": true, "coverage": [], "validationIssues": []},
            "processFlowReferences": {"complete": true, "coverage": [], "validationIssues": []}
        });
        let admit_runner = QueueRunner::new(vec![
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":false},{"ok":true},{"ok":true}]}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [
                ok_bundle_entry, ok_bundle_entry, ok_bundle_entry, ok_bundle_entry, ok_bundle_entry
            ]}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": true, "coverage": [], "validationIssues": []}}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": true, "coverage": [], "validationIssues": []}}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": true, "coverage": [], "validationIssues": []}}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": true, "coverage": [], "validationIssues": []}}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": true, "coverage": [], "validationIssues": []}}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}),
            json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"process_flow_references", "result": {"complete": false, "coverage": [], "validationIssues": []}}),
        ]);
        let mut admit_res = CommandResult::new("dataset process admit");
        let admit_rep = apply_dataset_process_admit_action(
            &parse_admit(&[
                "--input",
                admit_dir.to_str().unwrap(),
                "--reference-documents",
                refs_ok.to_str().unwrap(),
                "--allow-unknown-annual",
                "--output",
                dir.join("admit-out.json").to_str().unwrap(),
            ]),
            &dir,
            &env,
            &admit_runner,
            &mut admit_res,
        )
        .unwrap();
        assert_eq!(admit_rep["status"], json!("failed"));
        assert_eq!(admit_rep["counts"]["duplicateIdentityVersions"], json!(1));
        assert!(
            !admit_rep["collisions"]["sameIdMultipleVersions"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // Single-file incomplete & passed admit paths.
        let one_p = dir.join("one-p.json");
        fs::write(&one_p, proc_doc.to_string()).unwrap();
        let mut a_inc = CommandResult::new("dataset process admit");
        let rep_inc = apply_dataset_process_admit_action(
            &parse_admit(&["--input", one_p.to_str().unwrap()]),
            &dir,
            &env,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "processSemantics": {"complete": false, "valid": false, "coverage": [], "validationIssues": []},
                "processFlowReferences": {"complete": false, "coverage": [], "validationIssues": []}
            }]})]),
            &mut a_inc,
        )
        .unwrap();
        assert_eq!(rep_inc["status"], json!("incomplete"));
        assert_eq!(a_inc.status, "partial");

        let mut a_pass = CommandResult::new("dataset process admit");
        let rep_pass = apply_dataset_process_admit_action(
            &parse_admit(&["--input", one_p.to_str().unwrap(), "--reference-documents", refs_ok.to_str().unwrap()]),
            &dir,
            &env,
            &QueueRunner::new(vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true}]}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}),
            ]),
            &mut a_pass,
        )
        .unwrap();
        assert_eq!(rep_pass["status"], json!("passed"));

        // --- 4. validation run: help, errors, all 8 categories, classifications, localized text, report file ---
        assert_eq!(
            run_validation_command(&[], &dir, &env, &QueueRunner::new(vec![]), false).exit_code,
            0
        );
        assert_eq!(
            run_validation_command(
                &s(&["run", "--help"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                false
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_validation_command(&s(&["bad"]), &dir, &env, &QueueRunner::new(vec![]), true)
                .exit_code,
            2
        );
        assert_eq!(
            run_validation_command(
                &s(&["run", "--bad"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_validation_command(
                &s(&["run", "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_validation_command(
                &s(&[
                    "run",
                    "--input-dir",
                    dir.join("missing").to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_validation_command(
                &s(&["run", "--input-dir", one_p.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_validation_command(
                &s(&[
                    "run",
                    "--input-dir",
                    dir.to_str().unwrap(),
                    "--engine",
                    "bad",
                    "--json"
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            2
        );

        // Cover process_l0_to_l1_valid across all A..V codes + unknown.
        for (l0, l1) in [
            ("A", "01"),
            ("B", "05"),
            ("C", "10"),
            ("D", "35"),
            ("E", "36"),
            ("F", "41"),
            ("G", "46"),
            ("H", "49"),
            ("I", "55"),
            ("J", "58"),
            ("K", "61"),
            ("L", "64"),
            ("M", "68"),
            ("N", "69"),
            ("O", "77"),
            ("P", "84"),
            ("Q", "85"),
            ("R", "86"),
            ("S", "90"),
            ("T", "94"),
            ("U", "97"),
            ("V", "99"),
        ] {
            assert!(process_l0_to_l1_valid(l0, l1));
        }
        assert!(!process_l0_to_l1_valid("Z", "01"));

        // Package directory exercising every check branch.
        let pkg = dir.join("pkg");
        for sub in [
            "contacts",
            "flows",
            "unitgroups",
            "processes",
            "lifecyclemodels",
            "sources",
        ] {
            fs::create_dir_all(pkg.join(sub)).unwrap();
        }
        fs::write(pkg.join("contacts/00-ignore.txt"), "skip").unwrap();
        fs::write(pkg.join("contacts/01-bad.json"), "{").unwrap();
        fs::write(pkg.join("contacts/02-loc.json"), json!({
            "contactDataSet": {
                "a": {"@xml:lang": "xx", "#text": "hi"},
                "b": [{"@xml:lang": "zh", "#text": "no chinese"}, {"@xml:lang": "en", "#text": "中文"}]
            }
        }).to_string()).unwrap();
        fs::write(
            pkg.join("flows/01-prod.json"),
            json!({
                "flowDataSet": {
                    "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                    "flowInformation": { "dataSetInformation": { "classificationInformation": {
                        "common:classification": { "common:class": [
                            {"@level": "1", "@classId": "01"},
                            {"@level": 1, "@classId": "02", "#text": "bad"},
                            1
                        ] }
                    } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(pkg.join("flows/02-elem.json"), json!({
            "flowDataSet": {
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Elementary flow" } },
                "flowInformation": { "dataSetInformation": { "classificationInformation": {
                    "common:elementaryFlowCategorization": { "common:category": [
                        {"@level": "2", "@catId": "1"},
                        {"@level": null, "@catId": "2.1", "#text": "bad"}
                    ] }
                } } }
            }
        }).to_string()).unwrap();
        fs::write(
            pkg.join("unitgroups/01-ug.json"),
            json!({"unitGroupDataSet": {}}).to_string(),
        )
        .unwrap();
        fs::write(
            pkg.join("processes/01-p.json"),
            json!({
                "processDataSet": {
                    "processInformation": { "dataSetInformation": { "classificationInformation": {
                        "common:classification": { "common:class": [
                            {"@level": "0", "@classId": "A", "#text": "a"},
                            {"@level": "1", "@classId": "99", "#text": "b"},
                            {"@level": "9", "@classId": "ZZ", "#text": "c"}
                        ] }
                    } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(pkg.join("lifecyclemodels/01-m.json"), json!({
            "lifecycleModelDataSet": {
                "lifecycleModelInformation": { "dataSetInformation": { "classificationInformation": {
                    "common:classification": { "common:class": [
                        {"@level": true, "@classId": "A", "#text": "a"},
                        {"@level": "", "@classId": "B", "#text": "b"}
                    ] }
                } } }
            }
        }).to_string()).unwrap();
        fs::write(
            pkg.join("sources/01-s.json"),
            json!({
                "sourceDataSet": {
                    "sourceInformation": { "dataSetInformation": { "classificationInformation": {
                        "common:classification": { "common:class": [
                            {"@level": "bad", "@classId": "1"},
                            {"@level": "5", "@classId": "2"},
                            {"@level": "2"}
                        ] }
                    } } }
                }
            })
            .to_string(),
        )
        .unwrap();

        let pkg_rep_file = dir.join("pkg-report.json");
        let pkg_runner = QueueRunner::new(vec![json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_schema",
            "results": [
                {"ok": false, "issues": []},
                {"ok": false, "issues": [
                    {"code":"duplicate_language_entry","path":["a"],"message":"dup"},
                    {"code":"duplicate_language_entry","path":["a"],"message":"dup"},
                    {"code":"schema","path":["b"],"message":"err"}
                ]},
                {"ok": true, "issues": []},
                {"ok": true, "issues": []},
                {"ok": true, "issues": []},
                {"ok": true, "issues": []},
                {"ok": true, "issues": []}
            ]
        })]);
        let pkg_res = run_validation_command(
            &s(&[
                "run",
                "--input-dir",
                pkg.to_str().unwrap(),
                "--engine",
                "sdk",
                "--report-file",
                pkg_rep_file.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            &pkg_runner,
            true,
        );
        assert_eq!(pkg_res.exit_code, 1);
        assert!(pkg_rep_file.exists());

        // Passing empty pkg + failing report-file write (directory path).
        let ok_pkg = dir.join("ok-pkg");
        fs::create_dir_all(&ok_pkg).unwrap();
        assert_eq!(
            run_validation_command(
                &s(&["run", "--input-dir", ok_pkg.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true,
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_validation_command(
                &s(&[
                    "run",
                    "--input-dir",
                    ok_pkg.to_str().unwrap(),
                    "--report-file",
                    ok_pkg.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true,
            )
            .exit_code,
            1
        );

        // Cover remaining validation.rs branches to 100%.
        assert!(is_sha256_lower(&"a".repeat(64)));
        assert_eq!(decimal_identity("1e999999999999999999999"), None);
        assert!(is_unknown_annual_supply_value(Some(
            &json!({"#text": "not specified"})
        )));
        assert!(
            parse_localized_entries(Some(
                &json!([{"@xml:lang":"en","#text":"a"},{"@xml:lang":"en","#text":"b"}])
            ))
            .is_none()
        );
        assert!(parse_localized_entries(Some(&json!([1]))).is_none());
        assert!(parse_localized_entries(Some(&json!([{"@xml:lang":"en","#text":1}]))).is_none());
        assert!(
            collect_process_placeholder_issues(
                json!({"processDataSet":{"common:referenceYear":"9999"}})
                    .as_object()
                    .unwrap()
            )
            .len()
                == 1
        );
        assert!(
            !collect_dataset_content_issues(
                json!({"flowDataSet":{"a":1}}).as_object().unwrap(),
                "flow"
            )
            .is_empty()
        );
        assert_eq!(
            level_as_f64(json!({"@level": false}).as_object().unwrap()),
            Some(0.0)
        );
        assert_eq!(
            level_as_f64(json!({"@level": {}}).as_object().unwrap()),
            None
        );
        assert_eq!(js_str_field(json!({}).as_object().unwrap(), "k"), "");
        assert_eq!(js_str_field(json!({"k": 1}).as_object().unwrap(), "k"), "1");
        assert_eq!(
            js_str_field(json!({"k": true}).as_object().unwrap(), "k"),
            "true"
        );
        assert_eq!(
            js_str_field(json!({"k": {}}).as_object().unwrap(), "k"),
            "{}"
        );

        // Contract errors (invalid include, runner failure, missing ruleset root).
        let mut l_err = CommandResult::new("dataset process contract");
        assert!(
            apply_dataset_contract_action(
                "process",
                &parse_strict_options(&s(&["--include", ""]), &["include"], &[], &[], "e").unwrap(),
                &dir,
                &env,
                Some(&real_repo_root()),
                &QueueRunner::new(vec![]),
                &mut l_err
            )
            .is_err()
        );
        assert!(
            apply_dataset_contract_action(
                "process",
                &parse_strict_options(&s(&["--include", "schema"]), &["include"], &[], &[], "e")
                    .unwrap(),
                &dir,
                &env,
                Some(&real_repo_root()),
                &QueueRunner {
                    queue: RefCell::new(vec![Err(AppError::cli("E", "e", 1))])
                },
                &mut l_err
            )
            .is_err()
        );
        assert!(
            apply_dataset_contract_action(
                "process",
                &parse_strict_options(&s(&["--include", "ruleset"]), &["include"], &[], &[], "e")
                    .unwrap(),
                &dir,
                &env,
                None,
                &QueueRunner::new(vec![]),
                &mut l_err
            )
            .is_err()
        );

        // Semantic context valid candidate_sha256 mismatch + nested-only allocation_transformation.
        let sc_mismatch = semantic_context_from_input(
            json!({
                "semantic_context": {
                    "candidate_sha256": "0".repeat(64),
                    "allocation_transformation": { "profile": "other" }
                }
            })
            .as_object()
            .unwrap(),
        );
        let (st_mm, _, _) = finalize_allocation_semantics(
            proc_doc.as_object().unwrap(),
            &sc_mismatch,
            &json!({"complete":true,"valid":true,"validationIssues":[]}),
            &[],
            &[],
        );
        assert_eq!(st_mm, "failed");

        // Triage flow document + error propagation.
        assert!(run_triage("flow", json!({"document": fl}), false, vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": pass_triage_rep})]).0.is_ok());
        assert!(
            apply_dataset_triage_action(
                "process",
                json!({"normalized": valid_norm_proc}).as_object().unwrap(),
                false,
                &dir,
                &env,
                &QueueRunner {
                    queue: RefCell::new(vec![Err(AppError::cli("E", "e", 1))])
                },
                &mut local
            )
            .is_err()
        );
        assert!(
            apply_dataset_triage_action(
                "process",
                json!({"document": proc_doc}).as_object().unwrap(),
                false,
                &dir,
                &env,
                &QueueRunner {
                    queue: RefCell::new(vec![Err(AppError::cli("E", "e", 1))])
                },
                &mut local
            )
            .is_err()
        );
        assert!(apply_dataset_triage_action("process", json!({"document": proc_doc}).as_object().unwrap(), true, &dir, &env, &QueueRunner { queue: RefCell::new(vec![Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}))), Err(AppError::cli("E","e",1))]) }, &mut local).is_err());
        assert!(apply_dataset_triage_action("process", json!({"document": proc_doc}).as_object().unwrap(), true, &dir, &env, &QueueRunner { queue: RefCell::new(vec![Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"tidas","result": hint_triage_rep}))), Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"inventory_triage","mode":"apply","result": {"applied":true,"document":proc_doc,"appliedOperations":2}}))), Err(AppError::cli("E","e",1))]) }, &mut local).is_err());

        // Validate: unresolved annual only, passed process, failed flow, failed schema-only, error paths.
        let p_proj = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg Steel"}]),
            Some(
                json!([{"@xml:lang":"en","#text":"For this dataset only, annual quantity is 1 kg/year, assuming one reference batch per year (1 kg per batch); actual annual production is unknown."}]),
            ),
            "Unit process, single operation",
        );
        let v_unres_ann = apply_dataset_validate_action(
            "process",
            &parse_val(&[]),
            &p_proj,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "processSemantics": {"complete": true, "valid": true, "coverage": [], "validationIssues": []},
                "processFlowReferences": {"complete": true, "coverage": [], "validationIssues": []}
            }]})]),
            &mut local,
        ).unwrap();
        assert_eq!(v_unres_ann["status"], json!("incomplete"));
        let v_pass_proc = apply_dataset_validate_action(
            "process",
            &parse_val(&[]),
            &proc_doc,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "processSemantics": {"complete": true, "valid": true, "coverage": [], "validationIssues": []},
                "processFlowReferences": {"complete": true, "coverage": [], "validationIssues": []}
            }]})]),
            &mut local,
        ).unwrap();
        assert_eq!(v_pass_proc["status"], json!("passed"));
        let v_fail_fn = apply_dataset_validate_action(
            "process",
            &parse_val(&[]),
            &proc_doc,
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                "schema": {"ok": true, "issues": []},
                "processSemantics": {"complete": true, "valid": true, "coverage": [{"status":"invalid"}], "validationIssues": []},
                "processFlowReferences": {"complete": false, "coverage": [{"uuid":f_id,"version":"01.00.000","status":"invalid"}], "validationIssues": [{"code":"m","path":["p"],"message":"bad"}]}
            }]})]),
            &mut local,
        ).unwrap();
        assert_eq!(v_fail_fn["status"], json!("failed"));
        let v_fail_flow = apply_dataset_validate_action(
            "flow",
            &parse_val(&[]),
            &json!({"flowDataSet":{}}),
            &dir,
            &env,
            &mut empty_stdin,
            &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{"schema": {"ok": false, "issues": [{"code":"e","path":["a"],"message":"m"}]}}]})]),
            &mut local,
        ).unwrap();
        assert_eq!(v_fail_flow["status"], json!("failed"));

        // Admit: schema/content/authoring/multilingual/annual/flow_ref_names all failing + valid custom semantic_context + unknown_annual admitted_with_unknown_annual.
        let mut p_all_bad = sample_process(
            "12121212-1212-4121-8121-121212121212",
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"1 kg/year"},{"@xml:lang":"zh","#text":"2 kg/年"}]),
            None,
            "Unit process, single operation",
        );
        p_all_bad["processDataSet"]["extra"] = json!("pending confirmation");
        p_all_bad["semantic_context"] = json!({"flow_documents": [fl]});
        let bad_admit_f = dir.join("all-bad.json");
        fs::write(&bad_admit_f, json!([p_all_bad, p_unk]).to_string()).unwrap();
        let mut a_bad_res = CommandResult::new("dataset process admit");
        let a_bad_rep = apply_dataset_process_admit_action(
            &parse_admit(&["--input", bad_admit_f.to_str().unwrap(), "--reference-documents", refs_ok.to_str().unwrap(), "--allow-unknown-annual"]),
            &dir,
            &env,
            &QueueRunner::new(vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true}]}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [{
                    "schema": {"ok": false, "issues": [{"code":"duplicate_language_entry","path":["a","@xml:lang"],"message":"dup"}]},
                    "processSemantics": {"complete": true, "valid": true, "coverage": [], "validationIssues": []},
                    "processFlowReferences": {"complete": false, "coverage": [{"uuid":f_id,"version":"01.00.000","status":"invalid"}], "validationIssues": [{"code":"m","path":["p"],"message":"bad"}]}
                }]}),
            ]),
            &mut a_bad_res,
        ).unwrap();
        assert_eq!(a_bad_rep["counts"]["admittedWithUnknownAnnual"], json!(1));
        assert_eq!(a_bad_rep["counts"]["rejected"], json!(1));

        // JSONL non-utf8 read error + package validation IO errors + non-array flow schema gaps + NaN levels + root localized text + auto engine.
        let bad_utf8_jsonl = dir.join("bad-utf8.jsonl");
        fs::write(&bad_utf8_jsonl, [0xFF, 0xFE, b'\n']).unwrap();
        assert!(read_dataset_rows_from_file(&bad_utf8_jsonl).is_err());
        let io_pkg = dir.join("io-pkg");
        fs::create_dir_all(&io_pkg).unwrap();
        fs::write(io_pkg.join("contacts"), "not-a-dir").unwrap();
        assert_eq!(
            run_validation_command(
                &s(&["run", "--input-dir", io_pkg.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            1
        );
        let io_pkg2 = dir.join("io-pkg2");
        fs::create_dir_all(io_pkg2.join("contacts/dir.json")).unwrap();
        assert_eq!(
            run_validation_command(
                &s(&["run", "--input-dir", io_pkg2.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true
            )
            .exit_code,
            1
        );
        let edge_pkg = dir.join("edge-pkg");
        fs::create_dir_all(edge_pkg.join("flows")).unwrap();
        fs::create_dir_all(edge_pkg.join("processes")).unwrap();
        fs::create_dir_all(edge_pkg.join("contacts")).unwrap();
        fs::write(edge_pkg.join("flows/a.json"), json!({"flowDataSet":{"modellingAndValidation":{"LCIMethod":{"typeOfDataSet":"Other"}},"flowInformation":{"dataSetInformation":{"classificationInformation":{}}}}}).to_string()).unwrap();
        fs::write(edge_pkg.join("flows/b.json"), json!({"flowDataSet":{"modellingAndValidation":{"LCIMethod":{"typeOfDataSet":"Product flow"}},"flowInformation":{"dataSetInformation":{"classificationInformation":{"common:classification":{"common:class":[{"@level":{},"@classId":"01","#text":"a"},{"@level":1,"@classId":"011","#text":"b"}]}}}}}}).to_string()).unwrap();
        fs::write(edge_pkg.join("flows/c.json"), json!({"flowDataSet":{"modellingAndValidation":{"LCIMethod":{"typeOfDataSet":"Elementary flow"}},"flowInformation":{"dataSetInformation":{"classificationInformation":{"common:elementaryFlowCategorization":{"common:category":[{"@level":{},"@catId":"1","#text":"a"},{"@level":1,"@catId":"1.1","#text":"b"}]}}}}}}).to_string()).unwrap();
        fs::write(edge_pkg.join("flows/d.json"), json!({"flowDataSet":{"modellingAndValidation":{"LCIMethod":{"typeOfDataSet":"Product flow"}}}}).to_string()).unwrap();
        fs::write(edge_pkg.join("processes/a.json"), json!({"processDataSet":{"processInformation":{"dataSetInformation":{"classificationInformation":{"common:classification":{"common:class":[{"@level":{},"@classId":"A","#text":"a"},{"@level":1,"@classId":"A1","#text":"b"}]}}}}}}).to_string()).unwrap();
        fs::write(
            edge_pkg.join("contacts/root-loc.json"),
            json!([{"@xml:lang":"en","#text":"ok"}]).to_string(),
        )
        .unwrap();
        let edge_res = run_validation_command(
            &s(&["run", "--input-dir", edge_pkg.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            &QueueRunner::new(vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true},{"ok":true},{"ok":true},{"ok":true}]}),
            ]),
            true,
        );
        assert_eq!(edge_res.exit_code, 1);

        // Close all remaining validation.rs branches to 100%.
        // Numeric referenceYear == 9999 vs non-9999.
        assert_eq!(
            collect_process_placeholder_issues(
                json!({"processDataSet":{"common:referenceYear": 9999, "other": 42}})
                    .as_object()
                    .unwrap()
            )
            .len(),
            1
        );
        // String unknown prose & empty @xml:lang & non-object commissioner & malformed annualSupply items.
        assert!(is_unknown_annual_supply_value(Some(&json!(
            "not specified"
        ))));
        assert!(parse_localized_entries(Some(&json!([{"@xml:lang":"   ","#text":"x"}]))).is_none());
        let mut p_req_edge = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([1, {"@xml:lang": "en"}, {"#text": "1 kg/year"}]),
            None,
            "Unit process, single operation",
        );
        p_req_edge["processDataSet"]["administrativeInformation"]["common:commissionerAndGoal"]["common:referenceToCommissioner"] =
            json!([1]);
        assert!(
            collect_process_required_field_issues(p_req_edge.as_object().unwrap(), false)
                .iter()
                .any(|i| i.code == "process_commissioner_invalid")
        );
        p_req_edge["processDataSet"]["administrativeInformation"]["common:commissionerAndGoal"]["common:referenceToCommissioner"] =
            json!([{"@type": "contact data set"}]);
        assert!(
            collect_process_required_field_issues(p_req_edge.as_object().unwrap(), false)
                .iter()
                .any(|i| i.code == "process_commissioner_invalid")
        );
        // semantic_context.flow_documents non-array.
        let sc_non_arr = semantic_context_from_input(
            json!({"semantic_context": {"flow_documents": 123}})
                .as_object()
                .unwrap(),
        );
        assert!(
            sc_non_arr
                .invalid_bindings
                .contains(&"semantic_context.flow_documents".to_string())
        );
        // finalize_allocation_semantics with interpretations + finalize_flow_reference_names incomplete coverage/docs + prevalidate_reference_documents edge cases.
        let (_, _, sem_with_interp) = finalize_allocation_semantics(
            proc_doc.as_object().unwrap(),
            &semantic_context_from_input(&Map::new()),
            &json!({"complete":true,"valid":true,"reference":{},"interpretations":[]}),
            &[],
            &[],
        );
        assert!(sem_with_interp.get("interpretations").is_some());
        let (_, _, fn_edge) = finalize_flow_reference_names(
            proc_doc.as_object().unwrap(),
            &json!({"complete": true, "coverage": [{}, {"uuid": 1}, {"uuid": f_id}, {"uuid": f_id, "version": 1}]}),
            &[
                json!({}),
                json!({"flowDataSet": 1}),
                json!({"flowDataSet": {}}),
                json!({"flowDataSet": {"flowInformation": {}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {}}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": 1}}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": f_id}}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": f_id}}, "administrativeInformation": {}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": f_id}}, "administrativeInformation": {"publicationAndOwnership": {}}}}),
                json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": f_id}}, "administrativeInformation": {"publicationAndOwnership": {"common:dataSetVersion": 1}}}}),
            ],
        );
        assert_eq!(fn_edge["status"], json!("passed"));
        let err_runner = || QueueRunner {
            queue: RefCell::new(vec![Err(AppError::cli("RUNNER_ERR", "boom", 1))]),
        };
        assert!(
            prevalidate_reference_documents(&[json!(1), fl.clone()], &dir, &env, &err_runner())
                .is_err()
        );
        assert!(
            prevalidate_reference_documents(
                &[json!(1), fl.clone()],
                &dir,
                &env,
                &QueueRunner::new(vec![
                    json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation": "validate_schema"})
                ]),
            )
            .unwrap()
            .is_empty()
        );
        // Triage validators & summary without triage key.
        assert!(validate_triage_flow_evidence(Some(&json!({"subject": {}})), "f").is_err());
        assert!(
            validate_normalized_triage_input(
                "flow",
                Some(
                    &json!({"subject": {"kind":"flow","id":f_id,"version":"01.00.000"}, "flow": {}})
                )
            )
            .is_err()
        );
        assert!(
            extract_tidas_triage_run_options(json!({"otherFlowUses": [{}]}).as_object().unwrap())
                .is_err()
        );
        assert!(validate_prior_triage_report("process", &json!({"contract": INVENTORY_TRIAGE_CONTRACT, "state": "pass", "findings": [], "subject": {}})).is_err());
        assert!(
            triage_command_summary(&json!({"a": 1}))
                .get("triage")
                .is_none()
        );

        // apply_dataset_validate_action remaining option/file/runner error paths.
        let mut v_err_res = CommandResult::new("dataset process validate");
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--checks", ""]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--checks", "bad"]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--inventory-triage", "--inventory-triage-input", ""]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-scope",
                    ""
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-bindings",
                    ""
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        let same_f = dir.join("same-io.json");
        fs::write(&same_f, json!({"normalized": {}}).to_string()).unwrap();
        let same_s = same_f.to_str().unwrap();
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--inventory-triage-input",
                    same_s,
                    "--output",
                    same_s
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--inventory-triage-input",
                    dir.join("no-such.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--inventory-triage", "--inventory-triage-input", same_s]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--reference-documents", ""]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--reference-documents", same_s, "--output", same_s]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--reference-documents",
                    dir.join("no-such.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        let bad_ref_opt = dir.join("bad-ref-opt.json");
        fs::write(
            &bad_ref_opt,
            json!({"documents": [], "activity": "bad"}).to_string(),
        )
        .unwrap();
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--inventory-triage",
                    "--reference-documents",
                    bad_ref_opt.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        let mut comp_proc = proc_doc.clone();
        comp_proc["flowDataSet"] = json!({});
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--elementary-directions"]),
                &comp_proc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        let bad_env_ref = dir.join("bad-env-ref.json");
        fs::write(&bad_env_ref, json!({"documents": [{}]}).to_string()).unwrap();
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--reference-documents",
                    bad_env_ref.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        let elem_out = dir.join("elem-out.json");
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-scope",
                    same_s,
                    "--output",
                    same_s
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-scope",
                    dir.join("no-such.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-scope",
                    same_s,
                    "--output",
                    elem_out.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-bindings",
                    same_s,
                    "--output",
                    same_s
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-bindings",
                    dir.join("no-such.json").to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[
                    "--elementary-directions",
                    "--elementary-direction-bindings",
                    same_s,
                    "--output",
                    elem_out.to_str().unwrap()
                ]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &QueueRunner::new(vec![]),
                &mut v_err_res
            )
            .is_err()
        );
        // Runner failures in validate (prevalidate, business bundle, flow refs, schema-only) + elem error + annual overlap filter.
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--reference-documents", refs_ok.to_str().unwrap()]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &err_runner(),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&[]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &err_runner(),
                &mut v_err_res
            )
            .is_err()
        );
        assert!(apply_dataset_validate_action("process", &parse_val(&["--reference-documents", refs_ok.to_str().unwrap()]), &proc_doc, &dir, &env, &mut empty_stdin, &QueueRunner { queue: RefCell::new(vec![
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":false},{"ok":true},{"ok":true}]}))),
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}))),
            Err(AppError::cli("E","e",1)),
        ]) }, &mut v_err_res).is_err());
        assert!(
            apply_dataset_validate_action(
                "process",
                &parse_val(&["--checks", "schema"]),
                &proc_doc,
                &dir,
                &env,
                &mut empty_stdin,
                &err_runner(),
                &mut v_err_res
            )
            .is_err()
        );
        // Validate with explicit missing-data-sentinel so both required_issues & annual.issues emit matching code+path.
        let p_sentinel = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"en","#text":"9999 missing-data-sentinel/year"}]),
            None,
            "Unit process, single operation",
        );
        let _ = apply_dataset_validate_action("process", &parse_val(&[]), &p_sentinel, &dir, &env, &mut empty_stdin, &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]})]), &mut v_err_res).unwrap();

        // Recursive dir / reference json read error / admit remaining branches.
        assert!(read_admit_reference_json_file(&dir).is_err());
        let nested_dir = dir.join("nested-admit");
        fs::create_dir_all(nested_dir.join("sub")).unwrap();
        fs::write(nested_dir.join("ignore.txt"), "x").unwrap();
        fs::write(nested_dir.join("sub/p.json"), proc_doc.to_string()).unwrap();
        assert_eq!(
            collect_json_files_recursive(&nested_dir, "E")
                .unwrap()
                .len(),
            1
        );
        let bad_ref_jsonl = dir.join("bad-ref.jsonl");
        fs::write(&bad_ref_jsonl, "{\n").unwrap();
        assert!(load_admit_reference_documents(&bad_ref_jsonl).is_err());
        assert!(load_admit_reference_documents(&dir.join("no-ref")).is_err());

        let mut a_err_res = CommandResult::new("dataset process admit");
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[
                    "--input",
                    one_p.to_str().unwrap(),
                    "--reference-documents",
                    ""
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[
                    "--input",
                    one_p.to_str().unwrap(),
                    "--output",
                    one_p.to_str().unwrap()
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[
                    "--input",
                    one_p.to_str().unwrap(),
                    "--reference-documents",
                    refs_ok.to_str().unwrap(),
                    "--output",
                    refs_ok.to_str().unwrap()
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[
                    "--input",
                    one_p.to_str().unwrap(),
                    "--reference-documents",
                    dir.join("no-ref").to_str().unwrap()
                ]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        let bad_json_admit = dir.join("bad-admit.json");
        fs::write(&bad_json_admit, "{").unwrap();
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&["--input", bad_json_admit.to_str().unwrap()]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                &mut a_err_res
            )
            .is_err()
        );
        // Runner failures in admit: prevalidate, shared bundle, shared flow_refs, custom bundle, custom flow_refs.
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&[
                    "--input",
                    one_p.to_str().unwrap(),
                    "--reference-documents",
                    refs_ok.to_str().unwrap()
                ]),
                &dir,
                &env,
                &err_runner(),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_admit_action(
                &parse_admit(&["--input", one_p.to_str().unwrap()]),
                &dir,
                &env,
                &err_runner(),
                &mut a_err_res
            )
            .is_err()
        );
        assert!(apply_dataset_process_admit_action(&parse_admit(&["--input", one_p.to_str().unwrap(), "--reference-documents", refs_ok.to_str().unwrap()]), &dir, &env, &QueueRunner { queue: RefCell::new(vec![
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":false},{"ok":true},{"ok":true}]}))),
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}))),
            Err(AppError::cli("E","e",1)),
        ]) }, &mut a_err_res).is_err());
        let mut p_custom_sc = proc_doc.clone();
        p_custom_sc["semantic_context"] = json!({"flow_documents": [fl]});
        let custom_sc_f = dir.join("custom-sc.json");
        fs::write(&custom_sc_f, p_custom_sc.to_string()).unwrap();
        assert!(apply_dataset_process_admit_action(&parse_admit(&["--input", custom_sc_f.to_str().unwrap()]), &dir, &env, &QueueRunner { queue: RefCell::new(vec![
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true}]}))),
            Err(AppError::cli("E","e",1)),
        ]) }, &mut a_err_res).is_err());
        assert!(apply_dataset_process_admit_action(&parse_admit(&["--input", custom_sc_f.to_str().unwrap()]), &dir, &env, &QueueRunner { queue: RefCell::new(vec![
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":false}]}))),
            Ok(wrap_analysis(json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry]}))),
            Err(AppError::cli("E","e",1)),
        ]) }, &mut a_err_res).is_err());
        // Admit with non-annual authoring issue (missing commissioner) + annual issue overlap + passed projected annual volume.
        let mut p_auth_err = p_sentinel.clone();
        p_auth_err["processDataSet"]["administrativeInformation"]["common:commissionerAndGoal"]
            .as_object_mut()
            .unwrap()
            .remove("common:referenceToCommissioner");
        let auth_err_f = dir.join("auth-err.json");
        fs::write(&auth_err_f, json!([p_auth_err, p_proj]).to_string()).unwrap();
        let mut a_auth_res = CommandResult::new("dataset process admit");
        let a_auth_rep = apply_dataset_process_admit_action(
            &parse_admit(&["--input", auth_err_f.to_str().unwrap(), "--reference-documents", refs_ok.to_str().unwrap()]),
            &dir,
            &env,
            &QueueRunner::new(vec![
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true}]}),
                json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_document_bundle", "results": [ok_bundle_entry, ok_bundle_entry]}),
            ]),
            &mut a_auth_res,
        ).unwrap();
        assert_eq!(a_auth_rep["status"], json!("failed"));

        // validation run remaining branches: --engine auto, valid process/source classifications, no class array, @xml:lang without #text, runner error.
        let valid_pkg = dir.join("valid-pkg");
        fs::create_dir_all(valid_pkg.join("processes")).unwrap();
        fs::create_dir_all(valid_pkg.join("sources")).unwrap();
        fs::create_dir_all(valid_pkg.join("contacts")).unwrap();
        fs::write(
            valid_pkg.join("processes/01-ok.json"),
            json!({
                "processDataSet": {
                    "processInformation": { "dataSetInformation": { "classificationInformation": {
                        "common:classification": { "common:class": [
                            {"@level": "0", "@classId": "A", "#text": "a"},
                            {"@level": "1", "@classId": "01", "#text": "b"},
                            {"@level": "2", "@classId": "011", "#text": "c"}
                        ] }
                    } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            valid_pkg.join("processes/02-empty.json"),
            json!({"processDataSet":{}}).to_string(),
        )
        .unwrap();
        fs::write(
            valid_pkg.join("sources/01-ok.json"),
            json!({
                "sourceDataSet": {
                    "sourceInformation": { "dataSetInformation": { "classificationInformation": {
                        "common:classification": { "common:class": [
                            {"@level": "0", "@classId": "1", "#text": "a"},
                            {"@level": "1", "@classId": "1.1", "#text": "b"}
                        ] }
                    } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            valid_pkg.join("contacts/01-notext.json"),
            json!({"contactDataSet":{"a":{"@xml:lang":"en"}}}).to_string(),
        )
        .unwrap();
        assert_eq!(
            run_validation_command(
                &s(&["run", "--input-dir", valid_pkg.to_str().unwrap(), "--engine", "auto", "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![json!({"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation":"validate_schema", "results": [{"ok":true},{"ok":true},{"ok":true},{"ok":true}]})]),
                true,
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_validation_command(
                &s(&[
                    "run",
                    "--input-dir",
                    valid_pkg.to_str().unwrap(),
                    "--engine",
                    "auto",
                    "--json"
                ]),
                &dir,
                &env,
                &err_runner(),
                true,
            )
            .exit_code,
            1
        );

        // Regression tests for Codex P1 #4, #7, #8:
        // Fullwidth Unicode digits do not panic decimal_identity / annual volume.
        assert_eq!(decimal_identity("１０００"), None);
        let p_fullwidth = sample_process(
            p_id,
            "01.00.000",
            f_id,
            json!([{"@xml:lang":"zh","#text":"１０００ kg/年"}]),
            None,
            "Unit process, single operation",
        );
        assert_eq!(
            analyze_process_annual_volume(
                p_fullwidth.as_object().unwrap(),
                &[],
                &BTreeMap::new(),
                false
            )
            .status,
            "failed"
        );
        // Strict directory listing error propagation, root/category symlink rejection & metadata error propagation.
        assert!(classify_symlink_meta(Err(std::io::Error::other("io")), &dir, "E", 2).is_err());
        assert!(parse_strict_dir_listing(&dir, Err(std::io::Error::other("io")), "E", 2).is_err());
        assert!(
            parse_strict_dir_listing(&dir, Ok(vec![Err(std::io::Error::other("entry"))]), "E", 2)
                .is_err()
        );
        assert!(
            parse_strict_dir_listing(
                &dir,
                Ok(vec![Ok((
                    "a".to_string(),
                    dir.join("a"),
                    Err(std::io::Error::other("ft"))
                ))]),
                "E",
                2
            )
            .is_err()
        );
        let rd_err = |_: &Path| Err(AppError::cli("INPUT_READ_FAILED", "denied", 2));
        assert!(
            collect_json_files_with(
                &nested_dir,
                "E",
                &|_| Err(AppError::cli("INPUT_READ_FAILED", "meta", 2)),
                &rd_err,
            )
            .is_err()
        );
        assert!(
            collect_json_files_with(&nested_dir, "E", &|_| Ok(PathKind::Symlink), &rd_err).is_err()
        );
        assert!(
            collect_json_files_with(&nested_dir, "E", &|_| Ok(PathKind::Dir), &rd_err).is_err()
        );
        let skipped_symlink =
            collect_json_files_with(&nested_dir, "E", &|_| Ok(PathKind::Dir), &|d| {
                Ok(vec![
                    StrictDirEntry {
                        name: "link".to_string(),
                        path: d.join("link"),
                        is_dir: false,
                        is_file: false,
                        is_symlink: true,
                    },
                    StrictDirEntry {
                        name: "ok.json".to_string(),
                        path: d.join("ok.json"),
                        is_dir: false,
                        is_file: true,
                        is_symlink: false,
                    },
                ])
            })
            .unwrap();
        assert_eq!(skipped_symlink.len(), 1);
        assert_eq!(
            run_validation_command_with(
                &s(&["run", "--input-dir", valid_pkg.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true,
                &|_| Err(AppError::cli("VALIDATION_IO_FAILED", "meta", 1)),
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_validation_command_with(
                &s(&["run", "--input-dir", valid_pkg.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true,
                &|p| {
                    if p == valid_pkg {
                        Ok(PathKind::Dir)
                    } else {
                        Ok(PathKind::Symlink)
                    }
                },
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_validation_command_with(
                &s(&["run", "--input-dir", valid_pkg.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                &QueueRunner::new(vec![]),
                true,
                &|p| {
                    if p == valid_pkg {
                        Ok(PathKind::Dir)
                    } else {
                        Err(AppError::cli("VALIDATION_IO_FAILED", "cat-meta", 1))
                    }
                },
            )
            .exit_code,
            1
        );
        #[cfg(unix)]
        {
            let sym_root = dir.join("sym-root");
            std::os::unix::fs::symlink(&nested_dir, &sym_root).unwrap();
            assert!(
                inspect_path_os(&sym_root, "INPUT_READ_FAILED", 2).unwrap() == PathKind::Symlink
            );
            assert!(collect_json_files_recursive(&sym_root, "E").is_err());
        }
        // Malformed admission reference JSON returns INPUT_INVALID_JSON.
        let bad_ref_json = dir.join("bad-ref-code.json");
        fs::write(&bad_ref_json, "{").unwrap();
        assert_eq!(
            read_admit_reference_json_file(&bad_ref_json)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );

        // Online validate --checks references + business,references + annual evidence + flow name lookup failures.
        let flow_uuid = "11111111-1111-4111-8111-111111111111";
        let fp_uuid = "22222222-2222-4222-8222-222222222222";
        let ug_uuid = "33333333-3333-4333-8333-333333333333";
        let proc_uuid = "44444444-4444-4444-8444-444444444444";
        let make_proc_annual = |annual_txt: &str,
                                flow_ref: Value,
                                qref_type: &str,
                                extra_ex: bool| {
            let mut exs = vec![json!({
                "@dataSetInternalID": "0",
                "exchangeDirection": "Output",
                "meanAmount": "1",
                "referenceToFlowDataSet": flow_ref,
            })];
            if extra_ex {
                exs.push(json!({
                    "@dataSetInternalID": "0",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "referenceToFlowDataSet": flow_ref,
                }));
            }
            json!({
                "processDataSet": {
                    "processInformation": {
                        "dataSetInformation": {
                            "common:UUID": proc_uuid,
                            "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                        },
                        "quantitativeReference": { "@type": qref_type, "referenceToReferenceFlow": "0" }
                    },
                    "modellingAndValidation": {
                        "dataSourcesTreatmentAndRepresentativeness": {
                            "annualSupplyOrProductionVolume": [{ "@xml:lang": "en", "#text": annual_txt }]
                        }
                    },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                    "exchanges": { "exchange": exs }
                }
            })
        };
        let valid_flow_ref = json!({
            "@type": "flow data set",
            "@refObjectId": flow_uuid,
            "@version": "01.00.000"
        });
        let annual_proc = make_proc_annual(
            "1000 kg",
            valid_flow_ref.clone(),
            "Reference flow(s)",
            false,
        );
        let flow_doc_full = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": flow_uuid,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": {
                    "flowProperty": [{
                        "@dataSetInternalID": "0",
                        "meanValue": "1",
                        "referenceToFlowPropertyDataSet": {
                            "@type": "flow property data set",
                            "@refObjectId": fp_uuid,
                            "@version": "01.00.000"
                        }
                    }]
                }
            }
        });
        let flow_doc_dup_fp = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": flow_uuid },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": { "flowProperty": [] }
            }
        });
        let fp_doc_full = json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": fp_uuid },
                    "quantitativeReference": {
                        "referenceToReferenceUnitGroup": {
                            "@type": "unit group data set",
                            "@refObjectId": ug_uuid,
                            "@version": "01.00.000"
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let ug_doc_full = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": { "dataSetInformation": { "common:UUID": ug_uuid } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "units": { "unit": [{ "@dataSetInternalID": "0", "name": "kg", "meanValue": "1" }] }
            }
        });

        assert!(annual_projection_required(annual_proc.as_object().unwrap()));
        assert!(!annual_projection_required(
            make_proc_annual(
                "1000 kg/year",
                valid_flow_ref.clone(),
                "Reference flow(s)",
                false
            )
            .as_object()
            .unwrap()
        ));
        assert!(
            next_needed_annual_reference(json!({"processDataSet": {}}).as_object().unwrap(), &[])
                .is_none()
        );
        assert!(next_needed_annual_reference(
            json!({
                "processDataSet": {
                    "processInformation": {
                        "quantitativeReference": { "@type": "Reference flow(s)", "referenceToReferenceFlow": 1 }
                    }
                }
            })
            .as_object()
            .unwrap(),
            &[]
        )
        .is_none());
        assert!(
            next_needed_annual_reference(
                make_proc_annual("1000 kg", Value::Null, "Reference flow(s)", false)
                    .as_object()
                    .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual("1000 kg", json!(1), "Reference flow(s)", false)
                    .as_object()
                    .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual(
                    "1000 kg",
                    json!({"@type":"flow data set"}),
                    "Reference flow(s)",
                    false
                )
                .as_object()
                .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual(
                    "1000 kg",
                    json!({"@type":"flow data set","@refObjectId":flow_uuid}),
                    "Reference flow(s)",
                    false
                )
                .as_object()
                .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(next_needed_annual_reference(
            annual_proc.as_object().unwrap(),
            &[json!({
                "flowDataSet": {
                    "flowInformation": { "dataSetInformation": { "common:UUID": flow_uuid } },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
                }
            })]
        )
        .is_none());
        assert!(next_needed_annual_reference(
            annual_proc.as_object().unwrap(),
            &[json!({
                "flowDataSet": {
                    "flowInformation": {
                        "dataSetInformation": { "common:UUID": flow_uuid },
                        "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                    },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                    "flowProperties": { "flowProperty": [{ "@dataSetInternalID": "0" }] }
                }
            })]
        )
        .is_none());
        assert!(next_needed_annual_reference(
            annual_proc.as_object().unwrap(),
            &[
                flow_doc_full.clone(),
                json!({
                    "flowPropertyDataSet": {
                        "flowPropertiesInformation": { "dataSetInformation": { "common:UUID": fp_uuid } },
                        "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
                    }
                })
            ]
        )
        .is_none());
        assert!(
            next_needed_annual_reference(
                make_proc_annual("1000 kg", valid_flow_ref.clone(), "Other", false)
                    .as_object()
                    .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual("1000 kg", valid_flow_ref.clone(), "Reference flow(s)", true)
                    .as_object()
                    .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual(
                    "1000 kg",
                    json!({"@type":"wrong","@refObjectId":flow_uuid,"@version":"01.00.000"}),
                    "Reference flow(s)",
                    false
                )
                .as_object()
                .unwrap(),
                &[]
            )
            .is_none()
        );
        assert!(
            next_needed_annual_reference(
                make_proc_annual(
                    "1000 kg",
                    json!({"@type":"flow data set","@refObjectId":"bad","@version":"01.00.000"}),
                    "Reference flow(s)",
                    false
                )
                .as_object()
                .unwrap(),
                &[]
            )
            .is_none()
        );
        assert_eq!(
            next_needed_annual_reference(annual_proc.as_object().unwrap(), &[]),
            Some((
                "flow".to_string(),
                flow_uuid.to_string(),
                "01.00.000".to_string()
            ))
        );
        assert!(
            next_needed_annual_reference(annual_proc.as_object().unwrap(), &[flow_doc_dup_fp])
                .is_none()
        );
        assert_eq!(
            next_needed_annual_reference(
                annual_proc.as_object().unwrap(),
                std::slice::from_ref(&flow_doc_full)
            ),
            Some((
                "flowproperty".to_string(),
                fp_uuid.to_string(),
                "01.00.000".to_string()
            ))
        );
        assert_eq!(
            next_needed_annual_reference(
                annual_proc.as_object().unwrap(),
                &[flow_doc_full.clone(), fp_doc_full.clone()]
            ),
            Some((
                "unitgroup".to_string(),
                ug_uuid.to_string(),
                "01.00.000".to_string()
            ))
        );
        assert!(
            next_needed_annual_reference(
                annual_proc.as_object().unwrap(),
                &[
                    flow_doc_full.clone(),
                    fp_doc_full.clone(),
                    ug_doc_full.clone()
                ]
            )
            .is_none()
        );

        struct ValHttp(
            std::cell::RefCell<Vec<Result<crate::supabase_http::RawHttpResponse, AppError>>>,
        );
        impl crate::supabase_http::HttpTransport for ValHttp {
            fn request_raw(
                &self,
                _m: &str,
                _u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: crate::supabase_http::HttpRequestOptions,
            ) -> Result<crate::supabase_http::RawHttpResponse, AppError> {
                self.0.borrow_mut().remove(0)
            }
        }
        let ok_json = |val: Value| {
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: serde_json::to_vec(&val).unwrap(),
            })
        };
        let auth_ok = || {
            ok_json(json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "role": "authenticated",
                "email": "alice@example.com"
            }))
        };
        let mut online_env = env.clone();
        online_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://127.0.0.1:54321/functions/v1".to_string(),
        );
        online_env.insert(
            "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
            "pk_test".to_string(),
        );
        online_env.insert(
            "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig123456".to_string(),
        );
        let probe_unres = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {
                "complete": false,
                "validationIssues": [
                    {
                        "code": "flow_reference_unresolved",
                        "severity": "warning",
                        "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                        "params": { "uuid": flow_uuid, "version": "01.00.000" },
                        "message": "unresolved"
                    },
                    {
                        "code": "flow_reference_unresolved",
                        "severity": "warning",
                        "path": "processDataSet.exchanges.exchange.1.referenceToFlowDataSet",
                        "params": { "uuid": "99999999-9999-4999-8999-999999999999", "version": "01.00.000" },
                        "message": "other"
                    }
                ],
                "coverage": [
                    {
                        "status": "resolved",
                        "uuid": flow_uuid,
                        "version": "01.00.000",
                        "path": "processDataSet.exchanges.exchange.1.referenceToFlowDataSet"
                    },
                    {
                        "status": "unresolved",
                        "uuid": flow_uuid,
                        "version": "01.00.000",
                        "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet"
                    }
                ]
            }
        });
        let probe_passed = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": { "complete": true, "validationIssues": [], "coverage": [] }
        });
        let ok_range = |val: Value| {
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([
                    ("content-type".to_string(), "application/json".to_string()),
                    ("content-range".to_string(), "0-0/1".to_string()),
                ]),
                body: serde_json::to_vec(&val).unwrap(),
            })
        };
        let ref_docs_file = dir.join("online-refs.json");
        fs::write(
            &ref_docs_file,
            json!({ "documents": [flow_doc_full.clone(), ug_doc_full.clone()] }).to_string(),
        )
        .unwrap();
        let parse_v = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &[
                    "checks",
                    "reference-documents",
                    "inventory-triage",
                    "inventory-triage-input",
                    "elementary-directions",
                    "elementary-direction-scope",
                    "elementary-direction-bindings",
                    "output",
                ],
                &["inventory-triage", "elementary-directions"],
                &[],
                "err",
            )
            .unwrap()
        };
        let mut empty_in = std::io::Cursor::new(Vec::<u8>::new());
        // 1) Process business,references with annual evidence remote fetch (flow + flowproperty + unitgroup) and passed references.
        let mut loc1 = CommandResult::new("dataset process validate");
        let http1 = ValHttp(std::cell::RefCell::new(vec![
            // read_exact_flow_name_evidence_remote -> flow found (json_ordered)
            auth_ok(),
            ok_json(
                json!([{ "id": flow_uuid, "version": "01.00.000", "json_ordered": flow_doc_full }]),
            ),
            // fetch_process_annual_evidence_remote -> flow, flowproperty, unitgroup
            auth_ok(),
            ok_range(
                json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100, "json": flow_doc_full }]),
            ),
            ok_range(
                json!([{ "id": fp_uuid, "version": "01.00.000", "state_code": 100, "json": fp_doc_full }]),
            ),
            ok_range(
                json!([{ "id": ug_uuid, "version": "01.00.000", "state_code": 100, "json": ug_doc_full }]),
            ),
            // check_dataset_references -> root process (exact+latest) + flow (exact+latest)
            auth_ok(),
            ok_range(json!([{ "id": proc_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": proc_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
        ]));
        let pre_ok = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_schema",
            "results": [
                { "ok": true, "issues": [] },
                { "ok": true, "issues": [] },
                { "ok": true, "issues": [] }
            ]
        });
        let main_bundle_ok = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_document_bundle",
            "results": [{
                "schema": { "ok": true, "issues": [] },
                "processSemantics": { "status": "passed", "issues": [] },
                "processFlowReferences": { "status": "passed", "issues": [], "coverage": [] }
            }]
        });
        let runner1 = QueueRunner::new(vec![
            probe_unres.clone(),
            probe_passed.clone(),
            pre_ok,
            main_bundle_ok,
            probe_passed.clone(),
        ]);
        let r1 = apply_dataset_validate_action_with_http(
            "process",
            &parse_v(&[
                "--checks",
                "business,references",
                "--reference-documents",
                ref_docs_file.to_str().unwrap(),
            ]),
            &annual_proc,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &runner1,
            &http1,
            &mut loc1,
        );
        assert!(r1.is_ok(), "r1={r1:?}");

        // 2) Process references-only with unresolved flow name (remote returns []) -> status="incomplete".
        let mut loc2 = CommandResult::new("dataset process validate");
        let http2 = ValHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_json(json!([])),
            auth_ok(),
            ok_range(json!([{ "id": proc_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": proc_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
        ]));
        let runner2 = QueueRunner::new(vec![probe_unres.clone(), probe_unres.clone()]);
        let r2 = apply_dataset_validate_action_with_http(
            "process",
            &parse_v(&["--checks", "references"]),
            &annual_proc,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &runner2,
            &http2,
            &mut loc2,
        )
        .unwrap();
        assert_eq!(r2["status"], json!("incomplete"));

        // 3) Process references-only with blocked remote verification -> status="failed".
        let mut loc3 = CommandResult::new("dataset process validate");
        let http3 = ValHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_json(
                json!([{ "id": flow_uuid, "version": "01.00.000", "json_ordered": flow_doc_full }]),
            ),
            auth_ok(),
            ok_json(json!([])),
            ok_json(json!([])),
            ok_json(json!([])),
            ok_json(json!([])),
        ]));
        let runner3 = QueueRunner::new(vec![probe_unres.clone(), probe_passed.clone()]);
        let r3 = apply_dataset_validate_action_with_http(
            "process",
            &parse_v(&["--checks", "references"]),
            &annual_proc,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &runner3,
            &http3,
            &mut loc3,
        )
        .unwrap();
        assert_eq!(r3["status"], json!("failed"));

        // 4) Non-process dataset (flow) references-only -> passed (skips process flow-name block).
        let mut loc4 = CommandResult::new("dataset flow validate");
        let http4 = ValHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": flow_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": fp_uuid, "version": "01.00.000", "state_code": 100 }])),
            ok_range(json!([{ "id": fp_uuid, "version": "01.00.000", "state_code": 100 }])),
        ]));
        let r4 = apply_dataset_validate_action_with_http(
            "flow",
            &parse_v(&["--checks", "references"]),
            &flow_doc_full,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &QueueRunner::new(vec![]),
            &http4,
            &mut loc4,
        )
        .unwrap();
        assert_eq!(r4["status"], json!("passed"));

        // 5) Online flow-name lookup failure (500 + serviceCode) returns PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED.
        let mut loc5 = CommandResult::new("dataset process validate");
        let http5 = ValHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
        ]));
        let runner5 = QueueRunner::new(vec![probe_unres.clone(), probe_unres.clone()]);
        let err5 = apply_dataset_validate_action_with_http(
            "process",
            &parse_v(&["--checks", "references"]),
            &annual_proc,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &runner5,
            &http5,
            &mut loc5,
        )
        .unwrap_err();
        assert_eq!(err5.code, "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED");

        // 6) Offline guard on --checks references (flow + process) + error propagation branches
        // (probe error, failure-report error, post-fetch error, annual evidence error, non-object remote flow,
        // supplied flow without UUID, missing coverage key, transport failure without httpStatus/serviceCode).
        let mut loc6 = CommandResult::new("dataset flow validate");
        assert_eq!(
            apply_dataset_validate_action_with_http(
                "flow",
                &parse_v(&["--checks", "references"]),
                &flow_doc_full,
                &dir,
                &online_env,
                true,
                &mut empty_in,
                &QueueRunner::new(vec![]),
                &ValHttp(std::cell::RefCell::new(vec![])),
                &mut loc6,
            )
            .unwrap_err()
            .code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );
        // Process offline guard on read_exact_flow_name_evidence_remote.
        assert_eq!(
            apply_dataset_validate_action_with_http(
                "process",
                &parse_v(&["--checks", "references"]),
                &annual_proc,
                &dir,
                &online_env,
                true,
                &mut empty_in,
                &QueueRunner::new(vec![probe_unres.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );
        // Probe analysis failure + failure-report analysis failure + post-fetch analysis failure.
        let err_runner = |items: Vec<Result<TidasProcessOutput, AppError>>| QueueRunner {
            queue: RefCell::new(items),
        };
        assert!(
            apply_dataset_validate_action_with_http(
                "process",
                &parse_v(&["--checks", "references"]),
                &annual_proc,
                &dir,
                &online_env,
                false,
                &mut empty_in,
                &err_runner(vec![Err(AppError::cli("TIDAS_ERR", "probe", 1))]),
                &ValHttp(std::cell::RefCell::new(vec![])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_validate_action_with_http(
                "process",
                &parse_v(&["--checks", "references"]),
                &annual_proc,
                &dir,
                &online_env,
                false,
                &mut empty_in,
                &err_runner(vec![
                    Ok(wrap_analysis(probe_unres.clone())),
                    Err(AppError::cli("TIDAS_ERR", "failrep", 1)),
                ]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    Err(AppError::cli("NET", "boom", 1)),
                ])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        // Transport failure (http_status: None, service_code: None) -> PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED.
        assert_eq!(
            apply_dataset_validate_action_with_http(
                "process",
                &parse_v(&["--checks", "references"]),
                &annual_proc,
                &dir,
                &online_env,
                false,
                &mut empty_in,
                &QueueRunner::new(vec![probe_unres.clone(), probe_unres.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    Err(AppError::cli("NET", "boom", 1)),
                ])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"
        );
        // Post-fetch analysis error + non-object remote flow + supplied flow filtering.
        let post_err = apply_dataset_validate_action_with_http(
            "process",
            &parse_v(&[
                "--checks",
                "business,references",
                "--reference-documents",
                ref_docs_file.to_str().unwrap(),
            ]),
            &annual_proc,
            &dir,
            &online_env,
            false,
            &mut empty_in,
            &err_runner(vec![
                Ok(wrap_analysis(probe_unres.clone())),
                Err(AppError::cli("TIDAS_ERR", "post", 1)),
            ]),
            &ValHttp(std::cell::RefCell::new(vec![
                auth_ok(),
                ok_json(json!([{"id": flow_uuid, "version": "01.00.000"}])),
            ])),
            &mut CommandResult::new("x"),
        )
        .unwrap_err();
        assert_eq!(post_err.code, "TIDAS_ERR");
        // Missing coverage array + annual evidence failure on business,references.
        let no_cov = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": { "complete": true, "validationIssues": [] }
        });
        assert!(
            apply_dataset_validate_action_with_http(
                "process",
                &parse_v(&["--checks", "business,references"]),
                &annual_proc,
                &dir,
                &online_env,
                false,
                &mut empty_in,
                &QueueRunner::new(vec![no_cov.clone(), probe_passed.clone()]),
                &ValHttp(std::cell::RefCell::new(
                    vec![auth_ok(), ok_json(json!([])),]
                )),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );

        // Cover write-admission helpers: assert_flow_reference_property_write_admission,
        // assert_process_flow_name_write_admission, assert_process_allocation_write_admission,
        // and qualify_dataset_write.
        let raw_http = |status: u16, body: &str| {
            Ok(crate::supabase_http::RawHttpResponse {
                status,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: body.as_bytes().to_vec(),
            })
        };
        let valid_flow_obj = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": flow_uuid },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "flowProperties": {
                    "flowProperty": [{
                        "@dataSetInternalID": "0",
                        "referenceToFlowPropertyDataSet": {
                            "@type": "flow property data set",
                            "@refObjectId": "93a60a56-a3c8-11da-a746-0800200b9a66",
                            "@version": "01.00.000"
                        },
                        "meanValue": "1"
                    }]
                }
            }
        });
        assert!(
            assert_flow_reference_property_write_admission(valid_flow_obj.as_object().unwrap())
                .is_ok()
        );
        let bad_flow_prop = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": flow_uuid },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "99" }
                },
                "flowProperties": { "flowProperty": [] }
            }
        });
        assert_eq!(
            assert_flow_reference_property_write_admission(bad_flow_prop.as_object().unwrap())
                .unwrap_err()
                .code,
            "FLOW_REFERENCE_PROPERTY_INVALID"
        );

        // assert_process_flow_name_write_admission: pass, lookup failure, mismatch blocked, probe/remote errors
        let flow_doc_ok = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": flow_uuid,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let proc_simple = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": "11111111-1111-4111-8111-111111111111" },
                    "quantitativeReference": { "referenceToReferenceFlow": "0" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "exchanges": {
                    "exchange": [
                        {
                            "@dataSetInternalID": "0",
                            "referenceToFlowDataSet": {
                                "@type": "flow data set",
                                "@refObjectId": flow_uuid,
                                "@version": "01.00.000"
                            },
                            "allocations": {
                                "allocation": [
                                    { "@internalReferenceToCoProduct": "0", "@allocatedFraction": "100" },
                                    { "@internalReferenceToCoProduct": 0, "@allocatedFraction": "0" }
                                ]
                            }
                        },
                        { "@dataSetInternalID": 9 },
                        {}
                    ]
                }
            }
        });
        let fn_ok = assert_process_flow_name_write_admission(
            &proc_simple,
            std::slice::from_ref(&flow_doc_ok),
            &dir,
            &online_env,
            false,
            &QueueRunner::new(vec![probe_unres.clone(), probe_passed.clone()]),
            &ValHttp(std::cell::RefCell::new(vec![
                auth_ok(),
                ok_json(
                    json!([{"id": flow_uuid, "version": "01.00.000", "json_ordered": flow_doc_ok}]),
                ),
            ])),
        )
        .unwrap();
        assert_eq!(fn_ok.len(), 1);
        let probe_fail_issue = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {
                "complete": false,
                "coverage": [],
                "validationIssues": [{
                    "code": "flow_reference_unresolved",
                    "severity": "error",
                    "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                    "message": "Unresolved",
                    "params": { "uuid": flow_uuid, "version": "01.00.000" }
                }]
            }
        });
        assert_eq!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![probe_unres.clone(), probe_fail_issue.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    raw_http(500, r#"{"code":"57014"}"#),
                    raw_http(500, r#"{"code":"57014"}"#),
                    raw_http(500, r#"{"code":"57014"}"#),
                ])),
            )
            .unwrap_err()
            .code,
            "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"
        );
        assert_eq!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![probe_passed.clone(), probe_fail_issue.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .unwrap_err()
            .code,
            "PROCESS_FLOW_NAME_ADMISSION_BLOCKED"
        );
        assert!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &err_runner(vec![Err(AppError::cli("PROBE_ERR", "x", 1))]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );
        assert!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                true,
                &QueueRunner::new(vec![probe_unres.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );
        assert!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &err_runner(vec![
                    Ok(wrap_analysis(probe_unres.clone())),
                    Err(AppError::cli("FAIL_POST", "x", 1)),
                ]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    raw_http(500, r#"{"code":"57014"}"#),
                    raw_http(500, r#"{"code":"57014"}"#),
                    raw_http(500, r#"{"code":"57014"}"#),
                ])),
            )
            .is_err()
        );
        assert!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &err_runner(vec![
                    Ok(wrap_analysis(probe_passed.clone())),
                    Err(AppError::cli("OK_POST", "x", 1)),
                ]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );

        // assert_process_allocation_write_admission: unresolved, stale, pass, blocked, runner errors
        assert_eq!(
            assert_process_allocation_write_admission(
                &proc_simple,
                None,
                &[],
                &dir,
                &online_env,
                &QueueRunner::new(vec![]),
            )
            .unwrap_err()
            .code,
            "PROCESS_ALLOCATION_WRITE_EVIDENCE_UNRESOLVED"
        );
        let stale_extra = json!({
            "semantic_context": {
                "flow_documents": [{
                    "flowDataSet": {
                        "flowInformation": {
                            "dataSetInformation": {
                                "common:UUID": flow_uuid,
                                "name": { "baseName": [{ "@xml:lang": "en", "#text": "Different" }] }
                            }
                        },
                        "administrativeInformation": {
                            "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                        }
                    }
                }]
            }
        });
        assert_eq!(
            assert_process_allocation_write_admission(
                &proc_simple,
                stale_extra.as_object(),
                std::slice::from_ref(&flow_doc_ok),
                &dir,
                &online_env,
                &QueueRunner::new(vec![]),
            )
            .unwrap_err()
            .code,
            "PROCESS_ALLOCATION_WRITE_EVIDENCE_STALE"
        );
        let sem_pass = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_semantics",
            "result": { "validationIssues": [], "complete": true, "valid": true }
        });
        let sem_fail = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_semantics",
            "result": {
                "validationIssues": [{
                    "code": "allocation_error",
                    "severity": "error",
                    "path": "processDataSet.exchanges",
                    "message": "bad alloc"
                }],
                "complete": true
            }
        });
        let schema_ok = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_schema",
            "results": [{ "ok": true, "issues": [] }]
        });
        let bundle_ok = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_document_bundle",
            "results": [{ "schema": { "ok": true, "issues": [] } }]
        });
        let fresh_extra = json!({ "semantic_context": { "flow_documents": [flow_doc_ok] } });
        assert!(
            assert_process_allocation_write_admission(
                &proc_simple,
                fresh_extra.as_object(),
                std::slice::from_ref(&flow_doc_ok),
                &dir,
                &online_env,
                &QueueRunner::new(vec![schema_ok.clone(), sem_pass.clone()]),
            )
            .is_ok()
        );
        assert_eq!(
            assert_process_allocation_write_admission(
                &proc_simple,
                None,
                std::slice::from_ref(&flow_doc_ok),
                &dir,
                &online_env,
                &QueueRunner::new(vec![schema_ok.clone(), sem_fail]),
            )
            .unwrap_err()
            .code,
            "PROCESS_ALLOCATION_WRITE_SEMANTICS_BLOCKED"
        );
        assert!(
            assert_process_allocation_write_admission(
                &proc_simple,
                None,
                std::slice::from_ref(&flow_doc_ok),
                &dir,
                &online_env,
                &err_runner(vec![Err(AppError::cli("PRE_ERR", "x", 1))]),
            )
            .is_err()
        );
        assert!(
            assert_process_allocation_write_admission(
                &proc_simple,
                None,
                std::slice::from_ref(&flow_doc_ok),
                &dir,
                &online_env,
                &err_runner(vec![
                    Ok(wrap_analysis(schema_ok.clone())),
                    Err(AppError::cli("SEM_ERR", "x", 1)),
                ]),
            )
            .is_err()
        );
        // Single-object exchange & allocation for to_list non-array arm
        let single_ex_proc = json!({
            "processDataSet": {
                "exchanges": {
                    "exchange": {
                        "@dataSetInternalID": "0",
                        "allocations": { "allocation": { "@internalReferenceToCoProduct": "99" } }
                    }
                }
            }
        });
        assert!(
            assert_process_allocation_write_admission(
                &single_ex_proc,
                None,
                &[],
                &dir,
                &online_env,
                &QueueRunner::new(vec![sem_pass.clone()]),
            )
            .is_ok()
        );

        // qualify_dataset_write: contact pass, validation failed, reference check failed + warnings, process annual+flow evidence
        let contact_ok = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": {
                        "common:UUID": "11111111-1111-4111-8111-111111111111",
                        "common:shortName": [{ "@xml:lang": "en", "#text": "C" }],
                        "common:name": [{ "@xml:lang": "en", "#text": "C" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let (warns, fev) = qualify_dataset_write(
            "contact",
            &contact_ok,
            &dir,
            &online_env,
            false,
            &QueueRunner::new(vec![bundle_ok.clone()]),
            &ValHttp(std::cell::RefCell::new(vec![
                auth_ok(),
                ok_json(json!([])),
                ok_json(json!([])),
            ])),
        )
        .unwrap();
        assert!(warns.is_empty() && fev.is_empty());
        let bundle_fail = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_document_bundle",
            "results": [{
                "schema": {
                    "ok": false,
                    "issues": [{ "path": ["contactDataSet"], "code": "custom", "message": "bad" }]
                }
            }]
        });
        assert_eq!(
            qualify_dataset_write(
                "contact",
                &contact_ok,
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![bundle_fail]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .unwrap_err()
            .code,
            "VALIDATION_REQUIRED"
        );
        // Contact with reference to missing source -> REFERENCE_CHECK_FAILED; with draft ref -> warning
        let contact_with_ref = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": {
                        "common:UUID": "11111111-1111-4111-8111-111111111111",
                        "common:shortName": [{ "@xml:lang": "en", "#text": "C" }],
                        "common:name": [{ "@xml:lang": "en", "#text": "C" }],
                        "referenceToLogo": {
                            "@type": "source data set",
                            "@refObjectId": flow_uuid,
                            "@version": "01.00.000"
                        }
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        assert_eq!(
            qualify_dataset_write(
                "contact",
                &contact_with_ref,
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![bundle_ok.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    ok_json(json!([])),
                    ok_json(json!([])),
                    ok_json(json!([])),
                    ok_json(json!([])),
                ])),
            )
            .unwrap_err()
            .code,
            "REFERENCE_CHECK_FAILED"
        );
        let (draft_warns, _) = qualify_dataset_write(
            "contact",
            &contact_with_ref,
            &dir,
            &online_env,
            false,
            &QueueRunner::new(vec![bundle_ok.clone()]),
            &ValHttp(std::cell::RefCell::new(vec![
                auth_ok(),
                ok_json(json!([])),
                ok_json(json!([])),
                ok_json(json!([{
                    "id": flow_uuid,
                    "version": "01.00.000",
                    "state_code": 100
                }])),
                ok_json(json!([
                    {"id": flow_uuid, "version": "02.00.000", "state_code": 100},
                    {"id": flow_uuid, "version": "01.00.000", "state_code": 100}
                ])),
            ])),
        )
        .unwrap();
        assert!(!draft_warns.is_empty());
        assert!(
            qualify_dataset_write(
                "contact",
                &contact_with_ref,
                &dir,
                &online_env,
                true,
                &QueueRunner::new(vec![bundle_ok.clone()]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );
        assert!(
            qualify_dataset_write(
                "contact",
                &contact_ok,
                &dir,
                &online_env,
                false,
                &err_runner(vec![Err(AppError::cli("VAL_ERR", "x", 1))]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );
        // Process qualify_dataset_write with annual_projection_required (both annual & non-annual)
        assert!(
            qualify_dataset_write(
                "process",
                &annual_proc,
                &dir,
                &online_env,
                true,
                &QueueRunner::new(vec![]),
                &ValHttp(std::cell::RefCell::new(vec![])),
            )
            .is_err()
        );
        assert!(
            qualify_dataset_write(
                "process",
                &proc_simple,
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![
                    probe_unres.clone(),
                    probe_passed.clone(),
                    bundle_ok.clone(),
                    schema_ok.clone(),
                    sem_pass.clone(),
                ]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    ok_json(json!([{"id": flow_uuid, "version": "01.00.000", "json_ordered": flow_doc_ok}])),
                    auth_ok(),
                    ok_json(json!([{"id": flow_uuid, "version": "01.00.000", "state_code": 100}])),
                    ok_json(json!([{"id": flow_uuid, "version": "01.00.000", "state_code": 100}])),
                ])),
            )
            .is_err() // minimal proc_simple fails business content rules -> VALIDATION_REQUIRED
        );

        // Cover remaining 8 write-admission edge lines:
        // 1. no coverage array + non-object remote flow row
        let _ = assert_process_flow_name_write_admission(
            &proc_simple,
            &[],
            &dir,
            &online_env,
            false,
            &QueueRunner::new(vec![no_cov.clone(), probe_passed.clone()]),
            &ValHttp(std::cell::RefCell::new(vec![])),
        )
        .unwrap();
        let _ = assert_process_flow_name_write_admission(
            &proc_simple,
            &[],
            &dir,
            &online_env,
            false,
            &QueueRunner::new(vec![probe_unres.clone(), probe_passed.clone()]),
            &ValHttp(std::cell::RefCell::new(vec![
                auth_ok(),
                ok_json(json!([{"id": flow_uuid, "version": "01.00.000", "json_ordered": null}])),
            ])),
        )
        .unwrap();
        // 2. lookup failure with transport error (http_status=None, service_code=None) + unrelated issue not in fail_keys
        let probe_other_issue = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {
                "complete": false,
                "coverage": [],
                "validationIssues": [{
                    "code": "flow_reference_unresolved",
                    "severity": "error",
                    "path": "processDataSet.exchanges.exchange.1.referenceToFlowDataSet",
                    "message": "Other",
                    "params": { "uuid": "99999999-9999-4999-8999-999999999999", "version": "01.00.000" }
                }]
            }
        });
        assert_eq!(
            assert_process_flow_name_write_admission(
                &proc_simple,
                &[],
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![probe_unres.clone(), probe_other_issue]),
                &ValHttp(std::cell::RefCell::new(vec![
                    auth_ok(),
                    Err(AppError::cli("NET", "boom", 1)),
                ])),
            )
            .unwrap_err()
            .code,
            "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"
        );
        // 3. allocation with boolean @internalReferenceToCoProduct + missing @internalReferenceToCoProduct
        let weird_alloc_proc = json!({
            "processDataSet": {
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "allocations": {
                            "allocation": [
                                { "@internalReferenceToCoProduct": true },
                                {}
                            ]
                        }
                    }]
                }
            }
        });
        assert!(
            assert_process_allocation_write_admission(
                &weird_alloc_proc,
                None,
                &[],
                &dir,
                &online_env,
                &QueueRunner::new(vec![sem_pass.clone()]),
            )
            .is_ok()
        );
        // 4. qualify_dataset_write on annual_proc online (exercises next_needed_annual_reference closure)
        assert!(
            qualify_dataset_write(
                "process",
                &annual_proc,
                &dir,
                &online_env,
                false,
                &QueueRunner::new(vec![]),
                &ValHttp(std::cell::RefCell::new(
                    vec![auth_ok(), ok_json(json!([])),]
                )),
            )
            .is_err()
        );

        // 5. Cover analyze_process_semantics_for_result, populate_generated_process_flow_names_for_result,
        //    and validate_process_payload_for_result (including error propagation, unknown annual, failed flow names).
        let mk_err_runner = |prefix: Vec<Value>| QueueRunner {
            queue: RefCell::new(
                prefix
                    .into_iter()
                    .map(|v| Ok(wrap_analysis(v)))
                    .chain(std::iter::once(Err(AppError::cli("TIDAS_ERR", "boom", 1))))
                    .collect(),
            ),
        };
        let flow_doc_min = json!({
            "flowDataSet": {
                "flowInformation": { "dataSetInformation": { "common:UUID": "44444444-4444-4444-8444-444444444444" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        assert!(
            analyze_process_semantics_for_result(
                proc_simple.as_object().unwrap(),
                std::slice::from_ref(&flow_doc_min),
                &dir,
                &online_env,
                &mk_err_runner(vec![]),
            )
            .is_err()
        );
        let ok_schema_res = json!({ "protocol": DOCUMENT_ANALYSIS_PROTOCOL, "operation": "validate_schema", "results": [{ "ok": true, "issues": [] }] });
        assert!(
            analyze_process_semantics_for_result(
                proc_simple.as_object().unwrap(),
                std::slice::from_ref(&flow_doc_min),
                &dir,
                &online_env,
                &mk_err_runner(vec![ok_schema_res.clone()]),
            )
            .is_err()
        );
        let mut pop_doc = proc_simple.clone();
        assert!(
            populate_generated_process_flow_names_for_result(
                &mut pop_doc,
                &[],
                &dir,
                &online_env,
                &mk_err_runner(vec![]),
            )
            .is_err()
        );
        let pop_cov = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {
                "coverage": [
                    { "expectedDescription": null, "path": ["processDataSet"] },
                    { "expectedDescription": [], "path": "not-an-array" },
                    { "expectedDescription": [], "path": [true] }
                ]
            }
        });
        let pop_empty = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {}
        });
        populate_generated_process_flow_names_for_result(
            &mut pop_doc,
            &[],
            &dir,
            &online_env,
            &QueueRunner::new(vec![pop_cov]),
        )
        .unwrap();
        populate_generated_process_flow_names_for_result(
            &mut pop_doc,
            &[],
            &dir,
            &online_env,
            &QueueRunner::new(vec![pop_empty]),
        )
        .unwrap();

        let sc_ref = json!({
            "allow_unknown_annual": true,
            "reference_documents": [flow_doc_min.clone()]
        });
        assert!(
            validate_process_payload_for_result(
                annual_proc.as_object().unwrap(),
                Some(&sc_ref),
                &[],
                &dir,
                &online_env,
                &mk_err_runner(vec![]),
            )
            .is_err()
        );
        assert!(
            validate_process_payload_for_result(
                annual_proc.as_object().unwrap(),
                Some(&sc_ref),
                &[],
                &dir,
                &online_env,
                &mk_err_runner(vec![ok_schema_res.clone()]),
            )
            .is_err()
        );
        let bundle_ok = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "validate_document_bundle",
            "results": [{
                "schema": { "ok": true, "issues": [] },
                "processSemantics": { "complete": true, "valid": true, "validationIssues": [], "coverage": [] }
            }]
        });
        assert!(
            validate_process_payload_for_result(
                annual_proc.as_object().unwrap(),
                Some(&sc_ref),
                &[],
                &dir,
                &online_env,
                &mk_err_runner(vec![ok_schema_res.clone(), bundle_ok.clone()]),
            )
            .is_err()
        );
        let flow_ref_fail = json!({
            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
            "operation": "process_flow_references",
            "result": {
                "complete": true,
                "coverage": [{"status": "invalid"}],
                "validationIssues": [{
                    "code": "flow_reference_name_mismatch",
                    "severity": "error",
                    "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                    "message": "mismatch"
                }]
            }
        });
        let mut missing_marker_proc = annual_proc.clone();
        missing_marker_proc["processDataSet"]["modellingAndValidation"]["dataSourcesTreatmentAndRepresentativeness"]
            ["annualSupplyOrProductionVolume"] = json!([
            { "@xml:lang": "en", "#text": "9999 missing-data-sentinel/year" },
            { "@xml:lang": "zh", "#text": "volume unavailable" }
        ]);
        let sc_strict = json!({
            "allow_unknown_annual": false,
            "reference_documents": [flow_doc_min]
        });
        let v_annual = validate_process_payload_for_result(
            missing_marker_proc.as_object().unwrap(),
            Some(&sc_strict),
            &[],
            &dir,
            &online_env,
            &QueueRunner::new(vec![
                ok_schema_res.clone(),
                bundle_ok.clone(),
                flow_ref_fail.clone(),
            ]),
        )
        .unwrap();
        assert_eq!(v_annual["ok"], false);
        assert_eq!(v_annual["flow_reference_names"]["status"], "failed");
        let mut unknown_proc = annual_proc.clone();
        unknown_proc["processDataSet"]["modellingAndValidation"]["dataSourcesTreatmentAndRepresentativeness"]
            ["annualSupplyOrProductionVolume"] = json!([]);
        let v_unknown = validate_process_payload_for_result(
            unknown_proc.as_object().unwrap(),
            Some(&sc_ref),
            &[],
            &dir,
            &online_env,
            &QueueRunner::new(vec![ok_schema_res, bundle_ok, flow_ref_fail]),
        )
        .unwrap();
        assert_eq!(v_unknown["ok"], false);
        assert_eq!(v_unknown["rule_verification"], false);
        assert_eq!(
            v_unknown["annual_volume_policy"],
            PROCESS_UNKNOWN_ANNUAL_POLICY
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
