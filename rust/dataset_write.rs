use crate::dataset_local::{json_deep_equal, require_content};
use crate::dataset_remote::{
    DatasetQueryParams, dataset_kind, dataset_read_page, dataset_table, encode_uri_component,
    is_exact_version,
};
use crate::envelope::{
    AppError, ArtifactRecord, CommandErrorBody, CommandErrorCategory, CommandResult, WarningRecord,
    assert_separate_command_files, attach_reply_template, command_failure, content_digest,
    format_utc_iso8601, parse_strict_options, render_command_help, render_result,
    require_json_object, require_text, resolve_path, sha256_hex, stringify_json,
    write_command_output_checked, write_private_file_atomic,
};
use crate::identity::{
    assert_identity_admission_fresh, parse_identity_admission_request,
    verify_identity_admission_for_create,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, ResolvedUserSession, SupabaseRestRuntime, assert_online,
    build_supabase_auth_headers, fetch_current_user, http_request_text,
    require_supabase_rest_runtime, resolve_user_session, trim_env, with_state_file_lock,
};
use crate::tidas_exec::TidasRunner;
use crate::validation::{
    assert_flow_reference_property_write_admission, assert_process_allocation_write_admission,
    assert_process_flow_name_write_admission, dataset_identity, qualify_dataset_write,
};
use crate::{CliResult, NextAction};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::SystemTime;

pub const WRITABLE_DATASET_TYPES: &[&str] = &[
    "flow",
    "process",
    "model",
    "source",
    "contact",
    "flowproperty",
    "unitgroup",
];

pub const DATASET_BATCH_APPLY_SCHEMA: &str = "tiangong.cli.dataset-batch-apply.v1";
pub const DATASET_BATCH_CHECKPOINT_SCHEMA: &str = "tiangong.cli.dataset-batch-checkpoint.v1";

const DEFAULT_MODEL_NODE_WIDTH: i64 = 350;
const DEFAULT_MODEL_NODE_HEIGHT: i64 = 120;
const DEFAULT_MODEL_NODE_GAP_X: i64 = 420;
const DEFAULT_MODEL_NODE_GAP_Y: i64 = 180;

const UNSUPPORTED_BATCH_IDENTITY_FIELDS: &[&str] = &[
    "identityPreflight",
    "identityVerdict",
    "allowPreauthorizedAgentProfile",
    "requireIdentityVerdict",
    "create_new",
    "skipIdentityCheck",
    "admission",
];

fn re_any_uuid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[0-9a-f-]{36}$").unwrap())
}

fn re_create_uuid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
        )
        .unwrap()
    })
}

fn re_journal_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-f0-9]{64}\.json$").unwrap())
}

fn re_bucket_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]{0,62}$").unwrap())
}

fn re_secret_env_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)token|key|secret|cookie|password|authorization").unwrap())
}

fn re_bearer_basic() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\b(?:bearer|basic)\s+[^\s,;"']+"#).unwrap())
}

fn re_header_kv_secret() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)["']?\b(?:authorization|proxy-authorization|(?:set-)?cookie|(?:x[-_])?api[-_]?key|access[-_]?token|refresh[-_]?token|password|secret)["']?\s*[:=]\s*[^\r\n]*"#,
        )
        .unwrap()
    })
}

fn re_safe_error_code() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Z0-9_]{1,128}$").unwrap())
}

fn re_http_scheme() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^https?://").unwrap())
}

pub fn home_state_operations_dir(env: &BTreeMap<String, String>, subdir: &str) -> PathBuf {
    let home = trim_env(env, "HOME");
    let base = if !home.is_empty() {
        PathBuf::from(home)
    } else {
        let userprofile = trim_env(env, "USERPROFILE");
        if !userprofile.is_empty() {
            PathBuf::from(userprofile)
        } else {
            PathBuf::from(".")
        }
    };
    base.join(".local")
        .join("state")
        .join("tiangong-lca")
        .join(subdir)
}

// =========================================================================
// 1. Service rejection classification (shared with Review)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRejection {
    pub code: String,
    pub category: CommandErrorCategory,
}

fn known_rejected_code(code: &str) -> Option<CommandErrorCategory> {
    match code {
        "AUTH_REQUIRED" | "FORBIDDEN" | "42501" => Some(CommandErrorCategory::Authentication),
        "INVALID_PAYLOAD"
        | "MODEL_ID_NOT_ALLOWED"
        | "MODEL_VERSION_NOT_ALLOWED"
        | "MODEL_ID_REQUIRED_FOR_MODEL_VERSION" => Some(CommandErrorCategory::Input),
        "VERSION_CONFLICT"
        | "23505"
        | "40001"
        | "DATA_UNDER_REVIEW"
        | "CONTENT_CONFLICT"
        | "REVIEW_STATE_CONFLICT" => Some(CommandErrorCategory::Conflict),
        "REVIEW_DRAFT_REQUIRED" => Some(CommandErrorCategory::Precondition),
        "DATASET_NOT_FOUND" | "REVIEW_NOT_FOUND" | "MODEL_NOT_FOUND" | "PGRST116" => {
            Some(CommandErrorCategory::NotFoundOrNotVisible)
        }
        _ => None,
    }
}

pub fn service_rejection(
    payload: &Value,
    status: u16,
    endpoint_rules: Option<&[(&str, u16, CommandErrorCategory)]>,
) -> Option<ServiceRejection> {
    let valid_status =
        (200..300).contains(&status) || matches!(status, 400 | 401 | 403 | 404 | 409 | 422);
    if !valid_status {
        return None;
    }
    let obj = payload.as_object()?;
    if obj.contains_key("data") || obj.contains_key("results") {
        return None;
    }
    if let Some(raw_st) = obj.get("status") {
        let ok_st = raw_st
            .as_u64()
            .is_some_and(|n| matches!(n, 400 | 401 | 403 | 404 | 409 | 422));
        if !ok_st {
            return None;
        }
    }
    if obj.get("ok") != Some(&Value::Bool(false)) {
        return None;
    }
    let code = obj.get("code").and_then(Value::as_str)?;
    if let Some(category) = known_rejected_code(code) {
        return Some(ServiceRejection {
            code: code.to_string(),
            category,
        });
    }
    if let Some(rules) = endpoint_rules
        && let Some((_, rule_status, rule_cat)) = rules.iter().find(|(c, _, _)| *c == code)
    {
        let effective_status = obj
            .get("status")
            .and_then(Value::as_u64)
            .map(|n| n as u16)
            .unwrap_or(status);
        if effective_status != *rule_status || (status != 200 && status != *rule_status) {
            return None;
        }
        return Some(ServiceRejection {
            code: code.to_string(),
            category: *rule_cat,
        });
    }
    None
}

pub fn apply_service_rejection(value: &mut CommandResult, receipt: &ServiceRejection) {
    let summary =
        "Service rejected the operation; the original rejection is retained without replay."
            .to_string();
    value.status = "failed".to_string();
    value.outcome = "service_rejected".to_string();
    value.summary = summary.clone();
    value.error = Some(CommandErrorBody {
        category: receipt.category,
        code: receipt.code.clone(),
        message: summary,
        http_status: None,
        service_code: None,
        timed_out: None,
    });
    value.data["receipt"] = json!({ "ok": false, "code": receipt.code });
}

// =========================================================================
// 2. Private mutation journal & dual run locks (shared with Review)
// =========================================================================

pub fn is_private_journal_file(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && (meta.permissions().mode() & 0o077) == 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn read_journal_file(file: &Path) -> Result<Option<Map<String, Value>>, AppError> {
    let meta = match fs::symlink_metadata(file) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(AppError::input(
                "JOURNAL_UNSAFE",
                "Recovery journal must be a private regular file.",
            ));
        }
    };
    if !is_private_journal_file(&meta) {
        return Err(AppError::input(
            "JOURNAL_UNSAFE",
            "Recovery journal must be a private regular file.",
        ));
    }
    let raw = fs::read_to_string(file).map_err(|_| {
        AppError::input(
            "JOURNAL_UNSAFE",
            "Recovery journal must be a private regular file.",
        )
    })?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
        AppError::input("OBJECT_REQUIRED", "recovery journal must be a JSON object.")
    })?;
    let obj = parsed.as_object().cloned().ok_or_else(|| {
        AppError::input("OBJECT_REQUIRED", "recovery journal must be a JSON object.")
    })?;
    Ok(Some(obj))
}

pub struct MutationJournal {
    pub path: PathBuf,
    directory: PathBuf,
    target: Value,
}

impl MutationJournal {
    pub fn read(&self) -> Result<Option<Map<String, Value>>, AppError> {
        read_journal_file(&self.path)
    }

    pub fn write(&self, value: &Value, replace: bool) -> Result<(), AppError> {
        let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
        write_private_file_atomic(&self.path, &text, replace).map_err(|_| {
            AppError::input(
                "OUTPUT_UNAVAILABLE",
                "Could not write output; choose a writable new path or use --force to replace a separate output.",
            )
        })
    }

    pub fn find_target_record(&self, states: &[&str]) -> Option<(PathBuf, Map<String, Value>)> {
        let target_obj = self.target.as_object()?;
        let mut names: Vec<String> = fs::read_dir(&self.directory)
            .ok()?
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            if !re_journal_name().is_match(&name) {
                continue;
            }
            let candidate = self.directory.join(&name);
            if candidate == self.path {
                continue;
            }
            let Ok(Some(record)) = read_journal_file(&candidate) else {
                continue;
            };
            let state_ok = record
                .get("state")
                .and_then(Value::as_str)
                .is_some_and(|st| states.contains(&st));
            if state_ok && target_obj.iter().all(|(k, v)| record.get(k) == Some(v)) {
                return Some((candidate, record));
            }
        }
        None
    }
}

