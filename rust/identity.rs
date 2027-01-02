use serde_json::{Map, Value, json};
use url::Url;

use crate::NextAction;
use crate::dataset_local::require_content;
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, content_digest,
    format_utc_iso8601_ms, parse_strict_iso_utc_ms, require_json_object, require_json_text,
    shell_argument,
};

pub const IDENTITY_PREFLIGHT_SCHEMA_VERSION: &str = "tiangong-lca.identity-preflight.v1";
pub const IDENTITY_VERDICT_SCHEMA_VERSION: &str = "tiangong-lca.identity-verdict.v1";
pub const DEFAULT_FRESHNESS_WINDOW_SECONDS: i64 = 3_600;
pub const MAX_FRESHNESS_WINDOW_SECONDS: i64 = 86_400;

const ALL_DATASET_WRAPPER_KEYS: &[&str] = &[
    "flowDataSet",
    "processDataSet",
    "lifeCycleModelDataSet",
    "sourceDataSet",
    "contactDataSet",
    "flowPropertyDataSet",
    "unitGroupDataSet",
    "LCIAMethodDataSet",
];

fn fail_identity(code: &str, message: impl Into<String>) -> AppError {
    AppError::input(code, message)
}

fn fail_identity_details(code: &str, message: impl Into<String>, details: Value) -> AppError {
    AppError::input_with_details(code, message, details)
}

fn assert_allowed_keys(
    value: &Map<String, Value>,
    allowed: &[&str],
    label: &str,
) -> Result<(), AppError> {
    if let Some(unknown) = value.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} contains unsupported field: {unknown}."),
        ));
    }
    Ok(())
}

fn exact_string<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a str, AppError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a non-empty string without leading or trailing whitespace."),
        ));
    };
    if raw.is_empty() || raw.trim() != raw {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a non-empty string without leading or trailing whitespace."),
        ));
    }
    Ok(raw)
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn exact_uuid(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let raw = exact_string(value, label)?;
    let b = raw.as_bytes();
    let valid = b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && is_lower_hex(&raw[0..8])
        && is_lower_hex(&raw[9..13])
        && is_lower_hex(&raw[14..18])
        && is_lower_hex(&raw[19..23])
        && is_lower_hex(&raw[24..36]);
    if !valid {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a lowercase canonical UUID."),
        ));
    }
    Ok(raw.to_string())
}

pub fn exact_version(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let raw = exact_string(value, label)?;
    let b = raw.as_bytes();
    let valid = b.len() == 9
        && b[2] == b'.'
        && b[5] == b'.'
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit();
    if !valid {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be an exact 00.00.000 dataset version."),
        ));
    }
    Ok(raw.to_string())
}

fn exact_sha256(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let raw = exact_string(value, label)?;
    if raw.len() != 64 || !is_lower_hex(raw) {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a lowercase 64-character SHA-256 hex digest."),
        ));
    }
    Ok(raw.to_string())
}

fn strict_origin(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let raw = exact_string(value, label)?;
    let parsed = Url::parse(raw).map_err(|_| {
        fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a valid origin URL."),
        )
    })?;
    let loopback_http = parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if (parsed.scheme() != "https" && !loopback_http)
        || parsed.origin().ascii_serialization() != raw
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "{label} must be a bare https: or loopback http: origin without path, query, or credentials."
            ),
        ));
    }
    Ok(raw.to_string())
}

fn strict_iso_utc(value: Option<&Value>, label: &str) -> Result<(String, i64), AppError> {
    let raw = exact_string(value, label)?;
    let bytes = raw.as_bytes();
    let syntax_ok = bytes.len() >= 20
        && bytes.last() == Some(&b'Z')
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && bytes[11..13].iter().all(u8::is_ascii_digit)
        && bytes[14..16].iter().all(u8::is_ascii_digit)
        && bytes[17..19].iter().all(u8::is_ascii_digit)
        && (bytes.len() == 20
            || (bytes[19] == b'.'
                && (22..=24).contains(&bytes.len())
                && bytes[20..bytes.len() - 1].iter().all(u8::is_ascii_digit)));
    if !syntax_ok {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be an ISO-8601 UTC timestamp ending in Z."),
        ));
    }
    let Some(ms) = parse_strict_iso_utc_ms(raw) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be a valid calendar ISO-8601 UTC timestamp."),
        ));
    };
    Ok((raw.to_string(), ms))
}

fn validate_freshness_window(issued_ms: i64, expires_ms: i64, label: &str) -> Result<(), AppError> {
    let window_ms = expires_ms - issued_ms;
    if window_ms <= 0 || window_ms > MAX_FRESHNESS_WINDOW_SECONDS * 1_000 {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "{label} validity window must be between 1 and {MAX_FRESHNESS_WINDOW_SECONDS} seconds."
            ),
        ));
    }
    Ok(())
}

fn safe_int(value: Option<&Value>) -> Option<i64> {
    let v = value?;
    if let Some(i) = v.as_i64() {
        return (-9_007_199_254_740_991..=9_007_199_254_740_991)
            .contains(&i)
            .then_some(i);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 {
        Some(f as i64)
    } else {
        None
    }
}

fn assert_single_canonical_wrapper(
    dataset_type: &str,
    content: &Map<String, Value>,
) -> Result<(), AppError> {
    let expected = if dataset_type == "flow" {
        "flowDataSet"
    } else {
        "processDataSet"
    };
    if let Some(extra) = ALL_DATASET_WRAPPER_KEYS
        .iter()
        .copied()
        .find(|&key| key != expected && content.contains_key(key))
    {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "Target content contains competing dataset wrapper {extra} alongside {expected}."
            ),
        ));
    }
    Ok(())
}

fn extract_canonical_dataset_identity(
    dataset_type: &str,
    content: &Map<String, Value>,
    label: &str,
) -> Result<(String, String), AppError> {
    assert_single_canonical_wrapper(dataset_type, content)?;
    let wrapper = if dataset_type == "flow" {
        "flowDataSet"
    } else {
        "processDataSet"
    };
    let root = content[wrapper].as_object().unwrap();
    let info_key = if dataset_type == "flow" {
        "flowInformation"
    } else {
        "processInformation"
    };
    let info = require_json_object(root.get(info_key), &format!("{label}.{info_key}"))?;
    let dsi = require_json_object(
        info.get("dataSetInformation"),
        &format!("{label}.{info_key}.dataSetInformation"),
    )?;
    let admin = require_json_object(
        root.get("administrativeInformation"),
        &format!("{label}.administrativeInformation"),
    )?;
    let pub_own = require_json_object(
        admin.get("publicationAndOwnership"),
        &format!("{label}.administrativeInformation.publicationAndOwnership"),
    )?;
    Ok((
        exact_uuid(dsi.get("common:UUID"), &format!("{label}.common:UUID"))?,
        exact_version(
            pub_own.get("common:dataSetVersion"),
            &format!("{label}.common:dataSetVersion"),
        )?,
    ))
}

fn extract_flow_type(content: &Map<String, Value>) -> Result<String, AppError> {
    let root = content["flowDataSet"].as_object().unwrap();
    let flow_type = root
        .get("modellingAndValidation")
        .and_then(Value::as_object)
        .and_then(|m| m.get("LCIMethod"))
        .and_then(Value::as_object)
        .and_then(|l| l.get("typeOfDataSet"))
        .and_then(Value::as_str);
    if flow_type == Some("Elementary flow") {
        return Err(fail_identity(
            "IDENTITY_ADMISSION_TYPE_EXCLUDED",
            "Elementary Flow datasets are excluded from new-identity verdict admission.",
        ));
    }
    match flow_type {
        Some("Product flow" | "Waste flow") => Ok(flow_type.unwrap().to_string()),
        _ => Err(fail_identity(
            "IDENTITY_ADMISSION_TYPE_UNSUPPORTED",
            "Identity verdict admission supports only Product flow and Waste flow datasets.",
        )),
    }
}

struct TargetInfo {
    dataset_type: String,
    flow_type: Option<String>,
    target_id: String,
    target_version: String,
    target_content_digest: String,
}

fn extract_identity_target_info(
    dataset_type: &str,
    raw_target: Option<&Value>,
    label: &str,
) -> Result<TargetInfo, AppError> {
    let content_val = require_content(dataset_type, raw_target)?;
    let content = content_val.as_object().unwrap();
    let (target_id, target_version) =
        extract_canonical_dataset_identity(dataset_type, content, label)?;
    let flow_type = if dataset_type == "flow" {
        Some(extract_flow_type(content)?)
    } else {
        None
    };
    Ok(TargetInfo {
        dataset_type: dataset_type.to_string(),
        flow_type,
        target_id,
        target_version,
        target_content_digest: content_digest(content_val),
    })
}

