use crate::elementary_directions::collect_flow_reference_property_issues;
use crate::envelope::{
    AppError, format_utc_iso8601, parse_strict_iso_utc_ms, resolve_path, sha256_hex, sha256_json,
    stable_json_text, stringify_json, write_json_artifact,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, SupabaseAuthMode, SupabaseRestRuntime, assert_online,
    build_supabase_auth_headers, http_request_text, require_supabase_rest_runtime,
    resolve_user_session, with_state_file_lock,
};
use crate::tidas_exec::{TidasRunner, run_document_analysis};
use crate::validation::{
    assert_flow_reference_property_write_admission, assert_process_flow_name_write_admission,
};
use crate::{CliResult, NextAction, suggestion_next_actions};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const MAINTENANCE_MUTABLE_TABLES: &[&str] = &["contacts", "sources", "flows", "processes"];
const MAINTENANCE_SCAN_TABLES: &[&str] = &[
    "contacts",
    "sources",
    "flows",
    "processes",
    "lifecyclemodels",
    "unitgroups",
    "flowproperties",
];
const CLEAR_ACCOUNT_TABLES: &[&str] = &[
    "lifecyclemodels",
    "processes",
    "flows",
    "sources",
    "contacts",
];
const DERIVATIVE_REBUILD_COMPONENTS: &[&str] = &["extracted_md", "embedding_ft"];
const MAINTENANCE_OPERATIONS: &[&str] = &[
    "delete",
    "retire",
    "redo-import",
    "repair-references",
    "rebuild-derivatives",
];
const DEFAULT_PAGE_SIZE: usize = 1_000;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_ADAPTIVE_MIN_PAGE_SIZE: usize = 50;
const DEFAULT_MAX_ADAPTIVE_RETRIES: usize = 6;
const PARALLEL_DELETE_VISIBLE_PROCESS_PAGE_SIZE: usize = 250;
const GLOBAL_INBOUND_PROOF_MAX_AGE_MS: i64 = 30 * 60 * 1_000;
const AUDIT_SOURCE: &str = "tiangong-lca dataset maintenance apply";

fn render_maintenance_help() -> &'static str {
    "Usage:\n  tiangong-lca dataset maintenance plan|apply|verify|clear-account [options]\n\nReusable current-owner draft maintenance. Uses current-user RLS and platform dataset command paths. Planning writes maintenance-plan.json; apply is commit-only and requires exact plan/account confirmation; verify independently reads current state.\nSpecialized repair profiles are outside this CLI. Inspect each supported action with --help."
}

fn render_maintenance_plan_help() -> &'static str {
    "Usage:\n  tiangong-lca dataset maintenance plan --scope <file> --operation <operation> --out-dir <dir> [options]\n\nOperations:\n  delete, retire, redo-import, repair-references, rebuild-derivatives\n\nOptions:\n  --scope <file>       Maintenance scope manifest\n  --operation <value> Intended row-level maintenance operation\n  --out-dir <dir>      Artifact directory\n  --page-size <n>      Requested snapshot page size, 1-5000 (default: 1000); server caps are followed using exact counts\n  --timeout-ms <n>     Request timeout in milliseconds\n  --json               Print compact JSON\n  -h, --help\n\nOutputs written under --out-dir include the immutable maintenance-plan.json, visible snapshot,\nprotected-row ledger, reference-impact report, and dry-run report. rebuild-derivatives additionally\nfreezes one action-scoped database snapshot without expanding the account scan with vector data."
}

fn render_maintenance_apply_help() -> &'static str {
    "Usage:\n  tiangong-lca dataset maintenance apply --plan <file> --commit --approve-plan <sha256> --confirm <email> [options]\n\nBehavior:\n  Commit-only. The command rejects dry-run mode, a missing --commit flag, a plan hash mismatch,\n  or a confirmation email that does not match the current authenticated account.\n  For rebuild-derivatives, success means guarded admission is queued; it never means derivatives completed.\n\nOptions:\n  --plan <file>          Immutable maintenance-plan.json\n  --commit               Execute the approved plan\n  --approve-plan <sha256> Exact SHA-256 recorded for the plan\n  --confirm <email>      Current authenticated account email\n  --timeout-ms <n>       Request timeout in milliseconds\n  --max-parallel <1-8>   Opt into bounded flow delete-only execution with durable dispatch ledger\n  --global-inbound-proof <file> Absolute path to a fresh all-process SELECT-only zero-inbound proof\n  --approve-global-inbound-proof <sha256> Exact SHA-256 of --global-inbound-proof; requires --max-parallel\n  --json                 Print compact JSON\n  -h, --help\n\nOutputs include approval-record.json and commit-report.json alongside an append-only action or admission ledger."
}

fn render_maintenance_verify_help() -> &'static str {
    "Usage:\n  tiangong-lca dataset maintenance verify --plan <file> [options]\n\nOptions:\n  --plan <file>       Immutable maintenance-plan.json\n  --out-dir <dir>     Optional verification artifact directory\n  --page-size <n>     Requested readback page size, 1-5000 (default: 1000); server caps are followed using exact counts\n  --timeout-ms <n>    Request timeout in milliseconds\n  --json              Print compact JSON\n  -h, --help\n\nOutputs include readback-verify-report.json. rebuild-derivatives reports pending, passed, or failed;\npending and failed both return a non-zero exit status."
}

fn render_maintenance_clear_account_help() -> &'static str {
    "Usage:\n  tiangong-lca dataset maintenance clear-account [options]\n\nBehavior:\n  Dry-run by default. With --commit, deletes only rows visible to the current authenticated user and filtered by user_id through RLS.\n  Tables are deleted in reference-safe order: lifecyclemodels, processes, flows, sources, contacts.\n  Unit groups and flow properties are not deleted by this command because they are treated as protected support data.\n\nOptions:\n  --state-code <n>    Optional repeatable state_code filter. Omit to clear all state codes for the current account.\n  --out-dir <dir>     Artifact directory (default: ./dataset-maintenance/clear-account)\n  --page-size <n>     Requested snapshot page size, 1-5000 (default: 1000); server caps are followed using exact counts\n  --timeout-ms <n>    Request timeout in milliseconds (default: 10000)\n  --commit            Execute deletion. Without this flag the command only writes a dry-run report.\n  --dry-run           Explicit dry-run mode\n  --confirm <email>   Required with --commit; must match the current authenticated account email\n  --json              Print compact JSON\n  -h, --help\n\nOutputs written under --out-dir:\n  - rls-visible-snapshot.json\n  - dry-run-report.json\n  - approval-record.json       (commit only)\n  - commit-report.json         (commit only)\n  - readback-verify-report.json (commit only)\n\nEvery snapshot/readback must prove complete exact-count pagination before an artifact or delete is accepted."
}

fn trim_token(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn require_scope_token(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    trim_token(value).ok_or_else(|| {
        AppError::cli_with_details(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            format!("Maintenance scope {label} must be a non-empty string."),
            2,
            json!({ "field": label }),
        )
    })
}

fn is_lower_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_positive_integer_text(value: &str) -> bool {
    let b = value.as_bytes();
    !b.is_empty() && (b'1'..=b'9').contains(&b[0]) && b[1..].iter().all(u8::is_ascii_digit)
}

fn normalize_email(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn normalize_state_code_val(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if is_signed_int_str(t) {
                t.parse::<i64>().ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_signed_int_str(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_unsigned_int_str(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn maintenance_row_key(table: &str, id: &str, version: &str) -> String {
    format!("{table}\u{0000}{id}\u{0000}{version}")
}

fn safe_action_file_name(action_id: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in action_id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        sha256_hex(action_id.as_bytes())[..16].to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_page_size(value: Option<usize>, clear_account_msg: bool) -> Result<usize, AppError> {
    let v = value.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=5_000).contains(&v) {
        let msg = if clear_account_msg {
            "--page-size must be an integer between 1 and 5000."
        } else {
            "Maintenance page size must be an integer between 1 and 5000."
        };
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PAGE_SIZE_INVALID",
            msg,
            2,
            json!(v),
        ));
    }
    Ok(v)
}

fn normalize_timeout_ms(value: Option<u64>, clear_account_msg: bool) -> Result<u64, AppError> {
    let v = value.unwrap_or(DEFAULT_TIMEOUT_MS);
    if v < 1 {
        let msg = if clear_account_msg {
            "--timeout-ms must be a positive integer."
        } else {
            "Maintenance timeout must be a positive integer."
        };
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_TIMEOUT_INVALID",
            msg,
            2,
            json!(v),
        ));
    }
    Ok(v)
}

// --- Filesystem artifact helpers ---

fn read_json_file(cwd: &Path, file_path: &Path, label: &str) -> Result<Value, AppError> {
    let resolved = if file_path.is_absolute() {
        file_path.to_path_buf()
    } else {
        cwd.join(file_path)
    };
    let raw = fs::read_to_string(&resolved).map_err(|_| {
        AppError::cli(
            "DATASET_MAINTENANCE_ARTIFACT_NOT_FOUND",
            format!("{label} not found: {}", resolved.display()),
            2,
        )
    })?;
    serde_json::from_str(&raw).map_err(|err| {
        AppError::cli_with_details(
            "DATASET_MAINTENANCE_ARTIFACT_INVALID",
            format!("{label} is not valid JSON: {}", resolved.display()),
            2,
            json!(err.to_string()),
        )
    })
}

fn ensure_parent_dir(path: &Path) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            AppError::cli(
                "DATASET_MAINTENANCE_ARTIFACT_INVALID",
                format!("Could not create artifact directory: {e}"),
                1,
            )
        })?;
    }
    Ok(())
}

fn write_immutable_text(path: &Path, text: &str) -> Result<PathBuf, AppError> {
    if path.exists() {
        let existing = fs::read_to_string(path).unwrap_or_default();
        if existing == text {
            return Ok(path.to_path_buf());
        }
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ARTIFACT_IMMUTABLE",
            format!(
                "Refusing to overwrite immutable maintenance artifact: {}",
                path.display()
            ),
            1,
        ));
    }
    ensure_parent_dir(path)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| {
            AppError::cli(
                "DATASET_MAINTENANCE_ARTIFACT_IMMUTABLE",
                format!(
                    "Refusing to overwrite immutable maintenance artifact: {} ({e})",
                    path.display()
                ),
                1,
            )
        })?;
    Ok(path.to_path_buf())
}

fn write_immutable_json(path: &Path, value: &Value) -> Result<PathBuf, AppError> {
    write_immutable_text(path, &format!("{}\n", stable_json_text(value)))
}

fn write_immutable_json_lines(path: &Path, values: &[Value]) -> Result<PathBuf, AppError> {
    let text = if values.is_empty() {
        String::new()
    } else {
        let mut s = values
            .iter()
            .map(stable_json_text)
            .collect::<Vec<_>>()
            .join("\n");
        s.push('\n');
        s
    };
    write_immutable_text(path, &text)
}

fn append_json_line(path: &Path, value: &Value, private_sync: bool) -> Result<(), AppError> {
    ensure_parent_dir(path)?;
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    if private_sync {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let line = format!("{}\n", stable_json_text(value));
    opts.open(path)
        .and_then(|mut f| {
            #[cfg(unix)]
            if private_sync {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            f.write_all(line.as_bytes())
                .and_then(|()| if private_sync { f.sync_all() } else { Ok(()) })
        })
        .map_err(|e| {
            AppError::cli(
                "DATASET_MAINTENANCE_ARTIFACT_INVALID",
                format!("Could not append maintenance log: {e}"),
                1,
            )
        })
}

fn append_stable_json_line(path: &Path, value: &Value) -> Result<(), AppError> {
    append_json_line(path, value, false)
}

fn append_private_fsync_json_line(path: &Path, value: &Value) -> Result<(), AppError> {
    append_json_line(path, value, true)
}

fn read_json_lines_if_present(path: &Path) -> Result<Vec<Value>, AppError> {
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ARTIFACT_INVALID",
                format!("Could not read maintenance JSONL: {e}"),
                1,
            ));
        }
    };
    let mut out = Vec::new();
    for (idx, line) in raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        let val: Value = serde_json::from_str(line).map_err(|e| {
            AppError::cli_with_details(
                "DATASET_MAINTENANCE_ARTIFACT_INVALID",
                format!(
                    "Invalid maintenance JSONL at {}:{}",
                    path.display(),
                    idx + 1
                ),
                1,
                json!(e.to_string()),
            )
        })?;
        out.push(val);
    }
    Ok(out)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn resolve_plan_artifact_path(
    plan_dir: &Path,
    relative_path: &str,
    label: &str,
) -> Result<PathBuf, AppError> {
    let rel = Path::new(relative_path);
    if relative_path.trim().is_empty() || rel.is_absolute() {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PLAN_ARTIFACT_PATH_INVALID",
            format!("{label} must be a relative path inside the maintenance plan directory."),
            2,
            json!(relative_path),
        ));
    }
    let root = normalize_lexical(plan_dir);
    let resolved = normalize_lexical(&root.join(rel));
    if resolved == root || !resolved.starts_with(&root) {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PLAN_ARTIFACT_PATH_INVALID",
            format!("{label} must stay inside the maintenance plan directory."),
            2,
            json!(relative_path),
        ));
    }
    Ok(resolved)
}

// --- Remote reference collection (matches src/lib/dataset/remote-verify.ts) ---

struct RootDescriptor {
    wrapper: &'static str,
    table: &'static str,
    info_key: &'static str,
}

const ROOT_DESCRIPTORS: &[RootDescriptor] = &[
    RootDescriptor {
        wrapper: "processDataSet",
        table: "processes",
        info_key: "processInformation",
    },
    RootDescriptor {
        wrapper: "flowDataSet",
        table: "flows",
        info_key: "flowInformation",
    },
    RootDescriptor {
        wrapper: "lifeCycleModelDataSet",
        table: "lifecyclemodels",
        info_key: "lifeCycleModelInformation",
    },
    RootDescriptor {
        wrapper: "sourceDataSet",
        table: "sources",
        info_key: "sourceInformation",
    },
    RootDescriptor {
        wrapper: "contactDataSet",
        table: "contacts",
        info_key: "contactInformation",
    },
    RootDescriptor {
        wrapper: "flowPropertyDataSet",
        table: "flowproperties",
        info_key: "flowPropertiesInformation",
    },
    RootDescriptor {
        wrapper: "unitGroupDataSet",
        table: "unitgroups",
        info_key: "unitGroupInformation",
    },
    RootDescriptor {
        wrapper: "LCIAMethodDataSet",
        table: "lciamethods",
        info_key: "LCIAMethodInformation",
    },
];

#[derive(Debug, Clone)]
struct RemoteRef {
    row_index: usize,
    role: &'static str,
    table: Option<&'static str>,
    id: Option<String>,
    version: Option<String>,
    path: String,
}

fn table_from_type(raw: Option<&str>) -> Option<&'static str> {
    let s = raw?;
    let collapsed = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    match collapsed.as_str() {
        "contact" | "contact data set" | "contacts" => Some("contacts"),
        "flow" | "flow data set" | "flows" => Some("flows"),
        "flow property" | "flow property data set" | "flowproperties" => Some("flowproperties"),
        "lcia method" | "lcia method data set" | "lciamethod" | "lciamethods" => {
            Some("lciamethods")
        }
        "life cycle model"
        | "life cycle model data set"
        | "lifecycle model"
        | "lifecycle model data set"
        | "lifecyclemodel"
        | "lifecyclemodels" => Some("lifecyclemodels"),
        "process" | "process data set" | "processes" => Some("processes"),
        "source" | "source data set" | "sources" => Some("sources"),
        "unit group" | "unit group data set" | "unitgroup" | "unitgroups" => Some("unitgroups"),
        _ => None,
    }
}

fn table_from_path(path_expr: &str) -> Option<&'static str> {
    let end = path_expr.split('/').rfind(|s| !s.is_empty()).unwrap_or("");
    if end.ends_with("referenceToFlowDataSet") {
        Some("flows")
    } else if end.ends_with("referenceToProcess") || end.ends_with("referenceToResultingProcess") {
        Some("processes")
    } else if end.ends_with("referenceToFlowPropertyDataSet") {
        Some("flowproperties")
    } else if end.ends_with("referenceToReferenceUnitGroup") {
        Some("unitgroups")
    } else if end.ends_with("referenceToLCIAMethodDataSet") {
        Some("lciamethods")
    } else if end.ends_with("referenceToDataSource")
        || end.ends_with("referenceToExternalDocumentation")
        || end.ends_with("referenceToDataSetFormat")
        || end.ends_with("referenceToComplianceSystem")
        || end.ends_with("referenceToDataSetUseApproval")
    {
        Some("sources")
    } else if end.ends_with("referenceToContact")
        || end.ends_with("referenceToCommissioner")
        || end.contains("referenceToPersonOrEntity")
        || end.ends_with("referenceToNameOfReviewerAndInstitution")
    {
        Some("contacts")
    } else {
        None
    }
}

fn pointer_path(base: &str, seg: &str) -> String {
    let escaped = seg.replace('~', "~0").replace('/', "~1");
    format!("{base}/{escaped}")
}

fn is_foundry_trace_path(path_expr: &str) -> bool {
    let segs: Vec<String> = path_expr
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect();
    segs.iter().any(|s| s == "common:other")
        && segs
            .iter()
            .any(|s| s.starts_with("tiangongfoundry:") && s.to_ascii_lowercase().contains("trace"))
}

fn first_non_empty_of(vals: &[Option<&Value>]) -> Option<String> {
    vals.iter().find_map(|v| trim_token(*v))
}

fn collect_refs_walk(row_index: usize, val: &Value, path_expr: &str, out: &mut Vec<RemoteRef>) {
    if is_foundry_trace_path(path_expr) {
        return;
    }
    match val {
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                collect_refs_walk(
                    row_index,
                    item,
                    &pointer_path(path_expr, &idx.to_string()),
                    out,
                );
            }
        }
        Value::Object(map) => {
            if let Some(id) = first_non_empty_of(&[
                map.get("@refObjectId"),
                map.get("refObjectId"),
                map.get("id"),
            ]) {
                let ty = first_non_empty_of(&[map.get("@type"), map.get("type")]);
                let tbl = table_from_type(ty.as_deref()).or_else(|| table_from_path(path_expr));
                out.push(RemoteRef {
                    row_index,
                    role: "reference",
                    table: tbl,
                    id: Some(id),
                    version: first_non_empty_of(&[map.get("@version"), map.get("version")]),
                    path: path_expr.to_string(),
                });
            }
            if let Some(fid) = trim_token(map.get("@flowUUID")) {
                out.push(RemoteRef {
                    row_index,
                    role: "reference",
                    table: Some("flows"),
                    id: Some(fid),
                    version: first_non_empty_of(&[map.get("@version"), map.get("version")]),
                    path: pointer_path(path_expr, "@flowUUID"),
                });
            }
            for (k, child) in map {
                collect_refs_walk(row_index, child, &pointer_path(path_expr, k), out);
            }
        }
        _ => {}
    }
}

fn collect_remote_references(payloads: &[&Value]) -> Vec<RemoteRef> {
    let mut out = Vec::new();
    for (idx, payload) in payloads.iter().enumerate() {
        if let Some(obj) = payload.as_object() {
            for desc in ROOT_DESCRIPTORS {
                if let Some(root) = obj.get(desc.wrapper).and_then(Value::as_object) {
                    let dsi = root
                        .get(desc.info_key)
                        .and_then(Value::as_object)
                        .and_then(|i| i.get("dataSetInformation"))
                        .and_then(Value::as_object);
                    let pub_own = root
                        .get("administrativeInformation")
                        .and_then(Value::as_object)
                        .and_then(|a| a.get("publicationAndOwnership"))
                        .and_then(Value::as_object);
                    out.push(RemoteRef {
                        row_index: idx,
                        role: "root",
                        table: Some(desc.table),
                        id: dsi.and_then(|d| trim_token(d.get("common:UUID"))),
                        version: pub_own.and_then(|p| trim_token(p.get("common:dataSetVersion"))),
                        path: format!("/{}", desc.wrapper),
                    });
                    break;
                }
            }
        }
        collect_refs_walk(idx, payload, "", &mut out);
    }
    out
}

fn maintenance_payload_identity(payload: &Value) -> (Option<String>, Option<String>) {
    let refs = collect_remote_references(&[payload]);
    if let Some(root) = refs.into_iter().find(|r| r.role == "root") {
        (root.id, root.version)
    } else {
        (None, None)
    }
}

// --- Exact-count PostgREST pagination & completeness proof ---

fn incomplete_err(details: Value) -> AppError {
    AppError::cli_with_details(
        "DATASET_MAINTENANCE_SNAPSHOT_INCOMPLETE",
        "PostgREST pagination could not prove a complete maintenance snapshot.",
        1,
        details,
    )
}

fn parse_exact_content_range(
    value: Option<&str>,
    table: &str,
    offset: usize,
    source_url: &str,
) -> Result<(Option<usize>, Option<usize>, usize), AppError> {
    let raw = value.unwrap_or("").trim();
    let rest = raw
        .strip_prefix("items ")
        .or_else(|| raw.strip_prefix("ITEMS "))
        .unwrap_or(raw)
        .trim();
    let Some((range_part, total_part)) = rest.split_once('/') else {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_missing_or_invalid",
            "content_range": value,
        })));
    };
    if !is_unsigned_int_str(total_part) {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_missing_or_invalid",
            "content_range": value,
        })));
    }
    let total = total_part.parse::<usize>().map_err(|_| {
        incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_out_of_bounds",
            "content_range": value,
        }))
    })?;
    if range_part == "*" {
        return Ok((None, None, total));
    }
    let Some((s_str, e_str)) = range_part.split_once('-') else {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_missing_or_invalid",
            "content_range": value,
        })));
    };
    if !is_unsigned_int_str(s_str) || !is_unsigned_int_str(e_str) {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_missing_or_invalid",
            "content_range": value,
        })));
    }
    let (Ok(start), Ok(end)) = (s_str.parse::<usize>(), e_str.parse::<usize>()) else {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_out_of_bounds",
            "content_range": value,
        })));
    };
    if end < start {
        return Err(incomplete_err(json!({
            "table": table,
            "offset": offset,
            "source_url": source_url,
            "reason": "content_range_out_of_bounds",
            "content_range": value,
        })));
    }
    Ok((Some(start), Some(end), total))
}

fn is_transient_pagination_error(err: &AppError) -> bool {
    if err.code == "DATASET_MAINTENANCE_SNAPSHOT_INCOMPLETE" {
        return false;
    }
    if let Some(st) = err
        .details
        .as_ref()
        .and_then(|d| d.get("status"))
        .and_then(Value::as_u64)
        && matches!(st, 502 | 503 | 504 | 521)
    {
        return true;
    }
    err.code == "REMOTE_REQUEST_FAILED"
}

struct PageFetchResult {
    rows: Vec<RemoteRow>,
    source_url: String,
    content_range: Option<String>,
}

fn fetch_complete_postgrest_pages(
    table: &str,
    requested_page_size: usize,
    min_page_size_opt: Option<usize>,
    fetch_page: &mut dyn FnMut(usize, usize) -> Result<PageFetchResult, AppError>,
    row_identity: &dyn Fn(&RemoteRow) -> Option<String>,
) -> Result<(Vec<RemoteRow>, Vec<String>, Value), AppError> {
    let mut rows = Vec::new();
    let mut source_urls = Vec::new();
    let mut expected_total: Option<usize> = None;
    let mut offset = 0usize;
    let mut pages_fetched = 0usize;
    let mut effective_page_size = 0usize;
    let mut prev_identity: Option<String> = None;
    let mut current_page_size = requested_page_size;
    let min_page_size = requested_page_size.min(
        min_page_size_opt
            .unwrap_or(DEFAULT_ADAPTIVE_MIN_PAGE_SIZE)
            .max(1),
    );

    loop {
        let mut retries = 0usize;
        let page = loop {
            match fetch_page(offset, current_page_size) {
                Ok(p) => break p,
                Err(err) => {
                    if !is_transient_pagination_error(&err)
                        || retries >= DEFAULT_MAX_ADAPTIVE_RETRIES
                        || current_page_size <= min_page_size
                    {
                        return Err(err);
                    }
                    retries += 1;
                    current_page_size = min_page_size.max(current_page_size / 2);
                }
            }
        };
        pages_fetched += 1;
        source_urls.push(page.source_url.clone());
        effective_page_size = effective_page_size.max(page.rows.len());
        let (start, end, total) = parse_exact_content_range(
            page.content_range.as_deref(),
            table,
            offset,
            &page.source_url,
        )?;
        match expected_total {
            None => expected_total = Some(total),
            Some(exp) if exp != total => {
                return Err(incomplete_err(json!({
                    "table": table,
                    "offset": offset,
                    "source_url": page.source_url,
                    "reason": "exact_total_changed_between_pages",
                    "expected_total": exp,
                    "observed_total": total,
                })));
            }
            _ => {}
        }
        let exp_total = expected_total.unwrap();
        if page.rows.is_empty() {
            if start.is_some() || offset != 0 || total != 0 {
                return Err(incomplete_err(json!({
                    "table": table,
                    "offset": offset,
                    "source_url": page.source_url,
                    "reason": "empty_page_before_exact_total",
                    "expected_total": exp_total,
                    "content_range": page.content_range,
                })));
            }
            return Ok((
                rows,
                source_urls,
                json!({
                    "status": "complete",
                    "complete": true,
                    "strategy": "postgrest_exact_count",
                    "requested_page_size": requested_page_size,
                    "effective_page_size": effective_page_size,
                    "pages_fetched": pages_fetched,
                    "rows_fetched": 0,
                    "exact_total": 0,
                    "termination_reason": "content_range_total_reached",
                    "content_range_verified": true,
                    "ordering_verified": true,
                    "duplicate_count": 0,
                }),
            ));
        }

        if page.rows.len() > current_page_size
            || start != Some(offset)
            || end != Some(offset + page.rows.len() - 1)
        {
            return Err(incomplete_err(json!({
                "table": table,
                "offset": offset,
                "source_url": page.source_url,
                "reason": "content_range_does_not_match_page",
                "requested_page_size": requested_page_size,
                "returned_rows": page.rows.len(),
                "content_range": page.content_range,
            })));
        }

        for row in &page.rows {
            let Some(ident) = row_identity(row) else {
                return Err(incomplete_err(json!({
                    "table": table,
                    "offset": offset,
                    "source_url": page.source_url,
                    "reason": "row_identity_missing",
                })));
            };
            if let Some(ref prev) = prev_identity
                && ident <= *prev
            {
                return Err(incomplete_err(json!({
                    "table": table,
                    "offset": offset,
                    "source_url": page.source_url,
                    "reason": if ident == *prev { "duplicate_row_identity" } else { "row_order_not_strict" },
                    "previous_identity": prev,
                    "observed_identity": ident,
                })));
            }
            prev_identity = Some(ident);
        }

        rows.extend(page.rows);
        let next_offset = offset + (rows.len() - offset);
        if next_offset > exp_total {
            return Err(incomplete_err(json!({
                "table": table,
                "offset": offset,
                "source_url": page.source_url,
                "reason": "rows_exceed_exact_total",
                "expected_total": exp_total,
                "rows_fetched": next_offset,
            })));
        }
        if next_offset == exp_total {
            let rows_fetched = rows.len();
            return Ok((
                rows,
                source_urls,
                json!({
                    "status": "complete",
                    "complete": true,
                    "strategy": "postgrest_exact_count",
                    "requested_page_size": requested_page_size,
                    "effective_page_size": effective_page_size,
                    "pages_fetched": pages_fetched,
                    "rows_fetched": rows_fetched,
                    "exact_total": exp_total,
                    "termination_reason": "content_range_total_reached",
                    "content_range_verified": true,
                    "ordering_verified": true,
                    "duplicate_count": 0,
                }),
            ));
        }
        offset = next_offset;
    }
}

fn build_snapshot_completeness(
    tables: &[&str],
    requested_page_size: usize,
    results: &[(&str, Value)],
) -> Value {
    let mut entity_counts = Map::new();
    let mut table_entries = Vec::with_capacity(results.len());
    let mut page_count = 0u64;
    let mut row_count = 0u64;
    for (tbl, comp) in results {
        let pf = comp["pages_fetched"].as_u64().unwrap_or(0);
        let rf = comp["rows_fetched"].as_u64().unwrap_or(0);
        page_count += pf;
        row_count += rf;
        let mut entry = comp.as_object().unwrap().clone();
        entry.insert("table".to_string(), json!(tbl));
        table_entries.push(Value::Object(entry));
    }
    for tbl in tables {
        let rf = results
            .iter()
            .find(|(t, _)| t == tbl)
            .map(|(_, c)| c["rows_fetched"].as_u64().unwrap_or(0))
            .unwrap_or(0);
        entity_counts.insert((*tbl).to_string(), json!(rf));
    }
    json!({
        "status": "complete",
        "complete": true,
        "strategy": "postgrest_exact_count_multi_request",
        "requested_page_size": requested_page_size,
        "page_count": page_count,
        "row_count": row_count,
        "entity_counts": Value::Object(entity_counts),
        "tables": Value::Array(table_entries),
    })
}

fn is_valid_snapshot_completeness(value: &Value, expected_tables: &[&str]) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let req_ps = obj
        .get("requested_page_size")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let page_count = obj.get("page_count").and_then(Value::as_u64).unwrap_or(0);
    let row_count = obj.get("row_count").and_then(Value::as_u64);
    if obj.get("status").and_then(Value::as_str) != Some("complete")
        || obj.get("complete") != Some(&Value::Bool(true))
        || obj.get("strategy").and_then(Value::as_str)
            != Some("postgrest_exact_count_multi_request")
        || !(1..=5_000).contains(&req_ps)
        || page_count < expected_tables.len() as u64
        || row_count.is_none()
    {
        return false;
    }
    let Some(ec) = obj.get("entity_counts").and_then(Value::as_object) else {
        return false;
    };
    if ec.len() != expected_tables.len()
        || expected_tables
            .iter()
            .any(|t| ec.get(*t).and_then(Value::as_u64).is_none())
    {
        return false;
    }
    let Some(arr) = obj.get("tables").and_then(Value::as_array) else {
        return false;
    };
    if arr.len() != expected_tables.len() {
        return false;
    }
    let mut seen = BTreeSet::new();
    let mut sum_pages = 0u64;
    let mut sum_rows = 0u64;
    for raw_t in arr {
        let Some(to) = raw_t.as_object() else {
            return false;
        };
        let Some(tname) = to.get("table").and_then(Value::as_str) else {
            return false;
        };
        if !expected_tables.contains(&tname) || !seen.insert(tname) {
            return false;
        }
        let (Some(eps), Some(pf), Some(rf), Some(et)) = (
            to.get("effective_page_size").and_then(Value::as_u64),
            to.get("pages_fetched").and_then(Value::as_u64),
            to.get("rows_fetched").and_then(Value::as_u64),
            to.get("exact_total").and_then(Value::as_u64),
        ) else {
            return false;
        };
        let valid_counts = if rf == 0 {
            eps == 0 && pf == 1
        } else {
            eps > 0 && eps <= req_ps && pf <= rf && eps <= rf - pf + 1 && rf <= pf * eps
        };
        if to.get("status").and_then(Value::as_str) != Some("complete")
            || to.get("complete") != Some(&Value::Bool(true))
            || to.get("strategy").and_then(Value::as_str) != Some("postgrest_exact_count")
            || to.get("requested_page_size").and_then(Value::as_u64) != Some(req_ps)
            || pf < 1
            || et != rf
            || !valid_counts
            || to.get("termination_reason").and_then(Value::as_str)
                != Some("content_range_total_reached")
            || to.get("content_range_verified") != Some(&Value::Bool(true))
            || to.get("ordering_verified") != Some(&Value::Bool(true))
            || to.get("duplicate_count").and_then(Value::as_u64) != Some(0)
            || ec[tname].as_u64() != Some(rf)
        {
            return false;
        }
        sum_pages += pf;
        sum_rows += rf;
    }
    sum_pages == page_count && Some(sum_rows) == row_count
}

fn is_snapshot_completeness_compatible(
    value: Option<&Value>,
    baseline: Option<&Value>,
    expected_tables: &[&str],
) -> bool {
    let Some(v) = value else {
        return baseline.is_none();
    };
    if !is_valid_snapshot_completeness(v, expected_tables) {
        return false;
    }
    let Some(base) = baseline else {
        return true;
    };
    v["row_count"] == base["row_count"]
        && expected_tables
            .iter()
            .all(|t| v["entity_counts"][*t] == base["entity_counts"][*t])
}

// --- Remote context & HTTP calls ---

struct RemoteContext<'a> {
    runtime: SupabaseRestRuntime,
    project_base_url: String,
    project_ref: String,
    user_id: String,
    email: String,
    session_source: String,
    access_token: Mutex<String>,
    token_expires_at: Mutex<Option<i64>>,
    timeout_ms: u64,
    now_ms: i64,
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
    offline: bool,
    transport: &'a (dyn HttpTransport + Sync),
    runner: &'a (dyn TidasRunner + Sync),
}

impl<'a> RemoteContext<'a> {
    fn refresh_token(&self) -> Result<String, AppError> {
        let refreshed = resolve_user_session(
            &self.runtime,
            self.transport,
            self.timeout_ms,
            true,
            UNIX_EPOCH + std::time::Duration::from_millis(self.now_ms.max(0) as u64),
        )?;
        *self.access_token.lock().unwrap() = refreshed.access_token.clone();
        *self.token_expires_at.lock().unwrap() = refreshed.expires_at;
        Ok(refreshed.access_token)
    }

    fn fetch_json_response(
        &self,
        method: &str,
        url: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&str>,
        label: &str,
    ) -> Result<(Value, Option<String>), AppError> {
        let upper = method.to_ascii_uppercase();
        let is_read = upper == "GET" || upper == "HEAD";
        let now_epoch = self.now_ms / 1_000;
        if is_read
            && self.runtime.auth_mode == SupabaseAuthMode::OAuth
            && self
                .token_expires_at
                .lock()
                .unwrap()
                .is_some_and(|exp| exp <= now_epoch + 60)
        {
            let _ = self.refresh_token()?;
        }

        let is_data_api = Url::parse(url)
            .ok()
            .is_some_and(|u| u.path().contains("/rest/v1/"));
        let is_rpc = Url::parse(url)
            .ok()
            .is_some_and(|u| u.path().contains("/rest/v1/rpc/"));

        let send = |tok: &str| {
            let mut headers = build_supabase_auth_headers(&self.runtime.publishable_key, tok);
            for (k, v) in extra_headers {
                headers.push(((*k).to_string(), (*v).to_string()));
            }
            if is_data_api {
                let schema = if is_rpc { "api" } else { "public" };
                if is_read {
                    headers.push(("Accept-Profile".to_string(), schema.to_string()));
                } else {
                    headers.push(("Content-Profile".to_string(), schema.to_string()));
                }
            }
            http_request_text(
                self.transport,
                &upper,
                url,
                &headers,
                body,
                HttpRequestOptions {
                    timeout_ms: self.timeout_ms,
                    max_bytes: None,
                    allow_redirects: false,
                },
            )
        };

        let used_tok = self.access_token.lock().unwrap().clone();
        let mut resp = send(&used_tok)?;
        if is_read && resp.status == 401 && self.runtime.auth_mode == SupabaseAuthMode::OAuth {
            let next_tok = self.refresh_token()?;
            resp = send(&next_tok)?;
        }
        if !(200..300).contains(&resp.status) {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_REMOTE_REQUEST_FAILED",
                format!("HTTP {} returned from {label}", resp.status),
                1,
                json!({
                    "url": url,
                    "status": resp.status,
                    "response": resp.body,
                }),
            ));
        }
        let cr = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-range"))
            .map(|(_, v)| v.clone());
        let trimmed = resp.body.trim();
        if trimmed.is_empty() {
            return Ok((Value::Null, cr));
        }
        let parsed = serde_json::from_str::<Value>(trimmed).map_err(|err| {
            AppError::cli_with_details(
                "DATASET_MAINTENANCE_REMOTE_INVALID_JSON",
                format!("Remote response was not valid JSON for {label}"),
                1,
                json!({ "url": url, "error": err.to_string() }),
            )
        })?;
        Ok((parsed, cr))
    }

    fn invoke_rpc(&self, rpc: &str, body: &Value) -> Result<Value, AppError> {
        let url = format!(
            "{}/rpc/{rpc}",
            self.runtime.rest_base_url.trim_end_matches('/')
        );
        let body_str = serde_json::to_string(body).unwrap();
        let (resp, _) = self.fetch_json_response(
            "POST",
            &url,
            &[("Content-Type", "application/json")],
            Some(&body_str),
            rpc,
        )?;
        if resp.get("ok") != Some(&Value::Bool(true)) {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_RPC_FAILED",
                format!("{rpc} returned an unexpected response."),
                1,
                resp,
            ));
        }
        Ok(resp)
    }
}

fn resolve_remote_context<'a>(
    cwd: &'a Path,
    env: &'a BTreeMap<String, String>,
    offline: bool,
    timeout_ms: u64,
    now_ms: i64,
    transport: &'a (dyn HttpTransport + Sync),
    runner: &'a (dyn TidasRunner + Sync),
) -> Result<RemoteContext<'a>, AppError> {
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let now_st = UNIX_EPOCH + std::time::Duration::from_millis(now_ms.max(0) as u64);
    let session = resolve_user_session(&runtime, transport, timeout_ms, false, now_st)?;
    let project_base_url = runtime.project_base_url.clone();
    let host = Url::parse(&project_base_url)
        .ok()
        .and_then(|u| u.host_str().map(ToString::to_string))
        .unwrap_or_default();
    let project_ref = host
        .strip_suffix(".supabase.co")
        .unwrap_or(&host)
        .to_string();

    let ctx = RemoteContext {
        runtime,
        project_base_url: project_base_url.clone(),
        project_ref,
        user_id: String::new(),
        email: String::new(),
        session_source: session.source.as_str().to_string(),
        access_token: Mutex::new(session.access_token),
        token_expires_at: Mutex::new(session.expires_at),
        timeout_ms,
        now_ms,
        cwd,
        env,
        offline,
        transport,
        runner,
    };
    let (user_val, _) = ctx.fetch_json_response(
        "GET",
        &format!("{project_base_url}/auth/v1/user"),
        &[],
        None,
        "supabase current-user lookup",
    )?;
    let uid = trim_token(user_val.get("id"));
    let sess_email = trim_token(Some(&Value::String(session.user_email.clone())));
    let email = trim_token(user_val.get("email")).or(sess_email);
    let (Some(user_id), Some(email)) = (uid, email) else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_CURRENT_USER_INVALID",
            "Supabase current-user lookup did not return id and email.",
            1,
        ));
    };
    Ok(RemoteContext {
        user_id,
        email,
        ..ctx
    })
}

// --- Row normalization & snapshots ---

#[derive(Debug, Clone)]
struct RemoteRow {
    table: String,
    id: String,
    version: String,
    user_id: Option<String>,
    state_code: Option<i64>,
    modified_at: Option<String>,
    json_ordered: Option<Value>,
    model_id: Option<String>,
    rule_verification: Option<bool>,
}

impl RemoteRow {
    fn to_json(&self) -> Value {
        json!({
            "table": self.table,
            "id": self.id,
            "version": self.version,
            "user_id": self.user_id,
            "state_code": self.state_code,
            "modified_at": self.modified_at,
            "json_ordered": self.json_ordered,
            "model_id": self.model_id,
            "rule_verification": self.rule_verification,
        })
    }

    fn snapshot_json(&self) -> Value {
        let base = self.to_json();
        let row_sha256 = sha256_json(&base);
        let payload_sha256 = self.json_ordered.as_ref().map(sha256_json);
        let mut m = base.as_object().unwrap().clone();
        m.insert("row_sha256".to_string(), json!(row_sha256));
        m.insert("payload_sha256".to_string(), json!(payload_sha256));
        Value::Object(m)
    }

    fn row_sha256(&self) -> String {
        sha256_json(&self.to_json())
    }

    fn payload_sha256(&self) -> Option<String> {
        self.json_ordered.as_ref().map(sha256_json)
    }

    fn key(&self) -> String {
        maintenance_row_key(&self.table, &self.id, &self.version)
    }
}

fn select_for_table(table: &str) -> &'static str {
    if table == "processes" {
        "id,version,user_id,state_code,modified_at,json_ordered,rule_verification,model_id"
    } else {
        "id,version,user_id,state_code,modified_at,json_ordered,rule_verification"
    }
}

fn normalize_remote_rows(
    table: &str,
    value: &Value,
    label: &str,
) -> Result<Vec<RemoteRow>, AppError> {
    let Some(arr) = value.as_array() else {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_REMOTE_ROWS_INVALID",
            format!("Remote response was not an array for {label}."),
            1,
            value.clone(),
        ));
    };
    let mut rows = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(o) = entry.as_object() else {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_REMOTE_ROW_INVALID",
                format!("Remote response contained an invalid row for {label}."),
                1,
            ));
        };
        let (Some(id), Some(version)) = (trim_token(o.get("id")), trim_token(o.get("version")))
        else {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_REMOTE_ROW_INVALID",
                format!("Remote response contained an invalid row for {label}."),
                1,
            ));
        };
        rows.push(RemoteRow {
            table: table.to_string(),
            id,
            version,
            user_id: trim_token(o.get("user_id")),
            state_code: normalize_state_code_val(o.get("state_code")),
            modified_at: trim_token(o.get("modified_at")),
            json_ordered: o.get("json_ordered").filter(|v| v.is_object()).cloned(),
            model_id: trim_token(o.get("model_id")),
            rule_verification: o.get("rule_verification").and_then(Value::as_bool),
        });
    }
    Ok(rows)
}

fn fetch_exact_rows(
    ctx: &RemoteContext<'_>,
    table: &str,
    id: &str,
    version: &str,
) -> Result<Vec<RemoteRow>, AppError> {
    let mut url = Url::parse(&format!(
        "{}/{table}",
        ctx.runtime.rest_base_url.trim_end_matches('/')
    ))
    .unwrap();
    url.query_pairs_mut()
        .append_pair("select", select_for_table(table))
        .append_pair("id", &format!("eq.{id}"))
        .append_pair("version", &format!("eq.{version}"))
        .append_pair("limit", "2");
    let source_url = url.to_string();
    let (body, _) = ctx.fetch_json_response(
        "GET",
        &source_url,
        &[],
        None,
        &format!("{table} exact maintenance lookup"),
    )?;
    normalize_remote_rows(table, &body, &source_url)
}

fn fetch_account_rows(
    ctx: &RemoteContext<'_>,
    user_id: &str,
    page_size: usize,
) -> Result<(Vec<RemoteRow>, Vec<String>, Value), AppError> {
    let mut all_rows = Vec::new();
    let mut all_urls = Vec::new();
    let mut comp_results: Vec<(&str, Value)> = Vec::new();
    for table in MAINTENANCE_SCAN_TABLES {
        let (rows, urls, comp) = fetch_complete_postgrest_pages(
            table,
            page_size,
            None,
            &mut |offset, cur_ps| {
                let mut url = Url::parse(&format!(
                    "{}/{table}",
                    ctx.runtime.rest_base_url.trim_end_matches('/')
                ))
                .unwrap();
                url.query_pairs_mut()
                    .append_pair("select", select_for_table(table))
                    .append_pair("user_id", &format!("eq.{user_id}"))
                    .append_pair("order", "id.asc,version.asc")
                    .append_pair("limit", &cur_ps.to_string())
                    .append_pair("offset", &offset.to_string());
                let source_url = url.to_string();
                let (body, cr) = ctx.fetch_json_response(
                    "GET",
                    &source_url,
                    &[("Prefer", "count=exact")],
                    None,
                    &format!("{table} account maintenance snapshot"),
                )?;
                let page_rows = normalize_remote_rows(table, &body, &source_url)?;
                if page_rows
                    .iter()
                    .any(|r| r.user_id.as_deref() != Some(user_id))
                {
                    return Err(AppError::cli(
                        "DATASET_MAINTENANCE_REMOTE_ROW_INVALID",
                        format!("Remote {table} snapshot contained a foreign account row."),
                        1,
                    ));
                }
                Ok(PageFetchResult {
                    rows: page_rows,
                    source_url,
                    content_range: cr,
                })
            },
            &|r| Some(format!("{}\u{0000}{}", r.id, r.version)),
        )?;
        all_rows.extend(rows);
        all_urls.extend(urls);
        comp_results.push((table, comp));
    }
    let completeness =
        build_snapshot_completeness(MAINTENANCE_SCAN_TABLES, page_size, &comp_results);
    Ok((all_rows, all_urls, completeness))
}

fn fetch_visible_table_rows(
    ctx: &RemoteContext<'_>,
    table: &str,
    page_size: usize,
) -> Result<(Vec<RemoteRow>, Value), AppError> {
    let (rows, _, comp) = fetch_complete_postgrest_pages(
        table,
        page_size,
        None,
        &mut |offset, cur_ps| {
            let mut url = Url::parse(&format!(
                "{}/{table}",
                ctx.runtime.rest_base_url.trim_end_matches('/')
            ))
            .unwrap();
            url.query_pairs_mut()
                .append_pair("select", select_for_table(table))
                .append_pair("order", "id.asc,version.asc")
                .append_pair("limit", &cur_ps.to_string())
                .append_pair("offset", &offset.to_string());
            let source_url = url.to_string();
            let (body, cr) = ctx.fetch_json_response(
                "GET",
                &source_url,
                &[("Prefer", "count=exact")],
                None,
                &format!("{table} visible maintenance snapshot"),
            )?;
            let page_rows = normalize_remote_rows(table, &body, &source_url)?;
            Ok(PageFetchResult {
                rows: page_rows,
                source_url,
                content_range: cr,
            })
        },
        &|r| Some(format!("{}\u{0000}{}", r.id, r.version)),
    )?;
    Ok((rows, comp))
}

// --- Localized text admission & write helpers ---

fn assert_localized_text_admission(
    ctx: &RemoteContext<'_>,
    table: &str,
    payload: &Value,
) -> Result<(), AppError> {
    let analysis = run_document_analysis(
        &json!({
            "operation": "validate_schema",
            "items": [{ "category": table, "document": payload }],
        }),
        ctx.cwd,
        ctx.env,
        ctx.runner,
        None,
    )?;
    let issues: Vec<Value> = analysis["results"][0]["issues"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|issue| {
            issue.get("code").and_then(Value::as_str) == Some("duplicate_language_entry")
                || issue
                    .get("params")
                    .and_then(|p| p.get("validationCode"))
                    .and_then(Value::as_str)
                    == Some("duplicate_language_entry")
        })
        .map(|issue| {
            let path = issue
                .get("path")
                .and_then(Value::as_array)
                .map(|parts| {
                    if parts.is_empty() {
                        "<root>".to_string()
                    } else {
                        parts
                            .iter()
                            .map(|p| {
                                p.as_str()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| p.to_string())
                            })
                            .collect::<Vec<_>>()
                            .join(".")
                    }
                })
                .unwrap_or_else(|| "<root>".to_string());
            json!({
                "code": issue.get("code").and_then(Value::as_str).unwrap_or("duplicate_language_entry"),
                "path": path,
                "message": issue.get("message").and_then(Value::as_str).unwrap_or("Duplicate language entry"),
            })
        })
        .collect();
    if !issues.is_empty() {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_DUPLICATE_LANGUAGE_ENTRY",
            "Maintenance desired content contains repeated languages in a localized field.",
            1,
            json!({ "table": table, "issues": issues }),
        ));
    }
    Ok(())
}

// --- Scope & Plan parsing/validation ---

fn parse_scope_action(
    value: &Value,
    index: usize,
    account_user_id: &str,
    operation: &str,
) -> Result<Value, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            format!("Maintenance scope action {index} must be an object."),
            2,
        ));
    };
    let action = require_scope_token(obj.get("action"), &format!("actions[{index}].action"))?;
    let table = require_scope_token(obj.get("table"), &format!("actions[{index}].table"))?;
    if !matches!(
        action.as_str(),
        "save_draft" | "delete" | "rebuild_derivatives"
    ) {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ACTION_UNSUPPORTED",
            format!("Unsupported maintenance action: {action}"),
            2,
        ));
    }
    let deriv = action == "rebuild_derivatives";
    let allowed_table = if deriv {
        table == "processes"
    } else {
        MAINTENANCE_MUTABLE_TABLES.contains(&table.as_str())
    };
    if !allowed_table {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_TABLE_PROTECTED",
            format!("Maintenance cannot mutate protected or unsupported dataset table: {table}"),
            2,
        ));
    }
    if (operation == "rebuild-derivatives") != deriv {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_OPERATION_UNSUPPORTED",
            format!("Maintenance operation {operation} cannot contain {action} actions."),
            2,
        ));
    }
    if obj.get("expected_state_code").and_then(Value::as_i64) != Some(0) {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_NON_DRAFT_FORBIDDEN",
            format!("Maintenance action {index} must require expected_state_code=0."),
            2,
        ));
    }
    let exp_uid = require_scope_token(
        obj.get("expected_user_id"),
        &format!("actions[{index}].expected_user_id"),
    )?;
    if exp_uid != account_user_id {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_OWNER_MISMATCH",
            format!("Maintenance action {index} owner does not match scope account."),
            2,
        ));
    }
    let Some(evidence) = obj.get("evidence").and_then(Value::as_array) else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            format!("Maintenance action {index} evidence must be an array."),
            2,
        ));
    };
    let desired_path = trim_token(obj.get("desired_payload_path"));
    if action == "save_draft" && desired_path.is_none() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_DESIRED_PAYLOAD_REQUIRED",
            format!("Maintenance save_draft action {index} requires desired_payload_path."),
            2,
        ));
    }
    if action != "save_draft" && desired_path.is_some() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_DESIRED_PAYLOAD_FORBIDDEN",
            format!("Maintenance {action} action {index} cannot include desired_payload_path."),
            2,
        ));
    }
    if obj.contains_key("batch_id")
        || obj.contains_key("exchange_instances")
        || obj.contains_key("alias_mutation")
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ACTION_UNSUPPORTED",
            "Specialized repair action fields are not supported.",
            2,
        ));
    }
    if deriv {
        let comps: Vec<String> = match obj.get("components").and_then(Value::as_array) {
            Some(arr) => arr
                .iter()
                .enumerate()
                .map(|(ci, c)| {
                    require_scope_token(Some(c), &format!("actions[{index}].components[{ci}]"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        if comps.len() != DERIVATIVE_REBUILD_COMPONENTS.len()
            || comps
                .iter()
                .zip(DERIVATIVE_REBUILD_COMPONENTS.iter())
                .any(|(a, b)| a != b)
        {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_DERIVATIVE_COMPONENTS_INVALID",
                format!(
                    "Derivative rebuild action {index} requires components in exact order: {}.",
                    DERIVATIVE_REBUILD_COMPONENTS.join(", ")
                ),
                2,
            ));
        }
    } else if obj.contains_key("components") {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_DERIVATIVE_COMPONENTS_INVALID",
            format!("Maintenance non-derivative action {index} cannot include components."),
            2,
        ));
    }
    let exp_before = trim_token(obj.get("expected_before_sha256"));
    if exp_before.as_deref().is_some_and(|s| !is_lower_sha256(s)) {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            format!("Maintenance action {index} expected_before_sha256 is invalid."),
            2,
        ));
    }

    let mut out = Map::new();
    out.insert(
        "action_id".to_string(),
        json!(require_scope_token(
            obj.get("action_id"),
            &format!("actions[{index}].action_id")
        )?),
    );
    out.insert("action".to_string(), json!(action));
    out.insert("table".to_string(), json!(table));
    out.insert(
        "id".to_string(),
        json!(require_scope_token(
            obj.get("id"),
            &format!("actions[{index}].id")
        )?),
    );
    out.insert(
        "version".to_string(),
        json!(require_scope_token(
            obj.get("version"),
            &format!("actions[{index}].version")
        )?),
    );
    out.insert("expected_user_id".to_string(), json!(exp_uid));
    out.insert("expected_state_code".to_string(), json!(0));
    out.insert(
        "reason_code".to_string(),
        json!(require_scope_token(
            obj.get("reason_code"),
            &format!("actions[{index}].reason_code")
        )?),
    );
    out.insert(
        "reason".to_string(),
        json!(require_scope_token(
            obj.get("reason"),
            &format!("actions[{index}].reason")
        )?),
    );
    out.insert("evidence".to_string(), Value::Array(evidence.clone()));
    if let Some(dp) = desired_path {
        out.insert("desired_payload_path".to_string(), json!(dp));
    }
    if let Some(eb) = exp_before {
        out.insert("expected_before_sha256".to_string(), json!(eb));
    }
    if deriv {
        out.insert(
            "components".to_string(),
            json!(DERIVATIVE_REBUILD_COMPONENTS),
        );
    }
    Ok(Value::Object(out))
}

fn parse_maintenance_scope(
    value: &Value,
    expected_operation: Option<&str>,
) -> Result<Value, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            "Maintenance scope must use schema_version=1 and include account.",
            2,
        ));
    };
    let Some(acc) = obj.get("account").and_then(Value::as_object) else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            "Maintenance scope must use schema_version=1 and include account.",
            2,
        ));
    };
    if obj.get("schema_version").and_then(Value::as_i64) != Some(1) {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            "Maintenance scope must use schema_version=1 and include account.",
            2,
        ));
    }
    let operation = require_scope_token(obj.get("operation"), "operation")?;
    if !MAINTENANCE_OPERATIONS.contains(&operation.as_str()) {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_OPERATION_UNSUPPORTED",
            format!("Unsupported maintenance operation: {operation}"),
            2,
        ));
    }
    if let Some(exp) = expected_operation
        && operation != exp
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_OPERATION_MISMATCH",
            format!("Scope operation {operation} does not match requested operation {exp}."),
            2,
        ));
    }
    let user_id = require_scope_token(acc.get("user_id"), "account.user_id")?;
    let Some(raw_actions) = obj.get("actions").and_then(Value::as_array) else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            "Maintenance scope actions must be a non-empty array.",
            2,
        ));
    };
    if raw_actions.is_empty() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_SCOPE_INVALID",
            "Maintenance scope actions must be a non-empty array.",
            2,
        ));
    }
    let mut actions = Vec::with_capacity(raw_actions.len());
    for (idx, a) in raw_actions.iter().enumerate() {
        actions.push(parse_scope_action(a, idx, &user_id, &operation)?);
    }
    let target_mode = trim_token(obj.get("target_mode"));
    if (operation == "rebuild-derivatives" && target_mode.as_deref() != Some("owner_draft"))
        || (operation != "rebuild-derivatives" && target_mode.is_some())
    {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_TARGET_MODE_INVALID",
            "rebuild-derivatives requires target_mode=owner_draft; other operations forbid target_mode.",
            2,
            json!({ "operation": operation, "target_mode": target_mode }),
        ));
    }
    if obj.contains_key("alias_batches") {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_OPERATION_UNSUPPORTED",
            "Specialized repair batches are not supported.",
            2,
        ));
    }
    if operation == "rebuild-derivatives" && actions.len() != 1 {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_DERIVATIVE_ACTION_COUNT_INVALID",
            "rebuild-derivatives requires exactly one action.",
            2,
        ));
    }

    let mut action_ids = BTreeSet::new();
    let mut row_keys = BTreeSet::new();
    let mut payload_names = BTreeSet::new();
    for a in &actions {
        let aid = a["action_id"].as_str().unwrap();
        if !action_ids.insert(aid.to_string()) {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_ID_DUPLICATE",
                format!("Duplicate maintenance action_id: {aid}"),
                2,
            ));
        }
        let rk = maintenance_row_key(
            a["table"].as_str().unwrap(),
            a["id"].as_str().unwrap(),
            a["version"].as_str().unwrap(),
        );
        if !row_keys.insert(rk) {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_TARGET_DUPLICATE",
                format!(
                    "Multiple maintenance actions target the same row: {}",
                    a["id"].as_str().unwrap()
                ),
                2,
            ));
        }
        let pname = safe_action_file_name(aid);
        if !payload_names.insert(pname.clone()) {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_FILENAME_COLLISION",
                format!("Maintenance action ids collide as payload filenames: {pname}"),
                2,
            ));
        }
    }

    let mut acc_out = Map::new();
    acc_out.insert("user_id".to_string(), json!(user_id));
    if let Some(email) = trim_token(acc.get("email")) {
        acc_out.insert("email".to_string(), json!(email));
    }
    let mut out = Map::new();
    out.insert("schema_version".to_string(), json!(1));
    out.insert(
        "task_id".to_string(),
        json!(require_scope_token(obj.get("task_id"), "task_id")?),
    );
    out.insert("operation".to_string(), json!(operation));
    out.insert("account".to_string(), Value::Object(acc_out));
    if let Some(run_id) = trim_token(obj.get("source_import_run_id")) {
        out.insert("source_import_run_id".to_string(), json!(run_id));
    }
    if let Some(lin) = obj.get("source_lineage") {
        out.insert("source_lineage".to_string(), lin.clone());
    }
    if target_mode.as_deref() == Some("owner_draft") {
        out.insert("target_mode".to_string(), json!("owner_draft"));
    }
    out.insert("actions".to_string(), Value::Array(actions));
    Ok(Value::Object(out))
}

fn compute_plan_sha256(plan: &Value) -> String {
    let mut body = plan.as_object().unwrap().clone();
    body.insert("plan_sha256".to_string(), json!(""));
    sha256_json(&Value::Object(body))
}

// --- Derivative snapshot / submit / status proof validation ---

fn deriv_err(msg: &str, details: Option<Value>) -> AppError {
    match details {
        Some(d) => {
            AppError::cli_with_details("DATASET_MAINTENANCE_DERIVATIVE_PROOF_INVALID", msg, 1, d)
        }
        None => AppError::cli("DATASET_MAINTENANCE_DERIVATIVE_PROOF_INVALID", msg, 1),
    }
}

fn require_deriv_token(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    trim_token(value)
        .ok_or_else(|| deriv_err(&format!("{label} must be a non-empty string."), None))
}

fn require_deriv_sha256(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let s = require_deriv_token(value, label)?;
    if !is_lower_sha256(&s) {
        return Err(deriv_err(
            &format!("{label} must be a lowercase SHA-256 digest."),
            None,
        ));
    }
    Ok(s)
}

fn nullable_deriv_sha256(value: Option<&Value>, label: &str) -> Result<Option<String>, AppError> {
    if matches!(value, Some(Value::Null)) {
        return Ok(None);
    }
    Ok(Some(require_deriv_sha256(value, label)?))
}

fn nullable_deriv_ts(value: Option<&Value>, label: &str) -> Result<Option<String>, AppError> {
    if matches!(value, Some(Value::Null)) {
        return Ok(None);
    }
    let s = require_deriv_token(value, label)?;
    if parse_strict_iso_utc_ms(&s).is_none() {
        return Err(deriv_err(
            &format!("{label} must be an ISO timestamp or null."),
            None,
        ));
    }
    Ok(Some(s))
}

fn parse_deriv_status_token(value: Option<&Value>, label: &str) -> Result<String, AppError> {
    let s = require_deriv_token(value, label)?;
    if !matches!(
        s.as_str(),
        "queued"
            | "dispatching"
            | "markdown_pending"
            | "embedding_pending"
            | "completed"
            | "stale"
            | "failed"
    ) {
        return Err(deriv_err(
            &format!("{label} is not a supported derivative rebuild status."),
            None,
        ));
    }
    Ok(s)
}

fn parse_derivative_snapshot_response(
    value: &Value,
    expected_id: &str,
    expected_version: &str,
    expected_user_id: &str,
) -> Result<Value, AppError> {
    let Some(body) = value.as_object() else {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_snapshot returned an invalid response envelope.",
            Some(value.clone()),
        ));
    };
    if body.get("ok") != Some(&Value::Bool(true))
        || body.get("command").and_then(Value::as_str)
            != Some("cmd_dataset_derivative_rebuild_snapshot")
    {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_snapshot returned an invalid response envelope.",
            Some(value.clone()),
        ));
    }
    if body.get("schema_version").and_then(Value::as_str) != Some("dataset-derivative-snapshot.v1")
        || body.get("table").and_then(Value::as_str) != Some("processes")
        || body.get("id").and_then(Value::as_str) != Some(expected_id)
        || body.get("version").and_then(Value::as_str) != Some(expected_version)
        || body.get("user_id").and_then(Value::as_str) != Some(expected_user_id)
        || body.get("state_code").and_then(Value::as_i64) != Some(0)
    {
        return Err(deriv_err(
            "Derivative snapshot identity, owner, state, or schema is invalid.",
            Some(value.clone()),
        ));
    }
    let Some(modified_at) =
        nullable_deriv_ts(body.get("modified_at"), "Derivative snapshot modified_at")?
    else {
        return Err(deriv_err(
            "Derivative snapshot modified_at must be non-null.",
            None,
        ));
    };
    let json_sha =
        require_deriv_sha256(body.get("json_sha256"), "Derivative snapshot json_sha256")?;
    let json_ord_sha = require_deriv_sha256(
        body.get("json_ordered_sha256"),
        "Derivative snapshot json_ordered_sha256",
    )?;
    if json_sha != json_ord_sha {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_DERIVATIVE_PRIMARY_MISMATCH",
            "Derivative snapshot json and json_ordered hashes must match.",
            1,
            json!({ "json_sha256": json_sha, "json_ordered_sha256": json_ord_sha }),
        ));
    }
    Ok(json!({
        "schema_version": "dataset-derivative-snapshot.v1",
        "table": "processes",
        "id": expected_id,
        "version": expected_version,
        "user_id": expected_user_id,
        "state_code": 0,
        "modified_at": modified_at,
        "json_sha256": json_sha,
        "json_ordered_sha256": json_ord_sha,
        "extracted_md_sha256": nullable_deriv_sha256(body.get("extracted_md_sha256"), "Derivative snapshot extracted_md_sha256")?,
        "embedding_ft_sha256": nullable_deriv_sha256(body.get("embedding_ft_sha256"), "Derivative snapshot embedding_ft_sha256")?,
        "embedding_ft_at": nullable_deriv_ts(body.get("embedding_ft_at"), "Derivative snapshot embedding_ft_at")?,
        "snapshot_sha256": require_deriv_sha256(body.get("snapshot_sha256"), "Derivative snapshot snapshot_sha256")?,
    }))
}

fn valid_derivative_snapshot(value: Option<&Value>, action: &Value) -> bool {
    let Some(obj) = value.and_then(Value::as_object) else {
        return false;
    };
    let req_ok = [
        obj.get("json_sha256"),
        obj.get("json_ordered_sha256"),
        obj.get("snapshot_sha256"),
    ]
    .iter()
    .all(|v| v.and_then(Value::as_str).is_some_and(is_lower_sha256));
    let null_ok = [
        obj.get("extracted_md_sha256"),
        obj.get("embedding_ft_sha256"),
    ]
    .iter()
    .all(|v| {
        matches!(v, Some(Value::Null)) || v.and_then(Value::as_str).is_some_and(is_lower_sha256)
    });
    let emb_at_ok = match obj.get("embedding_ft_at") {
        Some(Value::Null) => true,
        Some(Value::String(s)) => parse_strict_iso_utc_ms(s).is_some(),
        _ => false,
    };
    let mod_at = obj.get("modified_at").and_then(Value::as_str);
    obj.get("schema_version").and_then(Value::as_str) == Some("dataset-derivative-snapshot.v1")
        && obj.get("table").and_then(Value::as_str) == Some("processes")
        && obj.get("id") == action.get("id")
        && obj.get("version") == action.get("version")
        && obj.get("user_id") == action.get("expected_user_id")
        && obj.get("state_code").and_then(Value::as_i64) == Some(0)
        && mod_at.is_some_and(|s| {
            Some(s) == action["before"]["modified_at"].as_str()
                && parse_strict_iso_utc_ms(s).is_some()
        })
        && req_ok
        && null_ok
        && obj.get("json_sha256") == obj.get("json_ordered_sha256")
        && emb_at_ok
}

fn parse_derivative_submit_response(value: &Value, plan: &Value) -> Result<Value, AppError> {
    let Some(body) = value.as_object() else {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_plan_guarded returned an invalid response envelope.",
            Some(value.clone()),
        ));
    };
    if body.get("ok") != Some(&Value::Bool(true))
        || body.get("command").and_then(Value::as_str)
            != Some("cmd_dataset_derivative_rebuild_plan_guarded")
    {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_plan_guarded returned an invalid response envelope.",
            Some(value.clone()),
        ));
    }
    let status = parse_deriv_status_token(body.get("status"), "Derivative submit status")?;
    if body.get("schema_version").and_then(Value::as_str)
        != Some("dataset-derivative-rebuild-plan.v1")
        || body.get("plan_sha256") != plan.get("plan_sha256")
        || body.get("operation_id") != plan.get("operation_id")
        || body.get("target_visibility").and_then(Value::as_str) != Some("owner_draft")
        || body.get("action_count").and_then(Value::as_i64) != Some(1)
        || body.get("accepted_count").and_then(Value::as_i64) != Some(1)
        || body
            .get("idempotent_replay")
            .and_then(Value::as_bool)
            .is_none()
        || status != "queued"
    {
        return Err(deriv_err(
            "Derivative submit response does not match the approved plan.",
            Some(value.clone()),
        ));
    }
    let summary_audit_id =
        require_deriv_token(body.get("summary_audit_id"), "Derivative summary_audit_id")?;
    let database_audit_id = require_deriv_token(
        body.get("database_audit_id"),
        "Derivative database_audit_id",
    )?;
    if !is_positive_integer_text(&summary_audit_id) || !is_positive_integer_text(&database_audit_id)
    {
        return Err(deriv_err(
            "Derivative audit ids must be numeric strings safe from JSON precision loss.",
            None,
        ));
    }
    Ok(json!({
        "schema_version": "dataset-derivative-rebuild-plan.v1",
        "plan_sha256": plan["plan_sha256"],
        "operation_id": plan["operation_id"],
        "target_visibility": "owner_draft",
        "plan_request_sha256": require_deriv_sha256(body.get("plan_request_sha256"), "Derivative plan_request_sha256")?,
        "idempotent_replay": body["idempotent_replay"].as_bool().unwrap(),
        "action_count": 1,
        "accepted_count": 1,
        "summary_audit_id": summary_audit_id,
        "request_id": require_deriv_token(body.get("request_id"), "Derivative request_id")?,
        "status": status,
        "action_request_sha256": require_deriv_sha256(body.get("action_request_sha256"), "Derivative action_request_sha256")?,
        "database_audit_id": database_audit_id,
    }))
}

fn parse_derivative_status_response(
    value: &Value,
    plan: &Value,
    submit: &Value,
) -> Result<Value, AppError> {
    let action = &plan["actions"][0];
    let Some(body) = value.as_object() else {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_read returned an invalid response envelope.",
            Some(value.clone()),
        ));
    };
    if body.get("ok") != Some(&Value::Bool(true))
        || body.get("command").and_then(Value::as_str)
            != Some("cmd_dataset_derivative_rebuild_read")
    {
        return Err(deriv_err(
            "cmd_dataset_derivative_rebuild_read returned an invalid response envelope.",
            Some(value.clone()),
        ));
    }
    let status = parse_deriv_status_token(body.get("status"), "Derivative read status")?;
    let phase = require_deriv_token(body.get("phase"), "Derivative read phase")?;
    if body.get("schema_version").and_then(Value::as_str)
        != Some("dataset-derivative-rebuild-status.v1")
        || body.get("request_id") != submit.get("request_id")
        || body.get("plan_sha256") != plan.get("plan_sha256")
        || body.get("operation_id") != plan.get("operation_id")
        || body.get("action_id") != action.get("action_id")
        || body.get("table").and_then(Value::as_str) != Some("processes")
        || body.get("id") != action.get("id")
        || body.get("version") != action.get("version")
        || body.get("plan_request_sha256") != submit.get("plan_request_sha256")
        || body.get("action_request_sha256") != submit.get("action_request_sha256")
        || body.get("database_audit_id") != submit.get("database_audit_id")
        || body.get("summary_audit_id") != submit.get("summary_audit_id")
    {
        return Err(deriv_err(
            "Derivative status response does not match the accepted request proof.",
            Some(value.clone()),
        ));
    }
    let completed_snap = nullable_deriv_sha256(
        body.get("completed_snapshot_sha256"),
        "Derivative completed_snapshot_sha256",
    )?;
    let completed_at = nullable_deriv_ts(body.get("completed_at"), "Derivative completed_at")?;
    let fence_active = body.get("fence_active").and_then(Value::as_bool);
    let err_ok = matches!(
        body.get("error"),
        Some(Value::Null) | Some(Value::Object(_))
    );
    let valid_term = fence_active.is_some()
        && err_ok
        && if status == "completed" {
            completed_snap.is_some()
                && completed_at.is_some()
                && body.get("error") == Some(&Value::Null)
                && fence_active == Some(false)
        } else {
            completed_snap.is_none() && completed_at.is_none()
        };
    if !valid_term {
        return Err(deriv_err(
            "Derivative status terminal proof is invalid.",
            Some(value.clone()),
        ));
    }
    Ok(json!({
        "schema_version": "dataset-derivative-rebuild-status.v1",
        "request_id": submit["request_id"],
        "plan_sha256": plan["plan_sha256"],
        "operation_id": plan["operation_id"],
        "action_id": action["action_id"],
        "table": "processes",
        "id": action["id"],
        "version": action["version"],
        "status": status,
        "phase": phase,
        "fence_active": fence_active.unwrap(),
        "plan_request_sha256": submit["plan_request_sha256"],
        "action_request_sha256": submit["action_request_sha256"],
        "database_audit_id": submit["database_audit_id"],
        "summary_audit_id": submit["summary_audit_id"],
        "completed_snapshot_sha256": completed_snap,
        "completed_at": completed_at,
        "error": body["error"],
    }))
}

fn derivative_proof_identity(proof: &Value) -> String {
    sha256_json(&json!({
        "schema_version": proof["schema_version"],
        "plan_sha256": proof["plan_sha256"],
        "operation_id": proof["operation_id"],
        "target_visibility": proof["target_visibility"],
        "plan_request_sha256": proof["plan_request_sha256"],
        "action_count": proof["action_count"],
        "accepted_count": proof["accepted_count"],
        "summary_audit_id": proof["summary_audit_id"],
        "request_id": proof["request_id"],
        "action_request_sha256": proof["action_request_sha256"],
        "database_audit_id": proof["database_audit_id"],
    }))
}

fn parse_maintenance_plan(value: &Value) -> Result<Value, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            "Maintenance plan is not a valid schema_version=1 plan.",
            2,
        ));
    };
    if obj.get("schema_version").and_then(Value::as_i64) != Some(1)
        || !obj.get("actions").is_some_and(Value::is_array)
        || !obj.get("protected_rows").is_some_and(Value::is_array)
        || !obj.get("blockers").is_some_and(Value::is_array)
        || !obj.get("account").is_some_and(Value::is_object)
        || !obj.get("artifacts").is_some_and(Value::is_object)
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            "Maintenance plan is not a valid schema_version=1 plan.",
            2,
        ));
    }
    if obj.contains_key("alias_batches") {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_OPERATION_UNSUPPORTED",
            "Specialized repair plans are not supported.",
            2,
        ));
    }
    if let Some(sc) = obj.get("snapshot_completeness")
        && !is_valid_snapshot_completeness(sc, MAINTENANCE_SCAN_TABLES)
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            "Maintenance plan snapshot completeness proof is invalid.",
            2,
        ));
    }
    let expected = compute_plan_sha256(value);
    if obj.get("plan_sha256").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PLAN_HASH_MISMATCH",
            "Maintenance plan hash does not match its canonical contents.",
            2,
            json!({ "expected": expected, "received": obj.get("plan_sha256") }),
        ));
    }

    let mut scope_probe = Map::new();
    scope_probe.insert("schema_version".to_string(), json!(1));
    scope_probe.insert(
        "task_id".to_string(),
        obj.get("task_id").cloned().unwrap_or(Value::Null),
    );
    scope_probe.insert(
        "operation".to_string(),
        obj.get("operation").cloned().unwrap_or(Value::Null),
    );
    scope_probe.insert("account".to_string(), obj["account"].clone());
    if let Some(rid) = trim_token(obj.get("source_import_run_id")) {
        scope_probe.insert("source_import_run_id".to_string(), json!(rid));
    }
    if let Some(lin) = obj.get("source_lineage") {
        scope_probe.insert("source_lineage".to_string(), lin.clone());
    }
    if let Some(tm) = trim_token(obj.get("target_mode")) {
        scope_probe.insert("target_mode".to_string(), json!(tm));
    }
    scope_probe.insert("actions".to_string(), obj["actions"].clone());
    let op_str = obj.get("operation").and_then(Value::as_str);
    let norm_scope = parse_maintenance_scope(&Value::Object(scope_probe), op_str)?;
    let norm_actions = norm_scope["actions"].as_array().unwrap();
    let plan_actions = obj["actions"].as_array().unwrap();

    let mut ordinals = BTreeSet::new();
    let mut flattened_blockers = Vec::new();
    for (idx, action) in plan_actions.iter().enumerate() {
        let aobj = action.as_object().unwrap();
        let ord = aobj.get("ordinal").and_then(Value::as_i64);
        let status = aobj.get("status").and_then(Value::as_str);
        if norm_actions.get(idx).and_then(|n| n.get("action_id")) != aobj.get("action_id")
            || ord.is_none_or(|o| o < 0 || !ordinals.insert(o))
            || !matches!(status, Some("ready") | Some("blocked"))
            || !aobj.get("blockers").is_some_and(Value::is_array)
            || !aobj.get("rollback").is_some_and(Value::is_object)
        {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PLAN_INVALID",
                "Maintenance plan contains an invalid action contract.",
                2,
                json!({ "index": idx, "action_id": aobj.get("action_id") }),
            ));
        }
        let ablockers = aobj["blockers"].as_array().unwrap();
        flattened_blockers.extend(ablockers.iter().cloned());
        let act_kind = aobj["action"].as_str().unwrap();

        if status == Some("ready") {
            let Some(before) = aobj.get("before").and_then(Value::as_object) else {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_PLAN_INVALID",
                    "Ready maintenance plan action has an invalid before snapshot.",
                    2,
                    json!({ "action_id": aobj["action_id"] }),
                ));
            };
            if before.get("table") != aobj.get("table")
                || before.get("id") != aobj.get("id")
                || before.get("version") != aobj.get("version")
                || before.get("user_id") != aobj.get("expected_user_id")
                || before.get("state_code").and_then(Value::as_i64) != Some(0)
                || !before.get("json_ordered").is_some_and(Value::is_object)
                || !before.get("row_sha256").is_some_and(Value::is_string)
                || !before.get("payload_sha256").is_some_and(Value::is_string)
                || !ablockers.is_empty()
            {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_PLAN_INVALID",
                    "Ready maintenance plan action has an invalid before snapshot.",
                    2,
                    json!({ "action_id": aobj["action_id"] }),
                ));
            }
            let rrow = RemoteRow {
                table: before["table"].as_str().unwrap().to_string(),
                id: before["id"].as_str().unwrap().to_string(),
                version: before["version"].as_str().unwrap().to_string(),
                user_id: trim_token(before.get("user_id")),
                state_code: before.get("state_code").and_then(Value::as_i64),
                modified_at: trim_token(before.get("modified_at")),
                json_ordered: before.get("json_ordered").cloned(),
                model_id: trim_token(before.get("model_id")),
                rule_verification: before.get("rule_verification").and_then(Value::as_bool),
            };
            if before["row_sha256"].as_str() != Some(rrow.row_sha256().as_str())
                || before["payload_sha256"].as_str() != rrow.payload_sha256().as_deref()
            {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_PLAN_INVALID",
                    "Ready maintenance plan action before snapshot hash is invalid.",
                    2,
                    json!({ "action_id": aobj["action_id"] }),
                ));
            }
            let rb = aobj["rollback"].as_object().unwrap();
            let exp_strat = match act_kind {
                "save_draft" => "save_before_snapshot",
                "delete" => "restore_deleted_before_snapshot",
                _ => "none_derivative_only",
            };
            let rb_ok = if act_kind == "rebuild_derivatives" {
                rb.get("strategy").and_then(Value::as_str) == Some(exp_strat)
                    && rb.get("before_payload_sha256") == Some(&Value::Null)
                    && rb.get("before_payload") == Some(&Value::Null)
                    && rb.get("model_id") == Some(&Value::Null)
                    && rb.get("rule_verification") == Some(&Value::Null)
            } else {
                rb.get("strategy").and_then(Value::as_str) == Some(exp_strat)
                    && rb.get("before_payload_sha256") == before.get("payload_sha256")
                    && rb.get("before_payload").is_some_and(|bp| {
                        bp.is_object()
                            && Some(sha256_json(bp).as_str()) == before["payload_sha256"].as_str()
                    })
                    && rb.get("model_id") == before.get("model_id")
                    && rb.get("rule_verification") == before.get("rule_verification")
            };
            if !rb_ok {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_PLAN_INVALID",
                    "Ready maintenance plan action rollback snapshot is invalid.",
                    2,
                    json!({ "action_id": aobj["action_id"] }),
                ));
            }
        }
        let dp_bad = if act_kind == "save_draft" && status == Some("ready") {
            !aobj
                .get("desired_payload")
                .and_then(Value::as_object)
                .is_some_and(|dp| {
                    dp.get("path").is_some_and(Value::is_string)
                        && dp
                            .get("sha256")
                            .and_then(Value::as_str)
                            .is_some_and(is_lower_sha256)
                })
        } else {
            act_kind != "save_draft" && aobj.get("desired_payload") != Some(&Value::Null)
        };
        if dp_bad {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PLAN_INVALID",
                "Maintenance plan action desired payload contract is invalid.",
                2,
                json!({ "action_id": aobj["action_id"] }),
            ));
        }
    }

    let summary_ok = obj
        .get("summary")
        .and_then(Value::as_object)
        .is_some_and(|s| {
            let count_kind = |k: &str| {
                plan_actions
                    .iter()
                    .filter(|a| a["action"].as_str() == Some(k))
                    .count() as u64
            };
            s.get("actions").and_then(Value::as_u64) == Some(plan_actions.len() as u64)
                && s.get("save_draft").and_then(Value::as_u64) == Some(count_kind("save_draft"))
                && s.get("delete").and_then(Value::as_u64) == Some(count_kind("delete"))
                && s.get("update_json_ordered")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
                && s.get("rebuild_derivatives")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == count_kind("rebuild_derivatives")
                && s.get("atomic_batches").and_then(Value::as_u64).unwrap_or(0) == 0
                && s.get("scaled_exchanges")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
                && s.get("scaled_amount_fields")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
                && s.get("unrelated_exchanges_preserved")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    == 0
                && s.get("protected_rows").and_then(Value::as_u64)
                    == Some(obj["protected_rows"].as_array().unwrap().len() as u64)
                && s.get("blockers").and_then(Value::as_u64)
                    == Some(obj["blockers"].as_array().unwrap().len() as u64)
                && s.get("current_reference_impacts")
                    .and_then(Value::as_u64)
                    .is_some()
                && s.get("projected_reference_impacts")
                    .and_then(Value::as_u64)
                    .is_some()
        });
    let plan_blockers = obj["blockers"].as_array().unwrap();
    let ready = obj.get("status").and_then(Value::as_str) == Some("ready")
        && plan_blockers.is_empty()
        && flattened_blockers.is_empty()
        && plan_actions
            .iter()
            .all(|a| a["status"].as_str() == Some("ready"));
    let blocked = obj.get("status").and_then(Value::as_str) == Some("blocked")
        && !plan_blockers.is_empty()
        && !flattened_blockers.is_empty()
        && plan_actions
            .iter()
            .any(|a| a["status"].as_str() == Some("blocked"));
    if !summary_ok
        || (!ready && !blocked)
        || sha256_json(&obj["blockers"]) != sha256_json(&Value::Array(flattened_blockers))
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            "Maintenance plan status or blocker contract is inconsistent.",
            2,
        ));
    }

    if obj["operation"].as_str() == Some("rebuild-derivatives") {
        let a = &plan_actions[0];
        let valid_deriv = obj.get("target_mode").and_then(Value::as_str) == Some("owner_draft")
            && plan_actions.len() == 1
            && obj["artifacts"]
                .get("derivative_baseline")
                .and_then(Value::as_str)
                == Some("derivative-baseline.json")
            && a["action"].as_str() == Some("rebuild_derivatives")
            && a["table"].as_str() == Some("processes")
            && sha256_json(&a["components"]) == sha256_json(&json!(DERIVATIVE_REBUILD_COMPONENTS))
            && a["desired_payload"].is_null()
            && a["rollback"]["strategy"].as_str() == Some("none_derivative_only")
            && (a["status"].as_str() == Some("blocked")
                || valid_derivative_snapshot(a.get("derivative_before"), a));
        if !valid_deriv {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_PLAN_INVALID",
                "Maintenance derivative rebuild plan contract is inconsistent.",
                2,
            ));
        }
    } else if plan_actions
        .iter()
        .any(|a| a.get("derivative_before").is_some())
        || obj["artifacts"].get("derivative_baseline").is_some()
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            "Non-derivative maintenance plan contains derivative-only fields.",
            2,
        ));
    }
    Ok(value.clone())
}

// --- Reference impacts & projected fingerprints ---

fn reference_impacts(rows: &[RemoteRow], deletes: &[&Value], phase: &str) -> Vec<Value> {
    let payload_rows: Vec<&RemoteRow> = rows.iter().filter(|r| r.json_ordered.is_some()).collect();
    let payload_vals: Vec<&Value> = payload_rows
        .iter()
        .map(|r| r.json_ordered.as_ref().unwrap())
        .collect();
    let refs = collect_remote_references(&payload_vals);
    let mut impacts = Vec::new();
    for r in refs.into_iter().filter(|r| r.role == "reference") {
        let (Some(rtbl), Some(rid)) = (r.table, r.id.as_deref()) else {
            continue;
        };
        let src = payload_rows[r.row_index];
        for tgt in deletes {
            let same = rtbl == tgt["table"].as_str().unwrap()
                && rid == tgt["id"].as_str().unwrap()
                && r.version
                    .as_deref()
                    .is_none_or(|v| v == tgt["version"].as_str().unwrap());
            if same {
                impacts.push(json!({
                    "target_action_id": tgt["action_id"],
                    "target_table": tgt["table"],
                    "target_id": tgt["id"],
                    "target_version": tgt["version"],
                    "phase": phase,
                    "source_table": src.table,
                    "source_id": src.id,
                    "source_version": src.version,
                    "reference_path": r.path,
                    "reference_version": r.version,
                }));
            }
        }
    }
    impacts.sort_by(|l, r| {
        let key = |v: &Value| {
            format!(
                "{}\u{0000}{}\u{0000}{}\u{0000}{}\u{0000}{}",
                v["target_action_id"].as_str().unwrap(),
                v["source_table"].as_str().unwrap(),
                v["source_id"].as_str().unwrap(),
                v["source_version"].as_str().unwrap(),
                v["reference_path"].as_str().unwrap(),
            )
        };
        key(l).cmp(&key(r))
    });
    impacts
}

fn projected_reference_fingerprint(rows: &[RemoteRow]) -> Value {
    let payload_rows: Vec<&RemoteRow> = rows.iter().filter(|r| r.json_ordered.is_some()).collect();
    let payload_vals: Vec<&Value> = payload_rows
        .iter()
        .map(|r| r.json_ordered.as_ref().unwrap())
        .collect();
    let mut entries: Vec<Value> = collect_remote_references(&payload_vals)
        .into_iter()
        .filter(|r| r.role == "reference")
        .map(|r| {
            json!({
                "source": payload_rows[r.row_index].key(),
                "table": r.table,
                "id": r.id,
                "version": r.version,
                "path": r.path,
            })
        })
        .collect();
    entries.sort_by(|l, r| {
        serde_json::to_string(l)
            .unwrap()
            .cmp(&serde_json::to_string(r).unwrap())
    });
    Value::Array(entries)
}

fn load_desired_payload(plan_dir: &Path, action: &Value) -> Result<Value, AppError> {
    let Some(dp) = action.get("desired_payload").and_then(Value::as_object) else {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_INVALID",
            format!(
                "Maintenance action lacks desired payload: {}",
                action["action_id"].as_str().unwrap_or("")
            ),
            2,
        ));
    };
    let p = resolve_plan_artifact_path(
        plan_dir,
        dp["path"].as_str().unwrap(),
        "Maintenance desired payload path",
    )?;
    let payload = read_json_file(plan_dir, &p, "Maintenance desired payload")?;
    if !payload.is_object() || Some(sha256_json(&payload).as_str()) != dp["sha256"].as_str() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_DESIRED_PAYLOAD_HASH_MISMATCH",
            format!(
                "Desired payload hash mismatch for action {}.",
                action["action_id"].as_str().unwrap_or("")
            ),
            1,
        ));
    }
    Ok(payload)
}

// --- 1. dataset maintenance plan ---

fn make_blocker(action: &Value, code: &str, msg: &str, details: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("code".to_string(), json!(code));
    m.insert("message".to_string(), json!(msg));
    m.insert("action_id".to_string(), action["action_id"].clone());
    m.insert("table".to_string(), action["table"].clone());
    m.insert("id".to_string(), action["id"].clone());
    m.insert("version".to_string(), action["version"].clone());
    if let Some(d) = details {
        m.insert("details".to_string(), d);
    }
    Value::Object(m)
}

#[allow(clippy::too_many_arguments)]
fn run_maintenance_plan(
    scope_path_raw: &str,
    operation: &str,
    out_dir_raw: &str,
    page_size_opt: Option<usize>,
    timeout_opt: Option<u64>,
    now_ms: i64,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &(dyn HttpTransport + Sync),
    runner: &(dyn TidasRunner + Sync),
) -> Result<Value, AppError> {
    let scope_path = resolve_path(cwd, scope_path_raw);
    let out_dir = resolve_path(cwd, out_dir_raw);
    let page_size = normalize_page_size(page_size_opt, false)?;
    let timeout_ms = normalize_timeout_ms(timeout_opt, false)?;
    let generated_at =
        format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(now_ms.max(0) as u64));
    let raw_scope = read_json_file(cwd, &scope_path, "Maintenance scope")?;
    let scope = parse_maintenance_scope(&raw_scope, Some(operation))?;
    let ctx = resolve_remote_context(cwd, env, offline, timeout_ms, now_ms, transport, runner)?;

    let scope_uid = scope["account"]["user_id"].as_str().unwrap();
    if ctx.user_id != scope_uid {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_ACCOUNT_MISMATCH",
            "Current authenticated user does not match maintenance scope account.",
            1,
            json!({ "expected_user_id": scope_uid, "current_user_id": ctx.user_id }),
        ));
    }
    if let Some(exp_email) = scope["account"].get("email").and_then(Value::as_str)
        && normalize_email(exp_email) != normalize_email(&ctx.email)
    {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_ACCOUNT_EMAIL_MISMATCH",
            "Current authenticated email does not match maintenance scope account.",
            1,
            json!({ "expected_email": exp_email, "current_email": ctx.email }),
        ));
    }

    let (account_rows, source_urls, completeness) = fetch_account_rows(&ctx, scope_uid, page_size)?;
    let mut snapshot_pairs: Vec<(String, Value)> = account_rows
        .iter()
        .map(|r| (r.key(), r.snapshot_json()))
        .collect();
    snapshot_pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let snapshot_by_key: BTreeMap<String, Value> = snapshot_pairs.iter().cloned().collect();
    let snapshot_rows: Vec<Value> = snapshot_pairs.into_iter().map(|(_, v)| v).collect();

    let scope_dir = scope_path.parent().unwrap_or(cwd);
    let scope_actions = scope["actions"].as_array().unwrap();
    let mut desired_payloads: BTreeMap<String, Value> = BTreeMap::new();
    let mut action_plans: Vec<Value> = Vec::with_capacity(scope_actions.len());

    for (ordinal, action) in scope_actions.iter().enumerate() {
        let mut blockers = Vec::new();
        let table = action["table"].as_str().unwrap();
        let id = action["id"].as_str().unwrap();
        let version = action["version"].as_str().unwrap();
        let act_kind = action["action"].as_str().unwrap();
        let aid = action["action_id"].as_str().unwrap();

        let exact_rows = fetch_exact_rows(&ctx, table, id, version)?;
        if exact_rows.is_empty() {
            blockers.push(make_blocker(
                action,
                "TARGET_NOT_VISIBLE",
                "Exact target row is not visible under the current authenticated RLS session.",
                None,
            ));
        }
        if exact_rows.len() > 1 {
            blockers.push(make_blocker(
                action,
                "TARGET_NOT_UNIQUE",
                "Exact target lookup returned multiple rows.",
                None,
            ));
        }
        let before_row = exact_rows.first();
        let before_snap = before_row.map(RemoteRow::snapshot_json);
        if let Some(br) = before_row {
            let b_row_sha = br.row_sha256();
            if br.user_id.as_deref() != action["expected_user_id"].as_str() {
                blockers.push(make_blocker(
                    action,
                    "TARGET_OWNER_MISMATCH",
                    "Target row is not owned by the expected user.",
                    Some(json!({ "visible_user_id": br.user_id })),
                ));
            }
            if br.state_code != Some(0) {
                blockers.push(make_blocker(
                    action,
                    "TARGET_NOT_DRAFT",
                    "Target row is not a draft with state_code=0.",
                    Some(json!({ "visible_state_code": br.state_code })),
                ));
            }
            if br.json_ordered.is_none() {
                blockers.push(make_blocker(
                    action,
                    "TARGET_PAYLOAD_MISSING",
                    "Target row has no object json_ordered payload.",
                    None,
                ));
            }
            if let Some(exp_b) = action.get("expected_before_sha256").and_then(Value::as_str)
                && exp_b != b_row_sha
            {
                blockers.push(make_blocker(
                    action,
                    "EXPECTED_BEFORE_HASH_MISMATCH",
                    "Target row hash differs from scope.",
                    Some(json!({ "expected": exp_b, "actual": b_row_sha })),
                ));
            }
            let rk = maintenance_row_key(table, id, version);
            if snapshot_by_key
                .get(&rk)
                .and_then(|s| s["row_sha256"].as_str())
                != Some(b_row_sha.as_str())
            {
                blockers.push(make_blocker(
                    action,
                    "SNAPSHOT_DRIFT",
                    "Exact target row differs from the same-account visible snapshot.",
                    None,
                ));
            }
        }

        let mut desired_meta = Value::Null;
        if act_kind == "save_draft"
            && let Some(dp_raw) = action.get("desired_payload_path").and_then(Value::as_str)
        {
            let src_p = resolve_path(scope_dir, dp_raw);
            let raw_p = read_json_file(scope_dir, &src_p, "Maintenance desired payload")?;
            if !raw_p.is_object() {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_DESIRED_PAYLOAD_INVALID",
                    format!("Desired payload must be a JSON object: {}", src_p.display()),
                    2,
                ));
            }
            let rel_name = format!("payloads/{}.json", safe_action_file_name(aid));
            let dst_p = out_dir.join(&rel_name);
            write_immutable_json(&dst_p, &raw_p)?;
            desired_meta = json!({
                "path": rel_name,
                "sha256": sha256_json(&raw_p),
            });
            let (pid, pver) = maintenance_payload_identity(&raw_p);
            if pid.as_deref() != Some(id) || pver.as_deref() != Some(version) {
                blockers.push(make_blocker(
                    action,
                    "DESIRED_PAYLOAD_IDENTITY_MISMATCH",
                    "Desired payload root id/version does not match the target row.",
                    Some(json!({ "id": pid, "version": pver })),
                ));
            }
            if table == "flows" {
                for issue in collect_flow_reference_property_issues(raw_p.as_object().unwrap()) {
                    blockers.push(make_blocker(
                        action,
                        issue.code,
                        &issue.message,
                        Some(json!({ "path": issue.path })),
                    ));
                }
            }
            desired_payloads.insert(aid.to_string(), raw_p);
        }

        let mut deriv_before: Option<Value> = None;
        if act_kind == "rebuild_derivatives"
            && let Some(br) = before_row
            && blockers.is_empty()
        {
            let raw_snap = ctx.invoke_rpc(
                "cmd_dataset_derivative_rebuild_snapshot",
                &json!({ "p_table": "processes", "p_id": id, "p_version": version }),
            )?;
            let parsed = parse_derivative_snapshot_response(
                &raw_snap,
                id,
                version,
                action["expected_user_id"].as_str().unwrap(),
            )?;
            if parsed["modified_at"].as_str() != br.modified_at.as_deref() {
                blockers.push(make_blocker(
                    action,
                    "DERIVATIVE_PRIMARY_SNAPSHOT_DRIFT",
                    "Derivative snapshot modified_at differs from the lean account snapshot.",
                    Some(json!({
                        "account_snapshot_modified_at": br.modified_at,
                        "derivative_snapshot_modified_at": parsed["modified_at"],
                    })),
                ));
            }
            deriv_before = Some(parsed);
        }

        let mut act_obj = action.as_object().unwrap().clone();
        act_obj.insert("ordinal".to_string(), json!(ordinal));
        act_obj.insert(
            "status".to_string(),
            json!(if blockers.is_empty() {
                "ready"
            } else {
                "blocked"
            }),
        );
        act_obj.insert("before".to_string(), before_snap.unwrap_or(Value::Null));
        act_obj.insert("desired_payload".to_string(), desired_meta);
        act_obj.insert("blockers".to_string(), Value::Array(blockers));
        if let Some(db) = deriv_before {
            act_obj.insert("derivative_before".to_string(), db);
        }
        let is_deriv = act_kind == "rebuild_derivatives";
        act_obj.insert(
            "rollback".to_string(),
            json!({
                "strategy": match act_kind {
                    "save_draft" => "save_before_snapshot",
                    "delete" => "restore_deleted_before_snapshot",
                    _ => "none_derivative_only",
                },
                "before_payload_sha256": if is_deriv { Value::Null } else { json!(before_row.and_then(RemoteRow::payload_sha256)) },
                "before_payload": if is_deriv { Value::Null } else { before_row.and_then(|r| r.json_ordered.clone()).unwrap_or(Value::Null) },
                "model_id": if is_deriv { Value::Null } else { json!(before_row.and_then(|r| r.model_id.clone())) },
                "rule_verification": if is_deriv { Value::Null } else { json!(before_row.and_then(|r| r.rule_verification)) },
            }),
        );
        action_plans.push(Value::Object(act_obj));
    }

    // Compute projected rows & reference impacts
    let mut proj_map: BTreeMap<String, RemoteRow> =
        account_rows.iter().map(|r| (r.key(), r.clone())).collect();
    for a in &action_plans {
        let rk = maintenance_row_key(
            a["table"].as_str().unwrap(),
            a["id"].as_str().unwrap(),
            a["version"].as_str().unwrap(),
        );
        if a["action"].as_str() == Some("save_draft")
            && let Some(dp) = desired_payloads.get(a["action_id"].as_str().unwrap())
            && let Some(r) = proj_map.get_mut(&rk)
        {
            r.json_ordered = Some(dp.clone());
        } else if a["action"].as_str() == Some("delete") {
            proj_map.remove(&rk);
        }
    }
    let intended_rows: Vec<RemoteRow> = proj_map.into_values().collect();
    let delete_scope_actions: Vec<&Value> = scope_actions
        .iter()
        .filter(|a| a["action"].as_str() == Some("delete"))
        .collect();
    let current_impacts = reference_impacts(&account_rows, &delete_scope_actions, "current");
    let projected_impacts = reference_impacts(&intended_rows, &delete_scope_actions, "projected");

    for a in &mut action_plans {
        if a["action"].as_str() == Some("delete") {
            let aid = a["action_id"].as_str().unwrap().to_string();
            let hits: Vec<Value> = projected_impacts
                .iter()
                .filter(|imp| imp["target_action_id"].as_str() == Some(aid.as_str()))
                .cloned()
                .collect();
            if !hits.is_empty() {
                let b = make_blocker(
                    a,
                    "PROJECTED_INBOUND_REFERENCES",
                    &format!(
                        "Projected state still contains {} inbound reference(s) to this delete target.",
                        hits.len()
                    ),
                    Some(Value::Array(hits)),
                );
                a["blockers"].as_array_mut().unwrap().push(b);
                a["status"] = json!("blocked");
            }
        }
    }

    let all_blockers: Vec<Value> = action_plans
        .iter()
        .flat_map(|a| a["blockers"].as_array().unwrap().iter().cloned())
        .collect();
    let ready_keys: BTreeSet<String> = action_plans
        .iter()
        .filter(|a| !a["before"].is_null() && a["status"].as_str() == Some("ready"))
        .map(|a| {
            maintenance_row_key(
                a["table"].as_str().unwrap(),
                a["id"].as_str().unwrap(),
                a["version"].as_str().unwrap(),
            )
        })
        .collect();
    let blocked_keys: BTreeSet<String> = action_plans
        .iter()
        .filter(|a| !a["before"].is_null() && a["status"].as_str() == Some("blocked"))
        .map(|a| {
            maintenance_row_key(
                a["table"].as_str().unwrap(),
                a["id"].as_str().unwrap(),
                a["version"].as_str().unwrap(),
            )
        })
        .collect();
    let protected_list: Vec<Value> = snapshot_rows
        .iter()
        .filter(|r| {
            let rk = maintenance_row_key(
                r["table"].as_str().unwrap(),
                r["id"].as_str().unwrap(),
                r["version"].as_str().unwrap(),
            );
            !ready_keys.contains(&rk)
        })
        .map(|r| {
            let rk = maintenance_row_key(
                r["table"].as_str().unwrap(),
                r["id"].as_str().unwrap(),
                r["version"].as_str().unwrap(),
            );
            json!({
                "table": r["table"],
                "id": r["id"],
                "version": r["version"],
                "modified_at": r["modified_at"],
                "row_sha256": r["row_sha256"],
                "payload_sha256": r["payload_sha256"],
                "reason": if blocked_keys.contains(&rk) { "blocked_action_row" } else { "non_action_visible_row" },
            })
        })
        .collect();

    let scope_sha = sha256_json(&scope);
    let visible_snap_sha = sha256_json(&Value::Array(snapshot_rows.clone()));
    let proj_ref_sha = sha256_json(&projected_reference_fingerprint(&intended_rows));
    let mut artifacts = Map::new();
    artifacts.insert(
        "maintenance_scope".to_string(),
        json!("maintenance-scope.json"),
    );
    artifacts.insert(
        "rls_visible_snapshot".to_string(),
        json!("rls-visible-snapshot.json"),
    );
    artifacts.insert("protected_rows".to_string(), json!("protected-rows.jsonl"));
    artifacts.insert(
        "reference_impact_report".to_string(),
        json!("reference-impact-report.json"),
    );
    artifacts.insert(
        "maintenance_plan".to_string(),
        json!("maintenance-plan.json"),
    );
    artifacts.insert("dry_run_report".to_string(), json!("dry-run-report.json"));
    artifacts.insert("payload_dir".to_string(), json!("payloads"));
    if operation == "rebuild-derivatives" {
        artifacts.insert(
            "derivative_baseline".to_string(),
            json!("derivative-baseline.json"),
        );
    }

    let count_act = |k: &str| {
        action_plans
            .iter()
            .filter(|a| a["action"].as_str() == Some(k))
            .count()
    };
    let mut plan = json!({
        "schema_version": 1,
        "generated_at_utc": generated_at,
        "task_id": scope["task_id"],
        "operation": scope["operation"],
        "operation_id": format!("maintenance-{}", &scope_sha[..20]),
        "account": {
            "user_id": scope_uid,
            "email": ctx.email,
        },
        "source_import_run_id": scope.get("source_import_run_id").cloned().unwrap_or(Value::Null),
        "source_lineage": scope.get("source_lineage").cloned().unwrap_or(Value::Null),
        "target_mode": scope.get("target_mode").cloned().unwrap_or(Value::Null),
        "status": if all_blockers.is_empty() { "ready" } else { "blocked" },
        "scope_sha256": scope_sha,
        "visible_snapshot_sha256": visible_snap_sha,
        "snapshot_completeness": completeness,
        "projected_reference_sha256": proj_ref_sha,
        "plan_sha256": "",
        "summary": {
            "actions": action_plans.len(),
            "save_draft": count_act("save_draft"),
            "delete": count_act("delete"),
            "update_json_ordered": 0,
            "rebuild_derivatives": count_act("rebuild_derivatives"),
            "atomic_batches": 0,
            "scaled_exchanges": 0,
            "scaled_amount_fields": 0,
            "unrelated_exchanges_preserved": 0,
            "protected_rows": protected_list.len(),
            "blockers": all_blockers.len(),
            "current_reference_impacts": current_impacts.len(),
            "projected_reference_impacts": projected_impacts.len(),
        },
        "artifacts": Value::Object(artifacts),
        "actions": action_plans,
        "protected_rows": protected_list,
        "blockers": all_blockers,
    });
    let plan_sha = compute_plan_sha256(&plan);
    plan["plan_sha256"] = json!(plan_sha);

    write_immutable_json(&out_dir.join("maintenance-scope.json"), &scope)?;
    write_immutable_json(
        &out_dir.join("rls-visible-snapshot.json"),
        &json!({
            "schema_version": 1,
            "generated_at_utc": generated_at,
            "account": {
                "user_id": scope_uid,
                "email": ctx.email,
                "session_source": ctx.session_source,
            },
            "page_size": page_size,
            "completeness": plan["snapshot_completeness"],
            "source_urls": source_urls,
            "row_count": snapshot_rows.len(),
            "snapshot_sha256": plan["visible_snapshot_sha256"],
            "rows": snapshot_rows,
        }),
    )?;
    write_immutable_json_lines(
        &out_dir.join("protected-rows.jsonl"),
        plan["protected_rows"].as_array().unwrap(),
    )?;
    if operation == "rebuild-derivatives" {
        write_immutable_json(
            &out_dir.join("derivative-baseline.json"),
            plan["actions"][0]
                .get("derivative_before")
                .unwrap_or(&Value::Null),
        )?;
    }
    write_immutable_json(
        &out_dir.join("reference-impact-report.json"),
        &json!({
            "schema_version": 1,
            "generated_at_utc": generated_at,
            "plan_sha256": plan["plan_sha256"],
            "status": plan["status"],
            "current": current_impacts,
            "projected": projected_impacts,
            "projected_reference_sha256": plan["projected_reference_sha256"],
        }),
    )?;
    let dry_actions: Vec<Value> = plan["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let mut m = Map::new();
            m.insert("action_id".to_string(), a["action_id"].clone());
            m.insert("action".to_string(), a["action"].clone());
            m.insert("table".to_string(), a["table"].clone());
            m.insert("id".to_string(), a["id"].clone());
            m.insert("version".to_string(), a["version"].clone());
            m.insert("status".to_string(), a["status"].clone());
            m.insert("blockers".to_string(), a["blockers"].clone());
            if let Some(db) = a.get("derivative_before") {
                m.insert("derivative_before".to_string(), db.clone());
            }
            Value::Object(m)
        })
        .collect();
    write_immutable_json(
        &out_dir.join("dry-run-report.json"),
        &json!({
            "schema_version": 1,
            "generated_at_utc": generated_at,
            "status": plan["status"],
            "operation": plan["operation"],
            "target_mode": plan["target_mode"],
            "task_id": plan["task_id"],
            "plan_sha256": plan["plan_sha256"],
            "account": plan["account"],
            "snapshot_completeness": plan["snapshot_completeness"],
            "summary": plan["summary"],
            "actions": dry_actions,
            "blockers": plan["blockers"],
        }),
    )?;
    write_immutable_json(&out_dir.join("maintenance-plan.json"), &plan)?;
    Ok(plan)
}

// --- 2. dataset maintenance apply ---

fn parallel_delete_desired_sha256(action: &Value) -> String {
    sha256_json(&json!({
        "action": "delete",
        "table": action["table"],
        "id": action["id"],
        "version": action["version"],
        "desired": "absent",
    }))
}

fn parallel_delete_target_binding_sha256(plan: &Value) -> String {
    let items: Vec<Value> = plan["actions"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, a)| {
            json!({
                "index": index,
                "ordinal": a["ordinal"],
                "action_id": a["action_id"],
                "table": a["table"],
                "id": a["id"],
                "version": a["version"],
                "expected_user_id": a["expected_user_id"],
                "expected_state_code": a["expected_state_code"],
                "before_sha256": a["before"]["row_sha256"],
            })
        })
        .collect();
    sha256_json(&Value::Array(items))
}

fn assert_parallel_delete_plan(plan: &Value) -> Result<(), AppError> {
    let actions = plan["actions"].as_array().unwrap();
    let s = &plan["summary"];
    if plan["operation"].as_str() != Some("delete")
        || actions.is_empty()
        || actions
            .iter()
            .any(|a| a["action"].as_str() != Some("delete") || a["table"].as_str() != Some("flows"))
        || s["delete"].as_u64() != Some(actions.len() as u64)
        || s["save_draft"].as_u64() != Some(0)
        || s.get("update_json_ordered")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            != 0
        || s.get("rebuild_derivatives")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            != 0
        || s["current_reference_impacts"].as_u64() != Some(0)
        || s["projected_reference_impacts"].as_u64() != Some(0)
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PARALLEL_DELETE_PLAN_REQUIRED",
            "--max-parallel maintenance apply requires a non-empty flow delete-only plan with zero current and projected inbound references.",
            1,
        ));
    }
    Ok(())
}

fn invalid_global_proof(msg: &str, details: Option<Value>) -> AppError {
    match details {
        Some(d) => AppError::cli_with_details(
            "DATASET_MAINTENANCE_GLOBAL_INBOUND_PROOF_INVALID",
            msg,
            1,
            d,
        ),
        None => AppError::cli("DATASET_MAINTENANCE_GLOBAL_INBOUND_PROOF_INVALID", msg, 1),
    }
}

fn validate_global_inbound_proof(
    proof_path: &str,
    approve_proof: &str,
    plan: &Value,
    ctx: &RemoteContext<'_>,
) -> Result<Value, AppError> {
    if !Path::new(proof_path).is_absolute() {
        return Err(invalid_global_proof(
            "Global inbound proof path must be absolute.",
            None,
        ));
    }
    let text = fs::read_to_string(proof_path).map_err(|e| {
        invalid_global_proof(
            "Global inbound proof file could not be read.",
            Some(json!(e.to_string())),
        )
    })?;
    let sha = sha256_hex(text.as_bytes());
    if sha != approve_proof {
        return Err(invalid_global_proof(
            "Global inbound proof file SHA-256 does not match approval.",
            Some(json!({ "expected": approve_proof, "actual": sha })),
        ));
    }
    let val: Value = serde_json::from_str(&text).map_err(|e| {
        invalid_global_proof(
            "Global inbound proof is not valid JSON.",
            Some(json!(e.to_string())),
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(invalid_global_proof(
            "Global inbound proof must be a JSON object.",
            None,
        ));
    };
    let expected_binding = parallel_delete_target_binding_sha256(plan);
    let action_count = plan["actions"].as_array().unwrap().len() as u64;
    let captured_ms = obj
        .get("captured_at_utc")
        .and_then(Value::as_str)
        .and_then(parse_strict_iso_utc_ms);
    let age_ok = captured_ms.is_some_and(|ms| {
        let age = ctx.now_ms - ms;
        (-30_000..=GLOBAL_INBOUND_PROOF_MAX_AGE_MS).contains(&age)
    });
    let chunks = obj.get("chunks").and_then(Value::as_array);
    if obj.get("schema_version").and_then(Value::as_str)
        != Some("dataset-maintenance-global-inbound-proof.v1")
        || obj.get("status").and_then(Value::as_str) != Some("PASS_GLOBAL_ALL_PROCESS_INBOUND_ZERO")
        || obj.get("statement_kind").and_then(Value::as_str) != Some("SELECT")
        || obj.get("source").and_then(Value::as_str) != Some("supabase_select_only_raw_sql")
        || obj.get("process_scope").and_then(Value::as_str)
            != Some("all_process_rows_without_rls_restriction")
        || !age_ok
        || obj.get("project_ref").and_then(Value::as_str) != Some(ctx.project_ref.as_str())
        || obj.get("actor_user_id").and_then(Value::as_str) != Some(ctx.user_id.as_str())
        || obj.get("plan_sha256") != plan.get("plan_sha256")
        || obj.get("operation").and_then(Value::as_str) != Some("delete")
        || obj.get("target_table").and_then(Value::as_str) != Some("flows")
        || obj.get("target_count").and_then(Value::as_u64) != Some(action_count)
        || obj.get("target_binding_sha256").and_then(Value::as_str)
            != Some(expected_binding.as_str())
        || obj
            .get("global_process_rows")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            == 0
        || obj
            .get("global_exchange_rows")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            == 0
        || obj.get("inbound_exchanges").and_then(Value::as_u64) != Some(0)
        || obj
            .get("old_flow_identities_with_inbound")
            .and_then(Value::as_u64)
            != Some(0)
        || obj
            .get("process_identities_with_inbound")
            .and_then(Value::as_u64)
            != Some(0)
        || obj.get("p0").and_then(Value::as_u64) != Some(0)
        || obj.get("p1").and_then(Value::as_u64) != Some(0)
        || chunks.is_none_or(Vec::is_empty)
    {
        return Err(invalid_global_proof(
            "Global inbound proof metadata or zero-inbound result is invalid.",
            Some(json!({
                "expected_project_ref": ctx.project_ref,
                "expected_actor_user_id": ctx.user_id,
                "expected_plan_sha256": plan["plan_sha256"],
                "expected_target_count": action_count,
                "expected_target_binding_sha256": expected_binding,
            })),
        ));
    }

    let mut expected_start = 0u64;
    for (idx, chunk) in chunks.unwrap().iter().enumerate() {
        let Some(co) = chunk.as_object() else {
            return Err(invalid_global_proof(
                "Global inbound proof contains a non-object chunk.",
                Some(json!({ "index": idx })),
            ));
        };
        let end_ex = co.get("end_exclusive").and_then(Value::as_u64);
        let c_age_ok = co
            .get("captured_at_utc")
            .and_then(Value::as_str)
            .and_then(parse_strict_iso_utc_ms)
            .is_some_and(|ms| {
                (-30_000..=GLOBAL_INBOUND_PROOF_MAX_AGE_MS).contains(&(ctx.now_ms - ms))
            });
        let valid_chunk = co.get("index").and_then(Value::as_u64) == Some(idx as u64)
            && co.get("start").and_then(Value::as_u64) == Some(expected_start)
            && end_ex.is_some_and(|e| e > expected_start && e <= action_count)
            && co.get("target_count").and_then(Value::as_u64) == end_ex.map(|e| e - expected_start)
            && c_age_ok
            && co.get("inbound_exchanges").and_then(Value::as_u64) == Some(0)
            && co
                .get("old_flow_identities_with_inbound")
                .and_then(Value::as_u64)
                == Some(0)
            && co
                .get("process_identities_with_inbound")
                .and_then(Value::as_u64)
                == Some(0)
            && co.get("owner_draft_inbound").and_then(Value::as_u64) == Some(0)
            && co.get("public_inbound").and_then(Value::as_u64) == Some(0)
            && co.get("foreign_private_inbound").and_then(Value::as_u64) == Some(0)
            && co.get("other_state_inbound").and_then(Value::as_u64) == Some(0)
            && co
                .get("sql_sha256")
                .and_then(Value::as_str)
                .is_some_and(is_lower_sha256);
        if !valid_chunk {
            return Err(invalid_global_proof(
                "Global inbound proof contains an invalid or incomplete chunk.",
                Some(json!({ "index": idx, "expected_start": expected_start })),
            ));
        }
        expected_start = end_ex.unwrap();
    }
    if expected_start != action_count {
        return Err(invalid_global_proof(
            "Global inbound proof chunks do not cover every delete target.",
            Some(json!({ "expected_end": action_count, "actual_end": expected_start })),
        ));
    }
    let mut out = obj.clone();
    out.insert("proof_path".to_string(), json!(proof_path));
    out.insert("proof_sha256".to_string(), json!(sha));
    Ok(Value::Object(out))
}

fn assert_no_visible_process_inbound_refs(
    plan: &Value,
    rows: &[RemoteRow],
) -> Result<(usize, usize, String), AppError> {
    let actions = plan["actions"].as_array().unwrap();
    let targets: BTreeSet<String> = actions
        .iter()
        .map(|a| {
            format!(
                "{}\u{0000}{}",
                a["id"].as_str().unwrap(),
                a["version"].as_str().unwrap()
            )
        })
        .collect();
    let target_ids: BTreeSet<&str> = actions.iter().map(|a| a["id"].as_str().unwrap()).collect();
    let payload_rows: Vec<&RemoteRow> = rows
        .iter()
        .filter(|r| r.table == "processes" && r.json_ordered.is_some())
        .collect();
    let vals: Vec<&Value> = payload_rows
        .iter()
        .map(|r| r.json_ordered.as_ref().unwrap())
        .collect();
    let refs: Vec<RemoteRef> = collect_remote_references(&vals)
        .into_iter()
        .filter(|r| r.role == "reference" && r.table == Some("flows") && r.id.is_some())
        .collect();
    let inbound: Vec<Value> = refs
        .iter()
        .filter(|r| {
            let rid = r.id.as_deref().unwrap();
            match r.version.as_deref() {
                Some(v) => targets.contains(&format!("{rid}\u{0000}{v}")),
                None => target_ids.contains(rid),
            }
        })
        .map(|r| {
            json!({
                "row_index": r.row_index,
                "table": r.table,
                "id": r.id,
                "version": r.version,
                "path": r.path,
            })
        })
        .collect();
    if !inbound.is_empty() {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PARALLEL_DELETE_INBOUND_REFERENCES",
            "Parallel flow delete admission found visible process inbound references.",
            1,
            json!({
                "inbound_count": inbound.len(),
                "first": inbound.into_iter().take(20).collect::<Vec<_>>(),
            }),
        ));
    }
    let snap_items: Vec<Value> = payload_rows
        .iter()
        .map(|r| {
            json!({
                "table": r.table,
                "id": r.id,
                "version": r.version,
                "payload_sha256": sha256_json(r.json_ordered.as_ref().unwrap()),
            })
        })
        .collect();
    Ok((
        payload_rows.len(),
        refs.len(),
        sha256_json(&Value::Array(snap_items)),
    ))
}

struct ProgressState {
    successes: BTreeMap<String, Value>,
    latest_failures: BTreeMap<String, Value>,
}

fn parse_apply_progress(plan: &Value, path: &Path) -> Result<ProgressState, AppError> {
    let raw = read_json_lines_if_present(path)?;
    let actions_by_id: BTreeMap<&str, &Value> = plan["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["action_id"].as_str().unwrap(), a))
        .collect();
    let mut successes = BTreeMap::new();
    let mut latest_failures = BTreeMap::new();
    for val in raw {
        let Some(o) = val.as_object() else {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PROGRESS_INVALID",
                "Apply progress contains an invalid or foreign entry.",
                1,
                val,
            ));
        };
        let action = o
            .get("action_id")
            .and_then(Value::as_str)
            .and_then(|id| actions_by_id.get(id).copied());
        let ac = o.get("audit_context").and_then(Value::as_object);
        let res = o.get("result").and_then(Value::as_str);
        let valid = action.is_some_and(|a| {
            o.get("schema_version").and_then(Value::as_i64) == Some(1)
                && o.get("plan_sha256") == plan.get("plan_sha256")
                && o.get("operation_id") == plan.get("operation_id")
                && o.get("action") == a.get("action")
                && o.get("reason_code") == a.get("reason_code")
                && o.get("before_sha256").is_some_and(Value::is_string)
                && ac.is_some_and(|c| {
                    c.get("plan_sha256") == plan.get("plan_sha256")
                        && c.get("operation_id") == plan.get("operation_id")
                        && c.get("action_id") == a.get("action_id")
                        && c.get("reason_code") == a.get("reason_code")
                        && c.get("source").and_then(Value::as_str) == Some(AUDIT_SOURCE)
                        && !c.contains_key("target_mode")
                })
                && !o.contains_key("target_mode")
                && !o.contains_key("batch_id")
                && !o.contains_key("batch_request_sha256")
                && !o.contains_key("database_audit_id")
                && !o.contains_key("summary_audit_id")
                && !o.contains_key("plan_request_sha256")
                && !o.contains_key("plan_summary_audit_id")
                && match res {
                    Some("success") => o.get("remote_result_sha256").is_some_and(Value::is_string),
                    Some("failed") => o.get("remote_result_sha256") == Some(&Value::Null),
                    _ => false,
                }
        });
        if !valid {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PROGRESS_INVALID",
                "Apply progress contains an invalid or foreign entry.",
                1,
                val,
            ));
        }
        let aid = o["action_id"].as_str().unwrap().to_string();
        if res == Some("success") {
            successes.insert(aid.clone(), val);
            latest_failures.remove(&aid);
        } else if !successes.contains_key(&aid) {
            latest_failures.insert(aid, val);
        }
    }
    Ok(ProgressState {
        successes,
        latest_failures,
    })
}

struct ParallelExecState {
    by_action: BTreeMap<String, Vec<Value>>,
    dispatched: BTreeSet<String>,
    committed: BTreeSet<String>,
}

fn parse_parallel_execution_log(plan: &Value, path: &Path) -> Result<ParallelExecState, AppError> {
    let raw = read_json_lines_if_present(path)?;
    let actions: BTreeMap<&str, &Value> = plan["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["action_id"].as_str().unwrap(), a))
        .collect();
    let absent_sha = sha256_json(&json!([]));
    let mut by_action: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut dispatched = BTreeSet::new();
    let mut committed = BTreeSet::new();
    for val in raw {
        let Some(o) = val.as_object() else {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PARALLEL_DELETE_LOG_INVALID",
                "Parallel delete execution log contains an invalid or foreign entry.",
                1,
                val,
            ));
        };
        let action = o
            .get("action_id")
            .and_then(Value::as_str)
            .and_then(|id| actions.get(id).copied());
        let valid = action.is_some_and(|a| {
            let aid = a["action_id"].as_str().unwrap();
            let exp_desired = parallel_delete_desired_sha256(a);
            let prior = by_action.get(aid).map_or(&[][..], Vec::as_slice);
            let prior_disp = prior
                .iter()
                .any(|e| e["status"].as_str() == Some("DISPATCHED"));
            let prior_comm = prior
                .iter()
                .any(|e| e["status"].as_str() == Some("COMMITTED"));
            let st = o.get("status").and_then(Value::as_str);
            let audit_ok = matches!(o.get("audit_id"), Some(Value::Null))
                || o.get("audit_id")
                    .and_then(Value::as_str)
                    .is_some_and(is_positive_integer_text);
            let rem_ok = matches!(o.get("remote_result_sha256"), Some(Value::Null))
                || o.get("remote_result_sha256")
                    .and_then(Value::as_str)
                    .is_some_and(is_lower_sha256);
            let rb_ok = matches!(o.get("readback_sha256"), Some(Value::Null))
                || o.get("readback_sha256")
                    .and_then(Value::as_str)
                    .is_some_and(is_lower_sha256);
            let err_ok = matches!(o.get("error"), Some(Value::Null) | Some(Value::String(_)));
            let st_ok = match st {
                Some("PREPARED") => {
                    o.get("attempt_consumed") == Some(&Value::Bool(false))
                        && o.get("recovered") == Some(&Value::Bool(false))
                        && o.get("audit_id") == Some(&Value::Null)
                        && o.get("readback_sha256") == Some(&Value::Null)
                        && o.get("remote_result_sha256") == Some(&Value::Null)
                        && o.get("error") == Some(&Value::Null)
                        && !prior_disp
                        && !prior_comm
                }
                Some("DISPATCHED") => {
                    o.get("attempt_consumed") == Some(&Value::Bool(true))
                        && o.get("recovered") == Some(&Value::Bool(false))
                        && o.get("audit_id") == Some(&Value::Null)
                        && o.get("readback_sha256") == Some(&Value::Null)
                        && o.get("remote_result_sha256") == Some(&Value::Null)
                        && o.get("error") == Some(&Value::Null)
                        && prior
                            .iter()
                            .any(|e| e["status"].as_str() == Some("PREPARED"))
                        && !prior_disp
                        && !prior_comm
                }
                Some("UNKNOWN") => {
                    o.get("attempt_consumed") == Some(&Value::Bool(true))
                        && o.get("error")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                        && prior_disp
                        && !prior_comm
                }
                Some("COMMITTED") => {
                    o.get("attempt_consumed") == Some(&Value::Bool(true))
                        && o.get("readback_sha256").and_then(Value::as_str)
                            == Some(absent_sha.as_str())
                        && o.get("error") == Some(&Value::Null)
                        && prior_disp
                        && !prior_comm
                }
                _ => false,
            };
            o.get("schema_version").and_then(Value::as_i64) == Some(1)
                && o.get("plan_sha256") == plan.get("plan_sha256")
                && o.get("operation_id") == plan.get("operation_id")
                && o.get("attempt_key").and_then(Value::as_str)
                    == Some(format!("{aid}@{exp_desired}").as_str())
                && o.get("action").and_then(Value::as_str) == Some("delete")
                && o.get("table").and_then(Value::as_str) == Some("flows")
                && o.get("id") == a.get("id")
                && o.get("version") == a.get("version")
                && o.get("desired_sha256").and_then(Value::as_str) == Some(exp_desired.as_str())
                && o.get("before_sha256") == a["before"].get("row_sha256")
                && o.get("actor")
                    .and_then(Value::as_object)
                    .is_some_and(|act| {
                        act.get("user_id") == plan["account"].get("user_id")
                            && act.get("email") == plan["account"].get("email")
                    })
                && o.get("audit_context")
                    .and_then(Value::as_object)
                    .is_some_and(|ac| {
                        ac.get("plan_sha256") == plan.get("plan_sha256")
                            && ac.get("operation_id") == plan.get("operation_id")
                            && ac.get("action_id") == a.get("action_id")
                            && ac.get("reason_code") == a.get("reason_code")
                            && ac.get("source").and_then(Value::as_str) == Some(AUDIT_SOURCE)
                    })
                && o.get("recorded_at_utc")
                    .and_then(Value::as_str)
                    .and_then(parse_strict_iso_utc_ms)
                    .is_some()
                && o.get("attempt_consumed").is_some_and(Value::is_boolean)
                && o.get("recovered").is_some_and(Value::is_boolean)
                && audit_ok
                && rem_ok
                && rb_ok
                && err_ok
                && st_ok
        });
        if !valid {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PARALLEL_DELETE_LOG_INVALID",
                "Parallel delete execution log contains an invalid or foreign entry.",
                1,
                val,
            ));
        }
        let aid = o["action_id"].as_str().unwrap().to_string();
        let st = o["status"].as_str().unwrap().to_string();
        by_action.entry(aid.clone()).or_default().push(val);
        if st == "DISPATCHED" {
            dispatched.insert(aid.clone());
        }
        if st == "COMMITTED" {
            committed.insert(aid);
        }
    }
    Ok(ParallelExecState {
        by_action,
        dispatched,
        committed,
    })
}

fn next_numbered_path(plan_dir: &Path, prefix: &str) -> PathBuf {
    let mut n = 1usize;
    loop {
        let candidate = plan_dir.join(format!("{prefix}.attempt-{n:04}.json"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn assert_apply_preconditions(
    plan: &Value,
    plan_dir: &Path,
    current_rows: &[RemoteRow],
    progress: &ProgressState,
    attempted_deletes: &BTreeSet<String>,
    ctx: &RemoteContext<'_>,
) -> Result<(), AppError> {
    let current: BTreeMap<String, &RemoteRow> = current_rows.iter().map(|r| (r.key(), r)).collect();
    let mut baseline_keys = BTreeSet::new();
    for p in plan["protected_rows"].as_array().unwrap() {
        baseline_keys.insert(maintenance_row_key(
            p["table"].as_str().unwrap(),
            p["id"].as_str().unwrap(),
            p["version"].as_str().unwrap(),
        ));
    }
    for a in plan["actions"].as_array().unwrap() {
        baseline_keys.insert(maintenance_row_key(
            a["table"].as_str().unwrap(),
            a["id"].as_str().unwrap(),
            a["version"].as_str().unwrap(),
        ));
    }
    for r in current_rows {
        if !baseline_keys.contains(&r.key()) {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PREFLIGHT_DRIFT",
                format!(
                    "Unexpected current-account row appeared after planning: {}",
                    r.id
                ),
                1,
                json!({ "table": r.table, "id": r.id, "version": r.version }),
            ));
        }
    }
    for p in plan["protected_rows"].as_array().unwrap() {
        let rk = maintenance_row_key(
            p["table"].as_str().unwrap(),
            p["id"].as_str().unwrap(),
            p["version"].as_str().unwrap(),
        );
        if current.get(&rk).map(|r| r.row_sha256()).as_deref() != p["row_sha256"].as_str() {
            return Err(AppError::cli_with_details(
                "DATASET_MAINTENANCE_PROTECTED_ROW_DRIFT",
                format!(
                    "Protected row drifted after planning: {}",
                    p["id"].as_str().unwrap()
                ),
                1,
                p.clone(),
            ));
        }
    }

    let mut loaded_payloads: BTreeMap<String, Value> = BTreeMap::new();
    for a in plan["actions"].as_array().unwrap() {
        let aid = a["action_id"].as_str().unwrap();
        let act_kind = a["action"].as_str().unwrap();
        let table = a["table"].as_str().unwrap();
        let rk = maintenance_row_key(
            table,
            a["id"].as_str().unwrap(),
            a["version"].as_str().unwrap(),
        );
        let cur = current.get(&rk).copied();
        let succeeded = progress.successes.contains_key(aid);
        if succeeded && act_kind == "delete" {
            if cur.is_some() {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_RESUME_DRIFT",
                    format!("Previously deleted row is visible again: {aid}"),
                    1,
                ));
            }
            continue;
        }
        if act_kind == "delete" && attempted_deletes.contains(aid) {
            continue;
        }
        let Some(row) = cur.filter(|r| r.user_id.as_deref() == a["expected_user_id"].as_str())
        else {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_ROW_DRIFT",
                format!("Action row is missing, non-draft, or not owned: {aid}"),
                1,
            ));
        };
        if succeeded {
            let payload = load_desired_payload(plan_dir, a)?;
            let exp_sha = sha256_json(&payload);
            if row.state_code != Some(0)
                || row.payload_sha256().as_deref() != Some(exp_sha.as_str())
                || row.model_id.as_deref() != a["before"]["model_id"].as_str()
                || row.rule_verification != a["before"]["rule_verification"].as_bool()
            {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_RESUME_DRIFT",
                    format!("Previously saved row payload drifted: {aid}"),
                    1,
                ));
            }
            loaded_payloads.insert(aid.to_string(), payload);
        } else if row.state_code != Some(0)
            || Some(row.row_sha256().as_str()) != a["before"]["row_sha256"].as_str()
        {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_ROW_DRIFT",
                format!("Pending action row drifted after planning: {aid}"),
                1,
            ));
        }
        if !succeeded && act_kind == "save_draft" {
            let payload = load_desired_payload(plan_dir, a)?;
            assert_localized_text_admission(ctx, table, &payload)?;
            if table == "flows" {
                assert_flow_reference_property_write_admission(payload.as_object().unwrap())?;
            }
            loaded_payloads.insert(aid.to_string(), payload);
        }
    }

    let mut proj_map: BTreeMap<String, RemoteRow> =
        current_rows.iter().map(|r| (r.key(), r.clone())).collect();
    for a in plan["actions"].as_array().unwrap() {
        let aid = a["action_id"].as_str().unwrap();
        let rk = maintenance_row_key(
            a["table"].as_str().unwrap(),
            a["id"].as_str().unwrap(),
            a["version"].as_str().unwrap(),
        );
        if a["action"].as_str() == Some("save_draft")
            && let Some(r) = proj_map.get_mut(&rk)
        {
            r.json_ordered = loaded_payloads.remove(aid);
        } else if a["action"].as_str() == Some("delete") {
            proj_map.remove(&rk);
        }
    }
    let proj_rows: Vec<RemoteRow> = proj_map.into_values().collect();
    let proj_sha = sha256_json(&projected_reference_fingerprint(&proj_rows));
    if Some(proj_sha.as_str()) != plan["projected_reference_sha256"].as_str() {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_REFERENCE_PREFLIGHT_DRIFT",
            "Projected reference closure drifted after planning.",
            1,
            json!({
                "expected": plan["projected_reference_sha256"],
                "actual": proj_sha,
            }),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_progress_entry(
    plan: &Value,
    action: &Value,
    ctx: &RemoteContext<'_>,
    started_at: &str,
    ended_at: &str,
    after_sha: Option<&str>,
    remote_sha: Option<&str>,
    result: &str,
    error: Option<&str>,
) -> Value {
    json!({
        "schema_version": 1,
        "plan_sha256": plan["plan_sha256"],
        "operation_id": plan["operation_id"],
        "action_id": action["action_id"],
        "action": action["action"],
        "table": action["table"],
        "id": action["id"],
        "version": action["version"],
        "reason_code": action["reason_code"],
        "audit_context": {
            "plan_sha256": plan["plan_sha256"],
            "operation_id": plan["operation_id"],
            "action_id": action["action_id"],
            "reason_code": action["reason_code"],
            "source": AUDIT_SOURCE,
        },
        "actor": { "user_id": ctx.user_id, "email": ctx.email },
        "started_at_utc": started_at,
        "ended_at_utc": ended_at,
        "before_sha256": action["before"]["row_sha256"],
        "after_sha256": after_sha,
        "remote_result_sha256": remote_sha,
        "result": result,
        "error": error,
        "rollback": action["rollback"],
    })
}

fn execute_sequential_action(
    action: &Value,
    plan: &Value,
    plan_dir: &Path,
    ctx: &RemoteContext<'_>,
) -> Result<(Option<String>, String), AppError> {
    let aid = action["action_id"].as_str().unwrap();
    let table = action["table"].as_str().unwrap();
    let id = action["id"].as_str().unwrap();
    let version = action["version"].as_str().unwrap();
    let exact = fetch_exact_rows(ctx, table, id, version)?;
    let pending = if exact.len() == 1 {
        Some(&exact[0])
    } else {
        None
    };
    let ok_before = pending.is_some_and(|r| {
        r.user_id.as_deref() == action["expected_user_id"].as_str()
            && r.state_code == Some(0)
            && Some(r.row_sha256().as_str()) == action["before"]["row_sha256"].as_str()
    });
    if !ok_before {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ACTION_JUST_IN_TIME_DRIFT",
            format!("Action row drifted immediately before write: {aid}"),
            1,
        ));
    }
    let audit = json!({
        "plan_sha256": plan["plan_sha256"],
        "operation_id": plan["operation_id"],
        "action_id": aid,
        "reason_code": action["reason_code"],
        "source": AUDIT_SOURCE,
    });
    if action["action"].as_str() == Some("save_draft") {
        let payload = load_desired_payload(plan_dir, action)?;
        assert_localized_text_admission(ctx, table, &payload)?;
        if table == "flows" {
            assert_flow_reference_property_write_admission(payload.as_object().unwrap())?;
        }
        if table == "processes" {
            let _ = assert_process_flow_name_write_admission(
                &payload,
                &[],
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.runner,
                ctx.transport,
            )?;
        }
        let remote_res = ctx.invoke_rpc(
            "cmd_dataset_save_draft",
            &json!({
                "p_table": table,
                "p_id": id,
                "p_version": version,
                "p_json_ordered": payload,
                "p_model_id": action["before"]["model_id"],
                "p_rule_verification": action["before"]["rule_verification"],
                "p_audit": audit,
            }),
        )?;
        let readback = fetch_exact_rows(ctx, table, id, version)?;
        if readback.len() != 1 {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_READBACK_FAILED",
                format!("save_draft readback failed for {aid}."),
                1,
            ));
        }
        let rb = &readback[0];
        if rb.payload_sha256().as_deref() != action["desired_payload"]["sha256"].as_str()
            || rb.user_id.as_deref() != action["expected_user_id"].as_str()
            || rb.state_code != Some(0)
        {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACTION_READBACK_FAILED",
                format!("save_draft readback mismatch for {aid}."),
                1,
            ));
        }
        return Ok((Some(rb.row_sha256()), sha256_json(&remote_res)));
    }
    let remote_res = ctx.invoke_rpc(
        "cmd_dataset_delete",
        &json!({
            "p_table": table,
            "p_id": id,
            "p_version": version,
            "p_audit": audit,
        }),
    )?;
    let readback = fetch_exact_rows(ctx, table, id, version)?;
    if !readback.is_empty() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ACTION_READBACK_FAILED",
            format!("delete readback failed for {aid}."),
            1,
        ));
    }
    Ok((None, sha256_json(&remote_res)))
}

#[allow(clippy::too_many_arguments)]
fn run_maintenance_apply(
    plan_path_raw: &str,
    approve_plan: &str,
    confirm: &str,
    timeout_opt: Option<u64>,
    max_parallel_opt: Option<usize>,
    global_proof_path: Option<&str>,
    approve_global_proof: Option<&str>,
    now_ms: i64,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &(dyn HttpTransport + Sync),
    runner: &(dyn TidasRunner + Sync),
) -> Result<Value, AppError> {
    let plan_path = resolve_path(cwd, plan_path_raw);
    let plan_dir = plan_path.parent().unwrap_or(cwd);
    let plan = parse_maintenance_plan(&read_json_file(cwd, &plan_path, "Maintenance plan")?)?;
    let parallel_mode = max_parallel_opt.is_some();
    let max_parallel = max_parallel_opt.unwrap_or(1);
    if parallel_mode {
        assert_parallel_delete_plan(&plan)?;
    }
    if approve_plan != plan["plan_sha256"].as_str().unwrap() {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_PLAN_APPROVAL_REQUIRED",
            "approvePlan must exactly match the canonical maintenance plan hash.",
            2,
        ));
    }
    if plan["status"].as_str() != Some("ready") || !plan["blockers"].as_array().unwrap().is_empty()
    {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_PLAN_BLOCKED",
            "Blocked maintenance plan cannot be applied.",
            1,
            plan["blockers"].clone(),
        ));
    }
    if plan["operation"].as_str() == Some("redo-import")
        && plan["source_import_run_id"].is_null()
        && plan["source_lineage"].is_null()
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_REDO_NOT_READY",
            "redo-import apply requires frozen redo source/import lineage.",
            1,
        ));
    }

    let timeout_ms = normalize_timeout_ms(timeout_opt, false)?;
    let is_deriv = plan["operation"].as_str() == Some("rebuild-derivatives");
    let progress_path = plan_dir.join(if is_deriv {
        "derivative-submit-progress.jsonl"
    } else {
        "apply-progress.jsonl"
    });
    let lock_reason = format!(
        "dataset_maintenance_apply_{}",
        plan["operation_id"].as_str().unwrap()
    );
    let now_str =
        format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(now_ms.max(0) as u64));

    with_state_file_lock(&progress_path, &lock_reason, 300_000, &mut || {
        let ctx = resolve_remote_context(cwd, env, offline, timeout_ms, now_ms, transport, runner)?;
        if ctx.user_id != plan["account"]["user_id"].as_str().unwrap()
            || Some(ctx.email.as_str()) != plan["account"]["email"].as_str()
        {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_ACCOUNT_MISMATCH",
                "Current authenticated account does not match the maintenance plan.",
                1,
            ));
        }
        if confirm != ctx.email {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_CONFIRMATION_REQUIRED",
                "confirm must exactly match the current authenticated account email.",
                2,
            ));
        }

        let global_proof = match (parallel_mode, global_proof_path, approve_global_proof) {
            (true, Some(pp), Some(ap)) => Some(validate_global_inbound_proof(pp, ap, &plan, &ctx)?),
            _ => None,
        };
        let deriv_latest_proof = if is_deriv {
            let mut proofs = Vec::new();
            for val in read_json_lines_if_present(&progress_path)? {
                let raw_proof = val.get("proof").and_then(Value::as_object);
                let parsed = match raw_proof {
                    Some(rp) => {
                        let mut wrapped = rp.clone();
                        wrapped.insert("ok".to_string(), json!(true));
                        wrapped.insert(
                            "command".to_string(),
                            json!("cmd_dataset_derivative_rebuild_plan_guarded"),
                        );
                        parse_derivative_submit_response(&Value::Object(wrapped), &plan).map_err(
                            |e| {
                                AppError::cli_with_details(
                                    "DATASET_MAINTENANCE_DERIVATIVE_PROGRESS_INVALID",
                                    "Derivative submit progress contains an invalid RPC proof.",
                                    1,
                                    json!(e.message),
                                )
                            },
                        )?
                    }
                    None => {
                        return Err(AppError::cli(
                            "DATASET_MAINTENANCE_DERIVATIVE_PROGRESS_INVALID",
                            "Derivative submit progress contains an invalid RPC proof.",
                            1,
                        ));
                    }
                };
                if val.get("schema_version").and_then(Value::as_i64) != Some(1)
                    || val.get("plan_sha256") != plan.get("plan_sha256")
                    || val.get("operation_id") != plan.get("operation_id")
                    || val.get("action_id") != plan["actions"][0].get("action_id")
                    || val.get("target_mode").and_then(Value::as_str) != Some("owner_draft")
                    || val["actor"].get("user_id") != plan["account"].get("user_id")
                    || val["actor"].get("email") != plan["account"].get("email")
                    || !val.get("started_at_utc").is_some_and(Value::is_string)
                    || !val.get("ended_at_utc").is_some_and(Value::is_string)
                    || val.get("result").and_then(Value::as_str) != Some("accepted")
                {
                    return Err(AppError::cli_with_details(
                        "DATASET_MAINTENANCE_DERIVATIVE_PROGRESS_INVALID",
                        "Derivative submit progress contains an invalid or foreign entry.",
                        1,
                        val,
                    ));
                }
                proofs.push(parsed);
            }
            let ids: BTreeSet<String> = proofs.iter().map(derivative_proof_identity).collect();
            if ids.len() > 1 {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_DERIVATIVE_PROGRESS_INVALID",
                    "Derivative submit replays do not identify one durable request.",
                    1,
                ));
            }
            proofs.pop()
        } else {
            None
        };

        let mut progress = if is_deriv {
            ProgressState {
                successes: BTreeMap::new(),
                latest_failures: BTreeMap::new(),
            }
        } else {
            parse_apply_progress(&plan, &progress_path)?
        };
        let execution_log_path = plan_dir.join("apply-execution-log.jsonl");
        let parallel_exec = if is_deriv {
            ParallelExecState {
                by_action: BTreeMap::new(),
                dispatched: BTreeSet::new(),
                committed: BTreeSet::new(),
            }
        } else {
            parse_parallel_execution_log(&plan, &execution_log_path)?
        };
        if !parallel_mode && !parallel_exec.dispatched.is_empty() {
            return Err(AppError::cli(
                "DATASET_MAINTENANCE_EXECUTION_MODE_CONFLICT",
                "Existing parallel delete execution log contains dispatched attempts; resume with --max-parallel so recovery does not replay a consumed delete.",
                1,
            ));
        }
        let resumed_successes = progress.successes.len();
        let (current_rows, _, current_comp) = fetch_account_rows(
            &ctx,
            plan["account"]["user_id"].as_str().unwrap(),
            DEFAULT_PAGE_SIZE,
        )?;
        let visible_procs = if parallel_mode && global_proof.is_none() {
            Some(fetch_visible_table_rows(
                &ctx,
                "processes",
                PARALLEL_DELETE_VISIBLE_PROCESS_PAGE_SIZE,
            )?)
        } else {
            None
        };
        assert_apply_preconditions(
            &plan,
            plan_dir,
            &current_rows,
            &progress,
            &parallel_exec.dispatched,
            &ctx,
        )?;

        let inbound_barrier_path = next_numbered_path(plan_dir, "parallel-delete-inbound-barrier");
        if let Some(ref gp) = global_proof {
            write_immutable_json(
                &inbound_barrier_path,
                &json!({
                    "schema_version": 1,
                    "generated_at_utc": now_str,
                    "plan_sha256": plan["plan_sha256"],
                    "operation_id": plan["operation_id"],
                    "actor": { "user_id": ctx.user_id, "email": ctx.email },
                    "target_table": "flows",
                    "target_count": plan["actions"].as_array().unwrap().len(),
                    "inbound_reference_count": 0,
                    "process_rows": gp["global_process_rows"],
                    "process_references": gp["global_exchange_rows"],
                    "snapshot_sha256": gp["proof_sha256"],
                    "completeness": {
                        "status": "complete",
                        "complete": true,
                        "strategy": "sha256_approved_global_select_only_all_processes",
                        "statement_kind": gp["statement_kind"],
                        "process_scope": gp["process_scope"],
                        "proof_path": gp["proof_path"],
                        "proof_sha256": gp["proof_sha256"],
                        "captured_at_utc": gp["captured_at_utc"],
                        "target_binding_sha256": gp["target_binding_sha256"],
                        "chunk_count": gp["chunks"].as_array().unwrap().len(),
                        "global_process_rows": gp["global_process_rows"],
                        "global_exchange_rows": gp["global_exchange_rows"],
                        "inbound_exchanges": gp["inbound_exchanges"],
                    },
                }),
            )?;
        } else if let Some((ref proc_rows, ref proc_comp)) = visible_procs {
            let (pr_cnt, ref_cnt, snap_sha) =
                assert_no_visible_process_inbound_refs(&plan, proc_rows)?;
            write_immutable_json(
                &inbound_barrier_path,
                &json!({
                    "schema_version": 1,
                    "generated_at_utc": now_str,
                    "plan_sha256": plan["plan_sha256"],
                    "operation_id": plan["operation_id"],
                    "actor": { "user_id": ctx.user_id, "email": ctx.email },
                    "target_table": "flows",
                    "target_count": plan["actions"].as_array().unwrap().len(),
                    "inbound_reference_count": 0,
                    "process_rows": pr_cnt,
                    "process_references": ref_cnt,
                    "snapshot_sha256": snap_sha,
                    "completeness": proc_comp,
                }),
            )?;
        }

        let approval_path = plan_dir.join("approval-record.json");
        if approval_path.exists() {
            let rec = read_json_file(cwd, &approval_path, "Maintenance approval record")?;
            if rec.get("plan_sha256") != plan.get("plan_sha256")
                || rec.get("target_mode") != plan.get("target_mode")
                || rec["account"].get("user_id").and_then(Value::as_str)
                    != Some(ctx.user_id.as_str())
                || rec["account"].get("email").and_then(Value::as_str) != Some(ctx.email.as_str())
                || !is_snapshot_completeness_compatible(
                    rec.get("snapshot_completeness"),
                    plan.get("snapshot_completeness"),
                    MAINTENANCE_SCAN_TABLES,
                )
            {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_APPROVAL_RECORD_MISMATCH",
                    "Existing approval record does not match this plan and actor.",
                    1,
                ));
            }
        } else {
            let redo_ready = if plan["operation"].as_str() == Some("redo-import") {
                Value::Bool(
                    !plan["source_import_run_id"].is_null() || !plan["source_lineage"].is_null(),
                )
            } else {
                Value::Null
            };
            write_immutable_json(
                &approval_path,
                &json!({
                    "schema_version": 1,
                    "approved_at_utc": now_str,
                    "plan_path": plan_path.to_string_lossy(),
                    "plan_sha256": plan["plan_sha256"],
                    "task_id": plan["task_id"],
                    "operation": plan["operation"],
                    "target_mode": plan["target_mode"],
                    "operation_id": plan["operation_id"],
                    "account": { "user_id": ctx.user_id, "email": ctx.email },
                    "confirmed_email": confirm,
                    "row_counts": plan["summary"],
                    "snapshot_completeness": current_comp,
                    "redo_rows_ready": redo_ready,
                }),
            )?;
        }

        if is_deriv {
            let action = &plan["actions"][0];
            let planned_snap = &action["derivative_before"];
            let attempt_file = plan_dir.join("derivative-admission-attempt.json");
            let replay_possible = if attempt_file.exists() {
                let att = read_json_file(cwd, &attempt_file, "Derivative admission attempt")?;
                let ok = att.get("schema_version").and_then(Value::as_i64) == Some(1)
                    && att.get("plan_sha256") == plan.get("plan_sha256")
                    && att.get("operation_id") == plan.get("operation_id")
                    && att.get("action_id") == action.get("action_id")
                    && att.get("table").and_then(Value::as_str) == Some("processes")
                    && att.get("id") == action.get("id")
                    && att.get("version") == action.get("version")
                    && att.get("expected_snapshot_sha256") == planned_snap.get("snapshot_sha256")
                    && att["actor"].get("user_id").and_then(Value::as_str)
                        == Some(ctx.user_id.as_str())
                    && att["actor"].get("email").and_then(Value::as_str)
                        == Some(ctx.email.as_str())
                    && att
                        .get("prepared_at_utc")
                        .and_then(Value::as_str)
                        .and_then(parse_strict_iso_utc_ms)
                        .is_some();
                if !ok {
                    return Err(AppError::cli_with_details(
                        "DATASET_MAINTENANCE_DERIVATIVE_ATTEMPT_INVALID",
                        "Derivative admission attempt is invalid or belongs to another plan.",
                        1,
                        att,
                    ));
                }
                true
            } else {
                false
            };

            let raw_pre = ctx.invoke_rpc(
                "cmd_dataset_derivative_rebuild_snapshot",
                &json!({
                    "p_table": "processes",
                    "p_id": action["id"],
                    "p_version": action["version"],
                }),
            )?;
            let preflight = parse_derivative_snapshot_response(
                &raw_pre,
                action["id"].as_str().unwrap(),
                action["version"].as_str().unwrap(),
                action["expected_user_id"].as_str().unwrap(),
            )?;
            if preflight["modified_at"] != planned_snap["modified_at"]
                || preflight["json_sha256"] != planned_snap["json_sha256"]
                || preflight["json_ordered_sha256"] != planned_snap["json_ordered_sha256"]
            {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_DERIVATIVE_PRIMARY_DRIFT",
                    "Derivative action primary preconditions drifted after planning.",
                    1,
                    json!({
                        "expected_snapshot_sha256": planned_snap["snapshot_sha256"],
                        "actual_snapshot_sha256": preflight["snapshot_sha256"],
                    }),
                ));
            }
            if !replay_possible && preflight["snapshot_sha256"] != planned_snap["snapshot_sha256"] {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_DERIVATIVE_SNAPSHOT_DRIFT",
                    "Derivative action-scoped snapshot drifted before first admission.",
                    1,
                    json!({
                        "expected": planned_snap["snapshot_sha256"],
                        "actual": preflight["snapshot_sha256"],
                    }),
                ));
            }
            if !replay_possible {
                write_immutable_json(
                    &attempt_file,
                    &json!({
                        "schema_version": 1,
                        "plan_sha256": plan["plan_sha256"],
                        "operation_id": plan["operation_id"],
                        "action_id": action["action_id"],
                        "table": "processes",
                        "id": action["id"],
                        "version": action["version"],
                        "expected_snapshot_sha256": planned_snap["snapshot_sha256"],
                        "actor": { "user_id": ctx.user_id, "email": ctx.email },
                        "prepared_at_utc": now_str,
                    }),
                )?;
            }
            let rpc_req = json!({
                "p_plan": {
                    "schema_version": "dataset-derivative-rebuild-plan.v1",
                    "plan_sha256": plan["plan_sha256"],
                    "operation_id": plan["operation_id"],
                    "target_visibility": "owner_draft",
                    "actions": [{
                        "action_id": action["action_id"],
                        "action": "rebuild_derivatives",
                        "table": "processes",
                        "id": action["id"],
                        "version": action["version"],
                        "expected_state_code": 0,
                        "expected_snapshot_sha256": planned_snap["snapshot_sha256"],
                        "components": DERIVATIVE_REBUILD_COMPONENTS,
                        "reason_code": action["reason_code"],
                    }],
                }
            });
            let raw_submit =
                ctx.invoke_rpc("cmd_dataset_derivative_rebuild_plan_guarded", &rpc_req)?;
            let proof = parse_derivative_submit_response(&raw_submit, &plan)?;
            if let Some(ref prev) = deriv_latest_proof
                && derivative_proof_identity(prev) != derivative_proof_identity(&proof)
            {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_DERIVATIVE_REPLAY_MISMATCH",
                    "Derivative guarded-RPC replay returned a different request proof.",
                    1,
                ));
            }
            append_stable_json_line(
                &progress_path,
                &json!({
                    "schema_version": 1,
                    "plan_sha256": plan["plan_sha256"],
                    "operation_id": plan["operation_id"],
                    "action_id": action["action_id"],
                    "target_mode": "owner_draft",
                    "actor": { "user_id": ctx.user_id, "email": ctx.email },
                    "started_at_utc": now_str,
                    "ended_at_utc": now_str,
                    "result": "accepted",
                    "proof": proof,
                }),
            )?;
            let attempt_path = next_numbered_path(plan_dir, "commit-report");
            let commit_path = plan_dir.join("commit-report.json");
            let mut adm = proof.as_object().unwrap().clone();
            adm.insert("admission".to_string(), json!("accepted"));
            let report = json!({
                "schema_version": 1,
                "generated_at_utc": now_str,
                "status": "accepted",
                "task_id": plan["task_id"],
                "operation": plan["operation"],
                "operation_id": plan["operation_id"],
                "target_mode": plan["target_mode"],
                "plan_sha256": plan["plan_sha256"],
                "actor": { "user_id": ctx.user_id, "email": ctx.email },
                "summary": {
                    "actions": 1, "success": 0, "failed": 0, "pending": 1,
                    "resumed_successes": 0, "accepted": 1,
                },
                "actions": [{
                    "action_id": action["action_id"],
                    "action": action["action"],
                    "table": action["table"],
                    "id": action["id"],
                    "version": action["version"],
                    "status": "accepted",
                    "error": Value::Null,
                }],
                "artifacts": {
                    "approval_record": approval_path.to_string_lossy(),
                    "apply_progress": progress_path.to_string_lossy(),
                    "derivative_submit_progress": progress_path.to_string_lossy(),
                    "derivative_admission_attempt": attempt_file.to_string_lossy(),
                    "commit_report": commit_path.to_string_lossy(),
                    "attempt_report": attempt_path.to_string_lossy(),
                },
                "database_audit": {
                    "rpc_transaction_log": "public.command_audit_log",
                    "source": AUDIT_SOURCE,
                    "correlation_fields": [
                        "plan_sha256", "operation_id", "action_id", "target_visibility",
                        "plan_request_sha256", "action_request_sha256", "request_id"
                    ],
                },
                "derivative_admission": Value::Object(adm),
            });
            write_immutable_json(&attempt_path, &report)?;
            write_maint_json_artifact(&commit_path, &report)?;
            return Ok(report);
        }

        if parallel_mode {
            let absent_sha = sha256_json(&json!([]));
            let plan_actions = plan["actions"].as_array().unwrap();
            let shared_state = Mutex::new((
                0usize,
                progress,
                parallel_exec,
                BTreeMap::<String, &'static str>::new(),
                Option::<AppError>::None,
            ));
            let record_exec = |state: &mut ParallelExecState,
                               action: &Value,
                               status: &str,
                               recovered: bool,
                               audit_id: Option<&str>,
                               readback_sha: Option<&str>,
                               remote_sha: Option<&str>,
                               error: Option<&str>|
             -> Result<(), AppError> {
                let dsha = parallel_delete_desired_sha256(action);
                let aid = action["action_id"].as_str().unwrap();
                let entry = json!({
                    "schema_version": 1,
                    "plan_sha256": plan["plan_sha256"],
                    "operation_id": plan["operation_id"],
                    "action_id": aid,
                    "attempt_key": format!("{aid}@{dsha}"),
                    "action": "delete",
                    "table": "flows",
                    "id": action["id"],
                    "version": action["version"],
                    "desired_sha256": dsha,
                    "before_sha256": action["before"]["row_sha256"],
                    "actor": { "user_id": ctx.user_id, "email": ctx.email },
                    "status": status,
                    "recorded_at_utc": now_str,
                    "attempt_consumed": status != "PREPARED",
                    "recovered": recovered,
                    "audit_context": {
                        "plan_sha256": plan["plan_sha256"],
                        "operation_id": plan["operation_id"],
                        "action_id": aid,
                        "reason_code": action["reason_code"],
                        "source": AUDIT_SOURCE,
                    },
                    "audit_id": audit_id,
                    "readback_sha256": readback_sha,
                    "remote_result_sha256": remote_sha,
                    "error": error,
                });
                append_private_fsync_json_line(&execution_log_path, &entry)?;
                state
                    .by_action
                    .entry(aid.to_string())
                    .or_default()
                    .push(entry);
                if status == "DISPATCHED" {
                    state.dispatched.insert(aid.to_string());
                }
                if status == "COMMITTED" {
                    state.committed.insert(aid.to_string());
                }
                Ok(())
            };
            let record_prog = |prog: &mut ProgressState,
                               action: &Value,
                               res: &str,
                               remote_sha: Option<&str>,
                               error: Option<&str>|
             -> Result<(), AppError> {
                let entry = build_progress_entry(
                    &plan, action, &ctx, &now_str, &now_str, None, remote_sha, res, error,
                );
                append_stable_json_line(&progress_path, &entry)?;
                let aid = action["action_id"].as_str().unwrap().to_string();
                if res == "success" {
                    prog.successes.insert(aid.clone(), entry);
                    prog.latest_failures.remove(&aid);
                } else {
                    prog.latest_failures.insert(aid, entry);
                }
                Ok(())
            };
            let capture = |slot: &mut Option<AppError>, res: Result<(), AppError>| {
                if let Err(fe) = res {
                    slot.get_or_insert(fe);
                }
            };
            let worker_count = max_parallel.min(plan_actions.len());
            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(|| {
                        loop {
                            let (action, already_ok, prior_disp) = {
                                let mut g = shared_state.lock().unwrap();
                                if g.4.is_some() || g.0 >= plan_actions.len() {
                                    return;
                                }
                                let idx = g.0;
                                g.0 += 1;
                                let a = &plan_actions[idx];
                                let aid = a["action_id"].as_str().unwrap();
                                let ok = g.1.successes.contains_key(aid);
                                let disp = g.2.dispatched.contains(aid);
                                (a, ok, disp)
                            };
                            let aid = action["action_id"].as_str().unwrap();
                            let table = action["table"].as_str().unwrap();
                            let id = action["id"].as_str().unwrap();
                            let ver = action["version"].as_str().unwrap();
                            if already_ok {
                                shared_state.lock().unwrap().3.insert(aid.to_string(), "success");
                                continue;
                            }
                            if prior_disp {
                                match fetch_exact_rows(&ctx, table, id, ver) {
                                    Err(e) => {
                                        let mut g = shared_state.lock().unwrap();
                                        let last_unk = g
                                            .2
                                            .by_action
                                            .get(aid)
                                            .and_then(|v| v.last())
                                            .and_then(|e| e["status"].as_str())
                                            == Some("UNKNOWN");
                                        if !last_unk {
                                            let res = record_exec(
                                                &mut g.2,
                                                action,
                                                "UNKNOWN",
                                                true,
                                                None,
                                                None,
                                                None,
                                                Some(&format!("Read-only recovery failed: {}", e.message)),
                                            );
                                            capture(&mut g.4, res);
                                        }
                                        g.3.insert(aid.to_string(), "unknown");
                                    }
                                    Ok(rows) if rows.is_empty() => {
                                        let mut g = shared_state.lock().unwrap();
                                        if !g.2.committed.contains(aid) {
                                            let res = record_exec(
                                                &mut g.2,
                                                action,
                                                "COMMITTED",
                                                true,
                                                None,
                                                Some(&absent_sha),
                                                None,
                                                None,
                                            );
                                            capture(&mut g.4, res);
                                        }
                                        let rsha = sha256_json(&json!({
                                            "recovery": "desired_absent",
                                            "action_id": aid,
                                            "desired_sha256": parallel_delete_desired_sha256(action),
                                        }));
                                        let res = record_prog(&mut g.1, action, "success", Some(&rsha), None);
                                        capture(&mut g.4, res);
                                        g.3.insert(aid.to_string(), "success");
                                    }
                                    Ok(rows) => {
                                        let exact_before = rows.len() == 1
                                            && rows[0].user_id.as_deref()
                                                == action["expected_user_id"].as_str()
                                            && rows[0].state_code == Some(0)
                                            && Some(rows[0].row_sha256().as_str())
                                                == action["before"]["row_sha256"].as_str();
                                        let msg = if exact_before {
                                            "Prior dispatch has exact-before readback but no zero-dispatch/zero-mutation audit proof; replay is forbidden."
                                        } else {
                                            "Prior dispatch has ambiguous or drifted readback; replay is forbidden."
                                        };
                                        let rb_sha = sha256_json(&Value::Array(
                                            rows.iter().map(RemoteRow::snapshot_json).collect(),
                                        ));
                                        let mut g = shared_state.lock().unwrap();
                                        let last_unk = g
                                            .2
                                            .by_action
                                            .get(aid)
                                            .and_then(|v| v.last())
                                            .and_then(|e| e["status"].as_str())
                                            == Some("UNKNOWN");
                                        if !g.2.committed.contains(aid) && !last_unk {
                                            let res = record_exec(
                                                &mut g.2,
                                                action,
                                                "UNKNOWN",
                                                true,
                                                None,
                                                Some(&rb_sha),
                                                None,
                                                Some(msg),
                                            );
                                            capture(&mut g.4, res);
                                        }
                                        let res = record_prog(
                                            &mut g.1,
                                            action,
                                            "failed",
                                            None,
                                            Some(&format!("UNKNOWN: {msg}")),
                                        );
                                        capture(&mut g.4, res);
                                        g.3.insert(aid.to_string(), "unknown");
                                    }
                                }
                                continue;
                            }

                            // Fresh parallel delete attempt
                            let jit_check = fetch_exact_rows(&ctx, table, id, ver).and_then(|rows| {
                                let ok = rows.len() == 1
                                    && rows[0].user_id.as_deref()
                                        == action["expected_user_id"].as_str()
                                    && rows[0].state_code == Some(0)
                                    && Some(rows[0].row_sha256().as_str())
                                        == action["before"]["row_sha256"].as_str();
                                if ok {
                                    Ok(())
                                } else {
                                    Err(AppError::cli(
                                        "DATASET_MAINTENANCE_ACTION_JUST_IN_TIME_DRIFT",
                                        format!("Action row drifted immediately before write: {aid}"),
                                        1,
                                    ))
                                }
                            });
                            if let Err(e) = jit_check {
                                let mut g = shared_state.lock().unwrap();
                                let res = record_prog(&mut g.1, action, "failed", None, Some(&e.message));
                                capture(&mut g.4, res);
                                g.3.insert(aid.to_string(), "failed");
                                continue;
                            }
                            {
                                let mut g = shared_state.lock().unwrap();
                                let res = record_exec(
                                    &mut g.2, action, "PREPARED", false, None, None, None, None,
                                )
                                .and_then(|_| {
                                    record_exec(
                                        &mut g.2,
                                        action,
                                        "DISPATCHED",
                                        false,
                                        None,
                                        None,
                                        None,
                                        None,
                                    )
                                });
                                if res.is_err() {
                                    capture(&mut g.4, res);
                                    return;
                                }
                            }
                            let dsha = parallel_delete_desired_sha256(action);
                            let disp_res = ctx.invoke_rpc(
                                "cmd_dataset_delete",
                                &json!({
                                    "p_table": table,
                                    "p_id": id,
                                    "p_version": ver,
                                    "p_audit": {
                                        "plan_sha256": plan["plan_sha256"],
                                        "operation_id": plan["operation_id"],
                                        "action_id": aid,
                                        "reason_code": action["reason_code"],
                                        "desired_sha256": dsha,
                                        "source": AUDIT_SOURCE,
                                    },
                                }),
                            );
                            let rb_res = fetch_exact_rows(&ctx, table, id, ver);
                            let mut g = shared_state.lock().unwrap();
                            let audit_id = disp_res
                                .as_ref()
                                .ok()
                                .and_then(|v| v.get("audit_id"))
                                .and_then(Value::as_str)
                                .filter(|s| is_positive_integer_text(s))
                                .map(ToString::to_string);
                            let rem_sha = disp_res.as_ref().ok().map(sha256_json);
                            if let Ok(ref rows) = rb_res
                                && rows.is_empty()
                            {
                                let prog_sha = rem_sha.clone().unwrap_or_else(|| {
                                    sha256_json(&json!({
                                        "recovery": "desired_absent",
                                        "action_id": aid,
                                        "desired_sha256": dsha,
                                    }))
                                });
                                let res = record_exec(
                                    &mut g.2,
                                    action,
                                    "COMMITTED",
                                    disp_res.is_err(),
                                    audit_id.as_deref(),
                                    Some(&absent_sha),
                                    rem_sha.as_deref(),
                                    None,
                                )
                                .and_then(|_| {
                                    record_prog(&mut g.1, action, "success", Some(&prog_sha), None)
                                });
                                capture(&mut g.4, res);
                                g.3.insert(aid.to_string(), "success");
                            } else {
                                let err_msg = match (&rb_res, &disp_res) {
                                    (Err(re), _) => format!("Readback failed after dispatch: {}", re.message),
                                    (_, Err(de)) => format!("Dispatch outcome ambiguous and desired absence was not observed: {}", de.message),
                                    _ => "Delete RPC returned but exact absent readback was not observed.".to_string(),
                                };
                                let rb_sha = rb_res.as_ref().ok().map(|rows| {
                                    sha256_json(&Value::Array(
                                        rows.iter().map(RemoteRow::snapshot_json).collect(),
                                    ))
                                });
                                let res = record_exec(
                                    &mut g.2,
                                    action,
                                    "UNKNOWN",
                                    disp_res.is_err(),
                                    audit_id.as_deref(),
                                    rb_sha.as_deref(),
                                    rem_sha.as_deref(),
                                    Some(&err_msg),
                                )
                                .and_then(|_| {
                                    record_prog(
                                        &mut g.1,
                                        action,
                                        "failed",
                                        None,
                                        Some(&format!("UNKNOWN: {err_msg}")),
                                    )
                                });
                                capture(&mut g.4, res);
                                g.3.insert(aid.to_string(), "unknown");
                            }
                        }
                    });
                }
            });
            let (_, prog_final, _, statuses, fatal) = shared_state.into_inner().unwrap();
            if let Some(fe) = fatal {
                return Err(fe);
            }
            let out_actions: Vec<Value> = plan_actions
                .iter()
                .map(|a| {
                    let aid = a["action_id"].as_str().unwrap();
                    let st = *statuses.get(aid).unwrap();
                    let err_v = prog_final
                        .latest_failures
                        .get(aid)
                        .and_then(|f| f.get("error"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    json!({
                        "action_id": aid, "action": a["action"], "table": a["table"],
                        "id": a["id"], "version": a["version"], "status": st, "error": err_v,
                    })
                })
                .collect();
            let s_cnt = out_actions
                .iter()
                .filter(|a| a["status"] == "success")
                .count();
            let f_cnt = out_actions
                .iter()
                .filter(|a| a["status"] == "failed")
                .count();
            let u_cnt = out_actions
                .iter()
                .filter(|a| a["status"] == "unknown")
                .count();
            let attempt_path = next_numbered_path(plan_dir, "commit-report");
            let commit_path = plan_dir.join("commit-report.json");
            let report = json!({
                "schema_version": 1,
                "generated_at_utc": now_str,
                "status": if u_cnt > 0 { "completed_with_unknowns" } else if s_cnt == out_actions.len() { "completed" } else { "completed_with_failures" },
                "task_id": plan["task_id"],
                "operation": plan["operation"],
                "operation_id": plan["operation_id"],
                "target_mode": plan["target_mode"],
                "plan_sha256": plan["plan_sha256"],
                "actor": { "user_id": ctx.user_id, "email": ctx.email },
                "summary": {
                    "actions": out_actions.len(),
                    "success": s_cnt,
                    "failed": f_cnt,
                    "unknown": u_cnt,
                    "pending": out_actions.len() - s_cnt - f_cnt - u_cnt,
                    "resumed_successes": resumed_successes,
                },
                "actions": out_actions,
                "artifacts": {
                    "approval_record": approval_path.to_string_lossy(),
                    "apply_progress": progress_path.to_string_lossy(),
                    "execution_log": execution_log_path.to_string_lossy(),
                    "inbound_reference_barrier": inbound_barrier_path.to_string_lossy(),
                    "commit_report": commit_path.to_string_lossy(),
                    "attempt_report": attempt_path.to_string_lossy(),
                },
                "database_audit": {
                    "rpc_transaction_log": "public.command_audit_log",
                    "source": AUDIT_SOURCE,
                    "correlation_fields": ["plan_sha256", "operation_id", "action_id", "reason_code", "desired_sha256"],
                },
            });
            write_immutable_json(&attempt_path, &report)?;
            write_maint_json_artifact(&commit_path, &report)?;
            return Ok(report);
        }

        // Sequential execution (save_draft before delete, then ordinal)
        let mut ordered: Vec<&Value> = plan["actions"].as_array().unwrap().iter().collect();
        ordered.sort_by_key(|a| {
            let rank = if a["action"].as_str() == Some("delete") {
                1
            } else {
                0
            };
            (rank, a["ordinal"].as_u64().unwrap())
        });
        for action in ordered {
            let aid = action["action_id"].as_str().unwrap();
            if progress.successes.contains_key(aid) {
                continue;
            }
            match execute_sequential_action(action, &plan, plan_dir, &ctx) {
                Ok((after_sha, rem_sha)) => {
                    let entry = build_progress_entry(
                        &plan,
                        action,
                        &ctx,
                        &now_str,
                        &now_str,
                        after_sha.as_deref(),
                        Some(&rem_sha),
                        "success",
                        None,
                    );
                    append_stable_json_line(&progress_path, &entry)?;
                    progress.successes.insert(aid.to_string(), entry);
                    progress.latest_failures.remove(aid);
                }
                Err(err) => {
                    let entry = build_progress_entry(
                        &plan,
                        action,
                        &ctx,
                        &now_str,
                        &now_str,
                        None,
                        None,
                        "failed",
                        Some(&err.message),
                    );
                    append_stable_json_line(&progress_path, &entry)?;
                    progress.latest_failures.insert(aid.to_string(), entry);
                    break;
                }
            }
        }
        let out_actions: Vec<Value> = plan["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                let aid = a["action_id"].as_str().unwrap();
                let (st, err_v) = if progress.successes.contains_key(aid) {
                    ("success", Value::Null)
                } else if let Some(f) = progress.latest_failures.get(aid) {
                    ("failed", f["error"].clone())
                } else {
                    ("pending", Value::Null)
                };
                json!({
                    "action_id": aid, "action": a["action"], "table": a["table"],
                    "id": a["id"], "version": a["version"], "status": st, "error": err_v,
                })
            })
            .collect();
        let s_cnt = out_actions
            .iter()
            .filter(|a| a["status"] == "success")
            .count();
        let f_cnt = out_actions
            .iter()
            .filter(|a| a["status"] == "failed")
            .count();
        let attempt_path = next_numbered_path(plan_dir, "commit-report");
        let commit_path = plan_dir.join("commit-report.json");
        let report = json!({
            "schema_version": 1,
            "generated_at_utc": now_str,
            "status": if s_cnt == out_actions.len() { "completed" } else { "completed_with_failures" },
            "task_id": plan["task_id"],
            "operation": plan["operation"],
            "operation_id": plan["operation_id"],
            "target_mode": plan["target_mode"],
            "plan_sha256": plan["plan_sha256"],
            "actor": { "user_id": ctx.user_id, "email": ctx.email },
            "summary": {
                "actions": out_actions.len(),
                "success": s_cnt,
                "failed": f_cnt,
                "pending": out_actions.len() - s_cnt - f_cnt,
                "resumed_successes": resumed_successes,
            },
            "actions": out_actions,
            "artifacts": {
                "approval_record": approval_path.to_string_lossy(),
                "apply_progress": progress_path.to_string_lossy(),
                "commit_report": commit_path.to_string_lossy(),
                "attempt_report": attempt_path.to_string_lossy(),
            },
            "database_audit": {
                "rpc_transaction_log": "public.command_audit_log",
                "source": AUDIT_SOURCE,
                "correlation_fields": ["plan_sha256", "operation_id", "action_id", "reason_code"],
            },
        });
        write_immutable_json(&attempt_path, &report)?;
        write_maint_json_artifact(&commit_path, &report)?;
        Ok(report)
    })
}

// --- 3. dataset maintenance verify ---

fn verify_issue(code: &str, msg: &str, action: Option<&Value>, details: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("code".to_string(), json!(code));
    m.insert("message".to_string(), json!(msg));
    if let Some(a) = action {
        m.insert("action_id".to_string(), a["action_id"].clone());
        m.insert("table".to_string(), a["table"].clone());
        m.insert("id".to_string(), a["id"].clone());
        m.insert("version".to_string(), a["version"].clone());
    }
    if let Some(d) = details {
        m.insert("details".to_string(), d);
    }
    Value::Object(m)
}

fn check_approval_record(path: &Path, cwd: &Path, plan: &Value, problems: &mut Vec<Value>) {
    if !path.exists() {
        problems.push(verify_issue(
            "APPROVAL_RECORD_MISSING",
            "approval-record.json is missing.",
            None,
            None,
        ));
        return;
    }
    let ok = read_json_file(cwd, path, "Maintenance approval record")
        .ok()
        .is_some_and(|a| {
            a.get("schema_version").and_then(Value::as_i64) == Some(1)
                && a.get("plan_sha256") == plan.get("plan_sha256")
                && a.get("task_id") == plan.get("task_id")
                && a.get("operation") == plan.get("operation")
                && a.get("operation_id") == plan.get("operation_id")
                && a.get("target_mode") == plan.get("target_mode")
                && a["account"].get("user_id") == plan["account"].get("user_id")
                && a["account"].get("email") == plan["account"].get("email")
                && a.get("confirmed_email") == plan["account"].get("email")
                && a.get("row_counts").is_some_and(|rc| {
                    rc.is_object() && sha256_json(rc) == sha256_json(&plan["summary"])
                })
                && is_snapshot_completeness_compatible(
                    a.get("snapshot_completeness"),
                    plan.get("snapshot_completeness"),
                    MAINTENANCE_SCAN_TABLES,
                )
        });
    if !ok {
        let msg = if plan["operation"].as_str() == Some("rebuild-derivatives") {
            "approval-record.json does not match the immutable derivative plan and actor."
        } else {
            "approval-record.json does not match the immutable plan and actor."
        };
        problems.push(verify_issue("APPROVAL_RECORD_INVALID", msg, None, None));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_maintenance_verify(
    plan_path_raw: &str,
    out_dir_opt: Option<&str>,
    page_size_opt: Option<usize>,
    timeout_opt: Option<u64>,
    now_ms: i64,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &(dyn HttpTransport + Sync),
    runner: &(dyn TidasRunner + Sync),
) -> Result<Value, AppError> {
    let plan_path = resolve_path(cwd, plan_path_raw);
    let plan_dir = plan_path.parent().unwrap_or(cwd);
    let out_dir = match out_dir_opt {
        Some(d) => resolve_path(cwd, d),
        None => plan_dir.join("verify"),
    };
    let report_path = out_dir.join("readback-verify-report.json");
    let approval_path = plan_dir.join("approval-record.json");
    let plan = parse_maintenance_plan(&read_json_file(cwd, &plan_path, "Maintenance plan")?)?;
    let is_deriv = plan["operation"].as_str() == Some("rebuild-derivatives");
    let progress_path = plan_dir.join(if is_deriv {
        "derivative-submit-progress.jsonl"
    } else {
        "apply-progress.jsonl"
    });
    let commit_path = plan_dir.join("commit-report.json");
    let page_size = normalize_page_size(page_size_opt, false)?;
    let timeout_ms = normalize_timeout_ms(timeout_opt, false)?;
    let now_str =
        format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(now_ms.max(0) as u64));
    let ctx = resolve_remote_context(cwd, env, offline, timeout_ms, now_ms, transport, runner)?;
    if ctx.user_id != plan["account"]["user_id"].as_str().unwrap()
        || Some(ctx.email.as_str()) != plan["account"]["email"].as_str()
    {
        return Err(AppError::cli(
            "DATASET_MAINTENANCE_ACCOUNT_MISMATCH",
            "Current authenticated account does not match the maintenance plan.",
            1,
        ));
    }

    let (current_rows, _, current_comp) = fetch_account_rows(
        &ctx,
        plan["account"]["user_id"].as_str().unwrap(),
        page_size,
    )?;
    let current_by_key: BTreeMap<String, &RemoteRow> =
        current_rows.iter().map(|r| (r.key(), r)).collect();
    let mut problems = Vec::new();

    // Shared protected row + reference closure checks
    let mut protected_passed = 0usize;
    for p in plan["protected_rows"].as_array().unwrap() {
        let rk = maintenance_row_key(
            p["table"].as_str().unwrap(),
            p["id"].as_str().unwrap(),
            p["version"].as_str().unwrap(),
        );
        if current_by_key.get(&rk).map(|r| r.row_sha256()).as_deref() == p["row_sha256"].as_str() {
            protected_passed += 1;
        } else {
            problems.push(json!({
                "code": "PROTECTED_ROW_CHANGED",
                "message": if is_deriv { "Protected primary row changed or disappeared after derivative admission." } else { "Protected row changed or disappeared after maintenance." },
                "table": p["table"], "id": p["id"], "version": p["version"],
            }));
        }
    }
    let mut expected_keys: BTreeSet<String> = plan["protected_rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            maintenance_row_key(
                p["table"].as_str().unwrap(),
                p["id"].as_str().unwrap(),
                p["version"].as_str().unwrap(),
            )
        })
        .collect();
    for a in plan["actions"].as_array().unwrap() {
        if a["action"].as_str() != Some("delete") {
            expected_keys.insert(maintenance_row_key(
                a["table"].as_str().unwrap(),
                a["id"].as_str().unwrap(),
                a["version"].as_str().unwrap(),
            ));
        }
    }
    for r in &current_rows {
        if !expected_keys.contains(&r.key()) {
            problems.push(json!({
                "code": "UNEXPECTED_ACCOUNT_ROW",
                "message": if is_deriv { "Unexpected current-account primary row exists after derivative admission." } else { "Unexpected current-account row exists after maintenance." },
                "table": r.table, "id": r.id, "version": r.version,
            }));
        }
    }

    let ref_sha = sha256_json(&projected_reference_fingerprint(&current_rows));
    if Some(ref_sha.as_str()) != plan["projected_reference_sha256"].as_str() {
        problems.push(verify_issue(
            "PROJECTED_REFERENCE_CLOSURE_MISMATCH",
            if is_deriv {
                "Primary readback reference closure differs from the approved plan."
            } else {
                "Readback reference closure differs from the approved plan."
            },
            None,
            Some(json!({ "expected": plan["projected_reference_sha256"], "actual": ref_sha })),
        ));
    }

    if is_deriv {
        let action = &plan["actions"][0];
        let baseline = &action["derivative_before"];
        let primary_rk = maintenance_row_key(
            action["table"].as_str().unwrap(),
            action["id"].as_str().unwrap(),
            action["version"].as_str().unwrap(),
        );
        if current_by_key
            .get(&primary_rk)
            .map(|r| r.row_sha256())
            .as_deref()
            != action["before"]["row_sha256"].as_str()
        {
            problems.push(verify_issue(
                "DERIVATIVE_PRIMARY_ROW_DRIFT",
                "The process primary row changed after derivative planning.",
                Some(action),
                None,
            ));
        }
        check_approval_record(&approval_path, cwd, &plan, &mut problems);

        let mut proofs = Vec::new();
        for (idx, val) in read_json_lines_if_present(&progress_path)?
            .into_iter()
            .enumerate()
        {
            let parsed_ok = val.get("schema_version").and_then(Value::as_i64) == Some(1)
                && val.get("plan_sha256") == plan.get("plan_sha256")
                && val.get("operation_id") == plan.get("operation_id")
                && val.get("action_id") == action.get("action_id")
                && val.get("target_mode").and_then(Value::as_str) == Some("owner_draft")
                && val["actor"].get("user_id") == plan["account"].get("user_id")
                && val["actor"].get("email") == plan["account"].get("email")
                && val.get("started_at_utc").is_some_and(Value::is_string)
                && val.get("ended_at_utc").is_some_and(Value::is_string)
                && val.get("result").and_then(Value::as_str) == Some("accepted")
                && val.get("proof").is_some_and(Value::is_object);
            let parsed = if parsed_ok {
                let mut w = val["proof"].as_object().unwrap().clone();
                w.insert("ok".to_string(), json!(true));
                w.insert(
                    "command".to_string(),
                    json!("cmd_dataset_derivative_rebuild_plan_guarded"),
                );
                parse_derivative_submit_response(&Value::Object(w), &plan).ok()
            } else {
                None
            };
            match parsed {
                Some(p) => proofs.push(p),
                None => problems.push(verify_issue(
                    "DERIVATIVE_SUBMIT_PROGRESS_INVALID",
                    "Derivative submit progress contains an invalid or foreign entry.",
                    None,
                    Some(json!({ "line": idx + 1 })),
                )),
            }
        }
        let admissions = proofs.len();
        let adm_proof = if proofs.is_empty() {
            problems.push(verify_issue(
                "DERIVATIVE_ADMISSION_MISSING",
                "No valid guarded-RPC derivative admission proof exists.",
                None,
                None,
            ));
            None
        } else if proofs
            .iter()
            .map(derivative_proof_identity)
            .collect::<BTreeSet<_>>()
            .len()
            != 1
        {
            problems.push(verify_issue(
                "DERIVATIVE_ADMISSION_REPLAY_MISMATCH",
                "Derivative admission entries do not identify one durable request.",
                None,
                None,
            ));
            None
        } else {
            proofs.pop()
        };

        if !commit_path.exists() {
            problems.push(verify_issue(
                "COMMIT_REPORT_MISSING",
                "commit-report.json is missing.",
                None,
                None,
            ));
        } else {
            let ok_commit = read_json_file(cwd, &commit_path, "Maintenance commit report")
                .ok()
                .is_some_and(|c| {
                    let cp = c.get("derivative_admission");
                    c.get("schema_version").and_then(Value::as_i64) == Some(1)
                        && c.get("status").and_then(Value::as_str) == Some("accepted")
                        && c.get("plan_sha256") == plan.get("plan_sha256")
                        && c.get("operation").and_then(Value::as_str) == Some("rebuild-derivatives")
                        && c.get("operation_id") == plan.get("operation_id")
                        && cp.and_then(|x| x.get("admission")).and_then(Value::as_str)
                            == Some("accepted")
                        && adm_proof.as_ref().is_some_and(|ap| {
                            cp.is_some_and(|x| {
                                derivative_proof_identity(x) == derivative_proof_identity(ap)
                            })
                        })
                });
            if !ok_commit {
                problems.push(verify_issue(
                    "COMMIT_REPORT_INCOMPLETE",
                    "commit-report.json does not prove guarded derivative admission.",
                    None,
                    None,
                ));
            }
        }

        let mut status_proof: Option<Value> = None;
        let mut raw_status: Option<Value> = None;
        let mut category = "failed";
        if let Some(ref ap) = adm_proof {
            match ctx
                .invoke_rpc(
                    "cmd_dataset_derivative_rebuild_read",
                    &json!({ "p_request_id": ap["request_id"] }),
                )
                .and_then(|raw| {
                    let sp = parse_derivative_status_response(&raw, &plan, ap)?;
                    Ok((raw, sp))
                }) {
                Ok((raw, sp)) => {
                    category = match sp["status"].as_str().unwrap() {
                        "completed" => "passed",
                        "stale" | "failed" => "failed",
                        _ => "pending",
                    };
                    raw_status = Some(raw);
                    status_proof = Some(sp);
                }
                Err(e) => problems.push(verify_issue(
                    "DERIVATIVE_STATUS_READ_FAILED",
                    "Guarded derivative request status could not be validated.",
                    None,
                    Some(json!(e.message)),
                )),
            }
        }

        let cur_snap = ctx
            .invoke_rpc(
                "cmd_dataset_derivative_rebuild_snapshot",
                &json!({
                    "p_table": "processes",
                    "p_id": action["id"],
                    "p_version": action["version"],
                }),
            )
            .and_then(|raw| {
                parse_derivative_snapshot_response(
                    &raw,
                    action["id"].as_str().unwrap(),
                    action["version"].as_str().unwrap(),
                    action["expected_user_id"].as_str().unwrap(),
                )
            });
        let cur_snap = match cur_snap {
            Ok(s) => Some(s),
            Err(e) => {
                problems.push(verify_issue(
                    "DERIVATIVE_SNAPSHOT_READ_FAILED",
                    "Fresh action-scoped derivative snapshot could not be validated.",
                    Some(action),
                    Some(json!(e.message)),
                ));
                None
            }
        };
        if let Some(ref cs) = cur_snap
            && (cs["modified_at"] != baseline["modified_at"]
                || cs["json_sha256"] != baseline["json_sha256"]
                || cs["json_ordered_sha256"] != baseline["json_ordered_sha256"])
        {
            problems.push(verify_issue(
                "DERIVATIVE_PRIMARY_SNAPSHOT_DRIFT",
                "Fresh derivative snapshot no longer matches frozen primary preconditions.",
                Some(action),
                None,
            ));
        }
        if let Some(ref sp) = status_proof {
            if category == "failed" {
                problems.push(verify_issue(
                    "DERIVATIVE_REQUEST_FAILED",
                    "The durable derivative request reached a failed terminal state. This does not prove that its primary-write fence has been released; inspect raw_evidence.",
                    Some(action),
                    Some(json!({ "status": sp["status"], "error": sp["error"] })),
                ));
            } else if category == "passed" {
                let cur_emb = cur_snap
                    .as_ref()
                    .and_then(|s| s["embedding_ft_at"].as_str())
                    .and_then(parse_strict_iso_utc_ms);
                let base_emb = baseline["embedding_ft_at"]
                    .as_str()
                    .and_then(parse_strict_iso_utc_ms);
                let fresh = cur_snap.as_ref().is_some_and(|cs| {
                    sp["completed_snapshot_sha256"] == cs["snapshot_sha256"]
                        && cs["extracted_md_sha256"].is_string()
                        && cs["embedding_ft_sha256"].is_string()
                        && cur_emb.is_some_and(|ce| base_emb.is_none_or(|be| ce > be))
                });
                if !fresh {
                    problems.push(verify_issue(
                        "DERIVATIVE_COMPLETION_PROOF_MISMATCH",
                        "Completed status lacks matching current markdown/vector freshness proof.",
                        Some(action),
                        None,
                    ));
                }
            }
        }

        let final_status = if !problems.is_empty() {
            "failed"
        } else {
            category
        };
        let observed = match final_status {
            "passed" => "derivative_current",
            "pending" => "derivative_pending",
            _ => "mismatch",
        };
        let mut rep = json!({
            "schema_version": 1,
            "generated_at_utc": now_str,
            "status": final_status,
            "task_id": plan["task_id"],
            "operation": plan["operation"],
            "operation_id": plan["operation_id"],
            "target_mode": plan["target_mode"],
            "plan_sha256": plan["plan_sha256"],
            "actor": { "user_id": ctx.user_id, "email": ctx.email },
            "snapshot_completeness": current_comp,
            "summary": {
                "actions": 1,
                "action_checks_passed": if final_status == "passed" { 1 } else { 0 },
                "protected_rows": plan["protected_rows"].as_array().unwrap().len(),
                "protected_checks_passed": protected_passed,
                "progress_successes": 0,
                "derivative_admissions": admissions,
                "derivative_request_status": status_proof.as_ref().and_then(|s| s["status"].as_str()).unwrap_or("unknown"),
                "dangling_deleted_target_references": 0,
                "issues": problems.len(),
            },
            "action_checks": [{
                "action_id": action["action_id"],
                "status": final_status,
                "observed": observed,
            }],
            "issues": problems,
            "artifacts": {
                "plan": plan_path.to_string_lossy(),
                "approval_record": approval_path.to_string_lossy(),
                "apply_progress": progress_path.to_string_lossy(),
                "derivative_submit_progress": progress_path.to_string_lossy(),
                "commit_report": commit_path.to_string_lossy(),
                "report": report_path.to_string_lossy(),
            },
        });
        if let (Some(sp), Some(rs)) = (status_proof, raw_status) {
            rep.as_object_mut().unwrap().insert(
                "derivative_status".to_string(),
                json!({
                    "proof": sp,
                    "raw_evidence": rs,
                    "note": "raw_evidence preserves database fence and timeout state; failed does not imply the primary row is editable unless that evidence explicitly proves fence release.",
                }),
            );
        }
        write_maint_json_artifact(&report_path, &rep)?;
        return Ok(rep);
    }

    // Standard row-level verify
    let plan_actions = plan["actions"].as_array().unwrap();
    let mut action_checks = Vec::with_capacity(plan_actions.len());
    for action in plan_actions {
        let exact = fetch_exact_rows(
            &ctx,
            action["table"].as_str().unwrap(),
            action["id"].as_str().unwrap(),
            action["version"].as_str().unwrap(),
        )?;
        if action["action"].as_str() == Some("delete") {
            let passed = exact.is_empty();
            if !passed {
                problems.push(verify_issue(
                    "DELETE_TARGET_STILL_VISIBLE",
                    "Deleted target is still visible.",
                    Some(action),
                    None,
                ));
            }
            action_checks.push(json!({
                "action_id": action["action_id"],
                "status": if passed { "passed" } else { "failed" },
                "observed": if passed { "absent" } else { "mismatch" },
            }));
        } else {
            let desired_ok = load_desired_payload(plan_dir, action).is_ok();
            let row = if exact.len() == 1 {
                Some(&exact[0])
            } else {
                None
            };
            let passed = desired_ok
                && row.is_some_and(|r| {
                    r.payload_sha256().as_deref() == action["desired_payload"]["sha256"].as_str()
                        && r.user_id.as_deref() == action["expected_user_id"].as_str()
                        && r.state_code == Some(0)
                        && r.model_id.as_deref() == action["before"]["model_id"].as_str()
                        && r.rule_verification == action["before"]["rule_verification"].as_bool()
                });
            if !passed {
                problems.push(verify_issue(
                    "SAVE_DRAFT_READBACK_MISMATCH",
                    "Saved draft payload, owner, state, model_id, or rule_verification did not match the plan.",
                    Some(action),
                    None,
                ));
            }
            action_checks.push(json!({
                "action_id": action["action_id"],
                "status": if passed { "passed" } else { "failed" },
                "observed": if passed { "desired_payload" } else { "mismatch" },
            }));
        }
    }

    let deletes: Vec<&Value> = plan_actions
        .iter()
        .filter(|a| a["action"].as_str() == Some("delete"))
        .collect();
    let dangling: Vec<Value> = reference_impacts(&current_rows, &deletes, "verify")
        .into_iter()
        .map(|imp| {
            json!({
                "target_action_id": imp["target_action_id"],
                "source_key": maintenance_row_key(
                    imp["source_table"].as_str().unwrap(),
                    imp["source_id"].as_str().unwrap(),
                    imp["source_version"].as_str().unwrap(),
                ),
                "path": imp["reference_path"],
            })
        })
        .collect();
    if !dangling.is_empty() {
        problems.push(verify_issue(
            "DELETED_TARGET_REFERENCED",
            "Readback contains references to a deleted target.",
            None,
            Some(Value::Array(dangling.clone())),
        ));
    }

    check_approval_record(&approval_path, cwd, &plan, &mut problems);

    let actions_by_id: BTreeMap<&str, &Value> = plan_actions
        .iter()
        .map(|a| (a["action_id"].as_str().unwrap(), a))
        .collect();
    let mut succ_ids = BTreeSet::new();
    for (idx, entry) in read_json_lines_if_present(&progress_path)?
        .into_iter()
        .enumerate()
    {
        let act = entry
            .get("action_id")
            .and_then(Value::as_str)
            .and_then(|id| actions_by_id.get(id).copied());
        let valid = act.is_some_and(|a| {
            let o = entry.as_object().unwrap();
            let res = o.get("result").and_then(Value::as_str);
            o.get("schema_version").and_then(Value::as_i64) == Some(1)
                && o.get("plan_sha256") == plan.get("plan_sha256")
                && o.get("operation_id") == plan.get("operation_id")
                && o.get("action") == a.get("action")
                && o.get("table") == a.get("table")
                && o.get("id") == a.get("id")
                && o.get("version") == a.get("version")
                && o.get("reason_code") == a.get("reason_code")
                && o.get("before_sha256") == a["before"].get("row_sha256")
                && o.get("started_at_utc").is_some_and(Value::is_string)
                && o.get("ended_at_utc").is_some_and(Value::is_string)
                && o["actor"].get("user_id") == plan["account"].get("user_id")
                && o["actor"].get("email") == plan["account"].get("email")
                && o.get("audit_context")
                    .and_then(Value::as_object)
                    .is_some_and(|ac| {
                        ac.get("plan_sha256") == plan.get("plan_sha256")
                            && ac.get("operation_id") == plan.get("operation_id")
                            && ac.get("action_id") == a.get("action_id")
                            && ac.get("reason_code") == a.get("reason_code")
                            && ac.get("source").and_then(Value::as_str) == Some(AUDIT_SOURCE)
                            && !ac.contains_key("target_mode")
                    })
                && !o.contains_key("target_mode")
                && !o.contains_key("batch_id")
                && !o.contains_key("batch_request_sha256")
                && !o.contains_key("database_audit_id")
                && !o.contains_key("summary_audit_id")
                && !o.contains_key("plan_request_sha256")
                && !o.contains_key("plan_summary_audit_id")
                && o.get("rollback").is_some_and(|rb| {
                    rb.is_object() && sha256_json(rb) == sha256_json(&a["rollback"])
                })
                && match res {
                    Some("success") => {
                        o.get("remote_result_sha256").is_some_and(Value::is_string)
                            && o.get("error") == Some(&Value::Null)
                            && if a["action"].as_str() == Some("delete") {
                                o.get("after_sha256") == Some(&Value::Null)
                            } else {
                                o.get("after_sha256").is_some_and(Value::is_string)
                            }
                    }
                    Some("failed") => {
                        o.get("remote_result_sha256") == Some(&Value::Null)
                            && o.get("after_sha256") == Some(&Value::Null)
                            && o.get("error").is_some_and(Value::is_string)
                    }
                    _ => false,
                }
        });
        if !valid {
            problems.push(verify_issue(
                "APPLY_PROGRESS_ENTRY_INVALID",
                "apply-progress.jsonl contains an invalid or foreign entry.",
                None,
                Some(json!({ "line": idx + 1, "action_id": act.and_then(|a| a.get("action_id")) })),
            ));
            continue;
        }
        if entry["result"].as_str() == Some("success") {
            let aid = act.unwrap()["action_id"].as_str().unwrap();
            if !succ_ids.insert(aid.to_string()) {
                problems.push(verify_issue(
                    "APPLY_PROGRESS_SUCCESS_DUPLICATE",
                    "apply-progress.jsonl contains more than one success proof for an action.",
                    None,
                    Some(json!({ "line": idx + 1, "action_id": aid })),
                ));
            }
        }
    }
    for a in plan_actions {
        if !succ_ids.contains(a["action_id"].as_str().unwrap()) {
            problems.push(verify_issue(
                "ACTION_SUCCESS_LOG_MISSING",
                "No successful apply-progress entry exists.",
                Some(a),
                None,
            ));
        }
    }
    if !commit_path.exists() {
        problems.push(verify_issue(
            "COMMIT_REPORT_MISSING",
            "commit-report.json is missing.",
            None,
            None,
        ));
    } else {
        let ok_commit = read_json_file(cwd, &commit_path, "Maintenance commit report")
            .ok()
            .is_some_and(|c| {
                let ca = c.get("actions").and_then(Value::as_array);
                let act_match = ca.is_some_and(|arr| {
                    let by_id: BTreeMap<&str, &Value> = arr
                        .iter()
                        .filter_map(|e| e.get("action_id").and_then(Value::as_str).map(|k| (k, e)))
                        .collect();
                    arr.len() == plan_actions.len()
                        && by_id.len() == plan_actions.len()
                        && plan_actions.iter().all(|a| {
                            by_id
                                .get(a["action_id"].as_str().unwrap())
                                .is_some_and(|e| {
                                    e.get("action") == a.get("action")
                                        && e.get("table") == a.get("table")
                                        && e.get("id") == a.get("id")
                                        && e.get("version") == a.get("version")
                                        && e.get("status").and_then(Value::as_str)
                                            == Some("success")
                                        && e.get("error") == Some(&Value::Null)
                                })
                        })
                });
                c.get("schema_version").and_then(Value::as_i64) == Some(1)
                    && c.get("plan_sha256") == plan.get("plan_sha256")
                    && c.get("task_id") == plan.get("task_id")
                    && c.get("operation") == plan.get("operation")
                    && c.get("operation_id") == plan.get("operation_id")
                    && c.get("target_mode") == plan.get("target_mode")
                    && c.get("status").and_then(Value::as_str) == Some("completed")
                    && c["actor"].get("user_id") == plan["account"].get("user_id")
                    && c["actor"].get("email") == plan["account"].get("email")
                    && c["summary"].get("actions").and_then(Value::as_u64)
                        == Some(plan_actions.len() as u64)
                    && c["summary"].get("success").and_then(Value::as_u64)
                        == Some(plan_actions.len() as u64)
                    && c["summary"].get("failed").and_then(Value::as_u64) == Some(0)
                    && c["summary"].get("pending").and_then(Value::as_u64) == Some(0)
                    && act_match
            });
        if !ok_commit {
            problems.push(verify_issue(
                "COMMIT_REPORT_INCOMPLETE",
                "commit-report.json does not prove full successful completion for this plan.",
                None,
                None,
            ));
        }
    }

    let report = json!({
        "schema_version": 1,
        "generated_at_utc": now_str,
        "status": if problems.is_empty() { "passed" } else { "failed" },
        "task_id": plan["task_id"],
        "operation": plan["operation"],
        "operation_id": plan["operation_id"],
        "target_mode": plan["target_mode"],
        "plan_sha256": plan["plan_sha256"],
        "actor": { "user_id": ctx.user_id, "email": ctx.email },
        "snapshot_completeness": current_comp,
        "summary": {
            "actions": plan_actions.len(),
            "action_checks_passed": action_checks.iter().filter(|c| c["status"] == "passed").count(),
            "protected_rows": plan["protected_rows"].as_array().unwrap().len(),
            "protected_checks_passed": protected_passed,
            "progress_successes": succ_ids.len(),
            "dangling_deleted_target_references": dangling.len(),
            "issues": problems.len(),
        },
        "action_checks": action_checks,
        "issues": problems,
        "artifacts": {
            "plan": plan_path.to_string_lossy(),
            "approval_record": approval_path.to_string_lossy(),
            "apply_progress": progress_path.to_string_lossy(),
            "commit_report": commit_path.to_string_lossy(),
            "report": report_path.to_string_lossy(),
        },
    });
    write_maint_json_artifact(&report_path, &report)?;
    Ok(report)
}

// --- 4. dataset maintenance clear-account ---

fn write_maint_json_artifact(path: &Path, val: &Value) -> Result<(), AppError> {
    write_json_artifact(path, val, false).map_err(|e| {
        AppError::cli(
            "DATASET_MAINTENANCE_ARTIFACT_WRITE_FAILED",
            format!(
                "Could not write maintenance artifact {}: {e}",
                path.display()
            ),
            1,
        )
    })
}

fn write_json_artifacts(items: &[(&Path, &Value)]) -> Result<(), AppError> {
    for (path, val) in items {
        write_maint_json_artifact(path, val)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_maintenance_clear_account(
    out_dir_opt: Option<&str>,
    state_codes_opt: Option<Vec<i64>>,
    page_size_opt: Option<usize>,
    timeout_opt: Option<u64>,
    commit: bool,
    confirm: Option<&str>,
    now_ms: i64,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &(dyn HttpTransport + Sync),
    runner: &(dyn TidasRunner + Sync),
) -> Result<Value, AppError> {
    let page_size = normalize_page_size(page_size_opt, true)?;
    let timeout_ms = normalize_timeout_ms(timeout_opt, true)?;
    let state_codes: Option<Vec<i64>> = state_codes_opt.and_then(|v| {
        let mut s: Vec<i64> = v.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        s.sort();
        (!s.is_empty()).then_some(s)
    });
    let out_dir = resolve_path(
        cwd,
        out_dir_opt.unwrap_or("dataset-maintenance/clear-account"),
    );
    let now_str =
        format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(now_ms.max(0) as u64));
    let ctx = resolve_remote_context(cwd, env, offline, timeout_ms, now_ms, transport, runner)?;
    if commit && normalize_email(confirm.unwrap_or("")) != normalize_email(&ctx.email) {
        return Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_CONFIRMATION_REQUIRED",
            "--commit requires --confirm to exactly match the current authenticated account email.",
            2,
            json!({ "expected_email": ctx.email, "received_email": confirm }),
        ));
    }

    let fetch_clear_table = |table: &str| -> Result<(Vec<Value>, Vec<String>, Value), AppError> {
        let (rows, urls, comp) = fetch_complete_postgrest_pages(
            table,
            page_size,
            None,
            &mut |offset, cur_ps| {
                let mut url = Url::parse(&format!(
                    "{}/{table}",
                    ctx.runtime.rest_base_url.trim_end_matches('/')
                ))
                .unwrap();
                {
                    let mut pairs = url.query_pairs_mut();
                    pairs.append_pair("select", "id,version,user_id,state_code,modified_at");
                    pairs.append_pair("user_id", &format!("eq.{}", ctx.user_id));
                    if let Some(ref codes) = state_codes {
                        let joined = codes
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(",");
                        pairs.append_pair("state_code", &format!("in.({joined})"));
                    }
                    pairs.append_pair("order", "id.asc,version.asc");
                    pairs.append_pair("limit", &cur_ps.to_string());
                    pairs.append_pair("offset", &offset.to_string());
                }
                let source_url = url.to_string();
                let (body, cr) = ctx.fetch_json_response(
                    "GET",
                    &source_url,
                    &[("Prefer", "count=exact")],
                    None,
                    &format!("{table} RLS visible snapshot"),
                )?;
                let Some(arr) = body.as_array() else {
                    return Err(AppError::cli_with_details(
                        "DATASET_MAINTENANCE_SNAPSHOT_INVALID",
                        format!("Remote {table} snapshot response was not an array."),
                        1,
                        body,
                    ));
                };
                let mut out_rows = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(o) = item.as_object() else {
                        return Err(AppError::cli(
                            "DATASET_MAINTENANCE_SNAPSHOT_INVALID",
                            format!("Remote {table} snapshot contained an invalid account row."),
                            1,
                        ));
                    };
                    let id = trim_token(o.get("id"));
                    let ver = trim_token(o.get("version"));
                    let uid = trim_token(o.get("user_id"));
                    if id.is_none() || ver.is_none() || uid.as_deref() != Some(ctx.user_id.as_str())
                    {
                        return Err(AppError::cli(
                            "DATASET_MAINTENANCE_SNAPSHOT_INVALID",
                            format!("Remote {table} snapshot contained an invalid account row."),
                            1,
                        ));
                    }
                    out_rows.push(RemoteRow {
                        table: table.to_string(),
                        id: id.unwrap(),
                        version: ver.unwrap(),
                        user_id: uid,
                        state_code: normalize_state_code_val(o.get("state_code")),
                        modified_at: trim_token(o.get("modified_at")),
                        json_ordered: None,
                        model_id: None,
                        rule_verification: None,
                    });
                }
                Ok(PageFetchResult {
                    rows: out_rows,
                    source_url,
                    content_range: cr,
                })
            },
            &|r| Some(format!("{}\u{0000}{}", r.id, r.version)),
        )?;
        let json_rows = rows
            .into_iter()
            .map(|r| {
                json!({
                    "table": r.table,
                    "id": r.id,
                    "version": r.version,
                    "user_id": r.user_id,
                    "state_code": r.state_code,
                    "modified_at": r.modified_at,
                })
            })
            .collect();
        Ok((json_rows, urls, comp))
    };

    type ClearTableSnapshot = (&'static str, Vec<Value>, Vec<String>);
    let fetch_all_clear = || -> Result<(Vec<ClearTableSnapshot>, Value), AppError> {
        let mut tables = Vec::with_capacity(CLEAR_ACCOUNT_TABLES.len());
        let mut comps = Vec::with_capacity(CLEAR_ACCOUNT_TABLES.len());
        for &tbl in CLEAR_ACCOUNT_TABLES {
            let (rows, urls, comp) = fetch_clear_table(tbl)?;
            tables.push((tbl, rows, urls));
            comps.push((tbl, comp));
        }
        let comp = build_snapshot_completeness(CLEAR_ACCOUNT_TABLES, page_size, &comps);
        Ok((tables, comp))
    };

    let (snap_tables, snap_comp) = fetch_all_clear()?;
    let snap_rows: Vec<Value> = snap_tables
        .iter()
        .flat_map(|(_, rows, _)| rows.iter().cloned())
        .collect();
    let art_snap = out_dir.join("rls-visible-snapshot.json");
    let art_dry = out_dir.join("dry-run-report.json");
    let art_appr = if commit {
        Some(out_dir.join("approval-record.json"))
    } else {
        None
    };
    let art_comm = if commit {
        Some(out_dir.join("commit-report.json"))
    } else {
        None
    };
    let art_ver = if commit {
        Some(out_dir.join("readback-verify-report.json"))
    } else {
        None
    };

    write_maint_json_artifact(
        &art_snap,
        &json!({
            "schema_version": 1,
            "generated_at_utc": now_str,
            "account": {
                "email": ctx.email,
                "user_id": ctx.user_id,
                "session_source": ctx.session_source,
            },
            "filters": {
                "tables": CLEAR_ACCOUNT_TABLES,
                "state_codes": state_codes,
                "page_size": page_size,
            },
            "completeness": snap_comp,
            "row_count": snap_rows.len(),
            "rows": snap_rows,
        }),
    )?;

    let delete_url = format!("{}/functions/v1/app_dataset_delete", ctx.project_base_url);
    let mut table_reports = Vec::with_capacity(CLEAR_ACCOUNT_TABLES.len());
    let mut blocked = false;
    for (tbl, rows, urls) in &snap_tables {
        if !commit {
            table_reports.push(json!({
                "table": tbl,
                "status": "dry_run",
                "candidates": rows.len(),
                "deleted": 0,
                "remaining": Value::Null,
                "source_urls": urls,
                "delete_url": Value::Null,
                "error": Value::Null,
            }));
            continue;
        }
        if blocked {
            table_reports.push(json!({
                "table": tbl,
                "status": "skipped_after_failure",
                "candidates": rows.len(),
                "deleted": 0,
                "remaining": rows.len(),
                "source_urls": urls,
                "delete_url": Value::Null,
                "error": "Skipped because an earlier table delete or readback verification failed.",
            }));
            continue;
        }
        if rows.is_empty() {
            table_reports.push(json!({
                "table": tbl,
                "status": "skipped_empty",
                "candidates": 0,
                "deleted": 0,
                "remaining": 0,
                "source_urls": urls,
                "delete_url": Value::Null,
                "error": Value::Null,
            }));
            continue;
        }
        let mut deleted_cnt = 0usize;
        let mut failures: Vec<String> = Vec::new();
        for r in rows {
            if r["state_code"].as_i64() != Some(0) {
                failures.push(format!(
                    "{}:{}@{} Protected non-draft row state_code={}; cmd_dataset_delete only deletes draft rows.",
                    tbl,
                    r["id"].as_str().unwrap(),
                    r["version"].as_str().unwrap(),
                    r["state_code"]
                ));
                continue;
            }
            let body = serde_json::to_string(&json!({
                "table": tbl,
                "id": r["id"],
                "version": r["version"],
            }))
            .unwrap();
            match ctx.fetch_json_response(
                "POST",
                &delete_url,
                &[("Content-Type", "application/json")],
                Some(&body),
                &delete_url,
            ) {
                Ok((val, _)) if val.get("ok") == Some(&Value::Bool(true)) => {
                    deleted_cnt += 1;
                }
                Ok(_) => {
                    failures.push(format!(
                        "{}:{}@{} Dataset command returned an unexpected payload for {delete_url}",
                        tbl,
                        r["id"].as_str().unwrap(),
                        r["version"].as_str().unwrap(),
                    ));
                }
                Err(e) => {
                    failures.push(format!(
                        "{}:{}@{} {}",
                        tbl,
                        r["id"].as_str().unwrap(),
                        r["version"].as_str().unwrap(),
                        e.message
                    ));
                }
            }
        }
        match fetch_clear_table(tbl) {
            Ok((rb_rows, rb_urls, _)) => {
                let remaining = rb_rows.len();
                let failed = remaining > 0 || !failures.is_empty();
                blocked = failed;
                let mut merged_urls = urls.clone();
                merged_urls.extend(rb_urls);
                let err_val = if failed {
                    let mut parts = Vec::new();
                    if !failures.is_empty() {
                        parts.push(format!("{} row delete request(s) failed.", failures.len()));
                    }
                    if remaining > 0 {
                        parts.push(format!(
                            "{remaining} row(s) remained after delete readback."
                        ));
                    }
                    parts.extend(failures.into_iter().take(5));
                    json!(parts.join(" "))
                } else {
                    Value::Null
                };
                table_reports.push(json!({
                    "table": tbl,
                    "status": if failed { "failed" } else { "deleted" },
                    "candidates": rows.len(),
                    "deleted": rows.len().saturating_sub(remaining).max(deleted_cnt),
                    "remaining": remaining,
                    "source_urls": merged_urls,
                    "delete_url": delete_url,
                    "error": err_val,
                }));
            }
            Err(e) => {
                blocked = true;
                table_reports.push(json!({
                    "table": tbl,
                    "status": "failed",
                    "candidates": rows.len(),
                    "deleted": 0,
                    "remaining": rows.len(),
                    "source_urls": urls,
                    "delete_url": Value::Null,
                    "error": e.message,
                }));
            }
        }
    }

    let mut readback_comp = Value::Null;
    let mut readback_err: Option<String> = None;
    if commit {
        match fetch_all_clear() {
            Ok((rb_tables, rb_comp)) => {
                readback_comp = rb_comp;
                for ((_, rb_rows, rb_urls), rep) in rb_tables.iter().zip(table_reports.iter_mut()) {
                    rep["remaining"] = json!(rb_rows.len());
                    rep["source_urls"]
                        .as_array_mut()
                        .unwrap()
                        .extend(rb_urls.iter().map(|u| json!(u)));
                    if !rb_rows.is_empty() {
                        let msg = format!(
                            "{} row(s) remained in the final all-table readback.",
                            rb_rows.len()
                        );
                        rep["status"] = json!("failed");
                        rep["error"] = match rep["error"].as_str() {
                            Some(prev) => json!(format!("{prev} {msg}")),
                            None => json!(msg),
                        };
                    }
                }
            }
            Err(e) => {
                readback_err = Some(format!(
                    "Final all-table readback could not prove account state: {}",
                    e.message
                ));
            }
        }
    }

    let mut by_table = Map::new();
    let mut tot_cand = 0u64;
    let mut tot_del = 0u64;
    let mut tot_rem = 0u64;
    let mut tot_fail = if readback_err.is_some() { 1u64 } else { 0u64 };
    for rep in &table_reports {
        let t = rep["table"].as_str().unwrap();
        let c = rep["candidates"].as_u64().unwrap();
        let d = rep["deleted"].as_u64().unwrap();
        let r = rep["remaining"].as_u64().unwrap_or(0);
        tot_cand += c;
        tot_del += d;
        tot_rem += r;
        if rep["status"].as_str() == Some("failed") {
            tot_fail += 1;
        }
        by_table.insert(
            t.to_string(),
            json!({
                "candidates": c,
                "deleted": d,
                "remaining": rep["remaining"],
                "status": rep["status"],
            }),
        );
    }
    let final_ok = readback_comp.get("row_count").and_then(Value::as_u64) == Some(0);
    let status = if commit {
        if tot_fail == 0 && tot_rem == 0 && final_ok {
            "cleared_account"
        } else {
            "completed_with_failures"
        }
    } else {
        "planned_account_clear"
    };
    let report = json!({
        "schema_version": 1,
        "generated_at_utc": now_str,
        "status": status,
        "mode": if commit { "commit" } else { "dry-run" },
        "account": {
            "email": ctx.email,
            "user_id": ctx.user_id,
            "session_source": ctx.session_source,
        },
        "filters": {
            "tables": CLEAR_ACCOUNT_TABLES,
            "state_codes": state_codes,
            "page_size": page_size,
        },
        "snapshot_completeness": snap_comp,
        "readback_completeness": readback_comp,
        "readback_error": readback_err,
        "summary": {
            "total_candidates": tot_cand,
            "total_deleted": tot_del,
            "total_remaining": tot_rem,
            "total_failures": tot_fail,
            "by_table": Value::Object(by_table),
        },
        "tables": table_reports,
        "artifacts": {
            "rls_visible_snapshot": art_snap.to_string_lossy(),
            "dry_run_report": art_dry.to_string_lossy(),
            "approval_record": art_appr.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "commit_report": art_comm.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "readback_verify_report": art_ver.as_ref().map(|p| p.to_string_lossy().into_owned()),
        },
    });
    let mut dry_copy = report.as_object().unwrap().clone();
    dry_copy.insert("mode".to_string(), json!("dry-run"));
    dry_copy.insert("status".to_string(), json!("planned_account_clear"));
    let dry_val = Value::Object(dry_copy);
    if let (Some(ap), Some(cp), Some(vp)) = (art_appr, art_comm, art_ver) {
        let appr_val = json!({
            "schema_version": 1,
            "approved_at_utc": now_str,
            "operation": "clear-account",
            "account": report["account"],
            "confirmed_email": confirm,
            "filters": report["filters"],
            "candidate_count": tot_cand,
            "snapshot_completeness": report["snapshot_completeness"],
        });
        let ver_tables: Vec<Value> = report["tables"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                json!({
                    "table": t["table"],
                    "candidates": t["candidates"],
                    "deleted": t["deleted"],
                    "remaining": t["remaining"],
                    "status": t["status"],
                    "error": t["error"],
                })
            })
            .collect();
        let ver_val = json!({
            "schema_version": 1,
            "generated_at_utc": now_str,
            "status": report["status"],
            "initial_snapshot_completeness": report["snapshot_completeness"],
            "readback_completeness": report["readback_completeness"],
            "readback_error": report["readback_error"],
            "tables": ver_tables,
        });
        write_json_artifacts(&[
            (&art_dry, &dry_val),
            (&ap, &appr_val),
            (&cp, &report),
            (&vp, &ver_val),
        ])?;
    } else {
        write_json_artifacts(&[(&art_dry, &dry_val)])?;
    }
    Ok(report)
}

// --- CLI option parsing & entrypoint ---

struct ParsedMaintFlags {
    flags: BTreeSet<String>,
    singles: BTreeMap<String, String>,
    multiples: BTreeMap<String, Vec<String>>,
}

fn parse_maint_flags(
    args: &[String],
    bool_opts: &[&str],
    val_opts: &[&str],
    multi_opts: &[&str],
) -> Result<ParsedMaintFlags, AppError> {
    let mut flags = BTreeSet::new();
    let mut singles = BTreeMap::new();
    let mut multiples: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            flags.insert("help".to_string());
            i += 1;
            continue;
        }
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(AppError::cli(
                "INVALID_ARGS",
                format!("Unexpected argument: {arg}"),
                2,
            ));
        };
        let (name, inline) = match rest.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (rest, None),
        };
        if bool_opts.contains(&name) {
            if inline.is_some() {
                return Err(AppError::cli(
                    "INVALID_ARGS",
                    format!("Option '--{name}' does not take an argument"),
                    2,
                ));
            }
            flags.insert(name.to_string());
            i += 1;
        } else if val_opts.contains(&name) || multi_opts.contains(&name) {
            let val = match inline {
                Some(v) => {
                    i += 1;
                    v
                }
                None => {
                    let Some(next) = args.get(i + 1) else {
                        return Err(AppError::cli(
                            "INVALID_ARGS",
                            format!("Option '--{name}' argument missing"),
                            2,
                        ));
                    };
                    i += 2;
                    next.clone()
                }
            };
            if multi_opts.contains(&name) {
                multiples.entry(name.to_string()).or_default().push(val);
            } else {
                singles.insert(name.to_string(), val);
            }
        } else {
            return Err(AppError::cli(
                "INVALID_ARGS",
                format!("Unknown option '--{name}'"),
                2,
            ));
        }
    }
    Ok(ParsedMaintFlags {
        flags,
        singles,
        multiples,
    })
}

fn parse_pos_u64_flag(
    singles: &BTreeMap<String, String>,
    name: &str,
    allow_zero: bool,
) -> Result<Option<u64>, AppError> {
    let Some(raw) = singles.get(name) else {
        return Ok(None);
    };
    let t = raw.trim();
    let parsed = if is_unsigned_int_str(t) {
        t.parse::<u64>().ok()
    } else {
        None
    };
    match parsed {
        Some(n) if allow_zero || n > 0 => Ok(Some(n)),
        _ => Err(AppError::cli_with_details(
            "DATASET_MAINTENANCE_INTEGER_INVALID",
            format!("--{name} must be a positive integer."),
            2,
            json!({ "flag": format!("--{name}"), "value": raw }),
        )),
    }
}

fn legacy_error_result(
    err: &AppError,
    emit_json_stdout: bool,
    next_actions: Option<Vec<NextAction>>,
) -> CliResult {
    let mut err_obj = Map::new();
    err_obj.insert("code".to_string(), json!(err.code));
    err_obj.insert("message".to_string(), json!(err.message));
    if let Some(ref d) = err.details {
        err_obj.insert("details".to_string(), d.as_ref().clone());
    }
    let mut payload = Map::new();
    payload.insert("error".to_string(), Value::Object(err_obj));
    if let Some(actions) = next_actions.filter(|a| !a.is_empty()) {
        payload.insert(
            "nextActions".to_string(),
            serde_json::to_value(actions).unwrap(),
        );
    }
    let serialized = format!(
        "{}\n",
        serde_json::to_string(&Value::Object(payload)).unwrap()
    );
    CliResult {
        exit_code: err.exit_code.unwrap_or(1),
        stdout: if emit_json_stdout {
            serialized.clone()
        } else {
            String::new()
        },
        stderr: serialized,
    }
}

pub fn run_dataset_maintenance_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    emit_json_stdout: bool,
    http_transport: &(dyn HttpTransport + Sync),
    tidas_runner: &(dyn TidasRunner + Sync),
) -> CliResult {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    run_dataset_maintenance_command_at(
        args,
        cwd,
        env,
        offline,
        emit_json_stdout,
        now_ms,
        http_transport,
        tidas_runner,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_dataset_maintenance_command_at(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    emit_json_stdout: bool,
    now_ms: i64,
    http_transport: &(dyn HttpTransport + Sync),
    tidas_runner: &(dyn TidasRunner + Sync),
) -> CliResult {
    let action = args.first().map(String::as_str).unwrap_or("");
    if action.is_empty() || action == "--help" || action == "-h" {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_maintenance_help()),
            stderr: String::new(),
        };
    }

    let rest = &args[1..];
    let res: Result<CliResult, AppError> = match action {
        "clear-account" => (|| {
            let p = parse_maint_flags(
                rest,
                &["help", "json", "commit", "dry-run"],
                &["out-dir", "page-size", "timeout-ms", "confirm"],
                &["state-code"],
            )?;
            if p.flags.contains("commit") && p.flags.contains("dry-run") {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_CLEAR_ACCOUNT_MODE_CONFLICT",
                    "Cannot pass both --commit and --dry-run.",
                    2,
                ));
            }
            let raw_codes = p.multiples.get("state-code").map_or(&[][..], Vec::as_slice);
            let mut state_codes = Vec::with_capacity(raw_codes.len());
            for c in raw_codes {
                let t = c.trim();
                let parsed = if is_signed_int_str(t) {
                    t.parse::<i64>().ok()
                } else {
                    None
                };
                let Some(n) = parsed else {
                    return Err(AppError::cli_with_details(
                        "DATASET_MAINTENANCE_STATE_CODE_INVALID",
                        "--state-code must be an integer.",
                        2,
                        json!(c),
                    ));
                };
                state_codes.push(n);
            }
            let page_size = parse_pos_u64_flag(&p.singles, "page-size", true)?.map(|n| n as usize);
            let timeout_ms = parse_pos_u64_flag(&p.singles, "timeout-ms", true)?;
            if p.flags.contains("help") {
                return Ok(CliResult {
                    exit_code: 0,
                    stdout: format!("{}\n", render_maintenance_clear_account_help()),
                    stderr: String::new(),
                });
            }
            let report = run_maintenance_clear_account(
                p.singles.get("out-dir").map(String::as_str),
                if state_codes.is_empty() {
                    None
                } else {
                    Some(state_codes)
                },
                page_size,
                timeout_ms,
                p.flags.contains("commit"),
                p.singles.get("confirm").map(String::as_str),
                now_ms,
                cwd,
                env,
                offline,
                http_transport,
                tidas_runner,
            )?;
            Ok(CliResult {
                exit_code: if report["status"].as_str() == Some("completed_with_failures") {
                    1
                } else {
                    0
                },
                stdout: stringify_json(&report, p.flags.contains("json")),
                stderr: String::new(),
            })
        })(),
        "plan" => (|| {
            let p = parse_maint_flags(
                rest,
                &["help", "json"],
                &["scope", "operation", "out-dir", "page-size", "timeout-ms"],
                &[],
            )?;
            if let Some(op) = p.singles.get("operation")
                && !MAINTENANCE_OPERATIONS.contains(&op.as_str())
            {
                return Err(AppError::cli_with_details(
                    "DATASET_MAINTENANCE_OPERATION_INVALID",
                    "Unsupported maintenance operation.",
                    2,
                    json!(op),
                ));
            }
            let page_size = parse_pos_u64_flag(&p.singles, "page-size", false)?.map(|n| n as usize);
            let timeout_ms = parse_pos_u64_flag(&p.singles, "timeout-ms", false)?;
            if p.flags.contains("help") {
                return Ok(CliResult {
                    exit_code: 0,
                    stdout: format!("{}\n", render_maintenance_plan_help()),
                    stderr: String::new(),
                });
            }
            let Some(scope_path) = p.singles.get("scope").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_SCOPE_REQUIRED",
                    "dataset maintenance plan requires --scope.",
                    2,
                ));
            };
            let Some(operation) = p.singles.get("operation").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_OPERATION_REQUIRED",
                    "dataset maintenance plan requires --operation.",
                    2,
                ));
            };
            let Some(out_dir) = p.singles.get("out-dir").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_OUT_DIR_REQUIRED",
                    "dataset maintenance plan requires --out-dir.",
                    2,
                ));
            };
            let report = run_maintenance_plan(
                scope_path,
                operation,
                out_dir,
                page_size,
                timeout_ms,
                now_ms,
                cwd,
                env,
                offline,
                http_transport,
                tidas_runner,
            )?;
            Ok(CliResult {
                exit_code: if report["status"].as_str() == Some("blocked") {
                    1
                } else {
                    0
                },
                stdout: stringify_json(&report, p.flags.contains("json")),
                stderr: String::new(),
            })
        })(),
        "apply" => (|| {
            let p = parse_maint_flags(
                rest,
                &["help", "json", "commit", "dry-run"],
                &[
                    "plan",
                    "approve-plan",
                    "confirm",
                    "timeout-ms",
                    "max-parallel",
                    "global-inbound-proof",
                    "approve-global-inbound-proof",
                ],
                &[],
            )?;
            let max_parallel = if let Some(raw_mp) = p.singles.get("max-parallel") {
                let mp = if is_unsigned_int_str(raw_mp) {
                    raw_mp.parse::<usize>().ok()
                } else {
                    None
                };
                match mp {
                    Some(n) if (1..=8).contains(&n) => Some(n),
                    _ => {
                        return Err(AppError::cli(
                            "INVALID_ARGS",
                            "--max-parallel must be an integer from 1 to 8.",
                            2,
                        ));
                    }
                }
            } else {
                None
            };
            let g_path = p
                .singles
                .get("global-inbound-proof")
                .filter(|s| !s.is_empty());
            let g_appr = p
                .singles
                .get("approve-global-inbound-proof")
                .filter(|s| !s.is_empty());
            if g_path.is_some() != g_appr.is_some() {
                return Err(AppError::cli(
                    "INVALID_ARGS",
                    "--global-inbound-proof and --approve-global-inbound-proof must be provided together.",
                    2,
                ));
            }
            if g_path.is_some() && max_parallel.is_none() {
                return Err(AppError::cli(
                    "INVALID_ARGS",
                    "Global inbound proof flags require --max-parallel.",
                    2,
                ));
            }
            if let Some(ap) = g_appr
                && !is_lower_sha256(ap)
            {
                return Err(AppError::cli(
                    "INVALID_ARGS",
                    "--approve-global-inbound-proof must be a lowercase SHA-256.",
                    2,
                ));
            }
            let timeout_ms = parse_pos_u64_flag(&p.singles, "timeout-ms", false)?;
            if p.flags.contains("help") {
                return Ok(CliResult {
                    exit_code: 0,
                    stdout: format!("{}\n", render_maintenance_apply_help()),
                    stderr: String::new(),
                });
            }
            let Some(plan_path) = p.singles.get("plan").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_PLAN_REQUIRED",
                    "dataset maintenance apply requires --plan.",
                    2,
                ));
            };
            if p.flags.contains("commit") && p.flags.contains("dry-run") {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_APPLY_MODE_CONFLICT",
                    "Cannot pass both --commit and --dry-run.",
                    2,
                ));
            }
            if p.flags.contains("dry-run") {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_APPLY_COMMIT_ONLY",
                    "dataset maintenance apply is commit-only; use dataset maintenance plan for a dry run.",
                    2,
                ));
            }
            if !p.flags.contains("commit") {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_APPLY_COMMIT_REQUIRED",
                    "dataset maintenance apply requires --commit.",
                    2,
                ));
            }
            let Some(approve_plan) = p.singles.get("approve-plan").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_APPROVAL_REQUIRED",
                    "dataset maintenance apply requires --approve-plan <sha256>.",
                    2,
                ));
            };
            let Some(confirm) = p.singles.get("confirm").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_CONFIRM_REQUIRED",
                    "dataset maintenance apply requires --confirm <email>.",
                    2,
                ));
            };
            let report = run_maintenance_apply(
                plan_path,
                approve_plan,
                confirm,
                timeout_ms,
                max_parallel,
                g_path.map(String::as_str),
                g_appr.map(String::as_str),
                now_ms,
                cwd,
                env,
                offline,
                http_transport,
                tidas_runner,
            )?;
            let fail = matches!(
                report["status"].as_str(),
                Some("completed_with_failures" | "completed_with_unknowns")
            );
            Ok(CliResult {
                exit_code: if fail { 1 } else { 0 },
                stdout: stringify_json(&report, p.flags.contains("json")),
                stderr: String::new(),
            })
        })(),
        "verify" => (|| {
            let p = parse_maint_flags(
                rest,
                &["help", "json"],
                &["plan", "out-dir", "page-size", "timeout-ms"],
                &[],
            )?;
            let page_size = parse_pos_u64_flag(&p.singles, "page-size", false)?.map(|n| n as usize);
            let timeout_ms = parse_pos_u64_flag(&p.singles, "timeout-ms", false)?;
            if p.flags.contains("help") {
                return Ok(CliResult {
                    exit_code: 0,
                    stdout: format!("{}\n", render_maintenance_verify_help()),
                    stderr: String::new(),
                });
            }
            let Some(plan_path) = p.singles.get("plan").filter(|s| !s.is_empty()) else {
                return Err(AppError::cli(
                    "DATASET_MAINTENANCE_PLAN_REQUIRED",
                    "dataset maintenance verify requires --plan.",
                    2,
                ));
            };
            let report = run_maintenance_verify(
                plan_path,
                p.singles.get("out-dir").map(String::as_str),
                page_size,
                timeout_ms,
                now_ms,
                cwd,
                env,
                offline,
                http_transport,
                tidas_runner,
            )?;
            Ok(CliResult {
                exit_code: if report["status"].as_str() == Some("passed") {
                    0
                } else {
                    1
                },
                stdout: stringify_json(&report, p.flags.contains("json")),
                stderr: String::new(),
            })
        })(),
        other => {
            let mut next = suggestion_next_actions(
                other,
                &["plan", "apply", "verify", "clear-account"],
                |c| format!("tiangong-lca dataset maintenance {c} --help"),
            );
            next.push(NextAction {
                description: "Inspect dataset maintenance help.".to_string(),
                command: "tiangong-lca dataset maintenance --help".to_string(),
            });
            let err = AppError::cli_with_details(
                "DATASET_MAINTENANCE_ACTION_INVALID",
                "dataset maintenance action must be 'clear-account', 'plan', 'apply', or 'verify'.",
                2,
                json!({ "nextActions": next }),
            );
            return legacy_error_result(&err, emit_json_stdout, None);
        }
    };

    match res {
        Ok(ok) => ok,
        Err(err) => legacy_error_result(&err, emit_json_stdout, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::RawHttpResponse;
    use crate::tidas_exec::TidasProcessOutput;
    use std::sync::Arc;

    const UID: &str = "11111111-1111-4111-8111-111111111111";
    const FLOW_ID: &str = "22222222-2222-4222-8222-222222222222";
    const PROC_ID: &str = "33333333-3333-4333-8333-333333333333";
    const EMAIL: &str = "owner@example.com";
    const ORIGIN: &str = "https://proj.supabase.co";
    const NOW_MS: i64 = 1_780_000_000_000;

    fn s_args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    fn mk_dir(label: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-maint-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("tidas-stub"), "").unwrap();
        p
    }

    fn base_env(dir: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("TIANGONG_LCA_API_BASE_URL".to_string(), ORIGIN.to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "sb_pub".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok".to_string()),
            (
                "TIANGONG_LCA_AUTH_MODE".to_string(),
                "access-token".to_string(),
            ),
            ("HOME".to_string(), dir.to_string_lossy().into_owned()),
            (
                "TIANGONG_LCA_TIDAS_BIN".to_string(),
                dir.join("tidas-stub").to_string_lossy().into_owned(),
            ),
        ])
    }

    fn json_resp(
        status: u16,
        body: Value,
        range: Option<&str>,
    ) -> Result<RawHttpResponse, AppError> {
        let mut h = BTreeMap::from([("content-type".to_string(), "application/json".to_string())]);
        if let Some(r) = range {
            h.insert("content-range".to_string(), r.to_string());
        }
        Ok(RawHttpResponse {
            status,
            headers: h,
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    type Handler = Box<
        dyn Fn(&str, &str, &[(String, String)], Option<&[u8]>) -> Result<RawHttpResponse, AppError>
            + Send
            + Sync,
    >;
    struct FnHttp(Handler);
    impl HttpTransport for FnHttp {
        fn request_raw(
            &self,
            m: &str,
            u: &str,
            h: &[(String, String)],
            b: Option<&[u8]>,
            _: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            (self.0)(m, u, h, b)
        }
    }

    struct MockTidas(Arc<Mutex<String>>);
    impl TidasRunner for MockTidas {
        fn run(
            &self,
            b: &str,
            a: &[String],
            c: &Path,
            e: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            self.run_with_stdin(b, a, c, e, b"{}")
        }

        fn run_with_stdin(
            &self,
            _: &str,
            _: &[String],
            _: &Path,
            _: &BTreeMap<String, String>,
            stdin: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            let m = self.0.lock().unwrap().clone();
            let req: Value = serde_json::from_slice(stdin).unwrap_or(json!({}));
            let op = req["operation"].as_str().unwrap_or("");
            let res = if op == "process_flow_references" {
                if m == "bad_proc_flow" {
                    return Err(AppError::cli(
                        "PROCESS_FLOW_NAME_MISMATCH",
                        "mock process flow name admission failed",
                        1,
                    ));
                }
                json!({
                    "protocol": "document-analysis.v1",
                    "operation": "process_flow_references",
                    "result": { "complete": true, "coverage": [], "validationIssues": [] }
                })
            } else if m == "dup_lang" {
                json!({
                    "protocol": "document-analysis.v1",
                    "operation": "validate_schema",
                    "results": [{"ok": false, "issues": [{"code": "duplicate_language_entry", "path": ["flowDataSet", 0], "message": "dup"}]}]
                })
            } else {
                json!({
                    "protocol": "document-analysis.v1",
                    "operation": "validate_schema",
                    "results": [{"ok": true, "issues": []}]
                })
            };
            Ok(TidasProcessOutput {
                status: Some(0),
                signal: None,
                stdout: json!({
                    "schema_version": crate::tidas_exec::OPERATION_REPORT_SCHEMA,
                    "command": "validate",
                    "status": "succeeded",
                    "exit_class": "success",
                    "completeness": "complete",
                    "invocation": {
                        "schema_version": crate::tidas_exec::INVOCATION_CONTEXT_SCHEMA,
                        "input_policy": "explicit-path-or-dash",
                        "report_destination": "stdout",
                        "diagnostic_destination": "stderr"
                    },
                    "summary": { "analysis": res },
                    "diagnostics": [],
                    "artifacts": [],
                    "next_actions": []
                })
                .to_string(),
                stderr: String::new(),
            })
        }
    }

    fn flow_doc(id: &str, ver: &str, label: &str) -> Value {
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": { "baseName": { "@xml:lang": "en", "#text": label } }
                    },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "flowProperties": {
                    "flowProperty": {
                        "@dataSetInternalID": "0",
                        "referenceToFlowPropertyDataSet": {
                            "@type": "flow property data set",
                            "@refObjectId": "93a60a56-a3c8-11da-a746-0800200b9a66",
                            "@version": "01.00.000"
                        },
                        "meanValue": "1"
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    fn proc_doc(id: &str, ver: &str, ref_flow: Option<&str>) -> Value {
        let mut ex = json!({});
        if let Some(fid) = ref_flow {
            ex = json!({
                "exchange": [{
                    "referenceToFlowDataSet": {
                        "@type": "flow data set",
                        "@refObjectId": fid,
                        "@version": "01.00.000"
                    }
                }]
            });
        }
        json!({
            "processDataSet": {
                "processInformation": { "dataSetInformation": { "common:UUID": id } },
                "exchanges": ex,
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                }
            }
        })
    }

    #[test]
    fn maintenance_help_cli_flags_helpers_and_pagination_cover_edges() {
        let dir = mk_dir("edges");
        let env = base_env(&dir);
        let tidas = MockTidas(Arc::new(Mutex::new("ok".to_string())));
        let http = FnHttp(Box::new(|_, _, _, _| {
            Err(AppError::cli("UNUSED", "unused", 1))
        }));
        assert!(
            http.request_raw("GET", "http://x", &[], None, HttpRequestOptions::default())
                .is_err()
        );

        // Help & invalid CLI flags
        for a in [
            vec![],
            vec!["--help"],
            vec!["-h"],
            vec!["plan", "--help"],
            vec!["apply", "--help"],
            vec!["verify", "--help"],
            vec!["clear-account", "--help"],
        ] {
            let r = run_dataset_maintenance_command(
                &s_args(&a),
                &dir,
                &env,
                false,
                false,
                &http,
                &tidas,
            );
            assert_eq!(r.exit_code, 0, "a={a:?}");
        }
        for bad in [
            vec!["pln"],
            vec!["plan", "pos"],
            vec!["plan", "--bad"],
            vec!["plan", "--help=1"],
            vec!["plan", "--scope"],
            vec!["plan", "--operation", "bad"],
            vec!["plan", "--page-size", "0"],
            vec!["plan", "--page-size", "abc"],
            vec!["plan"],
            vec!["plan", "--scope", "s.json"],
            vec!["plan", "--scope", "s.json", "--operation", "delete"],
            vec!["apply"],
            vec!["apply", "--plan", "p.json", "--commit", "--dry-run"],
            vec!["apply", "--plan", "p.json", "--dry-run"],
            vec!["apply", "--plan", "p.json"],
            vec!["apply", "--plan", "p.json", "--commit"],
            vec![
                "apply",
                "--plan",
                "p.json",
                "--commit",
                "--approve-plan",
                "abc",
            ],
            vec!["apply", "--max-parallel", "0"],
            vec!["apply", "--max-parallel", "9"],
            vec!["apply", "--max-parallel", "x"],
            vec!["apply", "--global-inbound-proof", "/p"],
            vec![
                "apply",
                "--global-inbound-proof",
                "/p",
                "--approve-global-inbound-proof",
                &"a".repeat(64),
            ],
            vec![
                "apply",
                "--max-parallel",
                "2",
                "--global-inbound-proof",
                "/p",
                "--approve-global-inbound-proof",
                "bad",
            ],
            vec!["verify"],
            vec!["clear-account", "--commit", "--dry-run"],
            vec!["clear-account", "--state-code", "bad"],
            vec!["clear-account", "--page-size", "0"],
            vec!["clear-account", "--timeout-ms", "0"],
        ] {
            let r = run_dataset_maintenance_command(
                &s_args(&bad),
                &dir,
                &env,
                false,
                true,
                &http,
                &tidas,
            );
            assert_eq!(r.exit_code, 2, "bad={bad:?} err={}", r.stderr);
        }

        // Offline fail-closed
        assert_eq!(
            run_dataset_maintenance_command(
                &s_args(&["clear-account", "--json"]),
                &dir,
                &env,
                true,
                true,
                &http,
                &tidas
            )
            .exit_code,
            69
        );

        // Helpers: safe_action_file_name, table_from_type/path, foundry trace, content-range, pagination retries & errors
        assert_eq!(safe_action_file_name("///").len(), 16);
        for t in [
            "contact",
            "flow",
            "flow property",
            "lcia method",
            "life cycle model",
            "process",
            "source",
            "unit group",
            "other",
        ] {
            let _ = table_from_type(Some(t));
        }
        for p in [
            "/a/referenceToFlowDataSet",
            "/a/referenceToProcess",
            "/a/referenceToFlowPropertyDataSet",
            "/a/referenceToReferenceUnitGroup",
            "/a/referenceToLCIAMethodDataSet",
            "/a/referenceToDataSource",
            "/a/referenceToContact",
            "/a/other",
        ] {
            let _ = table_from_path(p);
        }
        assert!(is_foundry_trace_path(
            "/common:other/tiangongfoundry:traceInfo/x"
        ));
        assert_eq!(maintenance_payload_identity(&json!({})), (None, None));
        let _ = normalize_state_code_val(Some(&json!("-1")));
        let _ = normalize_state_code_val(Some(&json!("bad")));
        let _ = normalize_page_size(Some(5001), false);
        let _ = normalize_timeout_ms(Some(0), false);
        let _ = normalize_lexical(Path::new("/a/./b/../c"));
        assert!(resolve_plan_artifact_path(&dir, "/abs", "x").is_err());
        assert!(resolve_plan_artifact_path(&dir, "../escape", "x").is_err());

        // Immutable write & JSONL errors
        let imm = dir.join("imm.txt");
        write_immutable_text(&imm, "a").unwrap();
        write_immutable_text(&imm, "a").unwrap();
        assert!(write_immutable_text(&imm, "b").is_err());
        let bad_jsonl = dir.join("bad.jsonl");
        fs::write(&bad_jsonl, "{bad\n").unwrap();
        assert!(read_json_lines_if_present(&bad_jsonl).is_err());
        assert!(read_json_file(&dir, Path::new("missing.json"), "x").is_err());
        assert!(read_json_file(&dir, &bad_jsonl, "x").is_err());

        // Pagination edge cases: adaptive retry + all incomplete reasons
        assert!(parse_exact_content_range(None, "t", 0, "u").is_err());
        assert!(parse_exact_content_range(Some("0-0/x"), "t", 0, "u").is_err());
        assert!(parse_exact_content_range(Some("bad/1"), "t", 0, "u").is_err());
        assert!(parse_exact_content_range(Some("a-b/1"), "t", 0, "u").is_err());
        assert!(parse_exact_content_range(Some("2-1/5"), "t", 0, "u").is_err());
        assert!(parse_exact_content_range(Some("items */0"), "t", 0, "u").is_ok());
        assert!(is_transient_pagination_error(&AppError::cli_with_details(
            "E",
            "m",
            1,
            json!({"status": 521})
        )));
        assert!(!is_transient_pagination_error(&incomplete_err(json!({}))));
        let mk_r = |id: &str| RemoteRow {
            table: "flows".to_string(),
            id: id.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: None,
            json_ordered: None,
            model_id: None,
            rule_verification: None,
        };
        let id_str = |r: &RemoteRow| Some(r.id.clone());
        let mut attempts = 0usize;
        let (rows, _, _) = fetch_complete_postgrest_pages(
            "flows",
            200,
            Some(50),
            &mut |off, ps| {
                attempts += 1;
                if attempts == 1 {
                    return Err(AppError::cli_with_details(
                        "E",
                        "503",
                        1,
                        json!({"status": 503}),
                    ));
                }
                assert_eq!(ps, 100);
                Ok(PageFetchResult {
                    rows: vec![mk_r(&format!("r{off}"))],
                    source_url: "u".to_string(),
                    content_range: Some("0-0/1".to_string()),
                })
            },
            &id_str,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        // Incomplete scenarios: total changed, empty before total, range mismatch, missing id, dup id, out-of-order, exceed total
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                1,
                None,
                &mut |off, _| Ok(PageFetchResult {
                    rows: vec![mk_r(&format!("r{off}"))],
                    source_url: "u".to_string(),
                    content_range: Some(if off == 0 { "0-0/2" } else { "1-1/3" }.to_string())
                }),
                &id_str
            )
            .is_err()
        );
        let _ = tidas.run("tidas", &[], &dir, &env);
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                1,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![],
                    source_url: "u".to_string(),
                    content_range: Some("*/1".to_string())
                }),
                &id_str
            )
            .is_err()
        );
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                1,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![mk_r("a"), mk_r("b")],
                    source_url: "u".to_string(),
                    content_range: Some("0-1/2".to_string())
                }),
                &id_str
            )
            .is_err()
        );
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                2,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![mk_r("a")],
                    source_url: "u".to_string(),
                    content_range: Some("0-0/1".to_string())
                }),
                &|_| None
            )
            .is_err()
        );
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                2,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![mk_r("a"), mk_r("a")],
                    source_url: "u".to_string(),
                    content_range: Some("0-1/2".to_string())
                }),
                &id_str
            )
            .is_err()
        );
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                2,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![mk_r("b"), mk_r("a")],
                    source_url: "u".to_string(),
                    content_range: Some("0-1/2".to_string())
                }),
                &id_str
            )
            .is_err()
        );
        assert!(
            fetch_complete_postgrest_pages(
                "t",
                2,
                None,
                &mut |_, _| Ok(PageFetchResult {
                    rows: vec![mk_r("a"), mk_r("b")],
                    source_url: "u".to_string(),
                    content_range: Some("0-1/1".to_string())
                }),
                &id_str
            )
            .is_err()
        );

        // Completeness validator negative cases
        assert!(!is_valid_snapshot_completeness(&json!(1), &["flows"]));
        assert!(!is_valid_snapshot_completeness(
            &json!({"status": "bad"}),
            &["flows"]
        ));
        assert!(is_snapshot_completeness_compatible(None, None, &["flows"]));
        assert!(!is_snapshot_completeness_compatible(
            Some(&json!({})),
            None,
            &["flows"]
        ));

        // Scope validation errors
        for bad_scope in [
            json!(1),
            json!({"schema_version": 2, "account": {"user_id": UID}}),
            json!({"schema_version": 1, "operation": "bad", "account": {"user_id": UID}, "actions": []}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": []}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [1]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "bad", "table": "flows"}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "unitgroups"}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "rebuild_derivatives", "table": "processes"}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 100}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": "other"}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": 1}]}),
            json!({"schema_version": 1, "operation": "repair-references", "account": {"user_id": UID}, "actions": [{"action": "save_draft", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": []}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "desired_payload_path": "x.json"}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "batch_id": "1"}]}),
            json!({"schema_version": 1, "operation": "rebuild-derivatives", "account": {"user_id": UID}, "actions": [{"action": "rebuild_derivatives", "table": "processes", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "components": ["extracted_md"]}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "components": []}]}),
            json!({"schema_version": 1, "operation": "delete", "account": {"user_id": UID}, "actions": [{"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "expected_before_sha256": "bad"}]}),
            json!({"schema_version": 1, "task_id": "t", "operation": "delete", "target_mode": "owner_draft", "account": {"user_id": UID}, "actions": [{"action_id": "a1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]}),
            json!({"schema_version": 1, "task_id": "t", "operation": "delete", "alias_batches": [], "account": {"user_id": UID}, "actions": [{"action_id": "a1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]}),
            json!({"schema_version": 1, "task_id": "t", "operation": "delete", "account": {"user_id": UID}, "actions": [
                {"action_id": "a1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []},
                {"action_id": "a1", "action": "delete", "table": "flows", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}
            ]}),
            json!({"schema_version": 1, "task_id": "t", "operation": "delete", "account": {"user_id": UID}, "actions": [
                {"action_id": "a1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []},
                {"action_id": "a2", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}
            ]}),
            json!({"schema_version": 1, "task_id": "t", "operation": "delete", "account": {"user_id": UID}, "actions": [
                {"action_id": "a/b", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []},
                {"action_id": "a:b", "action": "delete", "table": "flows", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}
            ]}),
        ] {
            assert!(parse_maintenance_scope(&bad_scope, None).is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_full_lifecycle_plan_apply_verify_parallel_derivatives_and_clear_account() {
        let dir = mk_dir("lifecycle");
        let env = base_env(&dir);
        let tidas_mode = Arc::new(Mutex::new("ok".to_string()));
        let tidas = MockTidas(tidas_mode.clone());

        // Stateful mock DB
        let db: Arc<Mutex<BTreeMap<String, Value>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let rpc_mode = Arc::new(Mutex::new("ok".to_string()));
        let deriv_status = Arc::new(Mutex::new("queued".to_string()));
        let deriv_emb_at = Arc::new(Mutex::new(json!("2026-01-01T00:00:00.000Z")));
        let deriv_snap_sha = Arc::new(Mutex::new("a".repeat(64)));

        let seed_db = |db: &Arc<Mutex<BTreeMap<String, Value>>>| {
            let mut g = db.lock().unwrap();
            g.clear();
            let f_before = flow_doc(FLOW_ID, "01.00.000", "old");
            let p_before = proc_doc(PROC_ID, "01.00.000", Some(FLOW_ID));
            g.insert(
                maintenance_row_key("flows", FLOW_ID, "01.00.000"),
                json!({
                    "table": "flows", "id": FLOW_ID, "version": "01.00.000", "user_id": UID,
                    "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z",
                    "json_ordered": f_before, "model_id": null, "rule_verification": true
                }),
            );
            g.insert(
                maintenance_row_key("processes", PROC_ID, "01.00.000"),
                json!({
                    "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID,
                    "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z",
                    "json_ordered": p_before, "model_id": null, "rule_verification": true
                }),
            );
        };
        seed_db(&db);

        let db_c = db.clone();
        let rm_c = rpc_mode.clone();
        let ds_c = deriv_status.clone();
        let dea_c = deriv_emb_at.clone();
        let dss_c = deriv_snap_sha.clone();
        let dir_c = dir.clone();
        let http = FnHttp(Box::new(move |_method, url, _headers, body| {
            let rm = rm_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "email": EMAIL, "role": "authenticated"}),
                    None,
                );
            }
            if url.contains("/functions/v1/app_dataset_delete") {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                if rm == "clear_fail" {
                    return json_resp(500, json!({"ok": false}), None);
                }
                let k = maintenance_row_key(
                    b["table"].as_str().unwrap(),
                    b["id"].as_str().unwrap(),
                    b["version"].as_str().unwrap(),
                );
                db_c.lock().unwrap().remove(&k);
                return json_resp(200, json!({"ok": true}), None);
            }
            if url.contains("/rest/v1/rpc/cmd_dataset_save_draft") {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                let k = maintenance_row_key(
                    b["p_table"].as_str().unwrap(),
                    b["p_id"].as_str().unwrap(),
                    b["p_version"].as_str().unwrap(),
                );
                db_c.lock().unwrap().get_mut(&k).unwrap()["json_ordered"] =
                    b["p_json_ordered"].clone();
                return json_resp(200, json!({"ok": true}), None);
            }
            if url.contains("/rest/v1/rpc/cmd_dataset_delete") {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                let k = maintenance_row_key(
                    b["p_table"].as_str().unwrap(),
                    b["p_id"].as_str().unwrap(),
                    b["p_version"].as_str().unwrap(),
                );
                db_c.lock().unwrap().remove(&k);
                return json_resp(200, json!({"ok": true, "audit_id": "42"}), None);
            }
            if url.contains("/rest/v1/rpc/cmd_dataset_derivative_rebuild_snapshot") {
                let p_sha = "c".repeat(64);
                let s_sha = dss_c.lock().unwrap().clone();
                let emb_at = dea_c.lock().unwrap().clone();
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "command": "cmd_dataset_derivative_rebuild_snapshot",
                        "schema_version": "dataset-derivative-snapshot.v1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000",
                        "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z",
                        "json_sha256": p_sha, "json_ordered_sha256": p_sha,
                        "extracted_md_sha256": "d".repeat(64),
                        "embedding_ft_sha256": "e".repeat(64),
                        "embedding_ft_at": emb_at,
                        "snapshot_sha256": s_sha,
                    }),
                    None,
                );
            }
            if url.contains("/rest/v1/rpc/cmd_dataset_derivative_rebuild_plan_guarded") {
                let b: Value = serde_json::from_slice(body.unwrap()).unwrap();
                let pl = &b["p_plan"];
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "command": "cmd_dataset_derivative_rebuild_plan_guarded",
                        "schema_version": "dataset-derivative-rebuild-plan.v1",
                        "plan_sha256": pl["plan_sha256"],
                        "operation_id": pl["operation_id"],
                        "target_visibility": "owner_draft",
                        "plan_request_sha256": "1".repeat(64),
                        "idempotent_replay": false,
                        "action_count": 1, "accepted_count": 1,
                        "summary_audit_id": "10", "request_id": "req-deriv-1",
                        "status": "queued",
                        "action_request_sha256": "2".repeat(64),
                        "database_audit_id": "11",
                    }),
                    None,
                );
            }
            if url.contains("/rest/v1/rpc/cmd_dataset_derivative_rebuild_read") {
                let st = ds_c.lock().unwrap().clone();
                let completed = st == "completed";
                let snap = dss_c.lock().unwrap().clone();
                let plan_path_file = dir_c.join("deriv-out/maintenance-plan.json");
                let pv: Value =
                    serde_json::from_str(&fs::read_to_string(plan_path_file).unwrap()).unwrap();
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "command": "cmd_dataset_derivative_rebuild_read",
                        "schema_version": "dataset-derivative-rebuild-status.v1",
                        "request_id": "req-deriv-1",
                        "plan_sha256": pv["plan_sha256"],
                        "operation_id": pv["operation_id"],
                        "action_id": "rebuild-p1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000",
                        "status": st, "phase": if completed { "done" } else { "queued" },
                        "fence_active": !completed,
                        "plan_request_sha256": "1".repeat(64),
                        "action_request_sha256": "2".repeat(64),
                        "database_audit_id": "11", "summary_audit_id": "10",
                        "completed_snapshot_sha256": if completed { json!(snap) } else { Value::Null },
                        "completed_at": if completed { json!("2026-01-02T00:00:00.000Z") } else { Value::Null },
                        "error": if st == "failed" { json!({"code": "E"}) } else { Value::Null },
                    }),
                    None,
                );
            }
            let parsed = Url::parse(url).unwrap();
            let tbl = parsed.path().rsplit('/').next().unwrap().to_string();
            let id_eq = parsed
                .query_pairs()
                .find(|(k, _)| k == "id")
                .map(|(_, v)| v.trim_start_matches("eq.").to_string());
            let ver_eq = parsed
                .query_pairs()
                .find(|(k, _)| k == "version")
                .map(|(_, v)| v.trim_start_matches("eq.").to_string());
            let g = db_c.lock().unwrap();
            let matched: Vec<Value> = g
                .values()
                .filter(|r| r["table"].as_str() == Some(tbl.as_str()))
                .filter(|r| id_eq.as_deref().is_none_or(|x| r["id"].as_str() == Some(x)))
                .filter(|r| {
                    ver_eq
                        .as_deref()
                        .is_none_or(|x| r["version"].as_str() == Some(x))
                })
                .cloned()
                .collect();
            let total = matched.len();
            let range = if total == 0 {
                "*/0".to_string()
            } else {
                format!("0-{}/{total}", total - 1)
            };
            json_resp(200, Value::Array(matched), Some(&range))
        }));

        // 1. Plan + Apply + Verify: save_draft process (removes ref to flow) + delete flow!
        let desired_proc = dir.join("desired-proc.json");
        fs::write(
            &desired_proc,
            serde_json::to_string(&proc_doc(PROC_ID, "01.00.000", None)).unwrap(),
        )
        .unwrap();
        let scope_file = dir.join("scope.json");
        fs::write(
            &scope_file,
            serde_json::to_string(&json!({
                "schema_version": 1,
                "task_id": "task-1",
                "operation": "repair-references",
                "account": { "user_id": UID, "email": EMAIL },
                "actions": [
                    {
                        "action_id": "save-p1", "action": "save_draft", "table": "processes",
                        "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID,
                        "expected_state_code": 0, "reason_code": "FIX_REF", "reason": "unlink",
                        "evidence": [], "desired_payload_path": "desired-proc.json"
                    },
                    {
                        "action_id": "del-f1", "action": "delete", "table": "flows",
                        "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID,
                        "expected_state_code": 0, "reason_code": "DEL_FLOW", "reason": "remove",
                        "evidence": []
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let out_plan = dir.join("plan-out");
        let rp = run_dataset_maintenance_command_at(
            &s_args(&[
                "plan",
                "--scope",
                scope_file.to_str().unwrap(),
                "--operation",
                "repair-references",
                "--out-dir",
                out_plan.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rp.exit_code, 0, "out={} err={}", rp.stdout, rp.stderr);
        let plan_json: Value = serde_json::from_str(&rp.stdout).unwrap();
        let plan_sha = plan_json["plan_sha256"].as_str().unwrap();
        let plan_file = out_plan.join("maintenance-plan.json");

        // Wrong approval / wrong confirm rejected
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&[
                    "apply",
                    "--plan",
                    plan_file.to_str().unwrap(),
                    "--commit",
                    "--approve-plan",
                    "bad",
                    "--confirm",
                    EMAIL,
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&[
                    "apply",
                    "--plan",
                    plan_file.to_str().unwrap(),
                    "--commit",
                    "--approve-plan",
                    plan_sha,
                    "--confirm",
                    "wrong@x.co",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            2
        );

        // Apply + idempotent re-apply + verify
        let ra = run_dataset_maintenance_command_at(
            &s_args(&[
                "apply",
                "--plan",
                plan_file.to_str().unwrap(),
                "--commit",
                "--approve-plan",
                plan_sha,
                "--confirm",
                EMAIL,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(ra.exit_code, 0, "out={} err={}", ra.stdout, ra.stderr);
        let ra2 = run_dataset_maintenance_command_at(
            &s_args(&[
                "apply",
                "--plan",
                plan_file.to_str().unwrap(),
                "--commit",
                "--approve-plan",
                plan_sha,
                "--confirm",
                EMAIL,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(ra2.exit_code, 0, "out={} err={}", ra2.stdout, ra2.stderr);
        let rv = run_dataset_maintenance_command_at(
            &s_args(&["verify", "--plan", plan_file.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rv.exit_code, 0, "out={} err={}", rv.stdout, rv.stderr);

        // 2. Parallel flow delete (--max-parallel 2) + global inbound proof
        seed_db(&db);
        // Remove reference from process so flow delete plan is ready with zero inbound refs
        db.lock()
            .unwrap()
            .get_mut(&maintenance_row_key("processes", PROC_ID, "01.00.000"))
            .unwrap()["json_ordered"] = proc_doc(PROC_ID, "01.00.000", None);
        let del_scope = dir.join("del-scope.json");
        fs::write(
            &del_scope,
            serde_json::to_string(&json!({
                "schema_version": 1, "task_id": "t-par", "operation": "delete",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{
                    "action_id": "del-f1", "action": "delete", "table": "flows",
                    "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID,
                    "expected_state_code": 0, "reason_code": "DEL", "reason": "r", "evidence": []
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let par_out = dir.join("par-out");
        let rpp = run_dataset_maintenance_command_at(
            &s_args(&[
                "plan",
                "--scope",
                del_scope.to_str().unwrap(),
                "--operation",
                "delete",
                "--out-dir",
                par_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rpp.exit_code, 0);
        let par_plan: Value = serde_json::from_str(&rpp.stdout).unwrap();
        let par_sha = par_plan["plan_sha256"].as_str().unwrap();
        let par_file = par_out.join("maintenance-plan.json");
        let proof_file = dir.join("global-proof.json");
        let proof_text = serde_json::to_string(&json!({
            "schema_version": "dataset-maintenance-global-inbound-proof.v1",
            "status": "PASS_GLOBAL_ALL_PROCESS_INBOUND_ZERO",
            "statement_kind": "SELECT",
            "source": "supabase_select_only_raw_sql",
            "process_scope": "all_process_rows_without_rls_restriction",
            "captured_at_utc": format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(NOW_MS as u64)),
            "project_ref": "proj",
            "actor_user_id": UID,
            "plan_sha256": par_sha,
            "operation": "delete",
            "target_table": "flows",
            "target_count": 1,
            "target_binding_sha256": parallel_delete_target_binding_sha256(&par_plan),
            "global_process_rows": 1,
            "global_exchange_rows": 1,
            "inbound_exchanges": 0,
            "old_flow_identities_with_inbound": 0,
            "process_identities_with_inbound": 0,
            "p0": 0, "p1": 0,
            "chunks": [{
                "index": 0, "start": 0, "end_exclusive": 1, "target_count": 1,
                "captured_at_utc": format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(NOW_MS as u64)),
                "inbound_exchanges": 0, "old_flow_identities_with_inbound": 0,
                "process_identities_with_inbound": 0, "owner_draft_inbound": 0,
                "public_inbound": 0, "foreign_private_inbound": 0, "other_state_inbound": 0,
                "sql_sha256": "a".repeat(64)
            }]
        })).unwrap();
        fs::write(&proof_file, &proof_text).unwrap();
        let proof_sha = sha256_hex(proof_text.as_bytes());
        let rap = run_dataset_maintenance_command_at(
            &s_args(&[
                "apply",
                "--plan",
                par_file.to_str().unwrap(),
                "--commit",
                "--approve-plan",
                par_sha,
                "--confirm",
                EMAIL,
                "--max-parallel",
                "2",
                "--global-inbound-proof",
                proof_file.to_str().unwrap(),
                "--approve-global-inbound-proof",
                &proof_sha,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rap.exit_code, 0, "out={} err={}", rap.stdout, rap.stderr);
        // Re-apply parallel (resumed success + without global proof -> uses visible process scan!)
        let rap2 = run_dataset_maintenance_command_at(
            &s_args(&[
                "apply",
                "--plan",
                par_file.to_str().unwrap(),
                "--commit",
                "--approve-plan",
                par_sha,
                "--confirm",
                EMAIL,
                "--max-parallel",
                "2",
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rap2.exit_code, 0, "out={} err={}", rap2.stdout, rap2.stderr);

        // 3. rebuild-derivatives plan -> apply -> verify (pending -> failed -> passed)
        seed_db(&db);
        let d_scope = dir.join("deriv-scope.json");
        fs::write(&d_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-deriv", "operation": "rebuild-derivatives",
            "target_mode": "owner_draft",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "rebuild-p1", "action": "rebuild_derivatives", "table": "processes",
                "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID,
                "expected_state_code": 0, "reason_code": "REB", "reason": "r",
                "evidence": [], "components": ["extracted_md", "embedding_ft"]
            }]
        })).unwrap()).unwrap();
        let d_out = dir.join("deriv-out");
        let rdp = run_dataset_maintenance_command_at(
            &s_args(&[
                "plan",
                "--scope",
                d_scope.to_str().unwrap(),
                "--operation",
                "rebuild-derivatives",
                "--out-dir",
                d_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rdp.exit_code, 0, "out={} err={}", rdp.stdout, rdp.stderr);
        let d_sha = serde_json::from_str::<Value>(&rdp.stdout).unwrap()["plan_sha256"]
            .as_str()
            .unwrap()
            .to_string();
        let d_file = d_out.join("maintenance-plan.json");
        let rda = run_dataset_maintenance_command_at(
            &s_args(&[
                "apply",
                "--plan",
                d_file.to_str().unwrap(),
                "--commit",
                "--approve-plan",
                &d_sha,
                "--confirm",
                EMAIL,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rda.exit_code, 0, "out={} err={}", rda.stdout, rda.stderr);
        // Verify pending (exit 1)
        let rdv_pend = run_dataset_maintenance_command_at(
            &s_args(&["verify", "--plan", d_file.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rdv_pend.exit_code, 1);
        assert!(rdv_pend.stdout.contains("\"status\":\"pending\""));
        // Verify failed (exit 1)
        *deriv_status.lock().unwrap() = "failed".to_string();
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&["verify", "--plan", d_file.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            1
        );
        // Verify passed (exit 0)
        *deriv_status.lock().unwrap() = "completed".to_string();
        *deriv_emb_at.lock().unwrap() = json!("2026-01-02T00:00:00.000Z");
        *deriv_snap_sha.lock().unwrap() = "f".repeat(64);
        let rdv_ok = run_dataset_maintenance_command_at(
            &s_args(&["verify", "--plan", d_file.to_str().unwrap(), "--json"]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(
            rdv_ok.exit_code, 0,
            "out={} err={}",
            rdv_ok.stdout, rdv_ok.stderr
        );

        // 4. clear-account dry-run + commit + failure
        seed_db(&db);
        let ca_out = dir.join("clear-out");
        let rca_dry = run_dataset_maintenance_command_at(
            &s_args(&[
                "clear-account",
                "--state-code",
                "0",
                "--out-dir",
                ca_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rca_dry.exit_code, 0);
        let rca_com = run_dataset_maintenance_command_at(
            &s_args(&[
                "clear-account",
                "--state-code",
                "0",
                "--out-dir",
                ca_out.to_str().unwrap(),
                "--commit",
                "--confirm",
                EMAIL,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(
            rca_com.exit_code, 0,
            "out={} err={}",
            rca_com.stdout, rca_com.stderr
        );
        assert!(rca_com.stdout.contains("\"status\":\"cleared_account\""));

        // clear-account failure path
        seed_db(&db);
        *rpc_mode.lock().unwrap() = "clear_fail".to_string();
        let rca_fail = run_dataset_maintenance_command_at(
            &s_args(&[
                "clear-account",
                "--out-dir",
                dir.join("clear-fail").to_str().unwrap(),
                "--commit",
                "--confirm",
                EMAIL,
                "--json",
            ]),
            &dir,
            &env,
            false,
            true,
            NOW_MS,
            &http,
            &tidas,
        );
        assert_eq!(rca_fail.exit_code, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_pass1_parsers_io_oauth_and_plan_validation() {
        let dir = mk_dir("pass1");
        let env = base_env(&dir);
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let other_uid = "99999999-9999-4999-8999-999999999999";

        // 1. Token / state / lexical / table / IO helpers
        assert!(require_scope_token(None, "x").is_err());
        assert_eq!(normalize_state_code_val(Some(&json!(true))), None);
        assert_eq!(normalize_lexical(Path::new("./a/b")), PathBuf::from("a/b"));
        assert_eq!(table_from_type(None), None);
        assert!(ensure_parent_dir(Path::new("/")).is_ok());
        #[cfg(unix)]
        {
            let broken = dir.join("broken-link.txt");
            let _ = std::os::unix::fs::symlink(dir.join("no-such-target"), &broken);
            assert!(write_immutable_text(&broken, "hi").is_err());
        }
        let blocker_file = dir.join("file-as-dir");
        fs::write(&blocker_file, "x").unwrap();
        assert!(write_immutable_text(&blocker_file.join("child.txt"), "hi").is_err());
        let existing_dir = dir.join("existing-dir");
        fs::create_dir_all(&existing_dir).unwrap();
        assert!(write_immutable_text(&existing_dir, "hi").is_err());
        assert!(append_stable_json_line(&blocker_file.join("log.jsonl"), &json!({})).is_err());
        assert!(append_private_fsync_json_line(&existing_dir, &json!({})).is_err());
        assert!(read_json_lines_if_present(&existing_dir).is_err());

        // 2. collect_remote_references (@flowUUID, common:other/foundryTrace skip, non-object payload)
        let ref_doc = json!({
            "processDataSet": {
                "common:other": { "tiangongfoundry:trace": { "@refObjectId": FLOW_ID } },
                "exchanges": {
                    "exchange": [
                        {"@flowUUID": FLOW_ID, "@version": "01.00.000"},
                        {"referenceToFlowDataSet": {"@refObjectId": FLOW_ID, "@version": "01.00.000"}},
                        {"other": 123}
                    ]
                }
            }
        });
        let non_obj_doc = json!(1);
        let refs = collect_remote_references(&[&ref_doc, &non_obj_doc]);
        assert!(
            refs.iter()
                .any(|r| r.path.contains("@flowUUID") && r.table == Some("flows"))
        );
        assert!(
            refs.iter()
                .any(|r| r.table == Some("flows") && r.role == "reference")
        );
        let mk_r1 = |id: &str| RemoteRow {
            table: "flows".to_string(),
            id: id.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: None,
            json_ordered: None,
            model_id: None,
            rule_verification: None,
        };
        let id_fn = |r: &RemoteRow| Some(r.id.clone());
        // 2-page fetch (covers expected_total Some(exp) == total)
        let (two_pg, _, _) = fetch_complete_postgrest_pages(
            "flows",
            1,
            None,
            &mut |off, _| {
                Ok(PageFetchResult {
                    rows: vec![mk_r1(&format!("r{off}"))],
                    content_range: Some(format!("{off}-{off}/2")),
                    source_url: format!("u{off}"),
                })
            },
            &id_fn,
        )
        .unwrap();
        assert_eq!(two_pg.len(), 2);

        // 3. parse_exact_content_range + is_transient_pagination_error + fetch_complete_postgrest_pages error edges
        assert!(
            parse_exact_content_range(
                Some("0-0/99999999999999999999999999999999"),
                "flows",
                0,
                "u"
            )
            .is_err()
        );
        assert!(
            parse_exact_content_range(
                Some("99999999999999999999999999999999-0/2"),
                "flows",
                5,
                "u"
            )
            .is_err()
        );
        assert!(is_transient_pagination_error(&AppError::cli(
            "REMOTE_REQUEST_FAILED",
            "net",
            1
        )));
        assert!(!is_transient_pagination_error(&AppError::cli(
            "OTHER", "x", 1
        )));
        let fatal_err = fetch_complete_postgrest_pages(
            "flows",
            10,
            None,
            &mut |_, _| Err(AppError::cli("FATAL", "fatal", 1)),
            &id_fn,
        );
        assert!(fatal_err.is_err());
        let bad_cr_err = fetch_complete_postgrest_pages(
            "flows",
            10,
            None,
            &mut |_, _| {
                Ok(PageFetchResult {
                    rows: vec![mk_r1("x")],
                    content_range: Some("0-0/bad".to_string()),
                    source_url: "u".to_string(),
                })
            },
            &id_fn,
        );
        assert!(bad_cr_err.is_err());

        // 4. is_valid_snapshot_completeness & compatible edge branches
        let mk_valid_sc = || {
            let mut ec = Map::new();
            let mut tables = Vec::new();
            for t in MAINTENANCE_SCAN_TABLES {
                ec.insert((*t).to_string(), json!(0));
                tables.push(json!({
                    "table": t, "status": "complete", "complete": true,
                    "strategy": "postgrest_exact_count", "requested_page_size": 100,
                    "effective_page_size": 0, "pages_fetched": 1, "rows_fetched": 0, "exact_total": 0,
                    "termination_reason": "content_range_total_reached",
                    "content_range_verified": true, "ordering_verified": true, "duplicate_count": 0
                }));
            }
            json!({
                "status": "complete",
                "complete": true,
                "strategy": "postgrest_exact_count_multi_request",
                "requested_page_size": 100,
                "page_count": MAINTENANCE_SCAN_TABLES.len(),
                "row_count": 0,
                "entity_counts": ec,
                "tables": tables,
            })
        };
        let valid_sc = mk_valid_sc();
        assert!(is_valid_snapshot_completeness(
            &valid_sc,
            MAINTENANCE_SCAN_TABLES
        ));
        assert!(is_snapshot_completeness_compatible(
            Some(&valid_sc),
            None,
            MAINTENANCE_SCAN_TABLES
        ));
        assert!(is_snapshot_completeness_compatible(
            None,
            None,
            MAINTENANCE_SCAN_TABLES
        ));
        for mut_fn in [
            (|v: &mut Value| {
                *v = json!(1);
            }) as fn(&mut Value),
            |v| {
                v["requested_page_size"] = json!(0);
            },
            |v| {
                v["entity_counts"] = json!(1);
            },
            |v| {
                v["entity_counts"].as_object_mut().unwrap().remove("flows");
            },
            |v| {
                v["tables"] = json!(1);
            },
            |v| {
                v["tables"].as_array_mut().unwrap().pop();
            },
            |v| {
                v["tables"][0] = json!(1);
            },
            |v| {
                v["tables"][0]["table"] = json!(1);
            },
            |v| {
                v["tables"][0]["table"] = json!("unknown");
            },
            |v| {
                v["tables"][0]["exact_total"] = json!("bad");
            },
            |v| {
                v["tables"][0]["complete"] = json!(false);
            },
        ] {
            let mut c = valid_sc.clone();
            mut_fn(&mut c);
            assert!(!is_valid_snapshot_completeness(&c, MAINTENANCE_SCAN_TABLES));
        }

        // 5. RemoteContext OAuth proactive refresh + reactive 401 refresh + invalid JSON + empty body + RPC unexpected + resolve errors + normalize_remote_rows + foreign account row
        let mut oauth_env = env.clone();
        oauth_env.insert("TIANGONG_LCA_AUTH_MODE".to_string(), "oauth".to_string());
        oauth_env.insert("TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(), UID.to_string());
        let sess_file = dir.join("oauth-sess.json");
        oauth_env.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            sess_file.to_string_lossy().into_owned(),
        );
        let rt_oauth = require_supabase_rest_runtime(&oauth_env, &dir).unwrap();
        let (o_fp, c_fp) = crate::supabase_http::runtime_fingerprints(&rt_oauth);
        crate::supabase_http::write_cached_session(
            &sess_file,
            &crate::supabase_http::CachedSession {
                supabase_url: ORIGIN.to_string(),
                publishable_key_fingerprint: o_fp.clone(),
                auth_binding_fingerprint: c_fp.clone(),
                user_email: EMAIL.to_string(),
                access_token: "tok-expiring".to_string(),
                refresh_token: "rt-1".to_string(),
                expires_at: Some((NOW_MS / 1000) + 10),
                granted_scopes: vec!["openid".to_string()],
                updated_at_utc: "2026-01-01T00:00:00.000Z".to_string(),
            },
        )
        .unwrap();
        let rmode = Arc::new(Mutex::new("proactive".to_string()));
        let rm_c = rmode.clone();
        let oauth_http = FnHttp(Box::new(move |_, url, headers, _| {
            let m = rm_c.lock().unwrap().clone();
            if url.contains("/oauth/token") {
                if m == "refresh_err" {
                    return Err(AppError::cli("NET", "net", 1));
                }
                return json_resp(
                    200,
                    json!({"access_token": "tok-fresh", "refresh_token": "rt-2", "expires_in": 3600, "token_type": "bearer"}),
                    None,
                );
            }
            if url.contains("/oauth/userinfo") {
                return json_resp(200, json!({"sub": UID, "email": EMAIL}), None);
            }
            if url.contains("/auth/v1/user") {
                if m == "bad_user_id" {
                    return json_resp(
                        200,
                        json!({"id": "", "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                if m == "user_err" {
                    return json_resp(500, json!({"message": "err"}), None);
                }
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                    None,
                );
            }
            let auth = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            if m == "reactive_401" && auth == "Bearer tok-fresh" {
                return json_resp(401, json!({"message": "jwt expired"}), None);
            }
            if m == "reactive_401_net" {
                if auth == "Bearer tok-expiring" {
                    return json_resp(401, json!({"message": "jwt expired"}), None);
                }
                return Err(AppError::cli("REMOTE_REQUEST_FAILED", "retry net", 1));
            }
            if m == "empty_body" {
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                });
            }
            if m == "bad_json" {
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: b"not-json".to_vec(),
                });
            }
            if m == "rpc_arr" {
                return json_resp(200, json!([1, 2]), None);
            }
            if m == "foreign_row" {
                return json_resp(
                    200,
                    json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": other_uid, "state_code": 0}]),
                    Some("0-0/1"),
                );
            }
            if m == "bad_row_arr" {
                return json_resp(200, json!({"not": "arr"}), Some("0-0/1"));
            }
            if m == "net_fail" {
                return Err(AppError::cli("REMOTE_REQUEST_FAILED", "net", 1));
            }
            json_resp(200, json!([]), Some("*/0"))
        }));
        let tidas_mode = Arc::new(Mutex::new("ok".to_string()));
        let tidas = MockTidas(tidas_mode.clone());
        let ctx_oauth =
            resolve_remote_context(&dir, &oauth_env, false, 10_000, NOW_MS, &oauth_http, &tidas)
                .unwrap();
        // Proactive refresh (force expires_at <= now + 60 after init): success + failure
        *ctx_oauth.token_expires_at.lock().unwrap() = Some((NOW_MS / 1000) + 10);
        *rmode.lock().unwrap() = "refresh_err".to_string();
        assert!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_err()
        );
        *rmode.lock().unwrap() = "proactive".to_string();
        assert!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_ok()
        );
        // Reactive 401 refresh: retry returns 401, then retry returns network Err
        *ctx_oauth.token_expires_at.lock().unwrap() = Some((NOW_MS / 1000) + 3600);
        *rmode.lock().unwrap() = "reactive_401".to_string();
        assert!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_err()
        );
        *ctx_oauth.access_token.lock().unwrap() = "tok-expiring".to_string();
        *rmode.lock().unwrap() = "reactive_401_net".to_string();
        assert!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_err()
        );
        // Reactive 401 refresh error
        let reactive_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/oauth/token") {
                return Err(AppError::cli("NET", "net", 1));
            }
            json_resp(401, json!({"message": "expired"}), None)
        }));
        let ctx_r_err = RemoteContext {
            transport: &reactive_http,
            ..ctx_oauth
        };
        let ctx_oauth =
            resolve_remote_context(&dir, &oauth_env, false, 10_000, NOW_MS, &oauth_http, &tidas)
                .unwrap();
        assert!(
            ctx_r_err
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_err()
        );
        // Resolve remote context user_err & bad_user_id with valid session (before corrupting sess_file!)
        *rmode.lock().unwrap() = "user_err".to_string();
        assert!(
            resolve_remote_context(&dir, &oauth_env, false, 10_000, NOW_MS, &oauth_http, &tidas)
                .is_err()
        );
        *rmode.lock().unwrap() = "bad_user_id".to_string();
        assert!(
            resolve_remote_context(&dir, &oauth_env, false, 10_000, NOW_MS, &oauth_http, &tidas)
                .is_err()
        );
        *rmode.lock().unwrap() = "proactive".to_string();
        // Also cover sess_email = None (access-token mode has empty session.user_email) with user missing email -> CURRENT_USER_INVALID
        let no_email_http = FnHttp(Box::new(|_, _, _, _| {
            json_resp(200, json!({"id": UID, "role": "authenticated"}), None)
        }));
        assert!(
            resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &no_email_http, &tidas)
                .is_err()
        );
        *rmode.lock().unwrap() = "empty_body".to_string();
        assert_eq!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .unwrap()
                .0,
            Value::Null
        );
        *rmode.lock().unwrap() = "bad_json".to_string();
        assert!(
            ctx_oauth
                .fetch_json_response("GET", &format!("{ORIGIN}/rest/v1/flows"), &[], None, "t")
                .is_err()
        );
        *rmode.lock().unwrap() = "rpc_arr".to_string();
        assert!(ctx_oauth.invoke_rpc("cmd_x", &json!({})).is_err());
        *rmode.lock().unwrap() = "net_fail".to_string();
        assert!(ctx_oauth.invoke_rpc("cmd_x", &json!({})).is_err());
        assert!(fetch_exact_rows(&ctx_oauth, "flows", FLOW_ID, "01.00.000").is_err());
        assert!(fetch_account_rows(&ctx_oauth, UID, 10).is_err());
        assert!(fetch_visible_table_rows(&ctx_oauth, "flows", 10).is_err());
        *rmode.lock().unwrap() = "foreign_row".to_string();
        assert!(fetch_account_rows(&ctx_oauth, UID, 10).is_err());
        *rmode.lock().unwrap() = "bad_row_arr".to_string();
        assert!(fetch_account_rows(&ctx_oauth, UID, 10).is_err());
        assert!(fetch_visible_table_rows(&ctx_oauth, "flows", 10).is_err());
        *rmode.lock().unwrap() = "refresh_err".to_string();
        assert!(ctx_oauth.refresh_token().is_err());
        let mut bad_url_env = BTreeMap::new();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-url".to_string(),
        );
        assert!(
            resolve_remote_context(
                &dir,
                &bad_url_env,
                false,
                10_000,
                NOW_MS,
                &oauth_http,
                &tidas
            )
            .is_err()
        );
        assert!(
            resolve_remote_context(
                &dir,
                &BTreeMap::new(),
                false,
                10_000,
                NOW_MS,
                &oauth_http,
                &tidas
            )
            .is_err()
        );
        let ok_user_http = FnHttp(Box::new(|_, _, _, _| {
            json_resp(
                200,
                json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                None,
            )
        }));
        assert!(normalize_remote_rows("flows", &json!(1), "u").is_err());
        assert!(normalize_remote_rows("flows", &json!([1]), "u").is_err());
        assert!(normalize_remote_rows("flows", &json!([{"id": ""}]), "u").is_err());

        // 6. assert_localized_text_admission error & duplicate_language_entry (including validationCode, empty/numeric path, missing path)
        struct ErrTidas;
        impl TidasRunner for ErrTidas {
            fn run(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("T", "t", 1))
            }
            fn run_with_stdin(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
                _: &[u8],
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("T", "t", 1))
            }
        }
        let err_tidas = ErrTidas;
        assert!(err_tidas.run("tidas", &[], &dir, &env).is_err());
        let ctx_err_tidas =
            resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &ok_user_http, &err_tidas)
                .unwrap();
        assert!(assert_localized_text_admission(&ctx_err_tidas, "flows", &json!({})).is_err());
        struct MultiDupTidas;
        impl TidasRunner for MultiDupTidas {
            fn run(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
            ) -> Result<TidasProcessOutput, AppError> {
                Err(AppError::cli("T", "t", 1))
            }
            fn run_with_stdin(
                &self,
                _: &str,
                _: &[String],
                _: &Path,
                _: &BTreeMap<String, String>,
                _: &[u8],
            ) -> Result<TidasProcessOutput, AppError> {
                Ok(TidasProcessOutput {
                    status: Some(0),
                    signal: None,
                    stdout: json!({
                        "schema_version": crate::tidas_exec::OPERATION_REPORT_SCHEMA,
                        "command": "validate", "status": "succeeded", "exit_class": "success", "completeness": "complete",
                        "invocation": {
                            "schema_version": crate::tidas_exec::INVOCATION_CONTEXT_SCHEMA,
                            "input_policy": "explicit-path-or-dash", "report_destination": "stdout", "diagnostic_destination": "stderr"
                        },
                        "summary": { "analysis": {
                            "protocol": "document-analysis.v1",
                            "operation": "validate_schema",
                            "results": [{"ok": false, "issues": [
                                {"code": "duplicate_language_entry", "path": ["flowDataSet", 0], "message": "dup"},
                                {"code": "other", "params": {"validationCode": "duplicate_language_entry"}, "path": []},
                                {"code": "duplicate_language_entry"}
                            ]}]
                        }},
                        "diagnostics": [], "artifacts": [], "next_actions": []
                    }).to_string(),
                    stderr: String::new(),
                })
            }
        }
        let multi_dup = MultiDupTidas;
        assert!(multi_dup.run("tidas", &[], &dir, &env).is_err());
        let ctx_dup =
            resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &ok_user_http, &multi_dup)
                .unwrap();
        let dup_res = assert_localized_text_admission(&ctx_dup, "flows", &json!({}));
        assert_eq!(
            dup_res.unwrap_err().code,
            "DATASET_MAINTENANCE_DUPLICATE_LANGUAGE_ENTRY"
        );

        // 7. parse_scope_action & parse_maintenance_scope remaining error edges
        let valid_act = json!({
            "action_id": "a1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
            "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
            "evidence": [], "expected_before_sha256": sha_a
        });
        assert!(parse_scope_action(&valid_act, 0, UID, "repair-references").is_ok());
        for bad_act in [
            json!({}),
            json!({"action": "delete"}),
            json!({"action": "delete", "table": "flows", "expected_state_code": 0}),
            json!({"action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": []}),
            json!({"action_id": "a", "action": "delete", "table": "flows", "expected_state_code": 0, "expected_user_id": UID, "evidence": []}),
            json!({"action_id": "a", "action": "delete", "table": "flows", "id": FLOW_ID, "expected_state_code": 0, "expected_user_id": UID, "evidence": []}),
            json!({"action_id": "a", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_state_code": 0, "expected_user_id": UID, "evidence": []}),
            json!({"action_id": "a", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "reason_code": "R"}),
            json!({"action_id": "a", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "reason_code": "R", "reason": "r"}),
            json!({"action_id": "a", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_state_code": 0, "expected_user_id": UID, "evidence": [], "reason_code": "R", "reason": "r", "components": [1]}),
        ] {
            let op = if bad_act.get("action").and_then(Value::as_str) == Some("rebuild_derivatives")
            {
                "rebuild-derivatives"
            } else {
                "repair-references"
            };
            assert!(
                parse_scope_action(&bad_act, 0, UID, op).is_err(),
                "bad_act={bad_act}"
            );
        }
        assert!(parse_maintenance_scope(&json!(1), None).is_err());
        assert!(
            parse_maintenance_scope(&json!({"schema_version": 1, "account": 1}), None).is_err()
        );
        assert!(
            parse_maintenance_scope(
                &json!({"schema_version": 1, "account": {"user_id": UID}}),
                None
            )
            .is_err()
        );
        assert!(parse_maintenance_scope(&json!({"schema_version": 1, "operation": "repair-references", "account": {"user_id": UID}, "actions": [valid_act]}), Some("redo-import")).is_err());
        assert!(parse_maintenance_scope(&json!({"schema_version": 1, "operation": "repair-references", "account": {}, "actions": [valid_act]}), None).is_err());
        assert!(parse_maintenance_scope(&json!({"schema_version": 1, "operation": "repair-references", "account": {"user_id": UID}, "actions": "no"}), None).is_err());
        assert!(parse_maintenance_scope(&json!({"schema_version": 1, "operation": "repair-references", "account": {"user_id": UID}, "actions": [valid_act]}), None).is_err());
        let d_act1 = json!({"action_id": "d1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS});
        let d_act2 = json!({"action_id": "d2", "action": "rebuild_derivatives", "table": "processes", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS});
        assert!(parse_maintenance_scope(&json!({"schema_version": 1, "task_id": "t", "operation": "rebuild-derivatives", "target_mode": "owner_draft", "account": {"user_id": UID}, "actions": [d_act1, d_act2]}), None).is_err());
        let with_lineage = parse_maintenance_scope(&json!({
            "schema_version": 1, "task_id": "t", "operation": "redo-import",
            "account": {"user_id": UID}, "source_import_run_id": "run-1", "source_lineage": {"k": 1},
            "actions": [valid_act]
        }), None).unwrap();
        assert_eq!(with_lineage["source_import_run_id"], "run-1");

        // 8. Derivative snapshot / submit / status parsers & valid_derivative_snapshot
        assert!(require_deriv_sha256(None, "f").is_err());
        assert!(require_deriv_sha256(Some(&json!("not-sha")), "f").is_err());
        assert!(nullable_deriv_sha256(Some(&json!("not-sha")), "f").is_err());
        assert!(nullable_deriv_ts(Some(&json!("not-iso")), "f").is_err());
        assert!(nullable_deriv_ts(Some(&json!(1)), "f").is_err());
        assert!(parse_deriv_status_token(Some(&json!("weird")), "f").is_err());
        assert!(parse_deriv_status_token(None, "f").is_err());
        let ok_snap = json!({
            "ok": true, "command": "cmd_dataset_derivative_rebuild_snapshot",
            "schema_version": "dataset-derivative-snapshot.v1",
            "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
            "modified_at": "2026-01-01T00:00:00.000Z",
            "json_sha256": sha_a, "json_ordered_sha256": sha_a,
            "extracted_md_sha256": null, "embedding_ft_sha256": null, "embedding_ft_at": null,
            "snapshot_sha256": sha_b
        });
        assert!(parse_derivative_snapshot_response(&json!(1), PROC_ID, "01.00.000", UID).is_err());
        for mut_fn in [
            (|v: &mut Value| {
                v["ok"] = json!(false);
            }) as fn(&mut Value),
            |v| {
                v["table"] = json!("flows");
            },
            |v| {
                v["modified_at"] = Value::Null;
            },
            |v| {
                v["modified_at"] = json!("bad");
            },
            |v| {
                v["json_sha256"] = json!("bad");
            },
            |v| {
                v["json_ordered_sha256"] = json!("bad");
            },
            |v| {
                v["json_ordered_sha256"] = json!("c".repeat(64));
            },
            |v| {
                v["extracted_md_sha256"] = json!("bad");
            },
            |v| {
                v["embedding_ft_sha256"] = json!("bad");
            },
            |v| {
                v["embedding_ft_at"] = json!("bad");
            },
            |v| {
                v["snapshot_sha256"] = json!("bad");
            },
        ] {
            let mut c = ok_snap.clone();
            mut_fn(&mut c);
            assert!(parse_derivative_snapshot_response(&c, PROC_ID, "01.00.000", UID).is_err());
        }
        let dummy_dact = json!({"id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "before": {"modified_at": "2026-01-01T00:00:00.000Z"}});
        assert!(!valid_derivative_snapshot(None, &dummy_dact));
        assert!(valid_derivative_snapshot(Some(&ok_snap), &dummy_dact));
        let mut bad_emb_at = ok_snap.clone();
        bad_emb_at["embedding_ft_at"] = json!(123);
        assert!(!valid_derivative_snapshot(Some(&bad_emb_at), &dummy_dact));

        let fake_plan = json!({"plan_sha256": sha_a, "operation_id": "op-1", "actions": [{"action_id": "a1", "id": PROC_ID, "version": "01.00.000"}]});
        let ok_sub = json!({
            "ok": true, "command": "cmd_dataset_derivative_rebuild_plan_guarded",
            "schema_version": "dataset-derivative-rebuild-plan.v1",
            "plan_sha256": sha_a, "operation_id": "op-1", "target_visibility": "owner_draft",
            "action_count": 1, "accepted_count": 1, "idempotent_replay": false,
            "status": "queued", "summary_audit_id": "10", "database_audit_id": "11",
            "plan_request_sha256": sha_a, "request_id": "req-1", "action_request_sha256": sha_b
        });
        assert!(parse_derivative_submit_response(&json!(1), &fake_plan).is_err());
        for mut_fn in [
            (|v: &mut Value| {
                v["ok"] = json!(false);
            }) as fn(&mut Value),
            |v| {
                v["status"] = json!("weird");
            },
            |v| {
                v["status"] = json!("failed");
            },
            |v| {
                v["summary_audit_id"] = Value::Null;
            },
            |v| {
                v["database_audit_id"] = Value::Null;
            },
            |v| {
                v["summary_audit_id"] = json!("abc");
            },
            |v| {
                v["plan_request_sha256"] = json!("bad");
            },
            |v| {
                v["request_id"] = Value::Null;
            },
            |v| {
                v["action_request_sha256"] = json!("bad");
            },
        ] {
            let mut c = ok_sub.clone();
            mut_fn(&mut c);
            assert!(parse_derivative_submit_response(&c, &fake_plan).is_err());
        }
        let ok_stat = json!({
            "ok": true, "command": "cmd_dataset_derivative_rebuild_read",
            "schema_version": "dataset-derivative-rebuild-status.v1",
            "request_id": "req-1", "plan_sha256": sha_a, "operation_id": "op-1",
            "action_id": "a1", "table": "processes", "id": PROC_ID, "version": "01.00.000",
            "status": "queued", "phase": "queued", "fence_active": true,
            "plan_request_sha256": sha_a, "action_request_sha256": sha_b,
            "database_audit_id": "11", "summary_audit_id": "10",
            "completed_snapshot_sha256": null, "completed_at": null, "error": null
        });
        assert!(parse_derivative_status_response(&json!(1), &fake_plan, &ok_sub).is_err());
        for mut_fn in [
            (|v: &mut Value| {
                v["ok"] = json!(false);
            }) as fn(&mut Value),
            |v| {
                v["status"] = json!("weird");
            },
            |v| {
                v["phase"] = Value::Null;
            },
            |v| {
                v["action_id"] = json!("other");
            },
            |v| {
                v["completed_snapshot_sha256"] = json!("bad");
            },
            |v| {
                v["completed_at"] = json!("bad");
            },
            |v| {
                v["status"] = json!("completed");
            },
        ] {
            let mut c = ok_stat.clone();
            mut_fn(&mut c);
            assert!(parse_derivative_status_response(&c, &fake_plan, &ok_sub).is_err());
        }

        // 9. parse_maintenance_plan validation edges + reference_impacts sorting + load_desired_payload + make_blocker
        let before_doc = proc_doc(PROC_ID, "01.00.000", None);
        let before_row = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            json_ordered: Some(before_doc.clone()),
            model_id: None,
            rule_verification: Some(true),
        };
        let mk_signed_plan = |mut p: Value| {
            let sha = compute_plan_sha256(&p);
            p["plan_sha256"] = json!(sha);
            p
        };
        let base_plan = mk_signed_plan(json!({
            "schema_version": 1, "task_id": "t1", "operation": "redo-import", "operation_id": "op-1",
            "status": "ready", "account": {"user_id": UID},
            "source_import_run_id": "run-1", "source_lineage": {"k": 1},
            "protected_rows": [], "blockers": [], "artifacts": {},
            "summary": {
                "actions": 1, "save_draft": 0, "delete": 1, "update_json_ordered": 0,
                "rebuild_derivatives": 0, "atomic_batches": 0, "scaled_exchanges": 0,
                "scaled_amount_fields": 0, "unrelated_exchanges_preserved": 0,
                "protected_rows": 0, "blockers": 0, "current_reference_impacts": 0, "projected_reference_impacts": 0
            },
            "actions": [{
                "ordinal": 0, "status": "ready", "action_id": "del-1", "action": "delete",
                "table": "processes", "id": PROC_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                "evidence": [], "blockers": [], "desired_payload": null,
                "before": {
                    "table": "processes", "id": PROC_ID, "version": "01.00.000",
                    "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z",
                    "json_ordered": before_doc, "model_id": null, "rule_verification": true,
                    "row_sha256": before_row.row_sha256(), "payload_sha256": before_row.payload_sha256().unwrap()
                },
                "rollback": {
                    "strategy": "restore_deleted_before_snapshot",
                    "before_payload_sha256": before_row.payload_sha256().unwrap(),
                    "before_payload": before_doc, "model_id": null, "rule_verification": true
                }
            }]
        }));
        assert!(parse_maintenance_plan(&base_plan).is_ok());
        assert!(parse_maintenance_plan(&json!(1)).is_err());
        assert!(parse_maintenance_plan(&json!({"schema_version": 2})).is_err());
        let mut with_alias = base_plan.clone();
        with_alias["alias_batches"] = json!([]);
        assert!(parse_maintenance_plan(&with_alias).is_err());
        let mut bad_sc = base_plan.clone();
        bad_sc["snapshot_completeness"] = json!({"schema_version": 2});
        assert!(parse_maintenance_plan(&bad_sc).is_err());
        let mut bad_hash = base_plan.clone();
        bad_hash["plan_sha256"] = json!(sha_a);
        assert!(parse_maintenance_plan(&bad_hash).is_err());
        for mut_fn in [
            (|p: &mut Value| {
                p["task_id"] = Value::Null;
            }) as fn(&mut Value),
            |p| {
                p["actions"][0]["ordinal"] = json!(-1);
            },
            |p| {
                p["actions"][0]["before"] = Value::Null;
            },
            |p| {
                p["actions"][0]["before"]["state_code"] = json!(100);
            },
            |p| {
                p["actions"][0]["before"]["row_sha256"] = json!("a".repeat(64));
            },
            |p| {
                p["actions"][0]["rollback"]["strategy"] = json!("wrong");
            },
            |p| {
                p["actions"][0]["desired_payload"] = json!({});
            },
            |p| {
                p["status"] = json!("blocked");
            },
            |p| {
                p["artifacts"]["derivative_baseline"] = json!("derivative-baseline.json");
            },
        ] {
            let mut c = base_plan.clone();
            mut_fn(&mut c);
            let signed = mk_signed_plan(c);
            assert!(parse_maintenance_plan(&signed).is_err());
        }
        let mut blocked_plan = base_plan.clone();
        let blk = make_blocker(
            &blocked_plan["actions"][0],
            "BLK",
            "blocked",
            Some(json!({"x": 1})),
        );
        let _ = make_blocker(&blocked_plan["actions"][0], "BLK", "blocked", None);
        blocked_plan["status"] = json!("blocked");
        blocked_plan["blockers"] = json!([blk.clone()]);
        blocked_plan["actions"][0]["status"] = json!("blocked");
        blocked_plan["actions"][0]["blockers"] = json!([blk]);
        blocked_plan["summary"]["blockers"] = json!(1);
        assert!(parse_maintenance_plan(&mk_signed_plan(blocked_plan)).is_ok());
        let mut bad_deriv_plan = base_plan.clone();
        bad_deriv_plan["operation"] = json!("rebuild-derivatives");
        bad_deriv_plan["target_mode"] = json!("owner_draft");
        bad_deriv_plan["actions"][0]["action"] = json!("rebuild_derivatives");
        bad_deriv_plan["actions"][0]["components"] = json!(DERIVATIVE_REBUILD_COMPONENTS);
        bad_deriv_plan["actions"][0]["rollback"] = json!({
            "strategy": "none_derivative_only", "before_payload_sha256": null,
            "before_payload": null, "model_id": null, "rule_verification": null
        });
        bad_deriv_plan["summary"]["delete"] = json!(0);
        bad_deriv_plan["summary"]["rebuild_derivatives"] = json!(1);
        assert!(parse_maintenance_plan(&mk_signed_plan(bad_deriv_plan)).is_err());

        let proc_with_two_refs = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: None,
            json_ordered: Some(json!({
                "processDataSet": {
                    "unknownRef": {"@refObjectId": FLOW_ID},
                    "exchanges": {"exchange": [
                        {"referenceToFlowDataSet": {"@type": "flow data set", "@refObjectId": FLOW_ID, "@version": "01.00.000"}},
                        {"referenceToFlowDataSet": {"@type": "flow data set", "@refObjectId": FLOW_ID, "@version": "01.00.000"}}
                    ]}
                }
            })),
            model_id: None,
            rule_verification: None,
        };
        // Also parse plan without source_lineage (covers L2256 None branch)
        let mut no_lin_plan = base_plan.clone();
        no_lin_plan
            .as_object_mut()
            .unwrap()
            .remove("source_lineage");
        assert!(parse_maintenance_plan(&mk_signed_plan(no_lin_plan)).is_ok());
        let a_save = json!({"action": "save_draft", "action_id": "s1", "table": "processes", "id": PROC_ID, "version": "01.00.000"});
        let a_del = json!({"action": "delete", "action_id": "d1", "table": "flows", "id": FLOW_ID, "version": "01.00.000"});
        assert_eq!(
            reference_impacts(&[proc_with_two_refs], &[&a_save, &a_del], "current").len(),
            2
        );

        assert!(load_desired_payload(&dir, &json!({"action_id": "a1"})).is_err());
        assert!(load_desired_payload(&dir, &json!({"action_id": "a1", "desired_payload": {"path": "../escape.json", "sha256": sha_a}})).is_err());
        assert!(load_desired_payload(&dir, &json!({"action_id": "a1", "desired_payload": {"path": "missing.json", "sha256": sha_a}})).is_err());
        let dp_file = dir.join("dp.json");
        fs::write(&dp_file, "{}").unwrap();
        assert!(
            load_desired_payload(
                &dir,
                &json!({"action_id": "a1", "desired_payload": {"path": "dp.json", "sha256": sha_a}})
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_pass2_plan_blockers_proofs_logs_and_preconditions() {
        let dir = mk_dir("pass2");
        let env = base_env(&dir);
        let sha_a = "a".repeat(64);
        let other_uid = "99999999-9999-4999-8999-999999999999";
        let fdoc = flow_doc(FLOW_ID, "01.00.000", "Flow A");
        let pdoc = proc_doc(PROC_ID, "01.00.000", Some(FLOW_ID));
        let pdoc_clean = proc_doc(PROC_ID, "01.00.000", None);

        let tidas_mode = Arc::new(Mutex::new("ok".to_string()));
        let tidas = MockTidas(tidas_mode.clone());

        let plan_mode = Arc::new(Mutex::new("ok".to_string()));
        let pm_c = plan_mode.clone();
        let fdoc_c = fdoc.clone();
        let pdoc_c = pdoc.clone();
        let pdoc_clean_c = pdoc_clean.clone();
        let http = FnHttp(Box::new(move |_method, url, _headers, _body| {
            let m = pm_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                if m == "wrong_uid" {
                    return json_resp(
                        200,
                        json!({"id": other_uid, "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                if m == "wrong_email" {
                    return json_resp(
                        200,
                        json!({"id": UID, "role": "authenticated", "email": "other@example.com"}),
                        None,
                    );
                }
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_snapshot") {
                if m == "deriv_rpc_err" {
                    return json_resp(500, json!({"message": "err"}), None);
                }
                if m == "deriv_bad_snap" {
                    return json_resp(200, json!({"ok": true}), None);
                }
                let mod_at = if m == "deriv_drift" {
                    "2026-02-02T00:00:00.000Z"
                } else {
                    "2026-01-01T00:00:00.000Z"
                };
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_snapshot",
                        "schema_version": "dataset-derivative-snapshot.v1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                        "modified_at": mod_at, "json_sha256": "a".repeat(64), "json_ordered_sha256": "a".repeat(64),
                        "extracted_md_sha256": null, "embedding_ft_sha256": null, "embedding_ft_at": null,
                        "snapshot_sha256": "b".repeat(64)
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_save_draft") || url.contains("cmd_dataset_delete") {
                if m == "rpc_fail" {
                    return json_resp(500, json!({"message": "rpc fail"}), None);
                }
                return json_resp(200, json!({"ok": true}), None);
            }
            let is_exact = url.contains("&id=eq.") || url.contains("?id=eq.");
            if m == "acct_err" && !is_exact {
                return json_resp(500, json!({"message": "db down"}), None);
            }
            if m == "exact_err" && is_exact {
                return json_resp(500, json!({"message": "exact down"}), None);
            }
            if url.contains("/rest/v1/flows") {
                if is_exact {
                    if m == "not_visible" {
                        return json_resp(200, json!([]), Some("*/0"));
                    }
                    if m == "not_unique" {
                        let r = json!({"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fdoc_c});
                        return json_resp(200, json!([r, r]), Some("0-1/2"));
                    }
                    if m == "owner_mismatch" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": other_uid, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fdoc_c}]),
                            Some("0-0/1"),
                        );
                    }
                    if m == "not_draft" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 100, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fdoc_c}]),
                            Some("0-0/1"),
                        );
                    }
                    if m == "payload_missing" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": null}]),
                            Some("0-0/1"),
                        );
                    }
                    if m == "snap_drift" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-09-09T00:00:00.000Z", "json_ordered": fdoc_c}]),
                            Some("0-0/1"),
                        );
                    }
                }
                return json_resp(
                    200,
                    json!([{
                        "id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                        "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fdoc_c, "rule_verification": true
                    }]),
                    Some("0-0/1"),
                );
            }
            if url.contains("/rest/v1/processes") {
                if m == "proc_no_ref" {
                    return json_resp(
                        200,
                        json!([{
                            "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                            "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": pdoc_clean_c, "rule_verification": true
                        }]),
                        Some("0-0/1"),
                    );
                }
                return json_resp(
                    200,
                    json!([{
                        "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                        "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": pdoc_c, "rule_verification": true
                    }]),
                    Some("0-0/1"),
                );
            }
            json_resp(200, json!([]), Some("*/0"))
        }));

        // 1. run_maintenance_plan errors & every blocker branch
        let scope_base = json!({
            "schema_version": 1, "task_id": "t-blk", "operation": "repair-references",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "del-f1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                "evidence": []
            }]
        });
        let sp = dir.join("scope.json");
        fs::write(&sp, serde_json::to_string(&scope_base).unwrap()).unwrap();
        let mk_plan = |scope_p: &str,
                       op: &str,
                       out_p: &str,
                       ps: Option<usize>,
                       to: Option<u64>,
                       off: bool| {
            run_maintenance_plan(
                scope_p, op, out_p, ps, to, NOW_MS, &dir, &env, off, &http, &tidas,
            )
        };
        assert!(
            mk_plan(
                dir.join("missing.json").to_str().unwrap(),
                "repair-references",
                dir.join("o0").to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );
        assert!(
            mk_plan(
                sp.to_str().unwrap(),
                "repair-references",
                dir.join("o0").to_str().unwrap(),
                Some(0),
                None,
                false
            )
            .is_err()
        );
        assert!(
            mk_plan(
                sp.to_str().unwrap(),
                "repair-references",
                dir.join("o0").to_str().unwrap(),
                None,
                Some(0),
                false
            )
            .is_err()
        );
        assert!(
            mk_plan(
                sp.to_str().unwrap(),
                "redo-import",
                dir.join("o0").to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );
        assert!(
            mk_plan(
                sp.to_str().unwrap(),
                "repair-references",
                dir.join("o0").to_str().unwrap(),
                None,
                None,
                true
            )
            .is_err()
        );
        for m in ["wrong_uid", "wrong_email", "acct_err", "exact_err"] {
            *plan_mode.lock().unwrap() = m.to_string();
            assert!(
                mk_plan(
                    sp.to_str().unwrap(),
                    "repair-references",
                    dir.join(format!("o-{m}")).to_str().unwrap(),
                    None,
                    None,
                    false
                )
                .is_err(),
                "m={m}"
            );
        }
        // Every blocker reason on delete plan (incl. PROJECTED_INBOUND_REFERENCES)
        for m in [
            "not_visible",
            "not_unique",
            "owner_mismatch",
            "not_draft",
            "payload_missing",
            "snap_drift",
            "ok",
        ] {
            *plan_mode.lock().unwrap() = m.to_string();
            let rep = mk_plan(
                sp.to_str().unwrap(),
                "repair-references",
                dir.join(format!("blk-{m}")).to_str().unwrap(),
                None,
                None,
                false,
            )
            .unwrap();
            assert_eq!(rep["status"], "blocked", "m={m}");
        }
        // EXPECTED_BEFORE_HASH_MISMATCH
        let mut sp_exp_b = scope_base.clone();
        sp_exp_b["actions"][0]["expected_before_sha256"] = json!(sha_a);
        let sp_eb = dir.join("scope-eb.json");
        fs::write(&sp_eb, serde_json::to_string(&sp_exp_b).unwrap()).unwrap();
        *plan_mode.lock().unwrap() = "proc_no_ref".to_string();
        let rep_eb = mk_plan(
            sp_eb.to_str().unwrap(),
            "repair-references",
            dir.join("blk-eb").to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(rep_eb["status"], "blocked");

        // save_draft desired payload errors: missing, non-object, identity mismatch, flow ref property blocker, immutable output dir collision
        let dp_arr = dir.join("dp-arr.json");
        fs::write(&dp_arr, "[1]").unwrap();
        let dp_bad_id = dir.join("dp-bad-id.json");
        let mut bad_fdoc = flow_doc(other_uid, "01.00.000", "Bad");
        bad_fdoc["flowDataSet"]["flowInformation"]["quantitativeReference"]["referenceToReferenceFlowProperty"] =
            json!("99");
        fs::write(&dp_bad_id, serde_json::to_string(&bad_fdoc).unwrap()).unwrap();
        let mk_save_scope = |p: &str| {
            let s = json!({
                "schema_version": 1, "task_id": "t-sd", "operation": "repair-references",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{
                    "action_id": "sd-1", "action": "save_draft", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
                    "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                    "evidence": [], "desired_payload_path": p
                }]
            });
            let f = dir.join("scope-sd.json");
            fs::write(&f, serde_json::to_string(&s).unwrap()).unwrap();
            f
        };
        assert!(
            mk_plan(
                mk_save_scope("no-such-dp.json").to_str().unwrap(),
                "repair-references",
                dir.join("sd-miss").to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );
        assert!(
            mk_plan(
                mk_save_scope("dp-arr.json").to_str().unwrap(),
                "repair-references",
                dir.join("sd-arr").to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );
        let rep_bad_sd = mk_plan(
            mk_save_scope("dp-bad-id.json").to_str().unwrap(),
            "repair-references",
            dir.join("sd-bad-id").to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(rep_bad_sd["status"], "blocked");
        // Immutable artifact refusal when rewriting same out-dir with different artifact
        for fname in [
            "maintenance-scope.json",
            "rls-visible-snapshot.json",
            "protected-rows.jsonl",
            "reference-impact-report.json",
            "dry-run-report.json",
            "maintenance-plan.json",
        ] {
            let d = dir.join(format!("imm-{fname}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join(fname), "CONFLICT\n").unwrap();
            assert!(
                mk_plan(
                    sp.to_str().unwrap(),
                    "repair-references",
                    d.to_str().unwrap(),
                    None,
                    None,
                    false
                )
                .is_err(),
                "fname={fname}"
            );
        }
        // Desired payload immutable collision
        let d_dp_col = dir.join("imm-dp");
        fs::create_dir_all(d_dp_col.join("payloads")).unwrap();
        fs::write(d_dp_col.join("payloads").join("sd-1.json"), "CONFLICT\n").unwrap();
        assert!(
            mk_plan(
                mk_save_scope("dp-bad-id.json").to_str().unwrap(),
                "repair-references",
                d_dp_col.to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );

        // Derivative plan errors + drift + derivative-baseline.json immutable collision
        let d_scope_path = dir.join("d-scope.json");
        fs::write(&d_scope_path, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-d", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS
            }]
        })).unwrap()).unwrap();
        for m in ["deriv_rpc_err", "deriv_bad_snap"] {
            *plan_mode.lock().unwrap() = m.to_string();
            assert!(
                mk_plan(
                    d_scope_path.to_str().unwrap(),
                    "rebuild-derivatives",
                    dir.join(format!("d-{m}")).to_str().unwrap(),
                    None,
                    None,
                    false
                )
                .is_err()
            );
        }
        *plan_mode.lock().unwrap() = "deriv_drift".to_string();
        let rep_dd = mk_plan(
            d_scope_path.to_str().unwrap(),
            "rebuild-derivatives",
            dir.join("d-drift").to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(rep_dd["status"], "blocked");
        *plan_mode.lock().unwrap() = "ok".to_string();
        let d_base_col = dir.join("imm-dbase");
        fs::create_dir_all(&d_base_col).unwrap();
        fs::write(d_base_col.join("derivative-baseline.json"), "CONFLICT\n").unwrap();
        assert!(
            mk_plan(
                d_scope_path.to_str().unwrap(),
                "rebuild-derivatives",
                d_base_col.to_str().unwrap(),
                None,
                None,
                false
            )
            .is_err()
        );
        // Build a ready flow-delete plan + ready save_draft plan for downstream tests
        *plan_mode.lock().unwrap() = "proc_no_ref".to_string();
        let ready_del_dir = dir.join("ready-del");
        let ready_del_rep = mk_plan(
            sp.to_str().unwrap(),
            "repair-references",
            ready_del_dir.to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(ready_del_rep["status"], "ready");
        let ready_del_plan: Value = serde_json::from_str(
            &fs::read_to_string(ready_del_dir.join("maintenance-plan.json")).unwrap(),
        )
        .unwrap();

        let ok_fdoc_path = dir.join("dp-ok.json");
        fs::write(
            &ok_fdoc_path,
            serde_json::to_string(&flow_doc(FLOW_ID, "01.00.000", "Flow Updated")).unwrap(),
        )
        .unwrap();
        let ready_sd_dir = dir.join("ready-sd");
        let ready_sd_rep = mk_plan(
            mk_save_scope("dp-ok.json").to_str().unwrap(),
            "repair-references",
            ready_sd_dir.to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(ready_sd_rep["status"], "ready");
        let ready_sd_plan: Value = serde_json::from_str(
            &fs::read_to_string(ready_sd_dir.join("maintenance-plan.json")).unwrap(),
        )
        .unwrap();

        // 2. assert_parallel_delete_plan + validate_global_inbound_proof + assert_no_visible_process_inbound_refs
        assert!(assert_parallel_delete_plan(&ready_sd_plan).is_err());
        let ctx = resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &http, &tidas).unwrap();
        assert!(
            validate_global_inbound_proof("relative.json", &sha_a, &ready_del_plan, &ctx).is_err()
        );
        assert!(
            validate_global_inbound_proof(
                dir.join("no-proof.json").to_str().unwrap(),
                &sha_a,
                &ready_del_plan,
                &ctx
            )
            .is_err()
        );
        let pfile = dir.join("proof.json");
        let write_proof = |text: &str| -> String {
            fs::write(&pfile, text).unwrap();
            sha256_hex(text.as_bytes())
        };
        let _ = write_proof("bad");
        assert!(
            validate_global_inbound_proof(pfile.to_str().unwrap(), &sha_a, &ready_del_plan, &ctx)
                .is_err()
        );
        let s_bad_json = write_proof("not-json");
        assert!(
            validate_global_inbound_proof(
                pfile.to_str().unwrap(),
                &s_bad_json,
                &ready_del_plan,
                &ctx
            )
            .is_err()
        );
        let s_non_obj = write_proof("[1]");
        assert!(
            validate_global_inbound_proof(
                pfile.to_str().unwrap(),
                &s_non_obj,
                &ready_del_plan,
                &ctx
            )
            .is_err()
        );
        let fresh_ts =
            format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(NOW_MS as u64));
        let valid_proof = json!({
            "schema_version": "dataset-maintenance-global-inbound-proof.v1",
            "status": "PASS_GLOBAL_ALL_PROCESS_INBOUND_ZERO",
            "statement_kind": "SELECT",
            "source": "supabase_select_only_raw_sql",
            "process_scope": "all_process_rows_without_rls_restriction",
            "captured_at_utc": fresh_ts,
            "project_ref": ctx.project_ref,
            "actor_user_id": UID,
            "plan_sha256": ready_del_plan["plan_sha256"],
            "operation": "delete",
            "target_table": "flows",
            "target_count": 1,
            "target_binding_sha256": parallel_delete_target_binding_sha256(&ready_del_plan),
            "global_process_rows": 10, "global_exchange_rows": 20,
            "inbound_exchanges": 0, "old_flow_identities_with_inbound": 0,
            "process_identities_with_inbound": 0, "p0": 0, "p1": 0,
            "chunks": [{
                "index": 0, "start": 0, "end_exclusive": 1, "target_count": 1,
                "captured_at_utc": fresh_ts,
                "inbound_exchanges": 0, "old_flow_identities_with_inbound": 0,
                "process_identities_with_inbound": 0, "owner_draft_inbound": 0,
                "public_inbound": 0, "foreign_private_inbound": 0, "other_state_inbound": 0,
                "sql_sha256": sha_a
            }]
        });
        for mut_fn in [
            (|v: &mut Value| {
                v["p0"] = json!(1);
            }) as fn(&mut Value),
            |v| {
                v["chunks"][0] = json!(1);
            },
            |v| {
                v["chunks"][0]["p0"] = json!(1);
                v["chunks"][0]["inbound_exchanges"] = json!(1);
            },
        ] {
            let mut c = valid_proof.clone();
            mut_fn(&mut c);
            let s = write_proof(&serde_json::to_string(&c).unwrap());
            assert!(
                validate_global_inbound_proof(pfile.to_str().unwrap(), &s, &ready_del_plan, &ctx)
                    .is_err()
            );
        }
        // Uncovered chunks tail (2-action plan with 1-item chunk)
        let mut two_act_plan = ready_del_plan.clone();
        let mut second_act = two_act_plan["actions"][0].clone();
        second_act["action_id"] = json!("del-f2");
        second_act["id"] = json!(other_uid);
        two_act_plan["actions"]
            .as_array_mut()
            .unwrap()
            .push(second_act);
        let mut partial_proof = valid_proof.clone();
        partial_proof["target_count"] = json!(2);
        partial_proof["target_binding_sha256"] =
            json!(parallel_delete_target_binding_sha256(&two_act_plan));
        let s_part = write_proof(&serde_json::to_string(&partial_proof).unwrap());
        assert!(
            validate_global_inbound_proof(pfile.to_str().unwrap(), &s_part, &two_act_plan, &ctx)
                .is_err()
        );

        // assert_no_visible_process_inbound_refs with version AND without version
        let proc_row_v = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: None,
            json_ordered: Some(pdoc.clone()),
            model_id: None,
            rule_verification: None,
        };
        let proc_row_nov = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: None,
            json_ordered: Some(
                json!({"processDataSet": {"exchanges": {"exchange": [{"@flowUUID": FLOW_ID}]}}}),
            ),
            model_id: None,
            rule_verification: None,
        };
        assert!(assert_no_visible_process_inbound_refs(&ready_del_plan, &[proc_row_v]).is_err());
        assert!(assert_no_visible_process_inbound_refs(&ready_del_plan, &[proc_row_nov]).is_err());

        // 3. parse_apply_progress & parse_parallel_execution_log edges
        let prog_dir = dir.join("prog-is-dir");
        fs::create_dir_all(&prog_dir).unwrap();
        assert!(parse_apply_progress(&ready_del_plan, &prog_dir).is_err());
        assert!(parse_parallel_execution_log(&ready_del_plan, &prog_dir).is_err());
        let p_log = dir.join("prog.jsonl");
        fs::write(&p_log, "123\n").unwrap();
        assert!(parse_apply_progress(&ready_del_plan, &p_log).is_err());
        let valid_ac = json!({
            "plan_sha256": ready_del_plan["plan_sha256"], "operation_id": ready_del_plan["operation_id"],
            "action_id": "del-f1", "reason_code": "R", "source": AUDIT_SOURCE
        });
        fs::write(
            &p_log,
            format!(
                "{}\n",
                serde_json::to_string(&json!({
                    "schema_version": 1, "plan_sha256": ready_del_plan["plan_sha256"],
                    "operation_id": ready_del_plan["operation_id"], "action_id": "del-f1",
                    "action": "delete", "reason_code": "R", "before_sha256": sha_a,
                    "audit_context": valid_ac, "result": "weird", "remote_result_sha256": null
                }))
                .unwrap()
            ),
        )
        .unwrap();
        assert!(parse_apply_progress(&ready_del_plan, &p_log).is_err());
        // Valid success followed by failed for same aid (covers !successes.contains_key false branch!)
        let succ_line = serde_json::to_string(&json!({
            "schema_version": 1, "plan_sha256": ready_del_plan["plan_sha256"],
            "operation_id": ready_del_plan["operation_id"], "action_id": "del-f1",
            "action": "delete", "reason_code": "R", "before_sha256": sha_a,
            "audit_context": valid_ac, "result": "success", "remote_result_sha256": sha_a
        }))
        .unwrap();
        let fail_line = serde_json::to_string(&json!({
            "schema_version": 1, "plan_sha256": ready_del_plan["plan_sha256"],
            "operation_id": ready_del_plan["operation_id"], "action_id": "del-f1",
            "action": "delete", "reason_code": "R", "before_sha256": sha_a,
            "audit_context": valid_ac, "result": "failed", "remote_result_sha256": null
        }))
        .unwrap();
        fs::write(&p_log, format!("{fail_line}\n")).unwrap();
        assert_eq!(
            parse_apply_progress(&ready_del_plan, &p_log)
                .unwrap()
                .latest_failures
                .len(),
            1
        );
        fs::write(&p_log, format!("{succ_line}\n{fail_line}\n")).unwrap();
        assert_eq!(
            parse_apply_progress(&ready_del_plan, &p_log)
                .unwrap()
                .latest_failures
                .len(),
            0
        );

        let e_log = dir.join("exec.jsonl");
        fs::write(&e_log, "123\n").unwrap();
        assert!(parse_parallel_execution_log(&ready_del_plan, &e_log).is_err());
        let exp_des = parallel_delete_desired_sha256(&ready_del_plan["actions"][0]);
        let mk_exec = |status: &str, extra: Value| {
            let mut m = json!({
                "schema_version": 1,
                "plan_sha256": ready_del_plan["plan_sha256"],
                "operation_id": ready_del_plan["operation_id"],
                "action_id": "del-f1",
                "attempt_key": format!("del-f1@{exp_des}"),
                "action": "delete",
                "table": "flows",
                "id": FLOW_ID,
                "version": "01.00.000",
                "desired_sha256": exp_des,
                "before_sha256": ready_del_plan["actions"][0]["before"]["row_sha256"],
                "actor": {"user_id": UID, "email": EMAIL},
                "audit_context": valid_ac,
                "recorded_at_utc": fresh_ts,
                "status": status,
                "attempt_consumed": false,
                "recovered": false,
                "audit_id": null,
                "remote_result_sha256": null,
                "readback_sha256": null,
                "error": null
            });
            for (k, v) in extra.as_object().unwrap() {
                m[k] = v.clone();
            }
            serde_json::to_string(&m).unwrap()
        };
        // Valid PREPARED -> DISPATCHED -> UNKNOWN
        let l1 = mk_exec("PREPARED", json!({"attempt_consumed": false}));
        let l2 = mk_exec("DISPATCHED", json!({"attempt_consumed": true}));
        let l3 = mk_exec(
            "UNKNOWN",
            json!({"attempt_consumed": true, "error": "timeout"}),
        );
        fs::write(&e_log, format!("{l1}\n{l2}\n{l3}\n")).unwrap();
        assert!(
            parse_parallel_execution_log(&ready_del_plan, &e_log)
                .unwrap()
                .dispatched
                .contains("del-f1")
        );
        // Invalid state
        let l_bad = mk_exec("BOGUS", json!({"attempt_consumed": false}));
        fs::write(&e_log, format!("{l_bad}\n")).unwrap();
        assert!(parse_parallel_execution_log(&ready_del_plan, &e_log).is_err());

        // 4. assert_apply_preconditions drift branches
        let base_flow_row = RemoteRow {
            table: "flows".to_string(),
            id: FLOW_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            json_ordered: Some(fdoc.clone()),
            model_id: None,
            rule_verification: Some(true),
        };
        let base_proc_row = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            json_ordered: Some(pdoc_clean.clone()),
            model_id: None,
            rule_verification: Some(true),
        };
        let empty_prog = ProgressState {
            successes: BTreeMap::new(),
            latest_failures: BTreeMap::new(),
        };
        let empty_set = BTreeSet::new();
        let mut del_succ_map = BTreeMap::new();
        del_succ_map.insert("del-f1".to_string(), json!({}));
        let del_prog = ProgressState {
            successes: del_succ_map,
            latest_failures: BTreeMap::new(),
        };
        let mut sd_succ_map = BTreeMap::new();
        sd_succ_map.insert("sd-1".to_string(), json!({}));
        let sd_prog = ProgressState {
            successes: sd_succ_map,
            latest_failures: BTreeMap::new(),
        };
        // Unexpected new row
        let extra_row = RemoteRow {
            id: other_uid.to_string(),
            ..base_flow_row.clone()
        };
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                &[base_flow_row.clone(), base_proc_row.clone(), extra_row],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        // Protected row drift
        let mut drifted_proc = base_proc_row.clone();
        drifted_proc.modified_at = Some("2026-05-05T00:00:00.000Z".to_string());
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                &[base_flow_row.clone(), drifted_proc],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        // Previously deleted row reappeared + previously deleted row gone (continue branch!)
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                &[base_flow_row.clone(), base_proc_row.clone()],
                &del_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                std::slice::from_ref(&base_proc_row),
                &del_prog,
                &empty_set,
                &ctx
            )
            .is_ok()
        );
        // Pending action row missing & drifted
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                std::slice::from_ref(&base_proc_row),
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        let mut drifted_flow = base_flow_row.clone();
        drifted_flow.modified_at = Some("2026-05-05T00:00:00.000Z".to_string());
        assert!(
            assert_apply_preconditions(
                &ready_del_plan,
                &ready_del_dir,
                &[drifted_flow.clone(), base_proc_row.clone()],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        // Previously saved row drifted vs matching desired payload
        assert!(
            assert_apply_preconditions(
                &ready_sd_plan,
                &ready_sd_dir,
                &[base_flow_row.clone(), base_proc_row.clone()],
                &sd_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        let saved_flow = RemoteRow {
            json_ordered: Some(flow_doc(FLOW_ID, "01.00.000", "Flow Updated")),
            ..base_flow_row.clone()
        };
        assert!(
            assert_apply_preconditions(
                &ready_sd_plan,
                &ready_sd_dir,
                &[saved_flow, base_proc_row.clone()],
                &sd_prog,
                &empty_set,
                &ctx
            )
            .is_ok()
        );
        // Desired payload dup_lang failure during preflight + projected reference closure drift
        *tidas_mode.lock().unwrap() = "dup_lang".to_string();
        assert!(
            assert_apply_preconditions(
                &ready_sd_plan,
                &ready_sd_dir,
                &[base_flow_row.clone(), base_proc_row.clone()],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        *tidas_mode.lock().unwrap() = "ok".to_string();
        let mut bad_proj_plan = ready_sd_plan.clone();
        bad_proj_plan["projected_reference_sha256"] = json!(sha_a);
        assert!(
            assert_apply_preconditions(
                &bad_proj_plan,
                &ready_sd_dir,
                &[base_flow_row.clone(), base_proc_row.clone()],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );

        // 5. execute_sequential_action error branches + run_maintenance_apply early errors
        let del_act = &ready_del_plan["actions"][0];
        let sd_act = &ready_sd_plan["actions"][0];
        *plan_mode.lock().unwrap() = "exact_err".to_string();
        assert!(execute_sequential_action(del_act, &ready_del_plan, &ready_del_dir, &ctx).is_err());
        *plan_mode.lock().unwrap() = "not_visible".to_string();
        assert!(execute_sequential_action(del_act, &ready_del_plan, &ready_del_dir, &ctx).is_err());
        *plan_mode.lock().unwrap() = "snap_drift".to_string();
        assert!(execute_sequential_action(del_act, &ready_del_plan, &ready_del_dir, &ctx).is_err());
        *plan_mode.lock().unwrap() = "proc_no_ref".to_string();
        *tidas_mode.lock().unwrap() = "dup_lang".to_string();
        assert!(execute_sequential_action(sd_act, &ready_sd_plan, &ready_sd_dir, &ctx).is_err());
        *tidas_mode.lock().unwrap() = "ok".to_string();
        *plan_mode.lock().unwrap() = "rpc_fail".to_string();
        assert!(execute_sequential_action(sd_act, &ready_sd_plan, &ready_sd_dir, &ctx).is_err());
        assert!(execute_sequential_action(del_act, &ready_del_plan, &ready_del_dir, &ctx).is_err());
        // save_draft readback mismatch (still has old fdoc) + delete readback still visible!
        *plan_mode.lock().unwrap() = "proc_no_ref".to_string();
        assert!(execute_sequential_action(sd_act, &ready_sd_plan, &ready_sd_dir, &ctx).is_err());
        assert!(execute_sequential_action(del_act, &ready_del_plan, &ready_del_dir, &ctx).is_err());
        // save_draft readback empty (not found after save)
        let save_empty_rb_calls = Arc::new(Mutex::new(0usize));
        let ser_c = save_empty_rb_calls.clone();
        let fdoc_c2 = fdoc.clone();
        let http_sd_empty_rb = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("cmd_dataset_save_draft") {
                return json_resp(200, json!({"ok": true}), None);
            }
            let mut g = ser_c.lock().unwrap();
            *g += 1;
            if *g == 1 {
                return json_resp(
                    200,
                    json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fdoc_c2, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            json_resp(200, json!([]), Some("*/0"))
        }));
        let ctx_sd_erb = RemoteContext {
            transport: &http_sd_empty_rb,
            ..ctx
        };
        assert!(
            execute_sequential_action(sd_act, &ready_sd_plan, &ready_sd_dir, &ctx_sd_erb).is_err()
        );

        // run_maintenance_apply early rejections: missing plan, non-parallel plan with max_parallel=2, blocked plan, redo-import without lineage
        let del_sha = ready_del_plan["plan_sha256"].as_str().unwrap();
        let sd_sha = ready_sd_plan["plan_sha256"].as_str().unwrap();
        let blk_plan_path = dir.join("blk-ok").join("maintenance-plan.json");
        let blk_plan: Value =
            serde_json::from_str(&fs::read_to_string(&blk_plan_path).unwrap()).unwrap();
        let blk_sha = blk_plan["plan_sha256"].as_str().unwrap();
        assert!(
            run_maintenance_apply(
                dir.join("no-plan.json").to_str().unwrap(),
                del_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_apply(
                ready_sd_dir.join("maintenance-plan.json").to_str().unwrap(),
                sd_sha,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_apply(
                blk_plan_path.to_str().unwrap(),
                blk_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let redo_scope = dir.join("redo-scope.json");
        fs::write(&redo_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-redo", "operation": "redo-import",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "del-f1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                "evidence": []
            }]
        })).unwrap()).unwrap();
        let redo_dir = dir.join("redo-plan-dir");
        let redo_rep = mk_plan(
            redo_scope.to_str().unwrap(),
            "redo-import",
            redo_dir.to_str().unwrap(),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(redo_rep["status"], "ready");
        let redo_plan_path = redo_dir.join("maintenance-plan.json");
        let redo_plan: Value =
            serde_json::from_str(&fs::read_to_string(&redo_plan_path).unwrap()).unwrap();
        assert!(
            run_maintenance_apply(
                redo_plan_path.to_str().unwrap(),
                redo_plan["plan_sha256"].as_str().unwrap(),
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_pass3_apply_verify_clear_account_and_recovery() {
        let dir = mk_dir("pass3");
        let env = base_env(&dir);
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let flow2 = "44444444-4444-4444-8444-444444444444";
        let other_uid = "99999999-9999-4999-8999-999999999999";
        let fresh_ts =
            format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(NOW_MS as u64));
        let fdoc1 = flow_doc(FLOW_ID, "01.00.000", "Flow 1");
        let fdoc2 = flow_doc(flow2, "01.00.000", "Flow 2");
        let fdoc1_upd = flow_doc(FLOW_ID, "01.00.000", "Flow 1 Upd");
        let pdoc_clean = proc_doc(PROC_ID, "01.00.000", None);
        let pdoc_ref = proc_doc(PROC_ID, "01.00.000", Some(FLOW_ID));

        let tidas = MockTidas(Arc::new(Mutex::new("ok".to_string())));
        let mode = Arc::new(Mutex::new("ok".to_string()));
        let mode_c = mode.clone();
        let exact_calls = Arc::new(Mutex::new(0usize));
        let ec_c = exact_calls.clone();
        let f1_c = fdoc1.clone();
        let f2_c = fdoc2.clone();
        let p_clean_c = pdoc_clean.clone();
        let p_ref_c = pdoc_ref.clone();
        let del_present = Arc::new(Mutex::new(true));
        let dp_c = del_present.clone();
        let active_d_meta = Arc::new(Mutex::new((String::new(), String::new())));
        let adm_c = active_d_meta.clone();
        let http = FnHttp(Box::new(move |_method, url, _headers, _body| {
            let m = mode_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                if m == "wrong_uid" {
                    return json_resp(
                        200,
                        json!({"id": other_uid, "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_snapshot") {
                if m == "deriv_snap_err" {
                    return json_resp(500, json!({"message": "snap err"}), None);
                }
                let mod_at = if m == "deriv_prim_drift" {
                    "2026-09-09T00:00:00.000Z"
                } else {
                    "2026-01-01T00:00:00.000Z"
                };
                let ssha = if m == "deriv_snap_drift" {
                    "c".repeat(64)
                } else {
                    "b".repeat(64)
                };
                let emb_at = if m == "deriv_verify_incomplete" {
                    Value::Null
                } else {
                    json!("2026-01-02T00:00:00.000Z")
                };
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_snapshot",
                        "schema_version": "dataset-derivative-snapshot.v1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                        "modified_at": mod_at, "json_sha256": "a".repeat(64), "json_ordered_sha256": "a".repeat(64),
                        "extracted_md_sha256": null, "embedding_ft_sha256": null, "embedding_ft_at": emb_at,
                        "snapshot_sha256": ssha
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_plan_guarded") {
                if m == "deriv_sub_err" {
                    return json_resp(500, json!({"message": "sub err"}), None);
                }
                let req_id = if m == "deriv_replay_mismatch" {
                    "req-other"
                } else {
                    "req-d-1"
                };
                let body_v: Value = serde_json::from_slice(_body.unwrap()).unwrap();
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_plan_guarded",
                        "schema_version": "dataset-derivative-rebuild-plan.v1",
                        "plan_sha256": body_v["p_plan"]["plan_sha256"],
                        "operation_id": body_v["p_plan"]["operation_id"],
                        "target_visibility": "owner_draft", "action_count": 1, "accepted_count": 1,
                        "idempotent_replay": false, "status": "queued", "summary_audit_id": "10",
                        "database_audit_id": "11", "plan_request_sha256": "a".repeat(64),
                        "request_id": req_id, "action_request_sha256": "b".repeat(64)
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_read") {
                if m == "deriv_status_err" {
                    return json_resp(500, json!({"message": "status err"}), None);
                }
                if m == "deriv_status_bad" {
                    return json_resp(200, json!({"ok": true}), None);
                }
                let req_val: Value = serde_json::from_slice(_body.unwrap()).unwrap();
                let (psha, opid) = adm_c.lock().unwrap().clone();
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_read",
                        "schema_version": "dataset-derivative-rebuild-status.v1",
                        "request_id": req_val["p_request_id"], "plan_sha256": psha,
                        "operation_id": opid, "action_id": "rd-1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000",
                        "status": "completed", "phase": "done", "fence_active": false,
                        "plan_request_sha256": "a".repeat(64), "action_request_sha256": "b".repeat(64),
                        "database_audit_id": "11", "summary_audit_id": "10",
                        "completed_snapshot_sha256": "d".repeat(64), "completed_at": "2026-01-02T00:00:00.000Z", "error": null
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_delete")
                || url.contains("cmd_dataset_save_draft")
                || url.contains("/functions/v1/app_dataset_delete")
            {
                if m == "disp_err_del" || m == "clear_del_err" {
                    *dp_c.lock().unwrap() = false;
                    return json_resp(500, json!({"message": "ambiguous timeout"}), None);
                }
                if m == "disp_err_keep" {
                    return json_resp(500, json!({"message": "ambiguous keep"}), None);
                }
                if m == "disp_ok_keep" || m == "disp_ok_rb_err" {
                    return json_resp(200, json!({"ok": true, "audit_id": "77"}), None);
                }
                if m == "clear_bad_payload" {
                    return json_resp(200, json!([1, 2]), None);
                }
                *dp_c.lock().unwrap() = false;
                return json_resp(200, json!({"ok": true, "audit_id": "77"}), None);
            }
            let is_exact = url.contains("&id=eq.") || url.contains("?id=eq.");
            if m == "acct_err" && !is_exact {
                return json_resp(500, json!({"message": "acct err"}), None);
            }
            if m == "clear_not_arr" {
                return json_resp(200, json!({}), Some("0-0/1"));
            }
            if m == "clear_bad_row" {
                return json_resp(200, json!([1]), Some("0-0/1"));
            }
            if m == "clear_bad_row_id" {
                return json_resp(200, json!([{"id": ""}]), Some("0-0/1"));
            }
            if m == "clear_rb_err" && !*dp_c.lock().unwrap() {
                return json_resp(500, json!({"message": "readback fail"}), None);
            }
            if (m == "clear_final_rb_err" || m == "clear_final_rb_rem") && !*dp_c.lock().unwrap() {
                let mut c = ec_c.lock().unwrap();
                *c += 1;
                if *c >= 3 {
                    if m == "clear_final_rb_err" {
                        return json_resp(500, json!({"message": "final readback fail"}), None);
                    }
                    if url.contains("/rest/v1/flows") {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z"}]),
                            Some("0-0/1"),
                        );
                    }
                }
            }
            if url.contains("/rest/v1/flows") {
                if is_exact {
                    let mut c = ec_c.lock().unwrap();
                    *c += 1;
                    if m == "rec_rb_err" || (m == "disp_ok_rb_err" && *c >= 2) {
                        return json_resp(500, json!({"message": "rb err"}), None);
                    }
                    if m == "jit_drift" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-09-09T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    if m == "rec_drifted" {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-08-08T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    if !*dp_c.lock().unwrap() {
                        return json_resp(200, json!([]), Some("*/0"));
                    }
                    if url.contains(flow2) {
                        return json_resp(
                            200,
                            json!([{"id": flow2, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f2_c, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    return json_resp(
                        200,
                        json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if m == "clear_non_draft" {
                    return json_resp(
                        200,
                        json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 100, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_c}]),
                        Some("0-0/1"),
                    );
                }
                if m == "deriv_verify_prot_drift" {
                    return json_resp(
                        200,
                        json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-09-09T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if !*dp_c.lock().unwrap() {
                    return json_resp(200, json!([]), Some("*/0"));
                }
                let mut rows = vec![
                    json!({"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}),
                ];
                if m == "two_flows" {
                    rows.push(json!({"id": flow2, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f2_c, "rule_verification": true}));
                }
                if m == "verify_extra_row" {
                    rows.push(json!({"id": other_uid, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_c, "rule_verification": true}));
                }
                let cr = format!("0-{}/{}", rows.len() - 1, rows.len());
                return json_resp(200, Value::Array(rows), Some(&cr));
            }
            if url.contains("/rest/v1/processes") {
                if (m == "clear_final_rb_rem" || m == "clear_del_err") && !*dp_c.lock().unwrap() {
                    return json_resp(200, json!([]), Some("*/0"));
                }
                if (m == "vis_proc_inbound" && !url.contains("user_id=eq."))
                    || m == "verify_deleted_ref"
                {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_ref_c, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if m == "verify_prot_drift" || m == "deriv_verify_prim_drift" {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-09-09T00:00:00.000Z", "json_ordered": p_clean_c, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if m == "clear_non_draft" {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 100, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_clean_c}]),
                        Some("0-0/1"),
                    );
                }
                return json_resp(
                    200,
                    json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_clean_c, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            json_resp(200, json!([]), Some("*/0"))
        }));

        let del_scope = dir.join("del-scope.json");
        fs::write(&del_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-p3", "operation": "delete",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "del-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []
            }]
        })).unwrap()).unwrap();
        let make_fresh_del_plan = |tag: &str| {
            *mode.lock().unwrap() = "ok".to_string();
            *del_present.lock().unwrap() = true;
            *exact_calls.lock().unwrap() = 0;
            let pdir = dir.join(format!("pdel-{tag}"));
            let plan = run_maintenance_plan(
                del_scope.to_str().unwrap(),
                "delete",
                pdir.to_str().unwrap(),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas,
            )
            .unwrap();
            let sha = plan["plan_sha256"].as_str().unwrap().to_string();
            (pdir, plan, sha)
        };

        // 1. Apply early & preflight errors
        let (p0, _, sha0) = make_fresh_del_plan("early");
        let pf0 = p0.join("maintenance-plan.json");
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                Some(0),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                true,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "wrong_uid".to_string();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "acct_err".to_string();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "ok".to_string();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                Some(2),
                Some("rel.json"),
                Some(&sha_a),
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "vis_proc_inbound".to_string();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "ok".to_string();
        fs::write(p0.join("apply-progress.jsonl"), "bad\n").unwrap();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(p0.join("apply-progress.jsonl")).unwrap();
        fs::write(p0.join("apply-execution-log.jsonl"), "bad\n").unwrap();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(p0.join("apply-execution-log.jsonl")).unwrap();
        fs::write(
            p0.join("approval-record.json"),
            serde_json::to_string(&json!({"plan_sha256": sha_a})).unwrap(),
        )
        .unwrap();
        assert!(
            run_maintenance_apply(
                pf0.to_str().unwrap(),
                &sha0,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        // 2. Parallel delete with valid global proof + EVERY recovery & worker branch
        let (pp_gp, plan_gp, sha_gp) = make_fresh_del_plan("gp");
        let ctx_tmp =
            resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &http, &tidas).unwrap();
        let gp_path = dir.join("valid-gp.json");
        let gp_txt = serde_json::to_string(&json!({
            "schema_version": "dataset-maintenance-global-inbound-proof.v1",
            "status": "PASS_GLOBAL_ALL_PROCESS_INBOUND_ZERO",
            "statement_kind": "SELECT", "source": "supabase_select_only_raw_sql",
            "process_scope": "all_process_rows_without_rls_restriction",
            "captured_at_utc": fresh_ts, "project_ref": ctx_tmp.project_ref, "actor_user_id": UID,
            "plan_sha256": sha_gp, "operation": "delete", "target_table": "flows", "target_count": 1,
            "target_binding_sha256": parallel_delete_target_binding_sha256(&plan_gp),
            "global_process_rows": 10, "global_exchange_rows": 20, "inbound_exchanges": 0,
            "old_flow_identities_with_inbound": 0, "process_identities_with_inbound": 0, "p0": 0, "p1": 0,
            "chunks": [{
                "index": 0, "start": 0, "end_exclusive": 1, "target_count": 1, "captured_at_utc": fresh_ts,
                "inbound_exchanges": 0, "old_flow_identities_with_inbound": 0, "process_identities_with_inbound": 0,
                "owner_draft_inbound": 0, "public_inbound": 0, "foreign_private_inbound": 0, "other_state_inbound": 0,
                "sql_sha256": sha_a
            }]
        })).unwrap();
        fs::write(&gp_path, &gp_txt).unwrap();
        let gp_sha = sha256_hex(gp_txt.as_bytes());
        let rep_gp = run_maintenance_apply(
            pp_gp.join("maintenance-plan.json").to_str().unwrap(),
            &sha_gp,
            EMAIL,
            None,
            Some(2),
            Some(gp_path.to_str().unwrap()),
            Some(&gp_sha),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(rep_gp["status"], "completed");

        for (tag, m, exp_st) in [
            ("jit", "jit_drift", "completed_with_failures"),
            ("derr_abs", "disp_err_del", "completed"),
            ("derr_keep", "disp_err_keep", "completed_with_unknowns"),
            ("dok_keep", "disp_ok_keep", "completed_with_unknowns"),
            ("dok_rberr", "disp_ok_rb_err", "completed_with_unknowns"),
        ] {
            let (pd, _, sh) = make_fresh_del_plan(tag);
            *exact_calls.lock().unwrap() = 0;
            *mode.lock().unwrap() = m.to_string();
            let rep = run_maintenance_apply(
                pd.join("maintenance-plan.json").to_str().unwrap(),
                &sh,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas,
            )
            .unwrap();
            assert_eq!(rep["status"], exp_st, "tag={tag}");
        }

        let seed_dispatched = |pdir: &Path, plan: &Value| {
            let a = &plan["actions"][0];
            let dsha = parallel_delete_desired_sha256(a);
            let ac = json!({"plan_sha256": plan["plan_sha256"], "operation_id": plan["operation_id"], "action_id": "del-1", "reason_code": "R", "source": AUDIT_SOURCE});
            let mk = |st: &str, cons: bool| {
                stable_json_text(&json!({
                    "schema_version": 1, "plan_sha256": plan["plan_sha256"], "operation_id": plan["operation_id"],
                    "action_id": "del-1", "attempt_key": format!("del-1@{dsha}"), "action": "delete",
                    "table": "flows", "id": FLOW_ID, "version": "01.00.000", "desired_sha256": dsha,
                    "before_sha256": a["before"]["row_sha256"], "actor": {"user_id": UID, "email": EMAIL},
                    "audit_context": ac, "recorded_at_utc": fresh_ts, "status": st,
                    "attempt_consumed": cons, "recovered": false, "audit_id": null,
                    "remote_result_sha256": null, "readback_sha256": null, "error": null
                }))
            };
            fs::write(
                pdir.join("apply-execution-log.jsonl"),
                format!("{}\n{}\n", mk("PREPARED", false), mk("DISPATCHED", true)),
            )
            .unwrap();
        };
        for (tag, m, present, exp_st) in [
            ("rec_err", "rec_rb_err", true, "completed_with_unknowns"),
            ("rec_abs", "ok", false, "completed"),
            ("rec_exact", "ok", true, "completed_with_unknowns"),
            ("rec_drift", "rec_drifted", true, "completed_with_unknowns"),
        ] {
            let (pd, pl, sh) = make_fresh_del_plan(tag);
            seed_dispatched(&pd, &pl);
            *mode.lock().unwrap() = m.to_string();
            *del_present.lock().unwrap() = present;
            let rep = run_maintenance_apply(
                pd.join("maintenance-plan.json").to_str().unwrap(),
                &sh,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas,
            )
            .unwrap();
            assert_eq!(rep["status"], exp_st, "tag={tag}");
        }
        // Parallel worker fatal log-write error
        let (pd_fat, _, sh_fat) = make_fresh_del_plan("fatal-log");
        let elf_c = pd_fat.join("apply-execution-log.jsonl");
        let f1_fat = fdoc1.clone();
        let p_clean_fat = pdoc_clean.clone();
        let fatal_http = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                    None,
                );
            }
            if url.contains("/rest/v1/flows") {
                if url.contains("&id=eq.") {
                    let _ = fs::create_dir_all(&elf_c);
                }
                return json_resp(
                    200,
                    json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_fat, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            if url.contains("/rest/v1/processes") {
                return json_resp(
                    200,
                    json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_clean_fat, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            json_resp(200, json!([]), Some("*/0"))
        }));
        assert!(
            run_maintenance_apply(
                pd_fat.join("maintenance-plan.json").to_str().unwrap(),
                &sh_fat,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &fatal_http,
                &tidas
            )
            .is_err()
        );

        // 3. Sequential apply mid-run failure leaving 2nd action pending
        *mode.lock().unwrap() = "two_flows".to_string();
        *del_present.lock().unwrap() = true;
        let two_scope = dir.join("two-scope.json");
        fs::write(&two_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-2", "operation": "repair-references",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [
                {"action_id": "del-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []},
                {"action_id": "del-2", "action": "delete", "table": "flows", "id": flow2, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}
            ]
        })).unwrap()).unwrap();
        let two_dir = dir.join("two-plan");
        let two_plan = run_maintenance_plan(
            two_scope.to_str().unwrap(),
            "repair-references",
            two_dir.to_str().unwrap(),
            None,
            None,
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        let two_sha = two_plan["plan_sha256"].as_str().unwrap().to_string();
        let seq_fail_http = FnHttp(Box::new({
            let f1_s = fdoc1.clone();
            let f2_s = fdoc2.clone();
            let pc_s = pdoc_clean.clone();
            move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                if url.contains("cmd_dataset_delete") {
                    return json_resp(500, json!({"message": "rpc boom"}), None);
                }
                if url.contains("/rest/v1/flows") {
                    if url.contains(FLOW_ID) {
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_s, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    return json_resp(
                        200,
                        json!([
                            {"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f1_s, "rule_verification": true},
                            {"id": flow2, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f2_s, "rule_verification": true}
                        ]),
                        Some("0-1/2"),
                    );
                }
                if url.contains("/rest/v1/processes") {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": pc_s, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                json_resp(200, json!([]), Some("*/0"))
            }
        }));
        let seq_fail_rep = run_maintenance_apply(
            two_dir.join("maintenance-plan.json").to_str().unwrap(),
            &two_sha,
            EMAIL,
            None,
            None,
            None,
            None,
            NOW_MS,
            &dir,
            &env,
            false,
            &seq_fail_http,
            &tidas,
        )
        .unwrap();
        assert_eq!(seq_fail_rep["status"], "completed_with_failures");

        // 4. Rebuild-derivatives apply errors + verify failure branches
        *mode.lock().unwrap() = "ok".to_string();
        *del_present.lock().unwrap() = true;
        let d_scope = dir.join("d-scope-p3.json");
        fs::write(&d_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-dp3", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [{
                "action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000",
                "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r",
                "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS
            }]
        })).unwrap()).unwrap();
        let make_d_plan = |tag: &str| {
            *mode.lock().unwrap() = "ok".to_string();
            let pd = dir.join(format!("dp3-{tag}"));
            let pl = run_maintenance_plan(
                d_scope.to_str().unwrap(),
                "rebuild-derivatives",
                pd.to_str().unwrap(),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas,
            )
            .unwrap();
            let sh = pl["plan_sha256"].as_str().unwrap().to_string();
            (pd, pl, sh)
        };
        let (dd1, dpl1, dsh1) = make_d_plan("errs");
        let dpf1 = dd1.join("maintenance-plan.json");
        fs::write(dd1.join("derivative-submit-progress.jsonl"), "{}\n").unwrap();
        assert!(
            run_maintenance_apply(
                dpf1.to_str().unwrap(),
                &dsh1,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::write(
            dd1.join("derivative-submit-progress.jsonl"),
            format!("{}\n", json!({"proof": {"status": "bad"}})),
        )
        .unwrap();
        assert!(
            run_maintenance_apply(
                dpf1.to_str().unwrap(),
                &dsh1,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let good_d_proof = json!({
            "schema_version": "dataset-derivative-rebuild-plan.v1",
            "plan_sha256": dsh1, "operation_id": dpl1["operation_id"], "target_visibility": "owner_draft",
            "action_count": 1, "accepted_count": 1, "idempotent_replay": false, "status": "queued",
            "summary_audit_id": "10", "database_audit_id": "11",
            "plan_request_sha256": sha_a, "request_id": "req-d-1", "action_request_sha256": sha_b
        });
        fs::write(
            dd1.join("derivative-submit-progress.jsonl"),
            format!("{}\n", json!({"schema_version": 2, "proof": good_d_proof})),
        )
        .unwrap();
        assert!(
            run_maintenance_apply(
                dpf1.to_str().unwrap(),
                &dsh1,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let mut proof2 = good_d_proof.clone();
        proof2["request_id"] = json!("req-d-2");
        let mk_d_prog = |pr: &Value| {
            stable_json_text(&json!({
                "schema_version": 1, "plan_sha256": dsh1, "operation_id": dpl1["operation_id"],
                "action_id": "rd-1", "target_mode": "owner_draft", "actor": {"user_id": UID, "email": EMAIL},
                "started_at_utc": fresh_ts, "ended_at_utc": fresh_ts, "result": "accepted", "proof": pr
            }))
        };
        fs::write(
            dd1.join("derivative-submit-progress.jsonl"),
            format!("{}\n{}\n", mk_d_prog(&good_d_proof), mk_d_prog(&proof2)),
        )
        .unwrap();
        assert!(
            run_maintenance_apply(
                dpf1.to_str().unwrap(),
                &dsh1,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(dd1.join("derivative-submit-progress.jsonl")).unwrap();
        fs::write(dd1.join("derivative-admission-attempt.json"), "{}\n").unwrap();
        assert!(
            run_maintenance_apply(
                dpf1.to_str().unwrap(),
                &dsh1,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(dd1.join("derivative-admission-attempt.json")).unwrap();
        for m in [
            "deriv_snap_err",
            "deriv_prim_drift",
            "deriv_snap_drift",
            "deriv_sub_err",
        ] {
            let (ddx, _, dshx) = make_d_plan(m);
            *mode.lock().unwrap() = m.to_string();
            assert!(
                run_maintenance_apply(
                    ddx.join("maintenance-plan.json").to_str().unwrap(),
                    &dshx,
                    EMAIL,
                    None,
                    None,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err(),
                "m={m}"
            );
        }
        let (dd_rep, dpl_rep, dsh_rep) = make_d_plan("replay");
        *active_d_meta.lock().unwrap() = (
            dsh_rep.clone(),
            dpl_rep["operation_id"].as_str().unwrap().to_string(),
        );
        let dpf_rep = dd_rep.join("maintenance-plan.json");
        assert!(
            run_maintenance_apply(
                dpf_rep.to_str().unwrap(),
                &dsh_rep,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_ok()
        );
        *mode.lock().unwrap() = "deriv_replay_mismatch".to_string();
        assert!(
            run_maintenance_apply(
                dpf_rep.to_str().unwrap(),
                &dsh_rep,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        // 5. Verify errors & failure reports (both derivative and sequential!)
        assert!(
            run_maintenance_verify(
                dir.join("no-plan.json").to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                Some(0),
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                Some(0),
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                true,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "wrong_uid".to_string();
        assert!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *mode.lock().unwrap() = "acct_err".to_string();
        assert!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        fs::write(dd_rep.join("approval-record.json"), "{}").unwrap();
        fs::write(dd_rep.join("commit-report.json"), "{}").unwrap();
        *mode.lock().unwrap() = "deriv_verify_incomplete".to_string();
        let dv1 = run_maintenance_verify(
            dpf_rep.to_str().unwrap(),
            Some(dir.join("v-out-d1").to_str().unwrap()),
            None,
            None,
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(dv1["status"], "failed");
        *mode.lock().unwrap() = "deriv_verify_prot_drift".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "deriv_status_err".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "deriv_status_bad".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "deriv_snap_err".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "deriv_prim_drift".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "deriv_verify_prim_drift".to_string();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        *mode.lock().unwrap() = "verify_extra_row".to_string();
        fs::remove_file(dd_rep.join("approval-record.json")).unwrap();
        fs::remove_file(dd_rep.join("commit-report.json")).unwrap();
        let mut gp_rep1 = good_d_proof.clone();
        gp_rep1["plan_sha256"] = json!(dsh_rep);
        gp_rep1["operation_id"] = dpl_rep["operation_id"].clone();
        let mut gp_rep2 = gp_rep1.clone();
        gp_rep2["request_id"] = json!("req-d-2");
        let mk_d_prog_rep = |pr: &Value| {
            stable_json_text(&json!({
                "schema_version": 1, "plan_sha256": dsh_rep, "operation_id": dpl_rep["operation_id"],
                "action_id": "rd-1", "target_mode": "owner_draft", "actor": {"user_id": UID, "email": EMAIL},
                "started_at_utc": fresh_ts, "ended_at_utc": fresh_ts, "result": "accepted", "proof": pr
            }))
        };
        fs::write(
            dd_rep.join("derivative-submit-progress.jsonl"),
            format!(
                "123\n{}\n{}\n",
                mk_d_prog_rep(&gp_rep1),
                mk_d_prog_rep(&gp_rep2)
            ),
        )
        .unwrap();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        fs::write(dd_rep.join("derivative-submit-progress.jsonl"), "").unwrap();
        assert_eq!(
            run_maintenance_verify(
                dpf_rep.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );

        let dp_u = dir.join("dp-u.json");
        fs::write(&dp_u, serde_json::to_string(&fdoc1_upd).unwrap()).unwrap();
        let sd_scope = dir.join("sd-v-scope.json");
        fs::write(&sd_scope, serde_json::to_string(&json!({
            "schema_version": 1, "task_id": "t-sdv", "operation": "repair-references",
            "account": {"user_id": UID, "email": EMAIL},
            "actions": [
                {"action_id": "sd-1", "action": "save_draft", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "desired_payload_path": "dp-u.json"},
                {"action_id": "del-2", "action": "delete", "table": "flows", "id": flow2, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}
            ]
        })).unwrap()).unwrap();
        *mode.lock().unwrap() = "two_flows".to_string();
        *del_present.lock().unwrap() = true;
        let sdv_dir = dir.join("sdv-plan");
        let sdv_plan = run_maintenance_plan(
            sd_scope.to_str().unwrap(),
            "repair-references",
            sdv_dir.to_str().unwrap(),
            None,
            None,
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        let sdv_pf = sdv_dir.join("maintenance-plan.json");
        *mode.lock().unwrap() = "verify_prot_drift".to_string();
        assert_eq!(
            run_maintenance_verify(
                sdv_pf.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        fs::write(sdv_dir.join("approval-record.json"), "{}").unwrap();
        fs::write(sdv_dir.join("commit-report.json"), "{}").unwrap();
        let ac_s = json!({"plan_sha256": sdv_plan["plan_sha256"], "operation_id": sdv_plan["operation_id"], "action_id": "sd-1", "reason_code": "R", "source": AUDIT_SOURCE});
        let mk_sp = |res: &str, rem: Value, after: Value, err: Value| {
            stable_json_text(&json!({
                "schema_version": 1, "plan_sha256": sdv_plan["plan_sha256"], "operation_id": sdv_plan["operation_id"],
                "action_id": "sd-1", "action": "save_draft", "table": "flows", "id": FLOW_ID, "version": "01.00.000",
                "reason_code": "R", "before_sha256": sdv_plan["actions"][0]["before"]["row_sha256"],
                "audit_context": ac_s, "actor": {"user_id": UID, "email": EMAIL},
                "rollback": sdv_plan["actions"][0]["rollback"],
                "started_at_utc": fresh_ts, "ended_at_utc": fresh_ts, "result": res,
                "remote_result_sha256": rem, "after_sha256": after, "error": err
            }))
        };
        fs::write(
            sdv_dir.join("apply-progress.jsonl"),
            format!(
                "123\n{}\n{}\n{}\n{}\n",
                mk_sp("bogus", Value::Null, Value::Null, Value::Null),
                mk_sp("failed", Value::Null, Value::Null, json!("boom")),
                mk_sp("success", json!(sha_a), json!(sha_b), Value::Null),
                mk_sp("success", json!(sha_a), json!(sha_b), Value::Null),
            ),
        )
        .unwrap();
        *mode.lock().unwrap() = "verify_extra_row".to_string();
        assert_eq!(
            run_maintenance_verify(
                sdv_pf.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );
        let (p_ref_v, _, _) = make_fresh_del_plan("ref-verify");
        *mode.lock().unwrap() = "verify_deleted_ref".to_string();
        assert_eq!(
            run_maintenance_verify(
                p_ref_v.join("maintenance-plan.json").to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "failed"
        );

        // 6. clear-account edge errors + CLI entrypoints
        *mode.lock().unwrap() = "ok".to_string();
        *del_present.lock().unwrap() = true;
        assert!(
            run_maintenance_clear_account(
                None,
                None,
                None,
                None,
                true,
                Some("wrong@example.com"),
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        for m in [
            "clear_not_arr",
            "clear_bad_row",
            "clear_bad_row_id",
            "acct_err",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert!(
                run_maintenance_clear_account(
                    None, None, None, None, false, None, NOW_MS, &dir, &env, false, &http, &tidas
                )
                .is_err(),
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "clear_non_draft".to_string();
        let ca_nd = run_maintenance_clear_account(
            None,
            None,
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_nd["status"], "completed_with_failures");
        *mode.lock().unwrap() = "clear_bad_payload".to_string();
        let ca_bp = run_maintenance_clear_account(
            None,
            Some(vec![0]),
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_bp["status"], "completed_with_failures");
        *mode.lock().unwrap() = "clear_del_err".to_string();
        *del_present.lock().unwrap() = true;
        let ca_de = run_maintenance_clear_account(
            None,
            Some(vec![0]),
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_de["status"], "completed_with_failures");
        *mode.lock().unwrap() = "clear_rb_err".to_string();
        *del_present.lock().unwrap() = true;
        let ca_rb = run_maintenance_clear_account(
            None,
            Some(vec![0]),
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_rb["status"], "completed_with_failures");
        *mode.lock().unwrap() = "clear_final_rb_err".to_string();
        *del_present.lock().unwrap() = true;
        *exact_calls.lock().unwrap() = 0;
        let ca_frb = run_maintenance_clear_account(
            None,
            Some(vec![0]),
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_frb["status"], "completed_with_failures");
        *mode.lock().unwrap() = "clear_final_rb_rem".to_string();
        *del_present.lock().unwrap() = true;
        *exact_calls.lock().unwrap() = 0;
        let ca_frem = run_maintenance_clear_account(
            None,
            Some(vec![0]),
            None,
            None,
            true,
            Some(EMAIL),
            NOW_MS,
            &dir,
            &env,
            false,
            &http,
            &tidas,
        )
        .unwrap();
        assert_eq!(ca_frem["status"], "completed_with_failures");
        // Clear-account empty state_codes vec
        *mode.lock().unwrap() = "ok".to_string();
        *del_present.lock().unwrap() = false;
        assert_eq!(
            run_maintenance_clear_account(
                None,
                Some(vec![]),
                None,
                None,
                false,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "planned_account_clear"
        );

        let err_with_next = legacy_error_result(
            &AppError::cli("E", "msg", 1),
            false,
            Some(vec![NextAction {
                description: "d".to_string(),
                command: "c".to_string(),
            }]),
        );
        assert_eq!(err_with_next.exit_code, 1);
        assert!(err_with_next.stdout.is_empty());
        *mode.lock().unwrap() = "verify_deleted_ref".to_string();
        *del_present.lock().unwrap() = true;
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&[
                    "plan",
                    &format!("--scope={}", del_scope.to_str().unwrap()),
                    "--operation=delete",
                    &format!("--out-dir={}", dir.join("cli-blk").to_str().unwrap()),
                    "--page-size=50",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&[
                    "verify",
                    "--plan",
                    sdv_pf.to_str().unwrap(),
                    "--page-size=50",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            1
        );
        // CLI apply completed_with_failures -> exit 1
        let (pd_cli_fail, _, sh_cli_fail) = make_fresh_del_plan("cli-fail");
        *mode.lock().unwrap() = "jit_drift".to_string();
        assert_eq!(
            run_dataset_maintenance_command_at(
                &s_args(&[
                    "apply",
                    "--plan",
                    pd_cli_fail.join("maintenance-plan.json").to_str().unwrap(),
                    "--commit",
                    "--approve-plan",
                    &sh_cli_fail,
                    "--confirm",
                    EMAIL,
                    "--max-parallel",
                    "2",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                NOW_MS,
                &http,
                &tidas,
            )
            .exit_code,
            1
        );
        for cli_bad in [
            vec![
                "plan",
                "--scope",
                "s",
                "--operation",
                "repair-references",
                "--out-dir",
                "o",
                "--page-size",
                "abc",
            ],
            vec![
                "plan",
                "--scope",
                "s",
                "--operation",
                "repair-references",
                "--out-dir",
                "o",
                "--timeout-ms",
                "abc",
            ],
            vec![
                "plan",
                "--scope",
                "missing.json",
                "--operation",
                "repair-references",
                "--out-dir",
                "o",
            ],
            vec!["apply", "--bad"],
            vec![
                "apply",
                "--plan",
                "p",
                "--commit",
                "--approve-plan",
                &sha_a,
                "--confirm",
                EMAIL,
                "--timeout-ms",
                "abc",
            ],
            vec![
                "apply",
                "--plan",
                "missing.json",
                "--commit",
                "--approve-plan",
                &sha_a,
                "--confirm",
                EMAIL,
            ],
            vec!["verify", "--bad"],
            vec!["verify", "--plan", "p", "--page-size", "abc"],
            vec!["verify", "--plan", "p", "--timeout-ms", "abc"],
            vec!["verify", "--plan", "missing.json"],
            vec!["clear-account", "--bad"],
            vec!["clear-account", "--page-size", "abc"],
            vec!["clear-account", "--timeout-ms", "abc"],
            vec!["clear-account", "--state-code", "bad"],
        ] {
            assert_ne!(
                run_dataset_maintenance_command_at(
                    &s_args(&cli_bad),
                    &dir,
                    &env,
                    false,
                    false,
                    NOW_MS,
                    &http,
                    &tidas
                )
                .exit_code,
                0,
                "cli_bad={cli_bad:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_pass4_final_100_percent_edges() {
        let dir = mk_dir("pass4");
        let env = base_env(&dir);
        let sha_a = "a".repeat(64);
        let fresh_ts =
            format_utc_iso8601(UNIX_EPOCH + std::time::Duration::from_millis(NOW_MS as u64));
        let fdoc = flow_doc(FLOW_ID, "01.00.000", "F1");
        let fdoc_upd = flow_doc(FLOW_ID, "01.00.000", "F1 Upd");
        let pdoc_clean = proc_doc(PROC_ID, "01.00.000", None);
        let pdoc_upd = proc_doc(PROC_ID, "01.00.000", Some(FLOW_ID));

        let tidas_mode = Arc::new(Mutex::new("ok".to_string()));
        let tidas = MockTidas(tidas_mode.clone());
        let hmode = Arc::new(Mutex::new("ok".to_string()));
        let hm_c = hmode.clone();
        let exact_n = Arc::new(Mutex::new(0usize));
        let en_c = exact_n.clone();
        let f_c = fdoc.clone();
        let p_c = pdoc_clean.clone();
        let http = FnHttp(Box::new(move |_, url, _, _body| {
            let m = hm_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_snapshot") {
                if m == "d_snap_bad" {
                    return json_resp(200, json!({"ok": true}), None);
                }
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_snapshot",
                        "schema_version": "dataset-derivative-snapshot.v1",
                        "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0,
                        "modified_at": "2026-01-01T00:00:00.000Z",
                        "json_sha256": "a".repeat(64), "json_ordered_sha256": "a".repeat(64),
                        "extracted_md_sha256": null, "embedding_ft_sha256": null, "embedding_ft_at": null,
                        "snapshot_sha256": "b".repeat(64)
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_derivative_rebuild_plan_guarded") {
                if m == "d_sub_bad" {
                    return json_resp(200, json!({"ok": true}), None);
                }
                let bv: Value = serde_json::from_slice(_body.unwrap()).unwrap();
                return json_resp(
                    200,
                    json!({
                        "ok": true, "command": "cmd_dataset_derivative_rebuild_plan_guarded",
                        "schema_version": "dataset-derivative-rebuild-plan.v1",
                        "plan_sha256": bv["p_plan"]["plan_sha256"], "operation_id": bv["p_plan"]["operation_id"],
                        "target_visibility": "owner_draft", "action_count": 1, "accepted_count": 1,
                        "idempotent_replay": false, "status": "queued", "summary_audit_id": "10",
                        "database_audit_id": "11", "plan_request_sha256": "a".repeat(64),
                        "request_id": "req-p4", "action_request_sha256": "b".repeat(64)
                    }),
                    None,
                );
            }
            if url.contains("cmd_dataset_save_draft") || url.contains("cmd_dataset_delete") {
                return json_resp(200, json!({"ok": true}), None);
            }
            if m == "vis_proc_err"
                && url.contains("/rest/v1/processes")
                && !url.contains("user_id=eq.")
            {
                return json_resp(500, json!({"message": "vis err"}), None);
            }
            let is_exact = url.contains("&id=eq.") || url.contains("?id=eq.");
            if is_exact {
                let mut n = en_c.lock().unwrap();
                *n += 1;
                if m == "exact_2nd_err" && *n >= 2 {
                    return json_resp(500, json!({"message": "rb fail"}), None);
                }
                if m == "exact_err" {
                    return json_resp(500, json!({"message": "exact err"}), None);
                }
                if m == "exact_empty" {
                    return json_resp(200, json!([]), Some("*/0"));
                }
            }
            if url.contains("/rest/v1/flows") {
                return json_resp(
                    200,
                    json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f_c, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            if url.contains("/rest/v1/processes") {
                return json_resp(
                    200,
                    json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_c, "rule_verification": true}]),
                    Some("0-0/1"),
                );
            }
            json_resp(200, json!([]), Some("*/0"))
        }));

        // 1. Create ready flow save_draft plan, ready process save_draft plan, ready redo-import plan, ready delete plan, ready derivative plan
        let dp_f = dir.join("dp-f.json");
        fs::write(&dp_f, serde_json::to_string(&fdoc_upd).unwrap()).unwrap();
        let dp_p = dir.join("dp-p.json");
        fs::write(&dp_p, serde_json::to_string(&pdoc_upd).unwrap()).unwrap();
        let mk_p = |tag: &str, op: &str, scope_v: Value| {
            let sp = dir.join(format!("sc-{tag}.json"));
            fs::write(&sp, serde_json::to_string(&scope_v).unwrap()).unwrap();
            let pd = dir.join(format!("pl-{tag}"));
            let pl = run_maintenance_plan(
                sp.to_str().unwrap(),
                op,
                pd.to_str().unwrap(),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas,
            )
            .unwrap();
            let sh = pl["plan_sha256"].as_str().unwrap().to_string();
            (pd, pl, sh)
        };
        let (f_dir, f_plan, f_sha) = mk_p(
            "f",
            "repair-references",
            json!({
                "schema_version": 1, "task_id": "tf", "operation": "repair-references", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "sf-1", "action": "save_draft", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "desired_payload_path": "dp-f.json"}]
            }),
        );
        let (p_dir, p_plan, _) = mk_p(
            "p",
            "repair-references",
            json!({
                "schema_version": 1, "task_id": "tp", "operation": "repair-references", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "sp-1", "action": "save_draft", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "desired_payload_path": "dp-p.json"}]
            }),
        );
        let (r_dir, _, r_sha) = mk_p(
            "r",
            "redo-import",
            json!({
                "schema_version": 1, "task_id": "tr", "operation": "redo-import", "source_import_run_id": "run-1",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dr-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        let (d_dir, _, d_sha) = mk_p(
            "d",
            "rebuild-derivatives",
            json!({
                "schema_version": 1, "task_id": "td", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS}]
            }),
        );
        let (par_dir, par_plan, par_sha) = mk_p(
            "par",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tpar", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );

        // 2. Cover assert_apply_preconditions & execute_sequential_action missing desired payload, bad flow ref prop, bad process flow name, readback fetch_exact_rows errors
        let ctx = resolve_remote_context(&dir, &env, false, 10_000, NOW_MS, &http, &tidas).unwrap();
        let f_row = RemoteRow {
            table: "flows".to_string(),
            id: FLOW_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            json_ordered: Some(fdoc.clone()),
            model_id: None,
            rule_verification: Some(true),
        };
        let p_row = RemoteRow {
            table: "processes".to_string(),
            id: PROC_ID.to_string(),
            version: "01.00.000".to_string(),
            user_id: Some(UID.to_string()),
            state_code: Some(0),
            modified_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            json_ordered: Some(pdoc_clean.clone()),
            model_id: None,
            rule_verification: Some(true),
        };
        let empty_prog = ProgressState {
            successes: BTreeMap::new(),
            latest_failures: BTreeMap::new(),
        };
        let empty_set = BTreeSet::new();
        let mut f_succ_map = BTreeMap::new();
        f_succ_map.insert("sf-1".to_string(), json!({}));
        let f_succ = ProgressState {
            successes: f_succ_map,
            latest_failures: BTreeMap::new(),
        };
        // Missing desired payload file (hits L3699, L3721, L3742, L3840)
        let empty_plan_dir = dir.join("empty-pdir");
        fs::create_dir_all(&empty_plan_dir).unwrap();
        assert!(
            assert_apply_preconditions(
                &f_plan,
                &empty_plan_dir,
                &[f_row.clone(), p_row.clone()],
                &f_succ,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        assert!(
            assert_apply_preconditions(
                &f_plan,
                &empty_plan_dir,
                &[f_row.clone(), p_row.clone()],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        assert!(
            execute_sequential_action(&f_plan["actions"][0], &f_plan, &empty_plan_dir, &ctx)
                .is_err()
        );
        // L3742: desired payload missing only at projected closure step (tamper plan with a bogus path? No, remove file mid-way? Even simpler: assert_apply_preconditions with f_succ where row matches? Wait: for L3742, the loop at L3739 ONLY loads desired payload when !successes.contains_key(aid) — wait if !successes, L3721 ALREADY loaded it! So L3742's Err is unreachable unless removed concurrently! We'll check!)
        // Bad flow ref property in tampered desired payload (matches updated plan sha256)
        let mut bad_f = fdoc_upd.clone();
        bad_f["flowDataSet"]["flowInformation"]["quantitativeReference"]["referenceToReferenceFlowProperty"] =
            json!("99");
        let bad_f_dir = dir.join("bad-f-pdir");
        fs::create_dir_all(bad_f_dir.join("payloads")).unwrap();
        fs::write(
            bad_f_dir.join("payloads/sf-1.json"),
            serde_json::to_string(&bad_f).unwrap(),
        )
        .unwrap();
        let mut bad_f_plan = f_plan.clone();
        bad_f_plan["actions"][0]["desired_payload"]["sha256"] = json!(sha256_json(&bad_f));
        assert!(
            assert_apply_preconditions(
                &bad_f_plan,
                &bad_f_dir,
                &[f_row.clone(), p_row.clone()],
                &empty_prog,
                &empty_set,
                &ctx
            )
            .is_err()
        );
        assert!(
            execute_sequential_action(&bad_f_plan["actions"][0], &bad_f_plan, &bad_f_dir, &ctx)
                .is_err()
        );
        // Process save_draft with bad_proc_flow (hits L3854!)
        *tidas_mode.lock().unwrap() = "bad_proc_flow".to_string();
        assert!(execute_sequential_action(&p_plan["actions"][0], &p_plan, &p_dir, &ctx).is_err());
        *tidas_mode.lock().unwrap() = "ok".to_string();
        // Readback fetch_exact_rows error on save_draft (L3868) and delete (L3898)
        *hmode.lock().unwrap() = "exact_2nd_err".to_string();
        *exact_n.lock().unwrap() = 0;
        assert!(execute_sequential_action(&f_plan["actions"][0], &f_plan, &f_dir, &ctx).is_err());
        *exact_n.lock().unwrap() = 0;
        assert!(
            execute_sequential_action(&par_plan["actions"][0], &par_plan, &par_dir, &ctx).is_err()
        );
        *hmode.lock().unwrap() = "ok".to_string();

        // 3. Invalid plan JSON in apply (L3927) and verify (L5000)
        let bad_plan_f = dir.join("bad-plan.json");
        fs::write(&bad_plan_f, "{}").unwrap();
        assert!(
            run_maintenance_apply(
                bad_plan_f.to_str().unwrap(),
                &sha_a,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        assert!(
            run_maintenance_verify(
                bad_plan_f.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        // 4. Apply edge errors: derivative progress is dir (L4000), vis_proc_err (L4088), preconditions fail in apply (L4099),
        //    inbound-barrier immutable conflict (L4134/4154), approval-record corrupt JSON (L4159), redo-import ready (L4180),
        //    attempt_file corrupt JSON (L4210), d_snap_bad (L4254), d_sub_bad (L4318), commit-report conflict (L4388/4806/4910)
        let d_pf = d_dir.join("maintenance-plan.json");
        fs::create_dir_all(d_dir.join("derivative-submit-progress.jsonl")).unwrap();
        assert!(
            run_maintenance_apply(
                d_pf.to_str().unwrap(),
                &d_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_dir(d_dir.join("derivative-submit-progress.jsonl")).unwrap();
        fs::write(d_dir.join("derivative-admission-attempt.json"), "not-json").unwrap();
        assert!(
            run_maintenance_apply(
                d_pf.to_str().unwrap(),
                &d_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(d_dir.join("derivative-admission-attempt.json")).unwrap();
        *hmode.lock().unwrap() = "d_snap_bad".to_string();
        assert!(
            run_maintenance_apply(
                d_pf.to_str().unwrap(),
                &d_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *hmode.lock().unwrap() = "d_sub_bad".to_string();
        assert!(
            run_maintenance_apply(
                d_pf.to_str().unwrap(),
                &d_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *hmode.lock().unwrap() = "ok".to_string();
        // Derivative commit-report attempt conflict (L4386) + broken symlink approval/attempt (L4200/L4293)
        #[cfg(unix)]
        {
            let (d2_dir, _, d2_sha) = mk_p(
                "d2",
                "rebuild-derivatives",
                json!({
                    "schema_version": 1, "task_id": "td2", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
                    "account": {"user_id": UID, "email": EMAIL},
                    "actions": [{"action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS}]
                }),
            );
            let _ = std::os::unix::fs::symlink(
                dir.join("no-target"),
                d2_dir.join("commit-report.attempt-0001.json"),
            );
            assert!(
                run_maintenance_apply(
                    d2_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &d2_sha,
                    EMAIL,
                    None,
                    None,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );

            let (d3_dir, _, d3_sha) = mk_p(
                "d3",
                "rebuild-derivatives",
                json!({
                    "schema_version": 1, "task_id": "td3", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
                    "account": {"user_id": UID, "email": EMAIL},
                    "actions": [{"action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS}]
                }),
            );
            let _ = std::os::unix::fs::symlink(
                dir.join("no-target"),
                d3_dir.join("approval-record.json"),
            );
            assert!(
                run_maintenance_apply(
                    d3_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &d3_sha,
                    EMAIL,
                    None,
                    None,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
            let _ = fs::remove_file(d3_dir.join("approval-record.json"));
            let _ = std::os::unix::fs::symlink(
                dir.join("no-target"),
                d3_dir.join("derivative-admission-attempt.json"),
            );
            assert!(
                run_maintenance_apply(
                    d3_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &d3_sha,
                    EMAIL,
                    None,
                    None,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
        }
        // Derivative progress append fail (L4342): sabotage derivative-submit-progress.jsonl during plan_guarded RPC!
        let (d4_dir, _, d4_sha) = mk_p(
            "d4",
            "rebuild-derivatives",
            json!({
                "schema_version": 1, "task_id": "td4", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS}]
            }),
        );
        let d4_prog = d4_dir.join("derivative-submit-progress.jsonl");
        let d4_http = FnHttp(Box::new({
            let dp = d4_prog.clone();
            let f_c2 = fdoc.clone();
            let p_c2 = pdoc_clean.clone();
            move |_, url, _, body| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                if url.contains("cmd_dataset_derivative_rebuild_snapshot") {
                    return json_resp(
                        200,
                        json!({"ok": true, "command": "cmd_dataset_derivative_rebuild_snapshot", "schema_version": "dataset-derivative-snapshot.v1", "table": "processes", "id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_sha256": "a".repeat(64), "json_ordered_sha256": "a".repeat(64), "extracted_md_sha256": null, "embedding_ft_sha256": null, "embedding_ft_at": null, "snapshot_sha256": "b".repeat(64)}),
                        None,
                    );
                }
                if url.contains("cmd_dataset_derivative_rebuild_plan_guarded") {
                    let _ = fs::create_dir_all(&dp);
                    let bv: Value = serde_json::from_slice(body.unwrap()).unwrap();
                    return json_resp(
                        200,
                        json!({"ok": true, "command": "cmd_dataset_derivative_rebuild_plan_guarded", "schema_version": "dataset-derivative-rebuild-plan.v1", "plan_sha256": bv["p_plan"]["plan_sha256"], "operation_id": bv["p_plan"]["operation_id"], "target_visibility": "owner_draft", "action_count": 1, "accepted_count": 1, "idempotent_replay": false, "status": "queued", "summary_audit_id": "10", "database_audit_id": "11", "plan_request_sha256": "a".repeat(64), "request_id": "req-p4", "action_request_sha256": "b".repeat(64)}),
                        None,
                    );
                }
                if url.contains("/rest/v1/flows") {
                    return json_resp(
                        200,
                        json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": f_c2, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if url.contains("/rest/v1/processes") {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": p_c2, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                json_resp(200, json!([]), Some("*/0"))
            }
        }));
        assert!(
            run_maintenance_apply(
                d4_dir.join("maintenance-plan.json").to_str().unwrap(),
                &d4_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &d4_http,
                &tidas
            )
            .is_err()
        );

        // Parallel apply: vis_proc_err (L4088), inbound-barrier conflict (L4134 with global proof & L4154 with visible scan),
        //                 prior UNKNOWN recovery (L4530 & L4594), prior COMMITTED without progress (L4547),
        //                 parallel progress write fail (L4466), parallel commit-report conflict (L4806)
        *hmode.lock().unwrap() = "vis_proc_err".to_string();
        assert!(
            run_maintenance_apply(
                par_dir.join("maintenance-plan.json").to_str().unwrap(),
                &par_sha,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *hmode.lock().unwrap() = "ok".to_string();
        // Inbound barrier conflicts (both global proof path L4132 & visible scan path L4152)
        #[cfg(unix)]
        {
            let ib_link = par_dir.join("parallel-delete-inbound-barrier.attempt-0001.json");
            let _ = std::os::unix::fs::symlink(dir.join("no-target"), &ib_link);
            assert!(
                run_maintenance_apply(
                    par_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &par_sha,
                    EMAIL,
                    None,
                    Some(2),
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
            let gp_p4 = dir.join("gp-p4.json");
            let gp_txt4 = serde_json::to_string(&json!({
                "schema_version": "dataset-maintenance-global-inbound-proof.v1",
                "status": "PASS_GLOBAL_ALL_PROCESS_INBOUND_ZERO", "statement_kind": "SELECT",
                "source": "supabase_select_only_raw_sql", "process_scope": "all_process_rows_without_rls_restriction",
                "captured_at_utc": fresh_ts, "project_ref": ctx.project_ref, "actor_user_id": UID,
                "plan_sha256": par_sha, "operation": "delete", "target_table": "flows", "target_count": 1,
                "target_binding_sha256": parallel_delete_target_binding_sha256(&par_plan),
                "global_process_rows": 10, "global_exchange_rows": 20, "inbound_exchanges": 0,
                "old_flow_identities_with_inbound": 0, "process_identities_with_inbound": 0, "p0": 0, "p1": 0,
                "chunks": [{"index": 0, "start": 0, "end_exclusive": 1, "target_count": 1, "captured_at_utc": fresh_ts, "inbound_exchanges": 0, "old_flow_identities_with_inbound": 0, "process_identities_with_inbound": 0, "owner_draft_inbound": 0, "public_inbound": 0, "foreign_private_inbound": 0, "other_state_inbound": 0, "sql_sha256": sha_a}]
            })).unwrap();
            fs::write(&gp_p4, &gp_txt4).unwrap();
            let gp_sha4 = sha256_hex(gp_txt4.as_bytes());
            assert!(
                run_maintenance_apply(
                    par_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &par_sha,
                    EMAIL,
                    None,
                    Some(2),
                    Some(gp_p4.to_str().unwrap()),
                    Some(&gp_sha4),
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
            let _ = fs::remove_file(&ib_link);
        }
        // Approval record invalid JSON (L4159)
        fs::write(par_dir.join("approval-record.json"), "not-json").unwrap();
        assert!(
            run_maintenance_apply(
                par_dir.join("maintenance-plan.json").to_str().unwrap(),
                &par_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_file(par_dir.join("approval-record.json")).unwrap();
        // Redo-import ready apply (L4178) + sequential commit-report attempt conflict (L4904)
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(
                dir.join("no-target"),
                r_dir.join("commit-report.attempt-0001.json"),
            );
            assert!(
                run_maintenance_apply(
                    r_dir.join("maintenance-plan.json").to_str().unwrap(),
                    &r_sha,
                    EMAIL,
                    None,
                    None,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
        }
        #[cfg(not(unix))]
        let _ = (&r_dir, &r_sha);
        // Redo-import ready apply via source_lineage only (hits RHS of L4178!)
        let (rl_dir, _, rl_sha) = mk_p(
            "rl",
            "redo-import",
            json!({
                "schema_version": 1, "task_id": "trl", "operation": "redo-import",
                "source_lineage": {"import_run_id": "run-lin-1"},
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dr-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        assert_eq!(
            run_maintenance_apply(
                rl_dir.join("maintenance-plan.json").to_str().unwrap(),
                &rl_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "completed_with_failures"
        );
        // Preconditions fail inside apply (L4099)
        *tidas_mode.lock().unwrap() = "dup_lang".to_string();
        assert!(
            run_maintenance_apply(
                f_dir.join("maintenance-plan.json").to_str().unwrap(),
                &f_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        *tidas_mode.lock().unwrap() = "ok".to_string();

        // Parallel prior UNKNOWN recovery (L4530, L4594), prior COMMITTED recovery (L4547), parallel progress write fail (L4466), parallel commit-report conflict (L4806)
        let mk_elog_entry = |pl: &Value, st: &str, cons: bool, rec: bool, rb: Value, err: Value| {
            let a = &pl["actions"][0];
            let dsha = parallel_delete_desired_sha256(a);
            let ac = json!({"plan_sha256": pl["plan_sha256"], "operation_id": pl["operation_id"], "action_id": a["action_id"], "reason_code": "R", "source": AUDIT_SOURCE});
            stable_json_text(&json!({
                "schema_version": 1, "plan_sha256": pl["plan_sha256"], "operation_id": pl["operation_id"],
                "action_id": a["action_id"], "attempt_key": format!("{}@{dsha}", a["action_id"].as_str().unwrap()),
                "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "desired_sha256": dsha,
                "before_sha256": a["before"]["row_sha256"], "actor": {"user_id": UID, "email": EMAIL},
                "audit_context": ac, "recorded_at_utc": fresh_ts, "status": st,
                "attempt_consumed": cons, "recovered": rec, "audit_id": null,
                "remote_result_sha256": null, "readback_sha256": rb, "error": err
            }))
        };
        // L4530 & L4594: last entry already UNKNOWN -> recovery with readback err & readback present skips duplicate UNKNOWN log!
        let (pu1, pu1_pl, pu1_sh) = mk_p(
            "pu1",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tpu1", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        fs::write(
            pu1.join("apply-execution-log.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                mk_elog_entry(&pu1_pl, "PREPARED", false, false, Value::Null, Value::Null),
                mk_elog_entry(&pu1_pl, "DISPATCHED", true, false, Value::Null, Value::Null),
                mk_elog_entry(
                    &pu1_pl,
                    "UNKNOWN",
                    true,
                    true,
                    Value::Null,
                    json!("prev unk")
                ),
            ),
        )
        .unwrap();
        *hmode.lock().unwrap() = "exact_err".to_string();
        assert_eq!(
            run_maintenance_apply(
                pu1.join("maintenance-plan.json").to_str().unwrap(),
                &pu1_sh,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "completed_with_unknowns"
        );
        *hmode.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_maintenance_apply(
                pu1.join("maintenance-plan.json").to_str().unwrap(),
                &pu1_sh,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap()["status"],
            "completed_with_unknowns"
        );
        // L4547: prior COMMITTED in execution log, missing from apply-progress.jsonl, readback empty + commit-report conflict (L4806)
        let (pu2, pu2_pl, pu2_sh) = mk_p(
            "pu2",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tpu2", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        let absent_sha = sha256_json(&json!([]));
        fs::write(
            pu2.join("apply-execution-log.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                mk_elog_entry(&pu2_pl, "PREPARED", false, false, Value::Null, Value::Null),
                mk_elog_entry(&pu2_pl, "DISPATCHED", true, false, Value::Null, Value::Null),
                mk_elog_entry(
                    &pu2_pl,
                    "COMMITTED",
                    true,
                    true,
                    json!(absent_sha),
                    Value::Null
                ),
            ),
        )
        .unwrap();
        *hmode.lock().unwrap() = "exact_empty".to_string();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(
                dir.join("no-target"),
                pu2.join("commit-report.attempt-0001.json"),
            );
            assert!(
                run_maintenance_apply(
                    pu2.join("maintenance-plan.json").to_str().unwrap(),
                    &pu2_sh,
                    EMAIL,
                    None,
                    Some(2),
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .is_err()
            );
        }
        #[cfg(not(unix))]
        let _ = (&pu2, &pu2_sh);
        *hmode.lock().unwrap() = "ok".to_string();
        // L4466, L4835, L4851: sabotage apply-progress.jsonl into a dir during action execution (parallel, seq success, seq failure)
        for (tag, par_opt, ok_save) in [
            ("sab-par", Some(2), true),
            ("sab-seq-ok", None, true),
            ("sab-seq-fail", None, false),
        ] {
            let (sd, _, ssh) = mk_p(
                tag,
                "delete",
                json!({
                    "schema_version": 1, "task_id": tag, "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                    "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
                }),
            );
            let pp_sab = sd.join("apply-progress.jsonl");
            let deleted_flag = Arc::new(Mutex::new(false));
            let sab_http = FnHttp(Box::new({
                let pp_c = pp_sab.clone();
                let df_c = deleted_flag.clone();
                let fc = fdoc.clone();
                let pc = pdoc_clean.clone();
                move |_, url, _, _| {
                    if url.contains("/auth/v1/user") {
                        return json_resp(
                            200,
                            json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                            None,
                        );
                    }
                    if url.contains("cmd_dataset_delete") {
                        let _ = fs::create_dir_all(&pp_c);
                        if !ok_save {
                            return json_resp(500, json!({"message": "del fail"}), None);
                        }
                        *df_c.lock().unwrap() = true;
                        return json_resp(200, json!({"ok": true}), None);
                    }
                    if url.contains("/rest/v1/flows") {
                        if *df_c.lock().unwrap() {
                            return json_resp(200, json!([]), Some("*/0"));
                        }
                        return json_resp(
                            200,
                            json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fc, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    if url.contains("/rest/v1/processes") {
                        return json_resp(
                            200,
                            json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": pc, "rule_verification": true}]),
                            Some("0-0/1"),
                        );
                    }
                    json_resp(200, json!([]), Some("*/0"))
                }
            }));
            assert!(
                run_maintenance_apply(
                    sd.join("maintenance-plan.json").to_str().unwrap(),
                    &ssh,
                    EMAIL,
                    None,
                    par_opt,
                    None,
                    None,
                    NOW_MS,
                    &dir,
                    &env,
                    false,
                    &sab_http,
                    &tidas
                )
                .is_err(),
                "tag={tag}"
            );
        }

        // 5. Verify: progress is dir (L5114, L5450), exact readback error (L5373), save_draft exact_empty (L5391)
        fs::create_dir_all(d_dir.join("derivative-submit-progress.jsonl")).unwrap();
        assert!(
            run_maintenance_verify(
                d_pf.to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::create_dir_all(f_dir.join("apply-progress.jsonl")).unwrap();
        *hmode.lock().unwrap() = "exact_empty".to_string();
        assert!(
            run_maintenance_verify(
                f_dir.join("maintenance-plan.json").to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        fs::remove_dir(f_dir.join("apply-progress.jsonl")).unwrap();
        *hmode.lock().unwrap() = "exact_err".to_string();
        assert!(
            run_maintenance_verify(
                f_dir.join("maintenance-plan.json").to_str().unwrap(),
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        // 6. P1 #4: sequential apply rejects resuming a plan whose apply-execution-log.jsonl already recorded a DISPATCHED parallel delete
        *hmode.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_maintenance_apply(
                pu1.join("maintenance-plan.json").to_str().unwrap(),
                &pu1_sh,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .unwrap_err()
            .code,
            "DATASET_MAINTENANCE_EXECUTION_MODE_CONFLICT"
        );
        // Corrupt apply-execution-log.jsonl is also rejected in sequential mode
        let (bad_seq_el_dir, _, bad_seq_el_sha) = mk_p(
            "bad-seq-el",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tbsel", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        fs::write(
            bad_seq_el_dir.join("apply-execution-log.jsonl"),
            "not-json\n",
        )
        .unwrap();
        assert!(
            run_maintenance_apply(
                bad_seq_el_dir
                    .join("maintenance-plan.json")
                    .to_str()
                    .unwrap(),
                &bad_seq_el_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        // Indeterminate execution-log read error (directory / unreadable file) must also fail closed without dispatching delete!
        fs::remove_file(bad_seq_el_dir.join("apply-execution-log.jsonl")).unwrap();
        fs::create_dir_all(bad_seq_el_dir.join("apply-execution-log.jsonl")).unwrap();
        let seq_guard_urls = Arc::new(Mutex::new(Vec::<String>::new()));
        let seq_guard_urls_c = seq_guard_urls.clone();
        let seq_guard_http = FnHttp(Box::new(move |_, url, _, _| {
            seq_guard_urls_c.lock().unwrap().push(url.to_string());
            json_resp(
                200,
                json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                None,
            )
        }));
        assert_eq!(
            run_maintenance_apply(
                bad_seq_el_dir
                    .join("maintenance-plan.json")
                    .to_str()
                    .unwrap(),
                &bad_seq_el_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &seq_guard_http,
                &tidas
            )
            .unwrap_err()
            .code,
            "DATASET_MAINTENANCE_ARTIFACT_INVALID"
        );
        assert!(
            !seq_guard_urls
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("cmd_dataset_delete"))
        );

        // 7. P1 #5: mandatory artifact write failures propagate in clear-account (before deletes + trailing reports), apply (3 paths), and verify (2 paths)
        let blocker_file_out = dir.join("clear-out-is-file");
        fs::write(&blocker_file_out, "x").unwrap();
        let delete_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let delete_called_c = delete_called.clone();
        let snap_fail_http = FnHttp(Box::new({
            let fc = fdoc.clone();
            let pc = pdoc_clean.clone();
            move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": UID, "role": "authenticated", "email": EMAIL}),
                        None,
                    );
                }
                if url.contains("/functions/v1/app_dataset_delete") {
                    delete_called_c.store(true, std::sync::atomic::Ordering::SeqCst);
                    return json_resp(200, json!({"ok": true}), None);
                }
                if url.contains("/rest/v1/flows") {
                    return json_resp(
                        200,
                        json!([{"id": FLOW_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": fc, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                if url.contains("/rest/v1/processes") {
                    return json_resp(
                        200,
                        json!([{"id": PROC_ID, "version": "01.00.000", "user_id": UID, "state_code": 0, "modified_at": "2026-01-01T00:00:00.000Z", "json_ordered": pc, "rule_verification": true}]),
                        Some("0-0/1"),
                    );
                }
                json_resp(200, json!([]), Some("*/0"))
            }
        }));
        assert!(
            run_maintenance_clear_account(
                Some(blocker_file_out.to_str().unwrap()),
                Some(vec![0]),
                None,
                None,
                true,
                Some(EMAIL),
                NOW_MS,
                &dir,
                &env,
                false,
                &snap_fail_http,
                &tidas
            )
            .is_err()
        );
        assert!(!delete_called.load(std::sync::atomic::Ordering::SeqCst));
        // Clear-account dry-run & commit trailing report write errors
        let ca_dry_err_dir = dir.join("ca-dry-err");
        fs::create_dir_all(ca_dry_err_dir.join("dry-run-report.json")).unwrap();
        assert!(
            run_maintenance_clear_account(
                Some(ca_dry_err_dir.to_str().unwrap()),
                Some(vec![0]),
                None,
                None,
                false,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &snap_fail_http,
                &tidas
            )
            .is_err()
        );
        let ca_com_err_dir = dir.join("ca-com-err");
        fs::create_dir_all(ca_com_err_dir.join("commit-report.json")).unwrap();
        assert!(
            run_maintenance_clear_account(
                Some(ca_com_err_dir.to_str().unwrap()),
                Some(vec![0]),
                None,
                None,
                true,
                Some(EMAIL),
                NOW_MS,
                &dir,
                &env,
                false,
                &snap_fail_http,
                &tidas
            )
            .is_err()
        );
        // Apply commit-report.json write failure (derivatives, parallel, sequential)
        let (dc_err_dir, _, dc_err_sha) = mk_p(
            "dc-err",
            "rebuild-derivatives",
            json!({
                "schema_version": 1, "task_id": "tdce", "operation": "rebuild-derivatives", "target_mode": "owner_draft",
                "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "rd-1", "action": "rebuild_derivatives", "table": "processes", "id": PROC_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": [], "components": DERIVATIVE_REBUILD_COMPONENTS}]
            }),
        );
        fs::create_dir_all(dc_err_dir.join("commit-report.json")).unwrap();
        assert!(
            run_maintenance_apply(
                dc_err_dir.join("maintenance-plan.json").to_str().unwrap(),
                &dc_err_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let (pc_err_dir, _, pc_err_sha) = mk_p(
            "pc-err",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tpce", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        fs::create_dir_all(pc_err_dir.join("commit-report.json")).unwrap();
        assert!(
            run_maintenance_apply(
                pc_err_dir.join("maintenance-plan.json").to_str().unwrap(),
                &pc_err_sha,
                EMAIL,
                None,
                Some(2),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let (sc_err_dir, _, sc_err_sha) = mk_p(
            "sc-err",
            "delete",
            json!({
                "schema_version": 1, "task_id": "tsce", "operation": "delete", "account": {"user_id": UID, "email": EMAIL},
                "actions": [{"action_id": "dp-1", "action": "delete", "table": "flows", "id": FLOW_ID, "version": "01.00.000", "expected_user_id": UID, "expected_state_code": 0, "reason_code": "R", "reason": "r", "evidence": []}]
            }),
        );
        fs::create_dir_all(sc_err_dir.join("commit-report.json")).unwrap();
        assert!(
            run_maintenance_apply(
                sc_err_dir.join("maintenance-plan.json").to_str().unwrap(),
                &sc_err_sha,
                EMAIL,
                None,
                None,
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        // Verify report write failure (derivatives and standard)
        fs::remove_dir(d_dir.join("derivative-submit-progress.jsonl")).unwrap();
        let dv_err_out = dir.join("dv-err-out");
        fs::create_dir_all(dv_err_out.join("readback-verify-report.json")).unwrap();
        assert!(
            run_maintenance_verify(
                d_pf.to_str().unwrap(),
                Some(dv_err_out.to_str().unwrap()),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );
        let sv_err_out = dir.join("sv-err-out");
        fs::create_dir_all(sv_err_out.join("readback-verify-report.json")).unwrap();
        assert!(
            run_maintenance_verify(
                f_dir.join("maintenance-plan.json").to_str().unwrap(),
                Some(sv_err_out.to_str().unwrap()),
                None,
                None,
                NOW_MS,
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