fn create_private_dir(dir: &Path) -> Result<(), AppError> {
    fs::create_dir_all(dir).map_err(|_| {
        AppError::cli(
            "JOURNAL_UNAVAILABLE",
            "Could not create private mutation journal directory.",
            1,
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn map_lock_timeout(err: AppError, code: &str, msg: &str) -> AppError {
    if err.code == "STATE_LOCK_TIMEOUT" {
        AppError::cli(code, msg, 1)
    } else {
        err
    }
}

fn with_mutation_journal_erased(
    directory: &Path,
    request_id: &str,
    target: &Value,
    scope: &str,
    lock_timeout_ms: u64,
    execute: &mut dyn FnMut(&MutationJournal) -> Result<(), AppError>,
) -> Result<(), AppError> {
    create_private_dir(directory)?;
    let req_key = content_digest(&Value::String(request_id.to_string()));
    let target_key = content_digest(target);
    let file = directory.join(format!("{req_key}.json"));
    let req_lock_state = directory
        .join(&req_key)
        .join(".tiangong-lca-batch-run.state");
    let target_lock_state = directory
        .join(&target_key)
        .join(".tiangong-lca-batch-run.state");
    let req_reason = format!("{scope}-request");
    let target_reason = format!("{scope}-target");
    with_state_file_lock(&req_lock_state, &req_reason, lock_timeout_ms, &mut || {
        with_state_file_lock(
            &target_lock_state,
            &target_reason,
            lock_timeout_ms,
            &mut || {
                let journal = MutationJournal {
                    path: file.clone(),
                    directory: directory.to_path_buf(),
                    target: target.clone(),
                };
                execute(&journal)
            },
        )
    })
    .map_err(|err| {
        map_lock_timeout(
            err,
            "BATCH_RUN_LOCK_TIMEOUT",
            "The selected run lock could not be acquired within the timeout.",
        )
    })
}

pub fn with_mutation_journal<T>(
    directory: &Path,
    request_id: &str,
    target: &Value,
    scope: &str,
    lock_timeout_ms: u64,
    execute: &mut dyn FnMut(&MutationJournal) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let mut out: Option<T> = None;
    with_mutation_journal_erased(
        directory,
        request_id,
        target,
        scope,
        lock_timeout_ms,
        &mut |j| {
            out = Some(execute(j)?);
            Ok(())
        },
    )?;
    Ok(out.unwrap())
}

// =========================================================================
// 3. LifecycleModel bundle plan & write
// =========================================================================

fn trim_json_token(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn ensure_json_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(single) => vec![single],
    }
}

fn extract_process_instances(payload: &Value) -> Vec<&Map<String, Value>> {
    let root = payload
        .get("lifeCycleModelDataSet")
        .filter(|v| v.is_object())
        .unwrap_or(payload);
    let list = root
        .get("lifeCycleModelInformation")
        .and_then(|v| v.get("technology"))
        .and_then(|v| v.get("processes"))
        .and_then(|v| v.get("processInstance"));
    ensure_json_list(list)
        .into_iter()
        .filter_map(Value::as_object)
        .collect()
}

pub fn derive_lifecyclemodel_json_tg(payload: &Value) -> Value {
    let instances = extract_process_instances(payload);
    let count = instances.len().max(1);
    let col_count = ((count as f64).sqrt().ceil() as usize).max(1);
    let mut nodes = Vec::with_capacity(instances.len());
    let mut node_index: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();

    for (idx, inst) in instances.iter().enumerate() {
        let reference = inst.get("referenceToProcess").and_then(Value::as_object);
        let internal_id = trim_json_token(inst.get("@dataSetInternalID"))
            .unwrap_or_else(|| format!("node-{}", idx + 1));
        let process_id = reference
            .and_then(|r| trim_json_token(r.get("@refObjectId")))
            .unwrap_or_else(|| format!("process-{}", idx + 1));
        let version = reference.and_then(|r| trim_json_token(r.get("@version")));
        let x = ((idx % col_count) as i64) * DEFAULT_MODEL_NODE_GAP_X;
        let y = ((idx / col_count) as i64) * DEFAULT_MODEL_NODE_GAP_Y;
        let label = reference
            .and_then(|r| {
                r.get("name")
                    .or_else(|| r.get("common:shortDescription"))
                    .cloned()
            })
            .unwrap_or_else(|| json!(process_id));
        let short_desc = reference
            .and_then(|r| r.get("common:shortDescription").cloned())
            .unwrap_or_else(|| json!([]));
        let mut data = Map::new();
        data.insert("id".to_string(), json!(process_id));
        if let Some(ref v) = version {
            data.insert("version".to_string(), json!(v));
        }
        data.insert("label".to_string(), label);
        data.insert("shortDescription".to_string(), short_desc);
        nodes.push(json!({
            "id": internal_id,
            "x": x,
            "y": y,
            "width": DEFAULT_MODEL_NODE_WIDTH,
            "height": DEFAULT_MODEL_NODE_HEIGHT,
            "data": Value::Object(data),
        }));
        node_index.insert(internal_id, (process_id, version));
    }

    let mut edges = Vec::new();
    let mut edge_idx: usize = 0;
    for (idx, inst) in instances.iter().enumerate() {
        let source_cell = trim_json_token(inst.get("@dataSetInternalID"))
            .unwrap_or_else(|| format!("node-{}", idx + 1));
        let (src_pid, src_ver) = node_index.get(&source_cell).unwrap();
        let out_exchanges = ensure_json_list(
            inst.get("connections")
                .and_then(|c| c.get("outputExchange")),
        );
        for ox_val in out_exchanges {
            let Some(ox) = ox_val.as_object() else {
                continue;
            };
            let flow_uuid = trim_json_token(ox.get("@flowUUID"));
            for ds_val in ensure_json_list(ox.get("downstreamProcess")) {
                let Some(ds) = ds_val.as_object() else {
                    continue;
                };
                let Some(target_cell) = trim_json_token(ds.get("@id")) else {
                    continue;
                };
                edge_idx += 1;
                let (tgt_pid, tgt_ver) = node_index
                    .get(&target_cell)
                    .map(|(p, v)| (Some(p.as_str()), v.as_deref()))
                    .unwrap_or((None, None));
                let edge_id = format!(
                    "{source_cell}:{target_cell}:{}",
                    flow_uuid.as_deref().unwrap_or(&format!("edge-{edge_idx}"))
                );
                let mut ox_out = Map::new();
                if let Some(ref fu) = flow_uuid {
                    ox_out.insert("@flowUUID".to_string(), json!(fu));
                }
                ox_out.insert("downstreamProcess".to_string(), Value::Object(ds.clone()));
                let mut node_meta = Map::new();
                node_meta.insert("sourceNodeID".to_string(), json!(source_cell));
                node_meta.insert("targetNodeID".to_string(), json!(target_cell));
                node_meta.insert("sourceProcessId".to_string(), json!(src_pid));
                if let Some(sv) = src_ver {
                    node_meta.insert("sourceProcessVersion".to_string(), json!(sv));
                }
                if let Some(tp) = tgt_pid {
                    node_meta.insert("targetProcessId".to_string(), json!(tp));
                }
                if let Some(tv) = tgt_ver {
                    node_meta.insert("targetProcessVersion".to_string(), json!(tv));
                }
                edges.push(json!({
                    "id": edge_id,
                    "source": { "cell": source_cell },
                    "target": { "cell": target_cell },
                    "labels": [],
                    "data": {
                        "connection": { "outputExchange": Value::Object(ox_out) },
                        "node": Value::Object(node_meta),
                    },
                }));
            }
        }
    }

    json!({
        "xflow": {
            "nodes": nodes,
            "edges": edges,
        },
        "submodels": [],
    })
}

fn validate_generated_members(
    explicit: Option<&Map<String, Value>>,
    payload: &Value,
) -> Result<(), AppError> {
    let Some(exp) = explicit else {
        return Ok(());
    };
    let Some(submodels_val) = exp.get("submodels") else {
        return Ok(());
    };
    let Some(submodels) = submodels_val.as_array() else {
        return Err(AppError::cli(
            "LIFECYCLEMODEL_GENERATED_MEMBERS_INVALID",
            "json_tg.submodels must be an array of generated results.",
            2,
        ));
    };
    let mut input_ids = BTreeSet::new();
    for inst in extract_process_instances(payload) {
        let r = inst.get("referenceToProcess").and_then(Value::as_object);
        let pid = r
            .and_then(|o| trim_json_token(o.get("@refObjectId")))
            .unwrap_or_else(|| "null".to_string());
        let pver = r
            .and_then(|o| trim_json_token(o.get("@version")))
            .unwrap_or_else(|| "null".to_string());
        input_ids.insert(format!("{pid}@{pver}"));
    }
    let mut seen = BTreeSet::new();
    for member in submodels {
        let mobj = member.as_object();
        let mid = mobj.and_then(|o| trim_json_token(o.get("id")));
        let mver = mobj.and_then(|o| trim_json_token(o.get("version")));
        let mtype = mobj.and_then(|o| o.get("type")).and_then(Value::as_str);
        let valid_type = matches!(mtype, Some("primary" | "secondary" | "allocated"));
        let key = format!(
            "{}@{}",
            mid.as_deref().unwrap_or(""),
            mver.as_deref().unwrap_or("")
        );
        if mid.is_none()
            || mver.is_none()
            || !valid_type
            || !seen.insert(key.clone())
            || (input_ids.contains(&key) && mtype != Some("allocated"))
        {
            return Err(AppError::cli(
                "LIFECYCLEMODEL_GENERATED_MEMBERS_INVALID",
                "Generated members require unique id/version and primary, secondary or allocated type; an input cannot also be a primary or secondary result. Allocated providers may be composition members.",
                2,
            ));
        }
    }
    Ok(())
}

fn merge_lifecyclemodel_json_tg(explicit: Option<&Map<String, Value>>, derived: Value) -> Value {
    let Some(exp) = explicit else {
        return derived;
    };
    let derived_obj = derived.as_object().unwrap();
    let derived_xflow = derived_obj["xflow"].as_object().unwrap();
    let mut merged = derived_obj.clone();
    for (k, v) in exp {
        merged.insert(k.clone(), v.clone());
    }
    if let Some(exp_xflow) = exp.get("xflow").and_then(Value::as_object) {
        let mut xf = derived_xflow.clone();
        for (k, v) in exp_xflow {
            xf.insert(k.clone(), v.clone());
        }
        if !exp_xflow.get("nodes").is_some_and(Value::is_array) {
            xf.insert("nodes".to_string(), derived_xflow["nodes"].clone());
        }
        if !exp_xflow.get("edges").is_some_and(Value::is_array) {
            xf.insert("edges".to_string(), derived_xflow["edges"].clone());
        }
        merged.insert("xflow".to_string(), Value::Object(xf));
    } else {
        merged.insert("xflow".to_string(), derived_obj["xflow"].clone());
    }
    if !exp.get("submodels").is_some_and(Value::is_array) {
        merged.insert("submodels".to_string(), derived_obj["submodels"].clone());
    }
    Value::Object(merged)
}

pub fn build_lifecyclemodel_bundle_plan(
    id: &str,
    version: &str,
    payload: &Value,
    mode: &str,
    previous_graph: Option<&Map<String, Value>>,
) -> Result<Value, AppError> {
    let derived = derive_lifecyclemodel_json_tg(payload);
    let explicit_tg = previous_graph.map(|pg| {
        let mut m = pg.clone();
        m.insert("xflow".to_string(), derived["xflow"].clone());
        m
    });
    validate_generated_members(explicit_tg.as_ref(), payload)?;
    let merged_tg = merge_lifecyclemodel_json_tg(explicit_tg.as_ref(), derived);
    let mut plan = Map::new();
    plan.insert("mode".to_string(), json!(mode));
    plan.insert("modelId".to_string(), json!(id));
    if mode == "update" {
        plan.insert("version".to_string(), json!(version));
    }
    plan.insert(
        "parent".to_string(),
        json!({
            "jsonOrdered": payload,
            "jsonTg": merged_tg,
        }),
    );
    plan.insert("processMutations".to_string(), json!([]));
    Ok(Value::Object(plan))
}

pub fn build_lifecyclemodel_result_group_plan(
    id: &str,
    version: &str,
    mode: &str,
    payload: &Value,
    explicit_json_tg: &Map<String, Value>,
    process_mutations: Vec<Value>,
    rule_verification: bool,
) -> Result<Value, AppError> {
    let derived = derive_lifecyclemodel_json_tg(payload);
    validate_generated_members(Some(explicit_json_tg), payload)?;
    let merged_tg = merge_lifecyclemodel_json_tg(Some(explicit_json_tg), derived);
    Ok(json!({
        "mode": mode,
        "modelId": id,
        "version": version,
        "parent": {
            "jsonOrdered": payload,
            "jsonTg": merged_tg,
            "ruleVerification": rule_verification,
        },
        "processMutations": process_mutations,
    }))
}

// =========================================================================
// 4. Low-level dataset write transport calls & secret redaction
// =========================================================================

fn redact_write_message(
    raw: &str,
    access_token: &str,
    publishable_key: &str,
    env: &BTreeMap<String, String>,
) -> String {
    let mut msg = raw.to_string();
    if !access_token.is_empty() {
        msg = msg.replace(access_token, "[REDACTED]");
    }
    if !publishable_key.is_empty() {
        msg = msg.replace(publishable_key, "[REDACTED]");
    }
    for (k, v) in env {
        if re_secret_env_key().is_match(k) && v.len() >= 6 {
            msg = msg.replace(v, "[REDACTED]");
        }
    }
    msg = re_bearer_basic()
        .replace_all(&msg, "[REDACTED]")
        .into_owned();
    msg = re_header_kv_secret()
        .replace_all(&msg, "[REDACTED]")
        .into_owned();
    msg
}

struct WriteHttpFailure {
    status: u16,
    payload: Value,
    message: String,
}

fn post_edge_json(
    http_transport: &dyn HttpTransport,
    url: &str,
    publishable_key: &str,
    access_token: &str,
    body: &Value,
    timeout_ms: u64,
) -> Result<Value, Result<WriteHttpFailure, AppError>> {
    let mut headers = build_supabase_auth_headers(publishable_key, access_token);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    let body_str = serde_json::to_string(body).unwrap();
    let resp = http_request_text(
        http_transport,
        "POST",
        url,
        &headers,
        Some(&body_str),
        HttpRequestOptions {
            timeout_ms,
            max_bytes: None,
            allow_redirects: false,
        },
    )
    .map_err(Err)?;
    let parsed: Value = serde_json::from_str(resp.body.trim()).unwrap_or(Value::Null);
    if !(200..300).contains(&resp.status) {
        return Err(Ok(WriteHttpFailure {
            status: resp.status,
            payload: parsed,
            message: format!("HTTP {} returned from {url}", resp.status),
        }));
    }
    Ok(parsed)
}

fn read_optional_model_id(extra: Option<&Map<String, Value>>, allow_null: bool) -> Option<Value> {
    let extra = extra?;
    let val = extra.get("modelId").or_else(|| extra.get("model_id"))?;
    if let Some(s) = trim_json_token(Some(val)) {
        return Some(json!(s));
    }
    if allow_null && val.is_null() {
        return Some(Value::Null);
    }
    None
}

fn read_optional_model_version(extra: Option<&Map<String, Value>>) -> Option<Value> {
    let extra = extra?;
    let val = extra
        .get("modelVersion")
        .or_else(|| extra.get("model_version"))?;
    if let Some(s) = trim_json_token(Some(val)) {
        return Some(json!(s));
    }
    if val.is_null() {
        return Some(Value::Null);
    }
    None
}

fn read_optional_rule_verification(extra: Option<&Map<String, Value>>) -> Option<Value> {
    let extra = extra?;
    let val = extra
        .get("ruleVerification")
        .or_else(|| extra.get("rule_verification"))?;
    if val.is_boolean() || val.is_null() {
        return Some(val.clone());
    }
    None
}

enum DispatchError {
    Rejected(ServiceRejection),
    Http(WriteHttpFailure),
    App(AppError),
}

struct WriteRuntimeContext<'a> {
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
    offline: bool,
    runtime: &'a SupabaseRestRuntime,
    http_transport: &'a dyn HttpTransport,
    tidas_runner: &'a dyn TidasRunner,
}

#[allow(clippy::too_many_arguments)]
fn dispatch_dataset_write_http(
    wctx: &WriteRuntimeContext<'_>,
    access_token: &str,
    dataset_type: &str,
    action: &str,
    id: &str,
    version: &str,
    content: Option<&Value>,
    expected: Option<&Value>,
    previous_graph: Option<&Map<String, Value>>,
    extra_data: Option<&Map<String, Value>>,
    before_dispatch: &mut dyn FnMut() -> Result<(), AppError>,
) -> Result<Value, DispatchError> {
    if action == "delete" {
        let url = format!("{}/app_dataset_delete", wctx.runtime.functions_base_url);
        if let Err(err) = before_dispatch() {
            return Err(DispatchError::App(err));
        }
        let body = json!({
            "table": dataset_table(dataset_type),
            "id": id,
            "version": version,
        });
        return match post_edge_json(
            wctx.http_transport,
            &url,
            &wctx.runtime.publishable_key,
            access_token,
            &body,
            10_000,
        ) {
            Ok(resp) => {
                if let Some(rej) = service_rejection(&resp, 200, None) {
                    return Err(DispatchError::Rejected(rej));
                }
                if resp.get("ok") != Some(&Value::Bool(true)) {
                    return Err(DispatchError::App(AppError::cli_with_details(
                        "REMOTE_RESPONSE_INVALID",
                        format!("Dataset command returned an unexpected payload for {url}"),
                        1,
                        resp,
                    )));
                }
                Ok(resp)
            }
            Err(Ok(hf)) => {
                if let Some(rej) = service_rejection(&hf.payload, hf.status, None) {
                    Err(DispatchError::Rejected(rej))
                } else {
                    Err(DispatchError::Http(hf))
                }
            }
            Err(Err(err)) => Err(DispatchError::App(err)),
        };
    }

    let content_val = content.unwrap();
    if dataset_type == "model" {
        let plan = build_lifecyclemodel_bundle_plan(
            id,
            version,
            content_val,
            if action == "create" {
                "create"
            } else {
                "update"
            },
            previous_graph,
        )
        .map_err(DispatchError::App)?;
        if let Err(err) = before_dispatch() {
            return Err(DispatchError::App(err));
        }
        let url = format!(
            "{}/save_lifecycle_model_bundle",
            wctx.runtime.functions_base_url
        );
        return match post_edge_json(
            wctx.http_transport,
            &url,
            &wctx.runtime.publishable_key,
            access_token,
            &plan,
            10_000,
        ) {
            Ok(resp) => {
                if let Some(rej) = service_rejection(&resp, 200, None) {
                    return Err(DispatchError::Rejected(rej));
                }
                if resp.get("ok") != Some(&Value::Bool(true))
                    || resp.get("modelId").and_then(Value::as_str) != Some(id)
                    || resp.get("version").and_then(Value::as_str) != Some(version)
                {
                    return Err(DispatchError::App(AppError::input(
                        "MODEL_RESPONSE_INVALID",
                        "Model service did not acknowledge the exact write identity.",
                    )));
                }
                Ok(resp)
            }
            Err(Ok(hf)) => {
                if let Some(rej) = service_rejection(&hf.payload, hf.status, None) {
                    Err(DispatchError::Rejected(rej))
                } else {
                    Err(DispatchError::Http(hf))
                }
            }
            Err(Err(err)) => Err(DispatchError::App(err)),
        };
    }

    let content_obj = content_val.as_object().unwrap();
    if dataset_type == "flow" {
        assert_flow_reference_property_write_admission(content_obj).map_err(DispatchError::App)?;
    } else if dataset_type == "process" {
        let supplied: Vec<Value> = extra_data
            .and_then(|e| e.get("semantic_context"))
            .and_then(|s| s.get("flow_documents"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let current_flows = assert_process_flow_name_write_admission(
            content_val,
            &supplied,
            wctx.cwd,
            wctx.env,
            wctx.offline,
            wctx.tidas_runner,
            wctx.http_transport,
        )
        .map_err(DispatchError::App)?;
        assert_process_allocation_write_admission(
            content_val,
            extra_data,
            &current_flows,
            wctx.cwd,
            wctx.env,
            wctx.tidas_runner,
        )
        .map_err(DispatchError::App)?;
    }

    let command_name = if action == "create" {
        "app_dataset_create"
    } else {
        "app_dataset_save_draft"
    };
    let mut body = Map::new();
    body.insert("table".to_string(), json!(dataset_table(dataset_type)));
    body.insert("id".to_string(), json!(id));
    if action == "save" {
        body.insert("version".to_string(), json!(version));
    }
    body.insert("jsonOrdered".to_string(), content_val.clone());
    if action == "save"
        && let Some(exp) = expected
    {
        body.insert("expectedJsonOrdered".to_string(), exp.clone());
    }
    if let Some(mid) = read_optional_model_id(extra_data, action == "create") {
        body.insert("modelId".to_string(), mid);
    }
    if let Some(mver) = read_optional_model_version(extra_data) {
        body.insert("modelVersion".to_string(), mver);
    }
    if let Some(rv) = read_optional_rule_verification(extra_data) {
        body.insert("ruleVerification".to_string(), rv);
    }
    let url = format!("{}/{command_name}", wctx.runtime.functions_base_url);
    if let Err(err) = before_dispatch() {
        return Err(DispatchError::App(err));
    }
    match post_edge_json(
        wctx.http_transport,
        &url,
        &wctx.runtime.publishable_key,
        access_token,
        &Value::Object(body),
        10_000,
    ) {
        Ok(resp) => {
            if let Some(rej) = service_rejection(&resp, 200, None) {
                return Err(DispatchError::Rejected(rej));
            }
            if resp.get("ok") != Some(&Value::Bool(true)) {
                return Err(DispatchError::App(AppError::cli_with_details(
                    "REMOTE_RESPONSE_INVALID",
                    format!("Dataset command returned an unexpected payload for {url}"),
                    1,
                    resp,
                )));
            }
            Ok(resp)
        }
        Err(Ok(hf)) => {
            if let Some(rej) = service_rejection(&hf.payload, hf.status, None) {
                Err(DispatchError::Rejected(rej))
            } else {
                Err(DispatchError::Http(hf))
            }
        }
        Err(Err(err)) => Err(DispatchError::App(err)),
    }
}

// =========================================================================
// 5. `dataset <type> create | save | delete`
// =========================================================================

fn format_reviewer_disclosure(provenance: &str, reviewer: &Value) -> String {
    if provenance == "preauthorized_agent_not_human" {
        format!(
            "preauthorized_agent_not_human ({}, agent={}, auth={}, pin={})",
            reviewer["reviewerId"].as_str().unwrap_or(""),
            reviewer["agentId"].as_str().unwrap_or(""),
            reviewer["authorizationRef"].as_str().unwrap_or(""),
            reviewer["hostContractPin"].as_str().unwrap_or(""),
        )
    } else {
        format!(
            "human_reviewed ({})",
            reviewer["reviewerId"].as_str().unwrap_or("")
        )
    }
}

fn apply_dataset_mutation_continuation(value: &mut CommandResult) {
    if let Some(admission) = value
        .data
        .get("identityAdmission")
        .filter(|v| v.is_object())
    {
        let prov = admission["provenanceDisclosure"].as_str().unwrap_or("");
        let reviewer_part = if prov == "clear_in_checked_scope_no_verdict" {
            "clear_in_checked_scope_no_verdict".to_string()
        } else {
            format_reviewer_disclosure(prov, admission)
        };
        let dec = admission["decision"].as_str().unwrap_or("");
        value.summary = format!(
            "{} Identity admission: {dec}, reviewer={reviewer_part}, bounded search (completeCatalogueSearched=false, globalAbsenceProven=false).",
            value.summary
        );
    }
    let err_code = value.error.as_ref().map(|e| e.code.as_str());
    if err_code == Some("IDENTITY_VERDICT_REUSE_REQUIRED") {
        let details = &value.data["details"];
        let reused = &details["reusedTarget"];
        let subject = &value.data["subject"];
        let reviewer = &details["reviewer"];
        let coverage = &details["searchCoverage"];
        let rid = reused["id"].as_str().unwrap_or("");
        let rver = reused["version"].as_str().unwrap_or("");
        let rdig = reused["contentDigest"].as_str().unwrap_or("");
        let stype = subject["type"].as_str().unwrap_or("");
        let prov = details["provenanceDisclosure"].as_str().unwrap_or("");
        let reviewer_part = format_reviewer_disclosure(prov, reviewer);
        let scope = coverage["scope"].as_str().unwrap_or("");
        value.summary = format!(
            "Identity verdict ({reviewer_part}) selected reuse of {rid}@{rver} (digest={rdig}) over bounded scope={scope} (completeCatalogueSearched=false, globalAbsenceProven=false); create blocked before dispatch."
        );
        value.next_actions = vec![NextAction {
            description: format!(
                "Inspect and reuse existing {stype} {rid}@{rver} (digest={rdig})."
            ),
            command: format!("tiangong-lca dataset {stype} get --id {rid} --version {rver} --json"),
        }];
        return;
    }
    if matches!(
        err_code,
        Some("IDENTITY_VERDICT_REQUIRED" | "IDENTITY_SEARCH_INSUFFICIENT")
    ) && let Some(details) = value.data.get("details").and_then(Value::as_object)
    {
        if let Some(cov) = details.get("searchCoverage").and_then(Value::as_object) {
            let scope = cov.get("scope").and_then(Value::as_str).unwrap_or("");
            let note = cov
                .get("unsearchedNote")
                .and_then(Value::as_str)
                .unwrap_or("");
            value.summary = format!(
                "{} Bounded search scope={scope} (completeCatalogueSearched=false, globalAbsenceProven=false; {note}).",
                value.summary
            );
        } else {
            value.summary = format!(
                "{} Bounded search disclosure: completeCatalogueSearched=false, globalAbsenceProven=false.",
                value.summary
            );
        }
        return;
    }
    if value.status != "unknown"
        && !matches!(
            value.outcome.as_str(),
            "dataset_written" | "dataset_deleted"
        )
    {
        return;
    }
    if value.outcome == "dataset_deleted" {
        value.next_actions = vec![NextAction {
            description: "Deletion is acknowledged and exact target absence has already been independently verified.".to_string(),
            command: String::new(),
        }];
        return;
    }
    if let Some(subject) = value.data.get("subject").and_then(Value::as_object) {
        let stype = subject["type"].as_str().unwrap_or("");
        let sid = subject["id"].as_str().unwrap_or("");
        let sver = subject["version"].as_str().unwrap_or("");
        value.next_actions = vec![NextAction {
            description: if value.status == "unknown" {
                "Read the exact target and reconcile the original request; do not generate a new request to hide an unknown result.".to_string()
            } else {
                "Read the saved dataset.".to_string()
            },
            command: format!("tiangong-lca dataset {stype} get --id {sid} --version {sver} --json"),
        }];
    }
}

fn format_write_diagnostic(
    err: &AppError,
    http_status: Option<u16>,
    access_token: &str,
    publishable_key: &str,
    env: &BTreeMap<String, String>,
) -> CommandErrorBody {
    let failure = command_failure(err);
    let redacted = redact_write_message(&err.message, access_token, publishable_key, env);
    let code = if re_safe_error_code().is_match(&failure.code) {
        failure.code
    } else {
        "DATASET_WRITE_FAILED".to_string()
    };
    CommandErrorBody {
        category: failure.category,
        code,
        message: redacted,
        http_status,
        service_code: None,
        timed_out: None,
    }
}

fn category_from_str(s: &str) -> CommandErrorCategory {
    match s {
        "input" => CommandErrorCategory::Input,
        "authentication" => CommandErrorCategory::Authentication,
        "authorization" => CommandErrorCategory::Authorization,
        "not_found_or_not_visible" => CommandErrorCategory::NotFoundOrNotVisible,
        "conflict" => CommandErrorCategory::Conflict,
        "precondition" => CommandErrorCategory::Precondition,
        "capability_unsupported" => CommandErrorCategory::CapabilityUnsupported,
        _ => CommandErrorCategory::Service,
    }
}

pub fn command_result_from_value(val: &Value) -> Result<CommandResult, AppError> {
    let obj = val.as_object().ok_or_else(|| {
        AppError::input("OBJECT_REQUIRED", "original result must be a JSON object.")
    })?;
    let mut res = CommandResult::new(obj.get("operation").and_then(Value::as_str).unwrap_or(""));
    if let Some(st) = obj.get("status").and_then(Value::as_str) {
        res.status = st.to_string();
    }
    if let Some(oc) = obj.get("outcome").and_then(Value::as_str) {
        res.outcome = oc.to_string();
    }
    if let Some(sm) = obj.get("summary").and_then(Value::as_str) {
        res.summary = sm.to_string();
    }
    if let Some(d) = obj.get("data") {
        res.data = d.clone();
    }
    if let Some(c) = obj.get("context") {
        res.context = c.clone();
    }
    if let Some(comp) = obj.get("completeness") {
        res.completeness = comp.clone();
    }
    if let Some(arts) = obj.get("artifacts").and_then(Value::as_array) {
        for a in arts {
            if let Some(ao) = a.as_object() {
                res.artifacts.push(ArtifactRecord {
                    path: ao
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    purpose: ao
                        .get("purpose")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    bytes: ao.get("bytes").and_then(Value::as_u64).unwrap_or(0) as usize,
                });
            }
        }
    }
    if let Some(warns) = obj.get("warnings").and_then(Value::as_array) {
        for w in warns {
            if let Some(wo) = w.as_object() {
                res.warnings.push(WarningRecord {
                    code: wo
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    message: wo
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    }
    if let Some(na) = obj.get("nextActions").and_then(Value::as_array) {
        for item in na {
            if let Some(io) = item.as_object() {
                res.next_actions.push(NextAction {
                    description: io
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    command: io
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    }
    if let Some(eo) = obj.get("error").and_then(Value::as_object) {
        res.error = Some(CommandErrorBody {
            category: category_from_str(
                eo.get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("service"),
            ),
            code: eo
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            message: eo
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            http_status: eo
                .get("httpStatus")
                .and_then(Value::as_u64)
                .map(|n| n as u16),
            service_code: eo
                .get("serviceCode")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            timed_out: eo.get("timedOut").and_then(Value::as_bool),
        });
    }
    Ok(res)
}

fn verify_dispatch_token_actor(
    runtime: &SupabaseRestRuntime,
    http_transport: &dyn HttpTransport,
    verified_access_token: &mut String,
    verified_actor_id: &str,
    has_identity_admission: bool,
) -> Result<String, AppError> {
    let latest_session =
        resolve_user_session(runtime, http_transport, 10_000, false, SystemTime::now())?;
    if latest_session.access_token != *verified_access_token {
        let (current_actor_id, _) = fetch_current_user(
            &runtime.project_base_url,
            &runtime.publishable_key,
            &latest_session.access_token,
            10_000,
            http_transport,
        )?;
        if current_actor_id != verified_actor_id {
            return Err(AppError::input(
                if has_identity_admission {
                    "IDENTITY_VERDICT_CONTEXT_DRIFT"
                } else {
                    "IDENTITY_BINDING_MISMATCH"
                },
                "Active session actor changed before write dispatch; re-run preflight under the intended account.",
            ));
        }
        *verified_access_token = latest_session.access_token.clone();
    }
    Ok(verified_access_token.clone())
}

#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_write_action(
    dataset_type: &str,
    action: &str,
    request: &Map<String, Value>,
    dry_run: bool,
    require_identity_verdict: bool,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    tidas_runner: &dyn TidasRunner,
    http_transport: &dyn HttpTransport,
    now_fn: &dyn Fn() -> String,
) -> Result<CommandResult, AppError> {
    let allow_identity_fields = action == "create" && matches!(dataset_type, "flow" | "process");
    for key in request.keys() {
        let ok = matches!(
            key.as_str(),
            "id" | "version"
                | "content"
                | "expectedContent"
                | "requestId"
                | "expectedActor"
                | "expectedEnvironment"
        ) || (allow_identity_fields
            && matches!(
                key.as_str(),
                "identityPreflight" | "identityVerdict" | "allowPreauthorizedAgentProfile"
            ));
        if !ok {
            return Err(AppError::input(
                "REQUEST_FIELD_UNSUPPORTED",
                "Request contains an unsupported field. Inspect the write request contract.",
            ));
        }
    }
    let req_str = |key: &str| -> Result<String, AppError> {
        request
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    format!("{key} must be a non-empty string."),
                )
            })
    };
    let id = req_str("id")?;
    let version = req_str("version")?;
    let request_id = req_str("requestId")?;
    let expected_actor = req_str("expectedActor")?;
    let expected_environment = req_str("expectedEnvironment")?;
    if !re_any_uuid().is_match(&id) || !is_exact_version(&version) {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Writes require an explicit UUID and exact 00.00.000 version.",
        ));
    }
    if dataset_type == "model" && action == "delete" {
        return Err(AppError::input(
            "CAPABILITY_UNSUPPORTED",
            "Model deletion is outside this interface.",
        ));
    }
    if dataset_type == "lciamethod" {
        return Err(AppError::input(
            "CAPABILITY_UNSUPPORTED",
            "LCIA Method is read-only.",
        ));
    }
    let content_src = if action == "delete" {
        request.get("expectedContent")
    } else {
        request.get("content")
    };
    let content = require_content(dataset_type, content_src)?;
    let (cid, cver) = dataset_identity(
        &Map::new(),
        content.as_object().unwrap(),
        Some(dataset_kind(dataset_type)),
    );
    if cid.as_deref() != Some(id.as_str()) || cver.as_deref() != Some(version.as_str()) {
        return Err(AppError::input(
            "IDENTITY_MISMATCH",
            "Content identity must equal the explicit target id and version.",
        ));
    }
    if action == "create" && dataset_type != "model" && !re_create_uuid().is_match(&id) {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "id must be a UUID accepted by the create service. Generate a standard UUID for a new dataset.",
        ));
    }
    let parsed_identity_admission = parse_identity_admission_request(
        dataset_type,
        action,
        content,
        request,
        require_identity_verdict,
    )?;
    let expected = if action != "create" {
        Some(Value::Object(
            require_json_object(request.get("expectedContent"), "expectedContent")?.clone(),
        ))
    } else {
        None
    };

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session = resolve_user_session(&runtime, http_transport, 10_000, false, SystemTime::now())?;
    let mut verified_access_token = session.access_token.clone();
    let environment = runtime.project_base_url.clone();
    let (actor_user_id, _) = fetch_current_user(
        &environment,
        &runtime.publishable_key,
        &verified_access_token,
        10_000,
        http_transport,
    )?;
    if environment != expected_environment || actor_user_id != expected_actor {
        return Err(AppError::input(
            "IDENTITY_BINDING_MISMATCH",
            "Current actor or environment does not match the write request.",
        ));
    }

    let has_identity_admission = require_identity_verdict
        || request.contains_key("identityPreflight")
        || request.contains_key("identityVerdict")
        || request.contains_key("allowPreauthorizedAgentProfile");
    let content_dig = content_digest(content);
    let mut value = CommandResult::new(format!("dataset {dataset_type} {action}"));
    value.context = json!({
        "environment": environment,
        "actor": { "id": actor_user_id, "source": "online" },
        "requestId": request_id,
        "effectiveInput": {
            "id": id,
            "version": version,
            "action": action,
            "contentDigest": content_dig,
        },
        "observation": {
            "source": "remote",
            "time": format_utc_iso8601(SystemTime::now()),
        },
    });
    value.data = json!({
        "subject": { "type": dataset_type, "id": id, "version": version },
        "contentDigest": content_dig,
    });
    if action == "delete" || (dataset_type == "model" && action == "save") {
        value.completeness = json!({
            "notChecked": ["server_content_compare_and_swap"],
        });
        value.warnings.push(WarningRecord {
            code: "PREFLIGHT_CONTENT_CHECK_ONLY".to_string(),
            message: "Expected content is checked before dispatch. The existing service does not compare that content again inside its write transaction.".to_string(),
        });
    }

    let lookup =
        |tok: &mut String| -> Result<Option<crate::dataset_remote::DatasetRecordRow>, AppError> {
            let page = dataset_read_page(
                dataset_type,
                &DatasetQueryParams {
                    id: Some(&id),
                    version: Some(&version),
                    owner: None,
                    state: None,
                    include_content: true,
                    omit_exact_count: false,
                    limit: 1,
                    offset: 0,
                },
                &runtime,
                http_transport,
                tok,
                true,
                false,
            )?;
            Ok(page.records.into_iter().next())
        };

    let mut previous_graph: Option<Map<String, Value>> = None;
    let mut qualified_flow_docs: Vec<Value> = Vec::new();
    let mut provisional_admission: Option<Value> = None;
    let mut evidence = json!({
        "stage": "preflight",
        "dispatched": false,
        "acknowledged": false,
        "readback": { "available": false, "contentMatchesIntent": false },
    });

    let apply_preflight_failure = |val: &mut CommandResult,
                                   ev: &mut Value,
                                   prov: &Option<Value>,
                                   err: &AppError,
                                   token: &str| {
        let diag = format_write_diagnostic(err, None, token, &runtime.publishable_key, env);
        ev["diagnostic"] = serde_json::to_value(&diag).unwrap();
        val.status = "failed".to_string();
        val.outcome = diag.category.as_str().to_string();
        val.summary = diag.message.clone();
        val.error = Some(diag);
        let data_obj = val.data.as_object_mut().unwrap();
        data_obj.shift_remove("identityAdmission");
        for (k, v) in ev.as_object().unwrap() {
            data_obj.insert(k.clone(), v.clone());
        }
        if matches!(
            err.code.as_str(),
            "PROCESS_FLOW_NAME_ADMISSION_BLOCKED" | "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"
        ) && let Some(det) = err.details.as_deref().and_then(Value::as_object)
            && let Some(val_obj) = det.get("validation")
        {
            data_obj.insert("validation".to_string(), val_obj.clone());
        }
        if let Some(p) = prov {
            let mut inv = p.as_object().unwrap().clone();
            inv.insert("status".to_string(), json!("invalidated_before_dispatch"));
            data_obj.insert(
                "provisionalIdentityAdmission".to_string(),
                Value::Object(inv),
            );
            let comp = val.completeness.as_object_mut().unwrap();
            comp.insert("completeCatalogueSearched".to_string(), json!(false));
            comp.insert("globalAbsenceProven".to_string(), json!(false));
            comp.insert("checkedInputsOnly".to_string(), json!(true));
        }
        if err.is_input
            && let Some(det) = err.details.as_deref()
        {
            data_obj.insert("details".to_string(), det.clone());
            if let Some(det_obj) = det.as_object()
                && det_obj.get("partialSearchDisclosed") == Some(&Value::Bool(true))
            {
                let comp = val.completeness.as_object_mut().unwrap();
                if let Some(cov) = det_obj.get("searchCoverage").and_then(Value::as_object) {
                    comp.insert("scope".to_string(), cov["scope"].clone());
                    comp.insert("returned".to_string(), cov["returned"].clone());
                    comp.insert("total".to_string(), cov["total"].clone());
                    comp.insert("truncated".to_string(), cov["truncated"].clone());
                    comp.insert(
                        "sufficientForAdmission".to_string(),
                        cov["sufficientForAdmission"].clone(),
                    );
                }
                comp.insert("completeCatalogueSearched".to_string(), json!(false));
                comp.insert("globalAbsenceProven".to_string(), json!(false));
                comp.insert("checkedInputsOnly".to_string(), json!(true));
            }
        }
    };

    let run_preflight = |val: &mut CommandResult,
                         prev_graph_out: &mut Option<Map<String, Value>>,
                         flow_docs_out: &mut Vec<Value>,
                         prov_out: &mut Option<Value>,
                         tok: &mut String|
     -> Result<(), AppError> {
        if let Some(ref parsed_adm) = parsed_identity_admission {
            let adm = verify_identity_admission_for_create(
                parsed_adm,
                &id,
                &version,
                &actor_user_id,
                &environment,
                &now_fn(),
            )?;
            *prov_out = Some(adm);
        }
        if action != "delete" {
            let (warnings, flows) = qualify_dataset_write(
                dataset_type,
                content,
                cwd,
                env,
                offline,
                tidas_runner,
                http_transport,
            )?;
            val.warnings.extend(warnings);
            *flow_docs_out = flows;
        }
        let current = lookup(tok)?;
        *prev_graph_out = current
            .as_ref()
            .and_then(|c| c.model_graph.as_ref())
            .and_then(Value::as_object)
            .cloned();
        if action == "create" && current.is_some() {
            return Err(AppError::input(
                "CREATE_CONFLICT",
                "The target version already exists. Create does not save or upsert.",
            ));
        }
        if action != "create" {
            let matches = current.as_ref().is_some_and(|c| {
                c.owner.as_deref() == Some(actor_user_id.as_str())
                    && c.state_code == Some(0)
                    && c.content
                        .as_ref()
                        .zip(expected.as_ref())
                        .is_some_and(|(a, b)| json_deep_equal(a, b))
            });
            if !matches {
                return Err(AppError::input(
                    if action == "delete" {
                        "DELETE_CONFLICT"
                    } else {
                        "SAVE_CONFLICT"
                    },
                    "Existing owner draft and complete expectedContent must match current content.",
                ));
            }
        }
        if let Some(ref parsed_adm) = parsed_identity_admission {
            assert_identity_admission_fresh(parsed_adm, &now_fn())?;
            val.data["identityAdmission"] = prov_out.clone().unwrap();
        }
        Ok(())
    };

    if dry_run {
        value.completeness["dryRun"] = json!(true);
        let mut preflight_token = verified_access_token.clone();
        if let Err(err) = run_preflight(
            &mut value,
            &mut previous_graph,
            &mut qualified_flow_docs,
            &mut provisional_admission,
            &mut preflight_token,
        ) {
            apply_preflight_failure(
                &mut value,
                &mut evidence,
                &provisional_admission,
                &err,
                &preflight_token,
            );
            apply_dataset_mutation_continuation(&mut value);
            return Ok(value);
        }
        value.outcome = "preview_completed".to_string();
        value.summary =
            "Readable write preconditions checked; no mutation or request record was created."
                .to_string();
        let mut not_checked = vec![json!("server_write_time_admission")];
        if let Some(existing_nc) = value
            .completeness
            .get("notChecked")
            .and_then(Value::as_array)
        {
            not_checked.extend(existing_nc.iter().cloned());
        }
        value.completeness["notChecked"] = Value::Array(not_checked);
        value.completeness["dryRun"] = json!(true);
        apply_dataset_mutation_continuation(&mut value);
        return Ok(value);
    }

    let mut binding_obj = Map::new();
    binding_obj.insert("action".to_string(), json!(action));
    binding_obj.insert("type".to_string(), json!(dataset_type));
    binding_obj.insert("request".to_string(), Value::Object(request.clone()));
    binding_obj.insert("actor".to_string(), json!(actor_user_id));
    binding_obj.insert("environment".to_string(), json!(environment));
    if require_identity_verdict {
        binding_obj.insert("requireIdentityVerdict".to_string(), json!(true));
    }
    let binding = content_digest(&Value::Object(binding_obj));

    let mut req_no_id = request.clone();
    req_no_id.shift_remove("requestId");
    let mut intent_obj = Map::new();
    intent_obj.insert("action".to_string(), json!(action));
    intent_obj.insert("type".to_string(), json!(dataset_type));
    intent_obj.insert("request".to_string(), Value::Object(req_no_id));
    intent_obj.insert("actor".to_string(), json!(actor_user_id));
    intent_obj.insert("environment".to_string(), json!(environment));
    if require_identity_verdict {
        intent_obj.insert("requireIdentityVerdict".to_string(), json!(true));
    }
    let intent_binding = content_digest(&Value::Object(intent_obj));

    let state_dir = home_state_operations_dir(env, "dataset-operations");
    let target_val = json!({
        "type": dataset_type,
        "id": id,
        "version": version,
        "environment": environment,
        "actor": actor_user_id,
    });

    let mut out_result = with_mutation_journal(
        &state_dir,
        &request_id,
        &target_val,
        "dataset",
        5_000,
        &mut |store| {
            let journal_path_str = store.path.to_string_lossy().into_owned();
            let make_unknown = |val: &mut CommandResult,
                                ev: &Value,
                                orig_path: &str,
                                orig_req_id: &str| {
                val.status = "unknown".to_string();
                val.error = Some(CommandErrorBody {
                    category: CommandErrorCategory::Service,
                    code: "WRITE_OUTCOME_UNKNOWN".to_string(),
                    message:
                        "The original mutation outcome could not be established. Do not replay."
                            .to_string(),
                    http_status: None,
                    service_code: None,
                    timed_out: None,
                });
                val.outcome = "write_outcome_unknown".to_string();
                val.summary = "Original write outcome is unconfirmed. This request will not be dispatched again.".to_string();
                let data_obj = val.data.as_object_mut().unwrap();
                for (k, v) in ev.as_object().unwrap() {
                    data_obj.insert(k.clone(), v.clone());
                }
                data_obj.insert(
                    "recovery".to_string(),
                    json!({
                        "journal": orig_path,
                        "requestId": orig_req_id,
                        "replayAllowed": false,
                    }),
                );
                let mut rb = ev["readback"].as_object().unwrap().clone();
                rb.insert("establishesRequestOutcome".to_string(), json!(false));
                data_obj.insert("readback".to_string(), Value::Object(rb));
            };

            let persist_record = |state: &str,
                                  ev: &Value,
                                  val: &CommandResult,
                                  custom_response: Option<&Value>|
             -> Result<(), AppError> {
                let mut rec = Map::new();
                rec.insert("schemaVersion".to_string(), json!(1));
                rec.insert("binding".to_string(), json!(binding));
                rec.insert("intentBinding".to_string(), json!(intent_binding));
                rec.insert("action".to_string(), json!(action));
                rec.insert("type".to_string(), json!(dataset_type));
                rec.insert("requestId".to_string(), json!(request_id));
                rec.insert("id".to_string(), json!(id));
                rec.insert("version".to_string(), json!(version));
                rec.insert("actor".to_string(), json!(actor_user_id));
                rec.insert("environment".to_string(), json!(environment));
                rec.insert("state".to_string(), json!(state));
                rec.insert("contentDigest".to_string(), json!(content_dig));
                rec.insert("intent".to_string(), Value::Object(request.clone()));
                rec.insert(
                    "response".to_string(),
                    custom_response
                        .cloned()
                        .or_else(|| ev.get("acknowledgement").cloned())
                        .unwrap_or(Value::Null),
                );
                if let Some(adm) = val.data.get("identityAdmission") {
                    rec.insert("identityAdmission".to_string(), adm.clone());
                }
                for (k, v) in ev.as_object().unwrap() {
                    rec.insert(k.clone(), v.clone());
                }
                store.write(&Value::Object(rec), true)
            };

            if let Some(previous) = store.read()? {
                if previous.get("binding").and_then(Value::as_str) != Some(binding.as_str()) {
                    return Err(AppError::input(
                        "REQUEST_CONFLICT",
                        "requestId is already bound to different content, intent, actor or environment.",
                    ));
                }
                if let Some(adm) = previous.get("identityAdmission") {
                    value.data["identityAdmission"] = adm.clone();
                }
                if previous.get("state").and_then(Value::as_str) == Some("rejected") {
                    let orig_val = previous.get("response").ok_or_else(|| {
                        AppError::input(
                            "OBJECT_REQUIRED",
                            "original rejection must be a JSON object.",
                        )
                    })?;
                    let mut orig = command_result_from_value(orig_val)?;
                    orig.outcome = "service_rejected".to_string();
                    return Ok(orig);
                }
                if previous.get("state").and_then(Value::as_str) == Some("completed") {
                    value.outcome = "original_result_returned".to_string();
                    value.summary = "Returned the locally recorded original successful result; no mutation repeated.".to_string();
                    value.data["originalResult"] =
                        previous.get("response").cloned().unwrap_or(Value::Null);
                    return Ok(value.clone());
                }
                let current = lookup(&mut verified_access_token).ok().flatten();
                let mut rebuilt = Map::new();
                rebuilt.insert(
                    "stage".to_string(),
                    previous
                        .get("stage")
                        .cloned()
                        .unwrap_or_else(|| json!("dispatch")),
                );
                rebuilt.insert("dispatched".to_string(), json!(true));
                rebuilt.insert(
                    "acknowledged".to_string(),
                    json!(previous.get("acknowledged") == Some(&Value::Bool(true))),
                );
                if let Some(ack) = previous.get("acknowledgement") {
                    rebuilt.insert("acknowledgement".to_string(), ack.clone());
                }
                if let Some(diag) = previous.get("diagnostic") {
                    rebuilt.insert("diagnostic".to_string(), diag.clone());
                }
                let rb = previous.get("readback").cloned().unwrap_or_else(|| {
                    json!({
                        "available": current.is_some(),
                        "contentMatchesIntent": current
                            .as_ref()
                            .and_then(|c| c.content.as_ref())
                            .is_some_and(|a| json_deep_equal(a, content)),
                    })
                });
                rebuilt.insert("readback".to_string(), rb);
                let ev_val = Value::Object(rebuilt);
                make_unknown(&mut value, &ev_val, &journal_path_str, &request_id);
                return Ok(value.clone());
            }

            if let Some((unresolved_path, record)) =
                store.find_target_record(&["unknown", "dispatched"])
            {
                if let Some(adm) = record.get("identityAdmission") {
                    let same_intent = record.get("intentBinding").and_then(Value::as_str)
                        == Some(intent_binding.as_str());
                    value.data["originalAttempt"] = json!({
                        "requestId": record.get("requestId").cloned().unwrap_or(Value::Null),
                        "action": record.get("action").cloned().unwrap_or(Value::Null),
                        "contentDigest": record.get("contentDigest").cloned().unwrap_or(Value::Null),
                        "matchesCurrentIntent": same_intent,
                        "identityAdmission": adm,
                    });
                    if same_intent {
                        value.data["identityAdmission"] = adm.clone();
                    }
                }
                let mut rebuilt = Map::new();
                rebuilt.insert(
                    "stage".to_string(),
                    record
                        .get("stage")
                        .cloned()
                        .unwrap_or_else(|| json!("dispatch")),
                );
                rebuilt.insert("dispatched".to_string(), json!(true));
                rebuilt.insert(
                    "acknowledged".to_string(),
                    json!(record.get("acknowledged") == Some(&Value::Bool(true))),
                );
                if let Some(ack) = record.get("acknowledgement") {
                    rebuilt.insert("acknowledgement".to_string(), ack.clone());
                }
                if let Some(diag) = record.get("diagnostic") {
                    rebuilt.insert("diagnostic".to_string(), diag.clone());
                }
                rebuilt.insert(
                    "readback".to_string(),
                    record.get("readback").cloned().unwrap_or_else(
                        || json!({ "available": false, "contentMatchesIntent": false }),
                    ),
                );
                let ev_val = Value::Object(rebuilt);
                let orig_req = record
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or(&request_id);
                make_unknown(
                    &mut value,
                    &ev_val,
                    &unresolved_path.to_string_lossy(),
                    orig_req,
                );
                return Ok(value.clone());
            }

            let mut preflight_token = verified_access_token.clone();
            if let Err(err) = run_preflight(
                &mut value,
                &mut previous_graph,
                &mut qualified_flow_docs,
                &mut provisional_admission,
                &mut preflight_token,
            ) {
                evidence["stage"] = json!("preflight");
                evidence["dispatched"] = json!(false);
                apply_preflight_failure(
                    &mut value,
                    &mut evidence,
                    &provisional_admission,
                    &err,
                    &preflight_token,
                );
                return Ok(value.clone());
            }

            let mut dispatch_token = match verify_dispatch_token_actor(
                &runtime,
                http_transport,
                &mut verified_access_token,
                &actor_user_id,
                has_identity_admission,
            ) {
                Ok(tok) => tok,
                Err(err) => {
                    evidence["stage"] = json!("preflight");
                    evidence["dispatched"] = json!(false);
                    apply_preflight_failure(
                        &mut value,
                        &mut evidence,
                        &provisional_admission,
                        &err,
                        &verified_access_token,
                    );
                    return Ok(value.clone());
                }
            };

            let extra_data = if dataset_type == "process" && !qualified_flow_docs.is_empty() {
                let mut m = Map::new();
                m.insert(
                    "semantic_context".to_string(),
                    json!({ "flow_documents": qualified_flow_docs }),
                );
                Some(m)
            } else {
                None
            };

            let wctx = WriteRuntimeContext {
                cwd,
                env,
                offline,
                runtime: &runtime,
                http_transport,
                tidas_runner,
            };
            let mut dispatched = false;
            let mut pre_dispatch_err: Option<AppError> = None;
            let dispatch_res = dispatch_dataset_write_http(
                &wctx,
                &dispatch_token,
                dataset_type,
                action,
                &id,
                &version,
                if action == "delete" {
                    None
                } else {
                    Some(content)
                },
                expected.as_ref(),
                previous_graph.as_ref(),
                extra_data.as_ref(),
                &mut || {
                    if let Some(ref parsed_adm) = parsed_identity_admission
                        && let Err(err) = assert_identity_admission_fresh(parsed_adm, &now_fn())
                    {
                        pre_dispatch_err = Some(err.clone());
                        return Err(err);
                    }
                    evidence["stage"] = json!("dispatch");
                    evidence["dispatched"] = json!(true);
                    if let Err(err) = persist_record("dispatched", &evidence, &value, None) {
                        pre_dispatch_err = Some(err.clone());
                        return Err(err);
                    }
                    dispatched = true;
                    Ok(())
                },
            );

            match dispatch_res {
                Ok(resp) => {
                    evidence["acknowledged"] = json!(true);
                    let mut ack_obj = Map::new();
                    ack_obj.insert("received".to_string(), json!(true));
                    ack_obj.insert("ok".to_string(), json!(true));
                    if resp.get("modelId").and_then(Value::as_str) == Some(id.as_str()) {
                        ack_obj.insert("modelId".to_string(), json!(id));
                    }
                    if resp.get("version").and_then(Value::as_str) == Some(version.as_str()) {
                        ack_obj.insert("version".to_string(), json!(version));
                    }
                    if let Some(d) = resp.get("data").and_then(Value::as_object)
                        && d.get("id").and_then(Value::as_str) == Some(id.as_str())
                        && d.get("version").and_then(Value::as_str) == Some(version.as_str())
                    {
                        ack_obj.insert("data".to_string(), json!({ "id": id, "version": version }));
                    }
                    evidence["acknowledgement"] = Value::Object(ack_obj);
                    evidence["stage"] = json!("readback");
                    evidence["diagnostic"] = json!({
                        "category": "service",
                        "code": "WRITE_READBACK_PENDING",
                        "message": "The write was acknowledged; independent readback has not completed.",
                    });
                    if persist_record("unknown", &evidence, &value, None).is_err() {
                        value.warnings.push(WarningRecord {
                            code: "JOURNAL_UPDATE_UNAVAILABLE".to_string(),
                            message: "The original pre-dispatch record remains the recovery basis; do not replay this write.".to_string(),
                        });
                        make_unknown(&mut value, &evidence, &journal_path_str, &request_id);
                        return Ok(value.clone());
                    }

                    let current = match lookup(&mut dispatch_token) {
                        Ok(cur) => cur,
                        Err(err) => {
                            let diag = format_write_diagnostic(
                                &err,
                                None,
                                &dispatch_token,
                                &runtime.publishable_key,
                                env,
                            );
                            evidence["diagnostic"] = serde_json::to_value(&diag).unwrap();
                            let _ = persist_record("unknown", &evidence, &value, None);
                            make_unknown(&mut value, &evidence, &journal_path_str, &request_id);
                            return Ok(value.clone());
                        }
                    };
                    let matches_intent = current
                        .as_ref()
                        .and_then(|c| c.content.as_ref())
                        .is_some_and(|a| json_deep_equal(a, content));
                    evidence["readback"] = json!({
                        "available": current.is_some(),
                        "contentMatchesIntent": matches_intent,
                    });
                    let readback_ok = if action == "delete" {
                        current.is_none()
                    } else {
                        matches_intent
                    };
                    if !readback_ok {
                        evidence["diagnostic"] = json!({
                            "category": "conflict",
                            "code": "WRITE_READBACK_MISMATCH",
                            "message": "Exact target readback did not match the acknowledged write intent.",
                        });
                        let _ = persist_record("unknown", &evidence, &value, None);
                        make_unknown(&mut value, &evidence, &journal_path_str, &request_id);
                        return Ok(value.clone());
                    }
                    evidence.as_object_mut().unwrap().shift_remove("diagnostic");
                    if persist_record("completed", &evidence, &value, None).is_err() {
                        value.warnings.push(WarningRecord {
                            code: "JOURNAL_UPDATE_UNAVAILABLE".to_string(),
                            message: "The original pre-dispatch record remains the recovery basis; do not replay this write.".to_string(),
                        });
                        make_unknown(&mut value, &evidence, &journal_path_str, &request_id);
                        return Ok(value.clone());
                    }
                    let data_obj = value.data.as_object_mut().unwrap();
                    for (k, v) in evidence.as_object().unwrap() {
                        data_obj.insert(k.clone(), v.clone());
                    }
                    data_obj.insert(
                        "readback".to_string(),
                        if action == "delete" {
                            json!({
                                "targetAbsent": true,
                                "subject": { "type": dataset_type, "id": id, "version": version },
                            })
                        } else {
                            json!({
                                "contentMatchesIntent": true,
                                "subject": { "type": dataset_type, "id": id, "version": version },
                            })
                        },
                    );
                    value.outcome = if action == "delete" {
                        "dataset_deleted".to_string()
                    } else {
                        "dataset_written".to_string()
                    };
                    value.summary = if action == "delete" {
                        "Draft deletion acknowledged and target absence independently observed."
                            .to_string()
                    } else {
                        "Dataset write acknowledged and exact content independently read back."
                            .to_string()
                    };
                    Ok(value.clone())
                }
                Err(derr) => {
                    let mut finish_unknown = |err: AppError,
                                              status_opt: Option<u16>|
                     -> CommandResult {
                        let diag = format_write_diagnostic(
                            &err,
                            status_opt,
                            &dispatch_token,
                            &runtime.publishable_key,
                            env,
                        );
                        evidence["diagnostic"] = serde_json::to_value(&diag).unwrap();
                        let current = lookup(&mut dispatch_token).ok().flatten();
                        evidence["readback"] = json!({
                            "available": current.is_some(),
                            "contentMatchesIntent": current.as_ref().is_some_and(|c| c.content.as_ref() == Some(content)),
                        });
                        if persist_record("unknown", &evidence, &value, None).is_err() {
                            value.warnings.push(WarningRecord {
                                    code: "JOURNAL_UPDATE_UNAVAILABLE".to_string(),
                                    message: "The original pre-dispatch record remains the recovery basis; do not replay this write.".to_string(),
                                });
                        }
                        make_unknown(&mut value, &evidence, &journal_path_str, &request_id);
                        value.clone()
                    };
                    match derr {
                        DispatchError::App(e) if !dispatched => {
                            let app_err = pre_dispatch_err.unwrap_or(e);
                            evidence["stage"] = json!("preflight");
                            evidence["dispatched"] = json!(false);
                            apply_preflight_failure(
                                &mut value,
                                &mut evidence,
                                &provisional_admission,
                                &app_err,
                                &dispatch_token,
                            );
                            Ok(value.clone())
                        }
                        DispatchError::Rejected(receipt) => {
                            let diag = CommandErrorBody {
                                category: receipt.category,
                                code: receipt.code.clone(),
                                message: "Service rejected the operation without applying the requested mutation.".to_string(),
                                http_status: None,
                                service_code: None,
                                timed_out: None,
                            };
                            evidence["diagnostic"] = serde_json::to_value(&diag).unwrap();
                            apply_service_rejection(&mut value, &receipt);
                            let data_obj = value.data.as_object_mut().unwrap();
                            for (k, v) in evidence.as_object().unwrap() {
                                data_obj.insert(k.clone(), v.clone());
                            }
                            let saved = serde_json::to_value(&value).unwrap();
                            if persist_record("rejected", &evidence, &value, Some(&saved)).is_err()
                            {
                                value.warnings.push(WarningRecord {
                                    code: "JOURNAL_UPDATE_UNAVAILABLE".to_string(),
                                    message: "The refusal was observed, but its durable result could not be saved. The original request remains non-replayable.".to_string(),
                                });
                            }
                            Ok(value.clone())
                        }
                        DispatchError::Http(hf) => Ok(finish_unknown(
                            AppError::cli("REMOTE_REQUEST_FAILED", hf.message, 1),
                            Some(hf.status),
                        )),
                        DispatchError::App(err) => Ok(finish_unknown(err, None)),
                    }
                }
            }
        },
    )?;

    apply_dataset_mutation_continuation(&mut out_result);
    Ok(out_result)
}

// =========================================================================
// 6. `dataset source upload-attachments`
// =========================================================================

fn mime_type_for_file(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("csv") => "text/csv",
        Some("txt") => "text/plain",
        Some("xml") => "application/xml",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

fn encode_storage_key(key: &str) -> String {
    key.split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/")
}

fn digital_file_basename(uri: &str) -> String {
    let normalized = uri.trim().replace('\\', "/");
    match normalized.rfind('/') {
        Some(idx) => normalized[idx + 1..].to_string(),
        None => normalized,
    }
}

fn entry_uri(entry: &Value) -> &str {
    match entry {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("@uri").and_then(Value::as_str).unwrap_or(""),
        _ => "",
    }
}

#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_source_upload_attachments_action(
    request: &Map<String, Value>,
    input_path: &str,
    dry_run: bool,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    http_transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let content = require_content("source", request.get("content"))?;
    let bucket = request
        .get("bucket")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::input("VALUE_REQUIRED", "bucket must be a non-empty string."))?;
    if !re_bucket_name().is_match(bucket) {
        return Err(AppError::input(
            "BUCKET_INVALID",
            "bucket must be a simple storage bucket identifier.",
        ));
    }
    let Some(attachments) = request.get("attachments").and_then(Value::as_array) else {
        return Err(AppError::input(
            "ATTACHMENTS_REQUIRED",
            "attachments must explicitly select local files with name, path, size and sha256.",
        ));
    };
    if attachments.is_empty() {
        return Err(AppError::input(
            "ATTACHMENTS_REQUIRED",
            "attachments must explicitly select local files with name, path, size and sha256.",
        ));
    }

    let base_dir = if input_path == "-" {
        cwd.to_path_buf()
    } else {
        resolve_path(cwd, input_path)
            .parent()
            .unwrap_or(cwd)
            .to_path_buf()
    };

    let mut selected_paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut selected_bytes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut file_index: BTreeMap<String, String> = BTreeMap::new();

    for entry in attachments {
        let att = require_json_object(Some(entry), "attachment")?;
        let name = att
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "attachment.name must be a non-empty string.",
                )
            })?;
        let source = att
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "attachment.path must be a non-empty string.",
                )
            })?;
        let base_name = Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if base_name != name
            || matches!(name, "." | "..")
            || name.contains('/')
            || name.contains('\\')
            || selected_paths.contains_key(name)
        {
            return Err(AppError::input(
                "ATTACHMENT_NAME_INVALID",
                "Attachment names must be distinct file basenames.",
            ));
        }
        if input_path == "-" && !Path::new(source).is_absolute() {
            return Err(AppError::input(
                "PATH_ABSOLUTE_REQUIRED",
                "Stdin file references must be absolute.",
            ));
        }
        let resolved_file = resolve_path(&base_dir, source);
        let bytes = fs::read(&resolved_file).map_err(|_| {
            AppError::input(
                "INPUT_NOT_FOUND",
                format!("Cannot read attachment file: {}", resolved_file.display()),
            )
        })?;
        let expected_size = att.get("size").and_then(Value::as_u64);
        let expected_sha = att.get("sha256").and_then(Value::as_str);
        if expected_size != Some(bytes.len() as u64)
            || expected_sha != Some(sha256_hex(&bytes).as_str())
        {
            return Err(AppError::input(
                "ATTACHMENT_CHANGED",
                "Attachment size or SHA-256 differs from the explicit request.",
            ));
        }
        file_index.insert(name.to_ascii_lowercase(), name.to_string());
        selected_paths.insert(name.to_string(), resolved_file);
        selected_bytes.insert(name.to_string(), bytes);
    }

    let (source_id, source_ver) =
        dataset_identity(&Map::new(), content.as_object().unwrap(), Some("source"));
    let raw_digital = content
        .get("sourceDataSet")
        .and_then(|s| s.get("sourceInformation"))
        .and_then(|s| s.get("dataSetInformation"))
        .and_then(|s| s.get("referenceToDigitalFile"));
    let entries = ensure_json_list(raw_digital);

    let mut references = Vec::new();
    let mut file_order: Vec<String> = Vec::new();
    let mut files_by_key: BTreeMap<String, (PathBuf, usize, &'static str, BTreeSet<String>)> =
        BTreeMap::new();
    let mut local_refs = 0usize;
    let mut remote_refs = 0usize;
    let mut unresolved_refs = 0usize;
    let mut source_rewritten = false;

    for entry in &entries {
        let orig = entry_uri(entry);
        let trimmed = orig.trim();
        if trimmed.is_empty() {
            references.push(json!({
                "source_id": source_id,
                "source_version": source_ver,
                "original_uri": orig,
                "kind": "empty",
                "resolved_file": null,
                "bucket_key": null,
                "rewritten_uri": orig,
                "status": "left_as_is",
            }));
            continue;
        }
        if re_http_scheme().is_match(trimmed) {
            remote_refs += 1;
            references.push(json!({
                "source_id": source_id,
                "source_version": source_ver,
                "original_uri": orig,
                "kind": "remote",
                "resolved_file": null,
                "bucket_key": null,
                "rewritten_uri": orig,
                "status": "left_as_is",
            }));
            continue;
        }
        local_refs += 1;
        let base = digital_file_basename(orig);
        let Some(resolved_name) = file_index.get(&base.to_ascii_lowercase()) else {
            unresolved_refs += 1;
            references.push(json!({
                "source_id": source_id,
                "source_version": source_ver,
                "original_uri": orig,
                "kind": "local",
                "resolved_file": null,
                "bucket_key": null,
                "rewritten_uri": orig,
                "status": "unresolved",
            }));
            continue;
        };
        let rewritten = format!("../{bucket}/{resolved_name}");
        if rewritten != orig {
            source_rewritten = true;
        }
        let label = format!(
            "{}@{}",
            source_id.as_deref().unwrap_or("unknown"),
            source_ver.as_deref().unwrap_or("unknown")
        );
        let fpath = selected_paths.get(resolved_name).unwrap().clone();
        let fsize = selected_bytes.get(resolved_name).unwrap().len();
        files_by_key
            .entry(resolved_name.clone())
            .and_modify(|(_, _, _, refs_set)| {
                refs_set.insert(label.clone());
            })
            .or_insert_with(|| {
                file_order.push(resolved_name.clone());
                let mut set = BTreeSet::new();
                set.insert(label);
                (fpath, fsize, mime_type_for_file(resolved_name), set)
            });
        references.push(json!({
            "source_id": source_id,
            "source_version": source_ver,
            "original_uri": orig,
            "kind": "local",
            "resolved_file": resolved_name,
            "bucket_key": resolved_name,
            "rewritten_uri": rewritten,
            "status": "rewritten",
        }));
    }

    let runtime = require_supabase_rest_runtime(env, cwd)?;
    if unresolved_refs > 0 || files_by_key.len() != selected_paths.len() {
        return Err(AppError::input(
            "ATTACHMENT_SCOPE_MISMATCH",
            "Every selected file must resolve to an explicit Source digital-file reference, with no unresolved local references.",
        ));
    }

    let storage_base = format!("{}/storage/v1", runtime.project_base_url);
    let mut file_reports = Vec::new();
    let mut verified_keys = BTreeSet::new();

    if dry_run {
        for key in &file_order {
            let (fpath, fsize, ctype, ref_by) = &files_by_key[key];
            file_reports.push(json!({
                "bucket_key": key,
                "source_path": fpath.to_string_lossy(),
                "size_bytes": fsize,
                "content_type": ctype,
                "referenced_by": ref_by.iter().collect::<Vec<_>>(),
                "status": "planned",
                "error": null,
            }));
        }
    } else {
        assert_online(offline)?;
        let session =
            resolve_user_session(&runtime, http_transport, 30_000, false, SystemTime::now())?;
        for key in &file_order {
            let (fpath, fsize, ctype, ref_by) = &files_by_key[key];
            let encoded = encode_storage_key(key);
            let bytes = selected_bytes.get(key).unwrap();
            let mut upload_headers =
                build_supabase_auth_headers(&runtime.publishable_key, &session.access_token);
            upload_headers.push(("content-type".to_string(), (*ctype).to_string()));
            upload_headers.push(("x-upsert".to_string(), "false".to_string()));
            let upload_url = format!("{storage_base}/object/{bucket}/{encoded}");
            let mut status_str = "verified";
            let mut err_msg: Option<&str> = None;

            let up_res = http_transport.request_raw(
                "POST",
                &upload_url,
                &upload_headers,
                Some(bytes.as_slice()),
                HttpRequestOptions {
                    timeout_ms: 30_000,
                    max_bytes: None,
                    allow_redirects: false,
                },
            );
            let upload_ok = up_res
                .as_ref()
                .is_ok_and(|r| (200..300).contains(&r.status));
            if !upload_ok {
                status_str = "failed";
                err_msg = Some(
                    "Attachment upload or verification failed; inspect the original storage object before retrying.",
                );
            } else {
                // Step 2: verify via object/sign
                let mut sign_headers =
                    build_supabase_auth_headers(&runtime.publishable_key, &session.access_token);
                sign_headers.push(("content-type".to_string(), "application/json".to_string()));
                let sign_url = format!("{storage_base}/object/sign/{bucket}/{encoded}");
                let sign_ok = http_request_text(
                    http_transport,
                    "POST",
                    &sign_url,
                    &sign_headers,
                    Some(r#"{"expiresIn":60}"#),
                    HttpRequestOptions {
                        timeout_ms: 30_000,
                        max_bytes: None,
                        allow_redirects: false,
                    },
                )
                .is_ok_and(|r| (200..300).contains(&r.status));
                if !sign_ok {
                    status_str = "failed";
                    err_msg = Some(
                        "Attachment upload or verification failed; inspect the original storage object before retrying.",
                    );
                } else {
                    // Step 3: independent download readback byte/SHA-256 verification
                    let dl_headers = build_supabase_auth_headers(
                        &runtime.publishable_key,
                        &session.access_token,
                    );
                    let dl_url = format!("{storage_base}/object/{bucket}/{encoded}");
                    let dl_ok = http_transport
                        .request_raw(
                            "GET",
                            &dl_url,
                            &dl_headers,
                            None,
                            HttpRequestOptions {
                                timeout_ms: 10_000,
                                max_bytes: None,
                                allow_redirects: false,
                            },
                        )
                        .is_ok_and(|r| {
                            (200..300).contains(&r.status)
                                && r.body.len() == bytes.len()
                                && sha256_hex(&r.body) == sha256_hex(bytes)
                        });
                    if !dl_ok {
                        status_str = "failed";
                        err_msg = Some(
                            "Attachment upload or verification failed; inspect the original storage object before retrying.",
                        );
                    } else {
                        verified_keys.insert(key.clone());
                    }
                }
            }
            file_reports.push(json!({
                "bucket_key": key,
                "source_path": fpath.to_string_lossy(),
                "size_bytes": fsize,
                "content_type": ctype,
                "referenced_by": ref_by.iter().collect::<Vec<_>>(),
                "status": status_str,
                "error": err_msg,
            }));
        }
    }

    let mut out_refs = Vec::with_capacity(references.len());
    for mut r in references {
        let succeeded = !dry_run
            && r.get("bucket_key")
                .and_then(Value::as_str)
                .is_some_and(|k| verified_keys.contains(k));
        r.as_object_mut()
            .unwrap()
            .insert("uploadSucceeded".to_string(), json!(succeeded));
        out_refs.push(r);
    }

    let mut candidate = content.clone();
    let rewrite_entry = |entry: Value| -> Value {
        let uri = entry_uri(&entry).to_string();
        let matched = out_refs.iter().find(|r| {
            r.get("original_uri").and_then(Value::as_str) == Some(uri.as_str())
                && r.get("uploadSucceeded") == Some(&Value::Bool(true))
        });
        let Some(m) = matched else {
            return entry;
        };
        let rewritten = m["rewritten_uri"].as_str().unwrap().to_string();
        match entry {
            Value::Object(mut obj) => {
                obj.insert("@uri".to_string(), Value::String(rewritten));
                Value::Object(obj)
            }
            _ => Value::String(rewritten),
        }
    };
    let info = candidate
        .get_mut("sourceDataSet")
        .and_then(Value::as_object_mut)
        .and_then(|s| s.get_mut("sourceInformation"))
        .and_then(Value::as_object_mut)
        .and_then(|s| s.get_mut("dataSetInformation"))
        .and_then(Value::as_object_mut)
        .unwrap();
    let files_val = info.get("referenceToDigitalFile").cloned().unwrap();
    let updated = match files_val {
        Value::Array(arr) => Value::Array(arr.into_iter().map(rewrite_entry).collect()),
        single => rewrite_entry(single),
    };
    info.insert("referenceToDigitalFile".to_string(), updated);

    let files_uploaded = file_reports
        .iter()
        .filter(|f| f["status"].as_str() == Some("verified"))
        .count();
    let files_failed = file_reports
        .iter()
        .filter(|f| f["status"].as_str() == Some("failed"))
        .count();
    let status_val = if dry_run {
        "preview_completed"
    } else if files_failed > 0 {
        "partial"
    } else {
        "completed"
    };

    let data = json!({
        "status": status_val,
        "content": candidate,
        "references": out_refs,
        "files": file_reports,
        "summary": {
            "sources_scanned": 1,
            "local_refs": local_refs,
            "remote_refs": remote_refs,
            "unresolved_refs": unresolved_refs,
            "files_planned": files_by_key.len(),
            "files_uploaded": files_uploaded,
            "files_failed": files_failed,
            "sources_rewritten": usize::from(source_rewritten),
        },
        "recovery": {
            "automaticRetry": false,
            "uploadedObjectsRetained": true,
        },
    });

    value.data = data.clone();
    if status_val == "partial" {
        value.status = "partial".to_string();
    }
    value.outcome = if dry_run {
        "preview_completed".to_string()
    } else if status_val == "partial" {
        "attachments_partially_uploaded".to_string()
    } else {
        "attachments_uploaded".to_string()
    };
    value.summary = if dry_run {
        "Attachment selection checked; no upload was dispatched.".to_string()
    } else if status_val == "partial" {
        "Some attachments failed; unsuccessful references retain their original values.".to_string()
    } else {
        "Selected attachments uploaded; Source content has not been saved.".to_string()
    };
    Ok(data)
}

// =========================================================================
// 7. `dataset batch-apply`
// =========================================================================

fn batch_apply_help_manifest() -> Value {
    json!({
        "schemaVersion": 1,
        "command": "dataset batch-apply",
        "options": [
            "help",
            "json",
            "manifest",
            "concurrency",
            "checkpoint",
            "dry-run",
            "readback",
            "output",
            "force"
        ],
        "defaults": { "concurrency": 4, "dryRun": false, "readback": false },
        "request": {
            "manifest": "JSON object {operations: [...]}, JSON array, or JSONL of {type, operation: create|save|delete, input|content, id?, version?, expectedJsonOrdered|expectedJsonOrderedPath?, verifyReadback?}"
        },
        "effects": "Executes create/save/delete operations in a single keep-alive Node process with resumable checkpointing, mandatory server CAS (expectedJsonOrdered) for save, and optional exact readback. --dry-run performs zero writes.",
        "limitations": [
            "Concurrency is bounded to 1..8 and operations sharing the same (type, id, version) serialize automatically.",
            "Already-succeeded checkpoint entries are skipped on resume; unknown/dispatched checkpoint entries are blocked rather than blindly replayed.",
            "Content-bound identity verdict admission (identityPreflight, identityVerdict, --require-identity-verdict) is not supported in dataset batch-apply; use dataset flow|process create for verdict-governed new drafts.",
            "Model delete is unsupported."
        ],
        "errors": {
            "0": "all operations completed or previewed",
            "1": "one or more operations failed, were rejected, or have unknown outcome",
            "2": "invalid options, manifest, or checkpoint conflict"
        },
        "examples": [
            "tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json",
            "tiangong-lca dataset batch-apply --manifest ./manifest.jsonl --concurrency 4 --checkpoint ./checkpoint.jsonl --readback --json"
        ]
    })
}

fn scan_unsupported_batch_identity(
    value: &Value,
    label: &str,
    recursive: bool,
) -> Result<(), AppError> {
    match value {
        Value::Array(arr) if recursive => {
            for (idx, item) in arr.iter().enumerate() {
                scan_unsupported_batch_identity(item, &format!("{label}[{idx}]"), true)?;
            }
            Ok(())
        }
        Value::Object(obj) => {
            for (k, v) in obj {
                if UNSUPPORTED_BATCH_IDENTITY_FIELDS.contains(&k.as_str()) {
                    return Err(AppError::input_cat(
                        "CAPABILITY_UNSUPPORTED",
                        format!(
                            "{label}: {k} is not supported in dataset batch-apply; use single-dataset dataset flow|process create for content-bound identity admission."
                        ),
                        CommandErrorCategory::CapabilityUnsupported,
                    ));
                }
                if recursive {
                    scan_unsupported_batch_identity(v, &format!("{label}.{k}"), true)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

struct LoadedBatchManifest {
    manifest_dir: PathBuf,
    operations: Vec<Value>,
    concurrency: Option<usize>,
    verify_readback: Option<bool>,
}

fn load_batch_manifest(cwd: &Path, manifest_path: &str) -> Result<LoadedBatchManifest, AppError> {
    let resolved = resolve_path(cwd, manifest_path);
    let raw_text = fs::read_to_string(&resolved).map_err(|_| {
        AppError::input(
            "INPUT_NOT_FOUND",
            format!("Batch manifest not found: {}", resolved.display()),
        )
    })?;
    let manifest_dir = resolved.parent().unwrap_or(cwd).to_path_buf();
    if resolved
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".jsonl")
    {
        let mut ops = Vec::new();
        for (idx, raw_line) in raw_text.lines().enumerate() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
                AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!("Invalid JSONL at line {} in manifest.", idx + 1),
                )
            })?;
            ops.push(parsed);
        }
        return Ok(LoadedBatchManifest {
            manifest_dir,
            operations: ops,
            concurrency: None,
            verify_readback: None,
        });
    }
    let parsed: Value = serde_json::from_str(&raw_text).map_err(|_| {
        AppError::input(
            "BATCH_MANIFEST_INVALID",
            "Batch manifest is not valid JSON.",
        )
    })?;
    if let Value::Array(ops) = parsed {
        return Ok(LoadedBatchManifest {
            manifest_dir,
            operations: ops,
            concurrency: None,
            verify_readback: None,
        });
    }
    if let Value::Object(obj) = parsed {
        scan_unsupported_batch_identity(&Value::Object(obj.clone()), "Batch manifest", false)?;
        let list = obj
            .get("operations")
            .and_then(Value::as_array)
            .or_else(|| obj.get("items").and_then(Value::as_array))
            .cloned()
            .ok_or_else(|| {
                AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    "Batch manifest object must contain an operations (or items) array.",
                )
            })?;
        let concurrency = if let Some(cval) = obj.get("concurrency") {
            let n = cval
                .as_i64()
                .filter(|&n| (1..=8).contains(&n))
                .ok_or_else(|| {
                    AppError::input(
                        "BATCH_CONCURRENCY_INVALID",
                        "Manifest concurrency must be an integer between 1 and 8.",
                    )
                })?;
            Some(n as usize)
        } else {
            None
        };
        let verify_readback = if let Some(rval) = obj.get("verifyReadback") {
            Some(rval.as_bool().ok_or_else(|| {
                AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    "Manifest verifyReadback must be boolean.",
                )
            })?)
        } else {
            None
        };
        return Ok(LoadedBatchManifest {
            manifest_dir,
            operations: list,
            concurrency,
            verify_readback,
        });
    }
    Err(AppError::input(
        "BATCH_MANIFEST_INVALID",
        "Batch manifest must be a JSON object, JSON array, or JSONL file.",
    ))
}