fn parse_search_coverage(
    raw: Option<&Value>,
    candidate_count: usize,
    from_artifact: bool,
    label: &str,
) -> Result<Value, AppError> {
    let coverage = require_json_object(raw, label)?;
    let allowed: &[&str] = if from_artifact {
        &[
            "scope",
            "queries",
            "returned",
            "total",
            "truncated",
            "candidateBudget",
            "sufficientForAdmission",
            "completeCatalogueSearched",
            "globalAbsenceProven",
            "unsearchedNote",
        ]
    } else {
        &[
            "scope",
            "queries",
            "returned",
            "total",
            "truncated",
            "candidateBudget",
            "sufficientForAdmission",
            "unsearchedNote",
        ]
    };
    assert_allowed_keys(coverage, allowed, label)?;

    let scope = match coverage.get("scope").and_then(Value::as_str) {
        Some(s @ ("current-user" | "public" | "combined")) => s,
        _ => {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{label}.scope must be one of: current-user, public, combined."),
            ));
        }
    };
    let Some(raw_queries) = coverage.get("queries").and_then(Value::as_array) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.queries must be a non-empty array of query strings."),
        ));
    };
    if raw_queries.is_empty() {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.queries must be a non-empty array of query strings."),
        ));
    }
    let mut queries = Vec::with_capacity(raw_queries.len());
    for (idx, entry) in raw_queries.iter().enumerate() {
        queries.push(Value::String(
            require_json_text(Some(entry), &format!("{label}.queries[{idx}]"))?.to_string(),
        ));
    }

    let Some(returned) = safe_int(coverage.get("returned")).filter(|&v| v >= 0) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.returned must be a non-negative safe integer."),
        ));
    };
    if returned as usize != candidate_count {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "{label}.returned ({returned}) must equal candidates.length ({candidate_count}); every returned search result must be accounted for."
            ),
        ));
    }

    let total: Value = match coverage.get("total") {
        None | Some(Value::Null) => Value::Null,
        Some(raw_total) => {
            let Some(val) = safe_int(Some(raw_total)).filter(|&v| v >= returned) else {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!(
                        "{label}.total must be null or an integer greater than or equal to returned."
                    ),
                ));
            };
            json!(val)
        }
    };

    let Some(truncated) = coverage.get("truncated").and_then(Value::as_bool) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.truncated must be a boolean."),
        ));
    };
    if let Some(total_int) = total.as_i64()
        && total_int > returned
        && !truncated
    {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "{label}.truncated must be true when total ({total_int}) exceeds returned ({returned})."
            ),
        ));
    }

    let candidate_budget: Value = match coverage.get("candidateBudget") {
        None | Some(Value::Null) => Value::Null,
        Some(raw_budget) => {
            let Some(val) = safe_int(Some(raw_budget)).filter(|&v| v >= 1) else {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!("{label}.candidateBudget must be null or a positive integer."),
                ));
            };
            if returned > val {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!("{label}.returned ({returned}) cannot exceed candidateBudget ({val})."),
                ));
            }
            json!(val)
        }
    };

    let Some(sufficient) = coverage
        .get("sufficientForAdmission")
        .and_then(Value::as_bool)
    else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.sufficientForAdmission must be a boolean."),
        ));
    };
    if from_artifact
        && (coverage.get("completeCatalogueSearched") != Some(&Value::Bool(false))
            || coverage.get("globalAbsenceProven") != Some(&Value::Bool(false)))
    {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!(
                "{label} must preserve completeCatalogueSearched: false and globalAbsenceProven: false."
            ),
        ));
    }
    let unsearched_note = require_json_text(
        coverage.get("unsearchedNote"),
        &format!("{label}.unsearchedNote"),
    )?;

    let mut out = Map::new();
    out.insert("scope".to_string(), json!(scope));
    out.insert("queries".to_string(), Value::Array(queries));
    out.insert("returned".to_string(), json!(returned));
    out.insert("total".to_string(), total);
    out.insert("truncated".to_string(), json!(truncated));
    out.insert("candidateBudget".to_string(), candidate_budget);
    out.insert("sufficientForAdmission".to_string(), json!(sufficient));
    out.insert("completeCatalogueSearched".to_string(), json!(false));
    out.insert("globalAbsenceProven".to_string(), json!(false));
    out.insert("unsearchedNote".to_string(), json!(unsearched_note));
    Ok(Value::Object(out))
}

fn candidate_obj(
    id: String,
    version: String,
    state_code: i64,
    digest: String,
    summary: String,
) -> Value {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(id));
    m.insert("version".to_string(), json!(version));
    m.insert("stateCode".to_string(), json!(state_code));
    m.insert("contentDigest".to_string(), json!(digest));
    m.insert("summary".to_string(), json!(summary));
    Value::Object(m)
}

fn cmp_id_ver(left: &Value, right: &Value) -> std::cmp::Ordering {
    let lid = left["id"].as_str().unwrap();
    let rid = right["id"].as_str().unwrap();
    lid.cmp(rid).then_with(|| {
        left["version"]
            .as_str()
            .unwrap()
            .cmp(right["version"].as_str().unwrap())
    })
}

fn parse_preflight_request_candidates(
    dataset_type: &str,
    raw: Option<&Value>,
) -> Result<Vec<Value>, AppError> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            "candidates must be an array.",
        ));
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut normalized = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let label = format!("candidates[{idx}]");
        let entry = require_json_object(Some(item), &label)?;
        assert_allowed_keys(
            entry,
            &[
                "id",
                "version",
                "stateCode",
                "contentDigest",
                "summary",
                "content",
            ],
            &label,
        )?;
        let id = exact_uuid(entry.get("id"), &format!("{label}.id"))?;
        let version = exact_version(entry.get("version"), &format!("{label}.version"))?;
        let Some(state_code) = safe_int(entry.get("stateCode")) else {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{label}.stateCode must be a safe integer."),
            ));
        };
        let summary = require_json_text(entry.get("summary"), &format!("{label}.summary"))?;
        let digest = if let Some(raw_content) = entry.get("content") {
            let candidate_content = require_content(dataset_type, Some(raw_content))?;
            let (cid, cver) = extract_canonical_dataset_identity(
                dataset_type,
                candidate_content.as_object().unwrap(),
                &format!("{label}.content"),
            )?;
            if cid != id || cver != version {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!("{label}.content identity must equal candidate id and version."),
                ));
            }
            let computed = content_digest(candidate_content);
            if let Some(raw_digest) = entry.get("contentDigest") {
                let supplied = exact_sha256(Some(raw_digest), &format!("{label}.contentDigest"))?;
                if supplied != computed {
                    return Err(fail_identity(
                        "IDENTITY_INPUT_INVALID",
                        format!(
                            "{label}.contentDigest does not match the digest of {label}.content."
                        ),
                    ));
                }
            }
            computed
        } else {
            exact_sha256(
                entry.get("contentDigest"),
                &format!("{label}.contentDigest"),
            )?
        };
        let key = format!("{id}@{version}");
        if !seen.insert(key.clone()) {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("Duplicate candidate identity in preflight: {key}."),
            ));
        }
        normalized.push(candidate_obj(
            id,
            version,
            state_code,
            digest,
            summary.to_string(),
        ));
    }
    normalized.sort_by(cmp_id_ver);
    Ok(normalized)
}

fn parse_artifact_candidates(raw: Option<&Value>, label: &str) -> Result<Vec<Value>, AppError> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be an array."),
        ));
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut parsed = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let entry_label = format!("{label}[{idx}]");
        let entry = require_json_object(Some(item), &entry_label)?;
        assert_allowed_keys(
            entry,
            &["id", "version", "stateCode", "contentDigest", "summary"],
            &entry_label,
        )?;
        let id = exact_uuid(entry.get("id"), &format!("{entry_label}.id"))?;
        let version = exact_version(entry.get("version"), &format!("{entry_label}.version"))?;
        let Some(state_code) = safe_int(entry.get("stateCode")) else {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{entry_label}.stateCode must be a safe integer."),
            ));
        };
        let digest = exact_sha256(
            entry.get("contentDigest"),
            &format!("{entry_label}.contentDigest"),
        )?;
        let summary = require_json_text(entry.get("summary"), &format!("{entry_label}.summary"))?;
        let key = format!("{id}@{version}");
        if !seen.insert(key.clone()) {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("Duplicate candidate identity in {label}: {key}."),
            ));
        }
        parsed.push(candidate_obj(
            id,
            version,
            state_code,
            digest,
            summary.to_string(),
        ));
    }
    for window in parsed.windows(2) {
        if cmp_id_ver(&window[0], &window[1]) == std::cmp::Ordering::Greater {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{label} must be canonically sorted by (id, version)."),
            ));
        }
    }
    Ok(parsed)
}

fn compute_decision_status(candidates: &[Value], search_coverage: &Value) -> &'static str {
    if search_coverage["sufficientForAdmission"].as_bool() != Some(true) {
        return "insufficient_search";
    }
    if !candidates.is_empty() || search_coverage["truncated"].as_bool() == Some(true) {
        return "manual_review";
    }
    "clear_in_checked_scope"
}

#[allow(clippy::too_many_arguments)]
fn preflight_body_map(
    dataset_type: &str,
    flow_type: Option<&str>,
    target_id: &str,
    target_version: &str,
    target_content_digest: &str,
    expected_actor: &str,
    expected_environment: &str,
    issued_at: &str,
    expires_at: &str,
    decision_status: &str,
    candidate_set_digest: &str,
    candidates: Vec<Value>,
    search_coverage: Value,
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "schemaVersion".to_string(),
        json!(IDENTITY_PREFLIGHT_SCHEMA_VERSION),
    );
    m.insert("type".to_string(), json!(dataset_type));
    m.insert(
        "flowType".to_string(),
        match flow_type {
            Some(ft) => json!(ft),
            None => Value::Null,
        },
    );
    m.insert("targetId".to_string(), json!(target_id));
    m.insert("targetVersion".to_string(), json!(target_version));
    m.insert(
        "targetContentDigest".to_string(),
        json!(target_content_digest),
    );
    m.insert("expectedActor".to_string(), json!(expected_actor));
    m.insert(
        "expectedEnvironment".to_string(),
        json!(expected_environment),
    );
    m.insert("issuedAt".to_string(), json!(issued_at));
    m.insert("expiresAt".to_string(), json!(expires_at));
    m.insert("decisionStatus".to_string(), json!(decision_status));
    m.insert(
        "candidateSetDigest".to_string(),
        json!(candidate_set_digest),
    );
    m.insert("candidates".to_string(), Value::Array(candidates));
    m.insert("searchCoverage".to_string(), search_coverage);
    m
}

pub fn build_identity_preflight(
    dataset_type: &str,
    request: &Map<String, Value>,
    now_iso: &str,
) -> Result<Value, AppError> {
    assert_allowed_keys(
        request,
        &[
            "target",
            "expectedActor",
            "expectedEnvironment",
            "candidates",
            "searchCoverage",
            "issuedAt",
            "expiresAt",
            "freshnessWindowSeconds",
        ],
        "preflight request",
    )?;
    if request.contains_key("expiresAt") && request.contains_key("freshnessWindowSeconds") {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            "Specify at most one of expiresAt or freshnessWindowSeconds in preflight request.",
        ));
    }
    let now_val = Value::String(now_iso.to_string());
    let (_, now_ms) = strict_iso_utc(Some(&now_val), "now")?;
    let target = extract_identity_target_info(dataset_type, request.get("target"), "target")?;
    let expected_actor = exact_uuid(request.get("expectedActor"), "expectedActor")?;
    let expected_environment =
        strict_origin(request.get("expectedEnvironment"), "expectedEnvironment")?;
    let (issued_iso, issued_ms) = match request.get("issuedAt") {
        None => (now_iso.to_string(), now_ms),
        Some(v) => strict_iso_utc(Some(v), "issuedAt")?,
    };
    if issued_ms > now_ms {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            "issuedAt cannot be in the future.",
        ));
    }
    let (expires_at, expires_ms) = if let Some(raw_exp) = request.get("expiresAt") {
        strict_iso_utc(Some(raw_exp), "expiresAt")?
    } else {
        let window_seconds = match request.get("freshnessWindowSeconds") {
            None => DEFAULT_FRESHNESS_WINDOW_SECONDS,
            Some(v) => match safe_int(Some(v)) {
                Some(n) if (1..=MAX_FRESHNESS_WINDOW_SECONDS).contains(&n) => n,
                _ => {
                    return Err(fail_identity(
                        "IDENTITY_INPUT_INVALID",
                        format!(
                            "freshnessWindowSeconds must be an integer from 1 to {MAX_FRESHNESS_WINDOW_SECONDS}."
                        ),
                    ));
                }
            },
        };
        let ms = issued_ms + window_seconds * 1_000;
        (format_utc_iso8601_ms(ms), ms)
    };
    validate_freshness_window(issued_ms, expires_ms, "preflight")?;
    if expires_ms <= now_ms {
        return Err(fail_identity(
            "IDENTITY_VERDICT_EXPIRED",
            "Computed preflight expiresAt is already expired at issuance time.",
        ));
    }
    let candidates = parse_preflight_request_candidates(dataset_type, request.get("candidates"))?;
    let search_coverage = parse_search_coverage(
        request.get("searchCoverage"),
        candidates.len(),
        false,
        "searchCoverage",
    )?;
    let decision_status = compute_decision_status(&candidates, &search_coverage);
    let candidate_set_digest = content_digest(&Value::Array(candidates.clone()));
    let mut body = preflight_body_map(
        &target.dataset_type,
        target.flow_type.as_deref(),
        &target.target_id,
        &target.target_version,
        &target.target_content_digest,
        &expected_actor,
        &expected_environment,
        &issued_iso,
        &expires_at,
        decision_status,
        &candidate_set_digest,
        candidates,
        search_coverage,
    );
    let preflight_digest = content_digest(&Value::Object(body.clone()));
    body.insert("preflightDigest".to_string(), json!(preflight_digest));
    body.insert("checkedInputsOnly".to_string(), json!(true));
    body.insert("mutatesData".to_string(), json!(false));
    Ok(Value::Object(body))
}

struct ParsedPreflight {
    binding: Map<String, Value>,
    issued_ms: i64,
    expires_ms: i64,
    recomputed_candidate_set_digest: String,
    recomputed_decision_status: &'static str,
    recomputed_preflight_digest: String,
}

fn parse_preflight_type_and_flow_type(
    raw_type: Option<&Value>,
    raw_flow_type: Option<&Value>,
    label: &str,
) -> Result<(String, Option<String>), AppError> {
    let dt = match raw_type.and_then(Value::as_str) {
        Some(s @ ("flow" | "process")) => s,
        _ => {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{label}.type must be flow or process."),
            ));
        }
    };
    if dt == "flow" {
        let ft = raw_flow_type.and_then(Value::as_str);
        if ft == Some("Elementary flow") {
            return Err(fail_identity(
                "IDENTITY_ADMISSION_TYPE_EXCLUDED",
                "Elementary Flow datasets are excluded from new-identity verdict admission.",
            ));
        }
        return match ft {
            Some("Product flow" | "Waste flow") => {
                Ok(("flow".to_string(), Some(ft.unwrap().to_string())))
            }
            _ => Err(fail_identity(
                "IDENTITY_ADMISSION_TYPE_UNSUPPORTED",
                format!("{label}.flowType must be Product flow or Waste flow."),
            )),
        };
    }
    if raw_flow_type != Some(&Value::Null) {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.flowType must be null for process datasets."),
        ));
    }
    Ok(("process".to_string(), None))
}

fn parse_preflight_core(raw: Option<&Value>, label: &str) -> Result<ParsedPreflight, AppError> {
    let obj = require_json_object(raw, label)?;
    assert_allowed_keys(
        obj,
        &[
            "schemaVersion",
            "type",
            "flowType",
            "targetId",
            "targetVersion",
            "targetContentDigest",
            "expectedActor",
            "expectedEnvironment",
            "issuedAt",
            "expiresAt",
            "decisionStatus",
            "candidateSetDigest",
            "candidates",
            "searchCoverage",
            "preflightDigest",
            "checkedInputsOnly",
            "mutatesData",
        ],
        label,
    )?;
    if obj.get("schemaVersion").and_then(Value::as_str) != Some(IDENTITY_PREFLIGHT_SCHEMA_VERSION) {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label}.schemaVersion must equal {IDENTITY_PREFLIGHT_SCHEMA_VERSION}."),
        ));
    }
    if obj.get("checkedInputsOnly") != Some(&Value::Bool(true))
        || obj.get("mutatesData") != Some(&Value::Bool(false))
    {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must carry checkedInputsOnly: true and mutatesData: false."),
        ));
    }
    let (dt, ft) = parse_preflight_type_and_flow_type(obj.get("type"), obj.get("flowType"), label)?;
    let target_id = exact_uuid(obj.get("targetId"), &format!("{label}.targetId"))?;
    let target_version =
        exact_version(obj.get("targetVersion"), &format!("{label}.targetVersion"))?;
    let target_content_digest = exact_sha256(
        obj.get("targetContentDigest"),
        &format!("{label}.targetContentDigest"),
    )?;
    let expected_actor = exact_uuid(obj.get("expectedActor"), &format!("{label}.expectedActor"))?;
    let expected_environment = strict_origin(
        obj.get("expectedEnvironment"),
        &format!("{label}.expectedEnvironment"),
    )?;
    let (issued_iso, issued_ms) =
        strict_iso_utc(obj.get("issuedAt"), &format!("{label}.issuedAt"))?;
    let (expires_iso, expires_ms) =
        strict_iso_utc(obj.get("expiresAt"), &format!("{label}.expiresAt"))?;
    validate_freshness_window(issued_ms, expires_ms, label)?;
    let decision_status = match obj.get("decisionStatus").and_then(Value::as_str) {
        Some(s @ ("insufficient_search" | "manual_review" | "clear_in_checked_scope")) => s,
        _ => {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("{label}.decisionStatus is invalid."),
            ));
        }
    };
    let candidate_set_digest = exact_sha256(
        obj.get("candidateSetDigest"),
        &format!("{label}.candidateSetDigest"),
    )?;
    let candidates =
        parse_artifact_candidates(obj.get("candidates"), &format!("{label}.candidates"))?;
    let search_coverage = parse_search_coverage(
        obj.get("searchCoverage"),
        candidates.len(),
        true,
        &format!("{label}.searchCoverage"),
    )?;
    let preflight_digest = exact_sha256(
        obj.get("preflightDigest"),
        &format!("{label}.preflightDigest"),
    )?;
    let recomputed_candidate_set_digest = content_digest(&Value::Array(candidates.clone()));
    let recomputed_decision_status = compute_decision_status(&candidates, &search_coverage);
    let mut binding = preflight_body_map(
        &dt,
        ft.as_deref(),
        &target_id,
        &target_version,
        &target_content_digest,
        &expected_actor,
        &expected_environment,
        &issued_iso,
        &expires_iso,
        decision_status,
        &candidate_set_digest,
        candidates,
        search_coverage,
    );
    let recomputed_preflight_digest = content_digest(&Value::Object(binding.clone()));
    binding.insert("preflightDigest".to_string(), json!(preflight_digest));
    Ok(ParsedPreflight {
        binding,
        issued_ms,
        expires_ms,
        recomputed_candidate_set_digest,
        recomputed_decision_status,
        recomputed_preflight_digest,
    })
}