fn load_batch_content_file(manifest_dir: &Path, file_path: &str) -> Result<Value, AppError> {
    let resolved = resolve_path(manifest_dir, file_path);
    let raw = fs::read_to_string(&resolved).map_err(|_| {
        AppError::input(
            "INPUT_NOT_FOUND",
            format!("Dataset input file not found: {}", resolved.display()),
        )
    })?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
        AppError::input(
            "INPUT_INVALID_JSON",
            format!(
                "Dataset input file is not valid JSON: {}",
                resolved.display()
            ),
        )
    })?;
    if !parsed.is_object() {
        return Err(AppError::input(
            "OBJECT_REQUIRED",
            format!(
                "Dataset input file must contain a JSON object: {}",
                resolved.display()
            ),
        ));
    }
    Ok(parsed)
}

#[derive(Clone)]
struct NormalizedBatchOp {
    index: usize,
    operation_id: String,
    dataset_type: String,
    operation: String,
    id: String,
    version: String,
    content: Option<Value>,
    expected_json_ordered: Option<Value>,
    extra_data: Option<Map<String, Value>>,
    verify_readback: bool,
    operation_sha256: String,
    resource_key: String,
}

#[derive(Clone)]
struct BatchCheckpointEntry {
    operation_id: String,
    operation_sha256: String,
    dataset_type: String,
    operation: String,
    id: String,
    version: String,
    status: String,
    readback_verified: Option<bool>,
    error_code: Option<String>,
    updated_at: String,
}

impl BatchCheckpointEntry {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("operationId".to_string(), json!(self.operation_id));
        m.insert("operationSha256".to_string(), json!(self.operation_sha256));
        m.insert("type".to_string(), json!(self.dataset_type));
        m.insert("operation".to_string(), json!(self.operation));
        m.insert("id".to_string(), json!(self.id));
        m.insert("version".to_string(), json!(self.version));
        m.insert("status".to_string(), json!(self.status));
        if let Some(rv) = self.readback_verified {
            m.insert("readbackVerified".to_string(), json!(rv));
        }
        if let Some(ref ec) = self.error_code {
            m.insert("errorCode".to_string(), json!(ec));
        }
        m.insert("updatedAt".to_string(), json!(self.updated_at));
        Value::Object(m)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            operation_id: obj.get("operationId")?.as_str()?.to_string(),
            operation_sha256: obj.get("operationSha256")?.as_str()?.to_string(),
            dataset_type: obj.get("type")?.as_str()?.to_string(),
            operation: obj.get("operation")?.as_str()?.to_string(),
            id: obj.get("id")?.as_str()?.to_string(),
            version: obj.get("version")?.as_str()?.to_string(),
            status: obj.get("status")?.as_str()?.to_string(),
            readback_verified: obj.get("readbackVerified").and_then(Value::as_bool),
            error_code: obj
                .get("errorCode")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            updated_at: obj.get("updatedAt")?.as_str()?.to_string(),
        })
    }
}

fn assert_private_checkpoint_file(path: &Path) -> Result<bool, AppError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => {
            return Err(AppError::input(
                "BATCH_CHECKPOINT_UNSAFE",
                "Checkpoint file must be a private regular file.",
            ));
        }
    };
    if !is_private_journal_file(&meta) {
        return Err(AppError::input(
            "BATCH_CHECKPOINT_UNSAFE",
            "Checkpoint file must be a private regular file.",
        ));
    }
    Ok(true)
}

fn wal_path_for_json_checkpoint(checkpoint_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.wal.jsonl", checkpoint_path.display()))
}

fn parse_jsonl_checkpoint_text(
    raw: &str,
    entries: &mut BTreeMap<String, BatchCheckpointEntry>,
) -> Result<(), AppError> {
    for (idx, line) in raw.lines().enumerate() {
        let parsed: Value = serde_json::from_str(line).map_err(|_| {
            AppError::input(
                "BATCH_CHECKPOINT_INVALID",
                format!("Invalid JSONL checkpoint at line {}.", idx + 1),
            )
        })?;
        let entry = BatchCheckpointEntry::from_json(&parsed).ok_or_else(|| {
            AppError::input(
                "BATCH_CHECKPOINT_INVALID",
                format!("Malformed checkpoint entry at line {}.", idx + 1),
            )
        })?;
        entries.insert(entry.operation_id.clone(), entry);
    }
    Ok(())
}

fn read_existing_checkpoint_text(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(|err| {
        AppError::input(
            "BATCH_CHECKPOINT_UNREADABLE",
            format!(
                "Cannot read batch checkpoint file {}: {err}",
                path.display()
            ),
        )
    })
}

fn read_checkpoint_file(
    checkpoint_path: &Path,
) -> Result<BTreeMap<String, BatchCheckpointEntry>, AppError> {
    let mut entries = BTreeMap::new();
    let is_jsonl = checkpoint_path
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".jsonl");
    if is_jsonl {
        if !assert_private_checkpoint_file(checkpoint_path)? {
            return Ok(entries);
        }
        let raw = read_existing_checkpoint_text(checkpoint_path)?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            parse_jsonl_checkpoint_text(trimmed, &mut entries)?;
        }
        return Ok(entries);
    }
    if assert_private_checkpoint_file(checkpoint_path)? {
        let raw = read_existing_checkpoint_text(checkpoint_path)?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
                AppError::input(
                    "BATCH_CHECKPOINT_INVALID",
                    "Checkpoint file is not valid JSON.",
                )
            })?;
            let entries_obj = parsed
                .get("entries")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    AppError::input(
                        "BATCH_CHECKPOINT_INVALID",
                        "JSON checkpoint file must contain an entries object.",
                    )
                })?;
            for entry_val in entries_obj.values() {
                let entry = BatchCheckpointEntry::from_json(entry_val).ok_or_else(|| {
                    AppError::input(
                        "BATCH_CHECKPOINT_INVALID",
                        "JSON checkpoint file contains a malformed entry.",
                    )
                })?;
                entries.insert(entry.operation_id.clone(), entry);
            }
        }
    }
    let wal_path = wal_path_for_json_checkpoint(checkpoint_path);
    if assert_private_checkpoint_file(&wal_path)? {
        let wal_raw = read_existing_checkpoint_text(&wal_path)?;
        let trimmed = wal_raw.trim();
        if !trimmed.is_empty() {
            parse_jsonl_checkpoint_text(trimmed, &mut entries)?;
        }
    }
    Ok(entries)
}