fn parse_reviewer(raw: Option<&Value>, label: &str) -> Result<(Value, i64), AppError> {
    let reviewer = require_json_object(raw, label)?;
    let kind = reviewer.get("kind").and_then(Value::as_str);
    if kind == Some("human") {
        assert_allowed_keys(reviewer, &["kind", "reviewerId", "reviewedAt"], label)?;
        let reviewer_id =
            require_json_text(reviewer.get("reviewerId"), &format!("{label}.reviewerId"))?;
        let (reviewed_iso, reviewed_ms) =
            strict_iso_utc(reviewer.get("reviewedAt"), &format!("{label}.reviewedAt"))?;
        let mut m = Map::new();
        m.insert("kind".to_string(), json!("human"));
        m.insert("reviewerId".to_string(), json!(reviewer_id));
        m.insert("reviewedAt".to_string(), json!(reviewed_iso));
        return Ok((Value::Object(m), reviewed_ms));
    }
    if kind == Some("preauthorized_agent") {
        assert_allowed_keys(
            reviewer,
            &[
                "kind",
                "reviewerId",
                "reviewedAt",
                "agentId",
                "authorizationRef",
                "hostContractPin",
            ],
            label,
        )?;
        let reviewer_id =
            require_json_text(reviewer.get("reviewerId"), &format!("{label}.reviewerId"))?;
        let (reviewed_iso, reviewed_ms) =
            strict_iso_utc(reviewer.get("reviewedAt"), &format!("{label}.reviewedAt"))?;
        let agent_id = require_json_text(reviewer.get("agentId"), &format!("{label}.agentId"))?;
        let auth_ref = require_json_text(
            reviewer.get("authorizationRef"),
            &format!("{label}.authorizationRef"),
        )?;
        let pin = require_json_text(
            reviewer.get("hostContractPin"),
            &format!("{label}.hostContractPin"),
        )?;
        let mut m = Map::new();
        m.insert("kind".to_string(), json!("preauthorized_agent"));
        m.insert("reviewerId".to_string(), json!(reviewer_id));
        m.insert("reviewedAt".to_string(), json!(reviewed_iso));
        m.insert("agentId".to_string(), json!(agent_id));
        m.insert("authorizationRef".to_string(), json!(auth_ref));
        m.insert("hostContractPin".to_string(), json!(pin));
        return Ok((Value::Object(m), reviewed_ms));
    }
    Err(fail_identity(
        "IDENTITY_INPUT_INVALID",
        format!("{label}.kind must be human or preauthorized_agent."),
    ))
}

fn parse_candidate_dispositions(raw: Option<&Value>, label: &str) -> Result<Vec<Value>, AppError> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Err(fail_identity(
            "IDENTITY_INPUT_INVALID",
            format!("{label} must be an array."),
        ));
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let entry_label = format!("{label}[{idx}]");
        let entry = require_json_object(Some(item), &entry_label)?;
        assert_allowed_keys(
            entry,
            &["id", "version", "disposition", "reason", "evidenceRefs"],
            &entry_label,
        )?;
        let id = exact_uuid(entry.get("id"), &format!("{entry_label}.id"))?;
        let version = exact_version(entry.get("version"), &format!("{entry_label}.version"))?;
        let disposition = match entry.get("disposition").and_then(Value::as_str) {
            Some(s @ ("distinct" | "reuse")) => s,
            _ => {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!("{entry_label}.disposition must be distinct or reuse."),
                ));
            }
        };
        let reason = require_json_text(entry.get("reason"), &format!("{entry_label}.reason"))?;
        let evidence_refs = if let Some(raw_refs) = entry.get("evidenceRefs") {
            let Some(arr) = raw_refs.as_array() else {
                return Err(fail_identity(
                    "IDENTITY_INPUT_INVALID",
                    format!("{entry_label}.evidenceRefs must be an array of strings."),
                ));
            };
            let mut refs = Vec::with_capacity(arr.len());
            for (ridx, rval) in arr.iter().enumerate() {
                refs.push(Value::String(
                    require_json_text(Some(rval), &format!("{entry_label}.evidenceRefs[{ridx}]"))?
                        .to_string(),
                ));
            }
            Some(refs)
        } else {
            None
        };
        let key = format!("{id}@{version}");
        if !seen.insert(key.clone()) {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                format!("Duplicate candidate disposition: {key}."),
            ));
        }
        let mut m = Map::new();
        m.insert("id".to_string(), json!(id));
        m.insert("version".to_string(), json!(version));
        m.insert("disposition".to_string(), json!(disposition));
        m.insert("reason".to_string(), json!(reason));
        if let Some(refs) = evidence_refs {
            m.insert("evidenceRefs".to_string(), Value::Array(refs));
        }
        out.push(Value::Object(m));
    }
    out.sort_by(cmp_id_ver);
    Ok(out)
}

fn parse_reused_target(raw: &Value, label: &str) -> Result<Value, AppError> {
    let target = require_json_object(Some(raw), label)?;
    assert_allowed_keys(target, &["id", "version", "contentDigest"], label)?;
    let mut m = Map::new();
    m.insert(
        "id".to_string(),
        json!(exact_uuid(target.get("id"), &format!("{label}.id"))?),
    );
    m.insert(
        "version".to_string(),
        json!(exact_version(
            target.get("version"),
            &format!("{label}.version")
        )?),
    );
    m.insert(
        "contentDigest".to_string(),
        json!(exact_sha256(
            target.get("contentDigest"),
            &format!("{label}.contentDigest")
        )?),
    );
    Ok(Value::Object(m))
}

pub fn build_identity_verdict(
    dataset_type: &str,
    request: &Map<String, Value>,
    now_iso: &str,
) -> Result<Value, AppError> {
    assert_allowed_keys(
        request,
        &[
            "preflight",
            "decision",
            "reusedTarget",
            "reviewer",
            "candidateDispositions",
            "partialSearchAcknowledgment",
            "allowPreauthorizedAgentProfile",
        ],
        "verdict request",
    )?;
    let now_val = Value::String(now_iso.to_string());
    let (_, now_ms) = strict_iso_utc(Some(&now_val), "now")?;
    let parsed = parse_preflight_core(request.get("preflight"), "preflight")?;
    if parsed.binding["candidateSetDigest"].as_str()
        != Some(parsed.recomputed_candidate_set_digest.as_str())
    {
        return Err(fail_identity(
            "IDENTITY_VERDICT_CANDIDATE_DRIFT",
            "preflight.candidateSetDigest does not match its canonical candidate set.",
        ));
    }
    if parsed.binding["decisionStatus"].as_str() != Some(parsed.recomputed_decision_status)
        || parsed.binding["preflightDigest"].as_str()
            != Some(parsed.recomputed_preflight_digest.as_str())
    {
        return Err(fail_identity(
            "IDENTITY_PREFLIGHT_DIGEST_MISMATCH",
            "preflight.preflightDigest or decisionStatus does not match its content.",
        ));
    }
    let preflight_type = parsed.binding["type"].as_str().unwrap();
    if preflight_type != dataset_type {
        return Err(fail_identity(
            "IDENTITY_VERDICT_TYPE_DRIFT",
            format!(
                "Preflight type ({preflight_type}) does not match command type ({dataset_type})."
            ),
        ));
    }
    let coverage = &parsed.binding["searchCoverage"];
    if coverage["sufficientForAdmission"].as_bool() != Some(true) {
        let scope = coverage["scope"].as_str().unwrap();
        let note = coverage["unsearchedNote"].as_str().unwrap();
        return Err(fail_identity_details(
            "IDENTITY_SEARCH_INSUFFICIENT",
            format!(
                "Search coverage is insufficient for identity admission (bounded scope={scope}, completeCatalogueSearched=false, globalAbsenceProven=false; {note}); broaden bounded search before issuing a verdict."
            ),
            json!({
                "preflightDigest": parsed.binding["preflightDigest"],
                "searchCoverage": coverage,
                "partialSearchDisclosed": true,
                "globalAbsenceProven": false,
                "checkedInputsOnly": true,
            }),
        ));
    }
    if now_ms < parsed.issued_ms || now_ms > parsed.expires_ms {
        return Err(fail_identity(
            "IDENTITY_VERDICT_EXPIRED",
            "Identity preflight is outside its valid [issuedAt, expiresAt] freshness window.",
        ));
    }
    let decision = match request.get("decision").and_then(Value::as_str) {
        Some(s @ ("distinct" | "reuse")) => s,
        _ => {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                "decision must be distinct or reuse.",
            ));
        }
    };
    let allow_agent = match request.get("allowPreauthorizedAgentProfile") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| {
            fail_identity(
                "IDENTITY_INPUT_INVALID",
                "allowPreauthorizedAgentProfile must be a boolean.",
            )
        })?,
    };
    let (reviewer, reviewed_ms) = parse_reviewer(request.get("reviewer"), "reviewer")?;
    if reviewer["kind"].as_str() != Some("human") && (dataset_type != "flow" || !allow_agent) {
        return Err(fail_identity(
            "IDENTITY_VERDICT_HUMAN_REQUIRED",
            "Human reviewer provenance is required by default; preauthorized_agent requires explicit Product/Waste Flow opt-in.",
        ));
    }
    if reviewed_ms < parsed.issued_ms || reviewed_ms > now_ms {
        return Err(fail_identity(
            "IDENTITY_VERDICT_EXPIRED",
            "reviewer.reviewedAt must satisfy issuedAt <= reviewedAt <= now <= expiresAt.",
        ));
    }
    let dispositions = parse_candidate_dispositions(
        request.get("candidateDispositions"),
        "candidateDispositions",
    )?;
    let reused_target = match request.get("reusedTarget") {
        None | Some(Value::Null) => Value::Null,
        Some(raw_reused) => parse_reused_target(raw_reused, "reusedTarget")?,
    };
    let candidates = parsed.binding["candidates"].as_array().unwrap();
    if candidates.len() != dispositions.len() {
        return Err(fail_identity(
            "IDENTITY_VERDICT_CANDIDATE_DRIFT",
            "candidateDispositions must provide an exact 1-to-1 disposition for every preflight candidate.",
        ));
    }
    for (cand, disp) in candidates.iter().zip(dispositions.iter()) {
        if cand["id"] != disp["id"] || cand["version"] != disp["version"] {
            return Err(fail_identity(
                "IDENTITY_VERDICT_CANDIDATE_DRIFT",
                "candidateDispositions identities do not match preflight candidates.",
            ));
        }
    }
    if decision == "distinct" {
        if !reused_target.is_null() {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                "reusedTarget must be omitted or null when decision is distinct.",
            ));
        }
        if dispositions
            .iter()
            .any(|d| d["disposition"].as_str() == Some("reuse"))
        {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                "Cannot issue decision=distinct while a candidate disposition is reuse.",
            ));
        }
    } else {
        if reused_target.is_null() {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                "reusedTarget is required when decision is reuse.",
            ));
        }
        let Some(matched_idx) = candidates.iter().position(|c| {
            c["id"] == reused_target["id"]
                && c["version"] == reused_target["version"]
                && c["contentDigest"] == reused_target["contentDigest"]
        }) else {
            return Err(fail_identity(
                "IDENTITY_VERDICT_CANDIDATE_DRIFT",
                "reusedTarget must match an exact candidate (id, version, contentDigest) from preflight.",
            ));
        };
        if dispositions[matched_idx]["disposition"].as_str() != Some("reuse") {
            return Err(fail_identity(
                "IDENTITY_INPUT_INVALID",
                "The candidate selected as reusedTarget must have disposition reuse.",
            ));
        }
    }
    let partial_ack = require_json_text(
        request.get("partialSearchAcknowledgment"),
        "partialSearchAcknowledgment",
    )?;
    let provenance_disclosure = if reviewer["kind"].as_str() == Some("human") {
        "human_reviewed"
    } else {
        "preauthorized_agent_not_human"
    };
    let mut body = Map::new();
    body.insert(
        "schemaVersion".to_string(),
        json!(IDENTITY_VERDICT_SCHEMA_VERSION),
    );
    body.insert("type".to_string(), parsed.binding["type"].clone());
    body.insert("flowType".to_string(), parsed.binding["flowType"].clone());
    body.insert("preflight".to_string(), Value::Object(parsed.binding));
    body.insert("decision".to_string(), json!(decision));
    body.insert("reusedTarget".to_string(), reused_target);
    body.insert("reviewer".to_string(), reviewer);
    body.insert(
        "provenanceDisclosure".to_string(),
        json!(provenance_disclosure),
    );
    body.insert(
        "candidateDispositions".to_string(),
        Value::Array(dispositions),
    );
    body.insert(
        "partialSearchAcknowledgment".to_string(),
        json!(partial_ack),
    );
    let verdict_digest = content_digest(&Value::Object(body.clone()));
    body.insert("verdictDigest".to_string(), json!(verdict_digest));
    body.insert(
        "authorizesCreate".to_string(),
        json!(decision == "distinct"),
    );
    body.insert("mutatesData".to_string(), json!(false));
    Ok(Value::Object(body))
}

pub fn apply_identity_preflight_action(
    dataset_type: &str,
    request: &Map<String, Value>,
    input_path: &str,
    now_iso: &str,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let preflight = build_identity_preflight(dataset_type, request, now_iso)?;
    let decision_status = preflight["decisionStatus"].as_str().unwrap();
    let cand_count = preflight["candidates"].as_array().unwrap().len();
    let cov = &preflight["searchCoverage"];
    value.data = preflight.clone();
    value.outcome = format!("identity_preflight_{decision_status}");
    value.context["effectiveInput"] = json!({
        "inputPath": input_path,
        "targetId": preflight["targetId"],
        "targetVersion": preflight["targetVersion"],
        "candidateCount": cand_count,
    });
    value.completeness = json!({
        "scope": cov["scope"],
        "returned": cov["returned"],
        "total": cov["total"],
        "truncated": cov["truncated"],
        "sufficientForAdmission": cov["sufficientForAdmission"],
        "completeCatalogueSearched": false,
        "globalAbsenceProven": false,
        "checkedInputsOnly": true,
    });
    let coverage_disclosure = format!(
        "bounded scope={} (completeCatalogueSearched=false, globalAbsenceProven=false; {})",
        cov["scope"].as_str().unwrap(),
        cov["unsearchedNote"].as_str().unwrap()
    );
    if decision_status == "insufficient_search" {
        value.status = "failed".to_string();
        value.summary = format!(
            "{dataset_type} identity preflight failed closed: bounded search coverage is insufficient for identity admission ({coverage_disclosure})."
        );
        value.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Precondition,
            code: "IDENTITY_SEARCH_INSUFFICIENT".to_string(),
            message: value.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
        value.next_actions = vec![NextAction {
            description: "Broaden bounded search coverage until sufficientForAdmission is true, then run identity-preflight again.".to_string(),
            command: String::new(),
        }];
    } else if decision_status == "manual_review" {
        value.summary = format!(
            "{dataset_type} identity preflight requires manual review ({cand_count} candidate(s), truncated={}, {coverage_disclosure}); supply a content-bound identity-verdict before create.",
            cov["truncated"].as_bool().unwrap()
        );
        value.next_actions = vec![NextAction {
            description: "Review every candidate and issue a content-bound distinct or reuse verdict receipt with identity-verdict before dataset create.".to_string(),
            command: format!("tiangong-lca dataset {dataset_type} identity-verdict --input verdict-request.json --output verdict.json --json"),
        }];
    } else {
        value.summary = format!(
            "{dataset_type} identity preflight found 0 candidates in checked scope ({coverage_disclosure}); no dataset was mutated."
        );
        value.next_actions = vec![NextAction {
            description: "Attach this preflight artifact (or an explicit identity-verdict receipt when --require-identity-verdict is used) to dataset create --dry-run.".to_string(),
            command: String::new(),
        }];
    }
    Ok(preflight)
}

pub fn apply_identity_verdict_action(
    dataset_type: &str,
    request: &Map<String, Value>,
    input_path: &str,
    now_iso: &str,
    is_windows: bool,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let verdict = build_identity_verdict(dataset_type, request, now_iso)?;
    let decision = verdict["decision"].as_str().unwrap();
    let preflight = &verdict["preflight"];
    let reviewer = &verdict["reviewer"];
    let cov = &preflight["searchCoverage"];
    value.data = verdict.clone();
    value.outcome = if decision == "distinct" {
        "identity_verdict_distinct".to_string()
    } else {
        "identity_verdict_reuse".to_string()
    };
    value.context["effectiveInput"] = json!({
        "inputPath": input_path,
        "preflightDigest": preflight["preflightDigest"],
        "decision": decision,
        "reviewerKind": reviewer["kind"],
    });
    value.completeness = json!({
        "scope": cov["scope"],
        "candidateCount": preflight["candidates"].as_array().unwrap().len(),
        "completeCatalogueSearched": false,
        "globalAbsenceProven": false,
        "checkedInputsOnly": true,
        "mutatesData": false,
    });
    let reviewer_label = if reviewer["kind"].as_str() == Some("preauthorized_agent") {
        format!(
            "{} ({}, agent={}, auth={}, pin={})",
            verdict["provenanceDisclosure"].as_str().unwrap(),
            reviewer["reviewerId"].as_str().unwrap(),
            reviewer["agentId"].as_str().unwrap(),
            reviewer["authorizationRef"].as_str().unwrap(),
            reviewer["hostContractPin"].as_str().unwrap(),
        )
    } else {
        format!(
            "{} ({})",
            verdict["provenanceDisclosure"].as_str().unwrap(),
            reviewer["reviewerId"].as_str().unwrap(),
        )
    };
    let bounds_label = format!(
        "bounded scope={} (completeCatalogueSearched=false, globalAbsenceProven=false)",
        cov["scope"].as_str().unwrap()
    );
    if decision == "distinct" {
        value.summary = format!(
            "{dataset_type} identity verdict recorded distinct by {reviewer_label} for {}@{} over {bounds_label}; no dataset was mutated.",
            preflight["targetId"].as_str().unwrap(),
            preflight["targetVersion"].as_str().unwrap(),
        );
        value.next_actions = vec![NextAction {
            description: "Pass this content-bound verdict receipt to dataset create --dry-run and then create.".to_string(),
            command: String::new(),
        }];
    } else {
        let reused = &verdict["reusedTarget"];
        let rid = reused["id"].as_str().unwrap();
        let rver = reused["version"].as_str().unwrap();
        let rdig = reused["contentDigest"].as_str().unwrap();
        value.summary = format!(
            "{dataset_type} identity verdict by {reviewer_label} selected reuse of {rid}@{rver} (digest={rdig}) over {bounds_label}; create is blocked and no dataset was mutated."
        );
        value.next_actions = vec![NextAction {
            description: format!(
                "Inspect and reuse existing {dataset_type} {rid}@{rver} (digest={rdig})."
            ),
            command: format!(
                "tiangong-lca dataset {dataset_type} get --id {} --version {} --json",
                shell_argument(rid, is_windows),
                shell_argument(rver, is_windows),
            ),
        }];
    }
    Ok(verdict)
}

pub fn identity_preflight_summary(report: &Value) -> Value {
    json!({
        "schemaVersion": report["schemaVersion"],
        "type": report["type"],
        "flowType": report["flowType"],
        "targetId": report["targetId"],
        "targetVersion": report["targetVersion"],
        "targetContentDigest": report["targetContentDigest"],
        "decisionStatus": report["decisionStatus"],
        "preflightDigest": report["preflightDigest"],
        "candidateSetDigest": report["candidateSetDigest"],
        "candidateCount": report["candidates"].as_array().unwrap().len(),
        "issuedAt": report["issuedAt"],
        "expiresAt": report["expiresAt"],
        "searchCoverage": report["searchCoverage"],
        "checkedInputsOnly": report["checkedInputsOnly"],
        "mutatesData": report["mutatesData"],
    })
}