fn append_jsonl_checkpoint_entry(
    file_path: &Path,
    entry: &BatchCheckpointEntry,
) -> Result<(), AppError> {
    assert_private_checkpoint_file(file_path)?;
    if let Some(parent) = file_path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_private_dir(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let line = format!("{}\n", serde_json::to_string(&entry.to_json()).unwrap());
    (|| -> std::io::Result<()> {
        let mut f = opts.open(file_path)?;
        f.write_all(line.as_bytes())
    })()
    .map_err(|_| {
        AppError::cli(
            "BATCH_CHECKPOINT_WRITE_FAILED",
            "Could not append batch checkpoint entry.",
            1,
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(file_path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn flush_json_checkpoint(
    checkpoint_path: &Path,
    entries: &BTreeMap<String, BatchCheckpointEntry>,
) -> Result<(), AppError> {
    let mut entries_map = Map::new();
    for (k, v) in entries {
        entries_map.insert(k.clone(), v.to_json());
    }
    let payload = json!({
        "schemaVersion": DATASET_BATCH_CHECKPOINT_SCHEMA,
        "entries": Value::Object(entries_map),
    });
    let text = format!("{}\n", serde_json::to_string_pretty(&payload).unwrap());
    write_private_file_atomic(checkpoint_path, &text, true).map_err(|_| {
        AppError::cli(
            "BATCH_CHECKPOINT_WRITE_FAILED",
            "Could not flush JSON checkpoint file.",
            1,
        )
    })?;
    let _ = fs::remove_file(wal_path_for_json_checkpoint(checkpoint_path));
    Ok(())
}

fn normalize_batch_operations(
    raw_ops: &[Value],
    default_readback: bool,
    manifest_dir: &Path,
) -> Result<Vec<NormalizedBatchOp>, AppError> {
    if raw_ops.is_empty() {
        return Err(AppError::input(
            "BATCH_MANIFEST_INVALID",
            "Batch manifest must contain at least one operation.",
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_ops.len());
    for (index, raw_val) in raw_ops.iter().enumerate() {
        let Some(raw) = raw_val.as_object() else {
            return Err(AppError::input(
                "BATCH_MANIFEST_INVALID",
                format!("Manifest entry {index} must be a JSON object."),
            ));
        };
        scan_unsupported_batch_identity(raw_val, &format!("Manifest entry {index}"), false)?;
        let Some(dtype) = raw
            .get("type")
            .and_then(Value::as_str)
            .filter(|t| WRITABLE_DATASET_TYPES.contains(t))
        else {
            return Err(AppError::input(
                "BATCH_MANIFEST_INVALID",
                format!("Manifest entry {index} has unsupported dataset type."),
            ));
        };
        let Some(op_kind) = raw
            .get("operation")
            .and_then(Value::as_str)
            .filter(|o| matches!(*o, "create" | "save" | "delete"))
        else {
            return Err(AppError::input(
                "BATCH_MANIFEST_INVALID",
                format!("Manifest entry {index} must specify operation create, save, or delete."),
            ));
        };
        if dtype == "model" && op_kind == "delete" {
            return Err(AppError::input_cat(
                "CAPABILITY_UNSUPPORTED",
                format!("Manifest entry {index}: Model deletion is outside this interface."),
                CommandErrorCategory::CapabilityUnsupported,
            ));
        }
        let verify_readback = match raw.get("verifyReadback") {
            None => default_readback,
            Some(Value::Bool(b)) => *b || default_readback,
            Some(_) => {
                return Err(AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!("Manifest entry {index}: verifyReadback must be boolean."),
                ));
            }
        };
        let extra_data = match raw.get("extraData") {
            None => None,
            Some(Value::Object(ed)) => {
                scan_unsupported_batch_identity(
                    &Value::Object(ed.clone()),
                    &format!("Manifest entry {index}.extraData"),
                    true,
                )?;
                Some(ed.clone())
            }
            Some(_) => {
                return Err(AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!("Manifest entry {index}: extraData must be a JSON object."),
                ));
            }
        };
        let content = if op_kind != "delete" {
            if raw.contains_key("content") && raw.contains_key("input") {
                return Err(AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!(
                        "Manifest entry {index}: provide either inline content or input path, not both."
                    ),
                ));
            }
            let loaded = if let Some(c) = raw.get("content") {
                c.clone()
            } else if let Some(ip) = trim_json_token(raw.get("input")) {
                load_batch_content_file(manifest_dir, &ip)?
            } else {
                return Err(AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!("Manifest entry {index}: {op_kind} requires input or content."),
                ));
            };
            let _ = require_content(dtype, Some(&loaded))?;
            Some(loaded)
        } else {
            None
        };
        if raw.contains_key("expectedJsonOrdered") && raw.contains_key("expectedJsonOrderedPath") {
            return Err(AppError::input(
                "BATCH_MANIFEST_INVALID",
                format!(
                    "Manifest entry {index}: provide either expectedJsonOrdered or expectedJsonOrderedPath, not both."
                ),
            ));
        }
        let expected_json_ordered = if let Some(exp) = raw.get("expectedJsonOrdered") {
            if !exp.is_object() {
                return Err(AppError::input(
                    "BATCH_MANIFEST_INVALID",
                    format!("Manifest entry {index}: expectedJsonOrdered must be a JSON object."),
                ));
            }
            Some(exp.clone())
        } else if let Some(ep) = trim_json_token(raw.get("expectedJsonOrderedPath")) {
            Some(load_batch_content_file(manifest_dir, &ep)?)
        } else {
            None
        };
        if op_kind == "save" && expected_json_ordered.is_none() {
            return Err(AppError::input(
                "CAS_EXPECTED_CONTENT_REQUIRED",
                format!(
                    "Manifest entry {index}: save requires expectedJsonOrdered (or expectedJsonOrderedPath) for server CAS."
                ),
            ));
        }
        let (derived_id, derived_ver) = match content.as_ref() {
            Some(c) => dataset_identity(
                &Map::new(),
                c.as_object().unwrap(),
                Some(dataset_kind(dtype)),
            ),
            None => (None, None),
        };
        let explicit_id = trim_json_token(raw.get("id"));
        let explicit_ver = trim_json_token(raw.get("version"));
        if let (Some(eid), Some(did)) = (explicit_id.as_deref(), derived_id.as_deref())
            && eid != did
        {
            return Err(AppError::input_cat(
                "IDENTITY_MISMATCH",
                format!("Manifest entry {index}: explicit id does not match dataset content UUID."),
                CommandErrorCategory::Conflict,
            ));
        }
        if let (Some(ever), Some(dver)) = (explicit_ver.as_deref(), derived_ver.as_deref())
            && ever != dver
        {
            return Err(AppError::input_cat(
                "IDENTITY_MISMATCH",
                format!(
                    "Manifest entry {index}: explicit version does not match dataset content version."
                ),
                CommandErrorCategory::Conflict,
            ));
        }
        let id = explicit_id.or(derived_id);
        let version = explicit_ver.or(derived_ver);
        let (Some(id), Some(version)) = (id, version) else {
            return Err(AppError::input(
                "IDENTITY_INVALID",
                format!(
                    "Manifest entry {index} requires a canonical UUID and exact 00.00.000 version."
                ),
            ));
        };
        if !re_any_uuid().is_match(&id) || !is_exact_version(&version) {
            return Err(AppError::input(
                "IDENTITY_INVALID",
                format!(
                    "Manifest entry {index} requires a canonical UUID and exact 00.00.000 version."
                ),
            ));
        }
        let operation_id = trim_json_token(raw.get("operationId"))
            .unwrap_or_else(|| format!("{index}:{op_kind}:{dtype}:{id}@{version}"));
        if !seen_ids.insert(operation_id.clone()) {
            return Err(AppError::input(
                "BATCH_MANIFEST_INVALID",
                format!("Duplicate operationId '{operation_id}' in batch manifest."),
            ));
        }
        let operation_sha256 = content_digest(&json!({
            "operationId": operation_id,
            "type": dtype,
            "operation": op_kind,
            "id": id,
            "version": version,
            "content": content,
            "expectedJsonOrdered": expected_json_ordered,
            "extraData": extra_data.as_ref().map(|m| Value::Object(m.clone())).unwrap_or(Value::Null),
        }));
        out.push(NormalizedBatchOp {
            index,
            operation_id,
            dataset_type: dtype.to_string(),
            operation: op_kind.to_string(),
            id: id.clone(),
            version: version.clone(),
            content,
            expected_json_ordered,
            extra_data,
            verify_readback,
            operation_sha256,
            resource_key: format!("{dtype}:{id}@{version}"),
        });
    }
    Ok(out)
}

fn is_server_cas_enforced(op: &NormalizedBatchOp) -> bool {
    op.operation == "save" && op.dataset_type != "model"
}

fn make_batch_item_result(
    op: &NormalizedBatchOp,
    status: &str,
    readback_verified: Option<bool>,
    error_code: Option<&str>,
    error_category: Option<&str>,
) -> Value {
    let mut m = Map::new();
    m.insert("index".to_string(), json!(op.index));
    m.insert("operationId".to_string(), json!(op.operation_id));
    m.insert("type".to_string(), json!(op.dataset_type));
    m.insert("operation".to_string(), json!(op.operation));
    m.insert("id".to_string(), json!(op.id));
    m.insert("version".to_string(), json!(op.version));
    m.insert("status".to_string(), json!(status));
    m.insert("casEnforced".to_string(), json!(is_server_cas_enforced(op)));
    m.insert("readbackRequested".to_string(), json!(op.verify_readback));
    m.insert(
        "readbackVerified".to_string(),
        match readback_verified {
            Some(b) => json!(b),
            None => Value::Null,
        },
    );
    if let Some(ec) = error_code {
        m.insert("errorCode".to_string(), json!(ec));
    }
    if let Some(cat) = error_category {
        m.insert("errorCategory".to_string(), json!(cat));
    }
    Value::Object(m)
}

struct BatchPoolState {
    remaining: VecDeque<NormalizedBatchOp>,
    in_flight: BTreeSet<String>,
    fatal: Option<AppError>,
}

fn execute_batch_pool(
    runnable: Vec<NormalizedBatchOp>,
    concurrency: usize,
    execute: &(dyn Fn(&NormalizedBatchOp) -> Result<(), AppError> + Sync),
) -> Result<(), AppError> {
    let worker_count = concurrency.min(runnable.len());
    let shared = Mutex::new(BatchPoolState {
        remaining: runnable.into_iter().collect(),
        in_flight: BTreeSet::new(),
        fatal: None,
    });
    let cv = Condvar::new();
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let item = {
                        let mut guard = shared.lock().unwrap();
                        loop {
                            if guard.fatal.is_some() || guard.remaining.is_empty() {
                                return;
                            }
                            if let Some(pos) = guard
                                .remaining
                                .iter()
                                .position(|it| !guard.in_flight.contains(&it.resource_key))
                            {
                                let chosen = guard.remaining.remove(pos).unwrap();
                                guard.in_flight.insert(chosen.resource_key.clone());
                                break chosen;
                            }
                            guard = cv.wait(guard).unwrap();
                        }
                    };
                    let res = execute(&item);
                    let mut guard = shared.lock().unwrap();
                    guard.in_flight.remove(&item.resource_key);
                    if let Err(err) = res
                        && guard.fatal.is_none()
                    {
                        guard.fatal = Some(err);
                        guard.remaining.clear();
                    }
                    cv.notify_all();
                }
            });
        }
    });
    if let Some(err) = shared.into_inner().unwrap().fatal {
        return Err(err);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_dataset_batch_apply_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    package_root: Option<&Path>,
    http_transport: &(dyn HttpTransport + Sync),
    tidas_runner: &(dyn TidasRunner + Sync),
) -> CliResult {
    let json_flag = args.iter().any(|a| a == "--json");
    let mut value = CommandResult::new("dataset batch-apply");
    let run = (|| -> Result<CliResult, AppError> {
        let parsed = parse_strict_options(
            args,
            &[
                "help",
                "json",
                "manifest",
                "concurrency",
                "checkpoint",
                "dry-run",
                "readback",
                "output",
                "force",
            ],
            &["help", "json", "dry-run", "readback", "force"],
            &[],
            "Unknown, duplicated or malformed batch-apply option. Inspect --help.",
        )?;
        let help = parsed.flags.contains("help");
        if help
            || (!parsed.singles.contains_key("manifest")
                && args
                    .iter()
                    .all(|a| matches!(a.as_str(), "--help" | "-h" | "--json")))
        {
            let manifest = batch_apply_help_manifest();
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&manifest).unwrap())
                } else {
                    render_command_help(manifest.as_object().unwrap())
                },
                stderr: String::new(),
            });
        }
        if parsed.flags.contains("force") && !parsed.singles.contains_key("output") {
            return Err(AppError::input(
                "OUTPUT_REQUIRED",
                "--force requires --output.",
            ));
        }
        let manifest_path = require_text(parsed.singles.get("manifest"), "--manifest")?;
        let checkpoint_path = match parsed.singles.get("checkpoint") {
            None => None,
            Some(v) => Some(require_text(Some(v), "--checkpoint")?),
        };
        let cli_concurrency = match parsed.singles.get("concurrency") {
            None => None,
            Some(raw) => {
                let n = raw
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| (1..=8).contains(&v))
                    .ok_or_else(|| {
                        AppError::input(
                            "BATCH_CONCURRENCY_INVALID",
                            "--concurrency must be an integer between 1 and 8.",
                        )
                    })?;
                Some(n)
            }
        };
        if let Some(out_raw) = parsed.singles.get("output") {
            let out_path = require_text(Some(out_raw), "--output")?;
            assert_separate_command_files(cwd, &out_path, Some(&manifest_path))?;
            if let Some(ref cp) = checkpoint_path
                && resolve_path(cwd, &out_path) == resolve_path(cwd, cp)
            {
                return Err(AppError::input(
                    "OUTPUT_IS_INPUT",
                    "Output must not replace the checkpoint file.",
                ));
            }
        }

        let loaded = load_batch_manifest(cwd, &manifest_path)?;
        let concurrency = cli_concurrency.or(loaded.concurrency).unwrap_or(4);
        let dry_run = parsed.flags.contains("dry-run");
        let readback_flag = parsed.flags.contains("readback");
        let default_readback = readback_flag || loaded.verify_readback == Some(true);
        let operations =
            normalize_batch_operations(&loaded.operations, default_readback, &loaded.manifest_dir)?;
        let op_hashes: Vec<Value> = operations
            .iter()
            .map(|o| Value::String(o.operation_sha256.clone()))
            .collect();
        let manifest_sha256 = content_digest(&Value::Array(op_hashes));

        let resolved_checkpoint = checkpoint_path.as_deref().map(|cp| resolve_path(cwd, cp));
        let is_jsonl_checkpoint = resolved_checkpoint
            .as_ref()
            .is_some_and(|p| p.to_string_lossy().to_ascii_lowercase().ends_with(".jsonl"));

        let mut run_locked = || -> Result<Value, AppError> {
            let checkpoint_map = match resolved_checkpoint.as_ref() {
                Some(cp) => read_checkpoint_file(cp)?,
                None => BTreeMap::new(),
            };
            let manifest_op_ids: BTreeSet<&str> =
                operations.iter().map(|o| o.operation_id.as_str()).collect();
            let mut blocked_resources: BTreeMap<String, String> = BTreeMap::new();
            for entry in checkpoint_map.values() {
                if !manifest_op_ids.contains(entry.operation_id.as_str())
                    && matches!(entry.status.as_str(), "dispatched" | "unknown")
                {
                    blocked_resources.insert(
                        format!("{}:{}@{}", entry.dataset_type, entry.id, entry.version),
                        entry
                            .error_code
                            .clone()
                            .unwrap_or_else(|| "WRITE_OUTCOME_UNKNOWN".to_string()),
                    );
                }
            }

            let results_mutex: Mutex<Vec<Option<Value>>> = Mutex::new(vec![None; operations.len()]);
            let mut runnable = Vec::new();
            for op in &operations {
                if let Some(prior) = checkpoint_map.get(&op.operation_id) {
                    if prior.operation_sha256 != op.operation_sha256 {
                        return Err(AppError::input_cat(
                            "BATCH_CHECKPOINT_CONFLICT",
                            format!(
                                "Checkpoint entry for '{}' does not match the manifest operation.",
                                op.operation_id
                            ),
                            CommandErrorCategory::Conflict,
                        ));
                    }
                    if prior.status == "succeeded" {
                        results_mutex.lock().unwrap()[op.index] = Some(make_batch_item_result(
                            op,
                            "skipped_from_checkpoint",
                            prior.readback_verified,
                            None,
                            None,
                        ));
                        continue;
                    }
                    if matches!(prior.status.as_str(), "dispatched" | "unknown") {
                        let code = prior
                            .error_code
                            .clone()
                            .unwrap_or_else(|| "WRITE_OUTCOME_UNKNOWN".to_string());
                        blocked_resources.insert(op.resource_key.clone(), code.clone());
                        results_mutex.lock().unwrap()[op.index] = Some(make_batch_item_result(
                            op,
                            "blocked_checkpoint_unknown",
                            None,
                            Some(&code),
                            Some("conflict"),
                        ));
                        continue;
                    }
                }
                if let Some(blocked_code) = blocked_resources.get(&op.resource_key) {
                    results_mutex.lock().unwrap()[op.index] = Some(make_batch_item_result(
                        op,
                        "blocked_checkpoint_unknown",
                        None,
                        Some(blocked_code),
                        Some("conflict"),
                    ));
                    continue;
                }
                if dry_run {
                    results_mutex.lock().unwrap()[op.index] = Some(make_batch_item_result(
                        op,
                        "would_execute",
                        None,
                        None,
                        None,
                    ));
                } else {
                    runnable.push(op.clone());
                }
            }

            let cp_state = Mutex::new((checkpoint_map, false));
            let record_checkpoint = |entry: BatchCheckpointEntry| -> Result<(), AppError> {
                let Some(cp) = resolved_checkpoint.as_ref() else {
                    return Ok(());
                };
                let mut guard = cp_state.lock().unwrap();
                guard.0.insert(entry.operation_id.clone(), entry.clone());
                guard.1 = true;
                let target = if is_jsonl_checkpoint {
                    cp.clone()
                } else {
                    wal_path_for_json_checkpoint(cp)
                };
                append_jsonl_checkpoint_entry(&target, &entry)
            };

            if !dry_run && !runnable.is_empty() {
                assert_online(offline)?;
                let runtime = require_supabase_rest_runtime(env, cwd)?;
                let session: ResolvedUserSession = resolve_user_session(
                    &runtime,
                    http_transport,
                    10_000,
                    false,
                    SystemTime::now(),
                )?;
                let access_token = session.access_token;

                execute_batch_pool(runnable, concurrency, &|op| {
                    let make_cp =
                        |st: &str, rb: Option<bool>, ec: Option<&str>| BatchCheckpointEntry {
                            operation_id: op.operation_id.clone(),
                            operation_sha256: op.operation_sha256.clone(),
                            dataset_type: op.dataset_type.clone(),
                            operation: op.operation.clone(),
                            id: op.id.clone(),
                            version: op.version.clone(),
                            status: st.to_string(),
                            readback_verified: rb,
                            error_code: ec.map(ToString::to_string),
                            updated_at: format_utc_iso8601(SystemTime::now()),
                        };
                    let outcome: (&'static str, Option<bool>, Option<String>, Option<String>) =
                        (|| -> Result<_, AppError> {
                            let mut dispatched = false;
                            let mut previous_graph: Option<Map<String, Value>> = None;
                            let mut tok_local = access_token.clone();
                            if op.dataset_type == "model" && op.operation == "save" {
                                match dataset_read_page(
                                    "model",
                                    &DatasetQueryParams {
                                        id: Some(&op.id),
                                        version: Some(&op.version),
                                        owner: None,
                                        state: None,
                                        include_content: true,
                                        omit_exact_count: false,
                                        limit: 1,
                                        offset: 0,
                                    },
                                    &runtime,
                                    http_transport,
                                    &mut tok_local,
                                    true,
                                    false,
                                ) {
                                    Ok(page) => {
                                        let cur = page.records.into_iter().next();
                                        let ok = cur.as_ref().is_some_and(|c| {
                                            c.state_code == Some(0)
                                                && c.content
                                                    .as_ref()
                                                    .zip(op.expected_json_ordered.as_ref())
                                                    .is_some_and(|(a, b)| json_deep_equal(a, b))
                                        });
                                        if !ok {
                                            return Ok((
                                                "failed",
                                                None,
                                                Some("SAVE_CONFLICT".to_string()),
                                                Some("conflict".to_string()),
                                            ));
                                        }
                                        previous_graph = cur
                                            .and_then(|c| c.model_graph)
                                            .and_then(|g| g.as_object().cloned());
                                    }
                                    Err(err) => {
                                        let code = if re_safe_error_code().is_match(&err.code) {
                                            err.code
                                        } else {
                                            "BATCH_OPERATION_FAILED".to_string()
                                        };
                                        return Ok((
                                            "failed",
                                            None,
                                            Some(code),
                                            Some("service".to_string()),
                                        ));
                                    }
                                }
                            }

                            let wctx = WriteRuntimeContext {
                                cwd,
                                env,
                                offline,
                                runtime: &runtime,
                                http_transport,
                                tidas_runner,
                            };
                            let mut cp_write_err: Option<AppError> = None;
                            let dispatch_res = dispatch_dataset_write_http(
                                &wctx,
                                &access_token,
                                &op.dataset_type,
                                &op.operation,
                                &op.id,
                                &op.version,
                                op.content.as_ref(),
                                op.expected_json_ordered.as_ref(),
                                previous_graph.as_ref(),
                                op.extra_data.as_ref(),
                                &mut || {
                                    dispatched = true;
                                    if let Err(err) =
                                        record_checkpoint(make_cp("dispatched", None, None))
                                    {
                                        cp_write_err = Some(err.clone());
                                        return Err(err);
                                    }
                                    Ok(())
                                },
                            );
                            if let Some(err) = cp_write_err {
                                return Err(err);
                            }
                            if let Err(derr) = dispatch_res {
                                let (is_rejected, code, cat) = match derr {
                                    DispatchError::Rejected(r) => {
                                        (true, r.code, r.category.as_str().to_string())
                                    }
                                    DispatchError::Http(hf) if hf.status == 401 => (
                                        true,
                                        "AUTH_REQUIRED".to_string(),
                                        "authentication".to_string(),
                                    ),
                                    DispatchError::Http(_) => (
                                        false,
                                        "REMOTE_REQUEST_FAILED".to_string(),
                                        "service".to_string(),
                                    ),
                                    DispatchError::App(e) => {
                                        let c = if re_safe_error_code().is_match(&e.code) {
                                            e.code.clone()
                                        } else {
                                            "BATCH_OPERATION_FAILED".to_string()
                                        };
                                        let cat = if e.is_input {
                                            command_failure(&e).category.as_str().to_string()
                                        } else {
                                            "service".to_string()
                                        };
                                        (false, c, cat)
                                    }
                                };
                                let item_status = if !dispatched {
                                    "failed"
                                } else if is_rejected {
                                    "rejected"
                                } else {
                                    "unknown"
                                };
                                return Ok((item_status, None, Some(code), Some(cat)));
                            }

                            let mut readback_verified = None;
                            if op.verify_readback {
                                let matched = dataset_read_page(
                                    &op.dataset_type,
                                    &DatasetQueryParams {
                                        id: Some(&op.id),
                                        version: Some(&op.version),
                                        owner: None,
                                        state: None,
                                        include_content: true,
                                        omit_exact_count: false,
                                        limit: 1,
                                        offset: 0,
                                    },
                                    &runtime,
                                    http_transport,
                                    &mut tok_local,
                                    true,
                                    false,
                                )
                                .ok()
                                .is_some_and(|page| {
                                    let cur = page.records.into_iter().next();
                                    if op.operation == "delete" {
                                        cur.is_none()
                                    } else {
                                        cur.as_ref()
                                            .and_then(|c| c.content.as_ref())
                                            .zip(op.content.as_ref())
                                            .is_some_and(|(a, b)| json_deep_equal(a, b))
                                    }
                                });
                                if !matched {
                                    return Ok((
                                        "unknown",
                                        Some(false),
                                        Some("WRITE_READBACK_MISMATCH".to_string()),
                                        Some("conflict".to_string()),
                                    ));
                                }
                                readback_verified = Some(true);
                            }
                            Ok(("succeeded", readback_verified, None, None))
                        })()?;

                    record_checkpoint(make_cp(outcome.0, outcome.1, outcome.2.as_deref()))?;
                    results_mutex.lock().unwrap()[op.index] = Some(make_batch_item_result(
                        op,
                        outcome.0,
                        outcome.1,
                        outcome.2.as_deref(),
                        outcome.3.as_deref(),
                    ));
                    Ok(())
                })?;

                let guard = cp_state.lock().unwrap();
                if let Some(cp) = resolved_checkpoint.as_ref()
                    && !is_jsonl_checkpoint
                    && guard.1
                {
                    flush_json_checkpoint(cp, &guard.0)?;
                }
            }

            let ordered: Vec<Value> = results_mutex
                .into_inner()
                .unwrap()
                .into_iter()
                .map(Option::unwrap)
                .collect();
            let count_st = |st: &str| {
                ordered
                    .iter()
                    .filter(|r| r["status"].as_str() == Some(st))
                    .count()
            };
            let succeeded = count_st("succeeded");
            let skipped = count_st("skipped_from_checkpoint");
            let rejected = count_st("rejected");
            let failed = count_st("failed");
            let unknown = count_st("unknown") + count_st("blocked_checkpoint_unknown");
            let would_execute = count_st("would_execute");
            let readback_verified = ordered
                .iter()
                .filter(|r| r["readbackVerified"] == Value::Bool(true))
                .count();
            let errors = rejected + failed + unknown;
            let successes = succeeded + skipped + would_execute;
            let status = if errors == 0 {
                "completed"
            } else if successes > 0 {
                "partial"
            } else if unknown > 0 && rejected == 0 && failed == 0 {
                "unknown"
            } else {
                "failed"
            };
            Ok(json!({
                "schemaVersion": DATASET_BATCH_APPLY_SCHEMA,
                "transportMode": "single-process-keep-alive",
                "dryRun": dry_run,
                "concurrency": concurrency,
                "manifestSha256": manifest_sha256,
                "checkpointPath": checkpoint_path,
                "status": status,
                "counts": {
                    "total": ordered.len(),
                    "succeeded": succeeded,
                    "skippedFromCheckpoint": skipped,
                    "rejected": rejected,
                    "failed": failed,
                    "unknown": unknown,
                    "wouldExecute": would_execute,
                    "readbackVerified": readback_verified,
                },
                "results": ordered,
            }))
        };

        let report = if let Some(ref cp) = resolved_checkpoint {
            with_state_file_lock(cp, "dataset-batch-apply-checkpoint", 5_000, &mut run_locked)
                .map_err(|err| {
                    map_lock_timeout(
                        err,
                        "STATE_LOCK_TIMEOUT",
                        "The batch-apply checkpoint lock could not be acquired within the timeout.",
                    )
                })?
        } else {
            run_locked()?
        };

        let report_status = report["status"].as_str().unwrap();
        let counts = &report["counts"];
        value.status = report_status.to_string();
        value.outcome = if dry_run {
            "batch_preview_completed".to_string()
        } else {
            format!("batch_apply_{report_status}")
        };
        value.summary = if dry_run {
            format!(
                "Batch dry-run checked {} operation(s): {} would execute, {} skipped from checkpoint, {} blocked.",
                counts["total"].as_u64().unwrap(),
                counts["wouldExecute"].as_u64().unwrap(),
                counts["skippedFromCheckpoint"].as_u64().unwrap(),
                counts["unknown"].as_u64().unwrap(),
            )
        } else {
            format!(
                "Batch apply {report_status}: {} succeeded, {} skipped, {} rejected, {} failed, {} unknown.",
                counts["succeeded"].as_u64().unwrap(),
                counts["skippedFromCheckpoint"].as_u64().unwrap(),
                counts["rejected"].as_u64().unwrap(),
                counts["failed"].as_u64().unwrap(),
                counts["unknown"].as_u64().unwrap(),
            )
        };
        value.data = json!({ "batch": report });
        let mut eff = Map::new();
        eff.insert("manifestPath".to_string(), json!(manifest_path));
        eff.insert("concurrency".to_string(), json!(concurrency));
        eff.insert("dryRun".to_string(), json!(dry_run));
        eff.insert("readback".to_string(), json!(readback_flag));
        if let Some(ref cp) = checkpoint_path {
            eff.insert("checkpointPath".to_string(), json!(cp));
        }
        value.context = json!({
            "effectiveInput": Value::Object(eff),
            "observation": {
                "source": if dry_run { "local" } else { "remote" },
                "time": format_utc_iso8601(SystemTime::now()),
            },
        });
        value.completeness = json!({
            "scope": "dataset_batch_apply",
            "transportMode": "single-process-keep-alive",
            "dryRun": dry_run,
            "truncated": false,
        });

        if let Some(out_file) = parsed.singles.get("output") {
            match write_command_output_checked(
                cwd,
                out_file,
                &value.data["batch"],
                parsed.flags.contains("force"),
                Some(&manifest_path),
            ) {
                Ok(art) => value.artifacts.push(art),
                Err(_) => {
                    if value.status == "completed" {
                        value.status = "partial".to_string();
                    }
                    value.warnings.push(WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message: "Batch apply result preserved; output file could not be written. Do not replay committed mutations.".to_string(),
                    });
                }
            }
        }
        let template = if value.status == "unknown" {
            "outcome-unknown"
        } else if value.status == "partial" {
            "partial-result"
        } else if value.status == "failed" {
            "command-failed"
        } else if dry_run {
            "preview-result"
        } else {
            "operation-completed"
        };
        attach_reply_template(&mut value, template, package_root);
        let exit_code = if value.status == "completed" { 0 } else { 1 };
        Ok(render_result(&value, json_flag, exit_code))
    })();

    match run {
        Ok(res) => res,
        Err(err) => {
            let failure = command_failure(&err);
            value.status = "failed".to_string();
            value.outcome = if failure.category == CommandErrorCategory::Input {
                "invalid_input".to_string()
            } else {
                failure.category.as_str().to_string()
            };
            value.summary = failure.message.clone();
            value.error = Some(CommandErrorBody {
                category: failure.category,
                code: failure.code,
                message: failure.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            value.next_actions.push(NextAction {
                description: "Inspect the dataset batch-apply contract.".to_string(),
                command: "tiangong-lca dataset batch-apply --help --json".to_string(),
            });
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

// =========================================================================
// 8. `admin embedding-run`
// =========================================================================

fn render_admin_help() -> &'static str {
    "Usage:\n  tiangong-lca admin embedding-run --input <file> [options]\n\nOptions:\n  --input <file>   JSON request file\n  --json           Print compact JSON\n  --dry-run        Print the planned HTTP request without sending it\n  --base-url <url> Override TIANGONG_LCA_API_BASE_URL\n  --timeout-ms <n> Request timeout in milliseconds\n  -h, --help\n\nOfficial Production: run \"tiangong-lca auth login\" with no env setup.\nCustom environment (complete matching tuple required):\n  TIANGONG_LCA_API_BASE_URL\n  TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY\n  TIANGONG_LCA_OAUTH_CLIENT_ID and a prior \"tiangong-lca auth login\"\n\nRuntime note:\n  The CLI resolves the OAuth session and sends only its access token to Edge Functions."
}

pub fn run_admin_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    http_transport: &dyn HttpTransport,
) -> CliResult {
    let json_flag = args.iter().any(|a| a == "--json");
    let subcommand = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let rest = if subcommand.is_some() {
        &args[1..]
    } else {
        args
    };
    let run = (|| -> Result<CliResult, AppError> {
        if subcommand.is_none() && args.iter().any(|a| a == "--help" || a == "-h") {
            return Ok(CliResult {
                exit_code: 0,
                stdout: format!("{}\n", render_admin_help()),
                stderr: String::new(),
            });
        }
        if subcommand != Some("embedding-run") {
            return Err(AppError::cli("UNKNOWN_COMMAND", "Unknown admin action.", 2));
        }
        let normalized_rest: Vec<String> = rest
            .iter()
            .map(|a| {
                if a == "-h" {
                    "--help".to_string()
                } else {
                    a.clone()
                }
            })
            .collect();
        let parsed = parse_strict_options(
            &normalized_rest,
            &[
                "help",
                "json",
                "dry-run",
                "input",
                "base-url",
                "region",
                "timeout-ms",
            ],
            &["help", "json", "dry-run"],
            &[],
            "Invalid admin embedding-run option.",
        )
        .map_err(|e| AppError::cli("INVALID_ARGS", e.message, 2))?;
        if parsed.flags.contains("help") {
            return Ok(CliResult {
                exit_code: 0,
                stdout:
                    "tiangong-lca admin embedding-run --input ./jobs.json [--dry-run] [--json]\n"
                        .to_string(),
                stderr: String::new(),
            });
        }
        let timeout_ms = match parsed.singles.get("timeout-ms") {
            None => 60_000u64,
            Some(raw) => raw
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| {
                    AppError::cli(
                        "INVALID_TIMEOUT",
                        "Expected --timeout-ms to be a positive integer.",
                        2,
                    )
                })?,
        };
        let mut eff_env = env.clone();
        if let Some(base_url) = parsed.singles.get("base-url") {
            eff_env.insert("TIANGONG_LCA_API_BASE_URL".to_string(), base_url.clone());
        }
        if let Some(region) = parsed.singles.get("region") {
            eff_env.insert("TIANGONG_LCA_REGION".to_string(), region.clone());
        }
        let runtime = require_supabase_rest_runtime(&eff_env, cwd)?;
        let input_path = parsed
            .singles
            .get("input")
            .map(String::as_str)
            .unwrap_or("");
        if input_path.trim().is_empty() {
            return Err(AppError::cli(
                "INPUT_REQUIRED",
                "Missing required --input value.",
                2,
            ));
        }
        let resolved_in = resolve_path(cwd, input_path);
        let raw_in = fs::read_to_string(&resolved_in).map_err(|_| {
            AppError::cli(
                "INPUT_NOT_FOUND",
                format!("Input file not found: {input_path}"),
                2,
            )
        })?;
        let body: Value = serde_json::from_str(&raw_in).map_err(|e| {
            AppError::cli_with_details(
                "INPUT_INVALID_JSON",
                format!("Input file is not valid JSON: {input_path}"),
                2,
                json!(e.to_string()),
            )
        })?;
        let url = format!("{}/functions/v1/embedding_ft", runtime.project_base_url);
        if parsed.flags.contains("dry-run") {
            let preview = json!({
                "dryRun": true,
                "request": {
                    "method": "POST",
                    "url": url,
                    "headers": {
                        "Authorization": "Bearer ****",
                        "Content-Type": "application/json",
                    },
                    "inputPath": input_path,
                    "body": body,
                    "timeoutMs": timeout_ms,
                },
            });
            return Ok(CliResult {
                exit_code: 0,
                stdout: stringify_json(&preview, parsed.flags.contains("json")),
                stderr: String::new(),
            });
        }
        assert_online(offline)?;
        let session = resolve_user_session(
            &runtime,
            http_transport,
            timeout_ms,
            false,
            SystemTime::now(),
        )?;
        let headers = vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", session.access_token),
            ),
            ("Content-Type".to_string(), "application/json".to_string()),
        ];
        let resp = http_request_text(
            http_transport,
            "POST",
            &url,
            &headers,
            Some(&serde_json::to_string(&body).unwrap()),
            HttpRequestOptions {
                timeout_ms,
                max_bytes: None,
                allow_redirects: false,
            },
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(AppError::cli_with_details(
                "REMOTE_REQUEST_FAILED",
                format!("HTTP {} returned from {url}", resp.status),
                1,
                json!(resp.body),
            ));
        }
        let ct = resp
            .headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        let parsed_resp: Value = if ct.contains("application/json") {
            serde_json::from_str(resp.body.trim()).map_err(|e| {
                AppError::cli_with_details(
                    "REMOTE_INVALID_JSON",
                    format!("Remote response was not valid JSON for {url}"),
                    1,
                    json!(e.to_string()),
                )
            })?
        } else {
            Value::String(resp.body)
        };
        Ok(CliResult {
            exit_code: 0,
            stdout: stringify_json(&parsed_resp, parsed.flags.contains("json")),
            stderr: String::new(),
        })
    })();

    match run {
        Ok(res) => res,
        Err(err) => {
            let mut err_obj = Map::new();
            err_obj.insert("code".to_string(), json!(err.code));
            err_obj.insert("message".to_string(), json!(err.message));
            if let Some(det) = err.details {
                err_obj.insert("details".to_string(), *det);
            }
            let payload = Value::Object({
                let mut m = Map::new();
                m.insert("error".to_string(), Value::Object(err_obj));
                m
            });
            let serialized = format!("{}\n", serde_json::to_string(&payload).unwrap());
            CliResult {
                exit_code: err.exit_code.unwrap_or(1),
                stdout: if json_flag {
                    serialized.clone()
                } else {
                    String::new()
                },
                stderr: serialized,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::RawHttpResponse;
    use crate::tidas_exec::{
        DOCUMENT_ANALYSIS_PROTOCOL, INVOCATION_CONTEXT_SCHEMA, OPERATION_REPORT_SCHEMA,
        TidasProcessOutput,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-dw-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    const ACTOR_ID: &str = "11111111-1111-4111-8111-111111111111";
    const ENV_ORIGIN: &str = "http://127.0.0.1:54321";

    fn base_env(home: &Path, tidas_bin: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            (
                "USERPROFILE".to_string(),
                home.to_string_lossy().into_owned(),
            ),
            (
                "TIDAS_BIN".to_string(),
                tidas_bin.to_string_lossy().into_owned(),
            ),
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                format!("{ENV_ORIGIN}/functions/v1"),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test_secret_12345".to_string(),
            ),
            (
                "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
                "tok_secret_abcdef".to_string(),
            ),
        ])
    }

    fn json_resp(status: u16, body: Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: body.to_string().into_bytes(),
        })
    }

    fn raw_resp(status: u16, content_type: &str, body: &[u8]) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), content_type.to_string())]),
            body: body.to_vec(),
        })
    }

    type HandlerFn = Box<
        dyn Fn(&str, &str, &[(String, String)], Option<&[u8]>) -> Result<RawHttpResponse, AppError>
            + Send
            + Sync,
    >;

    struct FnHttp(HandlerFn);

    impl HttpTransport for FnHttp {
        fn request_raw(
            &self,
            method: &str,
            url: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            (self.0)(method, url, headers, body)
        }
    }

    struct SyncMockTidas {
        mode: Mutex<String>,
    }

    impl SyncMockTidas {
        fn new(mode: &str) -> Self {
            Self {
                mode: Mutex::new(mode.to_string()),
            }
        }
    }

    impl TidasRunner for SyncMockTidas {
        fn run(
            &self,
            _bin: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            Err(AppError::cli("UNUSED", "unused", 1))
        }
        fn run_with_stdin(
            &self,
            _bin: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            stdin: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            let mode = self.mode.lock().unwrap().clone();
            let req: Value = serde_json::from_slice(stdin).unwrap();
            let op = req["operation"].as_str().unwrap_or("");
            let analysis = match op {
                "validate_schema" => json!({
                    "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                    "operation": "validate_schema",
                    "results": req["items"].as_array().unwrap().iter().map(|_| json!({"ok": true, "issues": []})).collect::<Vec<_>>()
                }),
                "process_flow_references" => {
                    if mode == "pfn_fail" {
                        json!({
                            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                            "operation": "process_flow_references",
                            "result": {
                                "complete": false,
                                "coverage": [],
                                "validationIssues": [{
                                    "code": "flow_reference_name_mismatch",
                                    "severity": "error",
                                    "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                                    "message": "Mismatch"
                                }]
                            }
                        })
                    } else {
                        json!({
                            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                            "operation": "process_flow_references",
                            "result": { "complete": true, "coverage": [], "validationIssues": [] }
                        })
                    }
                }
                "process_semantics" => {
                    if mode == "alloc_fail" {
                        json!({
                            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                            "operation": "process_semantics",
                            "result": {
                                "complete": true,
                                "valid": false,
                                "validationIssues": [{
                                    "code": "allocation_error",
                                    "severity": "error",
                                    "path": "processDataSet.exchanges",
                                    "message": "bad"
                                }]
                            }
                        })
                    } else {
                        json!({
                            "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                            "operation": "process_semantics",
                            "result": { "complete": true, "valid": true, "validationIssues": [] }
                        })
                    }
                }
                _ => {
                    let ok = mode != "schema_fail";
                    json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "validate_document_bundle",
                        "results": [{
                            "schema": {
                                "ok": ok,
                                "issues": if ok { json!([]) } else { json!([{"path": ["root"], "code": "custom", "message": "bad"}]) }
                            }
                        }]
                    })
                }
            };
            Ok(TidasProcessOutput {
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
            })
        }
    }

    fn contact_doc(id: &str, ver: &str, name: &str) -> Value {
        json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "common:shortName": [{ "@xml:lang": "en", "#text": name }],
                        "common:name": [{ "@xml:lang": "en", "#text": name }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    fn flow_doc(id: &str, ver: &str, name: &str, bad_fp: bool) -> Value {
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": {
                            "baseName": [{ "@xml:lang": "en", "#text": name }],
                            "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "n/a" }],
                            "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "GLO" }]
                        }
                    },
                    "quantitativeReference": {
                        "referenceToReferenceFlowProperty": if bad_fp { "99" } else { "0" }
                    }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                },
                "flowProperties": {
                    "flowProperty": if bad_fp {
                        json!([])
                    } else {
                        json!([{
                            "@dataSetInternalID": "0",
                            "referenceToFlowPropertyDataSet": {
                                "@type": "flow property data set",
                                "@refObjectId": "93a60a56-a3c8-11da-a746-0800200b9a66",
                                "@version": "01.00.000"
                            },
                            "meanValue": "1.0"
                        }])
                    }
                }
            }
        })
    }

    fn model_doc(id: &str, ver: &str) -> Value {
        json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": {
                            "baseName": [{ "@xml:lang": "en", "#text": "Model" }],
                            "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "n/a" }],
                            "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "GLO" }]
                        },
                        "referenceToResultingProcess": {
                            "@type": "process data set",
                            "@refObjectId": "33333333-3333-4333-8333-333333333333",
                            "@version": ver
                        }
                    },
                    "quantitativeReference": { "referenceToReferenceProcess": "1" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                {
                                    "@dataSetInternalID": "1",
                                    "referenceToProcess": {
                                        "@type": "process data set",
                                        "@refObjectId": "33333333-3333-4333-8333-333333333333",
                                        "@version": ver,
                                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Primary" }] }
                                    },
                                    "connections": {
                                        "outputExchange": {
                                            "@flowUUID": "44444444-4444-4444-8444-444444444444",
                                            "downstreamProcess": [
                                                { "@id": "2", "@flowUUID": "44444444-4444-4444-8444-444444444444" },
                                                { "@id": "" }
                                            ]
                                        }
                                    }
                                },
                                {
                                    "@dataSetInternalID": "2",
                                    "referenceToProcess": {
                                        "@type": "process data set",
                                        "@refObjectId": "55555555-5555-4555-8555-555555555555",
                                        "@version": ver,
                                        "common:shortDescription": [{ "@xml:lang": "en", "#text": "Secondary" }]
                                    },
                                    "connections": {
                                        "outputExchange": [
                                            { "@flowUUID": "", "downstreamProcess": { "@id": "3" } },
                                            { "@flowUUID": "f2", "downstreamProcess": { "@id": "3" } }
                                        ]
                                    }
                                },
                                {
                                    "@dataSetInternalID": "3",
                                    "referenceToProcess": {
                                        "@type": "process data set",
                                        "@refObjectId": "66666666-6666-4666-8666-666666666666",
                                        "@version": ver
                                    }
                                },
                                { "@dataSetInternalID": "" }
                            ]
                        }
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    #[test]
    fn service_rejection_journal_and_model_bundle_helpers_cover_all_branches() {
        let dir = temp_dir("helpers");
        assert!(re_create_uuid().is_match("11111111-1111-4111-8111-111111111111"));

        // home_state_operations_dir
        assert!(
            home_state_operations_dir(
                &BTreeMap::from([("HOME".to_string(), "/tmp/h".to_string())]),
                "dataset-operations"
            )
            .ends_with("dataset-operations")
        );
        assert!(
            home_state_operations_dir(
                &BTreeMap::from([("USERPROFILE".to_string(), "/tmp/u".to_string())]),
                "review-operations"
            )
            .ends_with("review-operations")
        );
        assert!(home_state_operations_dir(&BTreeMap::new(), "x").ends_with("x"));

        // service_rejection & apply_service_rejection
        for code in [
            "AUTH_REQUIRED",
            "FORBIDDEN",
            "NOT_FOUND",
            "VERSION_CONFLICT",
            "STATE_CONFLICT",
            "MODEL_NOT_FOUND",
            "PROCESS_NOT_FOUND",
            "INVALID_PAYLOAD",
            "INVALID_REQUEST",
            "VALIDATION_ERROR",
            "UNSUPPORTED_OPERATION",
            "DATASET_NOT_FOUND",
            "DATASET_READ_ONLY",
            "MODEL_DELETE_UNSUPPORTED",
            "REVIEW_NOT_FOUND",
            "REVIEW_FORBIDDEN",
            "REVIEW_STATE_CONFLICT",
            "REVIEW_ALREADY_SUBMITTED",
            "COMMENT_NOT_FOUND",
            "INVALID_REVIEW_STATE",
            "UNKNOWN_CODE",
        ] {
            let _ = known_rejected_code(code);
        }
        assert!(service_rejection(&json!({"ok": true}), 200, None).is_none());
        assert!(
            service_rejection(&json!({"ok": false, "code": "VERSION_CONFLICT"}), 200, None)
                .is_some()
        );
        assert!(
            service_rejection(
                &json!({"ok": false, "code": "FORBIDDEN", "status": 403}),
                403,
                None
            )
            .is_some()
        );
        assert!(
            service_rejection(
                &json!({"ok": false, "code": "DATASET_NOT_FOUND", "data": {}}),
                404,
                None
            )
            .is_none()
        );
        assert!(
            service_rejection(
                &json!({"ok": false, "code": "FORBIDDEN", "status": 500}),
                403,
                None
            )
            .is_none()
        );
        assert!(
            service_rejection(
                &json!({"ok": false, "code": "CUSTOM_RULE", "status": 409}),
                409,
                Some(&[("CUSTOM_RULE", 409, CommandErrorCategory::Conflict)])
            )
            .is_some()
        );
        assert!(
            service_rejection(
                &json!({"ok": false, "code": "CUSTOM_RULE", "status": 400}),
                409,
                Some(&[("CUSTOM_RULE", 409, CommandErrorCategory::Conflict)])
            )
            .is_none()
        );
        assert!(service_rejection(&json!({"ok": false, "code": "UNKNOWN_X"}), 400, None).is_none());
        assert!(service_rejection(&json!({}), 500, None).is_none());
        assert!(service_rejection(&Value::Null, 400, None).is_none());

        for cat in [
            CommandErrorCategory::Authentication,
            CommandErrorCategory::NotFoundOrNotVisible,
            CommandErrorCategory::Conflict,
        ] {
            let mut r = CommandResult::new("op");
            apply_service_rejection(
                &mut r,
                &ServiceRejection {
                    category: cat,
                    code: "C".to_string(),
                },
            );
            assert_eq!(r.status, "failed");
        }

        // MutationJournal edge cases
        let jdir = dir.join("journal");
        let jtgt = json!({ "target": "flow:id:01.00.000" });
        let rec = with_mutation_journal(&jdir, "req-1", &jtgt, "test", 2000, &mut |store| {
            assert!(store.read().unwrap().is_none());
            assert!(store.find_target_record(&["unknown"]).is_none());
            let m = json!({
                "requestId": "req-1",
                "target": "flow:id:01.00.000",
                "state": "unknown"
            });
            store.write(&m, false).unwrap();
            assert!(store.read().unwrap().is_some());
            assert!(store.find_target_record(&["unknown"]).is_none()); // skips self
            Ok(store.path.clone())
        })
        .unwrap();
        // Write a non-matching target file, a corrupt JSON file, a bad-name file, and a matching file in jdir
        fs::write(jdir.join("not-a-hash.json"), "{}").unwrap();
        fs::write(jdir.join(format!("{}.json", "a".repeat(64))), "not json").unwrap();
        fs::write(jdir.join(format!("{}.json", "b".repeat(64))), "[]").unwrap();
        fs::write(
            jdir.join(format!("{}.json", "c".repeat(64))),
            r#"{"requestId":"r2","target":"other","state":"unknown"}"#,
        )
        .unwrap();
        with_mutation_journal(&jdir, "req-2", &jtgt, "test", 2000, &mut |store| {
            assert!(store.find_target_record(&["unknown"]).is_some());
            assert!(store.find_target_record(&["completed"]).is_none());
            Ok(())
        })
        .unwrap();
        // Corrupt existing record file & non-object record
        fs::write(&rec, "{").unwrap();
        assert!(
            with_mutation_journal(&jdir, "req-1", &jtgt, "test", 2000, &mut |store| {
                store.read()
            })
            .is_err()
        );
        fs::write(&rec, "[]").unwrap();
        assert!(
            with_mutation_journal(&jdir, "req-1", &jtgt, "test", 2000, &mut |store| {
                store.read()
            })
            .is_err()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&rec, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!is_private_journal_file(
                &fs::symlink_metadata(&rec).unwrap()
            ));
            assert!(
                with_mutation_journal(&jdir, "req-1", &jtgt, "test", 2000, &mut |store| {
                    store.read()
                })
                .is_err()
            );
            fs::set_permissions(&rec, fs::Permissions::from_mode(0o600)).unwrap();
            // Symlink rejection
            let sym_dir = dir.join("sym-j");
            fs::create_dir_all(&sym_dir).unwrap();
            let sym_rec = sym_dir.join(format!(
                "{}.json",
                content_digest(&Value::String("req-sym".to_string()))
            ));
            std::os::unix::fs::symlink(&rec, &sym_rec).unwrap();
            assert!(
                with_mutation_journal(&sym_dir, "req-sym", &jtgt, "test", 2000, &mut |s| s.read())
                    .is_err()
            );
            assert!(
                with_mutation_journal(&sym_dir, "req-sym", &jtgt, "test", 2000, &mut |s| {
                    s.write(&json!({}), false)
                })
                .is_err()
            );
        }
        // Directory cannot be created (parent is a file)
        fn noop_journal_op(_: &MutationJournal) -> Result<(), AppError> {
            Ok(())
        }
        with_mutation_journal_erased(&jdir, "req-noop", &jtgt, "test", 2000, &mut noop_journal_op)
            .unwrap();
        let blocker = dir.join("file-blocker");
        fs::write(&blocker, "x").unwrap();
        assert!(
            with_mutation_journal_erased(
                &blocker.join("sub"),
                "r",
                &jtgt,
                "test",
                2000,
                &mut noop_journal_op,
            )
            .is_err()
        );

        // Lifecyclemodel bundle helpers
        let mdoc = model_doc("11111111-1111-4111-8111-111111111111", "01.00.000");
        let derived = derive_lifecyclemodel_json_tg(&mdoc);
        assert_eq!(derived["xflow"]["nodes"].as_array().unwrap().len(), 4);
        assert_eq!(derived["xflow"]["edges"].as_array().unwrap().len(), 3);
        // Empty payload
        assert_eq!(
            derive_lifecyclemodel_json_tg(&json!({}))["xflow"]["nodes"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        // Merge explicit xflow with/without nodes/edges/submodels
        let exp1 = json!({ "xflow": { "extra": 1 }, "custom": true })
            .as_object()
            .unwrap()
            .clone();
        let m1 = merge_lifecyclemodel_json_tg(Some(&exp1), derived.clone());
        assert_eq!(m1["custom"], json!(true));
        let exp2 = json!({ "xflow": { "nodes": [], "edges": [] }, "submodels": [] })
            .as_object()
            .unwrap()
            .clone();
        let m2 = merge_lifecyclemodel_json_tg(Some(&exp2), derived.clone());
        assert_eq!(m2["xflow"]["nodes"].as_array().unwrap().len(), 0);
        let exp3 = json!({ "submodels": [] }).as_object().unwrap().clone();
        let _ = merge_lifecyclemodel_json_tg(Some(&exp3), derived.clone());
        // Generated members validation: valid primary, valid allocated input, invalid input as primary, duplicate, bad type
        let ok_gm = json!({
            "submodels": [
                { "id": "99999999-9999-4999-8999-999999999999", "version": "01.00.000", "type": "primary" },
                { "id": "33333333-3333-4333-8333-333333333333", "version": "01.00.000", "type": "allocated" }
            ]
        });
        assert!(validate_generated_members(ok_gm.as_object(), &mdoc).is_ok());
        for bad_gm in [
            json!({ "submodels": [{ "id": "33333333-3333-4333-8333-333333333333", "version": "01.00.000", "type": "primary" }] }),
            json!({ "submodels": [{ "id": "99999999-9999-4999-8999-999999999999", "version": "01.00.000", "type": "bad" }] }),
            json!({ "submodels": [
                { "id": "99999999-9999-4999-8999-999999999999", "version": "01.00.000", "type": "secondary" },
                { "id": "99999999-9999-4999-8999-999999999999", "version": "01.00.000", "type": "secondary" }
            ] }),
        ] {
            assert!(validate_generated_members(bad_gm.as_object(), &mdoc).is_err());
        }
        let plan_u = build_lifecyclemodel_bundle_plan(
            "11111111-1111-4111-8111-111111111111",
            "01.00.000",
            &mdoc,
            "update",
            ok_gm.as_object(),
        )
        .unwrap();
        assert_eq!(plan_u["version"], json!("01.00.000"));

        // Redaction, optional fields, category_from_str, command_result_from_value
        let env_sec =
            BTreeMap::from([("API_SECRET_KEY".to_string(), "supersecret123".to_string())]);
        let red = redact_write_message(
            "Bearer abc123 pk_key supersecret123 access_token=xyz123 tok123",
            "tok123",
            "pk_key",
            &env_sec,
        );
        assert!(
            !red.contains("tok123") && !red.contains("pk_key") && !red.contains("supersecret123")
        );
        assert_eq!(
            read_optional_model_id(json!({"modelId": "m1"}).as_object(), false),
            Some(json!("m1"))
        );
        assert_eq!(
            read_optional_model_id(json!({"model_id": null}).as_object(), true),
            Some(Value::Null)
        );
        assert_eq!(
            read_optional_model_id(json!({"model_id": null}).as_object(), false),
            None
        );
        assert_eq!(
            read_optional_model_version(json!({"modelVersion": "01.00.000"}).as_object()),
            Some(json!("01.00.000"))
        );
        assert_eq!(
            read_optional_model_version(json!({"model_version": null}).as_object()),
            Some(Value::Null)
        );
        assert_eq!(
            read_optional_model_version(json!({"model_version": 5}).as_object()),
            None
        );
        assert_eq!(
            read_optional_rule_verification(json!({"ruleVerification": true}).as_object()),
            Some(json!(true))
        );
        assert_eq!(
            read_optional_rule_verification(json!({"rule_verification": "x"}).as_object()),
            None
        );
        for s in [
            "input",
            "authentication",
            "authorization",
            "not_found_or_not_visible",
            "conflict",
            "precondition",
            "capability_unsupported",
            "other",
        ] {
            let _ = category_from_str(s);
        }
        assert!(command_result_from_value(&json!(1)).is_err());
        let mut full_cr = CommandResult::new("op");
        full_cr.status = "failed".to_string();
        full_cr.outcome = "conflict".to_string();
        full_cr.summary = "s".to_string();
        full_cr.reply_template = Some("t.md".to_string());
        full_cr.artifacts.push(ArtifactRecord {
            purpose: "json".to_string(),
            path: "/tmp/a.json".to_string(),
            bytes: 2,
        });
        full_cr.warnings.push(WarningRecord {
            code: "W".to_string(),
            message: "m".to_string(),
        });
        full_cr.next_actions.push(NextAction {
            description: "d".to_string(),
            command: "c".to_string(),
        });
        full_cr.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Conflict,
            code: "E".to_string(),
            message: "msg".to_string(),
            http_status: Some(409),
            service_code: Some("SC".to_string()),
            timed_out: Some(false),
        });
        let rt_cr = command_result_from_value(&serde_json::to_value(&full_cr).unwrap()).unwrap();
        assert_eq!(rt_cr.operation, "op");
        assert_eq!(rt_cr.artifacts.len(), 1);
        assert_eq!(rt_cr.warnings.len(), 1);
        assert_eq!(rt_cr.next_actions.len(), 1);
        assert!(rt_cr.error.is_some());

        // apply_dataset_mutation_continuation disclosure branches
        let mut cv = CommandResult::new("dataset flow create");
        cv.status = "failed".to_string();
        cv.data = json!({
            "subject": { "type": "flow", "id": ACTOR_ID, "version": "01.00.000" },
            "identityAdmission": {
                "provenanceDisclosure": "preauthorized_agent_not_human",
                "reviewerId": "rev-1",
                "agentId": "ag-1",
                "authorizationRef": "auth-1",
                "hostContractPin": "pin-1",
                "searchCoverage": { "scope": "combined", "unsearchedNote": "top 10" }
            },
            "details": {
                "reusedTarget": { "id": ACTOR_ID, "version": "01.00.000", "contentDigest": "d" },
                "reviewer": { "reviewerId": "r", "agentId": "a", "authorizationRef": "au", "hostContractPin": "p" },
                "provenanceDisclosure": "preauthorized_agent_not_human",
                "searchCoverage": { "scope": "combined", "unsearchedNote": "note" }
            }
        });
        cv.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Conflict,
            code: "IDENTITY_VERDICT_REUSE_REQUIRED".to_string(),
            message: "m".to_string(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
        apply_dataset_mutation_continuation(&mut cv);
        assert!(cv.summary.contains("preauthorized_agent_not_human"));
        cv.data["identityAdmission"]["provenanceDisclosure"] = json!("human_reviewed");
        cv.data["details"]["provenanceDisclosure"] = json!("human_reviewed");
        cv.error.as_mut().unwrap().code = "IDENTITY_VERDICT_REQUIRED".to_string();
        apply_dataset_mutation_continuation(&mut cv);
        assert!(cv.summary.contains("Bounded search scope=combined"));
        cv.data["details"]
            .as_object_mut()
            .unwrap()
            .shift_remove("searchCoverage");
        apply_dataset_mutation_continuation(&mut cv);
        assert!(cv.summary.contains("completeCatalogueSearched=false"));
        cv.data["identityAdmission"]["provenanceDisclosure"] =
            json!("clear_in_checked_scope_no_verdict");
        cv.error = None;
        cv.status = "completed".to_string();
        cv.outcome = "dataset_deleted".to_string();
        apply_dataset_mutation_continuation(&mut cv);
        assert!(!cv.next_actions.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_dataset_write_action_covers_preflight_dispatch_journal_recovery_and_models() {
        let dir = temp_dir("write-act");
        let tidas_stub = dir.join("tidas-stub");
        fs::write(&tidas_stub, "").unwrap();
        let env = base_env(&dir, &tidas_stub);
        let tidas = SyncMockTidas::new("ok");
        let now_fn = || "2026-04-01T12:00:00.000Z".to_string();
        let cid = "22222222-2222-4222-8222-222222222222";
        let cdoc1 = contact_doc(cid, "01.00.000", "Contact 1");
        let cdoc2 = contact_doc(cid, "01.00.000", "Contact 2");

        // Shared mutable mock DB + behavior flags
        #[derive(Default)]
        struct State {
            rows: BTreeMap<String, Value>,
            write_mode: String,
            actor_override: Option<String>,
            auth_calls: usize,
        }
        let state = std::sync::Arc::new(Mutex::new(State::default()));
        let make_http = |st: std::sync::Arc<Mutex<State>>| {
            FnHttp(Box::new(move |_method, url, _headers, body| {
                let mut s = st.lock().unwrap();
                if url.contains("/auth/v1/user") {
                    s.auth_calls += 1;
                    let uid = s
                        .actor_override
                        .clone()
                        .unwrap_or_else(|| ACTOR_ID.to_string());
                    return json_resp(
                        200,
                        json!({"id": uid, "role": "authenticated", "email": "a@b.c"}),
                    );
                }
                if url.contains("/functions/v1/app_dataset_create")
                    || url.contains("/functions/v1/app_dataset_save_draft")
                {
                    let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                    match s.write_mode.as_str() {
                        "reject_403" => {
                            return json_resp(403, json!({"ok": false, "code": "FORBIDDEN"}));
                        }
                        "reject_200" => {
                            return json_resp(
                                200,
                                json!({"ok": false, "code": "VERSION_CONFLICT"}),
                            );
                        }
                        "bad_ack" => return json_resp(200, json!({"weird": true})),
                        "http_500" => {
                            return json_resp(500, json!({"msg": "tok_secret_abcdef boom"}));
                        }
                        "transport_err" => {
                            return Err(AppError::cli("NET_FAIL", "socket dropped", 1));
                        }
                        _ => {}
                    }
                    let id = b["id"].as_str().unwrap();
                    let tbl = b["table"].as_str().unwrap();
                    let ver = b["version"].as_str().unwrap_or("01.00.000");
                    let content = if s.write_mode == "mismatch" {
                        json!({"contactDataSet": {"tampered": true}})
                    } else {
                        b["jsonOrdered"].clone()
                    };
                    s.rows.insert(
                        format!("{tbl}:{id}:{ver}"),
                        json!({"id": id, "version": ver, "user_id": ACTOR_ID, "state_code": 0, "json": content}),
                    );
                    return json_resp(200, json!({"ok": true, "id": id, "version": ver}));
                }
                if url.contains("/functions/v1/app_dataset_delete") {
                    let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                    match s.write_mode.as_str() {
                        "reject_403" => {
                            return json_resp(403, json!({"ok": false, "code": "FORBIDDEN"}));
                        }
                        "reject_200" => {
                            return json_resp(
                                200,
                                json!({"ok": false, "code": "VERSION_CONFLICT"}),
                            );
                        }
                        "bad_ack" => return json_resp(200, json!({"ok": false})),
                        "http_500" => return json_resp(500, json!({})),
                        "transport_err" => return Err(AppError::cli("NET_FAIL", "drop", 1)),
                        _ => {}
                    }
                    let key = format!(
                        "{}:{}:{}",
                        b["table"].as_str().unwrap(),
                        b["id"].as_str().unwrap(),
                        b["version"].as_str().unwrap()
                    );
                    s.rows.remove(&key);
                    return json_resp(200, json!({"ok": true}));
                }
                if url.contains("/functions/v1/save_lifecycle_model_bundle") {
                    let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                    match s.write_mode.as_str() {
                        "reject_403" => {
                            return json_resp(
                                403,
                                json!({"ok": false, "code": "VERSION_CONFLICT"}),
                            );
                        }
                        "reject_200" => {
                            return json_resp(
                                200,
                                json!({"ok": false, "code": "VERSION_CONFLICT"}),
                            );
                        }
                        "bad_ack" => {
                            return json_resp(200, json!({"ok": true, "modelId": "wrong"}));
                        }
                        "http_500" => return json_resp(500, json!({})),
                        "transport_err" => return Err(AppError::cli("NET_FAIL", "drop", 1)),
                        _ => {}
                    }
                    let id = b["modelId"].as_str().unwrap();
                    let ver = b["version"].as_str().unwrap_or("01.00.000");
                    s.rows.insert(
                        format!("lifecyclemodels:{id}:{ver}"),
                        json!({
                            "id": id, "version": ver, "user_id": ACTOR_ID, "state_code": 0,
                            "json": b["parent"]["jsonOrdered"], "json_tg": b["parent"]["jsonTg"]
                        }),
                    );
                    return json_resp(200, json!({"ok": true, "modelId": id, "version": ver}));
                }
                let parsed = url::Url::parse(url).unwrap();
                let tbl = parsed.path().trim_start_matches("/rest/v1/");
                let id_eq = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "id")
                    .map(|(_, v)| v.trim_start_matches("eq.").to_string());
                let ver_eq = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "version")
                    .map(|(_, v)| v.trim_start_matches("eq.").to_string());
                let mut out = Vec::new();
                for (k, v) in &s.rows {
                    let parts: Vec<&str> = k.split(':').collect();
                    if parts[0] != tbl {
                        continue;
                    }
                    if id_eq.as_deref().is_some_and(|i| i != parts[1])
                        || ver_eq.as_deref().is_some_and(|ver| ver != parts[2])
                    {
                        continue;
                    }
                    out.push(v.clone());
                }
                json_resp(200, Value::Array(out))
            }))
        };
        let http = make_http(state.clone());

        let mk_req =
            |id: &str, ver: &str, req_id: &str, content: Option<Value>, expected: Option<Value>| {
                let mut m = Map::new();
                m.insert("id".to_string(), json!(id));
                m.insert("version".to_string(), json!(ver));
                m.insert("requestId".to_string(), json!(req_id));
                m.insert("expectedActor".to_string(), json!(ACTOR_ID));
                m.insert("expectedEnvironment".to_string(), json!(ENV_ORIGIN));
                if let Some(c) = content {
                    m.insert("content".to_string(), c);
                }
                if let Some(e) = expected {
                    m.insert("expectedContent".to_string(), e);
                }
                m
            };

        // 1. Input validation guards
        let mut bad_field = mk_req(cid, "01.00.000", "r0", Some(cdoc1.clone()), None);
        bad_field.insert("extra".to_string(), json!(1));
        assert_eq!(
            apply_dataset_write_action(
                "contact", "create", &bad_field, true, false, &dir, &env, false, &tidas, &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "REQUEST_FIELD_UNSUPPORTED"
        );
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "create",
                &Map::new(),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "VALUE_REQUIRED"
        );
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "create",
                &mk_req("bad", "01.00.000", "r0", Some(cdoc1.clone()), None),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "IDENTITY_INVALID"
        );
        assert_eq!(
            apply_dataset_write_action(
                "model",
                "delete",
                &mk_req(
                    cid,
                    "01.00.000",
                    "r0",
                    None,
                    Some(model_doc(cid, "01.00.000"))
                ),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "CAPABILITY_UNSUPPORTED"
        );
        assert_eq!(
            apply_dataset_write_action(
                "lciamethod",
                "create",
                &mk_req(
                    cid,
                    "01.00.000",
                    "r0",
                    Some(json!({"LCIAMethodDataSet":{}})),
                    None
                ),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "CAPABILITY_UNSUPPORTED"
        );
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "save",
                &mk_req(cid, "01.00.000", "r0", Some(cdoc1.clone()), None),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "OBJECT_REQUIRED"
        );
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "create",
                &mk_req(cid, "02.00.000", "r0", Some(cdoc1.clone()), None),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "IDENTITY_MISMATCH"
        );
        // Offline guard
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "create",
                &mk_req(cid, "01.00.000", "r0", Some(cdoc1.clone()), None),
                true,
                false,
                &dir,
                &env,
                true,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );
        // Actor / environment mismatch
        let mut wrong_env = mk_req(cid, "01.00.000", "r0", Some(cdoc1.clone()), None);
        wrong_env.insert(
            "expectedEnvironment".to_string(),
            json!("https://other.example"),
        );
        assert_eq!(
            apply_dataset_write_action(
                "contact", "create", &wrong_env, true, false, &dir, &env, false, &tidas, &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "IDENTITY_BINDING_MISMATCH"
        );

        // 2. Dry-run create, live create, idempotent replay, REQUEST_CONFLICT, CREATE_CONFLICT
        let r_dry = apply_dataset_write_action(
            "contact",
            "create",
            &mk_req(cid, "01.00.000", "req-c1", Some(cdoc1.clone()), None),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_dry.outcome, "preview_completed");
        let r_live = apply_dataset_write_action(
            "contact",
            "create",
            &mk_req(cid, "01.00.000", "req-c1", Some(cdoc1.clone()), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_live.outcome, "dataset_written");
        let r_replay = apply_dataset_write_action(
            "contact",
            "create",
            &mk_req(cid, "01.00.000", "req-c1", Some(cdoc1.clone()), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_replay.outcome, "original_result_returned");
        assert_eq!(
            apply_dataset_write_action(
                "contact",
                "create",
                &mk_req(cid, "01.00.000", "req-c1", Some(cdoc2.clone()), None),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap_err()
            .code,
            "REQUEST_CONFLICT"
        );
        let r_create_conf = apply_dataset_write_action(
            "contact",
            "create",
            &mk_req(cid, "01.00.000", "req-c2", Some(cdoc1.clone()), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(
            r_create_conf.error.as_ref().unwrap().code,
            "CREATE_CONFLICT"
        );

        // 3. Save (CAS conflict, dry-run, live) & Delete (CAS conflict, dry-run, live, reject, bad_ack, http500, transport)
        let r_save_conf = apply_dataset_write_action(
            "contact",
            "save",
            &mk_req(
                cid,
                "01.00.000",
                "req-s-bad",
                Some(cdoc2.clone()),
                Some(cdoc2.clone()),
            ),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_save_conf.error.as_ref().unwrap().code, "SAVE_CONFLICT");
        let r_save_ok = apply_dataset_write_action(
            "contact",
            "save",
            &mk_req(
                cid,
                "01.00.000",
                "req-s-ok",
                Some(cdoc2.clone()),
                Some(cdoc1.clone()),
            ),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_save_ok.outcome, "dataset_written");
        let r_del_conf = apply_dataset_write_action(
            "contact",
            "delete",
            &mk_req(cid, "01.00.000", "req-d-bad", None, Some(cdoc1.clone())),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_del_conf.error.as_ref().unwrap().code, "DELETE_CONFLICT");
        let r_del_dry = apply_dataset_write_action(
            "contact",
            "delete",
            &mk_req(cid, "01.00.000", "req-d-ok", None, Some(cdoc2.clone())),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_del_dry.outcome, "preview_completed");
        let r_del_ok = apply_dataset_write_action(
            "contact",
            "delete",
            &mk_req(cid, "01.00.000", "req-d-ok", None, Some(cdoc2.clone())),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_del_ok.outcome, "dataset_deleted");

        // 4. ServiceRejectedError, unknown outcomes (http_500, transport_err, bad_ack, mismatch, readback_err),
        //    retry unknown & new requestId on unresolved target.
        for (idx, mode) in [
            "reject_403",
            "reject_200",
            "bad_ack",
            "http_500",
            "transport_err",
            "mismatch",
        ]
        .iter()
        .enumerate()
        {
            let id_i = format!("22222222-2222-4222-8222-00000000000{idx}");
            let doc_i = contact_doc(&id_i, "01.00.000", &format!("C{idx}"));
            state.lock().unwrap().write_mode = (*mode).to_string();
            let req_id = format!("req-mode-{mode}");
            let r = apply_dataset_write_action(
                "contact",
                "create",
                &mk_req(&id_i, "01.00.000", &req_id, Some(doc_i.clone()), None),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn,
            )
            .unwrap();
            if mode.starts_with("reject") {
                assert_eq!(r.outcome, "service_rejected");
                // Replay returns saved refusal
                let rr = apply_dataset_write_action(
                    "contact",
                    "create",
                    &mk_req(&id_i, "01.00.000", &req_id, Some(doc_i.clone()), None),
                    false,
                    false,
                    &dir,
                    &env,
                    false,
                    &tidas,
                    &http,
                    &now_fn,
                )
                .unwrap();
                assert_eq!(rr.outcome, "service_rejected");
            } else {
                assert_eq!(r.status, "unknown");
                // Retry same requestId & new requestId on same target
                let rr = apply_dataset_write_action(
                    "contact",
                    "create",
                    &mk_req(&id_i, "01.00.000", &req_id, Some(doc_i.clone()), None),
                    false,
                    false,
                    &dir,
                    &env,
                    false,
                    &tidas,
                    &http,
                    &now_fn,
                )
                .unwrap();
                assert_eq!(rr.status, "unknown");
                let rnew = apply_dataset_write_action(
                    "contact",
                    "create",
                    &mk_req(
                        &id_i,
                        "01.00.000",
                        &format!("{req_id}-2"),
                        Some(doc_i.clone()),
                        None,
                    ),
                    false,
                    false,
                    &dir,
                    &env,
                    false,
                    &tidas,
                    &http,
                    &now_fn,
                )
                .unwrap();
                assert_eq!(rnew.status, "unknown");
            }
        }
        // Readback fetch error -> unknown
        state.lock().unwrap().write_mode = "ok".to_string();
        let rb_id = "22222222-2222-4222-8222-000000000099";
        let rb_doc = contact_doc(rb_id, "01.00.000", "RB");
        // Use a dedicated http transport that fails ONLY on the readback GET after POST
        let rb_posted = std::sync::Arc::new(Mutex::new(false));
        let rb_posted_c = rb_posted.clone();
        let rb_http = FnHttp(Box::new(move |_m, url, _h, _b| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/functions/v1/app_dataset_create") {
                *rb_posted_c.lock().unwrap() = true;
                return json_resp(200, json!({"ok": true}));
            }
            if *rb_posted_c.lock().unwrap() {
                return Err(AppError::cli("RB_ERR", "readback boom", 1));
            }
            json_resp(200, json!([]))
        }));
        let r_rb = apply_dataset_write_action(
            "contact",
            "create",
            &mk_req(rb_id, "01.00.000", "req-rb-err", Some(rb_doc), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &rb_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_rb.status, "unknown");

        // 5. Delete failure modes (reject_403, reject_200, bad_ack, http_500, transport_err)
        for (idx, mode) in [
            "reject_403",
            "reject_200",
            "bad_ack",
            "http_500",
            "transport_err",
        ]
        .iter()
        .enumerate()
        {
            let did = format!("22222222-2222-4222-8222-10000000000{idx}");
            let ddoc = contact_doc(&did, "01.00.000", "D");
            {
                let mut s = state.lock().unwrap();
                s.rows.insert(format!("contacts:{did}:01.00.000"), json!({"id": did, "version": "01.00.000", "user_id": ACTOR_ID, "state_code": 0, "json": ddoc}));
                s.write_mode = (*mode).to_string();
            }
            let r = apply_dataset_write_action(
                "contact",
                "delete",
                &mk_req(
                    &did,
                    "01.00.000",
                    &format!("req-del-{mode}"),
                    None,
                    Some(ddoc),
                ),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn,
            )
            .unwrap();
            assert!(r.status == "failed" || r.status == "unknown");
        }

        // 6. Model create & save + failure modes
        let mid = "33333333-3333-4333-8333-000000000001";
        let mk_clean_model = |id: &str| {
            json!({
                "lifeCycleModelDataSet": {
                    "lifeCycleModelInformation": {
                        "dataSetInformation": {
                            "common:UUID": id,
                            "name": {
                                "baseName": [{ "@xml:lang": "en", "#text": "Clean Model" }],
                                "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "n/a" }],
                                "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "GLO" }]
                            }
                        },
                        "quantitativeReference": { "referenceToReferenceProcess": "1" },
                        "technology": {
                            "processes": {
                                "processInstance": [{
                                    "@dataSetInternalID": "1",
                                    "referenceToProcess": {
                                        "@type": "process data set",
                                        "@refObjectId": "33333333-3333-4333-8333-333333333333",
                                        "@version": "01.00.000"
                                    }
                                }]
                            }
                        }
                    },
                    "administrativeInformation": {
                        "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                    }
                }
            })
        };
        let mdoc1 = mk_clean_model(mid);
        {
            let mut s = state.lock().unwrap();
            s.write_mode = "ok".to_string();
            s.rows.insert("processes:33333333-3333-4333-8333-333333333333:01.00.000".to_string(), json!({"id": "33333333-3333-4333-8333-333333333333", "version": "01.00.000", "state_code": 100}));
        }
        let r_m1 = apply_dataset_write_action(
            "model",
            "create",
            &mk_req(mid, "01.00.000", "req-m1", Some(mdoc1.clone()), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_m1.outcome, "dataset_written", "r_m1={:?}", r_m1.error);
        assert_eq!(
            apply_dataset_write_action(
                "model",
                "save",
                &mk_req(
                    mid,
                    "01.00.000",
                    "req-m2",
                    Some(mdoc1.clone()),
                    Some(mdoc1.clone())
                ),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn
            )
            .unwrap()
            .outcome,
            "dataset_written"
        );
        for (idx, mode) in [
            "reject_403",
            "reject_200",
            "bad_ack",
            "http_500",
            "transport_err",
        ]
        .iter()
        .enumerate()
        {
            let mid_i = format!("33333333-3333-4333-8333-10000000000{idx}");
            let mdoc_i = mk_clean_model(&mid_i);
            state.lock().unwrap().write_mode = (*mode).to_string();
            let r = apply_dataset_write_action(
                "model",
                "create",
                &mk_req(
                    &mid_i,
                    "01.00.000",
                    &format!("req-mf-{mode}"),
                    Some(mdoc_i),
                    None,
                ),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas,
                &http,
                &now_fn,
            )
            .unwrap();
            assert!(r.status == "failed" || r.status == "unknown");
        }
        // Flow bad reference property pre-dispatch failure
        state.lock().unwrap().write_mode = "ok".to_string();
        let bad_fl_id = "44444444-4444-4444-8444-000000000001";
        let bad_fl = flow_doc(bad_fl_id, "01.00.000", "BadFP", true);
        let r_bad_fp = apply_dataset_write_action(
            "flow",
            "create",
            &mk_req(bad_fl_id, "01.00.000", "req-bfp", Some(bad_fl), None),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_bad_fp.status, "failed");

        // Identity admission: preflight invalidation on later failure, expired before dispatch, actor drift before dispatch
        let fl_id = "44444444-4444-4444-8444-000000000002";
        let fl_doc = flow_doc(fl_id, "01.00.000", "GoodFlow", false);
        state.lock().unwrap().rows.insert(
            "flowproperties:93a60a56-a3c8-11da-a746-0800200b9a66:01.00.000".to_string(),
            json!({"id": "93a60a56-a3c8-11da-a746-0800200b9a66", "version": "01.00.000", "state_code": 100}),
        );
        let pf_clear = crate::identity::build_identity_preflight(
            "flow",
            json!({
                "target": fl_doc,
                "expectedActor": ACTOR_ID,
                "expectedEnvironment": ENV_ORIGIN,
                "candidates": [],
                "searchCoverage": {
                    "scope": "combined", "queries": ["GoodFlow"], "returned": 0, "total": 0,
                    "truncated": false, "candidateBudget": 10, "sufficientForAdmission": true, "unsearchedNote": "top 10"
                },
                "issuedAt": "2026-04-01T11:55:00.000Z",
                "freshnessWindowSeconds": 600
            })
            .as_object()
            .unwrap(),
            "2026-04-01T12:00:00.000Z",
        )
        .unwrap();
        let mut id_req = mk_req(fl_id, "01.00.000", "req-id-1", Some(fl_doc.clone()), None);
        id_req.insert("identityPreflight".to_string(), pf_clear.clone());
        // Pre-dispatch invalidation when target already exists
        state.lock().unwrap().rows.insert(
            format!("flows:{fl_id}:01.00.000"),
            json!({"id": fl_id, "version": "01.00.000", "user_id": ACTOR_ID, "state_code": 0, "json": fl_doc}),
        );
        let r_inv = apply_dataset_write_action(
            "flow", "create", &id_req, true, false, &dir, &env, false, &tidas, &http, &now_fn,
        )
        .unwrap();
        assert!(r_inv.data.get("provisionalIdentityAdmission").is_some());
        state
            .lock()
            .unwrap()
            .rows
            .remove(&format!("flows:{fl_id}:01.00.000"));
        // Expire between preflight and dispatch
        let tick = std::cell::Cell::new(0usize);
        let ticking_now = || {
            let n = tick.get();
            tick.set(n + 1);
            if n < 2 {
                "2026-04-01T12:00:00.000Z".to_string()
            } else {
                "2027-01-01T00:00:00.000Z".to_string()
            }
        };
        let r_exp = apply_dataset_write_action(
            "flow",
            "create",
            &id_req,
            false,
            false,
            &dir,
            &env,
            false,
            &tidas,
            &http,
            &ticking_now,
        )
        .unwrap();
        assert_eq!(
            r_exp.error.as_ref().unwrap().code,
            "IDENTITY_VERDICT_EXPIRED"
        );
        // Live create with identityPreflight + unknown + second request showing originalAttempt.identityAdmission
        state.lock().unwrap().write_mode = "http_500".to_string();
        let r_id_unk = apply_dataset_write_action(
            "flow", "create", &id_req, false, false, &dir, &env, false, &tidas, &http, &now_fn,
        )
        .unwrap();
        assert_eq!(r_id_unk.status, "unknown");
        let mut id_req2 = id_req.clone();
        id_req2.insert("requestId".to_string(), json!("req-id-2"));
        let r_id_unk2 = apply_dataset_write_action(
            "flow", "create", &id_req2, false, false, &dir, &env, false, &tidas, &http, &now_fn,
        )
        .unwrap();
        assert!(r_id_unk2.data.get("originalAttempt").is_some());

        // verify_dispatch_token_actor token refresh paths (same actor + changed actor with/without identity)
        let rt = require_supabase_rest_runtime(&env, &dir).unwrap();
        let mut tok = "old_tok".to_string();
        let same_actor_http = make_http(state.clone());
        assert_eq!(
            verify_dispatch_token_actor(&rt, &same_actor_http, &mut tok, ACTOR_ID, false).unwrap(),
            "tok_secret_abcdef"
        );
        let mut tok2 = "old_tok".to_string();
        state.lock().unwrap().actor_override =
            Some("99999999-9999-4999-8999-999999999999".to_string());
        assert_eq!(
            verify_dispatch_token_actor(&rt, &same_actor_http, &mut tok2, ACTOR_ID, false)
                .unwrap_err()
                .code,
            "IDENTITY_BINDING_MISMATCH"
        );
        assert_eq!(
            verify_dispatch_token_actor(&rt, &same_actor_http, &mut tok2, ACTOR_ID, true)
                .unwrap_err()
                .code,
            "IDENTITY_VERDICT_CONTEXT_DRIFT"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_upload_attachments_batch_apply_and_admin_cover_all_branches() {
        let dir = temp_dir("up-batch-admin");
        let tidas_stub = dir.join("tidas-stub");
        fs::write(&tidas_stub, "").unwrap();
        let env = base_env(&dir, &tidas_stub);
        let tidas = SyncMockTidas::new("ok");
        assert!(tidas.run("", &[], &dir, &env).is_err());

        // --- 1. source upload-attachments ---
        for (fname, expected) in [
            ("a.pdf", "application/pdf"),
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("a.svg", "image/svg+xml"),
            ("a.csv", "text/csv"),
            ("a.txt", "text/plain"),
            ("a.json", "application/json"),
            ("a.xml", "application/xml"),
            (
                "a.xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            ("a.docx", "application/octet-stream"),
            ("a.zip", "application/zip"),
            ("a.bin", "application/octet-stream"),
        ] {
            assert_eq!(mime_type_for_file(fname), expected);
        }
        assert_eq!(entry_uri(&json!("plain.pdf")), "plain.pdf");
        assert_eq!(entry_uri(&json!(1)), "");

        let f1 = dir.join("a.pdf");
        let f2 = dir.join("b.txt");
        fs::write(&f1, b"pdf-bytes").unwrap();
        fs::write(&f2, b"txt-bytes").unwrap();
        let s1 = sha256_hex(b"pdf-bytes");
        let s2 = sha256_hex(b"txt-bytes");
        let src_doc = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": ACTOR_ID,
                        "referenceToDigitalFile": [
                            { "@uri": "" },
                            { "@uri": "https://example.com/ext.pdf" },
                            { "@uri": "a.pdf" },
                            { "@uri": "b.txt" }
                        ]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let req_path = dir.join("up.json");
        let valid_up_req = json!({
            "content": src_doc,
            "bucket": "external_docs",
            "attachments": [
                { "name": "a.pdf", "path": "a.pdf", "size": 9, "sha256": s1 },
                { "name": "b.txt", "path": "b.txt", "size": 9, "sha256": s2 }
            ]
        });
        // Validation errors on upload-attachments
        let noop_http = FnHttp(Box::new(|_, _, _, _| {
            Err(AppError::input("UNUSED", "unused"))
        }));
        assert!(
            noop_http
                .request_raw(
                    "GET",
                    "http://unused",
                    &[],
                    None,
                    HttpRequestOptions::default()
                )
                .is_err()
        );
        for bad in [
            json!({"content": src_doc, "bucket": "../bad", "attachments": []}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": []}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [1]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [{"name": "a/b", "path": "a.pdf", "size": 9, "sha256": s1}]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [
                {"name": "a.pdf", "path": "a.pdf", "size": 9, "sha256": s1},
                {"name": "A.PDF", "path": "a.pdf", "size": 9, "sha256": s1}
            ]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [{"name": "a.pdf", "path": "missing.pdf", "size": 9, "sha256": s1}]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [{"name": "a.pdf", "path": "a.pdf", "size": 99, "sha256": s1}]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [{"name": "a.pdf", "path": "a.pdf", "size": 9, "sha256": "0".repeat(64)}]}),
            json!({"content": src_doc, "bucket": "external_docs", "attachments": [{"name": "a.pdf", "path": "a.pdf", "size": 9, "sha256": s1}]}),
        ] {
            let mut r = CommandResult::new("dataset source upload-attachments");
            assert!(
                apply_dataset_source_upload_attachments_action(
                    bad.as_object().unwrap(),
                    req_path.to_str().unwrap(),
                    true,
                    &dir,
                    &env,
                    false,
                    &noop_http,
                    &mut r,
                )
                .is_err()
            );
        }
        // Stdin relative path rejected
        let mut r_stdin = CommandResult::new("dataset source upload-attachments");
        assert_eq!(
            apply_dataset_source_upload_attachments_action(
                valid_up_req.as_object().unwrap(),
                "-",
                true,
                &dir,
                &env,
                false,
                &noop_http,
                &mut r_stdin,
            )
            .unwrap_err()
            .code,
            "PATH_ABSOLUTE_REQUIRED"
        );
        // Dry-run & offline
        let mut r_dry = CommandResult::new("dataset source upload-attachments");
        assert!(
            apply_dataset_source_upload_attachments_action(
                valid_up_req.as_object().unwrap(),
                req_path.to_str().unwrap(),
                true,
                &dir,
                &env,
                false,
                &noop_http,
                &mut r_dry,
            )
            .is_ok()
        );
        let mut r_off = CommandResult::new("dataset source upload-attachments");
        assert_eq!(
            apply_dataset_source_upload_attachments_action(
                valid_up_req.as_object().unwrap(),
                req_path.to_str().unwrap(),
                false,
                &dir,
                &env,
                true,
                &noop_http,
                &mut r_off,
            )
            .unwrap_err()
            .code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );
        // Live commit: ok, partial (b.txt sha mismatch), all failed (upload 500)
        for mode in ["ok", "partial_sha", "partial_sign", "all_fail"] {
            let m = mode.to_string();
            let up_http = FnHttp(Box::new(move |method, url, _h, _b| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                    );
                }
                if url.contains("/storage/v1/object/sign/") {
                    if m == "partial_sign" && url.ends_with("b.txt") {
                        return json_resp(500, json!({}));
                    }
                    let rel = url.split("/object/sign/").nth(1).unwrap();
                    if url.ends_with("a.pdf") {
                        return json_resp(
                            200,
                            json!({"signedURL": format!("{ENV_ORIGIN}/storage/v1/object/dl/{rel}")}),
                        );
                    }
                    return json_resp(200, json!({"signedURL": format!("/object/dl/{rel}")}));
                }
                if method == "GET" && url.contains("/storage/v1/object/") {
                    if url.ends_with("a.pdf") {
                        return raw_resp(200, "application/pdf", b"pdf-bytes");
                    }
                    return raw_resp(
                        200,
                        "text/plain",
                        if m == "partial_sha" {
                            b"wrong"
                        } else {
                            b"txt-bytes"
                        },
                    );
                }
                if m == "all_fail" {
                    return json_resp(500, json!({}));
                }
                json_resp(200, json!({"Key": "k"}))
            }));
            let mut r = CommandResult::new("dataset source upload-attachments");
            apply_dataset_source_upload_attachments_action(
                valid_up_req.as_object().unwrap(),
                req_path.to_str().unwrap(),
                false,
                &dir,
                &env,
                false,
                &up_http,
                &mut r,
            )
            .unwrap();
            match mode {
                "ok" => assert_eq!(r.status, "completed"),
                _ => assert_eq!(r.status, "partial"),
            }
        }

        // --- 2. dataset batch-apply ---
        let s_args = |xs: &[&str]| xs.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--help"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--help", "--json"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--bogus", "--json"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--json"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--concurrency", "2", "--json"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            2
        );
        // Manifest load & normalization error cases
        let bad_jsonl = dir.join("bad.jsonl");
        fs::write(&bad_jsonl, "\n{\n").unwrap();
        let bad_json = dir.join("bad.json");
        fs::write(&bad_json, "{").unwrap();
        let bad_obj = dir.join("bad-obj.json");
        fs::write(&bad_obj, "{}").unwrap();
        let bad_conc = dir.join("bad-conc.json");
        fs::write(&bad_conc, r#"{"operations":[],"concurrency":99}"#).unwrap();
        let bad_rb = dir.join("bad-rb.json");
        fs::write(&bad_rb, r#"{"operations":[],"verifyReadback":"yes"}"#).unwrap();
        let bad_scalar = dir.join("bad-scalar.json");
        fs::write(&bad_scalar, "42").unwrap();
        let bad_ident = dir.join("bad-ident.json");
        fs::write(&bad_ident, r#"{"operations":[],"identityVerdict":{}}"#).unwrap();
        for p in [
            &bad_jsonl,
            &bad_json,
            &bad_obj,
            &bad_conc,
            &bad_rb,
            &bad_scalar,
            &bad_ident,
        ] {
            assert_eq!(
                run_dataset_batch_apply_command(
                    &s_args(&["--manifest", p.to_str().unwrap(), "--json"]),
                    &dir,
                    &env,
                    false,
                    None,
                    &noop_http,
                    &tidas
                )
                .exit_code,
                2
            );
        }
        assert!(load_batch_manifest(&dir, "missing.json").is_err());
        let non_obj_file = dir.join("arr.json");
        fs::write(&non_obj_file, "[]").unwrap();
        assert!(load_batch_content_file(&dir, "missing.json").is_err());
        assert!(load_batch_content_file(&dir, "bad.json").is_err());
        assert!(load_batch_content_file(&dir, "arr.json").is_err());

        // Checkpoint parse errors
        let bad_cp_j = dir.join("bad-cp.json");
        fs::write(&bad_cp_j, "{").unwrap();
        assert!(read_checkpoint_file(&bad_cp_j).is_err());
        fs::write(&bad_cp_j, "{}").unwrap();
        assert!(read_checkpoint_file(&bad_cp_j).is_err());
        fs::write(&bad_cp_j, r#"{"entries":{"a":{}}}"#).unwrap();
        assert!(read_checkpoint_file(&bad_cp_j).is_err());
        let bad_cp_l = dir.join("bad-cp.jsonl");
        fs::write(&bad_cp_l, "not-json\n").unwrap();
        assert!(read_checkpoint_file(&bad_cp_l).is_err());
        fs::write(&bad_cp_l, "{}\n").unwrap();
        assert!(read_checkpoint_file(&bad_cp_l).is_err());

        // Valid JSONL manifest + file references + concurrent execution + CAS conflict + readback + checkpoint resume
        let b1 = "71111111-1111-4111-8111-111111111111";
        let b2 = "72222222-2222-4222-8222-222222222222";
        let c1 = contact_doc(b1, "01.00.000", "B1");
        let c1_v2 = contact_doc(b1, "01.00.000", "B1-v2");
        let c2 = contact_doc(b2, "01.00.000", "B2");
        let c1_file = dir.join("c1.json");
        fs::write(&c1_file, c1.to_string()).unwrap();
        let jsonl_manifest = dir.join("batch.jsonl");
        fs::write(
            &jsonl_manifest,
            format!(
                "{}\n{}\n{}\n",
                json!({"operationId": "op1", "type": "contact", "operation": "create", "id": b1, "version": "01.00.000", "input": "c1.json"}),
                json!({"operationId": "op2", "type": "contact", "operation": "save", "id": b1, "version": "01.00.000", "content": c1_v2, "expectedJsonOrderedPath": "c1.json"}),
                json!({"operationId": "op3", "type": "contact", "operation": "create", "id": b2, "version": "01.00.000", "content": c2}),
            ),
        )
        .unwrap();
        let bstore: std::sync::Arc<Mutex<BTreeMap<String, Value>>> =
            std::sync::Arc::new(Mutex::new(BTreeMap::new()));
        let bstore_c = bstore.clone();
        let batch_http = FnHttp(Box::new(move |_m, url, _h, body| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/functions/v1/app_dataset_create")
                || url.contains("/functions/v1/app_dataset_save_draft")
            {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                let id = b["id"].as_str().unwrap();
                let ver = b["version"].as_str().unwrap_or("01.00.000");
                bstore_c.lock().unwrap().insert(
                    format!("{id}:{ver}"),
                    json!({"id": id, "version": ver, "user_id": ACTOR_ID, "state_code": 0, "json": b["jsonOrdered"]}),
                );
                return json_resp(200, json!({"ok": true, "id": id, "version": ver}));
            }
            let parsed = url::Url::parse(url).unwrap();
            let id_eq = parsed
                .query_pairs()
                .find(|(k, _)| k == "id")
                .map(|(_, v)| v.trim_start_matches("eq.").to_string());
            let rows: Vec<Value> = bstore_c
                .lock()
                .unwrap()
                .values()
                .filter(|r| id_eq.as_deref().is_none_or(|i| r["id"].as_str() == Some(i)))
                .cloned()
                .collect();
            json_resp(200, Value::Array(rows))
        }));
        let cp_json = dir.join("batch-cp.json");
        let out_json = dir.join("batch-out.json");
        let br_dry = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                jsonl_manifest.to_str().unwrap(),
                "--dry-run",
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &batch_http,
            &tidas,
        );
        assert_eq!(br_dry.exit_code, 0, "br_dry={}", br_dry.stdout);
        let br_live = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                jsonl_manifest.to_str().unwrap(),
                "--concurrency",
                "2",
                "--checkpoint",
                cp_json.to_str().unwrap(),
                "--readback",
                "--output",
                out_json.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &batch_http,
            &tidas,
        );
        assert_eq!(br_live.exit_code, 0, "{}", br_live.stdout);
        // Resume skips all 3
        let br_res = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                jsonl_manifest.to_str().unwrap(),
                "--checkpoint",
                cp_json.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &batch_http,
            &tidas,
        );
        assert_eq!(br_res.exit_code, 0);
        assert!(
            br_res.stdout.contains("\"skipped\":3") || br_res.stdout.contains("3 skipped"),
            "br_res={}",
            br_res.stdout
        );
        // Offline exit 69
        let br_off = run_dataset_batch_apply_command(
            &s_args(&["--manifest", jsonl_manifest.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            true,
            None,
            &batch_http,
            &tidas,
        );
        assert_eq!(br_off.exit_code, 69);

        // --- 3. admin embedding-run ---
        assert_eq!(
            run_admin_command(&s_args(&["--help"]), &dir, &env, false, &noop_http).exit_code,
            0
        );
        assert_eq!(
            run_admin_command(&s_args(&["-h"]), &dir, &env, false, &noop_http).exit_code,
            0
        );
        assert_eq!(
            run_admin_command(&s_args(&["other", "--json"]), &dir, &env, false, &noop_http)
                .exit_code,
            2
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--help"]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "-h"]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--bogus"]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--timeout-ms", "0"]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_admin_command(&s_args(&["embedding-run"]), &dir, &env, false, &noop_http).exit_code,
            2
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", "missing.json"]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", bad_json.to_str().unwrap()]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            2
        );
        let emb_in = dir.join("emb.json");
        fs::write(&emb_in, r#"{"jobs":[]}"#).unwrap();
        assert_eq!(
            run_admin_command(
                &s_args(&[
                    "embedding-run",
                    "--input",
                    emb_in.to_str().unwrap(),
                    "--base-url",
                    &format!("{ENV_ORIGIN}/functions/v1"),
                    "--region",
                    "us",
                    "--timeout-ms",
                    "5000",
                    "--dry-run",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                &noop_http
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_admin_command(
                &s_args(&[
                    "embedding-run",
                    "--input",
                    emb_in.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                true,
                &noop_http
            )
            .exit_code,
            69
        );
        let admin_json_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            json_resp(200, json!({"ok": true}))
        }));
        assert_eq!(
            run_admin_command(
                &s_args(&[
                    "embedding-run",
                    "--input",
                    emb_in.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                false,
                &admin_json_http
            )
            .exit_code,
            0
        );
        let admin_text_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            raw_resp(200, "text/plain", b"accepted")
        }));
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", emb_in.to_str().unwrap()]),
                &dir,
                &env,
                false,
                &admin_text_http
            )
            .exit_code,
            0
        );
        let admin_bad_json_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            raw_resp(200, "application/json", b"{")
        }));
        assert_eq!(
            run_admin_command(
                &s_args(&[
                    "embedding-run",
                    "--input",
                    emb_in.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                false,
                &admin_bad_json_http
            )
            .exit_code,
            1
        );
        let admin_500_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            json_resp(500, json!({"err": "down"}))
        }));
        assert_eq!(
            run_admin_command(
                &s_args(&[
                    "embedding-run",
                    "--input",
                    emb_in.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                false,
                &admin_500_http
            )
            .exit_code,
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dataset_write_remaining_branches_coverage() {
        let dir = temp_dir("rem");
        let tidas_stub = dir.join("tidas-stub");
        fs::write(&tidas_stub, "").unwrap();
        let env = base_env(&dir, &tidas_stub);
        let tidas = SyncMockTidas::new("ok");
        let now_fn = || "2026-04-01T12:00:00.000Z".to_string();
        let s_args = |xs: &[&str]| xs.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let set_0600 = |_p: &Path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(_p, fs::Permissions::from_mode(0o600)).unwrap();
            }
        };

        // 1. Small helper edge branches: REVIEW_DRAFT_REQUIRED, bmp mime, digital_file_basename slash,
        //    format_write_diagnostic unsafe code, redact empty secrets, command_result_from_value empty,
        //    validate_generated_members missing/non-array submodels, derive_lifecyclemodel non-object ox/ds/missing target.
        assert_eq!(
            known_rejected_code("REVIEW_DRAFT_REQUIRED"),
            Some(CommandErrorCategory::Precondition)
        );
        assert_eq!(mime_type_for_file("pic.bmp"), "image/bmp");
        assert_eq!(digital_file_basename("a/b/c.pdf"), "c.pdf");
        assert_eq!(
            redact_write_message("plain", "", "", &BTreeMap::new()),
            "plain"
        );
        assert_eq!(
            format_write_diagnostic(
                &AppError::cli("bad code!", "msg", 1),
                None,
                "",
                "",
                &BTreeMap::new()
            )
            .code,
            "DATASET_WRITE_FAILED"
        );
        assert_eq!(command_result_from_value(&json!({})).unwrap().operation, "");
        assert!(validate_generated_members(json!({}).as_object(), &json!({})).is_ok());
        assert!(
            validate_generated_members(json!({"submodels": 1}).as_object(), &json!({})).is_err()
        );
        let weird_m = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "technology": {
                        "processes": {
                            "processInstance": [{
                                "@dataSetInternalID": "1",
                                "referenceToProcess": { "@refObjectId": "p1" },
                                "connections": {
                                    "outputExchange": [
                                        1,
                                        { "@flowUUID": "f1", "downstreamProcess": [1, { "@id": "missing-cell" }] }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }
        });
        let _ = derive_lifecyclemodel_json_tg(&weird_m);
        // read_journal_file InvalidInput (NUL path on all OSes) + directory error + unreadable 0o000 file
        fs::write(dir.join("reg"), "x").unwrap();
        assert!(read_journal_file(Path::new("bad\0journal")).is_err());
        assert!(read_journal_file(&dir).is_err());
        // encode_storage_key uses URI path-component encoding (%20, not +) and unreadable checkpoints fail explicitly
        assert_eq!(encode_storage_key("dir/my file.pdf"), "dir/my%20file.pdf");
        let write_private_bytes = |p: &Path, bytes: &[u8]| {
            fs::write(p, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(p, fs::Permissions::from_mode(0o600)).unwrap();
            }
        };
        let bad_jsonl_cp = dir.join("bad-utf8.jsonl");
        write_private_bytes(&bad_jsonl_cp, &[0xffu8, 0xfe]);
        assert_eq!(
            read_checkpoint_file(&bad_jsonl_cp).err().unwrap().code,
            "BATCH_CHECKPOINT_UNREADABLE"
        );
        let bad_json_cp = dir.join("bad-utf8.json");
        write_private_bytes(&bad_json_cp, &[0xffu8, 0xfe]);
        assert_eq!(
            read_checkpoint_file(&bad_json_cp).err().unwrap().code,
            "BATCH_CHECKPOINT_UNREADABLE"
        );
        let ok_json_cp = dir.join("bad-wal.json");
        write_private_bytes(&ok_json_cp, br#"{"entries":{}}"#);
        write_private_bytes(&wal_path_for_json_checkpoint(&ok_json_cp), &[0xffu8, 0xfe]);
        assert_eq!(
            read_checkpoint_file(&ok_json_cp).err().unwrap().code,
            "BATCH_CHECKPOINT_UNREADABLE"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let no_read = dir.join("noread.json");
            fs::write(&no_read, "{}").unwrap();
            fs::set_permissions(&no_read, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(read_journal_file(&no_read).is_err());
            fs::set_permissions(&no_read, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // Force STATE_LOCK_TIMEOUT -> BATCH_RUN_LOCK_TIMEOUT
        let lock_jdir = dir.join("lock-j");
        let req_key = content_digest(&Value::String("req-locked".to_string()));
        let req_lock_file = lock_jdir
            .join(&req_key)
            .join(".tiangong-lca-batch-run.state.lock");
        fs::create_dir_all(req_lock_file.parent().unwrap()).unwrap();
        fs::write(&req_lock_file, "held").unwrap();
        let mut ok_j = |_: &MutationJournal| Ok(());
        let _ = ok_j(&MutationJournal {
            path: dir.clone(),
            directory: dir.clone(),
            target: json!({}),
        });
        assert_eq!(
            with_mutation_journal_erased(
                &lock_jdir,
                "req-locked",
                &json!({"t": 1}),
                "sc",
                5,
                &mut ok_j
            )
            .unwrap_err()
            .code,
            "BATCH_RUN_LOCK_TIMEOUT"
        );

        // 2. source upload-attachments edge branches: duplicate ref to same file, string/non-object ref,
        //    invalid size/sha256/name/missing file/path is dir.
        let src_dir = dir.join("src-dir");
        fs::create_dir_all(&src_dir).unwrap();
        let af = dir.join("dup.pdf");
        fs::write(&af, b"dup").unwrap();
        let asha = sha256_hex(b"dup");
        let noop_http = FnHttp(Box::new(|_, _, _, _| {
            Err(AppError::input("UNUSED", "unused"))
        }));
        assert!(
            noop_http
                .request_raw(
                    "GET",
                    "http://unused",
                    &[],
                    None,
                    HttpRequestOptions::default()
                )
                .is_err()
        );
        for bad_up in [
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": "not-arr"}),
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": [{"name": "a.pdf", "path": "a.pdf", "size": -1, "sha256": asha}]}),
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": [{"name": "a.pdf", "path": "a.pdf", "size": 3, "sha256": "bad"}]}),
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": [{"name": "dup.pdf", "path": "src-dir", "size": 3, "sha256": asha}]}),
        ] {
            let mut r = CommandResult::new("dataset source upload-attachments");
            assert!(
                apply_dataset_source_upload_attachments_action(
                    bad_up.as_object().unwrap(),
                    dir.join("req.json").to_str().unwrap(),
                    true,
                    &dir,
                    &env,
                    false,
                    &noop_http,
                    &mut r,
                )
                .is_err()
            );
        }
        // Single string + array with duplicate ref + non-object entry
        let dup_src = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": ACTOR_ID,
                        "referenceToDigitalFile": ["dup.pdf", { "@uri": "dup.pdf" }, 123]
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let dup_req = json!({
            "content": dup_src,
            "bucket": "external_docs",
            "attachments": [{ "name": "dup.pdf", "path": "dup.pdf", "size": 3, "sha256": asha }]
        });
        let dup_http = FnHttp(Box::new(|m, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if m == "GET" {
                return raw_resp(200, "application/pdf", b"dup");
            }
            json_resp(200, json!({"ok": true}))
        }));
        let mut r_dup = CommandResult::new("dataset source upload-attachments");
        apply_dataset_source_upload_attachments_action(
            dup_req.as_object().unwrap(),
            dir.join("req.json").to_str().unwrap(),
            false,
            &dir,
            &env,
            false,
            &dup_http,
            &mut r_dup,
        )
        .unwrap();
        assert_eq!(r_dup.status, "completed");

        // 3. Process write + extraData (modelId/modelVersion/ruleVerification) + dispatch before_dispatch errors
        //    + require_identity_verdict true + ack with data:{id,version} + journal update unavailable warnings
        //    + pre-existing unknown/dispatched journal without diagnostic/readback/stage.
        let pid = "81111111-1111-4111-8111-111111111111";
        let fid = "82222222-2222-4222-8222-222222222222";
        let proc_doc = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": {
                        "common:UUID": pid,
                        "name": {
                            "baseName": [{ "@xml:lang": "en", "#text": "Proc" }],
                            "treatmentStandardsRoutes": [{ "@xml:lang": "en", "#text": "n/a" }],
                            "mixAndLocationTypes": [{ "@xml:lang": "en", "#text": "GLO" }]
                        }
                    },
                    "quantitativeReference": { "referenceToReferenceFlow": "0" }
                },
                "modellingAndValidation": { "LCIMethodAndAllocation": { "typeOfDataSet": "Unit process, single operation" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "exchangeDirection": "Output",
                        "meanAmount": "1",
                        "resultingAmount": "1",
                        "referenceToFlowDataSet": {
                            "@type": "flow data set",
                            "@refObjectId": fid,
                            "@version": "01.00.000"
                        }
                    }]
                }
            }
        });
        let p_http = FnHttp(Box::new(move |_, url, _, _| {
            let _ = url;
            json_resp(
                200,
                json!({"ok": true, "data": {"id": pid, "version": "01.00.000"}}),
            )
        }));
        let rt = require_supabase_rest_runtime(&env, &dir).unwrap();
        let wctx = WriteRuntimeContext {
            cwd: &dir,
            env: &env,
            offline: false,
            runtime: &rt,
            http_transport: &p_http,
            tidas_runner: &tidas,
        };
        let extra = json!({
            "modelId": "m-1",
            "modelVersion": "01.00.000",
            "ruleVerification": true,
            "semantic_context": { "flow_documents": [flow_doc(fid, "01.00.000", "F", false)] }
        });
        let mut bd_ok = || Ok(());
        assert!(
            dispatch_dataset_write_http(
                &wctx,
                "tok",
                "process",
                "create",
                pid,
                "01.00.000",
                Some(&proc_doc),
                None,
                None,
                extra.as_object(),
                &mut bd_ok,
            )
            .is_ok()
        );
        // before_dispatch errors on delete, model, and regular create
        let mut bd_err = || Err(AppError::cli("BD_FAIL", "stop", 1));
        assert!(
            dispatch_dataset_write_http(
                &wctx,
                "tok",
                "contact",
                "delete",
                pid,
                "01.00.000",
                None,
                None,
                None,
                None,
                &mut bd_err
            )
            .is_err()
        );
        assert!(
            dispatch_dataset_write_http(
                &wctx,
                "tok",
                "model",
                "create",
                pid,
                "01.00.000",
                Some(&model_doc(pid, "01.00.000")),
                None,
                None,
                None,
                &mut bd_err
            )
            .is_err()
        );
        assert!(
            dispatch_dataset_write_http(
                &wctx,
                "tok",
                "contact",
                "create",
                pid,
                "01.00.000",
                Some(&contact_doc(pid, "01.00.000", "C")),
                None,
                None,
                None,
                &mut bd_err
            )
            .is_err()
        );

        // requireIdentityVerdict binding + identityAdmission + JOURNAL_UPDATE_UNAVAILABLE (on post-ack, completed, rejected, unknown)
        let j_cid = "83333333-3333-4333-8333-333333333333";
        let j_cdoc = contact_doc(j_cid, "01.00.000", "JC");
        let j_ops_dir = home_state_operations_dir(&env, "dataset-operations");
        // Write a minimal pre-existing `dispatched` journal record (missing stage/readback/diagnostic + with identityAdmission)
        // and also a completed record with invalid `result` to cover journal replay edge cases.
        let req_bad_res = "req-completed-bad-res";
        let req_min_disp = "req-minimal-disp";
        let j_fl_id = "84444444-4444-4444-8444-444444444444";
        let j_fl_doc = flow_doc(j_fl_id, "01.00.000", "JFlow", false);
        let j_pf = crate::identity::build_identity_preflight(
            "flow",
            json!({
                "target": j_fl_doc,
                "expectedActor": ACTOR_ID,
                "expectedEnvironment": ENV_ORIGIN,
                "candidates": [],
                "searchCoverage": {
                    "scope": "combined", "queries": ["JFlow"], "returned": 0, "total": 0,
                    "truncated": false, "candidateBudget": 10, "sufficientForAdmission": true, "unsearchedNote": "top 10"
                },
                "issuedAt": "2026-04-01T11:55:00.000Z",
                "freshnessWindowSeconds": 600
            })
            .as_object()
            .unwrap(),
            "2026-04-01T12:00:00.000Z",
        )
        .unwrap();
        let j_vd = crate::identity::build_identity_verdict(
            "flow",
            json!({
                "preflight": j_pf,
                "decision": "distinct",
                "reviewer": { "kind": "human", "reviewerId": "u1", "reviewedAt": "2026-04-01T11:59:00.000Z" },
                "candidateDispositions": [],
                "partialSearchAcknowledgment": "ack"
            })
            .as_object()
            .unwrap(),
            "2026-04-01T12:00:00.000Z",
        )
        .unwrap();
        let j_fl_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/rest/v1/flowproperties") {
                return json_resp(
                    200,
                    json!([{"id": "93a60a56-a3c8-11da-a746-0800200b9a66", "version": "01.00.000", "state_code": 100}]),
                );
            }
            if url.contains("/functions/v1/app_dataset_create") {
                return json_resp(
                    200,
                    json!({"ok": true, "data": {"id": j_fl_id, "version": "01.00.000"}}),
                );
            }
            if url.contains("/rest/v1/flows") {
                return json_resp(200, json!([]));
            }
            json_resp(200, json!([]))
        }));
        // Execute flow create with require_identity_verdict=true (covers L1675, L1688, L2003-2006)
        let mut fl_vreq = Map::new();
        fl_vreq.insert("id".to_string(), json!(j_fl_id));
        fl_vreq.insert("version".to_string(), json!("01.00.000"));
        fl_vreq.insert("content".to_string(), j_fl_doc.clone());
        fl_vreq.insert("requestId".to_string(), json!("req-fl-v1"));
        fl_vreq.insert("expectedActor".to_string(), json!(ACTOR_ID));
        fl_vreq.insert("expectedEnvironment".to_string(), json!(ENV_ORIGIN));
        fl_vreq.insert("identityPreflight".to_string(), j_pf.clone());
        fl_vreq.insert("identityVerdict".to_string(), j_vd.clone());
        let fl_res = apply_dataset_write_action(
            "flow", "create", &fl_vreq, false, true, &dir, &env, false, &tidas, &j_fl_http, &now_fn,
        )
        .unwrap();
        assert_eq!(fl_res.status, "unknown"); // readback returned [] -> mismatch

        // Cover L1785-1793 (completed record with bad result + identityAdmission) and L1812-1877 (dispatched record without stage/readback/diagnostic)
        let mk_c_req = |rid: &str| {
            let mut m = Map::new();
            m.insert("id".to_string(), json!(j_cid));
            m.insert("version".to_string(), json!("01.00.000"));
            m.insert("content".to_string(), j_cdoc.clone());
            m.insert("requestId".to_string(), json!(rid));
            m.insert("expectedActor".to_string(), json!(ACTOR_ID));
            m.insert("expectedEnvironment".to_string(), json!(ENV_ORIGIN));
            m
        };
        let mk_bindings = |req_m: &Map<String, Value>| {
            let mut bo = Map::new();
            bo.insert("action".to_string(), json!("create"));
            bo.insert("type".to_string(), json!("contact"));
            bo.insert("request".to_string(), Value::Object(req_m.clone()));
            bo.insert("actor".to_string(), json!(ACTOR_ID));
            bo.insert("environment".to_string(), json!(ENV_ORIGIN));
            let b = content_digest(&Value::Object(bo));
            let mut rni = req_m.clone();
            rni.shift_remove("requestId");
            let mut io = Map::new();
            io.insert("action".to_string(), json!("create"));
            io.insert("type".to_string(), json!("contact"));
            io.insert("request".to_string(), Value::Object(rni));
            io.insert("actor".to_string(), json!(ACTOR_ID));
            io.insert("environment".to_string(), json!(ENV_ORIGIN));
            (b, content_digest(&Value::Object(io)))
        };
        let mut c_req_bad = mk_c_req(req_bad_res);
        let (b_bad, i_bad) = mk_bindings(&c_req_bad);
        create_private_dir(&j_ops_dir).unwrap();
        let bad_res_path = j_ops_dir.join(format!(
            "{}.json",
            content_digest(&Value::String(req_bad_res.to_string()))
        ));
        write_private_file_atomic(
            &bad_res_path,
            &json!({
                "requestId": req_bad_res, "type": "contact", "action": "create",
                "id": j_cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": b_bad, "intentBinding": i_bad, "state": "completed",
                "identityAdmission": { "status": "admitted" }
            })
            .to_string(),
            true,
        )
        .unwrap();
        let r_comp_adm = apply_dataset_write_action(
            "contact", "create", &c_req_bad, false, false, &dir, &env, false, &tidas, &j_fl_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_comp_adm.outcome, "original_result_returned");
        write_private_file_atomic(
            &bad_res_path,
            &json!({
                "requestId": req_bad_res, "type": "contact", "action": "create",
                "id": j_cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": b_bad, "intentBinding": i_bad, "state": "rejected",
                "result": 123
            })
            .to_string(),
            true,
        )
        .unwrap();
        assert!(
            apply_dataset_write_action(
                "contact", "create", &c_req_bad, false, false, &dir, &env, false, &tidas,
                &j_fl_http, &now_fn
            )
            .is_err()
        );

        c_req_bad = mk_c_req(req_min_disp);
        let (b_min, i_min) = mk_bindings(&c_req_bad);
        let min_disp_path = j_ops_dir.join(format!(
            "{}.json",
            content_digest(&Value::String(req_min_disp.to_string()))
        ));
        write_private_file_atomic(
            &min_disp_path,
            &json!({
                "requestId": req_min_disp, "type": "contact", "action": "create",
                "id": j_cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": b_min, "intentBinding": i_min, "state": "dispatched",
                "evidence": {}
            })
            .to_string(),
            true,
        )
        .unwrap();
        let r_md = apply_dataset_write_action(
            "contact", "create", &c_req_bad, false, false, &dir, &env, false, &tidas, &j_fl_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_md.status, "unknown");
        // Another requestId on same target hits find_target_record with minimal evidence (missing stage/readback)
        c_req_bad.insert("requestId".to_string(), json!("req-other-min"));
        let r_md2 = apply_dataset_write_action(
            "contact", "create", &c_req_bad, false, false, &dir, &env, false, &tidas, &j_fl_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_md2.status, "unknown");
        let _ = fs::remove_file(&min_disp_path);

        // Trigger JOURNAL_UPDATE_UNAVAILABLE on post-ack, completed, rejected, and unknown via chmod(0o500) on j_ops_dir inside callback!
        #[cfg(unix)]
        for phase in ["post_ack", "completed", "rejected", "unknown"] {
            use std::os::unix::fs::PermissionsExt;
            let phase_s = phase.to_string();
            let cid_p = format!(
                "85555555-5555-4555-8555-00000000000{}",
                match phase {
                    "post_ack" => 1,
                    "completed" => 2,
                    "rejected" => 3,
                    _ => 4,
                }
            );
            let cdoc_p = contact_doc(&cid_p, "01.00.000", phase);
            let jdir_c = j_ops_dir.clone();
            let cdoc_pc = cdoc_p.clone();
            let cid_pc = cid_p.clone();
            let read_cnt = std::sync::Arc::new(Mutex::new(0usize));
            let read_cnt_c = read_cnt.clone();
            let ro_http = FnHttp(Box::new(move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                    );
                }
                if url.contains("/functions/v1/app_dataset_create") {
                    if phase_s == "post_ack" {
                        fs::set_permissions(&jdir_c, fs::Permissions::from_mode(0o500)).unwrap();
                    }
                    if phase_s == "rejected" {
                        fs::set_permissions(&jdir_c, fs::Permissions::from_mode(0o500)).unwrap();
                        return json_resp(403, json!({"ok": false, "code": "FORBIDDEN"}));
                    }
                    if phase_s == "unknown" {
                        fs::set_permissions(&jdir_c, fs::Permissions::from_mode(0o500)).unwrap();
                        return json_resp(500, json!({}));
                    }
                    return json_resp(
                        200,
                        json!({"ok": true, "id": cid_pc, "version": "01.00.000"}),
                    );
                }
                let mut n = read_cnt_c.lock().unwrap();
                *n += 1;
                if *n >= 4 {
                    if phase_s == "completed" {
                        fs::set_permissions(&jdir_c, fs::Permissions::from_mode(0o500)).unwrap();
                    }
                    return json_resp(
                        200,
                        json!([{"id": cid_pc, "version": "01.00.000", "user_id": ACTOR_ID, "state_code": 0, "json": cdoc_pc}]),
                    );
                }
                json_resp(200, json!([]))
            }));
            let mut req_p = Map::new();
            req_p.insert("id".to_string(), json!(cid_p));
            req_p.insert("version".to_string(), json!("01.00.000"));
            req_p.insert("content".to_string(), cdoc_p);
            req_p.insert("requestId".to_string(), json!(format!("req-ro-{phase}")));
            req_p.insert("expectedActor".to_string(), json!(ACTOR_ID));
            req_p.insert("expectedEnvironment".to_string(), json!(ENV_ORIGIN));
            let res_p = apply_dataset_write_action(
                "contact", "create", &req_p, false, false, &dir, &env, false, &tidas, &ro_http,
                &now_fn,
            )
            .unwrap();
            let _ = fs::set_permissions(&j_ops_dir, fs::Permissions::from_mode(0o700));
            assert!(
                res_p
                    .warnings
                    .iter()
                    .any(|w| w.code == "JOURNAL_UPDATE_UNAVAILABLE"),
                "phase={phase} warns={:?}",
                res_p.warnings
            );
        }

        // 4. Exhaustive batch-apply normalization, JSON array manifest, WAL checkpoint, .jsonl checkpoint,
        //    CAS precheck (model save conflict & read error), delete readback, readback mismatch,
        //    rejected/401/500/app-err, checkpoint unknown/dispatched blocking, output write failure.
        let arr_manifest = dir.join("arr-m.json");
        let mid_b = "91111111-1111-4111-8111-111111111111";
        let cid_b = "92222222-2222-4222-8222-222222222222";
        let cdoc_b = contact_doc(cid_b, "01.00.000", "CB");
        fs::write(&arr_manifest, json!([
            {"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000", "content": cdoc_b, "verifyReadback": true, "extraData": {"note": [1, {"ok": true}]}}
        ]).to_string()).unwrap();
        assert_eq!(
            load_batch_manifest(&dir, arr_manifest.to_str().unwrap())
                .unwrap()
                .operations
                .len(),
            1
        );
        let obj_manifest_opts = dir.join("obj-opts.json");
        fs::write(
            &obj_manifest_opts,
            json!({"operations": [], "concurrency": 2, "verifyReadback": true}).to_string(),
        )
        .unwrap();
        let lm_opts = load_batch_manifest(&dir, obj_manifest_opts.to_str().unwrap()).unwrap();
        assert_eq!(lm_opts.concurrency, Some(2));
        assert_eq!(lm_opts.verify_readback, Some(true));
        // Empty operations manifest rejected
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--manifest", obj_manifest_opts.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            2
        );
        // Bad CLI concurrency & same manifest/checkpoint/output paths
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&[
                    "--manifest",
                    arr_manifest.to_str().unwrap(),
                    "--concurrency",
                    "9",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&[
                    "--manifest",
                    arr_manifest.to_str().unwrap(),
                    "--checkpoint",
                    arr_manifest.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                false,
                None,
                &noop_http,
                &tidas
            )
            .exit_code,
            2
        );

        // normalize_batch_operations error matrix
        let bad_ops = vec![
            json!(1),
            json!({"type": "bad", "operation": "create", "id": cid_b, "version": "01.00.000"}),
            json!({"type": "lciamethod", "operation": "create", "id": cid_b, "version": "01.00.000"}),
            json!({"type": "contact", "operation": "badop", "id": cid_b, "version": "01.00.000"}),
            json!({"type": "model", "operation": "delete", "id": mid_b, "version": "01.00.000"}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000", "verifyReadback": "yes"}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000", "extraData": 1}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000", "extraData": {"nested": [{"identityVerdict": 1}]}}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000", "content": cdoc_b, "input": "x.json"}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "01.00.000"}),
            json!({"type": "contact", "operation": "save", "id": cid_b, "version": "01.00.000", "content": cdoc_b, "expectedJsonOrdered": cdoc_b, "expectedJsonOrderedPath": "x.json"}),
            json!({"type": "contact", "operation": "save", "id": cid_b, "version": "01.00.000", "content": cdoc_b, "expectedJsonOrdered": 1}),
            json!({"type": "contact", "operation": "save", "id": cid_b, "version": "01.00.000", "content": cdoc_b}),
            json!({"type": "contact", "operation": "delete", "id": "bad-id", "version": "01.00.000"}),
            json!({"type": "contact", "operation": "delete", "id": cid_b, "version": "bad-ver"}),
            json!({"type": "contact", "operation": "create", "id": mid_b, "version": "01.00.000", "content": cdoc_b}),
            json!({"type": "contact", "operation": "create", "id": cid_b, "version": "02.00.000", "content": cdoc_b}),
        ];
        for bad in bad_ops {
            assert!(normalize_batch_operations(&[bad], false, &dir).is_err());
        }
        // Duplicate operationId
        assert!(
            normalize_batch_operations(
                &[
                    json!({"operationId": "dup", "type": "contact", "operation": "delete", "id": cid_b, "version": "01.00.000"}),
                    json!({"operationId": "dup", "type": "contact", "operation": "delete", "id": mid_b, "version": "01.00.000"}),
                ],
                false,
                &dir,
            )
            .is_err()
        );

        // Private 0o600 checkpoint file parsing errors + WAL replay + .jsonl file + write errors
        let cp_p = dir.join("p-cp.json");
        for bad_txt in ["{", "{}", r#"{"entries":{"a":{}}}"#] {
            fs::write(&cp_p, bad_txt).unwrap();
            set_0600(&cp_p);
            assert!(read_checkpoint_file(&cp_p).is_err());
        }
        // Valid JSON checkpoint + WAL overlay
        fs::write(
            &cp_p,
            json!({"schemaVersion": DATASET_BATCH_CHECKPOINT_SCHEMA, "entries": {}}).to_string(),
        )
        .unwrap();
        set_0600(&cp_p);
        let wal_p = wal_path_for_json_checkpoint(&cp_p);
        fs::write(
            &wal_p,
            format!("{}\n", json!({
                "schemaVersion": DATASET_BATCH_CHECKPOINT_SCHEMA,
                "operationId": "w1", "operationSha256": "a".repeat(64), "type": "contact", "operation": "create",
                "id": cid_b, "version": "01.00.000", "status": "succeeded",
                "readbackVerified": true, "errorCode": "E", "updatedAt": "2026-01-01T00:00:00Z"
            })),
        ).unwrap();
        set_0600(&wal_p);
        assert_eq!(read_checkpoint_file(&cp_p).unwrap().len(), 1);
        // .jsonl checkpoint parse errors
        let cp_l = dir.join("p-cp.jsonl");
        for bad_l in ["\n{\n", "\n{}\n"] {
            fs::write(&cp_l, bad_l).unwrap();
            set_0600(&cp_l);
            assert!(read_checkpoint_file(&cp_l).is_err());
        }
        let cp_dir_err = dir.join("cp-is-dir");
        fs::create_dir_all(&cp_dir_err).unwrap();
        assert!(assert_private_checkpoint_file(&cp_dir_err).is_err());
        let dummy_cp = BatchCheckpointEntry {
            operation_id: "x".to_string(),
            operation_sha256: "a".repeat(64),
            dataset_type: "contact".to_string(),
            operation: "create".to_string(),
            id: cid_b.to_string(),
            version: "01.00.000".to_string(),
            status: "failed".to_string(),
            readback_verified: None,
            error_code: Some("E".to_string()),
            updated_at: "t".to_string(),
        };
        assert!(
            append_jsonl_checkpoint_entry(&dir.join("reg").join("x.jsonl"), &dummy_cp).is_err()
        );
        assert!(flush_json_checkpoint(&cp_dir_err, &BTreeMap::new()).is_err());
        // World-readable file rejected
        let pub_cp = dir.join("pub-cp.json");
        fs::write(&pub_cp, "{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&pub_cp, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(assert_private_checkpoint_file(&pub_cp).is_err());
        }

        // Batch-apply live scenarios:
        //  - model save CAS conflict, model save read error, model save ok
        //  - contact delete + readback ok & readback mismatch
        //  - service rejected, HTTP 401, HTTP 500, transport error, pre-dispatch app error (bad flow ref prop)
        //  - checkpoint unknown/dispatched blocking + same-resource subsequent op blocking
        //  - partial status (mix of succeeded + rejected/failed) & unknown status + output unavailable warning
        let m_cas_ok = "93111111-1111-4111-8111-111111111111";
        let m_cas_conf = "93222222-2222-4222-8222-222222222222";
        let m_cas_err = "93333333-3333-4333-8333-333333333333";
        let c_del_ok = "93444444-4444-4444-8444-444444444444";
        let c_del_rb_bad = "93555555-5555-4555-8555-555555555555";
        let c_rej = "93666666-6666-4666-8666-666666666666";
        let c_401 = "93777777-7777-4777-8777-777777777777";
        let c_500 = "93888888-8888-4888-8888-888888888888";
        let c_net = "93999999-9999-4999-8999-999999999999";
        let f_bad = "93aaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let mdoc_ok = model_doc(m_cas_ok, "01.00.000");
        let mdoc_conf = model_doc(m_cas_conf, "01.00.000");
        let mdoc_err = model_doc(m_cas_err, "01.00.000");

        let mix_manifest = dir.join("mix-batch.json");
        fs::write(
            &mix_manifest,
            json!({
                "operations": [
                    {"operationId": "m-ok", "type": "model", "operation": "save", "id": m_cas_ok, "version": "01.00.000", "content": mdoc_ok, "expectedJsonOrdered": mdoc_ok},
                    {"operationId": "m-conf", "type": "model", "operation": "save", "id": m_cas_conf, "version": "01.00.000", "content": mdoc_conf, "expectedJsonOrdered": mdoc_conf},
                    {"operationId": "m-rerr", "type": "model", "operation": "save", "id": m_cas_err, "version": "01.00.000", "content": mdoc_err, "expectedJsonOrdered": mdoc_err},
                    {"operationId": "d-ok", "type": "contact", "operation": "delete", "id": c_del_ok, "version": "01.00.000", "verifyReadback": true},
                    {"operationId": "d-rb", "type": "contact", "operation": "delete", "id": c_del_rb_bad, "version": "01.00.000", "verifyReadback": true},
                    {"operationId": "c-rej", "type": "contact", "operation": "create", "id": c_rej, "version": "01.00.000", "content": contact_doc(c_rej, "01.00.000", "R")},
                    {"operationId": "c-401", "type": "contact", "operation": "create", "id": c_401, "version": "01.00.000", "content": contact_doc(c_401, "01.00.000", "U")},
                    {"operationId": "c-500", "type": "contact", "operation": "create", "id": c_500, "version": "01.00.000", "content": contact_doc(c_500, "01.00.000", "S")},
                    {"operationId": "c-net", "type": "contact", "operation": "create", "id": c_net, "version": "01.00.000", "content": contact_doc(c_net, "01.00.000", "N")},
                    {"operationId": "f-bad", "type": "flow", "operation": "create", "id": f_bad, "version": "01.00.000", "content": flow_doc(f_bad, "01.00.000", "BF", true)},
                ]
            }).to_string(),
        ).unwrap();
        let mdoc_ok_c = mdoc_ok.clone();
        let mix_http = FnHttp(Box::new(move |_, url, _, body| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/rest/v1/lifecyclemodels") {
                if url.contains(m_cas_ok) {
                    return json_resp(
                        200,
                        json!([{"id": m_cas_ok, "version": "01.00.000", "state_code": 0, "json": mdoc_ok_c, "json_tg": {"submodels": []}}]),
                    );
                }
                if url.contains(m_cas_conf) {
                    return json_resp(200, json!([]));
                }
                return Err(AppError::cli("bad code!", "read boom", 1));
            }
            if url.contains("/rest/v1/contacts") {
                if url.contains(c_del_rb_bad) {
                    return json_resp(
                        200,
                        json!([{"id": c_del_rb_bad, "version": "01.00.000", "state_code": 0, "json": contact_doc(c_del_rb_bad, "01.00.000", "Still")}]),
                    );
                }
                return json_resp(200, json!([]));
            }
            if url.contains("/functions/v1/save_lifecycle_model_bundle") {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                return json_resp(
                    200,
                    json!({"ok": true, "modelId": b["modelId"], "version": "01.00.000"}),
                );
            }
            if url.contains("/functions/v1/app_dataset_delete") {
                return json_resp(200, json!({"ok": true}));
            }
            let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let id = b["id"].as_str().unwrap();
            if id == c_rej {
                return json_resp(403, json!({"ok": false, "code": "FORBIDDEN"}));
            }
            if id == c_401 {
                return json_resp(401, json!({}));
            }
            if id == c_500 {
                return json_resp(500, json!({}));
            }
            Err(AppError::cli("bad code!", "net drop", 1))
        }));
        let mix_cp = dir.join("mix-cp.jsonl");
        let mix_res = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                mix_manifest.to_str().unwrap(),
                "--concurrency",
                "2",
                "--checkpoint",
                mix_cp.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &mix_http,
            &tidas,
        );
        assert_eq!(mix_res.exit_code, 1);
        assert!(
            mix_res.stdout.contains("outcome-unknown")
                || mix_res.stdout.contains("\"status\":\"unknown\"")
        );

        // Resume with mix_cp -> hits blocked_checkpoint_unknown & partial status on another manifest (1 succeeded + 1 rejected)
        let part_manifest = dir.join("part.json");
        fs::write(&part_manifest, json!({
            "operations": [
                {"operationId": "p1", "type": "contact", "operation": "delete", "id": c_del_ok, "version": "01.00.000"},
                {"operationId": "p2", "type": "contact", "operation": "create", "id": c_rej, "version": "01.00.000", "content": contact_doc(c_rej, "01.00.000", "R")},
            ]
        }).to_string()).unwrap();
        let part_res = run_dataset_batch_apply_command(
            &s_args(&["--manifest", part_manifest.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            None,
            &mix_http,
            &tidas,
        );
        assert_eq!(part_res.exit_code, 1);
        assert!(part_res.stdout.contains("\"status\":\"partial\""));

        // Manifest with all failed -> status="failed", and checkpoint blocking subsequent same-resource op
        let blk_manifest = dir.join("blk.json");
        fs::write(&blk_manifest, json!({
            "operations": [
                {"operationId": "c-500", "type": "contact", "operation": "create", "id": c_500, "version": "01.00.000", "content": contact_doc(c_500, "01.00.000", "S")},
                {"operationId": "c-500-next", "type": "contact", "operation": "delete", "id": c_500, "version": "01.00.000"},
            ]
        }).to_string()).unwrap();
        let blk_res = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                blk_manifest.to_str().unwrap(),
                "--checkpoint",
                mix_cp.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &mix_http,
            &tidas,
        );
        assert_eq!(blk_res.exit_code, 1);
        assert!(
            blk_res.stdout.contains("unknown"),
            "blk_res={}",
            blk_res.stdout
        );

        // Checkpoint with mismatched target for same operationId -> BATCH_CHECKPOINT_INVALID
        let mism_manifest = dir.join("mism.json");
        fs::write(&mism_manifest, json!({
            "operations": [
                {"operationId": "c-500", "type": "contact", "operation": "delete", "id": c_500, "version": "01.00.000"}
            ]
        }).to_string()).unwrap();
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&[
                    "--manifest",
                    mism_manifest.to_str().unwrap(),
                    "--checkpoint",
                    mix_cp.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                &env,
                false,
                None,
                &mix_http,
                &tidas,
            )
            .exit_code,
            1
        );

        // Unwritable --output produces OUTPUT_UNAVAILABLE warning & flips completed -> partial
        let ok_manifest = dir.join("ok1.json");
        fs::write(&ok_manifest, json!({
            "operations": [{"operationId": "d1", "type": "contact", "operation": "delete", "id": c_del_ok, "version": "01.00.000"}]
        }).to_string()).unwrap();
        let out_unavail = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                ok_manifest.to_str().unwrap(),
                "--output",
                cp_dir_err.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &mix_http,
            &tidas,
        );
        assert_eq!(out_unavail.exit_code, 1);
        assert!(out_unavail.stdout.contains("OUTPUT_UNAVAILABLE"));

        // Execute batch pool fatal error propagation + checkpoint write failure during dispatch
        let err_pool = execute_batch_pool(
            vec![NormalizedBatchOp {
                index: 0,
                operation_id: "e1".to_string(),
                operation_sha256: "a".repeat(64),
                dataset_type: "contact".to_string(),
                operation: "delete".to_string(),
                id: c_del_ok.to_string(),
                version: "01.00.000".to_string(),
                content: None,
                expected_json_ordered: None,
                extra_data: None,
                verify_readback: false,
                resource_key: "contact:x:01.00.000".to_string(),
            }],
            2,
            &|_| Err(AppError::cli("FATAL", "stop", 1)),
        );
        assert!(err_pool.is_err());

        // Checkpoint write error inside dispatch (read-only checkpoint dir on unix)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_cp_dir = dir.join("ro-cp");
            fs::create_dir_all(&ro_cp_dir).unwrap();
            fs::set_permissions(&ro_cp_dir, fs::Permissions::from_mode(0o500)).unwrap();
            let ro_res = run_dataset_batch_apply_command(
                &s_args(&[
                    "--manifest",
                    ok_manifest.to_str().unwrap(),
                    "--checkpoint",
                    ro_cp_dir.join("cp.jsonl").to_str().unwrap(),
                    "--json",
                ]),
                &dir,
                &env,
                false,
                None,
                &mix_http,
                &tidas,
            );
            let _ = fs::set_permissions(&ro_cp_dir, fs::Permissions::from_mode(0o700));
            assert_eq!(ro_res.exit_code, 1);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dataset_write_final_coverage_sweep() {
        let dir = temp_dir("final-sweep");
        let tidas_stub = dir.join("tidas-stub");
        fs::write(&tidas_stub, "").unwrap();
        let env = base_env(&dir, &tidas_stub);
        let bad_env = BTreeMap::from([(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-url".to_string(),
        )]);
        let tidas_ok = SyncMockTidas::new("ok");
        let now_fn = || "2026-04-01T12:00:00.000Z".to_string();
        let s_args = |xs: &[&str]| xs.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let err_http = FnHttp(Box::new(|_, _, _, _| Err(AppError::cli("NET", "fail", 1))));
        let auth_only_http = FnHttp(Box::new(|_, _, _, _| {
            json_resp(
                200,
                json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
            )
        }));
        let rt = require_supabase_rest_runtime(&env, &dir).unwrap();

        // 1. MutationJournal::find_target_record non-object target + missing directory
        let mj_bad_tgt = MutationJournal {
            path: dir.join("x.json"),
            directory: dir.join("does-not-exist"),
            target: json!(1),
        };
        assert!(mj_bad_tgt.find_target_record(&["unknown"]).is_none());
        let mj_no_dir = MutationJournal {
            path: dir.join("x.json"),
            directory: dir.join("does-not-exist"),
            target: json!({"a": 1}),
        };
        assert!(mj_no_dir.find_target_record(&["unknown"]).is_none());

        // 2. build_lifecyclemodel_bundle_plan invalid generated members + read_optional_* missing keys
        assert!(
            build_lifecyclemodel_bundle_plan(
                ACTOR_ID,
                "01.00.000",
                &json!({}),
                "create",
                json!({"submodels": 1}).as_object(),
            )
            .is_err()
        );
        assert_eq!(read_optional_model_id(json!({}).as_object(), true), None);
        assert_eq!(read_optional_model_version(json!({}).as_object()), None);
        assert_eq!(read_optional_rule_verification(json!({}).as_object()), None);

        // 3. dispatch_dataset_write_http error propagation: model invalid generated members, process pfn fail, process alloc fail
        let wctx_err = WriteRuntimeContext {
            cwd: &dir,
            env: &env,
            offline: false,
            runtime: &rt,
            http_transport: &auth_only_http,
            tidas_runner: &tidas_ok,
        };
        let mut bd_ok = || Ok(());
        assert!(
            dispatch_dataset_write_http(
                &wctx_err,
                "tok",
                "model",
                "create",
                ACTOR_ID,
                "01.00.000",
                Some(&json!({})),
                None,
                json!({"submodels": 1}).as_object(),
                None,
                &mut bd_ok,
            )
            .is_err()
        );
        let tidas_pfn = SyncMockTidas::new("pfn_fail");
        let wctx_pfn = WriteRuntimeContext {
            cwd: &dir,
            env: &env,
            offline: false,
            runtime: &rt,
            http_transport: &auth_only_http,
            tidas_runner: &tidas_pfn,
        };
        let min_proc = json!({
            "processDataSet": {
                "processInformation": { "dataSetInformation": { "common:UUID": ACTOR_ID } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        assert!(
            dispatch_dataset_write_http(
                &wctx_pfn,
                "tok",
                "process",
                "create",
                ACTOR_ID,
                "01.00.000",
                Some(&min_proc),
                None,
                None,
                None,
                &mut bd_ok,
            )
            .is_err()
        );
        let tidas_alloc = SyncMockTidas::new("alloc_fail");
        let wctx_alloc = WriteRuntimeContext {
            cwd: &dir,
            env: &env,
            offline: false,
            runtime: &rt,
            http_transport: &auth_only_http,
            tidas_runner: &tidas_alloc,
        };
        assert!(
            dispatch_dataset_write_http(
                &wctx_alloc,
                "tok",
                "process",
                "create",
                ACTOR_ID,
                "01.00.000",
                Some(&min_proc),
                None,
                None,
                None,
                &mut bd_ok,
            )
            .is_err()
        );
        // Also cover SyncMockTidas schema_fail + validate_schema
        let tidas_sf = SyncMockTidas::new("schema_fail");
        let _ = tidas_sf.run_with_stdin(
            "",
            &[],
            &dir,
            &env,
            br#"{"operation":"validate_document_bundle"}"#,
        );
        let _ = tidas_ok.run_with_stdin(
            "",
            &[],
            &dir,
            &env,
            br#"{"operation":"validate_schema","items":[{}]}"#,
        );

        // 4. verify_dispatch_token_actor errors (session fail + fetch_current_user fail)
        let mut tok = "old".to_string();
        assert!(verify_dispatch_token_actor(&rt, &err_http, &mut tok, ACTOR_ID, false).is_err());
        let auth_then_err_cnt = std::sync::Arc::new(Mutex::new(0usize));
        let cnt_c = auth_then_err_cnt.clone();
        let auth_then_err = FnHttp(Box::new(move |_, _, _, _| {
            let mut n = cnt_c.lock().unwrap();
            *n += 1;
            if *n == 1 {
                json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                )
            } else {
                Err(AppError::cli("NET", "user fail", 1))
            }
        }));
        assert!(
            verify_dispatch_token_actor(&rt, &auth_then_err, &mut tok, ACTOR_ID, false).is_err()
        );

        // 5. apply_dataset_write_action remaining ? & edge branches:
        //    - missing version/requestId/expectedActor/expectedEnvironment
        //    - bad content shape
        //    - non-create UUID (version nibble 0)
        //    - bad identityPreflight parse
        //    - bad env / session fail / fetch_current_user fail
        //    - lookup error inside preflight
        //    - identity admission fresh fail inside preflight
        //    - journal read error inside with_mutation_journal
        //    - command_result_from_value non-object inside rejected replay (already covered; cover unknown with matched readback + non-object error)
        //    - verify_dispatch_token_actor failure inside apply_dataset_write_action
        //    - process create with non-empty qualified_flow_docs
        //    - persist_record("dispatched") failure before dispatch
        let cid = "11111111-1111-4111-8111-111111111111";
        let cdoc = contact_doc(cid, "01.00.000", "C");
        for missing_req in [
            json!({"id": cid}),
            json!({"id": cid, "version": "01.00.000"}),
            json!({"id": cid, "version": "01.00.000", "requestId": "r"}),
            json!({"id": cid, "version": "01.00.000", "requestId": "r", "expectedActor": ACTOR_ID}),
            json!({"id": cid, "version": "01.00.000", "requestId": "r", "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": 1}),
            json!({"id": "11111111-1111-0111-8111-111111111111", "version": "01.00.000", "requestId": "r", "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": contact_doc("11111111-1111-0111-8111-111111111111", "01.00.000", "C")}),
            json!({"id": cid, "version": "01.00.000", "requestId": "r", "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": flow_doc(cid, "01.00.000", "F", false), "identityPreflight": 1}),
        ] {
            let dt = if missing_req.get("identityPreflight").is_some() {
                "flow"
            } else {
                "contact"
            };
            assert!(
                apply_dataset_write_action(
                    dt,
                    "create",
                    missing_req.as_object().unwrap(),
                    true,
                    false,
                    &dir,
                    &env,
                    false,
                    &tidas_ok,
                    &auth_only_http,
                    &now_fn,
                )
                .is_err()
            );
        }
        let valid_creq = json!({
            "id": cid, "version": "01.00.000", "requestId": "r-env",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
        });
        assert!(
            apply_dataset_write_action(
                "contact",
                "create",
                valid_creq.as_object().unwrap(),
                true,
                false,
                &dir,
                &bad_env,
                false,
                &tidas_ok,
                &auth_only_http,
                &now_fn
            )
            .is_err()
        );
        assert!(
            apply_dataset_write_action(
                "contact",
                "create",
                valid_creq.as_object().unwrap(),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas_ok,
                &err_http,
                &now_fn
            )
            .is_err()
        );
        // Session ok then fetch_current_user fails
        let s1_cnt = std::sync::Arc::new(Mutex::new(0usize));
        let s1_c = s1_cnt.clone();
        let s1_http = FnHttp(Box::new(move |_, _, _, _| {
            let mut n = s1_c.lock().unwrap();
            *n += 1;
            if *n == 1 {
                json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                )
            } else {
                Err(AppError::cli("NET", "user fail", 1))
            }
        }));
        assert!(
            apply_dataset_write_action(
                "contact",
                "create",
                valid_creq.as_object().unwrap(),
                true,
                false,
                &dir,
                &env,
                false,
                &tidas_ok,
                &s1_http,
                &now_fn
            )
            .is_err()
        );
        // Lookup fails during preflight
        let lk_fail_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("modified_at") {
                return Err(AppError::cli("LK_FAIL", "lookup err", 1));
            }
            json_resp(200, json!([]))
        }));
        let r_lk = apply_dataset_write_action(
            "contact",
            "create",
            valid_creq.as_object().unwrap(),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &lk_fail_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_lk.status, "failed");
        // Identity admission expires right after verify_identity_admission_for_create inside run_preflight
        let fid_sw = "11111111-1111-4111-8111-0000000000aa";
        let fdoc_sw = flow_doc(fid_sw, "01.00.000", "SwFlow", false);
        let pf_sw = crate::identity::build_identity_preflight(
            "flow",
            json!({
                "target": fdoc_sw, "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN,
                "candidates": [], "searchCoverage": {
                    "scope": "combined", "queries": ["SwFlow"], "returned": 0, "total": 0,
                    "truncated": false, "candidateBudget": 10, "sufficientForAdmission": true, "unsearchedNote": "top 10"
                },
                "issuedAt": "2026-04-01T11:55:00.000Z", "freshnessWindowSeconds": 600
            }).as_object().unwrap(),
            "2026-04-01T12:00:00.000Z",
        ).unwrap();
        let pf_sw_req = json!({
            "id": fid_sw, "version": "01.00.000", "requestId": "r-pf-exp",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": fdoc_sw,
            "identityPreflight": pf_sw
        });
        let sw_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/rest/v1/flowproperties") {
                return json_resp(
                    200,
                    json!([{"id": "93a60a56-a3c8-11da-a746-0800200b9a66", "version": "01.00.000", "state_code": 100}]),
                );
            }
            json_resp(200, json!([]))
        }));
        let t_cell = std::cell::Cell::new(0usize);
        let tick1 = || {
            let n = t_cell.get();
            t_cell.set(n + 1);
            if n == 0 {
                "2026-04-01T12:00:00.000Z".to_string()
            } else {
                "2027-01-01T00:00:00.000Z".to_string()
            }
        };
        let r_exp1 = apply_dataset_write_action(
            "flow",
            "create",
            pf_sw_req.as_object().unwrap(),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &sw_http,
            &tick1,
        )
        .unwrap();
        assert_eq!(
            r_exp1.error.as_ref().unwrap().code,
            "IDENTITY_VERDICT_EXPIRED"
        );

        // Trigger verify_dispatch_token_actor failure inside apply_dataset_write_action (L1921-1930)
        let vdt_cnt = std::sync::Arc::new(Mutex::new(0usize));
        let vdt_c = vdt_cnt.clone();
        let vdt_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                let mut n = vdt_c.lock().unwrap();
                *n += 1;
                if *n >= 4 {
                    return Err(AppError::cli("SESSION_GONE", "gone", 1));
                }
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            json_resp(200, json!([]))
        }));
        let r_vdt = apply_dataset_write_action(
            "contact",
            "create",
            valid_creq.as_object().unwrap(),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &vdt_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_vdt.status, "failed");

        // Trigger persist_record("dispatched") failure before dispatch (L1980-1981) & journal store.read()? error (L1777)
        let j_ops = home_state_operations_dir(&env, "dataset-operations");
        create_private_dir(&j_ops).unwrap();
        let corrupt_req = json!({
            "id": cid, "version": "01.00.000", "requestId": "r-corrupt-j",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
        });
        let corrupt_path = j_ops.join(format!(
            "{}.json",
            content_digest(&Value::String("r-corrupt-j".to_string()))
        ));
        write_private_file_atomic(&corrupt_path, "{", true).unwrap();
        assert!(
            apply_dataset_write_action(
                "contact",
                "create",
                corrupt_req.as_object().unwrap(),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas_ok,
                &sw_http,
                &now_fn
            )
            .is_err()
        );
        let _ = fs::remove_file(&corrupt_path);
        // Trigger persist_record("dispatched") failure via read-only j_ops right before dispatch
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let pre_j_cnt = std::sync::Arc::new(Mutex::new(0usize));
            let pre_j_c = pre_j_cnt.clone();
            let j_ops_c = j_ops.clone();
            let pre_j_http = FnHttp(Box::new(move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    let mut n = pre_j_c.lock().unwrap();
                    *n += 1;
                    if *n == 4 {
                        fs::set_permissions(&j_ops_c, fs::Permissions::from_mode(0o500)).unwrap();
                    }
                    return json_resp(
                        200,
                        json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                    );
                }
                json_resp(200, json!([]))
            }));
            let req_pd = json!({
                "id": cid, "version": "01.00.000", "requestId": "r-predisp-jfail",
                "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
            });
            let r_pd = apply_dataset_write_action(
                "contact",
                "create",
                req_pd.as_object().unwrap(),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas_ok,
                &pre_j_http,
                &now_fn,
            )
            .unwrap();
            let _ = fs::set_permissions(&j_ops, fs::Permissions::from_mode(0o700));
            assert_eq!(r_pd.status, "failed");
        }
        // Trigger L1828 (dispatched record with missing readback where current row exists on lookup)
        let disp_cur_req = json!({
            "id": cid, "version": "01.00.000", "requestId": "r-disp-cur",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
        });
        let mut bo = Map::new();
        bo.insert("action".to_string(), json!("create"));
        bo.insert("type".to_string(), json!("contact"));
        bo.insert("request".to_string(), disp_cur_req.clone());
        bo.insert("actor".to_string(), json!(ACTOR_ID));
        bo.insert("environment".to_string(), json!(ENV_ORIGIN));
        let b_dc = content_digest(&Value::Object(bo));
        let dc_path = j_ops.join(format!(
            "{}.json",
            content_digest(&Value::String("r-disp-cur".to_string()))
        ));
        write_private_file_atomic(
            &dc_path,
            &json!({
                "requestId": "r-disp-cur", "type": "contact", "action": "create",
                "id": cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": b_dc, "intentBinding": "x", "state": "dispatched", "evidence": {}
            })
            .to_string(),
            true,
        )
        .unwrap();
        let cdoc_c = cdoc.clone();
        let dc_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            json_resp(
                200,
                json!([{"id": cid, "version": "01.00.000", "user_id": ACTOR_ID, "state_code": 0, "json": cdoc_c}]),
            )
        }));
        let r_dc = apply_dataset_write_action(
            "contact",
            "create",
            disp_cur_req.as_object().unwrap(),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &dc_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_dc.status, "unknown");
        let _ = fs::remove_file(&dc_path);

        // Trigger L1935-1940: process create with non-empty qualified_flow_docs
        let full_proc: Value =
            serde_json::from_str(include_str!("../test/fixtures/cli-business/process.json"))
                .unwrap();
        let proc_id =
            full_proc["processDataSet"]["processInformation"]["dataSetInformation"]["common:UUID"]
                .as_str()
                .unwrap()
                .to_string();
        let proc_ver = full_proc["processDataSet"]["administrativeInformation"]["publicationAndOwnership"]["common:dataSetVersion"]
            .as_str()
            .unwrap()
            .to_string();
        const PF_FLOW_ID: &str = "22222222-2222-4222-8222-222222222222";
        let pf_flow_doc = flow_doc(PF_FLOW_ID, "01.00.000", "Fixture reference product", false);
        let fp_doc = json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": "93a60a56-a3c8-11da-a746-0800200b9a66" },
                    "quantitativeReference": {
                        "referenceToReferenceUnitGroup": {
                            "@type": "unit group data set",
                            "@refObjectId": "93a60a56-a3c8-22da-a746-0800200c9a66",
                            "@version": "01.00.000"
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let ug_doc = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": {
                    "dataSetInformation": { "common:UUID": "93a60a56-a3c8-22da-a746-0800200c9a66" },
                    "quantitativeReference": { "referenceToReferenceUnit": "0" }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "units": { "unit": [{ "@dataSetInternalID": "0", "name": "kg", "meanValue": "1.0" }] }
            }
        });
        struct ProcFlowTidas;
        impl TidasRunner for ProcFlowTidas {
            fn run(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("U", "u", 1))
            }
            fn run_with_stdin(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
                stdin: &[u8],
            ) -> Result<TidasProcessOutput, AppError> {
                let req: Value = serde_json::from_slice(stdin).unwrap();
                let op = req["operation"].as_str().unwrap_or("");
                let analysis = match op {
                    "process_flow_references" => {
                        let empty_flows =
                            req["flowDocuments"].as_array().is_some_and(Vec::is_empty);
                        if empty_flows {
                            json!({
                                "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                                "operation": "process_flow_references",
                                "result": {
                                    "complete": false,
                                    "coverage": [{ "status": "unresolved", "uuid": PF_FLOW_ID, "version": "01.00.000", "path": "p" }],
                                    "validationIssues": []
                                }
                            })
                        } else {
                            json!({
                                "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                                "operation": "process_flow_references",
                                "result": { "complete": true, "coverage": [], "validationIssues": [] }
                            })
                        }
                    }
                    "validate_schema" => json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "validate_schema",
                        "results": [{ "ok": true, "issues": [] }]
                    }),
                    "process_semantics" => json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "process_semantics",
                        "result": { "complete": true, "valid": true, "validationIssues": [] }
                    }),
                    _ => json!({
                        "protocol": DOCUMENT_ANALYSIS_PROTOCOL,
                        "operation": "validate_document_bundle",
                        "results": [{
                            "schema": { "ok": true, "issues": [] },
                            "processSemantics": { "complete": true, "valid": true, "validationIssues": [] },
                            "processFlowReferences": { "complete": true, "coverage": [], "validationIssues": [] }
                        }]
                    }),
                };
                Ok(TidasProcessOutput {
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
                })
            }
        }
        assert!(ProcFlowTidas.run("", &[], &dir, &env).is_err());
        let pf_flow_doc_c = pf_flow_doc.clone();
        let full_proc_c = full_proc.clone();
        let proc_id_c = proc_id.clone();
        let proc_ver_c = proc_ver.clone();
        let p_posted = std::sync::Arc::new(Mutex::new(false));
        let p_posted_c = p_posted.clone();
        let p_live_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/functions/v1/app_dataset_create") {
                *p_posted_c.lock().unwrap() = true;
                return json_resp(200, json!({"ok": true}));
            }
            let parsed = url::Url::parse(url).unwrap();
            let id_eq = parsed
                .query_pairs()
                .find(|(k, _)| k == "id")
                .map(|(_, v)| v.trim_start_matches("eq.").to_string())
                .unwrap_or_default();
            let ver_eq = parsed
                .query_pairs()
                .find(|(k, _)| k == "version")
                .map(|(_, v)| v.trim_start_matches("eq.").to_string())
                .unwrap_or_else(|| "01.00.000".to_string());
            if url.contains("/rest/v1/flows") && id_eq == PF_FLOW_ID {
                return json_resp(
                    200,
                    json!([{"id": PF_FLOW_ID, "version": "01.00.000", "state_code": 100, "json": pf_flow_doc_c, "json_ordered": pf_flow_doc_c}]),
                );
            }
            let _ = (&fp_doc, &ug_doc);
            if url.contains("/rest/v1/processes") && id_eq == proc_id_c {
                if *p_posted_c.lock().unwrap() {
                    return json_resp(
                        200,
                        json!([{"id": proc_id_c, "version": proc_ver_c, "user_id": ACTOR_ID, "state_code": 0, "json": full_proc_c}]),
                    );
                }
                return json_resp(200, json!([]));
            }
            json_resp(
                200,
                json!([{"id": id_eq, "version": ver_eq, "state_code": 100}]),
            )
        }));
        let proc_req = json!({
            "id": proc_id, "version": proc_ver, "requestId": "r-proc-live",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": full_proc
        });
        let r_proc = apply_dataset_write_action(
            "process",
            "create",
            proc_req.as_object().unwrap(),
            false,
            false,
            &dir,
            &env,
            false,
            &ProcFlowTidas,
            &p_live_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(
            r_proc.outcome, "dataset_written",
            "r_proc={:?}",
            r_proc.error
        );

        // 6. source upload-attachments remaining error paths (bad content, missing name/path, bad env, session fail, non-obj ref)
        let mut ru = CommandResult::new("dataset source upload-attachments");
        assert!(
            apply_dataset_source_upload_attachments_action(
                json!({}).as_object().unwrap(),
                "r.json",
                true,
                &dir,
                &env,
                false,
                &err_http,
                &mut ru
            )
            .is_err()
        );
        for bad_att in [
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": [{"name": "", "path": "a", "size": 1, "sha256": "a".repeat(64)}]}),
            json!({"content": {"sourceDataSet": {}}, "bucket": "b", "attachments": [{"name": "a.pdf", "path": "", "size": 1, "sha256": "a".repeat(64)}]}),
        ] {
            assert!(
                apply_dataset_source_upload_attachments_action(
                    bad_att.as_object().unwrap(),
                    dir.join("r.json").to_str().unwrap(),
                    true,
                    &dir,
                    &env,
                    false,
                    &err_http,
                    &mut ru
                )
                .is_err()
            );
        }
        let af2 = dir.join("x.pdf");
        fs::write(&af2, b"x").unwrap();
        let xsha = sha256_hex(b"x");
        let valid_u2 = json!({
            "content": {"sourceDataSet": {"sourceInformation": {"dataSetInformation": {"common:UUID": cid, "referenceToDigitalFile": [{"@uri": "x.pdf"}, 42]}}}},
            "bucket": "external_docs",
            "attachments": [{"name": "x.pdf", "path": "x.pdf", "size": 1, "sha256": xsha}]
        });
        assert!(
            apply_dataset_source_upload_attachments_action(
                valid_u2.as_object().unwrap(),
                dir.join("r.json").to_str().unwrap(),
                true,
                &dir,
                &bad_env,
                false,
                &err_http,
                &mut ru
            )
            .is_err()
        );
        assert!(
            apply_dataset_source_upload_attachments_action(
                valid_u2.as_object().unwrap(),
                dir.join("r.json").to_str().unwrap(),
                false,
                &dir,
                &env,
                false,
                &err_http,
                &mut ru
            )
            .is_err()
        );

        // 7. BatchCheckpointEntry::from_json missing/non-string field branches + WAL error + normalize/command ? branches
        assert!(BatchCheckpointEntry::from_json(&json!(1)).is_none());
        let base_cp_obj = json!({
            "operationId": "o", "operationSha256": "a", "type": "contact",
            "operation": "create", "id": cid, "version": "01.00.000", "status": "succeeded", "updatedAt": "t"
        });
        for k in [
            "operationId",
            "operationSha256",
            "type",
            "operation",
            "id",
            "version",
            "status",
            "updatedAt",
        ] {
            let mut m = base_cp_obj.clone();
            m.as_object_mut().unwrap().shift_remove(k);
            assert!(BatchCheckpointEntry::from_json(&m).is_none());
            let mut m2 = base_cp_obj.clone();
            m2[k] = json!(123);
            assert!(BatchCheckpointEntry::from_json(&m2).is_none());
        }
        // Corrupt WAL under valid JSON checkpoint + world-readable WAL
        let cp_w = dir.join("cp-w.json");
        fs::write(&cp_w, json!({"entries": {}}).to_string()).unwrap();
        let wal_w = wal_path_for_json_checkpoint(&cp_w);
        fs::write(&wal_w, "not-json\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cp_w, fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(&wal_w, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_checkpoint_file(&cp_w).is_err());
            fs::set_permissions(&wal_w, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(read_checkpoint_file(&cp_w).is_err());
        }
        // append_jsonl_checkpoint_entry opts.open failure on 0o400 private file
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_file = dir.join("ro-cp.jsonl");
            fs::write(&ro_file, "").unwrap();
            fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o400)).unwrap();
            let dcp = BatchCheckpointEntry {
                operation_id: "o".to_string(),
                operation_sha256: "a".repeat(64),
                dataset_type: "contact".to_string(),
                operation: "delete".to_string(),
                id: cid.to_string(),
                version: "01.00.000".to_string(),
                status: "failed".to_string(),
                readback_verified: None,
                error_code: None,
                updated_at: "t".to_string(),
            };
            assert!(append_jsonl_checkpoint_entry(&ro_file, &dcp).is_err());
            // Also trigger cp_write_err inside run_dataset_batch_apply_command!
            let del_m = dir.join("del1.json");
            fs::write(&del_m, json!({"operations": [{"operationId": "d1", "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000"}]}).to_string()).unwrap();
            assert_eq!(
                run_dataset_batch_apply_command(
                    &s_args(&[
                        "--manifest",
                        del_m.to_str().unwrap(),
                        "--checkpoint",
                        ro_file.to_str().unwrap(),
                        "--json"
                    ]),
                    &dir,
                    &env,
                    false,
                    None,
                    &auth_only_http,
                    &tidas_ok,
                )
                .exit_code,
                1
            );
            fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // normalize_batch_operations remaining ? branches
        for bad_op in [
            json!({"type": "contact", "operation": "create", "id": cid, "version": "01.00.000", "content": cdoc, "identityVerdict": {}}),
            json!({"type": "contact", "operation": "create", "id": cid, "version": "01.00.000", "input": "missing.json"}),
            json!({"type": "contact", "operation": "create", "id": cid, "version": "01.00.000", "content": {}}),
            json!({"type": "contact", "operation": "save", "id": cid, "version": "01.00.000", "content": cdoc, "expectedJsonOrderedPath": "missing.json"}),
            json!({"type": "contact", "operation": "create", "id": "not-a-uuid", "version": "01.00.000", "content": contact_doc("not-a-uuid", "01.00.000", "C")}),
        ] {
            assert!(normalize_batch_operations(&[bad_op], true, &dir).is_err());
        }
        // execute_batch_pool cv.wait contention on identical resource_key
        let same_res_ops = vec![
            NormalizedBatchOp {
                index: 0,
                operation_id: "r1".to_string(),
                operation_sha256: "a".repeat(64),
                dataset_type: "contact".to_string(),
                operation: "delete".to_string(),
                id: cid.to_string(),
                version: "01.00.000".to_string(),
                content: None,
                expected_json_ordered: None,
                extra_data: None,
                verify_readback: false,
                resource_key: "same".to_string(),
            },
            NormalizedBatchOp {
                index: 1,
                operation_id: "r2".to_string(),
                operation_sha256: "b".repeat(64),
                dataset_type: "contact".to_string(),
                operation: "delete".to_string(),
                id: cid.to_string(),
                version: "01.00.000".to_string(),
                content: None,
                expected_json_ordered: None,
                extra_data: None,
                verify_readback: false,
                resource_key: "same".to_string(),
            },
        ];
        execute_batch_pool(same_res_ops, 2, &|_| {
            std::thread::sleep(std::time::Duration::from_millis(15));
            Ok(())
        })
        .unwrap();

        // batch-apply CLI arg errors (--force without --output, empty --checkpoint, empty --output, --output == --manifest, --output == --checkpoint)
        let ok_m = dir.join("ok-m.json");
        fs::write(&ok_m, json!({"operations": [{"operationId": "d1", "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000"}]}).to_string()).unwrap();
        let cp_dummy = dir.join("cp-d.json");
        for bad_cli in [
            vec!["--manifest", ok_m.to_str().unwrap(), "--force", "--json"],
            vec![
                "--manifest",
                ok_m.to_str().unwrap(),
                "--checkpoint",
                " ",
                "--json",
            ],
            vec![
                "--manifest",
                ok_m.to_str().unwrap(),
                "--output",
                " ",
                "--json",
            ],
            vec![
                "--manifest",
                ok_m.to_str().unwrap(),
                "--output",
                ok_m.to_str().unwrap(),
                "--json",
            ],
            vec![
                "--manifest",
                ok_m.to_str().unwrap(),
                "--checkpoint",
                cp_dummy.to_str().unwrap(),
                "--output",
                cp_dummy.to_str().unwrap(),
                "--json",
            ],
        ] {
            assert_eq!(
                run_dataset_batch_apply_command(
                    &s_args(&bad_cli),
                    &dir,
                    &env,
                    false,
                    None,
                    &auth_only_http,
                    &tidas_ok
                )
                .exit_code,
                2
            );
        }
        // batch-apply bad env + session fail + all-failed (status="failed", template="command-failed")
        // + model save CAS safe-code read error + model bad ack (DispatchError::App with is_input=true)
        // + dispatched checkpoint without errorCode (hits unwrap_or_else "WRITE_OUTCOME_UNKNOWN")
        // + checkpoint lock timeout (STATE_LOCK_TIMEOUT)
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--manifest", ok_m.to_str().unwrap(), "--json"]),
                &dir,
                &bad_env,
                false,
                None,
                &auth_only_http,
                &tidas_ok
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_dataset_batch_apply_command(
                &s_args(&["--manifest", ok_m.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                None,
                &err_http,
                &tidas_ok
            )
            .exit_code,
            1
        );
        let all_fail_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/rest/v1/lifecyclemodels") {
                return json_resp(500, json!({}));
            }
            if url.contains("/functions/v1/save_lifecycle_model_bundle") {
                return json_resp(200, json!({"ok": true, "modelId": "wrong"}));
            }
            json_resp(403, json!({"ok": false, "code": "FORBIDDEN"}))
        }));
        let all_fail_res = run_dataset_batch_apply_command(
            &s_args(&["--manifest", ok_m.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            None,
            &all_fail_http,
            &tidas_ok,
        );
        assert_eq!(all_fail_res.exit_code, 1);
        assert!(all_fail_res.stdout.contains("\"status\":\"failed\""));
        // Model CAS read error (DATASET_READ_FAILED safe code) + model create bad ack (MODEL_RESPONSE_INVALID is_input=true)
        let m_err_m = dir.join("m-err.json");
        let m_doc_s = model_doc(cid, "01.00.000");
        fs::write(&m_err_m, json!({"operations": [
            {"operationId": "ms1", "type": "model", "operation": "save", "id": cid, "version": "01.00.000", "content": m_doc_s, "expectedJsonOrdered": m_doc_s},
            {"operationId": "mc1", "type": "model", "operation": "create", "id": "22222222-2222-4222-8222-222222222222", "version": "01.00.000", "content": model_doc("22222222-2222-4222-8222-222222222222", "01.00.000")}
        ]}).to_string()).unwrap();
        let _ = run_dataset_batch_apply_command(
            &s_args(&["--manifest", m_err_m.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            None,
            &all_fail_http,
            &tidas_ok,
        );
        // Dispatched checkpoint without errorCode -> hits unwrap_or_else("WRITE_OUTCOME_UNKNOWN") for both op & sibling
        let disp_cp = dir.join("disp-cp.jsonl");
        let disp_m = dir.join("disp-m.json");
        let disp_ops = json!({"operations": [
            {"operationId": "u1", "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000"},
            {"operationId": "u2", "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000"}
        ]});
        fs::write(&disp_m, disp_ops.to_string()).unwrap();
        let norm_disp =
            normalize_batch_operations(disp_ops["operations"].as_array().unwrap(), false, &dir)
                .unwrap();
        fs::write(
            &disp_cp,
            format!(
                "{}\n",
                json!({
                    "operationId": "u1", "operationSha256": norm_disp[0].operation_sha256,
                    "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000",
                    "status": "dispatched", "updatedAt": "2026-01-01T00:00:00Z"
                })
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&disp_cp, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let r_du = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                disp_m.to_str().unwrap(),
                "--checkpoint",
                disp_cp.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &auth_only_http,
            &tidas_ok,
        );
        assert!(r_du.stdout.contains("WRITE_OUTCOME_UNKNOWN"));

        // 8. Admin remaining ? branches: bad env, session fail, transport fail on POST
        let emb = dir.join("emb2.json");
        fs::write(&emb, r#"{"jobs":[]}"#).unwrap();
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", emb.to_str().unwrap()]),
                &dir,
                &bad_env,
                false,
                &err_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", emb.to_str().unwrap()]),
                &dir,
                &env,
                false,
                &err_http
            )
            .exit_code,
            1
        );
        let adm_post_err = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            Err(AppError::cli("NET", "post fail", 1))
        }));
        assert_eq!(
            run_admin_command(
                &s_args(&["embedding-run", "--input", emb.to_str().unwrap()]),
                &dir,
                &env,
                false,
                &adm_post_err
            )
            .exit_code,
            1
        );

        // 9. Cover the last 17 micro-branches for 100.00% Regions / Functions / Lines:
        //  - apply_dataset_mutation_continuation with status="unknown" and NO data.subject (L1128)
        let mut no_subj = CommandResult::new("dataset flow create");
        no_subj.status = "unknown".to_string();
        apply_dataset_mutation_continuation(&mut no_subj);
        //  - command_result_from_value with non-object array entries (L1207/1225/1243)
        let _ = command_result_from_value(&json!({
            "artifacts": [1], "warnings": [1], "nextActions": [1]
        }))
        .unwrap();
        //  - apply_preflight_failure with partialSearchDisclosed:true & searchCoverage:null (require_identity_verdict without preflight)
        //    AND details without partialSearchDisclosed (REFERENCE_CHECK_FAILED) (L1557/1561)
        let r_no_pf = apply_dataset_write_action(
            "flow",
            "create",
            json!({
                "id": fid_sw, "version": "01.00.000", "requestId": "r-no-pf-req",
                "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": fdoc_sw
            })
            .as_object()
            .unwrap(),
            true,
            true,
            &dir,
            &env,
            false,
            &tidas_ok,
            &sw_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(
            r_no_pf.error.as_ref().unwrap().code,
            "IDENTITY_VERDICT_REQUIRED"
        );
        let r_ref_fail = apply_dataset_write_action(
            "flow",
            "create",
            json!({
                "id": fid_sw, "version": "01.00.000", "requestId": "r-ref-fail",
                "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": fdoc_sw
            })
            .as_object()
            .unwrap(),
            true,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &auth_only_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(
            r_ref_fail.error.as_ref().unwrap().code,
            "REFERENCE_CHECK_FAILED"
        );
        //  - rejected journal with non-object "response": 123 (L1794)
        let rej_bad_req = json!({
            "id": cid, "version": "01.00.000", "requestId": "r-rej-bad-resp",
            "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
        });
        let mut rbo = Map::new();
        rbo.insert("action".to_string(), json!("create"));
        rbo.insert("type".to_string(), json!("contact"));
        rbo.insert("request".to_string(), rej_bad_req.clone());
        rbo.insert("actor".to_string(), json!(ACTOR_ID));
        rbo.insert("environment".to_string(), json!(ENV_ORIGIN));
        let rb_dig = content_digest(&Value::Object(rbo));
        let rbr_path = j_ops.join(format!(
            "{}.json",
            content_digest(&Value::String("r-rej-bad-resp".to_string()))
        ));
        write_private_file_atomic(
            &rbr_path,
            &json!({
                "requestId": "r-rej-bad-resp", "type": "contact", "action": "create",
                "id": cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": rb_dig, "intentBinding": "i", "state": "rejected", "response": 123
            })
            .to_string(),
            true,
        )
        .unwrap();
        assert!(
            apply_dataset_write_action(
                "contact",
                "create",
                rej_bad_req.as_object().unwrap(),
                false,
                false,
                &dir,
                &env,
                false,
                &tidas_ok,
                &sw_http,
                &now_fn
            )
            .is_err()
        );
        let _ = fs::remove_file(&rbr_path);
        //  - find_target_record with same_intent=false and identityAdmission (L1852)
        let diff_intent_path = j_ops.join(format!(
            "{}.json",
            content_digest(&Value::String("r-orig-diff-int".to_string()))
        ));
        write_private_file_atomic(
            &diff_intent_path,
            &json!({
                "requestId": "r-orig-diff-int", "type": "contact", "action": "create",
                "id": cid, "version": "01.00.000", "actor": ACTOR_ID, "environment": ENV_ORIGIN,
                "binding": "other", "intentBinding": "different-intent", "state": "unknown",
                "identityAdmission": { "status": "admitted" }, "evidence": {}
            })
            .to_string(),
            true,
        )
        .unwrap();
        let r_diff_int = apply_dataset_write_action(
            "contact",
            "create",
            json!({
                "id": cid, "version": "01.00.000", "requestId": "r-new-diff-int",
                "expectedActor": ACTOR_ID, "expectedEnvironment": ENV_ORIGIN, "content": cdoc
            })
            .as_object()
            .unwrap(),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &sw_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(r_diff_int.status, "unknown");
        let _ = fs::remove_file(&diff_intent_path);
        //  - source upload-attachments with already-rewritten URI "../external_docs/x.pdf" (L2416)
        let already_rew = json!({
            "content": {"sourceDataSet": {"sourceInformation": {"dataSetInformation": {"common:UUID": cid, "referenceToDigitalFile": {"@uri": "../external_docs/x.pdf"}}}}},
            "bucket": "external_docs",
            "attachments": [{"name": "x.pdf", "path": "x.pdf", "size": 1, "sha256": xsha}]
        });
        assert!(
            apply_dataset_source_upload_attachments_action(
                already_rew.as_object().unwrap(),
                dir.join("r.json").to_str().unwrap(),
                true,
                &dir,
                &env,
                false,
                &err_http,
                &mut ru
            )
            .is_ok()
        );
        //  - empty JSON checkpoint + empty WAL file (L3036/3044) & append_jsonl_checkpoint_entry bare filename + create_private_dir err (L3057/3058)
        let empty_cp = dir.join("empty-cp.json");
        let empty_wal = wal_path_for_json_checkpoint(&empty_cp);
        fs::write(&empty_cp, "   ").unwrap();
        fs::write(&empty_wal, "   ").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&empty_cp, fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(&empty_wal, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(read_checkpoint_file(&empty_cp).unwrap().is_empty());
        let bare_cp_entry = BatchCheckpointEntry {
            operation_id: "b".to_string(),
            operation_sha256: "a".repeat(64),
            dataset_type: "contact".to_string(),
            operation: "delete".to_string(),
            id: cid.to_string(),
            version: "01.00.000".to_string(),
            status: "failed".to_string(),
            readback_verified: None,
            error_code: None,
            updated_at: "t".to_string(),
        };
        assert!(
            append_jsonl_checkpoint_entry(
                &dir.join("tidas-stub").join("child.jsonl"),
                &bare_cp_entry
            )
            .is_err()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_parent = dir.join("ro-parent");
            fs::create_dir_all(&ro_parent).unwrap();
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(
                append_jsonl_checkpoint_entry(
                    &ro_parent.join("new-sub/child.jsonl"),
                    &bare_cp_entry
                )
                .is_err()
            );
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let saved_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let bare_res = append_jsonl_checkpoint_entry(Path::new("bare-cp.jsonl"), &bare_cp_entry);
        std::env::set_current_dir(&saved_cwd).unwrap();
        assert!(bare_res.is_ok());
        //  - normalize_batch_operations: verifyReadback:false with default_readback=false (L3160), missing id/version on delete (L3269-3274)
        assert!(normalize_batch_operations(&[json!({"type": "contact", "operation": "delete", "id": cid, "version": "01.00.000", "verifyReadback": false})], false, &dir).is_ok());
        assert!(
            normalize_batch_operations(
                &[json!({"type": "contact", "operation": "delete"})],
                false,
                &dir
            )
            .is_err()
        );
        //  - batch-apply: external dispatched checkpoint without errorCode (L3545), prior failed checkpoint retried (L3589),
        //    --output failure when status != "completed" (L4007), and flush_json_checkpoint error (L3870)
        let ext_cp = dir.join("ext-cp.jsonl");
        let ext_m = dir.join("ext-m.json");
        let ext_ops = json!({"operations": [
            {"operationId": "retry-me", "type": "contact", "operation": "delete", "id": "55555555-5555-4555-8555-555555555555", "version": "01.00.000"},
            {"operationId": "blk-me", "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000"}
        ]});
        fs::write(&ext_m, ext_ops.to_string()).unwrap();
        let norm_ext =
            normalize_batch_operations(ext_ops["operations"].as_array().unwrap(), false, &dir)
                .unwrap();
        fs::write(
            &ext_cp,
            format!(
                "{}\n{}\n",
                json!({"operationId": "external-op", "operationSha256": "a".repeat(64), "type": "contact", "operation": "delete", "id": cid, "version": "01.00.000", "status": "dispatched", "updatedAt": "t"}),
                json!({"operationId": "retry-me", "operationSha256": norm_ext[0].operation_sha256, "type": "contact", "operation": "delete", "id": "55555555-5555-4555-8555-555555555555", "version": "01.00.000", "status": "failed", "updatedAt": "t"})
            ),
        ).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ext_cp, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let bad_out_dir = dir.join("out-is-dir");
        fs::create_dir_all(&bad_out_dir).unwrap();
        let r_ext = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                ext_m.to_str().unwrap(),
                "--checkpoint",
                ext_cp.to_str().unwrap(),
                "--output",
                bad_out_dir.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &all_fail_http,
            &tidas_ok,
        );
        assert!(r_ext.stdout.contains("OUTPUT_UNAVAILABLE"));
        //  - flush_json_checkpoint error via creating directory at json_cp path inside HTTP handler
        let flush_cp = dir.join("flush-cp.json");
        let flush_cp_c = flush_cp.clone();
        let flush_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            let _ = fs::create_dir_all(&flush_cp_c);
            json_resp(200, json!({"ok": true}))
        }));
        let r_fl_err = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                ok_m.to_str().unwrap(),
                "--checkpoint",
                flush_cp.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &flush_http,
            &tidas_ok,
        );
        assert_eq!(r_fl_err.exit_code, 1);
        //  - jsonl record_checkpoint error after dispatch succeeds (L3844)
        let rec_cp = dir.join("rec-cp.jsonl");
        let rec_cp_c = rec_cp.clone();
        let rec_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            let _ = fs::remove_file(&rec_cp_c);
            let _ = fs::create_dir_all(&rec_cp_c);
            json_resp(200, json!({"ok": true}))
        }));
        let r_rec_err = run_dataset_batch_apply_command(
            &s_args(&[
                "--manifest",
                ok_m.to_str().unwrap(),
                "--checkpoint",
                rec_cp.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            None,
            &rec_http,
            &tidas_ok,
        );
        assert_eq!(r_rec_err.exit_code, 2);
        assert!(r_rec_err.stdout.contains("BATCH_CHECKPOINT_UNSAFE"));
        //  - P1 #2: OAuth refresh during preflight must not overwrite verified_access_token;
        //    if the refreshed token belongs to another actor, verify_dispatch_token_actor rejects!
        let sw_dir = dir.join("p1-actor-switch");
        fs::create_dir_all(&sw_dir).unwrap();
        let sw_sess = sw_dir.join("session.json");
        let sw_client = "11111111-2222-4333-8444-555555555555";
        let sw_env = BTreeMap::from([
            ("HOME".to_string(), sw_dir.to_string_lossy().into_owned()),
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "sb_pub".to_string(),
            ),
            ("TIANGONG_LCA_AUTH_MODE".to_string(), "oauth".to_string()),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                sw_client.to_string(),
            ),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                sw_sess.to_string_lossy().into_owned(),
            ),
        ]);
        let sw_rt = require_supabase_rest_runtime(&sw_env, &sw_dir).unwrap();
        let (sw_pub_fp, sw_bind_fp) = crate::supabase_http::runtime_fingerprints(&sw_rt);
        crate::supabase_http::write_cached_session(
            &sw_sess,
            &crate::supabase_http::CachedSession {
                supabase_url: sw_rt.project_base_url.clone(),
                publishable_key_fingerprint: sw_pub_fp,
                auth_binding_fingerprint: sw_bind_fp,
                user_email: "a@b.c".to_string(),
                access_token: "tok-actor-a".to_string(),
                refresh_token: "rt-1".to_string(),
                expires_at: Some(
                    SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs() as i64
                        + 3600,
                ),
                granted_scopes: vec!["openid".to_string()],
                updated_at_utc: "2026-01-01T00:00:00.000Z".to_string(),
            },
        )
        .unwrap();
        let sw_urls = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let sw_urls_c = sw_urls.clone();
        let sw_http = FnHttp(Box::new(move |_, url, headers, _| {
            sw_urls_c.lock().unwrap().push(url.to_string());
            let auth = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            if url.contains("/auth/v1/user") {
                if auth == "Bearer tok-actor-a" {
                    return json_resp(
                        200,
                        json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                    );
                }
                return json_resp(
                    200,
                    json!({"id": "99999999-9999-4999-8999-999999999999", "role": "authenticated", "email": "b@b.c"}),
                );
            }
            if url.contains("/oauth/token") {
                return json_resp(
                    200,
                    json!({"access_token": "tok-actor-b", "refresh_token": "rt-2", "token_type": "bearer", "expires_in": 3600}),
                );
            }
            if url.contains("/oauth/userinfo") {
                return json_resp(
                    200,
                    json!({"sub": "99999999-9999-4999-8999-999999999999", "email": "b@b.c"}),
                );
            }
            if auth == "Bearer tok-actor-a" {
                return json_resp(401, json!({"message": "expired"}));
            }
            json_resp(200, json!([]))
        }));
        let sw_cid = "88888888-8888-4888-8888-888888888888";
        let sw_req = json!({
            "requestId": "req-sw-1",
            "id": sw_cid,
            "version": "01.00.000",
            "expectedEnvironment": "http://127.0.0.1:1",
            "expectedActor": ACTOR_ID,
            "content": {
                "contactDataSet": {
                    "contactInformation": {
                        "dataSetInformation": { "common:UUID": sw_cid }
                    },
                    "administrativeInformation": {
                        "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                    }
                }
            }
        });
        let sw_res = apply_dataset_write_action(
            "contact",
            "create",
            sw_req.as_object().unwrap(),
            false,
            false,
            &sw_dir,
            &sw_env,
            false,
            &tidas_ok,
            &sw_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(sw_res.status, "failed");
        assert_eq!(
            sw_res.error.as_ref().unwrap().code,
            "IDENTITY_BINDING_MISMATCH"
        );
        assert!(
            !sw_urls
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("/functions/v1/"))
        );

        //  - P1 #8: Numeric 1 vs 1.0 JSON representation matches in save preflight and readback
        let num_cid = "77777777-7777-4777-8777-777777777777";
        let num_before_int = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": { "common:UUID": num_cid, "val": 1 }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let num_before_flt = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": { "common:UUID": num_cid, "val": 1.0 }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let num_after_int = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": { "common:UUID": num_cid, "val": 2 }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let num_after_flt = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": { "common:UUID": num_cid, "val": 2.0 }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let num_saved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let num_saved_c = num_saved.clone();
        let num_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR_ID, "role": "authenticated", "email": "a@b.c"}),
                );
            }
            if url.contains("/rest/v1/contacts") {
                let doc = if num_saved_c.load(std::sync::atomic::Ordering::SeqCst) {
                    &num_after_flt
                } else {
                    &num_before_flt
                };
                return json_resp(
                    200,
                    json!([{"id": num_cid, "version": "01.00.000", "user_id": ACTOR_ID, "state_code": 0, "json": doc}]),
                );
            }
            num_saved_c.store(true, std::sync::atomic::Ordering::SeqCst);
            json_resp(200, json!({"ok": true}))
        }));
        let num_req = json!({
            "requestId": "req-num-1",
            "id": num_cid,
            "version": "01.00.000",
            "expectedEnvironment": rt.project_base_url,
            "expectedActor": ACTOR_ID,
            "expectedContent": num_before_int,
            "content": num_after_int,
        });
        let num_res = apply_dataset_write_action(
            "contact",
            "save",
            num_req.as_object().unwrap(),
            false,
            false,
            &dir,
            &env,
            false,
            &tidas_ok,
            &num_http,
            &now_fn,
        )
        .unwrap();
        assert_eq!(num_res.status, "completed");

        // Cover build_lifecyclemodel_result_group_plan error arm when explicit json_tg disagrees with mutations
        assert!(
            build_lifecyclemodel_result_group_plan(
                "11111111-1111-4111-8111-111111111111",
                "01.00.000",
                "create",
                &json!({"lifeCycleModelDataSet": {}}),
                json!({"submodels": "not-an-array"}).as_object().unwrap(),
                vec![],
                false,
            )
            .is_err()
        );

        //  - call now_fn and bd_ok so test closures aren't unused
        assert!(!now_fn().is_empty());
        assert!(bd_ok().is_ok());

        let _ = fs::remove_dir_all(&dir);
    }
}