pub fn identity_verdict_summary(report: &Value) -> Value {
    let preflight = &report["preflight"];
    json!({
        "schemaVersion": report["schemaVersion"],
        "type": report["type"],
        "flowType": report["flowType"],
        "decision": report["decision"],
        "reusedTarget": report["reusedTarget"],
        "preflightDigest": preflight["preflightDigest"],
        "verdictDigest": report["verdictDigest"],
        "candidateSetDigest": preflight["candidateSetDigest"],
        "candidateDispositionCount": report["candidateDispositions"].as_array().unwrap().len(),
        "reviewer": report["reviewer"],
        "provenanceDisclosure": report["provenanceDisclosure"],
        "authorizesCreate": report["authorizesCreate"],
        "mutatesData": report["mutatesData"],
    })
}

pub fn apply_identity_failure_disclosure(value: &mut CommandResult, err: &AppError) {
    if err.is_input
        && let Some(details) = err.details.as_deref().and_then(Value::as_object)
        && details.get("partialSearchDisclosed") == Some(&Value::Bool(true))
    {
        let cov = &details["searchCoverage"];
        value.data["details"] = Value::Object(details.clone());
        value.completeness = json!({
            "scope": cov["scope"],
            "returned": cov["returned"],
            "total": cov["total"],
            "truncated": cov["truncated"],
            "sufficientForAdmission": cov["sufficientForAdmission"],
            "completeCatalogueSearched": false,
            "globalAbsenceProven": false,
            "checkedInputsOnly": true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTOR: &str = "11111111-1111-4111-8111-111111111111";
    const ENV_URL: &str = "https://example.supabase.co";
    const TARGET_ID: &str = "22222222-2222-4222-8222-222222222222";
    const CAND_A: &str = "33333333-3333-4333-8333-333333333333";
    const CAND_B: &str = "44444444-4444-4444-8444-444444444444";
    const NOW: &str = "2026-04-01T12:00:00.000Z";

    fn flow_doc(id: &str, ver: &str, flow_type: &str) -> Value {
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": id }
                },
                "modellingAndValidation": {
                    "LCIMethod": { "typeOfDataSet": flow_type }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    fn process_doc(id: &str, ver: &str) -> Value {
        json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": id }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    fn coverage(returned: usize, total: Value, truncated: bool, sufficient: bool) -> Value {
        json!({
            "scope": "combined",
            "queries": ["electricity"],
            "returned": returned,
            "total": total,
            "truncated": truncated,
            "candidateBudget": 50,
            "sufficientForAdmission": sufficient,
            "unsearchedNote": "bounded query only"
        })
    }

    #[test]
    fn preflight_verdict_happy_paths_and_summaries() {
        let cand_doc = flow_doc(CAND_A, "01.00.000", "Product flow");
        let cand_digest = content_digest(&cand_doc);
        let cand_b_digest = "a".repeat(64);
        let req = json!({
            "target": flow_doc(TARGET_ID, "01.00.000", "Product flow"),
            "expectedActor": ACTOR,
            "expectedEnvironment": "http://127.0.0.1:8080",
            "candidates": [
                { "id": CAND_B, "version": "01.00.000", "stateCode": 100, "contentDigest": cand_b_digest, "summary": "B" },
                { "id": CAND_A, "version": "01.00.000", "stateCode": 0, "content": cand_doc, "contentDigest": cand_digest, "summary": "A" }
            ],
            "searchCoverage": coverage(2, json!(2), false, true),
            "issuedAt": "2026-04-01T11:30:00Z",
            "freshnessWindowSeconds": 7200
        });
        let mut res = CommandResult::new("dataset flow identity-preflight");
        res.context = json!({});
        let preflight = apply_identity_preflight_action(
            "flow",
            req.as_object().unwrap(),
            "in.json",
            NOW,
            &mut res,
        )
        .unwrap();
        assert_eq!(res.outcome, "identity_preflight_manual_review");
        assert_eq!(preflight["candidates"][0]["id"], CAND_A);
        let ps = identity_preflight_summary(&preflight);
        assert_eq!(ps["candidateCount"], 2);

        // Distinct verdict via preauthorized_agent on flow.
        let v_req = json!({
            "preflight": preflight,
            "decision": "distinct",
            "reviewer": {
                "kind": "preauthorized_agent",
                "reviewerId": "rev-1",
                "reviewedAt": "2026-04-01T11:45:00Z",
                "agentId": "agent-1",
                "authorizationRef": "auth-1",
                "hostContractPin": "pin-1"
            },
            "candidateDispositions": [
                { "id": CAND_B, "version": "01.00.000", "disposition": "distinct", "reason": "diff", "evidenceRefs": ["ref-1"] },
                { "id": CAND_A, "version": "01.00.000", "disposition": "distinct", "reason": "diff" }
            ],
            "partialSearchAcknowledgment": "checked bounded scope",
            "allowPreauthorizedAgentProfile": true
        });
        let mut vres = CommandResult::new("dataset flow identity-verdict");
        vres.context = json!({});
        let verdict = apply_identity_verdict_action(
            "flow",
            v_req.as_object().unwrap(),
            "v.json",
            NOW,
            false,
            &mut vres,
        )
        .unwrap();
        assert_eq!(vres.outcome, "identity_verdict_distinct");
        assert_eq!(verdict["authorizesCreate"], true);
        let vs = identity_verdict_summary(&verdict);
        assert_eq!(vs["candidateDispositionCount"], 2);

        // Reuse verdict via human reviewer.
        let reuse_req = json!({
            "preflight": preflight,
            "decision": "reuse",
            "reusedTarget": { "id": CAND_A, "version": "01.00.000", "contentDigest": cand_digest },
            "reviewer": { "kind": "human", "reviewerId": "alice", "reviewedAt": "2026-04-01T11:50:00Z" },
            "candidateDispositions": [
                { "id": CAND_A, "version": "01.00.000", "disposition": "reuse", "reason": "same" },
                { "id": CAND_B, "version": "01.00.000", "disposition": "distinct", "reason": "diff" }
            ],
            "partialSearchAcknowledgment": "ack"
        });
        let mut rres = CommandResult::new("dataset flow identity-verdict");
        rres.context = json!({});
        let rverdict = apply_identity_verdict_action(
            "flow",
            reuse_req.as_object().unwrap(),
            "r.json",
            NOW,
            true,
            &mut rres,
        )
        .unwrap();
        assert_eq!(rres.outcome, "identity_verdict_reuse");
        assert_eq!(rverdict["authorizesCreate"], false);

        // Clear-in-checked-scope + insufficient_search on process.
        let clear_req = json!({
            "target": process_doc(TARGET_ID, "01.00.000"),
            "expectedActor": ACTOR,
            "expectedEnvironment": ENV_URL,
            "candidates": [],
            "searchCoverage": {
                "scope": "public",
                "queries": ["steel"],
                "returned": 0,
                "total": null,
                "truncated": false,
                "candidateBudget": null,
                "sufficientForAdmission": true,
                "unsearchedNote": "bounded"
            },
            "expiresAt": "2026-04-01T13:00:00Z"
        });
        let mut cres = CommandResult::new("dataset process identity-preflight");
        cres.context = json!({});
        let cpre = apply_identity_preflight_action(
            "process",
            clear_req.as_object().unwrap(),
            "p.json",
            NOW,
            &mut cres,
        )
        .unwrap();
        assert_eq!(cres.outcome, "identity_preflight_clear_in_checked_scope");
        assert_eq!(cpre["flowType"], Value::Null);

        let mut insuff_req = clear_req.clone();
        insuff_req["searchCoverage"]["sufficientForAdmission"] = json!(false);
        let mut ires = CommandResult::new("dataset process identity-preflight");
        ires.context = json!({});
        let ipre = apply_identity_preflight_action(
            "process",
            insuff_req.as_object().unwrap(),
            "i.json",
            NOW,
            &mut ires,
        )
        .unwrap();
        assert_eq!(ires.status, "failed");
        assert_eq!(
            ires.error.as_ref().unwrap().code,
            "IDENTITY_SEARCH_INSUFFICIENT"
        );

        // Verdict on insufficient preflight discloses details.
        let iv_req = json!({
            "preflight": ipre,
            "decision": "distinct",
            "reviewer": { "kind": "human", "reviewerId": "h", "reviewedAt": NOW },
            "candidateDispositions": [],
            "partialSearchAcknowledgment": "ack"
        });
        let err = build_identity_verdict("process", iv_req.as_object().unwrap(), NOW).unwrap_err();
        assert_eq!(err.code, "IDENTITY_SEARCH_INSUFFICIENT");
        let mut fail_res = CommandResult::new("dataset process identity-verdict");
        apply_identity_failure_disclosure(&mut fail_res, &err);
        assert_eq!(fail_res.completeness["sufficientForAdmission"], false);
    }

    #[test]
    fn identity_validation_errors_cover_all_guards() {
        assert_eq!(
            exact_string(Some(&json!(1)), "x").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            exact_string(Some(&json!(" a ")), "x").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            exact_uuid(Some(&json!("BAD")), "u").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            exact_version(Some(&json!("1.0.0")), "v").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            exact_sha256(Some(&json!("short")), "h").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            strict_origin(Some(&json!("not-a-url")), "o")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            strict_origin(Some(&json!("http://example.com")), "o")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            strict_iso_utc(Some(&json!("2026-01-01")), "t")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            strict_iso_utc(Some(&json!("2026-02-30T00:00:00Z")), "t")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(safe_int(Some(&json!(1.0))), Some(1));
        assert_eq!(safe_int(Some(&json!(1.5))), None);

        // Competing wrapper & flow types.
        let mut bad_flow = flow_doc(TARGET_ID, "01.00.000", "Product flow");
        bad_flow["processDataSet"] = json!({});
        assert_eq!(
            extract_identity_target_info("flow", Some(&bad_flow), "t")
                .err()
                .unwrap()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            extract_identity_target_info(
                "flow",
                Some(&flow_doc(TARGET_ID, "01.00.000", "Elementary flow")),
                "t"
            )
            .err()
            .unwrap()
            .code,
            "IDENTITY_ADMISSION_TYPE_EXCLUDED"
        );
        assert_eq!(
            extract_identity_target_info(
                "flow",
                Some(&flow_doc(TARGET_ID, "01.00.000", "Other")),
                "t"
            )
            .err()
            .unwrap()
            .code,
            "IDENTITY_ADMISSION_TYPE_UNSUPPORTED"
        );

        // Preflight request guard errors.
        let base_req = json!({
            "target": process_doc(TARGET_ID, "01.00.000"),
            "expectedActor": ACTOR,
            "expectedEnvironment": ENV_URL,
            "candidates": [],
            "searchCoverage": coverage(0, Value::Null, false, true)
        });
        let mut r = base_req.clone();
        r["extra"] = json!(1);
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut r = base_req.clone();
        r["expiresAt"] = json!("2026-04-01T13:00:00Z");
        r["freshnessWindowSeconds"] = json!(60);
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut r = base_req.clone();
        r["issuedAt"] = json!("2026-04-01T13:00:00Z");
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut r = base_req.clone();
        r["freshnessWindowSeconds"] = json!(0);
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut r = base_req.clone();
        r["issuedAt"] = json!("2026-04-01T10:00:00Z");
        r["expiresAt"] = json!("2026-04-01T10:00:00Z");
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut r = base_req.clone();
        r["issuedAt"] = json!("2026-04-01T10:00:00Z");
        r["expiresAt"] = json!("2026-04-01T11:00:00Z");
        assert_eq!(
            build_identity_preflight("process", r.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_EXPIRED"
        );

        // Search coverage errors.
        let mut cov = coverage(0, Value::Null, false, true);
        cov["scope"] = json!("bad");
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["queries"] = json!("bad");
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["queries"] = json!([]);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["returned"] = json!(-1);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let cov = coverage(1, Value::Null, false, true);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let cov = coverage(0, json!(-1), false, true);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["truncated"] = json!("no");
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let cov = coverage(0, json!(5), false, true);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["candidateBudget"] = json!(0);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(2, json!(2), false, true);
        cov["candidateBudget"] = json!(1);
        assert_eq!(
            parse_search_coverage(Some(&cov), 2, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["sufficientForAdmission"] = json!("yes");
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, false, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut cov = coverage(0, Value::Null, false, true);
        cov["completeCatalogueSearched"] = json!(true);
        cov["globalAbsenceProven"] = json!(false);
        assert_eq!(
            parse_search_coverage(Some(&cov), 0, true, "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );

        // Request candidate errors.
        assert_eq!(
            parse_preflight_request_candidates("flow", Some(&json!("bad")))
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            parse_preflight_request_candidates(
                "flow",
                Some(&json!([{"id": CAND_A, "version": "01.00.000", "stateCode": "x", "contentDigest": "a".repeat(64), "summary": "s"}]))
            ).unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        let mismatch_doc = flow_doc(CAND_B, "01.00.000", "Product flow");
        assert_eq!(
            parse_preflight_request_candidates(
                "flow",
                Some(&json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "content": mismatch_doc, "summary": "s"}]))
            ).unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        let ok_doc = flow_doc(CAND_A, "01.00.000", "Product flow");
        assert_eq!(
            parse_preflight_request_candidates(
                "flow",
                Some(&json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "content": ok_doc, "contentDigest": "b".repeat(64), "summary": "s"}]))
            ).unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        let dup_entry = json!({"id": CAND_A, "version": "01.00.000", "stateCode": 0, "contentDigest": "a".repeat(64), "summary": "s"});
        assert_eq!(
            parse_preflight_request_candidates("flow", Some(&json!([dup_entry, dup_entry])))
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );

        // Artifact candidate errors.
        assert_eq!(
            parse_artifact_candidates(Some(&json!("bad")), "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            parse_artifact_candidates(Some(&json!([{"id": CAND_A, "version": "01.00.000", "stateCode": "bad", "contentDigest": "a".repeat(64), "summary": "s"}])), "c").unwrap_err().code,
            "IDENTITY_INPUT_INVALID"
        );
        assert_eq!(
            parse_artifact_candidates(Some(&json!([dup_entry, dup_entry])), "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let entry_b = json!({"id": CAND_B, "version": "01.00.000", "stateCode": 0, "contentDigest": "a".repeat(64), "summary": "s"});
        assert_eq!(
            parse_artifact_candidates(Some(&json!([entry_b, dup_entry])), "c")
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );

        // Preflight core & verdict error branches.
        let valid_preflight = build_identity_preflight(
            "flow",
            json!({
                "target": flow_doc(TARGET_ID, "01.00.000", "Waste flow"),
                "expectedActor": ACTOR,
                "expectedEnvironment": ENV_URL,
                "candidates": [dup_entry],
                "searchCoverage": coverage(1, json!(1), false, true)
            })
            .as_object()
            .unwrap(),
            NOW,
        )
        .unwrap();

        let mut p = valid_preflight.clone();
        p["schemaVersion"] = json!("bad");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut p = valid_preflight.clone();
        p["mutatesData"] = json!(true);
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut p = valid_preflight.clone();
        p["type"] = json!("source");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut p = valid_preflight.clone();
        p["flowType"] = json!("Elementary flow");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_ADMISSION_TYPE_EXCLUDED"
        );
        let mut p = valid_preflight.clone();
        p["flowType"] = json!("Other");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_ADMISSION_TYPE_UNSUPPORTED"
        );
        let mut p = valid_preflight.clone();
        p["type"] = json!("process");
        p["flowType"] = json!("Product flow");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut p = valid_preflight.clone();
        p["decisionStatus"] = json!("bad");
        assert_eq!(
            parse_preflight_core(Some(&p), "p").err().unwrap().code,
            "IDENTITY_INPUT_INVALID"
        );

        let base_verdict = json!({
            "preflight": valid_preflight,
            "decision": "distinct",
            "reviewer": { "kind": "human", "reviewerId": "u", "reviewedAt": NOW },
            "candidateDispositions": [
                { "id": CAND_A, "version": "01.00.000", "disposition": "distinct", "reason": "ok" }
            ],
            "partialSearchAcknowledgment": "ack"
        });
        // Drift on candidateSetDigest.
        let mut v = base_verdict.clone();
        v["preflight"]["candidateSetDigest"] = json!("0".repeat(64));
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_CANDIDATE_DRIFT"
        );
        // Drift on preflightDigest.
        let mut v = base_verdict.clone();
        v["preflight"]["preflightDigest"] = json!("0".repeat(64));
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_PREFLIGHT_DIGEST_MISMATCH"
        );
        // Type drift.
        assert_eq!(
            build_identity_verdict("process", base_verdict.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_TYPE_DRIFT"
        );
        // Expired preflight.
        assert_eq!(
            build_identity_verdict(
                "flow",
                base_verdict.as_object().unwrap(),
                "2026-04-02T00:00:00Z"
            )
            .unwrap_err()
            .code,
            "IDENTITY_VERDICT_EXPIRED"
        );
        // Invalid decision / allowPreauthorizedAgentProfile / reviewer kind / human required / reviewedAt out of range.
        let mut v = base_verdict.clone();
        v["decision"] = json!("other");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["allowPreauthorizedAgentProfile"] = json!("yes");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["reviewer"] = json!({"kind": "bot"});
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["reviewer"] = json!({
            "kind": "preauthorized_agent",
            "reviewerId": "r",
            "reviewedAt": NOW,
            "agentId": "a",
            "authorizationRef": "ref",
            "hostContractPin": "pin"
        });
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_HUMAN_REQUIRED"
        );
        let mut v = base_verdict.clone();
        v["reviewer"]["reviewedAt"] = json!("2026-04-01T11:00:00Z");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_EXPIRED"
        );

        // Dispositions & reusedTarget errors.
        let mut v = base_verdict.clone();
        v["candidateDispositions"] = json!("bad");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["candidateDispositions"][0]["disposition"] = json!("bad");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["candidateDispositions"][0]["evidenceRefs"] = json!("bad");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        let d0 = v["candidateDispositions"][0].clone();
        v["candidateDispositions"] = json!([d0, d0]);
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["candidateDispositions"] = json!([]);
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_CANDIDATE_DRIFT"
        );
        let mut v = base_verdict.clone();
        v["candidateDispositions"][0]["id"] = json!(CAND_B);
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_CANDIDATE_DRIFT"
        );
        let mut v = base_verdict.clone();
        v["reusedTarget"] =
            json!({"id": CAND_A, "version": "01.00.000", "contentDigest": "a".repeat(64)});
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["candidateDispositions"][0]["disposition"] = json!("reuse");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["decision"] = json!("reuse");
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );
        let mut v = base_verdict.clone();
        v["decision"] = json!("reuse");
        v["reusedTarget"] =
            json!({"id": CAND_B, "version": "01.00.000", "contentDigest": "a".repeat(64)});
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_CANDIDATE_DRIFT"
        );
        let mut v = base_verdict.clone();
        v["decision"] = json!("reuse");
        v["reusedTarget"] =
            json!({"id": CAND_A, "version": "01.00.000", "contentDigest": "a".repeat(64)});
        assert_eq!(
            build_identity_verdict("flow", v.as_object().unwrap(), NOW)
                .unwrap_err()
                .code,
            "IDENTITY_INPUT_INVALID"
        );

        // Cover remaining helper / propagation / tie-breaker branches to 100%.
        for bad_none in [
            exact_uuid(None, "u"),
            exact_version(None, "v"),
            exact_sha256(None, "h"),
            strict_origin(None, "o"),
        ] {
            assert!(bad_none.is_err());
        }
        assert!(strict_iso_utc(None, "t").is_err());
        assert_eq!(safe_int(None), None);
        assert!(extract_identity_target_info("process", Some(&json!({})), "t").is_err());
        assert!(
            extract_identity_target_info("process", Some(&json!({"processDataSet": {}})), "t")
                .is_err()
        );
        assert!(
            extract_identity_target_info(
                "process",
                Some(&json!({"processDataSet": {"processInformation": {}}})),
                "t"
            )
            .is_err()
        );
        assert!(
            extract_identity_target_info(
                "process",
                Some(
                    &json!({"processDataSet": {"processInformation": {"dataSetInformation": {}}}})
                ),
                "t"
            )
            .is_err()
        );
        assert!(extract_identity_target_info("process", Some(&json!({"processDataSet": {"processInformation": {"dataSetInformation": {}}, "administrativeInformation": {}}})), "t").is_err());
        assert!(extract_identity_target_info("process", Some(&json!({"processDataSet": {"processInformation": {"dataSetInformation": {"common:UUID": "bad"}}, "administrativeInformation": {"publicationAndOwnership": {}}}})), "t").is_err());
        assert!(extract_identity_target_info("process", Some(&json!({"processDataSet": {"processInformation": {"dataSetInformation": {"common:UUID": TARGET_ID}}, "administrativeInformation": {"publicationAndOwnership": {"common:dataSetVersion": "bad"}}}})), "t").is_err());
        assert!(extract_identity_target_info("flow", Some(&json!({})), "t").is_err());

        // Search coverage remaining guards.
        assert!(parse_search_coverage(Some(&json!(1)), 0, false, "c").is_err());
        let mut cov_x = coverage(0, Value::Null, false, true);
        cov_x["extra"] = json!(1);
        assert!(parse_search_coverage(Some(&cov_x), 0, false, "c").is_err());
        let mut cov_q = coverage(0, Value::Null, false, true);
        cov_q["queries"] = json!([""]);
        assert!(parse_search_coverage(Some(&cov_q), 0, false, "c").is_err());
        let mut cov_n = coverage(0, Value::Null, false, true);
        cov_n["unsearchedNote"] = json!("");
        assert!(parse_search_coverage(Some(&cov_n), 0, false, "c").is_err());

        // Candidate sorting tie-breaker (same id, different versions) + request & artifact candidate guards.
        let c_v2 = json!({"id": CAND_A, "version": "01.00.002", "stateCode": 0, "contentDigest": "a".repeat(64), "summary": "s"});
        let c_v1 = json!({"id": CAND_A, "version": "01.00.001", "stateCode": 0, "contentDigest": "a".repeat(64), "summary": "s"});
        let sorted =
            parse_preflight_request_candidates("flow", Some(&json!([c_v2, c_v1]))).unwrap();
        assert_eq!(sorted[0]["version"], json!("01.00.001"));
        for bad_cand in [
            json!([1]),
            json!([{"extra": 1}]),
            json!([{"id": "bad"}]),
            json!([{"id": CAND_A, "version": "bad"}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "summary": ""}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "summary": "s", "content": {}}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "summary": "s", "content": {"flowDataSet": {}}}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "summary": "s", "content": ok_doc, "contentDigest": "short"}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "summary": "s", "contentDigest": "short"}]),
        ] {
            assert!(parse_preflight_request_candidates("flow", Some(&bad_cand)).is_err());
        }
        for bad_art in [
            json!([1]),
            json!([{"extra": 1}]),
            json!([{"id": "bad"}]),
            json!([{"id": CAND_A, "version": "bad"}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "contentDigest": "short"}]),
            json!([{"id": CAND_A, "version": "01.00.000", "stateCode": 0, "contentDigest": "a".repeat(64), "summary": ""}]),
        ] {
            assert!(parse_artifact_candidates(Some(&bad_art), "c").is_err());
        }

        // Preflight top-level propagation sites.
        assert!(
            build_identity_preflight("process", base_req.as_object().unwrap(), "bad-now").is_err()
        );
        for (k, val) in [
            ("expectedActor", json!("bad")),
            ("expectedEnvironment", json!("bad")),
            ("issuedAt", json!("bad")),
            ("expiresAt", json!("bad")),
            ("candidates", json!(1)),
            ("searchCoverage", json!(1)),
        ] {
            let mut r = base_req.clone();
            r[k] = val;
            assert!(build_identity_preflight("process", r.as_object().unwrap(), NOW).is_err());
        }

        // Preflight core propagation sites.
        assert!(parse_preflight_core(Some(&json!(1)), "p").is_err());
        let mut p_extra = valid_preflight.clone();
        p_extra["extra"] = json!(1);
        assert!(parse_preflight_core(Some(&p_extra), "p").is_err());
        for (k, val) in [
            ("targetId", json!("bad")),
            ("targetVersion", json!("bad")),
            ("targetContentDigest", json!("bad")),
            ("expectedActor", json!("bad")),
            ("expectedEnvironment", json!("bad")),
            ("issuedAt", json!("bad")),
            ("expiresAt", json!("bad")),
            ("searchCoverage", json!(1)),
            ("candidates", json!(1)),
            ("candidateSetDigest", json!("bad")),
            ("preflightDigest", json!("bad")),
        ] {
            let mut p = valid_preflight.clone();
            p[k] = val;
            assert!(parse_preflight_core(Some(&p), "p").is_err());
        }
        let mut p_win = valid_preflight.clone();
        p_win["expiresAt"] = p_win["issuedAt"].clone();
        assert!(parse_preflight_core(Some(&p_win), "p").is_err());

        // Reviewer / dispositions / reusedTarget / verdict propagation sites.
        assert!(
            build_identity_verdict("flow", base_verdict.as_object().unwrap(), "bad-now").is_err()
        );
        let mut v_ex = base_verdict.clone();
        v_ex["extra"] = json!(1);
        assert!(build_identity_verdict("flow", v_ex.as_object().unwrap(), NOW).is_err());
        let mut v_ack = base_verdict.clone();
        v_ack["partialSearchAcknowledgment"] = json!("");
        assert!(build_identity_verdict("flow", v_ack.as_object().unwrap(), NOW).is_err());
        for bad_rev in [
            json!(1),
            json!({"kind": "human", "extra": 1}),
            json!({"kind": "human", "reviewerId": ""}),
            json!({"kind": "human", "reviewerId": "r", "reviewedAt": "bad"}),
            json!({"kind": "preauthorized_agent", "extra": 1}),
            json!({"kind": "preauthorized_agent", "reviewerId": ""}),
            json!({"kind": "preauthorized_agent", "reviewerId": "r", "reviewedAt": "bad"}),
            json!({"kind": "preauthorized_agent", "reviewerId": "r", "reviewedAt": NOW, "agentId": ""}),
            json!({"kind": "preauthorized_agent", "reviewerId": "r", "reviewedAt": NOW, "agentId": "a", "authorizationRef": ""}),
            json!({"kind": "preauthorized_agent", "reviewerId": "r", "reviewedAt": NOW, "agentId": "a", "authorizationRef": "ref", "hostContractPin": ""}),
        ] {
            let mut v = base_verdict.clone();
            v["allowPreauthorizedAgentProfile"] = json!(true);
            v["reviewer"] = bad_rev;
            assert!(build_identity_verdict("flow", v.as_object().unwrap(), NOW).is_err());
        }
        for bad_disp in [
            json!([1]),
            json!([{"extra": 1}]),
            json!([{"id": "bad"}]),
            json!([{"id": CAND_A, "version": "bad"}]),
            json!([{"id": CAND_A, "version": "01.00.000", "disposition": "distinct", "reason": ""}]),
            json!([{"id": CAND_A, "version": "01.00.000", "disposition": "distinct", "reason": "r", "evidenceRefs": [""]}]),
        ] {
            let mut v = base_verdict.clone();
            v["candidateDispositions"] = bad_disp;
            assert!(build_identity_verdict("flow", v.as_object().unwrap(), NOW).is_err());
        }
        for bad_reused in [
            json!(1),
            json!({"extra": 1}),
            json!({"id": "bad"}),
            json!({"id": CAND_A, "version": "bad"}),
            json!({"id": CAND_A, "version": "01.00.000", "contentDigest": "short"}),
        ] {
            let mut v = base_verdict.clone();
            v["decision"] = json!("reuse");
            v["candidateDispositions"][0]["disposition"] = json!("reuse");
            v["reusedTarget"] = bad_reused;
            assert!(build_identity_verdict("flow", v.as_object().unwrap(), NOW).is_err());
        }
        assert_eq!(safe_int(Some(&json!(i64::MIN))), None);
        assert_eq!(safe_int(Some(&json!(i64::MAX))), None);
    }
}
