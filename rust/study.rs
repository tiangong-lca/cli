use crate::CliResult;
use crate::envelope::{AppError, base64url_decode, resolve_cli_state_directory, resolve_path};
use crate::study_contract::{
    ExportExpected, ExportFile, ParsedExportBundle, STUDY_API_V2, StudyApiVersion,
    V6_REQUEST_SCHEMA_RAW, V6_RESPONSE_SCHEMA_RAW, analysis_config_hash, canonical_receipt_bytes,
    decode_canonical_base64, method_config_hash, parse_export_bundle, parse_request,
    parse_response, sha256_hex, validate_export_view_bindings, validate_response_for_request,
    validate_v6_response_content_for_request, verify_versioned_export,
};
use crate::study_renderer::{
    StudyRendererVersion, is_study_id, render_report, validate_render_context, validate_report_view,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, RawHttpResponse, SupabaseRestRuntime, assert_online,
    build_supabase_auth_headers, derive_supabase_project_base_url, fetch_current_user,
    require_supabase_rest_runtime, resolve_user_session, with_state_file_lock,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};
use url::Url;

const STUDY_REQUEST_LIMIT: usize = 256 * 1024;
const STUDY_RESPONSE_LIMIT: usize = 6 * 1024 * 1024;
const STUDY_ARTIFACT_LIMIT: usize = 4 * 1024 * 1024;
const EXPORT_DIR_FILES: [&str; 4] = [
    "export-manifest.json",
    "export-receipt.json",
    "projection.json",
    "report.html",
];

const PRIVATE_KEYS: &[&str] = &[
    "authorization",
    "accesstoken",
    "refreshtoken",
    "password",
    "servicekey",
    "servicerolekey",
    "apikey",
    "privatekey",
    "leasetoken",
    "sourceauthorization",
    "storagebucket",
    "storageobjectpath",
    "objectkey",
    "signedurl",
    "downloadurl",
];

const STUDY_HELP: &str = r#"Usage: tiangong-lca study <action> [--input request.json] [--json]

LCA calculation projects: prepare a model, run calculations, and read results.

Actions:
  capabilities | create | get | list | resources | archive | select-revision
  schema request | response --api-version 6
  method evidence register | get --api-version 6
  method assessment request | get | task get | task wait | task cancel --api-version 6
  member set
  model source resolve | model source get | model prepare | model get
  revision create | save | get | freeze
  scenario create | save | get | freeze
  run submit | get | cancel
  task get | wait | cancel
  artifact download --input descriptor-request.json --output result.json [--force]
  request recover --intent-file /absolute/path/to/intent.json
  analysis request | get | task get | task wait | task cancel
  analysis parameters --input baseline-selector.json [--api-version 5]
  report create | save | get | freeze | resources
  export request | get [--api-version 4 for finalized v4 exports]
  actions --input resource-selector.json
  member set --api-version 4 --input reviewer-grant.json
  comment append | list
  review record | list | delegation issue | delegation revoke | delegation list
  report current | view | finalize
  share create | get | view | list | revoke
  share download --input share-request.json --output-dir report --anchors trusted-keys.json --expected selected-export.json
  export download --input artifact-request.json --output-dir report --anchors trusted-keys.json --expected selected-export.json
  export verify (--directory report | --bundle bundle.json) --anchors trusted-keys.json --expected selected-export.json

Inputs are operation fields as JSON; request/schema/key identities may be supplied.
Mutations retain the exact request in private local state before dispatch.
Recover a lost reply with its original intent; recovery never creates a new key.
--state-dir chooses retained request state; no cache cleanup deletes it or outputs.
Task selectors require studyId and typed resource; raw job IDs are not accepted.
task wait: --wait-ms (default 30000, max 60000), --poll-ms (default 1000).
A wait budget can return waiting:true; HTTP success is not computation completion.
--timeout-ms defaults to 30000 (max 60000). No automatic mutation retry.
Use auth login/status/doctor-auth for the existing configured OAuth session.
Installing this CLI grants no project access or runtime activation.
Calculation projects, model preparation, scenarios, runs and task status use v2.
Use capabilities to check the available operations before starting a calculation.
Optional analysis and reporting use v3.
Optional actions/comments/reviews/current/view/finalize/share use v4; report view returns safe JSON.
--api-version 4 explicitly selects v4 member/export/capability operations.
--api-version 6 explicitly selects method evidence/assessment/report/review/share and export4/renderer3.
Method evidence is recorded_unverified; unavailable results remain null. No scientific approval is implied.
--api-version 5 selects advanced analysis/catalog/report/review/share/export and manifest3 verification.
Only analysis parameters defaults to v5; existing command defaults and saved journals stay unchanged.
V5 does not manage project members. Canonical config strings and complete settings come from explicit input;
CLI hashes with the owner codec and never computes sensitivity or uncertainty facts.
Review decisions require the actual server-issued bound delegation in OAuth context.
CLI never issues first-party authority or switches credentials to obtain it.
--api-version 3 selects v3 for capabilities/resources/task/artifact commands.
No automatic downgrade; current rights/capabilities still govern every operation.
Official HTML export additionally requires qualified receipt/renderer verification.
"#;

pub struct StudyCommandContext<'a> {
    pub env: &'a BTreeMap<String, String>,
    pub cwd: &'a Path,
    pub offline: bool,
    pub emit_json_stdout: bool,
    pub http_transport: &'a dyn HttpTransport,
    pub now: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StudyActorBinding {
    endpoint: String,
    actor_id: String,
    client_id: Option<String>,
}

impl StudyActorBinding {
    fn to_json(&self) -> Value {
        json!({
            "actorId": self.actor_id,
            "clientId": self.client_id,
            "endpoint": self.endpoint,
        })
    }
}

struct StudyIntent {
    binding: StudyActorBinding,
    request: Value,
    request_sha256: String,
}

struct VerifiedStudyExport {
    manifest: Value,
    manifest_bytes: Vec<u8>,
    receipt_bytes: Vec<u8>,
    files: Vec<ExportFile>,
}

fn study_err(code: &str, details: Option<Value>) -> AppError {
    let exit_code = if code == "INVALID_ARGS" { 2 } else { 1 };
    let msg = "Study command could not complete. Inspect its stable code and recovery identity.";
    match details {
        Some(d) => AppError::cli_with_details(code, msg, exit_code, d),
        None => AppError::cli(code, msg, exit_code),
    }
}

fn study_cli_failure(err: &AppError, emit_json_stdout: bool) -> CliResult {
    let mut body = Map::new();
    body.insert("code".to_string(), Value::String(err.code.clone()));
    body.insert("message".to_string(), Value::String(err.message.clone()));
    if let Some(d) = &err.details {
        body.insert("details".to_string(), (**d).clone());
    }
    let serialized = format!(
        "{}\n",
        serde_json::to_string(&json!({ "error": body })).unwrap()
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

fn random_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn normalize_study_json(value: &Value) -> Value {
    match value {
        Value::Array(arr) => Value::Array(arr.iter().map(normalize_study_json).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let mut out = Map::new();
            for k in keys {
                out.insert(k.to_string(), normalize_study_json(&map[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub(crate) fn study_json(value: &Value) -> String {
    serde_json::to_string(&normalize_study_json(value)).unwrap()
}

fn assert_study_safe(value: &Value, secrets: &[&str], depth: usize) -> Result<(), AppError> {
    if depth > 32 {
        return Err(study_err("STUDY_PAYLOAD_TOO_DEEP", None));
    }
    match value {
        Value::String(s) => {
            if secrets.iter().any(|sec| !sec.is_empty() && s.contains(sec)) {
                return Err(study_err("STUDY_PRIVATE_PAYLOAD", None));
            }
        }
        Value::Array(arr) => {
            for item in arr {
                assert_study_safe(item, secrets, depth + 1)?;
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                let norm: String = k
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if PRIVATE_KEYS.contains(&norm.as_str()) {
                    return Err(study_err("STUDY_PRIVATE_PAYLOAD", None));
                }
                assert_study_safe(v, secrets, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn study_query(operation: &str) -> bool {
    operation.ends_with(".read")
        || operation.ends_with(".list")
        || matches!(
            operation,
            "resource.actions"
                | "report.current"
                | "report.view"
                | "share.view"
                | "export.download"
                | "share.download"
        )
}

fn core_command_op(action: &str) -> Option<&'static str> {
    Some(match action {
        "capabilities" => "capability.read",
        "create" => "study.create",
        "get" => "study.read",
        "list" => "study.list",
        "resources" => "study.resources.list",
        "archive" => "study.archive",
        "select-revision" => "study.select_revision",
        "member set" => "member.set",
        "model source resolve" => "model.source.resolve",
        "model source get" => "model.source.read",
        "model prepare" => "model.prepare",
        "model get" => "model.read",
        "revision create" => "revision.create",
        "revision save" => "revision.save",
        "revision get" => "revision.read",
        "revision freeze" => "revision.freeze",
        "scenario create" => "scenario.create",
        "scenario save" => "scenario.save",
        "scenario get" => "scenario.read",
        "scenario freeze" => "scenario.freeze",
        "run submit" => "run.submit",
        "run get" => "run.read",
        "run cancel" => "run.cancel",
        "task get" | "task wait" => "task.read",
        "task cancel" => "task.cancel",
        "artifact download" => "artifact.read",
        _ => return None,
    })
}

fn report_command_op(action: &str) -> Option<&'static str> {
    Some(match action {
        "analysis request" => "analysis.request",
        "analysis get" => "analysis.read",
        "analysis task get" | "analysis task wait" => "task.read",
        "analysis task cancel" => "task.cancel",
        "report create" => "report.create",
        "report save" => "report.save",
        "report get" => "report.read",
        "report freeze" => "report.freeze",
        "export request" => "export.request",
        "export get" => "export.read",
        "report resources" => "study.resources.list",
        _ => return None,
    })
}

fn review_command_op(action: &str) -> Option<&'static str> {
    Some(match action {
        "actions" => "resource.actions",
        "member set" => "member.set",
        "comment append" => "comment.append",
        "comment list" => "comment.list",
        "review record" => "review.record",
        "review list" => "review.list",
        "review delegation issue" => "review.delegation.issue",
        "review delegation revoke" => "review.delegation.revoke",
        "review delegation list" => "review.delegation.list",
        "report current" => "report.current",
        "report view" => "report.view",
        "report finalize" => "report.finalize",
        "export request" => "export.request",
        "export get" => "export.read",
        "share create" => "share.create",
        "share get" => "share.read",
        "share view" => "share.view",
        "share revoke" => "share.revoke",
        "share list" => "share.list",
        _ => return None,
    })
}

fn advanced_command_op(action: &str) -> Option<&'static str> {
    match action {
        "analysis parameters" => Some("analysis.parameters.read"),
        "export download" => Some("export.download"),
        "share download" => Some("share.download"),
        "capabilities" => Some("capability.read"),
        "resources" => Some("study.resources.list"),
        "task get" | "task wait" => Some("task.read"),
        "task cancel" => Some("task.cancel"),
        "artifact download" => Some("artifact.read"),
        "member set" => None,
        _ => report_command_op(action).or_else(|| review_command_op(action)),
    }
}

fn method_command_op(action: &str) -> Option<&'static str> {
    match action {
        "method evidence register" => Some("method.evidence.create"),
        "method evidence get" => Some("method.evidence.read"),
        "method assessment request" => Some("method.assessment.request"),
        "method assessment get" => Some("method.assessment.read"),
        "method assessment task get" | "method assessment task wait" => Some("task.read"),
        "method assessment task cancel" => Some("task.cancel"),
        "export download" => Some("export.download"),
        "share download" => Some("share.download"),
        "capabilities" => Some("capability.read"),
        "resources" => Some("study.resources.list"),
        "task get" | "task wait" => Some("task.read"),
        "task cancel" => Some("task.cancel"),
        "artifact download" => Some("artifact.read"),
        "member set" => None,
        _ if action.starts_with("analysis ") => None,
        _ => report_command_op(action).or_else(|| review_command_op(action)),
    }
}

fn version_allows_operation(version: StudyApiVersion, op: &str) -> bool {
    match version {
        StudyApiVersion::V2 => matches!(
            op,
            "capability.read"
                | "study.create"
                | "study.read"
                | "study.list"
                | "study.resources.list"
                | "study.archive"
                | "study.select_revision"
                | "member.set"
                | "model.source.resolve"
                | "model.source.read"
                | "model.prepare"
                | "model.read"
                | "revision.create"
                | "revision.save"
                | "revision.read"
                | "revision.freeze"
                | "scenario.create"
                | "scenario.save"
                | "scenario.read"
                | "scenario.freeze"
                | "run.submit"
                | "run.read"
                | "run.cancel"
                | "task.read"
                | "task.cancel"
                | "artifact.read"
        ),
        StudyApiVersion::V3 => matches!(
            op,
            "capability.read"
                | "artifact.read"
                | "analysis.request"
                | "analysis.read"
                | "task.read"
                | "task.cancel"
                | "report.create"
                | "report.save"
                | "report.read"
                | "report.freeze"
                | "export.request"
                | "export.read"
                | "study.resources.list"
        ),
        StudyApiVersion::V4 => matches!(
            op,
            "capability.read"
                | "resource.actions"
                | "member.set"
                | "comment.append"
                | "comment.list"
                | "review.record"
                | "review.list"
                | "review.delegation.issue"
                | "review.delegation.revoke"
                | "review.delegation.list"
                | "report.current"
                | "report.view"
                | "report.finalize"
                | "export.request"
                | "export.read"
                | "export.download"
                | "share.create"
                | "share.read"
                | "share.view"
                | "share.download"
                | "share.revoke"
                | "share.list"
        ),
        StudyApiVersion::V5 => matches!(
            op,
            "capability.read"
                | "analysis.request"
                | "analysis.read"
                | "analysis.parameters.read"
                | "task.read"
                | "task.cancel"
                | "study.resources.list"
                | "artifact.read"
                | "report.create"
                | "report.save"
                | "report.read"
                | "report.freeze"
                | "resource.actions"
                | "comment.append"
                | "comment.list"
                | "review.record"
                | "review.list"
                | "review.delegation.issue"
                | "review.delegation.revoke"
                | "review.delegation.list"
                | "report.current"
                | "report.view"
                | "report.finalize"
                | "export.request"
                | "export.read"
                | "export.download"
                | "share.create"
                | "share.read"
                | "share.view"
                | "share.download"
                | "share.revoke"
                | "share.list"
        ),
        StudyApiVersion::V6 => matches!(
            op,
            "capability.read"
                | "method.evidence.create"
                | "method.evidence.read"
                | "method.assessment.request"
                | "method.assessment.read"
                | "task.read"
                | "task.cancel"
                | "study.resources.list"
                | "artifact.read"
                | "report.create"
                | "report.save"
                | "report.read"
                | "report.freeze"
                | "resource.actions"
                | "comment.append"
                | "comment.list"
                | "review.record"
                | "review.list"
                | "review.delegation.issue"
                | "review.delegation.revoke"
                | "review.delegation.list"
                | "report.current"
                | "report.view"
                | "report.finalize"
                | "export.request"
                | "export.read"
                | "export.download"
                | "share.create"
                | "share.read"
                | "share.view"
                | "share.download"
                | "share.revoke"
                | "share.list"
        ),
    }
}

fn prepare_study_request(
    operation: &str,
    value: &Value,
    version: StudyApiVersion,
) -> Result<Value, AppError> {
    let schema = version.api_schema();
    if !version_allows_operation(version, operation) {
        return Err(study_err("STUDY_REQUEST_INVALID", None));
    }
    let Some(obj) = value.as_object() else {
        return Err(study_err("STUDY_REQUEST_INVALID", None));
    };
    assert_study_safe(value, &[], 0)?;
    if let Some(sv) = obj.get("schemaVersion")
        && sv.as_str() != Some(schema)
    {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if let Some(op_val) = obj.get("operation")
        && op_val.as_str() != Some(operation)
    {
        return Err(study_err("STUDY_OPERATION_MISMATCH", None));
    }
    let req_id = match obj.get("requestId") {
        None => random_uuid_v4(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(study_err("STUDY_REQUEST_INVALID", None)),
    };
    if !is_study_id(&req_id) {
        return Err(study_err("STUDY_REQUEST_INVALID", None));
    }
    let mut out = obj.clone();
    out.insert(
        "schemaVersion".to_string(),
        Value::String(schema.to_string()),
    );
    out.insert(
        "operation".to_string(),
        Value::String(operation.to_string()),
    );
    out.insert("requestId".to_string(), Value::String(req_id));
    if !study_query(operation) {
        let idem = match obj.get("idempotencyKey") {
            None => random_uuid_v4(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(study_err("STUDY_REQUEST_INVALID", None)),
        };
        if !is_study_id(&idem) {
            return Err(study_err("STUDY_REQUEST_INVALID", None));
        }
        out.insert("idempotencyKey".to_string(), Value::String(idem));
    } else if obj.contains_key("idempotencyKey") {
        return Err(study_err("STUDY_REQUEST_INVALID", None));
    }
    let built = Value::Object(out);
    if study_json(&built).len() > STUDY_REQUEST_LIMIT {
        return Err(study_err("PAYLOAD_TOO_LARGE", None));
    }
    Ok(built)
}

// --- File reading & private intent persistence ---

fn read_study_bytes(file: &Path, maximum: usize, private_file: bool) -> Result<Vec<u8>, AppError> {
    let lmeta = fs::symlink_metadata(file).map_err(|_| study_err("STUDY_INPUT_INVALID", None))?;
    if !lmeta.is_file() {
        return Err(study_err("STUDY_INPUT_INVALID", None));
    }
    let mut buf = Vec::new();
    let meta = File::open(file)
        .and_then(|handle| {
            let meta = handle.metadata().unwrap();
            if meta.len() <= maximum as u64 {
                handle
                    .take((maximum as u64) + 1)
                    .read_to_end(&mut buf)
                    .map(|_| meta)
            } else {
                Ok(meta)
            }
        })
        .map_err(|_| study_err("STUDY_INPUT_INVALID", None))?;
    #[cfg(unix)]
    let mode_bad = {
        use std::os::unix::fs::PermissionsExt;
        private_file && (meta.permissions().mode() & 0o077) != 0
    };
    #[cfg(not(unix))]
    let mode_bad = {
        let _ = private_file;
        false
    };
    if !meta.is_file() || meta.len() > maximum as u64 || mode_bad {
        return Err(study_err("STUDY_INPUT_INVALID", None));
    }
    Ok(buf)
}

fn read_study_json(file: &Path, maximum: usize, private_file: bool) -> Result<Value, AppError> {
    let bytes = read_study_bytes(file, maximum, private_file)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| study_err("STUDY_INPUT_INVALID", None))?;
    serde_json::from_str::<Value>(text).map_err(|_| study_err("STUDY_INPUT_INVALID", None))
}

fn scope_hash(binding: &StudyActorBinding, request: &Value) -> String {
    let mut obj = Map::new();
    obj.insert("binding".to_string(), binding.to_json());
    obj.insert("operation".to_string(), request["operation"].clone());
    obj.insert(
        "idempotencyKey".to_string(),
        request["idempotencyKey"].clone(),
    );
    if request["schemaVersion"].as_str() != Some(STUDY_API_V2) {
        obj.insert("apiSchema".to_string(), request["schemaVersion"].clone());
    }
    sha256_hex(study_json(&Value::Object(obj)).as_bytes())
}

fn read_study_intent(file: &Path) -> Result<StudyIntent, AppError> {
    let fail = || study_err("STUDY_INTENT_INVALID", None);
    let parent_dir = file.parent().ok_or_else(fail)?;
    let pmeta = fs::symlink_metadata(parent_dir).map_err(|_| fail())?;
    #[cfg(unix)]
    let pmode_bad = {
        use std::os::unix::fs::PermissionsExt;
        (pmeta.permissions().mode() & 0o077) != 0
    };
    #[cfg(not(unix))]
    let pmode_bad = false;
    if !pmeta.is_dir() || pmode_bad {
        return Err(fail());
    }
    let raw = read_study_json(file, STUDY_REQUEST_LIMIT + 8192, true)?;
    assert_study_safe(&raw, &[], 0)?;
    let obj = raw.as_object().ok_or_else(fail)?;
    if obj.len() != 4
        || obj.get("schemaVersion").and_then(Value::as_str) != Some("tiangong.cli.study-intent.v1")
    {
        return Err(fail());
    }
    let b_obj = obj
        .get("binding")
        .and_then(Value::as_object)
        .ok_or_else(fail)?;
    if b_obj.len() != 3 {
        return Err(fail());
    }
    let endpoint = b_obj
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(fail)?
        .to_string();
    let actor_id = b_obj
        .get("actorId")
        .and_then(Value::as_str)
        .ok_or_else(fail)?
        .to_string();
    let client_id = match b_obj.get("clientId") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err(fail()),
    };
    let raw_req = obj.get("request").ok_or_else(fail)?;
    let req_obj = raw_req.as_object().ok_or_else(fail)?;
    let op = req_obj
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    let ver = StudyApiVersion::from_schema(req_obj.get("schemaVersion").and_then(Value::as_str))
        .ok_or_else(|| study_err("UNSUPPORTED_SCHEMA", None))?;
    let request = prepare_study_request(op, raw_req, ver)?;
    let req_sha = obj
        .get("requestSha256")
        .and_then(Value::as_str)
        .ok_or_else(fail)?;
    if req_sha != sha256_hex(study_json(&request).as_bytes()) {
        return Err(fail());
    }
    let binding = StudyActorBinding {
        endpoint,
        actor_id,
        client_id,
    };
    let expected_hash = scope_hash(&binding, &request);
    if file.file_name().and_then(|s| s.to_str()) != Some("intent.json")
        || parent_dir.file_name().and_then(|s| s.to_str()) != Some(expected_hash.as_str())
        || parent_dir
            .parent()
            .and_then(|g| g.file_name())
            .and_then(|s| s.to_str())
            != Some(ver.as_str())
    {
        return Err(fail());
    }
    Ok(StudyIntent {
        binding,
        request,
        request_sha256: req_sha.to_string(),
    })
}

fn intent_to_json(intent: &StudyIntent) -> Value {
    json!({
        "schemaVersion": "tiangong.cli.study-intent.v1",
        "binding": intent.binding.to_json(),
        "request": intent.request,
        "requestSha256": intent.request_sha256,
    })
}

fn mkdir_mode_700(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn persist_study_intent(
    request: &Value,
    binding: &StudyActorBinding,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    state_dir: Option<&str>,
) -> Result<PathBuf, AppError> {
    let root = match state_dir {
        Some(s) => resolve_path(cwd, s),
        None => resolve_cli_state_directory(env, cwd),
    };
    let ver = StudyApiVersion::from_schema(request["schemaVersion"].as_str()).unwrap();
    let directory = root
        .join("study")
        .join(ver.as_str())
        .join(scope_hash(binding, request));
    mkdir_mode_700(&directory).map_err(|_| study_err("STUDY_STATE_WRITE_FAILED", None))?;
    let stat = fs::symlink_metadata(&directory).unwrap();
    #[cfg(unix)]
    let bad_mode = {
        use std::os::unix::fs::PermissionsExt;
        (stat.permissions().mode() & 0o077) != 0
    };
    #[cfg(not(unix))]
    let bad_mode = false;
    if !stat.is_dir() || bad_mode {
        return Err(study_err("STUDY_STATE_INVALID", None));
    }
    let file = directory.join("intent.json");
    let intent = StudyIntent {
        binding: binding.clone(),
        request: request.clone(),
        request_sha256: sha256_hex(study_json(request).as_bytes()),
    };
    let intent_val = intent_to_json(&intent);
    let tmp = directory.join(format!(".intent-{}.tmp", random_uuid_v4()));
    let payload = format!("{}\n", study_json(&intent_val));
    let write_res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            f.write_all(payload.as_bytes())
                .and_then(|()| f.sync_all())
                .and_then(|()| fs::hard_link(&tmp, &file))
        });
    let _ = fs::remove_file(&tmp);
    if write_res.is_err() {
        if file.exists() {
            let prev = read_study_intent(&file)?;
            let f_str = file.to_string_lossy().into_owned();
            if study_json(&intent_to_json(&prev)) != study_json(&intent_val) {
                return Err(study_err(
                    "IDEMPOTENCY_CONFLICT",
                    Some(json!({ "intentFile": f_str })),
                ));
            }
            return Err(study_err(
                "STUDY_RECOVERY_REQUIRED",
                Some(json!({ "intentFile": f_str })),
            ));
        }
        return Err(study_err("STUDY_STATE_WRITE_FAILED", None));
    }
    Ok(file)
}

// --- Endpoint, JWT binding, transport & response parsing ---

fn endpoint_for(base: &str) -> Result<(String, String), AppError> {
    let original = Url::parse(base).map_err(|_| study_err("STUDY_DESTINATION_INVALID", None))?;
    if !original.username().is_empty()
        || original.password().is_some()
        || original.query().is_some()
        || original.fragment().is_some()
    {
        return Err(study_err("STUDY_DESTINATION_INVALID", None));
    }
    let derived = derive_supabase_project_base_url(base)
        .map_err(|_| study_err("STUDY_DESTINATION_INVALID", None))?;
    let url = Url::parse(&derived).unwrap();
    let host = url.host_str().unwrap_or("");
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && is_loopback);
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || !scheme_ok
    {
        return Err(study_err("STUDY_DESTINATION_INVALID", None));
    }
    let origin = url.origin().ascii_serialization();
    Ok((
        origin.clone(),
        format!("{origin}/functions/v1/app_lca_study"),
    ))
}

fn client_binding(
    token: &str,
    actor_id: &str,
    expected_client_id: Option<&str>,
) -> Result<Option<String>, AppError> {
    let fail = || study_err("STUDY_SESSION_BINDING_INVALID", None);
    let payload_seg = token.split('.').nth(1).ok_or_else(fail)?;
    let decoded = base64url_decode(payload_seg).map_err(|()| fail())?;
    let claims: Value = serde_json::from_slice(&decoded).map_err(|_| fail())?;
    let obj = claims.as_object().ok_or_else(fail)?;
    if obj.get("sub").and_then(Value::as_str) != Some(actor_id) {
        return Err(fail());
    }
    let client_id = match obj.get("client_id") {
        None => None,
        Some(Value::String(s)) if is_study_id(s) => Some(s.clone()),
        _ => return Err(fail()),
    };
    if let Some(exp) = expected_client_id
        && client_id.as_deref() != Some(exp)
    {
        return Err(fail());
    }
    Ok(client_id)
}

struct StudyAuthTransport<'a> {
    project_origin: &'a str,
    inner: &'a dyn HttpTransport,
    deadline: Instant,
    offline: bool,
}

impl HttpTransport for StudyAuthTransport<'_> {
    fn request_raw(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        options: HttpRequestOptions,
    ) -> Result<RawHttpResponse, AppError> {
        assert_online(self.offline)?;
        let parsed = Url::parse(url).map_err(|_| study_err("STUDY_DESTINATION_INVALID", None))?;
        if parsed.origin().ascii_serialization() != self.project_origin {
            return Err(study_err("STUDY_DESTINATION_INVALID", None));
        }
        let rem = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| study_err("DEADLINE_EXCEEDED", None))?;
        let rem_ms = rem.as_millis().max(1) as u64;
        self.inner.request_raw(
            method,
            url,
            headers,
            body,
            HttpRequestOptions {
                timeout_ms: options.timeout_ms.min(rem_ms),
                max_bytes: Some(64 * 1024),
                allow_redirects: false,
            },
        )
    }
}

fn resolve_verified_actor(
    runtime: &SupabaseRestRuntime,
    project: &str,
    endpoint: &str,
    timeout_ms: u64,
    deadline: Instant,
    ctx: &StudyCommandContext<'_>,
) -> Result<(String, String, StudyActorBinding), AppError> {
    let auth_transport = StudyAuthTransport {
        project_origin: project,
        inner: ctx.http_transport,
        deadline,
        offline: ctx.offline,
    };
    let session = resolve_user_session(runtime, &auth_transport, timeout_ms, false, ctx.now)?;
    let (actor_id, _email) = fetch_current_user(
        project,
        &runtime.publishable_key,
        &session.access_token,
        timeout_ms,
        &auth_transport,
    )?;
    let cid = client_binding(
        &session.access_token,
        &actor_id,
        runtime.oauth_client_id.as_deref(),
    )?;
    Ok((
        session.access_token,
        session.refresh_token.unwrap_or_default(),
        StudyActorBinding {
            endpoint: endpoint.to_string(),
            actor_id,
            client_id: cid,
        },
    ))
}

fn parse_study_response_envelope(
    version: StudyApiVersion,
    value: &Value,
    request: &Value,
    status: u16,
) -> Result<Value, AppError> {
    assert_study_safe(value, &[], 0)?;
    let parsed =
        parse_response(version, value).map_err(|_| study_err("STUDY_RESPONSE_INVALID", None))?;
    if parsed["requestId"] != request["requestId"] {
        return Err(study_err("STUDY_RESPONSE_SELECTION", None));
    }
    if parsed["ok"].as_bool() != Some(true) {
        let code = parsed["code"].as_str().unwrap_or("STUDY_RESPONSE_INVALID");
        return Err(study_err(
            code,
            Some(json!({
                "httpStatus": status,
                "requestId": request["requestId"],
            })),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(study_err("STUDY_RESPONSE_INVALID", None));
    }
    let checked_req =
        parse_request(version, request).map_err(|_| study_err("STUDY_RESPONSE_SELECTION", None))?;
    validate_response_for_request(version, &checked_req, &parsed)
        .map_err(|_| study_err("STUDY_RESPONSE_SELECTION", None))?;
    if version == StudyApiVersion::V6 {
        validate_v6_response_content_for_request(&checked_req, &parsed)
            .map_err(|_| study_err("STUDY_RESPONSE_SELECTION", None))?;
    }
    Ok(parsed["data"].clone())
}

fn verify_study_artifact(
    request: &Value,
    data: &Value,
    secrets: &[&str],
) -> Result<(Vec<u8>, String), AppError> {
    let ref_obj = request
        .get("artifactRef")
        .and_then(Value::as_object)
        .ok_or_else(|| study_err("STUDY_ARTIFACT_BINDING", None))?;
    if data.get("studyId") != request.get("studyId")
        || study_json(&data["artifactRef"]) != study_json(&request["artifactRef"])
        || data["encoding"].as_str() != Some("base64")
        || !data["bytes"].is_string()
    {
        return Err(study_err("STUDY_ARTIFACT_BINDING", None));
    }
    let sv = request["schemaVersion"].as_str().unwrap_or("");
    let op = request["operation"].as_str().unwrap_or("");
    let public_kinds: &[&str] = if sv == STUDY_API_V2 {
        &["modelInput", "runResult"]
    } else if matches!(sv, "lca.study-api.v5" | "lca.study-api.v6") {
        if op == "artifact.read" {
            if sv == "lca.study-api.v6" {
                &[
                    "methodAssessmentFacts",
                    "methodEvidence",
                    "reportContent",
                    "modelInput",
                    "runResult",
                ]
            } else {
                &["analysisFacts", "reportContent"]
            }
        } else {
            &["reportExportBundle"]
        }
    } else {
        &[
            "analysisFacts",
            "reportContent",
            "reportProjection",
            "renderResources",
            "reportExportBundle",
        ]
    };
    let art_type = ref_obj.get("type").and_then(Value::as_str).unwrap_or("");
    if !public_kinds.contains(&art_type) {
        return Err(study_err("DISCLOSURE_DENIED", None));
    }
    let byte_size = ref_obj
        .get("byteSize")
        .and_then(Value::as_u64)
        .ok_or_else(|| study_err("PAYLOAD_TOO_LARGE", None))?;
    let content_hash = ref_obj
        .get("contentHash")
        .and_then(Value::as_str)
        .ok_or_else(|| study_err("PAYLOAD_TOO_LARGE", None))?;
    if byte_size > STUDY_ARTIFACT_LIMIT as u64
        || content_hash.len() != 64
        || !content_hash
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(study_err("PAYLOAD_TOO_LARGE", None));
    }
    let b64 = data["bytes"].as_str().unwrap();
    let bytes =
        decode_canonical_base64(b64).map_err(|_| study_err("STUDY_ARTIFACT_INTEGRITY", None))?;
    for sec in secrets {
        if !sec.is_empty() && bytes.windows(sec.len()).any(|w| w == sec.as_bytes()) {
            return Err(study_err("STUDY_PRIVATE_PAYLOAD", None));
        }
    }
    if bytes.len() as u64 != byte_size || sha256_hex(&bytes) != content_hash {
        return Err(study_err("STUDY_ARTIFACT_INTEGRITY", None));
    }
    Ok((bytes, content_hash.to_string()))
}

fn write_artifact_output(
    request: &Value,
    data: &Value,
    output_path: &Path,
    force: bool,
    secrets: &[&str],
) -> Result<Value, AppError> {
    let (bytes, digest) = verify_study_artifact(request, data, secrets)?;
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        output_path.display(),
        random_uuid_v4()
    ));
    let res = (match output_path.parent() {
        Some(parent) => mkdir_mode_700(parent),
        None => Ok(()),
    })
    .and_then(|()| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
                }
                f.write_all(&bytes).and_then(|()| f.sync_all())
            })
            .and_then(|()| {
                if force {
                    fs::rename(&tmp, output_path)
                } else {
                    fs::hard_link(&tmp, output_path)
                }
            })
    });
    let _ = fs::remove_file(&tmp);
    res.map_err(|_| study_err("STUDY_OUTPUT_WRITE_FAILED", None))?;
    Ok(json!({
        "path": output_path.to_string_lossy(),
        "byteSize": bytes.len(),
        "sha256": digest,
    }))
}

struct StudyRequestOpts<'a> {
    api_version: Option<StudyApiVersion>,
    timeout_ms: u64,
    state_dir: Option<&'a str>,
    recover_file: Option<&'a str>,
    output_path: Option<&'a Path>,
    force: bool,
}

fn run_study_request(
    operation: &str,
    input: &Value,
    opts: &StudyRequestOpts<'_>,
    ctx: &StudyCommandContext<'_>,
) -> Result<Value, AppError> {
    if opts.timeout_ms < 1 || opts.timeout_ms > 60_000 {
        return Err(study_err("INVALID_ARGS", None));
    }
    let recovered = match opts.recover_file {
        Some(f) => Some(read_study_intent(&resolve_path(ctx.cwd, f))?),
        None => None,
    };
    let version = match &recovered {
        Some(rec) => StudyApiVersion::from_schema(rec.request["schemaVersion"].as_str()).unwrap(),
        None => opts.api_version.unwrap_or(StudyApiVersion::V2),
    };
    if let (Some(_), Some(explicit)) = (&recovered, opts.api_version)
        && explicit != version
    {
        return Err(study_err("STUDY_RECOVERY_BINDING_MISMATCH", None));
    }
    let mut request = prepare_study_request(operation, input, version)?;
    if let Some(rec) = &recovered {
        if study_json(&request) != study_json(&rec.request) {
            return Err(study_err("STUDY_INTENT_INVALID", None));
        }
        request = rec.request.clone();
    }
    let runtime = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
    let raw_api_base = ctx
        .env
        .get("TIANGONG_LCA_API_BASE_URL")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&runtime.rest_base_url);
    let (project, endpoint) = endpoint_for(raw_api_base)?;
    let op = request["operation"].as_str().unwrap().to_string();
    if matches!(version, StudyApiVersion::V3 | StudyApiVersion::V5) && op == "analysis.request" {
        let hash = analysis_config_hash(version, &request["config"])
            .map_err(|_| study_err("INVALID_REQUEST", None))?;
        if let Some(existing) = request.get("configHash")
            && existing.as_str() != Some(hash.as_str())
        {
            return Err(study_err("REFERENCE_MISMATCH", None));
        }
        request["configHash"] = Value::String(hash);
    }
    if version == StudyApiVersion::V6 && op == "method.assessment.request" {
        let hash = method_config_hash(&request["config"])
            .map_err(|_| study_err("INVALID_REQUEST", None))?;
        if let Some(existing) = request.get("configHash")
            && existing.as_str() != Some(hash.as_str())
        {
            return Err(study_err("REFERENCE_MISMATCH", None));
        }
        request["configHash"] = Value::String(hash);
    }
    request = parse_request(version, &request).map_err(|_| study_err("INVALID_REQUEST", None))?;
    if let Some(rec) = &recovered
        && rec.binding.endpoint != endpoint
    {
        return Err(study_err("STUDY_RECOVERY_BINDING_MISMATCH", None));
    }
    let is_download = matches!(
        op.as_str(),
        "artifact.read" | "export.download" | "share.download"
    );
    if is_download {
        let out_p = opts
            .output_path
            .ok_or_else(|| study_err("STUDY_OUTPUT_REQUIRED", None))?;
        if !opts.force && out_p.exists() {
            return Err(study_err("STUDY_OUTPUT_EXISTS", None));
        }
    } else if opts.output_path.is_some() {
        return Err(study_err("INVALID_ARGS", None));
    }

    let deadline = Instant::now() + Duration::from_millis(opts.timeout_ms);
    let mut intent_file: Option<PathBuf> = opts.recover_file.map(|f| resolve_path(ctx.cwd, f));

    let wrap_err = |err: AppError, intent: &Option<PathBuf>| -> AppError {
        let mut final_intent = intent.clone();
        if final_intent.is_none()
            && let Some(p) = err
                .details
                .as_ref()
                .and_then(|d| d.get("intentFile"))
                .and_then(Value::as_str)
        {
            final_intent = Some(PathBuf::from(p));
        }
        let mut details = Map::new();
        details.insert("operation".to_string(), Value::String(op.clone()));
        details.insert("requestId".to_string(), request["requestId"].clone());
        details.insert("apiSchema".to_string(), request["schemaVersion"].clone());
        if let Some(ifile) = final_intent {
            details.insert(
                "intentFile".to_string(),
                Value::String(ifile.to_string_lossy().into_owned()),
            );
            details.insert(
                "recovery".to_string(),
                Value::String(
                    "study request recover --intent-file <saved-intent-file>".to_string(),
                ),
            );
        }
        study_err(&err.code, Some(Value::Object(details)))
    };

    let run_inner = (|| -> Result<Value, AppError> {
        let (access_token, refresh_token, binding) = resolve_verified_actor(
            &runtime,
            &project,
            &endpoint,
            opts.timeout_ms,
            deadline,
            ctx,
        )?;
        if let Some(rec) = &recovered
            && study_json(&rec.binding.to_json()) != study_json(&binding.to_json())
        {
            return Err(study_err("STUDY_RECOVERY_BINDING_MISMATCH", None));
        }
        let secrets: Vec<&str> = [access_token.as_str(), refresh_token.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        assert_study_safe(&request, &secrets, 0)?;

        let dispatch = |selected: &Value| -> Result<Value, AppError> {
            let rem = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| study_err("DEADLINE_EXCEEDED", None))?;
            let rem_ms = rem.as_millis().max(1) as u64;
            let mut headers = build_supabase_auth_headers(&runtime.publishable_key, &access_token);
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            headers.push((
                "x-study-schema".to_string(),
                selected["schemaVersion"].as_str().unwrap().to_string(),
            ));
            let body_str = study_json(selected);
            let resp = ctx
                .http_transport
                .request_raw(
                    "POST",
                    &endpoint,
                    &headers,
                    Some(body_str.as_bytes()),
                    HttpRequestOptions {
                        timeout_ms: opts.timeout_ms.min(rem_ms),
                        max_bytes: Some(STUDY_RESPONSE_LIMIT),
                        allow_redirects: false,
                    },
                )
                .map_err(|e| {
                    if e.code == "PAYLOAD_TOO_LARGE"
                        || e.code == "DEADLINE_EXCEEDED"
                        || e.code == "OFFLINE_NETWORK_DISABLED"
                    {
                        e
                    } else {
                        study_err("STUDY_TRANSPORT_UNKNOWN", None)
                    }
                })?;
            let ct = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.to_ascii_lowercase())
                .unwrap_or_default();
            if !ct.contains("application/json") {
                return Err(study_err("STUDY_RESPONSE_INVALID", None));
            }
            if resp.body.len() > STUDY_RESPONSE_LIMIT {
                return Err(study_err("PAYLOAD_TOO_LARGE", None));
            }
            let text = std::str::from_utf8(&resp.body)
                .map_err(|_| study_err("STUDY_RESPONSE_INVALID", None))?;
            let val: Value = serde_json::from_str(text)
                .map_err(|_| study_err("STUDY_RESPONSE_INVALID", None))?;
            assert_study_safe(&val, &secrets, 0)?;
            parse_study_response_envelope(version, &val, selected, resp.status)
        };

        if op != "capability.read" {
            let cap_req = prepare_study_request("capability.read", &json!({}), version).unwrap();
            let caps = dispatch(&cap_req)?;
            let runtime_enabled = caps["runtimeEnabled"].as_bool().unwrap_or(false);
            let ops_list = caps["operations"].as_array().unwrap();
            let has_op = ops_list.iter().any(|o| o.as_str() == Some(op.as_str()));
            if (!runtime_enabled && !matches!(version, StudyApiVersion::V5 | StudyApiVersion::V6))
                || !has_op
            {
                return Err(study_err("CAPABILITY_UNAVAILABLE", None));
            }
            if version == StudyApiVersion::V2 && request.get("profileId").is_some() {
                let profs = caps["profiles"].as_array().unwrap();
                let ok = profs.iter().any(|p| {
                    p["profileId"] == request["profileId"]
                        && study_json(&p["calculationContractRef"])
                            == study_json(&request["calculationContractRef"])
                });
                if !ok {
                    return Err(study_err("CAPABILITY_UNAVAILABLE", None));
                }
            }
            if matches!(version, StudyApiVersion::V3 | StudyApiVersion::V5)
                && op == "analysis.request"
                && let Some(pid) = request.get("profileId").and_then(Value::as_str)
                && !caps["analysisProfiles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| x.as_str() == Some(pid))
            {
                return Err(study_err("CAPABILITY_UNAVAILABLE", None));
            }
            if matches!(version, StudyApiVersion::V3 | StudyApiVersion::V5)
                && let Some(tid) = request.get("templateId").and_then(Value::as_str)
                && !caps["reportTemplates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| x.as_str() == Some(tid))
            {
                return Err(study_err("CAPABILITY_UNAVAILABLE", None));
            }
            if version == StudyApiVersion::V6 {
                let pairs: [(&str, &str); 2] = [
                    ("templateId", "reportTemplates"),
                    (
                        "profileId",
                        if op == "method.assessment.request" {
                            "methodProfiles"
                        } else {
                            "finalizationProfiles"
                        },
                    ),
                ];
                for (field, admitted) in pairs {
                    if let Some(fv) = request.get(field).and_then(Value::as_str)
                        && !caps[admitted]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|x| x.as_str() == Some(fv))
                    {
                        return Err(study_err("CAPABILITY_UNAVAILABLE", None));
                    }
                }
            }
            if version == StudyApiVersion::V4
                || (version == StudyApiVersion::V5 && op != "analysis.request")
                || (version == StudyApiVersion::V6 && op != "method.assessment.request")
            {
                for (field, admitted) in [
                    ("profileId", "finalizationProfiles"),
                    ("reviewClass", "reviewClasses"),
                    ("disclosurePolicyId", "disclosurePolicies"),
                ] {
                    if let Some(fv) = request.get(field).and_then(Value::as_str)
                        && !caps[admitted]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|x| x.as_str() == Some(fv))
                    {
                        return Err(study_err("CAPABILITY_UNAVAILABLE", None));
                    }
                }
            }
        }

        if !study_query(&op) && recovered.is_none() {
            intent_file = Some(persist_study_intent(
                &request,
                &binding,
                ctx.env,
                ctx.cwd,
                opts.state_dir,
            )?);
        }

        let execute = |intent_path: &Option<PathBuf>| -> Result<Value, AppError> {
            let data = dispatch(&request)?;
            if matches!(
                version,
                StudyApiVersion::V4 | StudyApiVersion::V5 | StudyApiVersion::V6
            ) && data.get("value").is_some_and(Value::is_object)
            {
                let v = &data["value"];
                if matches!(
                    op.as_str(),
                    "comment.append"
                        | "review.record"
                        | "review.delegation.issue"
                        | "report.finalize"
                ) && v["actorId"].as_str() != Some(binding.actor_id.as_str())
                {
                    return Err(study_err("STUDY_RESPONSE_ACTOR_BINDING", None));
                }
                if matches!(op.as_str(), "comment.append" | "review.record")
                    && v["clientId"].as_str() != binding.client_id.as_deref()
                {
                    return Err(study_err("STUDY_RESPONSE_ACTOR_BINDING", None));
                }
                if op == "share.create" && v["issuerId"].as_str() != Some(binding.actor_id.as_str())
                {
                    return Err(study_err("STUDY_RESPONSE_ACTOR_BINDING", None));
                }
            }
            if is_download {
                let (selected_req, payload_data, clean_data) = if op == "artifact.read" {
                    (
                        request.clone(),
                        data.clone(),
                        json!({
                            "type": "artifact",
                            "studyId": data["studyId"],
                            "artifactRef": data["artifactRef"],
                        }),
                    )
                } else {
                    let kind_key = if op == "export.download" {
                        "export"
                    } else {
                        "share"
                    };
                    let rec = &data[kind_key];
                    let mut sel = request.clone();
                    sel["studyId"] = rec["studyId"].clone();
                    sel["artifactRef"] = rec["bundleRef"].clone();
                    let pl = json!({
                        "studyId": rec["studyId"],
                        "artifactRef": rec["bundleRef"],
                        "encoding": data["encoding"],
                        "bytes": data["bytes"],
                    });
                    let mut cd = Map::new();
                    cd.insert("type".to_string(), data["type"].clone());
                    cd.insert(kind_key.to_string(), rec.clone());
                    (sel, pl, Value::Object(cd))
                };
                let output = write_artifact_output(
                    &selected_req,
                    &payload_data,
                    opts.output_path.unwrap(),
                    opts.force,
                    &secrets,
                )?;
                return Ok(json!({
                    "schemaVersion": "tiangong.cli.study.v1",
                    "operation": op,
                    "requestId": request["requestId"],
                    "apiSchema": request["schemaVersion"],
                    "data": clean_data,
                    "output": output,
                }));
            }
            let mut report = Map::new();
            report.insert(
                "schemaVersion".to_string(),
                Value::String("tiangong.cli.study.v1".to_string()),
            );
            report.insert("operation".to_string(), Value::String(op.clone()));
            report.insert("requestId".to_string(), request["requestId"].clone());
            report.insert("apiSchema".to_string(), request["schemaVersion"].clone());
            report.insert("data".to_string(), data);
            if let Some(ifile) = intent_path {
                report.insert(
                    "intentFile".to_string(),
                    Value::String(ifile.to_string_lossy().into_owned()),
                );
            }
            Ok(Value::Object(report))
        };

        if let Some(ref ifile) = intent_file {
            let lock_path = ifile.parent().unwrap().join("study.lock");
            let mut result = None;
            with_state_file_lock(
                &lock_path,
                "study-request-dispatch",
                opts.timeout_ms,
                &mut || {
                    result = Some(execute(&intent_file)?);
                    Ok(())
                },
            )?;
            Ok(result.unwrap())
        } else {
            execute(&None)
        }
    })();

    run_inner.map_err(|e| wrap_err(e, &intent_file))
}

// --- Export verification & atomic directory publication ---

fn read_study_export_trust(
    anchors_file: &Path,
    expected_file: &Path,
) -> Result<(Vec<Value>, ExportExpected, Value), AppError> {
    let anchors = read_study_json(anchors_file, STUDY_REQUEST_LIMIT, false)?;
    let expected = read_study_json(expected_file, STUDY_REQUEST_LIMIT, false)?;
    assert_study_safe(&anchors, &[], 0)?;
    assert_study_safe(&expected, &[], 0)?;
    let anchors_arr = anchors
        .as_array()
        .ok_or_else(|| study_err("STUDY_EXPORT_TRUST_INVALID", None))?
        .clone();
    let exp_obj = expected
        .as_object()
        .ok_or_else(|| study_err("STUDY_EXPORT_TRUST_INVALID", None))?;
    let mut keys: Vec<&str> = exp_obj.keys().map(String::as_str).collect();
    keys.sort();
    if keys
        != [
            "exportId",
            "issuerId",
            "reportContentHash",
            "reportRevisionId",
            "studyId",
        ]
        || !exp_obj.values().all(Value::is_string)
    {
        return Err(study_err("STUDY_EXPORT_TRUST_INVALID", None));
    }
    let parsed = ExportExpected {
        issuer_id: exp_obj["issuerId"].as_str().unwrap().to_string(),
        export_id: exp_obj["exportId"].as_str().unwrap().to_string(),
        study_id: exp_obj["studyId"].as_str().unwrap().to_string(),
        report_revision_id: exp_obj["reportRevisionId"].as_str().unwrap().to_string(),
        report_content_hash: exp_obj["reportContentHash"].as_str().unwrap().to_string(),
    };
    Ok((anchors_arr, parsed, expected))
}

fn verify_export_parts(
    parts: ParsedExportBundle,
    anchors: &[Value],
    expected: &ExportExpected,
    api_version: StudyApiVersion,
    original_receipt_bytes: Option<&[u8]>,
) -> Result<VerifiedStudyExport, AppError> {
    let effective_ver = match api_version {
        StudyApiVersion::V6 => StudyApiVersion::V6,
        StudyApiVersion::V5 => StudyApiVersion::V5,
        _ => StudyApiVersion::V4,
    };
    let canon_receipt = canonical_receipt_bytes(&parts.receipt)
        .map_err(|_| study_err("STUDY_EXPORT_VERIFICATION_FAILED", None))?;
    if let Some(orig) = original_receipt_bytes
        && orig != canon_receipt.as_slice()
    {
        return Err(study_err("STUDY_EXPORT_VERIFICATION_FAILED", None));
    }
    let manifest = verify_versioned_export(
        effective_ver,
        &parts.manifest_bytes,
        &parts.receipt,
        &parts.files,
        anchors,
        expected,
    )
    .map_err(|_| study_err("STUDY_EXPORT_VERIFICATION_FAILED", None))?;

    let rver = match manifest["schemaVersion"].as_str() {
        Some("lca.study-export-manifest.v4") => StudyRendererVersion::V3,
        Some("lca.study-export-manifest.v3") => StudyRendererVersion::V2,
        _ => StudyRendererVersion::V1,
    };
    if manifest["renderer"]["artifactHash"].as_str() != Some(rver.artifact_hash()) {
        return Err(study_err("STUDY_EXPORT_RENDERER_MISMATCH", None));
    }
    let proj_file = parts
        .files
        .iter()
        .find(|f| f.path == "projection.json")
        .unwrap();
    let html_file = parts
        .files
        .iter()
        .find(|f| f.path == "report.html")
        .unwrap();
    let proj_str = std::str::from_utf8(&proj_file.bytes)
        .map_err(|_| study_err("STUDY_EXPORT_RENDERER_MISMATCH", None))?;
    let view: Value = serde_json::from_str(proj_str)
        .map_err(|_| study_err("STUDY_EXPORT_RENDERER_MISMATCH", None))?;
    validate_report_view(rver, &view)
        .map_err(|_| study_err("STUDY_EXPORT_RENDERER_MISMATCH", None))?;
    validate_export_view_bindings(&view, &manifest)
        .map_err(|_| study_err("STUDY_EXPORT_RENDERER_MISMATCH", None))?;
    let proj_desc = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"].as_str() == Some("projection.json"))
        .unwrap();
    let render_ctx = json!({
        "exportId": manifest["exportId"],
        "projectionHash": proj_desc["sha256"],
        "verificationAtGeneration": "verified_by_trusted_exporter",
    });
    validate_render_context(&render_ctx).unwrap();
    let rendered = render_report(rver, &view, &render_ctx).unwrap();
    if rendered.as_bytes() != html_file.bytes.as_slice() {
        return Err(study_err("STUDY_EXPORT_RENDERER_MISMATCH", None));
    }
    Ok(VerifiedStudyExport {
        manifest,
        manifest_bytes: parts.manifest_bytes,
        receipt_bytes: canon_receipt,
        files: parts.files,
    })
}

fn verify_study_export_directory(
    directory: &Path,
    anchors: &[Value],
    expected: &ExportExpected,
    api_version: StudyApiVersion,
) -> Result<VerifiedStudyExport, AppError> {
    let dir_err = || study_err("STUDY_EXPORT_DIRECTORY_INVALID", None);
    let meta = fs::symlink_metadata(directory).map_err(|_| dir_err())?;
    if !meta.is_dir() {
        return Err(dir_err());
    }
    let mut names: Vec<String> = fs::read_dir(directory)
        .map_err(|_| dir_err())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let expected_names: Vec<String> = EXPORT_DIR_FILES.iter().map(|s| (*s).to_string()).collect();
    if names != expected_names {
        return Err(dir_err());
    }
    let manifest_bytes = read_study_bytes(
        &directory.join("export-manifest.json"),
        STUDY_REQUEST_LIMIT,
        false,
    )?;
    let receipt_raw = read_study_bytes(
        &directory.join("export-receipt.json"),
        STUDY_REQUEST_LIMIT,
        false,
    )?;
    let receipt: Value =
        serde_json::from_slice(&receipt_raw).map_err(|_| study_err("STUDY_INPUT_INVALID", None))?;
    let html_bytes = read_study_bytes(&directory.join("report.html"), STUDY_ARTIFACT_LIMIT, false)?;
    let proj_bytes = read_study_bytes(
        &directory.join("projection.json"),
        STUDY_ARTIFACT_LIMIT,
        false,
    )?;
    let parts = ParsedExportBundle {
        manifest_bytes,
        receipt,
        files: vec![
            ExportFile {
                path: "report.html".to_string(),
                bytes: html_bytes,
            },
            ExportFile {
                path: "projection.json".to_string(),
                bytes: proj_bytes,
            },
        ],
    };
    verify_export_parts(parts, anchors, expected, api_version, Some(&receipt_raw))
}

fn publish_study_export(
    directory: &Path,
    verified: &VerifiedStudyExport,
) -> Result<Vec<Value>, AppError> {
    match fs::symlink_metadata(directory) {
        Ok(_) => return Err(study_err("STUDY_OUTPUT_EXISTS", None)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(study_err("STUDY_OUTPUT_WRITE_FAILED", None)),
    }
    let parent = directory
        .parent()
        .ok_or_else(|| study_err("STUDY_OUTPUT_WRITE_FAILED", None))?;
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let stage = parent.join(format!(
        ".study-export-{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let stage_res = mkdir_mode_700(parent)
        .and_then(|()| fs::create_dir(&stage))
        .and_then(|()| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&stage, fs::Permissions::from_mode(0o700));
            }
            let mut all_files: Vec<(&str, &[u8])> =
                vec![("export-manifest.json", &verified.manifest_bytes)];
            for f in &verified.files {
                all_files.push((f.path.as_str(), &f.bytes));
            }
            all_files.push(("export-receipt.json", &verified.receipt_bytes));
            let mut outputs = Vec::with_capacity(all_files.len());
            for (name, bytes) in all_files {
                let out_file = stage.join(name);
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&out_file)
                    .and_then(|mut handle| {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = handle.set_permissions(fs::Permissions::from_mode(0o600));
                        }
                        handle.write_all(bytes).and_then(|()| handle.sync_all())
                    })?;
                outputs.push(json!({
                    "path": directory.join(name).to_string_lossy(),
                    "sha256": sha256_hex(bytes),
                    "byteSize": bytes.len(),
                }));
            }
            fs::rename(&stage, directory).map(|()| outputs)
        });
    stage_res.map_err(|_| {
        let details = if stage.exists() {
            json!({
                "stagingDirectory": stage.to_string_lossy(),
                "stagingDisposition": "retained-inspect-before-cleanup",
                "stagingIdentity": "unverified-after-failure",
            })
        } else {
            json!({})
        };
        study_err("STUDY_OUTPUT_WRITE_FAILED", Some(details))
    })
}

#[allow(clippy::too_many_arguments)]
fn run_study_export_files(
    action: &str,
    anchors_file: &Path,
    expected_file: &Path,
    directory: Option<&Path>,
    bundle_file: Option<&Path>,
    input_file: Option<&Path>,
    output_dir: Option<&Path>,
    timeout_ms: u64,
    api_version: StudyApiVersion,
    download_kind: &str,
    ctx: &StudyCommandContext<'_>,
) -> Result<Value, AppError> {
    let (anchors, expected, expected_val) = read_study_export_trust(anchors_file, expected_file)?;
    let mut outputs: Option<Vec<Value>> = None;
    let mut auth_at_download: Option<Value> = None;
    let verified = if action == "verify" {
        if let Some(dir) = directory {
            verify_study_export_directory(dir, &anchors, &expected, api_version)?
        } else {
            let raw = read_study_bytes(bundle_file.unwrap(), STUDY_ARTIFACT_LIMIT, false)?;
            let eff = match api_version {
                StudyApiVersion::V6 => StudyApiVersion::V6,
                StudyApiVersion::V5 => StudyApiVersion::V5,
                _ => StudyApiVersion::V4,
            };
            let parts = parse_export_bundle(eff, &raw)
                .map_err(|_| study_err("STUDY_EXPORT_VERIFICATION_FAILED", None))?;
            verify_export_parts(parts, &anchors, &expected, api_version, None)?
        }
    } else {
        let in_path = input_file.unwrap();
        let out_dir = output_dir.unwrap();
        let input = read_study_json(in_path, STUDY_REQUEST_LIMIT, false)?;
        let sel_ok = if let Some(obj) = input.as_object() {
            if api_version == StudyApiVersion::V3 {
                obj.get("studyId").and_then(Value::as_str) == Some(expected.study_id.as_str())
                    && obj
                        .get("artifactRef")
                        .and_then(|r| r.get("type"))
                        .and_then(Value::as_str)
                        == Some("reportExportBundle")
            } else if download_kind == "export" {
                obj.get("exportId").and_then(Value::as_str) == Some(expected.export_id.as_str())
            } else {
                obj.get("shareId").is_some_and(Value::is_string)
            }
        } else {
            false
        };
        if !sel_ok {
            return Err(study_err("STUDY_EXPORT_SELECTION", None));
        }
        if out_dir.exists() {
            return Err(study_err("STUDY_OUTPUT_EXISTS", None));
        }
        let scratch = std::env::temp_dir().join(format!(
            "tiangong-study-export-{}-{}",
            std::process::id(),
            random_uuid_v4()
        ));
        mkdir_mode_700(&scratch).unwrap();
        let dl_res = (|| -> Result<VerifiedStudyExport, AppError> {
            let bundle_path = scratch.join("bundle.json");
            let op = if api_version == StudyApiVersion::V3 {
                "artifact.read".to_string()
            } else {
                format!("{download_kind}.download")
            };
            let dl = run_study_request(
                &op,
                &input,
                &StudyRequestOpts {
                    api_version: Some(api_version),
                    timeout_ms,
                    state_dir: None,
                    recover_file: None,
                    output_path: Some(&bundle_path),
                    force: false,
                },
                ctx,
            )?;
            let bundle_bytes = fs::read(&bundle_path).unwrap();
            let eff = match api_version {
                StudyApiVersion::V6 => StudyApiVersion::V6,
                StudyApiVersion::V5 => StudyApiVersion::V5,
                _ => StudyApiVersion::V4,
            };
            let parts = parse_export_bundle(eff, &bundle_bytes)
                .map_err(|_| study_err("STUDY_EXPORT_VERIFICATION_FAILED", None))?;
            let ver = verify_export_parts(parts, &anchors, &expected, api_version, None)?;
            if api_version != StudyApiVersion::V3 {
                let record = &dl["data"][download_kind];
                let env_val: Value = serde_json::from_slice(&bundle_bytes).unwrap();
                let expected_manifest_sv = match api_version {
                    StudyApiVersion::V6 => "lca.study-export-manifest.v4",
                    StudyApiVersion::V5 => "lca.study-export-manifest.v3",
                    _ => "lca.study-export-manifest.v2",
                };
                if env_val["schemaVersion"] != record["bundleRef"]["schemaVersion"]
                    || ver.manifest["schemaVersion"].as_str() != Some(expected_manifest_sv)
                {
                    return Err(study_err("STUDY_EXPORT_SELECTION", None));
                }
                let fin_id = if download_kind == "export" {
                    &record["finalization"]["finalizationId"]
                } else {
                    &record["finalizationId"]
                };
                let proj = ver.manifest["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["path"].as_str() == Some("projection.json"))
                    .unwrap();
                let receipt_ok = download_kind != "export"
                    || canonical_receipt_bytes(&record["receipt"])
                        .is_ok_and(|b| b == ver.receipt_bytes);
                if record["studyId"].as_str() != Some(expected.study_id.as_str())
                    || record["reportRevisionId"].as_str()
                        != Some(expected.report_revision_id.as_str())
                    || record["reportContentHash"].as_str()
                        != Some(expected.report_content_hash.as_str())
                    || record["exportId"].as_str() != Some(expected.export_id.as_str())
                    || !ver.manifest["finalization"].is_object()
                    || ver.manifest["finalization"]["finalizationId"] != *fin_id
                    || record["projectionRef"]["contentHash"] != proj["sha256"]
                    || !receipt_ok
                {
                    return Err(study_err("STUDY_EXPORT_SELECTION", None));
                }
                let res_id_key = if download_kind == "export" {
                    "exportId"
                } else {
                    "shareId"
                };
                auth_at_download = Some(json!({
                    "operation": op,
                    "resourceId": input[res_id_key],
                    "scope": "server-authorized-exact-bundle-at-download",
                }));
            }
            outputs = Some(publish_study_export(out_dir, &ver)?);
            Ok(ver)
        })();
        let _ = fs::remove_dir_all(&scratch);
        dl_res?
    };

    let mut report = Map::new();
    report.insert(
        "schemaVersion".to_string(),
        Value::String("tiangong.cli.study-export-verification.v1".to_string()),
    );
    report.insert("signatureVerified".to_string(), Value::Bool(true));
    report.insert("filesVerified".to_string(), Value::Bool(true));
    report.insert("rendererMatched".to_string(), Value::Bool(true));
    report.insert(
        "scope".to_string(),
        Value::String("detached-bytes-and-renderer-consistency".to_string()),
    );
    report.insert(
        "currentAccess".to_string(),
        Value::String("not-checked-offline".to_string()),
    );
    report.insert(
        "currentReview".to_string(),
        Value::String("not-checked-offline".to_string()),
    );
    for (k, v) in expected_val.as_object().unwrap() {
        report.insert(k.clone(), v.clone());
    }
    if let Some(fin) = verified.manifest.get("finalization") {
        report.insert("historicalFinalization".to_string(), fin.clone());
    }
    if let Some(auth) = auth_at_download {
        report.insert("authorizationAtDownload".to_string(), auth);
    }
    if let Some(outs) = outputs {
        report.insert("outputs".to_string(), Value::Array(outs));
    }
    Ok(Value::Object(report))
}

// --- CLI arg parser & entrypoint (mirrors src/commands/study.ts) ---

struct StudyArgs {
    positionals: Vec<String>,
    bools: BTreeSet<String>,
    strs: BTreeMap<String, String>,
}

fn parse_study_args(args: &[String]) -> Result<StudyArgs, AppError> {
    let bool_opts = ["help", "json", "force"];
    let str_opts = [
        "input",
        "intent-file",
        "state-dir",
        "output",
        "timeout-ms",
        "wait-ms",
        "poll-ms",
        "api-version",
        "anchors",
        "expected",
        "directory",
        "bundle",
        "output-dir",
    ];
    let mut positionals = Vec::new();
    let mut bools = BTreeSet::new();
    let mut strs = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            positionals.extend(args[i + 1..].iter().cloned());
            break;
        }
        if arg == "-h" {
            bools.insert("help".to_string());
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--") {
            let (name, inline) = match rest.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (rest, None),
            };
            if bool_opts.contains(&name) {
                if inline.is_some() {
                    return Err(study_err("INVALID_ARGS", None));
                }
                bools.insert(name.to_string());
                i += 1;
                continue;
            }
            if str_opts.contains(&name) {
                let val = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        if i >= args.len() {
                            return Err(study_err("INVALID_ARGS", None));
                        }
                        args[i].clone()
                    }
                };
                strs.insert(name.to_string(), val);
                i += 1;
                continue;
            }
            return Err(study_err("INVALID_ARGS", None));
        }
        if arg.starts_with('-') && arg.len() > 1 {
            return Err(study_err("INVALID_ARGS", None));
        }
        positionals.push(arg.clone());
        i += 1;
    }
    Ok(StudyArgs {
        positionals,
        bools,
        strs,
    })
}

fn parse_bounded_int(raw: Option<&String>, fallback: u64, min: u64) -> Result<u64, AppError> {
    let Some(s) = raw else {
        return Ok(fallback);
    };
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(study_err("INVALID_ARGS", None));
    }
    let val = s
        .parse::<u64>()
        .map_err(|_| study_err("INVALID_ARGS", None))?;
    if val < min || val > 60_000 {
        return Err(study_err("INVALID_ARGS", None));
    }
    Ok(val)
}

pub fn run_study_command(args: &[String], ctx: &StudyCommandContext<'_>) -> CliResult {
    match run_study_inner(args, ctx) {
        Ok(res) => res,
        Err(err) => study_cli_failure(&err, ctx.emit_json_stdout),
    }
}

fn run_study_inner(args: &[String], ctx: &StudyCommandContext<'_>) -> Result<CliResult, AppError> {
    let parsed = parse_study_args(args)?;
    let action = parsed.positionals.join(" ");
    if parsed.bools.contains("help") || action.is_empty() {
        return Ok(CliResult {
            exit_code: 0,
            stdout: STUDY_HELP.to_string(),
            stderr: String::new(),
        });
    }
    let json_flag = parsed.bools.contains("json");
    let force_flag = parsed.bools.contains("force");
    let ver_flag = parsed.strs.get("api-version").map(String::as_str);
    if let Some(vf) = ver_flag
        && !matches!(vf, "2" | "3" | "4" | "5" | "6")
    {
        return Err(study_err("INVALID_ARGS", None));
    }

    if matches!(action.as_str(), "schema request" | "schema response") {
        let has_extra_bool = parsed.bools.iter().any(|k| k != "json");
        let has_extra_str = parsed.strs.keys().any(|k| k != "api-version");
        if ver_flag != Some("6") || has_extra_bool || has_extra_str {
            return Err(study_err("INVALID_ARGS", None));
        }
        let schema_str = if parsed.positionals[1] == "request" {
            V6_REQUEST_SCHEMA_RAW
        } else {
            V6_RESPONSE_SCHEMA_RAW
        };
        return Ok(CliResult {
            exit_code: 0,
            stdout: schema_str.to_string(),
            stderr: String::new(),
        });
    }

    if matches!(
        action.as_str(),
        "export verify" | "export download" | "share download"
    ) {
        if ver_flag == Some("2") || (action == "share download" && ver_flag == Some("3")) {
            return Err(study_err("UNSUPPORTED_SCHEMA", None));
        }
        if !parsed.strs.contains_key("anchors")
            || !parsed.strs.contains_key("expected")
            || parsed.strs.contains_key("output")
            || force_flag
            || parsed.strs.contains_key("intent-file")
            || parsed.strs.contains_key("wait-ms")
            || parsed.strs.contains_key("poll-ms")
        {
            return Err(study_err("INVALID_ARGS", None));
        }
        if action == "export verify" {
            if parsed.strs.contains_key("directory") == parsed.strs.contains_key("bundle")
                || parsed.strs.contains_key("input")
                || parsed.strs.contains_key("output-dir")
            {
                return Err(study_err("INVALID_ARGS", None));
            }
        } else if !parsed.strs.contains_key("input")
            || !parsed.strs.contains_key("output-dir")
            || parsed.strs.contains_key("bundle")
            || parsed.strs.contains_key("directory")
        {
            return Err(study_err("INVALID_ARGS", None));
        }
        let api_ver = match ver_flag {
            Some("6") => StudyApiVersion::V6,
            Some("5") => StudyApiVersion::V5,
            Some("4") => StudyApiVersion::V4,
            _ if action == "share download" => StudyApiVersion::V4,
            _ => StudyApiVersion::V3,
        };
        let timeout_ms = parse_bounded_int(parsed.strs.get("timeout-ms"), 30_000, 1)?;
        let report = run_study_export_files(
            if action == "export verify" {
                "verify"
            } else {
                "download"
            },
            &resolve_path(ctx.cwd, &parsed.strs["anchors"]),
            &resolve_path(ctx.cwd, &parsed.strs["expected"]),
            parsed
                .strs
                .get("directory")
                .map(|p| resolve_path(ctx.cwd, p))
                .as_deref(),
            parsed
                .strs
                .get("bundle")
                .map(|p| resolve_path(ctx.cwd, p))
                .as_deref(),
            parsed
                .strs
                .get("input")
                .map(|p| resolve_path(ctx.cwd, p))
                .as_deref(),
            parsed
                .strs
                .get("output-dir")
                .map(|p| resolve_path(ctx.cwd, p))
                .as_deref(),
            timeout_ms,
            api_ver,
            if action == "share download" {
                "share"
            } else {
                "export"
            },
            ctx,
        )?;
        let stdout = if json_flag {
            format!("{}\n", serde_json::to_string(&report).unwrap())
        } else {
            format!(
                "LCA calculation export verification\n{}\n",
                serde_json::to_string_pretty(&report).unwrap()
            )
        };
        return Ok(CliResult {
            exit_code: 0,
            stdout,
            stderr: String::new(),
        });
    }

    if ["anchors", "expected", "directory", "bundle", "output-dir"]
        .iter()
        .any(|k| parsed.strs.contains_key(*k))
    {
        return Err(study_err("INVALID_ARGS", None));
    }

    let first = parsed.positionals[0].as_str();
    if matches!(
        first,
        "analysis" | "report" | "export" | "review" | "comment" | "share" | "method"
    ) && report_command_op(&action).is_none()
        && review_command_op(&action).is_none()
        && advanced_command_op(&action).is_none()
        && method_command_op(&action).is_none()
    {
        return Err(study_err("CAPABILITY_UNAVAILABLE", None));
    }
    if first == "method" && ver_flag != Some("6") {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if ver_flag == Some("6") && method_command_op(&action).is_none() {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    let advanced_only = action == "analysis parameters";
    if advanced_only && ver_flag.is_some() && ver_flag != Some("5") {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if ver_flag == Some("5") && advanced_command_op(&action).is_none() {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    let recovering = action == "request recover";
    let waiting = matches!(
        action.as_str(),
        "task wait" | "analysis task wait" | "method assessment task wait"
    );
    let reporting = report_command_op(&action).is_some();
    let reviewing =
        review_command_op(&action).is_some() && core_command_op(&action).is_none() && !reporting;
    if recovering && ver_flag.is_some() {
        return Err(study_err("INVALID_ARGS", None));
    }
    if reviewing && ver_flag.is_some_and(|v| !matches!(v, "4" | "5" | "6")) {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if reporting && ver_flag == Some("2") {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if ver_flag == Some("4") && action != "capabilities" && review_command_op(&action).is_none() {
        return Err(study_err("UNSUPPORTED_SCHEMA", None));
    }
    if ver_flag.is_some_and(|v| !matches!(v, "4" | "5" | "6"))
        && !reporting
        && !reviewing
        && !matches!(
            action.as_str(),
            "capabilities"
                | "resources"
                | "task get"
                | "task wait"
                | "task cancel"
                | "artifact download"
        )
    {
        return Err(study_err("INVALID_ARGS", None));
    }

    let api_ver = if recovering {
        None
    } else if ver_flag == Some("6") {
        Some(StudyApiVersion::V6)
    } else if advanced_only || ver_flag == Some("5") {
        Some(StudyApiVersion::V5)
    } else if reviewing || ver_flag == Some("4") {
        Some(StudyApiVersion::V4)
    } else if reporting || ver_flag == Some("3") {
        Some(StudyApiVersion::V3)
    } else {
        Some(StudyApiVersion::V2)
    };

    let op_opt = match api_ver {
        Some(StudyApiVersion::V6) => method_command_op(&action),
        Some(StudyApiVersion::V5) => advanced_command_op(&action),
        Some(StudyApiVersion::V4) => {
            if action == "capabilities" {
                Some("capability.read")
            } else {
                review_command_op(&action)
            }
        }
        Some(StudyApiVersion::V2 | StudyApiVersion::V3) => {
            core_command_op(&action).or_else(|| report_command_op(&action))
        }
        None => None,
    };

    if op_opt.is_none() && !recovering {
        return Err(study_err("INVALID_ARGS", None));
    }
    if (recovering
        && (!parsed.strs.contains_key("intent-file")
            || parsed.strs.contains_key("input")
            || parsed.strs.contains_key("output")
            || force_flag))
        || (!recovering && parsed.strs.contains_key("intent-file"))
        || (force_flag && action != "artifact download")
        || (!waiting
            && (parsed.strs.contains_key("wait-ms") || parsed.strs.contains_key("poll-ms")))
    {
        return Err(study_err("INVALID_ARGS", None));
    }
    if !recovering && op_opt != Some("capability.read") && !parsed.strs.contains_key("input") {
        return Err(study_err("STUDY_INPUT_REQUIRED", None));
    }

    let timeout_ms = parse_bounded_int(parsed.strs.get("timeout-ms"), 30_000, 1)?;
    let input = if recovering {
        read_study_intent(&resolve_path(ctx.cwd, &parsed.strs["intent-file"]))?.request
    } else if let Some(in_f) = parsed.strs.get("input") {
        read_study_json(&resolve_path(ctx.cwd, in_f), STUDY_REQUEST_LIMIT, false)?
    } else {
        json!({})
    };
    let selected_op = if recovering {
        input["operation"].as_str().unwrap_or("").to_string()
    } else {
        op_opt.unwrap().to_string()
    };
    let out_path = parsed.strs.get("output").map(|p| resolve_path(ctx.cwd, p));
    let req_opts = StudyRequestOpts {
        api_version: api_ver,
        timeout_ms,
        state_dir: parsed.strs.get("state-dir").map(String::as_str),
        recover_file: parsed.strs.get("intent-file").map(String::as_str),
        output_path: out_path.as_deref(),
        force: force_flag,
    };

    let wait_budget = if waiting {
        parse_bounded_int(parsed.strs.get("wait-ms"), 30_000, 0)?
    } else {
        0
    };
    let wait_deadline = Instant::now() + Duration::from_millis(wait_budget);
    let mut report = run_study_request(&selected_op, &input, &req_opts, ctx)?;
    if waiting {
        let poll_ms = parse_bounded_int(parsed.strs.get("poll-ms"), 1000, 1)?;
        loop {
            let status = report["data"]["value"]["execution"]["status"]
                .as_str()
                .unwrap_or("");
            if matches!(
                status,
                "completed" | "failed" | "cancelled" | "blocked" | "stale"
            ) {
                report["waiting"] = Value::Bool(false);
                break;
            }
            let rem = wait_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                report["waiting"] = Value::Bool(true);
                break;
            }
            let sleep_dur = rem.min(Duration::from_millis(poll_ms));
            std::thread::sleep(sleep_dur);
            let rem_after = wait_deadline.saturating_duration_since(Instant::now());
            if rem_after.is_zero() {
                report["waiting"] = Value::Bool(true);
                break;
            }
            let next_timeout = (rem_after.as_millis() as u64).min(timeout_ms).max(1);
            report = run_study_request(
                &selected_op,
                &input,
                &StudyRequestOpts {
                    timeout_ms: next_timeout,
                    ..req_opts
                },
                ctx,
            )?;
        }
    }

    let failed_task = waiting
        && matches!(
            report["data"]["value"]["execution"]["status"].as_str(),
            Some("failed" | "cancelled" | "blocked" | "stale")
        );
    let stdout = if json_flag {
        format!("{}\n", serde_json::to_string(&report).unwrap())
    } else {
        format!(
            "LCA calculation: {}\n{}\n",
            report["operation"].as_str().unwrap_or(""),
            serde_json::to_string_pretty(&report).unwrap()
        )
    };
    Ok(CliResult {
        exit_code: if failed_task { 1 } else { 0 },
        stdout,
        stderr: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::base64url_encode;
    use crate::study_contract::{
        base64_std_encode, base64_url_encode, canonical_bytes, domain_bytes,
    };
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    const U1: &str = "11111111-1111-4111-8111-111111111111";
    const U2: &str = "22222222-2222-4222-8222-222222222222";
    const T0: &str = "2026-11-03T00:00:00Z";
    const T1: &str = "2026-11-03T00:10:00Z";
    const V3_FIXTURE_RAW: &str =
        include_str!("../assets/study-renderer/v3/package/methodProtocol.fixture.json");
    const ED25519_SPKI_PREFIX: [u8; 12] = [
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];

    fn h(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    fn s_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "tg-cli-study-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_jwt(claims: &Value) -> String {
        let hdr = base64url_encode(b"{\"alg\":\"RS256\"}");
        let pay = base64url_encode(serde_json::to_string(claims).unwrap().as_bytes());
        format!("{hdr}.{pay}.sig")
    }

    type HttpHandler = dyn FnMut(&str, &str, Option<&[u8]>) -> Result<RawHttpResponse, AppError>;

    struct DynamicHttp {
        handler: RefCell<Box<HttpHandler>>,
    }

    impl DynamicHttp {
        fn new(
            f: impl FnMut(&str, &str, Option<&[u8]>) -> Result<RawHttpResponse, AppError> + 'static,
        ) -> Self {
            Self {
                handler: RefCell::new(Box::new(f)),
            }
        }
    }

    impl HttpTransport for DynamicHttp {
        fn request_raw(
            &self,
            method: &str,
            url: &str,
            _headers: &[(String, String)],
            body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            (self.handler.borrow_mut())(method, url, body)
        }
    }

    fn json_resp(status: u16, val: &Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: serde_json::to_vec(val).unwrap(),
        })
    }

    fn make_env(dir: &Path, token: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:54321".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "sb_publishable_test".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), token.to_string()),
            (
                "XDG_STATE_HOME".to_string(),
                dir.join("state").to_string_lossy().into_owned(),
            ),
        ])
    }

    fn calc_ref() -> Value {
        json!({
            "kind": "calculation_contract",
            "schema": "lca.calculation-contract.v1",
            "sha256": h('c'),
        })
    }

    fn ref_obj(ty: &str, sv: &str, sz: u64, sha: &str) -> Value {
        json!({
            "type": ty,
            "id": "art-1",
            "schemaVersion": sv,
            "mediaType": "application/json",
            "contentHash": sha,
            "digestScope": "artifact_bytes_sha256",
            "byteSize": sz,
        })
    }

    struct SignedExportFixture {
        bundle_bytes: Vec<u8>,
        anchors: Value,
        expected: Value,
        manifest: Value,
        receipt: Value,
        projection_sha: String,
    }

    fn build_signed_export(rver: StudyRendererVersion, finalized: bool) -> SignedExportFixture {
        let mut view = match rver {
            StudyRendererVersion::V3 => {
                let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
                let mut v = fx["view"].clone();
                v["snapshot"]["finalization"] = json!("finalized");
                v
            }
            StudyRendererVersion::V2 | StudyRendererVersion::V1 => {
                let mut f = json!({
                    "factId": "fact-1",
                    "label": "Climate",
                    "runIds": [U1],
                    "methodRef": { "id": "m1", "version": "01.00.000" },
                    "canonicalValue": "1",
                    "unit": "kg",
                    "coverage": "complete",
                    "provenance": { "type": "runResult", "id": "rr-1", "contentHash": h('d') }
                });
                if rver == StudyRendererVersion::V2 {
                    f["reasonCodes"] = json!([]);
                }
                json!({
                    "schemaVersion": rver.view_schema(),
                    "rendererVersion": rver.renderer_version(),
                    "report": {
                        "studyId": U1,
                        "reportRevisionId": U2,
                        "contentHash": h('a'),
                        "title": "Test Report",
                        "generatedAt": T0
                    },
                    "definition": {
                        "goal": "Goal",
                        "functionalUnit": { "amount": "1", "unit": "kg", "referenceFlowId": "f1" },
                        "boundary": "Gate",
                        "methodRefs": [{ "id": "m1", "version": "01.00.000", "name": "Climate", "unit": "kg" }]
                    },
                    "runs": [{
                        "runId": U1,
                        "scenarioRevisionId": U2,
                        "label": "Base",
                        "inputHash": h('b'),
                        "profileId": "lca.study-explicit-v1",
                        "calculationContractRef": calc_ref()
                    }],
                    "facts": [f],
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
                        "review": "unreviewed",
                        "reviewIds": [],
                        "finalization": if finalized { "finalized" } else { "not_finalized" }
                    }
                })
            }
        };
        if !finalized {
            view["snapshot"]["finalization"] = json!("not_finalized");
        }
        let proj_bytes = canonical_bytes(&view).unwrap();
        let canon_view: Value = serde_json::from_slice(&proj_bytes).unwrap();
        let proj_sha = sha256_hex(&proj_bytes);
        let html = render_report(
            rver,
            &canon_view,
            &json!({
                "exportId": "exp-1",
                "projectionHash": proj_sha,
                "verificationAtGeneration": "verified_by_trusted_exporter"
            }),
        )
        .unwrap();
        let html_bytes = html.as_bytes();
        let (manifest_sv, bundle_sv) = match (rver, finalized) {
            (StudyRendererVersion::V3, _) => {
                ("lca.study-export-manifest.v4", "lca.study-export-bundle.v4")
            }
            (StudyRendererVersion::V2, _) => {
                ("lca.study-export-manifest.v3", "lca.study-export-bundle.v3")
            }
            (StudyRendererVersion::V1, true) => {
                ("lca.study-export-manifest.v2", "lca.study-export-bundle.v2")
            }
            (StudyRendererVersion::V1, false) => {
                ("lca.study-export-manifest.v1", "lca.study-export-bundle.v1")
            }
        };
        let sid = view["report"]["studyId"].clone();
        let rid = view["report"]["reportRevisionId"].clone();
        let rch = view["report"]["contentHash"].clone();
        let gen_at = view["report"]["generatedAt"].clone();
        let mut manifest = json!({
            "schemaVersion": manifest_sv,
            "issuerId": "iss-1",
            "exportId": "exp-1",
            "studyId": sid,
            "reportRevisionId": rid,
            "reportContentHash": rch,
            "actorId": "act-1",
            "clientId": null,
            "grantEpoch": 1,
            "policyId": "lca.study-report-disclosure.v1",
            "disclosureContextHash": h('e'),
            "generatedAt": gen_at,
            "validitySnapshot": { "status": view["snapshot"]["validity"], "checkedAt": view["snapshot"]["checkedAt"], "reasonCodes": [] },
            "reviewIds": [],
            "renderer": {
                "version": rver.renderer_version(),
                "viewModelVersion": rver.view_schema(),
                "artifactHash": rver.artifact_hash(),
            },
            "files": [
                { "path": "report.html", "mediaType": "text/html", "sha256": sha256_hex(html_bytes), "byteSize": html_bytes.len() },
                { "path": "projection.json", "mediaType": "application/json", "sha256": proj_sha, "byteSize": proj_bytes.len() },
            ]
        });
        if finalized {
            manifest["finalization"] = json!({
                "studyId": sid,
                "reportRevisionId": rid,
                "reportContentHash": rch,
                "finalizationId": "fin-1",
                "actorId": U1,
                "profileId": "lca.study-report-unreviewed.v1",
                "expectedReviewStateHash": h('f'),
                "acceptedReviewIds": [],
                "finalizedAt": gen_at,
            });
        }
        let kp_pkcs8 =
            Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(kp_pkcs8.as_ref()).unwrap();
        let mut spki_der = Vec::from(ED25519_SPKI_PREFIX);
        spki_der.extend_from_slice(kp.public_key().as_ref());
        let mbytes = canonical_bytes(&manifest).unwrap();
        let signed = domain_bytes("lca.study-export-signature.v1", &manifest).unwrap();
        let receipt = json!({
            "schemaVersion": "lca.study-export-receipt.v2",
            "keyId": "k1",
            "algorithm": "Ed25519",
            "manifestHash": sha256_hex(&signed),
            "signature": base64_url_encode(kp.sign(&signed).as_ref()),
        });
        let bundle = json!({
            "schemaVersion": bundle_sv,
            "manifestBase64": base64_std_encode(&mbytes),
            "receipt": receipt,
            "files": [
                { "path": "report.html", "encoding": "base64", "bytes": base64_std_encode(html_bytes) },
                { "path": "projection.json", "encoding": "base64", "bytes": base64_std_encode(&proj_bytes) },
            ]
        });
        let anchors = json!([{
            "issuerId": "iss-1",
            "keyId": "k1",
            "publicKeySpki": base64_url_encode(&spki_der),
            "validFrom": "2026-01-01T00:00:00Z",
            "validUntil": "2027-01-01T00:00:00Z",
            "rendererArtifactHashes": [rver.artifact_hash()]
        }]);
        let expected = json!({
            "issuerId": "iss-1",
            "exportId": "exp-1",
            "studyId": sid,
            "reportRevisionId": rid,
            "reportContentHash": rch,
        });
        SignedExportFixture {
            bundle_bytes: canonical_bytes(&bundle).unwrap(),
            anchors,
            expected,
            manifest,
            receipt,
            projection_sha: proj_sha,
        }
    }

    #[test]
    fn study_helpers_routing_intents_endpoints_and_artifacts_cover_all_branches() {
        let dir = temp_dir("helpers");
        // assert_study_safe
        let mut deep = json!(1);
        for _ in 0..35 {
            deep = json!([deep]);
        }
        assert_eq!(
            assert_study_safe(&deep, &[], 0).unwrap_err().code,
            "STUDY_PAYLOAD_TOO_DEEP"
        );
        assert_eq!(
            assert_study_safe(&json!({"s": "tok"}), &["tok"], 0)
                .unwrap_err()
                .code,
            "STUDY_PRIVATE_PAYLOAD"
        );
        assert_eq!(
            assert_study_safe(&json!({"access_token": "x"}), &[], 0)
                .unwrap_err()
                .code,
            "STUDY_PRIVATE_PAYLOAD"
        );
        assert!(assert_study_safe(&json!({"ok": [1, "hi"]}), &["tok"], 0).is_ok());

        // Action lookup tables across v2..v6
        for a in [
            "capabilities",
            "create",
            "get",
            "list",
            "resources",
            "archive",
            "select-revision",
            "member set",
            "model source resolve",
            "model source get",
            "model prepare",
            "model get",
            "revision create",
            "revision save",
            "revision get",
            "revision freeze",
            "scenario create",
            "scenario save",
            "scenario get",
            "scenario freeze",
            "run submit",
            "run get",
            "run cancel",
            "task get",
            "task wait",
            "task cancel",
            "artifact download",
        ] {
            assert!(core_command_op(a).is_some());
        }
        assert!(core_command_op("nope").is_none());
        for a in [
            "analysis request",
            "analysis get",
            "analysis task get",
            "analysis task wait",
            "analysis task cancel",
            "report create",
            "report save",
            "report get",
            "report freeze",
            "export request",
            "export get",
            "report resources",
        ] {
            assert!(report_command_op(a).is_some());
        }
        for a in [
            "actions",
            "member set",
            "comment append",
            "comment list",
            "review record",
            "review list",
            "review delegation issue",
            "review delegation revoke",
            "review delegation list",
            "report current",
            "report view",
            "report finalize",
            "export request",
            "export get",
            "share create",
            "share get",
            "share view",
            "share revoke",
            "share list",
        ] {
            assert!(review_command_op(a).is_some());
        }
        for a in [
            "analysis parameters",
            "export download",
            "share download",
            "capabilities",
            "resources",
            "task get",
            "task wait",
            "task cancel",
            "artifact download",
            "report create",
            "share list",
        ] {
            assert!(advanced_command_op(a).is_some());
        }
        assert!(advanced_command_op("member set").is_none());
        for a in [
            "method evidence register",
            "method evidence get",
            "method assessment request",
            "method assessment get",
            "method assessment task get",
            "method assessment task wait",
            "method assessment task cancel",
            "export download",
            "share download",
            "capabilities",
            "resources",
            "task get",
            "task wait",
            "task cancel",
            "artifact download",
            "report create",
            "share list",
        ] {
            assert!(method_command_op(a).is_some());
        }
        assert!(method_command_op("member set").is_none());
        assert!(method_command_op("analysis request").is_none());

        // prepare_study_request errors & valid
        assert!(prepare_study_request("nope", &json!({}), StudyApiVersion::V2).is_err());
        assert!(prepare_study_request("capability.read", &json!(1), StudyApiVersion::V2).is_err());
        assert_eq!(
            prepare_study_request(
                "capability.read",
                &json!({"schemaVersion": "bad"}),
                StudyApiVersion::V2
            )
            .unwrap_err()
            .code,
            "UNSUPPORTED_SCHEMA"
        );
        assert_eq!(
            prepare_study_request(
                "capability.read",
                &json!({"operation": "study.read"}),
                StudyApiVersion::V2
            )
            .unwrap_err()
            .code,
            "STUDY_OPERATION_MISMATCH"
        );
        assert!(
            prepare_study_request(
                "capability.read",
                &json!({"requestId": 1}),
                StudyApiVersion::V2
            )
            .is_err()
        );
        assert!(
            prepare_study_request(
                "capability.read",
                &json!({"requestId": "bad id"}),
                StudyApiVersion::V2
            )
            .is_err()
        );
        assert!(
            prepare_study_request(
                "study.create",
                &json!({"idempotencyKey": 1}),
                StudyApiVersion::V2
            )
            .is_err()
        );
        assert!(
            prepare_study_request(
                "study.create",
                &json!({"idempotencyKey": "bad key"}),
                StudyApiVersion::V2
            )
            .is_err()
        );
        assert!(
            prepare_study_request(
                "capability.read",
                &json!({"idempotencyKey": "k"}),
                StudyApiVersion::V2
            )
            .is_err()
        );
        assert_eq!(
            prepare_study_request(
                "study.create",
                &json!({"name": "a".repeat(300_000)}),
                StudyApiVersion::V2
            )
            .unwrap_err()
            .code,
            "PAYLOAD_TOO_LARGE"
        );
        let prep_mut = prepare_study_request(
            "study.create",
            &json!({"requestId": "r1", "idempotencyKey": "k1"}),
            StudyApiVersion::V2,
        )
        .unwrap();
        assert_eq!(prep_mut["idempotencyKey"], json!("k1"));

        // read_study_bytes / read_study_json / persist_study_intent / read_study_intent
        assert!(read_study_bytes(&dir.join("missing"), 100, false).is_err());
        assert!(read_study_bytes(&dir, 100, false).is_err());
        let big_f = dir.join("big.bin");
        fs::write(&big_f, vec![b'a'; 20]).unwrap();
        assert!(read_study_bytes(&big_f, 10, false).is_err());
        let bad_utf8 = dir.join("bad.utf8");
        fs::write(&bad_utf8, [0xffu8, 0xfe]).unwrap();
        assert!(read_study_json(&bad_utf8, 100, false).is_err());
        let bad_json = dir.join("bad.json");
        fs::write(&bad_json, "{").unwrap();
        assert!(read_study_json(&bad_json, 100, false).is_err());

        let binding = StudyActorBinding {
            endpoint: "http://127.0.0.1:54321/functions/v1/app_lca_study".to_string(),
            actor_id: U1.to_string(),
            client_id: Some("cli-1".to_string()),
        };
        let req_v2 = prepare_study_request(
            "study.create",
            &json!({"requestId": "r1", "idempotencyKey": "k1", "name": "S1"}),
            StudyApiVersion::V2,
        )
        .unwrap();
        let env = make_env(&dir, "tok");
        let intent_path = persist_study_intent(&req_v2, &binding, &env, &dir, None).unwrap();
        let loaded = read_study_intent(&intent_path).unwrap();
        assert_eq!(loaded.binding, binding);
        // Same request -> STUDY_RECOVERY_REQUIRED
        assert_eq!(
            persist_study_intent(&req_v2, &binding, &env, &dir, None)
                .unwrap_err()
                .code,
            "STUDY_RECOVERY_REQUIRED"
        );
        // Different request with same idempotencyKey -> IDEMPOTENCY_CONFLICT
        let req_v2_diff = prepare_study_request(
            "study.create",
            &json!({"requestId": "r2", "idempotencyKey": "k1", "name": "S2"}),
            StudyApiVersion::V2,
        )
        .unwrap();
        assert_eq!(
            persist_study_intent(&req_v2_diff, &binding, &env, &dir, None)
                .unwrap_err()
                .code,
            "IDEMPOTENCY_CONFLICT"
        );
        // Non-v2 scope_hash & explicit state_dir
        let req_v4 = prepare_study_request(
            "comment.append",
            &json!({"requestId": "r4", "idempotencyKey": "k4"}),
            StudyApiVersion::V4,
        )
        .unwrap();
        let binding_nc = StudyActorBinding {
            client_id: None,
            ..binding.clone()
        };
        let intent_v4 =
            persist_study_intent(&req_v4, &binding_nc, &env, &dir, Some("custom-state")).unwrap();
        assert!(read_study_intent(&intent_v4).is_ok());

        // read_study_intent error branches
        assert!(read_study_intent(Path::new("/")).is_err());
        assert!(read_study_intent(&dir.join("no-parent").join("intent.json")).is_err());
        let bad_dir = dir.join("bad-intent");
        mkdir_mode_700(&bad_dir).unwrap();
        for payload in [
            json!(1),
            json!({"schemaVersion": "wrong", "binding": {}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": 1, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": 1, "actorId": "a", "clientId": null}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": 1, "clientId": null}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": 1}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": 1, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": {}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": {"operation": "study.create", "schemaVersion": "bad"}, "requestSha256": ""}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": req_v2, "requestSha256": 1}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": req_v2, "requestSha256": "wrong"}),
            json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": binding.to_json(), "request": req_v2, "requestSha256": sha256_hex(study_json(&req_v2).as_bytes())}),
        ] {
            let p = bad_dir.join("intent.json");
            fs::write(&p, serde_json::to_vec(&payload).unwrap()).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
            }
            assert!(read_study_intent(&p).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            // Loose file & dir mode checks
            let loose_dir = dir.join("loose-dir");
            fs::create_dir_all(&loose_dir).unwrap();
            fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).unwrap();
            let loose_file = loose_dir.join("intent.json");
            fs::write(&loose_file, "{}").unwrap();
            fs::set_permissions(&loose_file, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_study_bytes(&loose_file, 100, true).is_err());
            assert!(read_study_intent(&loose_file).is_err());
            // Unreadable file
            let no_read = dir.join("no-read");
            fs::write(&no_read, "x").unwrap();
            fs::set_permissions(&no_read, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(read_study_bytes(&no_read, 100, false).is_err());
            fs::set_permissions(&no_read, fs::Permissions::from_mode(0o600)).unwrap();
            // Symlink at state directory -> STUDY_STATE_INVALID & read-only parent -> STUDY_STATE_WRITE_FAILED
            let sym_state = dir.join("sym-state");
            let hash_dir = sym_state
                .join("study")
                .join("v2")
                .join(scope_hash(&binding, &req_v2));
            fs::create_dir_all(hash_dir.parent().unwrap()).unwrap();
            let target_dir = dir.join("real-target");
            fs::create_dir_all(&target_dir).unwrap();
            symlink(&target_dir, &hash_dir).unwrap();
            assert_eq!(
                persist_study_intent(
                    &req_v2,
                    &binding,
                    &env,
                    &dir,
                    Some(sym_state.to_str().unwrap())
                )
                .unwrap_err()
                .code,
                "STUDY_STATE_INVALID"
            );
            let ro_state = dir.join("ro-state");
            fs::create_dir_all(&ro_state).unwrap();
            fs::set_permissions(&ro_state, fs::Permissions::from_mode(0o500)).unwrap();
            assert_eq!(
                persist_study_intent(
                    &req_v2,
                    &binding,
                    &env,
                    &dir,
                    Some(ro_state.to_str().unwrap())
                )
                .unwrap_err()
                .code,
                "STUDY_STATE_WRITE_FAILED"
            );
            fs::set_permissions(&ro_state, fs::Permissions::from_mode(0o700)).unwrap();
            // Write fails when dir is read-only after creation -> STUDY_STATE_WRITE_FAILED
            let ro_leaf = dir.join("ro-leaf");
            let leaf_dir = ro_leaf
                .join("study")
                .join("v2")
                .join(scope_hash(&binding, &req_v2));
            mkdir_mode_700(&leaf_dir).unwrap();
            fs::write(leaf_dir.join("intent.json"), "{}").unwrap();
            let ro_leaf2 = dir.join("ro-leaf2");
            let leaf_dir2 = ro_leaf2
                .join("study")
                .join("v2")
                .join(scope_hash(&binding, &req_v2));
            mkdir_mode_700(&leaf_dir2).unwrap();
            fs::set_permissions(&leaf_dir2, fs::Permissions::from_mode(0o500)).unwrap();
            // Note: mkdir_mode_700 resets 0o700 on leaf_dir2, so test write failure via read-only file-blocker
            fs::set_permissions(&leaf_dir2, fs::Permissions::from_mode(0o700)).unwrap();
            let file_blocker = dir.join("file-blocker");
            fs::write(&file_blocker, "x").unwrap();
            assert_eq!(
                persist_study_intent(
                    &req_v2,
                    &binding,
                    &env,
                    &dir,
                    Some(file_blocker.to_str().unwrap())
                )
                .unwrap_err()
                .code,
                "STUDY_STATE_WRITE_FAILED"
            );
        }

        // endpoint_for
        assert!(endpoint_for("https://proj.supabase.co").is_ok());
        assert!(endpoint_for("http://127.0.0.1:54321/rest/v1").is_ok());
        assert!(endpoint_for("http://localhost:54321").is_ok());
        assert!(endpoint_for("http://[::1]:54321").is_ok());
        assert!(endpoint_for("not-a-url").is_err());
        assert!(endpoint_for("https://user:pass@proj.supabase.co").is_err());
        assert!(endpoint_for("https://proj.supabase.co?x=1").is_err());
        assert!(endpoint_for("https://proj.supabase.co#h").is_err());
        assert!(endpoint_for("http://example.com").is_err());
        assert!(endpoint_for("https://proj.supabase.co/extra").is_err());

        // client_binding
        let jwt_ok = make_jwt(&json!({"sub": U1, "client_id": "cli-1"}));
        assert_eq!(
            client_binding(&jwt_ok, U1, Some("cli-1")).unwrap(),
            Some("cli-1".to_string())
        );
        let jwt_nc = make_jwt(&json!({"sub": U1}));
        assert_eq!(client_binding(&jwt_nc, U1, None).unwrap(), None);
        assert!(client_binding("bad", U1, None).is_err());
        assert!(client_binding("a.!!!.c", U1, None).is_err());
        assert!(client_binding(&format!("a.{}.c", base64url_encode(b"{")), U1, None).is_err());
        assert!(client_binding(&make_jwt(&json!(1)), U1, None).is_err());
        assert!(client_binding(&make_jwt(&json!({"sub": U2})), U1, None).is_err());
        assert!(client_binding(&make_jwt(&json!({"sub": U1, "client_id": 1})), U1, None).is_err());
        assert!(client_binding(&jwt_ok, U1, Some("other")).is_err());

        // StudyAuthTransport origin mismatch & expired deadline
        let noop_http = DynamicHttp::new(|_, _, _| json_resp(200, &json!({})));
        let _ = noop_http.request_raw(
            "GET",
            "http://127.0.0.1:54321",
            &[],
            None,
            HttpRequestOptions::default(),
        );
        let auth_t = StudyAuthTransport {
            project_origin: "http://127.0.0.1:54321",
            inner: &noop_http,
            deadline: Instant::now() + Duration::from_secs(10),
            offline: false,
        };
        assert_eq!(
            auth_t
                .request_raw("GET", "not-url", &[], None, HttpRequestOptions::default())
                .unwrap_err()
                .code,
            "STUDY_DESTINATION_INVALID"
        );
        assert_eq!(
            auth_t
                .request_raw(
                    "GET",
                    "https://evil.example/auth/v1/user",
                    &[],
                    None,
                    HttpRequestOptions::default()
                )
                .unwrap_err()
                .code,
            "STUDY_DESTINATION_INVALID"
        );
        let expired_t = StudyAuthTransport {
            project_origin: "http://127.0.0.1:54321",
            inner: &noop_http,
            deadline: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            offline: false,
        };
        let _ = expired_t.request_raw(
            "GET",
            "http://127.0.0.1:54321/auth/v1/user",
            &[],
            None,
            HttpRequestOptions::default(),
        );

        // parse_study_response_envelope error paths
        let cap_req = prepare_study_request(
            "capability.read",
            &json!({"requestId": U1}),
            StudyApiVersion::V2,
        )
        .unwrap();
        assert_eq!(
            parse_study_response_envelope(
                StudyApiVersion::V2,
                &json!({"access_token": "x"}),
                &cap_req,
                200
            )
            .unwrap_err()
            .code,
            "STUDY_PRIVATE_PAYLOAD"
        );
        assert_eq!(
            parse_study_response_envelope(StudyApiVersion::V2, &json!({}), &cap_req, 200)
                .unwrap_err()
                .code,
            "STUDY_RESPONSE_INVALID"
        );
        assert_eq!(parse_study_response_envelope(StudyApiVersion::V2, &json!({"schemaVersion": STUDY_API_V2, "requestId": U2, "ok": false, "code": "NOT_FOUND", "message": "m", "retryable": false, "issues": []}), &cap_req, 404).unwrap_err().code, "STUDY_RESPONSE_SELECTION");
        assert_eq!(parse_study_response_envelope(StudyApiVersion::V2, &json!({"schemaVersion": STUDY_API_V2, "requestId": U1, "ok": false, "code": "NOT_FOUND", "message": "m", "retryable": false, "issues": []}), &cap_req, 404).unwrap_err().code, "NOT_FOUND");
        let cap_ok = json!({"schemaVersion": STUDY_API_V2, "requestId": U1, "ok": true, "data": {"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read"], "profiles": []}});
        assert_eq!(
            parse_study_response_envelope(StudyApiVersion::V2, &cap_ok, &cap_req, 500)
                .unwrap_err()
                .code,
            "STUDY_RESPONSE_INVALID"
        );
        assert_eq!(
            parse_study_response_envelope(
                StudyApiVersion::V2,
                &cap_ok,
                &json!({"requestId": U1}),
                200
            )
            .unwrap_err()
            .code,
            "STUDY_RESPONSE_SELECTION"
        );
        let list_req = prepare_study_request(
            "study.list",
            &json!({"requestId": U1, "limit": 1}),
            StudyApiVersion::V2,
        )
        .unwrap();
        assert_eq!(
            parse_study_response_envelope(StudyApiVersion::V2, &cap_ok, &list_req, 200)
                .unwrap_err()
                .code,
            "STUDY_RESPONSE_SELECTION"
        );

        // verify_study_artifact & write_artifact_output
        let art_bytes = b"hello-artifact";
        let art_sha = sha256_hex(art_bytes);
        let art_b64 = base64_std_encode(art_bytes);
        let art_req = json!({
            "schemaVersion": STUDY_API_V2,
            "operation": "artifact.read",
            "studyId": U1,
            "artifactRef": ref_obj("runResult", "lca.run-result.v1", art_bytes.len() as u64, &art_sha)
        });
        let art_data = json!({
            "studyId": U1,
            "artifactRef": art_req["artifactRef"],
            "encoding": "base64",
            "bytes": art_b64
        });
        assert_eq!(
            verify_study_artifact(&art_req, &art_data, &[]).unwrap().1,
            art_sha
        );
        assert_eq!(
            verify_study_artifact(&json!({}), &art_data, &[])
                .unwrap_err()
                .code,
            "STUDY_ARTIFACT_BINDING"
        );
        assert_eq!(
            verify_study_artifact(&art_req, &json!({"studyId": U2}), &[])
                .unwrap_err()
                .code,
            "STUDY_ARTIFACT_BINDING"
        );
        let mut denied_req = art_req.clone();
        denied_req["artifactRef"]["type"] = json!("modelSource");
        let mut denied_data = art_data.clone();
        denied_data["artifactRef"] = denied_req["artifactRef"].clone();
        assert_eq!(
            verify_study_artifact(&denied_req, &denied_data, &[])
                .unwrap_err()
                .code,
            "DISCLOSURE_DENIED"
        );
        // V3/V5/V6 public_kinds coverage
        for (sv, op, ty) in [
            ("lca.study-api.v3", "artifact.read", "analysisFacts"),
            ("lca.study-api.v5", "artifact.read", "analysisFacts"),
            ("lca.study-api.v5", "export.download", "reportExportBundle"),
            ("lca.study-api.v6", "artifact.read", "methodEvidence"),
        ] {
            let mut r = art_req.clone();
            r["schemaVersion"] = json!(sv);
            r["operation"] = json!(op);
            r["artifactRef"]["type"] = json!(ty);
            let mut d = art_data.clone();
            d["artifactRef"] = r["artifactRef"].clone();
            assert!(verify_study_artifact(&r, &d, &[]).is_ok());
        }
        let mut big_req = art_req.clone();
        big_req["artifactRef"]["byteSize"] = json!(STUDY_ARTIFACT_LIMIT as u64 + 1);
        let mut big_data = art_data.clone();
        big_data["artifactRef"] = big_req["artifactRef"].clone();
        assert_eq!(
            verify_study_artifact(&big_req, &big_data, &[])
                .unwrap_err()
                .code,
            "PAYLOAD_TOO_LARGE"
        );
        let mut no_sz = art_req.clone();
        no_sz["artifactRef"]["byteSize"] = json!("bad");
        let mut no_sz_d = art_data.clone();
        no_sz_d["artifactRef"] = no_sz["artifactRef"].clone();
        assert_eq!(
            verify_study_artifact(&no_sz, &no_sz_d, &[])
                .unwrap_err()
                .code,
            "PAYLOAD_TOO_LARGE"
        );
        let mut no_hash = art_req.clone();
        no_hash["artifactRef"]["contentHash"] = json!(1);
        let mut no_hash_d = art_data.clone();
        no_hash_d["artifactRef"] = no_hash["artifactRef"].clone();
        assert_eq!(
            verify_study_artifact(&no_hash, &no_hash_d, &[])
                .unwrap_err()
                .code,
            "PAYLOAD_TOO_LARGE"
        );
        assert_eq!(
            verify_study_artifact(&art_req, &art_data, &["hello"])
                .unwrap_err()
                .code,
            "STUDY_PRIVATE_PAYLOAD"
        );
        let mut bad_b64 = art_data.clone();
        bad_b64["bytes"] = json!("bad");
        assert_eq!(
            verify_study_artifact(&art_req, &bad_b64, &[])
                .unwrap_err()
                .code,
            "STUDY_ARTIFACT_INTEGRITY"
        );
        let mut bad_sha = art_data.clone();
        bad_sha["bytes"] = json!(base64_std_encode(b"xxxxxxxxxxxxxx"));
        assert_eq!(
            verify_study_artifact(&art_req, &bad_sha, &[])
                .unwrap_err()
                .code,
            "STUDY_ARTIFACT_INTEGRITY"
        );

        let out_art = dir.join("out").join("art.bin");
        assert!(write_artifact_output(&art_req, &art_data, &out_art, false, &[]).is_ok());
        assert!(write_artifact_output(&art_req, &art_data, &out_art, false, &[]).is_err());
        assert!(write_artifact_output(&art_req, &art_data, &out_art, true, &[]).is_ok());
        assert!(write_artifact_output(&art_req, &art_data, Path::new("/"), false, &[]).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn study_cli_args_schema_exports_and_http_workflows_cover_all_branches() {
        let dir = temp_dir("cli");
        let jwt = make_jwt(&json!({"sub": U1, "client_id": U2}));
        let env = make_env(&dir, &jwt);
        let dummy_http = DynamicHttp::new(|_, _, _| json_resp(200, &json!({})));
        let _ = dummy_http.request_raw(
            "GET",
            "http://127.0.0.1:54321",
            &[],
            None,
            HttpRequestOptions::default(),
        );
        fn mk_ctx<'a>(
            env: &'a BTreeMap<String, String>,
            cwd: &'a Path,
            http: &'a dyn HttpTransport,
            offline: bool,
            emit_json: bool,
        ) -> StudyCommandContext<'a> {
            StudyCommandContext {
                env,
                cwd,
                offline,
                emit_json_stdout: emit_json,
                http_transport: http,
                now: SystemTime::now(),
            }
        }

        // Help, schema v6, parse_study_args edge cases & error routing
        let help = run_study_command(
            &s_args(&["-h"]),
            &mk_ctx(&env, &dir, &dummy_http, false, false),
        );
        assert_eq!(help.exit_code, 0);
        assert!(help.stdout.contains("Usage: tiangong-lca study"));
        assert_eq!(
            run_study_command(&s_args(&[]), &mk_ctx(&env, &dir, &dummy_http, false, false))
                .exit_code,
            0
        );
        assert_eq!(
            run_study_command(
                &s_args(&["schema", "request", "--api-version=6", "--json"]),
                &mk_ctx(&env, &dir, &dummy_http, false, true)
            )
            .stdout,
            V6_REQUEST_SCHEMA_RAW
        );
        assert_eq!(
            run_study_command(
                &s_args(&["schema", "response", "--api-version", "6"]),
                &mk_ctx(&env, &dir, &dummy_http, false, false)
            )
            .stdout,
            V6_RESPONSE_SCHEMA_RAW
        );
        for bad in [
            s_args(&["--json=true"]),
            s_args(&["--input"]),
            s_args(&["--bogus"]),
            s_args(&["-x"]),
            s_args(&["capabilities", "--api-version", "9"]),
            s_args(&["schema", "request", "--api-version", "5"]),
            s_args(&["export", "verify", "--api-version", "2"]),
            s_args(&["share", "download", "--api-version", "3"]),
            s_args(&["export", "verify"]),
            s_args(&["export", "verify", "--anchors", "a", "--expected", "e"]),
            s_args(&["export", "download", "--anchors", "a", "--expected", "e"]),
            s_args(&["capabilities", "--anchors", "a"]),
            s_args(&["analysis", "unknown"]),
            s_args(&["method", "evidence", "get", "--api-version", "5"]),
            s_args(&["create", "--api-version", "6"]),
            s_args(&["analysis", "parameters", "--api-version", "4"]),
            s_args(&["create", "--api-version", "5"]),
            s_args(&["request", "recover", "--api-version", "2"]),
            s_args(&["comment", "list", "--api-version", "2"]),
            s_args(&["analysis", "get", "--api-version", "2"]),
            s_args(&["create", "--api-version", "4"]),
            s_args(&["create", "--api-version", "3"]),
            s_args(&["unknown-cmd"]),
            s_args(&["request", "recover"]),
            s_args(&["capabilities", "--intent-file", "x"]),
            s_args(&["capabilities", "--force"]),
            s_args(&["capabilities", "--wait-ms", "10"]),
            s_args(&["get"]),
            s_args(&["capabilities", "--timeout-ms", "abc"]),
            s_args(&["capabilities", "--timeout-ms", "0"]),
            s_args(&["capabilities", "--timeout-ms", "9999999999999999999999999"]),
            s_args(&["--", "unknown-pos"]),
        ] {
            let r = run_study_command(&bad, &mk_ctx(&env, &dir, &dummy_http, false, true));
            assert_ne!(r.exit_code, 0, "expected failure for {:?}", bad);
            assert_eq!(r.stdout, r.stderr);
        }

        // Export verify (v1, v2, v3, v4) + directory publish/verify + trust/renderer/tamper failures
        let fx1 = build_signed_export(StudyRendererVersion::V1, false);
        let fx2 = build_signed_export(StudyRendererVersion::V1, true);
        let fx3 = build_signed_export(StudyRendererVersion::V2, true);
        let fx4 = build_signed_export(StudyRendererVersion::V3, true);
        for (idx, (ver, fx)) in [("3", &fx1), ("4", &fx2), ("5", &fx3), ("6", &fx4)]
            .into_iter()
            .enumerate()
        {
            let b = dir.join(format!("b{idx}.json"));
            let a = dir.join(format!("a{idx}.json"));
            let e = dir.join(format!("e{idx}.json"));
            fs::write(&b, &fx.bundle_bytes).unwrap();
            fs::write(&a, serde_json::to_vec(&fx.anchors).unwrap()).unwrap();
            fs::write(&e, serde_json::to_vec(&fx.expected).unwrap()).unwrap();
            let res = run_study_command(
                &s_args(&[
                    "export",
                    "verify",
                    "--api-version",
                    ver,
                    "--bundle",
                    b.to_str().unwrap(),
                    "--anchors",
                    a.to_str().unwrap(),
                    "--expected",
                    e.to_str().unwrap(),
                    if idx == 0 {
                        "--json"
                    } else {
                        "--timeout-ms=5000"
                    },
                ]),
                &mk_ctx(&env, &dir, &dummy_http, true, idx == 0),
            );
            assert_eq!(res.exit_code, 0, "verify v{ver} failed: {}", res.stderr);
        }
        // Publish directory & verify directory + error paths
        let anchors_p = dir.join("a3.json");
        let expected_p = dir.join("e3.json");
        let (a_arr, exp_struct, _) = read_study_export_trust(&anchors_p, &expected_p).unwrap();
        let parts4 = parse_export_bundle(StudyApiVersion::V6, &fx4.bundle_bytes).unwrap();
        let ver4 =
            verify_export_parts(parts4, &a_arr, &exp_struct, StudyApiVersion::V6, None).unwrap();
        let pub_dir = dir.join("pub-export");
        assert_eq!(publish_study_export(&pub_dir, &ver4).unwrap().len(), 4);
        assert_eq!(
            publish_study_export(&pub_dir, &ver4).unwrap_err().code,
            "STUDY_OUTPUT_EXISTS"
        );
        assert_eq!(
            publish_study_export(Path::new(""), &ver4).unwrap_err().code,
            "STUDY_OUTPUT_WRITE_FAILED"
        );
        let dir_res = run_study_command(
            &s_args(&[
                "export",
                "verify",
                "--api-version",
                "6",
                "--directory",
                pub_dir.to_str().unwrap(),
                "--anchors",
                anchors_p.to_str().unwrap(),
                "--expected",
                expected_p.to_str().unwrap(),
                "--json",
            ]),
            &mk_ctx(&env, &dir, &dummy_http, true, true),
        );
        assert_eq!(dir_res.exit_code, 0, "{}", dir_res.stderr);

        // Directory error branches: non-dir, extra file, non-canonical receipt, bad receipt JSON
        assert_eq!(
            verify_study_export_directory(&anchors_p, &a_arr, &exp_struct, StudyApiVersion::V6)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_DIRECTORY_INVALID"
        );
        fs::write(pub_dir.join("extra.txt"), "x").unwrap();
        assert_eq!(
            verify_study_export_directory(&pub_dir, &a_arr, &exp_struct, StudyApiVersion::V6)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_DIRECTORY_INVALID"
        );
        fs::remove_file(pub_dir.join("extra.txt")).unwrap();
        let orig_rec = fs::read(pub_dir.join("export-receipt.json")).unwrap();
        fs::write(
            pub_dir.join("export-receipt.json"),
            format!("{} ", String::from_utf8_lossy(&orig_rec)),
        )
        .unwrap();
        assert_eq!(
            verify_study_export_directory(&pub_dir, &a_arr, &exp_struct, StudyApiVersion::V6)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_VERIFICATION_FAILED"
        );
        fs::write(pub_dir.join("export-receipt.json"), "{").unwrap();
        assert_eq!(
            verify_study_export_directory(&pub_dir, &a_arr, &exp_struct, StudyApiVersion::V6)
                .err()
                .unwrap()
                .code,
            "STUDY_INPUT_INVALID"
        );
        fs::write(pub_dir.join("export-receipt.json"), &orig_rec).unwrap();
        // Trust invalid files
        let bad_a = dir.join("bad-a.json");
        fs::write(&bad_a, "{}").unwrap();
        assert_eq!(
            read_study_export_trust(&bad_a, &expected_p)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_TRUST_INVALID"
        );
        let bad_e = dir.join("bad-e.json");
        fs::write(&bad_e, "[]").unwrap();
        assert_eq!(
            read_study_export_trust(&anchors_p, &bad_e)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_TRUST_INVALID"
        );
        fs::write(&bad_e, "{\"exportId\":1,\"issuerId\":\"a\",\"reportContentHash\":\"a\",\"reportRevisionId\":\"a\",\"studyId\":\"a\"}").unwrap();
        assert_eq!(
            read_study_export_trust(&anchors_p, &bad_e)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_TRUST_INVALID"
        );

        // Renderer mismatch cases inside verify_export_parts (wrong artifactHash, non-UTF8 proj, bad JSON proj, bad view, bad view binding, mismatched HTML)
        type ExportMutator = dyn Fn(&mut Value, &mut Vec<u8>, &mut Vec<u8>);
        let bad_html_fx = |mut_manifest: &ExportMutator| {
            let mut m = fx1.manifest.clone();
            let p1 = parse_export_bundle(StudyApiVersion::V3, &fx1.bundle_bytes).unwrap();
            let mut html = p1.files[0].bytes.clone();
            let mut proj = p1.files[1].bytes.clone();
            mut_manifest(&mut m, &mut html, &mut proj);
            m["files"][0]["sha256"] = json!(sha256_hex(&html));
            m["files"][0]["byteSize"] = json!(html.len());
            m["files"][1]["sha256"] = json!(sha256_hex(&proj));
            m["files"][1]["byteSize"] = json!(proj.len());
            let kp_p =
                Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
            let kp = Ed25519KeyPair::from_pkcs8(kp_p.as_ref()).unwrap();
            let mut spki = Vec::from(ED25519_SPKI_PREFIX);
            spki.extend_from_slice(kp.public_key().as_ref());
            let mbytes = canonical_bytes(&m).unwrap();
            let signed = domain_bytes("lca.study-export-signature.v1", &m).unwrap();
            let rec = json!({
                "schemaVersion": "lca.study-export-receipt.v2",
                "keyId": "k1",
                "algorithm": "Ed25519",
                "manifestHash": sha256_hex(&signed),
                "signature": base64_url_encode(kp.sign(&signed).as_ref()),
            });
            let anc = vec![json!({
                "issuerId": "iss-1",
                "keyId": "k1",
                "publicKeySpki": base64_url_encode(&spki),
                "validFrom": "2026-01-01T00:00:00Z",
                "validUntil": "2027-01-01T00:00:00Z",
                "rendererArtifactHashes": [m["renderer"]["artifactHash"]]
            })];
            let exp = ExportExpected {
                issuer_id: "iss-1".to_string(),
                export_id: "exp-1".to_string(),
                study_id: U1.to_string(),
                report_revision_id: U2.to_string(),
                report_content_hash: h('a'),
            };
            verify_export_parts(
                ParsedExportBundle {
                    manifest_bytes: mbytes,
                    receipt: rec,
                    files: vec![
                        ExportFile {
                            path: "report.html".to_string(),
                            bytes: html,
                        },
                        ExportFile {
                            path: "projection.json".to_string(),
                            bytes: proj,
                        },
                    ],
                },
                &anc,
                &exp,
                StudyApiVersion::V3,
                None,
            )
            .err()
            .unwrap()
            .code
        };
        assert_eq!(
            bad_html_fx(&|m, _, _| m["renderer"]["artifactHash"] = json!(h('9'))),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );
        assert_eq!(
            bad_html_fx(&|_, _, p| *p = vec![0xff, 0xfe]),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );
        assert_eq!(
            bad_html_fx(&|_, _, p| *p = b"{".to_vec()),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );
        assert_eq!(
            bad_html_fx(&|_, _, p| *p = b"{}".to_vec()),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );
        assert_eq!(
            bad_html_fx(&|_, h_b, _| *h_b = b"<html>wrong</html>".to_vec()),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );
        assert_eq!(
            bad_html_fx(&|_, _, p| {
                let mut v: Value = serde_json::from_slice(p).unwrap();
                v["report"]["reportRevisionId"] = json!("different-rev");
                *p = canonical_bytes(&v).unwrap();
            }),
            "STUDY_EXPORT_RENDERER_MISMATCH"
        );

        // Staging write failure retains staging dir
        {
            let pfile = dir.join("pfile");
            fs::write(&pfile, "x").unwrap();
            assert_eq!(
                publish_study_export(&pfile.join("out"), &ver4)
                    .unwrap_err()
                    .code,
                "STUDY_OUTPUT_WRITE_FAILED"
            );
            let dup_ver = VerifiedStudyExport {
                manifest: ver4.manifest.clone(),
                manifest_bytes: ver4.manifest_bytes.clone(),
                receipt_bytes: ver4.receipt_bytes.clone(),
                files: vec![ExportFile {
                    path: "export-manifest.json".to_string(),
                    bytes: b"dup".to_vec(),
                }],
            };
            let dup_err = publish_study_export(&dir.join("dup-stage-out"), &dup_ver).unwrap_err();
            assert_eq!(dup_err.code, "STUDY_OUTPUT_WRITE_FAILED");
            let stage_retained = dup_err.details.as_ref().unwrap()["stagingDirectory"]
                .as_str()
                .unwrap();
            assert!(Path::new(stage_retained).exists());
            let _ = fs::remove_dir_all(stage_retained);
        }

        let fx1_len = fx1.bundle_bytes.len() as u64;
        let fx1_sha = sha256_hex(&fx1.bundle_bytes);
        // Mock HTTP server for live v2..v6 workflows: capabilities, create + intent + recover, task wait, artifact download, analysis/method hashes, actor binding, export/share download
        let http = DynamicHttp::new(move |method, url, body| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let sv = req["schemaVersion"].as_str().unwrap();
            let rid = req["requestId"].clone();
            let op = req["operation"].as_str().unwrap();
            if op == "capability.read" {
                let data = match sv {
                    STUDY_API_V2 => json!({
                        "type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true,
                        "operations": ["capability.read", "study.create", "task.read", "artifact.read", "run.submit"],
                        "profiles": [{ "profileId": "p1", "calculationContractRef": calc_ref() }]
                    }),
                    "lca.study-api.v3" => json!({
                        "type": "capabilities", "contractVersion": "3.0.0", "runtimeEnabled": true,
                        "operations": ["capability.read", "analysis.request", "artifact.read", "report.create"],
                        "analysisProfiles": ["lca.study-analysis-explicit-v1"],
                        "reportTemplates": ["lca.study-report.v1"]
                    }),
                    "lca.study-api.v4" => json!({
                        "type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": true,
                        "operations": ["capability.read", "comment.append", "share.create", "export.download", "share.download"],
                        "finalizationProfiles": ["lca.study-report-unreviewed.v1"],
                        "reviewClasses": ["internal"],
                        "disclosurePolicies": ["lca.study-report-summary-share.v1"]
                    }),
                    "lca.study-api.v5" => json!({
                        "type": "capabilities", "contractVersion": "5.0.0", "runtimeEnabled": true,
                        "operations": ["capability.read", "analysis.request", "export.download"],
                        "analysisProfiles": ["lca.study-sensitivity-oat.v1"],
                        "reportTemplates": ["lca.study-report.v2"],
                        "finalizationProfiles": ["lca.study-report-unreviewed.v1"],
                        "reviewClasses": ["internal"],
                        "disclosurePolicies": ["lca.study-report-summary-share.v1"]
                    }),
                    _ => json!({
                        "type": "capabilities", "contractVersion": "6.0.0", "runtimeEnabled": true,
                        "operations": ["capability.read", "method.assessment.request", "export.download", "share.download"],
                        "methodProfiles": ["lca.study-method-pef-2021-ef31-cement-intermediate.v1"],
                        "reportTemplates": ["lca.study-method-report.v1"],
                        "finalizationProfiles": ["lca.study-report-unreviewed.v1"],
                        "reviewClasses": ["internal"],
                        "disclosurePolicies": ["lca.study-report-summary-share.v1"],
                        "limits": { "maxEvidenceRefs": 16, "maxSelectedFactorRecords": 10, "maxFactsBytes": 4194304, "maxProjectionBytes": 2000000 }
                    }),
                };
                return json_resp(
                    200,
                    &json!({"schemaVersion": sv, "requestId": rid, "ok": true, "data": data}),
                );
            }
            if op == "study.create" {
                return json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "study",
                            "value": {
                                "studyId": U1, "revision": 1, "scope": {"kind": "user", "id": U1},
                                "title": "My Study", "status": "active",
                                "currentRevisionId": null
                            }
                        }
                    }),
                );
            }
            if op == "artifact.read" {
                let bytes = if sv == "lca.study-api.v3" {
                    fx1.bundle_bytes.as_slice()
                } else {
                    b"run-data".as_slice()
                };
                return json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "artifact",
                            "studyId": req["studyId"],
                            "artifactRef": req["artifactRef"],
                            "encoding": "base64",
                            "bytes": base64_std_encode(bytes)
                        }
                    }),
                );
            }
            if op == "comment.append" {
                return json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "comment",
                            "value": {
                                "commentId": "c1", "studyId": U1,
                                "reportRevisionId": req["reportRevisionId"],
                                "reportContentHash": req["expectedContentHash"],
                                "actorId": U1, "clientId": U2,
                                "text": req["text"], "createdAt": T0
                            }
                        }
                    }),
                );
            }
            if op == "export.download" {
                let fx = if sv == "lca.study-api.v6" {
                    &fx4
                } else if sv == "lca.study-api.v5" {
                    &fx3
                } else {
                    &fx2
                };
                let (view_sv, man_sv, bund_sv) = if sv == "lca.study-api.v6" {
                    (
                        "lca.study-report-view.v3",
                        "lca.study-export-manifest.v4",
                        "lca.study-export-bundle.v4",
                    )
                } else if sv == "lca.study-api.v5" {
                    (
                        "lca.study-report-view.v2",
                        "lca.study-export-manifest.v3",
                        "lca.study-export-bundle.v3",
                    )
                } else {
                    (
                        "lca.study-report-view.v1",
                        "lca.study-export-manifest.v2",
                        "lca.study-export-bundle.v2",
                    )
                };
                json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "exportDownload",
                            "export": {
                                "exportId": "exp-1",
                                "studyId": fx.expected["studyId"],
                                "reportRevisionId": fx.expected["reportRevisionId"],
                                "reportContentHash": fx.expected["reportContentHash"],
                                "finalization": fx.manifest["finalization"],
                                "generatedAt": fx.manifest["generatedAt"],
                                "projectionRef": ref_obj("reportProjection", view_sv, 10, &fx.projection_sha),
                                "resourcesRef": ref_obj("renderResources", man_sv, 10, &h('a')),
                                "bundleRef": ref_obj("reportExportBundle", bund_sv, fx.bundle_bytes.len() as u64, &sha256_hex(&fx.bundle_bytes)),
                                "receipt": fx.receipt
                            },
                            "encoding": "base64",
                            "bytes": base64_std_encode(&fx.bundle_bytes)
                        }
                    }),
                )
            } else {
                let fx = &fx2;
                json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "download",
                            "share": {
                                "shareId": "sh-1",
                                "studyId": fx.expected["studyId"],
                                "reportRevisionId": fx.expected["reportRevisionId"],
                                "reportContentHash": fx.expected["reportContentHash"],
                                "exportId": "exp-1",
                                "finalizationId": "fin-1",
                                "issuerId": U1,
                                "recipientId": U2,
                                "disclosurePolicyId": "lca.study-report-summary-share.v1",
                                "disclosureContextHash": h('e'),
                                "grantEpoch": 1,
                                "status": "active",
                                "createdAt": T0,
                                "expiresAt": T1,
                                "revokedAt": null,
                                "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10, &fx.projection_sha),
                                "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v2", fx.bundle_bytes.len() as u64, &sha256_hex(&fx.bundle_bytes))
                            },
                            "encoding": "base64",
                            "bytes": base64_std_encode(&fx.bundle_bytes)
                        }
                    }),
                )
            }
        });

        // 1. capabilities (text & json) + offline rejection
        let cap_txt = run_study_command(
            &s_args(&["capabilities"]),
            &mk_ctx(&env, &dir, &http, false, false),
        );
        assert_eq!(cap_txt.exit_code, 0, "{}", cap_txt.stderr);
        assert!(cap_txt.stdout.contains("LCA calculation: capability.read"));
        let cap_off = run_study_command(
            &s_args(&["capabilities", "--json"]),
            &mk_ctx(&env, &dir, &http, true, true),
        );
        assert_eq!(cap_off.exit_code, 1);

        // 2. study create (writes intent.json), duplicate -> STUDY_RECOVERY_REQUIRED, recover -> succeeds!
        let create_in = dir.join("create.json");
        fs::write(&create_in, serde_json::to_vec(&json!({"scope": {"kind": "personal"}, "title": "My Study", "idempotencyKey": "k-create", "requestId": "req-create"})).unwrap()).unwrap();
        let cr = run_study_command(
            &s_args(&["create", "--input", create_in.to_str().unwrap(), "--json"]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(cr.exit_code, 0, "{}", cr.stderr);
        let cr_val: Value = serde_json::from_str(&cr.stdout).unwrap();
        let saved_intent = cr_val["intentFile"].as_str().unwrap().to_string();
        // Second call with same key -> STUDY_RECOVERY_REQUIRED with intentFile in details!
        let cr_dup = run_study_command(
            &s_args(&["create", "--input", create_in.to_str().unwrap(), "--json"]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(cr_dup.exit_code, 1);
        let dup_err: Value = serde_json::from_str(&cr_dup.stderr).unwrap();
        assert_eq!(dup_err["error"]["code"], json!("STUDY_RECOVERY_REQUIRED"));
        assert_eq!(
            dup_err["error"]["details"]["intentFile"],
            json!(saved_intent)
        );
        // Recover using saved intent file
        let rec = run_study_command(
            &s_args(&[
                "request",
                "recover",
                "--intent-file",
                &saved_intent,
                "--json",
            ]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(rec.exit_code, 0, "{}", rec.stderr);

        // 3. artifact download (v2) + output exists check + --force overwrite
        let art_in = dir.join("art-in.json");
        fs::write(&art_in, serde_json::to_vec(&json!({
            "studyId": U1,
            "artifactRef": ref_obj("runResult", "lca.run-result.v1", 8, &sha256_hex(b"run-data"))
        })).unwrap()).unwrap();
        let art_out = dir.join("downloaded.bin");
        let ad1 = run_study_command(
            &s_args(&[
                "artifact",
                "download",
                "--input",
                art_in.to_str().unwrap(),
                "--output",
                art_out.to_str().unwrap(),
                "--json",
            ]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(ad1.exit_code, 0, "{}", ad1.stderr);
        assert_eq!(fs::read(&art_out).unwrap(), b"run-data");
        // Without --force fails STUDY_OUTPUT_EXISTS
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "artifact",
                    "download",
                    "--input",
                    art_in.to_str().unwrap(),
                    "--output",
                    art_out.to_str().unwrap(),
                    "--json"
                ]),
                &mk_ctx(&env, &dir, &http, false, true)
            )
            .exit_code,
            1
        );
        // With --force succeeds
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "artifact",
                    "download",
                    "--input",
                    art_in.to_str().unwrap(),
                    "--output",
                    art_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &mk_ctx(&env, &dir, &http, false, true)
            )
            .exit_code,
            0
        );

        // 4. comment append (v4 actor + clientId binding verified!)
        let cmt_in = dir.join("cmt.json");
        fs::write(&cmt_in, serde_json::to_vec(&json!({"reportRevisionId": U2, "expectedContentHash": h('a'), "text": "Looks good"})).unwrap()).unwrap();
        let cm = run_study_command(
            &s_args(&[
                "comment",
                "append",
                "--input",
                cmt_in.to_str().unwrap(),
                "--json",
            ]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(cm.exit_code, 0, "{}", cm.stderr);

        // 5. export download (v3 artifact.read, v4 export.download, v5, v6) & share download (v4)
        let v3_dl_in = dir.join("v3-dl.json");
        fs::write(&v3_dl_in, serde_json::to_vec(&json!({
            "studyId": U1,
            "artifactRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v1", fx1_len, &fx1_sha)
        })).unwrap()).unwrap();
        let v3_out = dir.join("exp-v3-out");
        let r_v3 = run_study_command(
            &s_args(&[
                "export",
                "download",
                "--input",
                v3_dl_in.to_str().unwrap(),
                "--output-dir",
                v3_out.to_str().unwrap(),
                "--anchors",
                dir.join("a0.json").to_str().unwrap(),
                "--expected",
                dir.join("e0.json").to_str().unwrap(),
                "--json",
            ]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(r_v3.exit_code, 0, "{}", r_v3.stderr);

        let v4_dl_in = dir.join("v4-dl.json");
        fs::write(
            &v4_dl_in,
            serde_json::to_vec(&json!({"exportId": "exp-1"})).unwrap(),
        )
        .unwrap();
        for (ver, idx) in [("4", 1), ("5", 2), ("6", 3)] {
            let out_d = dir.join(format!("exp-v{ver}-out"));
            let res = run_study_command(
                &s_args(&[
                    "export",
                    "download",
                    "--api-version",
                    ver,
                    "--input",
                    v4_dl_in.to_str().unwrap(),
                    "--output-dir",
                    out_d.to_str().unwrap(),
                    "--anchors",
                    dir.join(format!("a{idx}.json")).to_str().unwrap(),
                    "--expected",
                    dir.join(format!("e{idx}.json")).to_str().unwrap(),
                    "--json",
                ]),
                &mk_ctx(&env, &dir, &http, false, true),
            );
            assert_eq!(res.exit_code, 0, "v{ver} download failed: {}", res.stderr);
        }
        let sh_dl_in = dir.join("sh-dl.json");
        fs::write(
            &sh_dl_in,
            serde_json::to_vec(&json!({"shareId": "sh-1"})).unwrap(),
        )
        .unwrap();
        let sh_out = dir.join("share-v4-out");
        let r_sh = run_study_command(
            &s_args(&[
                "share",
                "download",
                "--input",
                sh_dl_in.to_str().unwrap(),
                "--output-dir",
                sh_out.to_str().unwrap(),
                "--anchors",
                dir.join("a1.json").to_str().unwrap(),
                "--expected",
                dir.join("e1.json").to_str().unwrap(),
                "--json",
            ]),
            &mk_ctx(&env, &dir, &http, false, true),
        );
        assert_eq!(r_sh.exit_code, 0, "{}", r_sh.stderr);

        // 6. task wait (queued -> completed, failed -> exit 1, wait-ms=0 -> waiting:true, post-sleep budget expiry -> waiting:true)
        let poll_seq = RefCell::new(VecDeque::from([
            "queued",
            "completed",
            "failed",
            "queued",
            "queued",
        ]));
        let wait_http = DynamicHttp::new(move |method, url, body| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let rid = req["requestId"].clone();
            if req["operation"].as_str() == Some("capability.read") {
                return json_resp(
                    200,
                    &json!({"schemaVersion": STUDY_API_V2, "requestId": rid, "ok": true, "data": {"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read", "task.read"], "profiles": []}}),
                );
            }
            let st = poll_seq.borrow_mut().pop_front().unwrap_or("queued");
            json_resp(
                200,
                &json!({
                    "schemaVersion": STUDY_API_V2, "requestId": rid, "ok": true,
                    "data": {
                        "type": "task",
                        "value": {
                            "studyId": U1,
                            "resource": req["resource"],
                            "execution": { "jobId": "j1", "status": st, "phase": null, "progress": null },
                            "errorCode": null
                        }
                    }
                }),
            )
        });
        let task_in = dir.join("task.json");
        fs::write(
            &task_in,
            serde_json::to_vec(&json!({"studyId": U1, "resource": {"type": "run", "id": U2}}))
                .unwrap(),
        )
        .unwrap();
        let tw_ok = run_study_command(
            &s_args(&[
                "task",
                "wait",
                "--input",
                task_in.to_str().unwrap(),
                "--wait-ms",
                "500",
                "--poll-ms",
                "5",
                "--json",
            ]),
            &mk_ctx(&env, &dir, &wait_http, false, true),
        );
        assert_eq!(tw_ok.exit_code, 0, "{}", tw_ok.stderr);
        assert_eq!(
            serde_json::from_str::<Value>(&tw_ok.stdout).unwrap()["waiting"],
            json!(false)
        );
        let tw_fail = run_study_command(
            &s_args(&[
                "task",
                "wait",
                "--input",
                task_in.to_str().unwrap(),
                "--wait-ms",
                "500",
                "--poll-ms",
                "5",
                "--json",
            ]),
            &mk_ctx(&env, &dir, &wait_http, false, true),
        );
        assert_eq!(tw_fail.exit_code, 1);
        let tw_zero = run_study_command(
            &s_args(&[
                "task",
                "wait",
                "--input",
                task_in.to_str().unwrap(),
                "--wait-ms",
                "0",
                "--poll-ms",
                "5",
                "--json",
            ]),
            &mk_ctx(&env, &dir, &wait_http, false, true),
        );
        assert_eq!(tw_zero.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&tw_zero.stdout).unwrap()["waiting"],
            json!(true)
        );
        let tw_exp = run_study_command(
            &s_args(&[
                "task",
                "wait",
                "--input",
                task_in.to_str().unwrap(),
                "--wait-ms",
                "15",
                "--poll-ms",
                "20",
                "--json",
            ]),
            &mk_ctx(&env, &dir, &wait_http, false, true),
        );
        assert_eq!(tw_exp.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&tw_exp.stdout).unwrap()["waiting"],
            json!(true)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn study_remaining_error_and_capability_coverage() {
        let dir = temp_dir("edges");
        let jwt = make_jwt(&json!({"sub": U1, "client_id": U2}));
        let env = make_env(&dir, &jwt);
        fn mk_ctx<'a>(
            env: &'a BTreeMap<String, String>,
            cwd: &'a Path,
            http: &'a dyn HttpTransport,
            emit_json: bool,
        ) -> StudyCommandContext<'a> {
            StudyCommandContext {
                env,
                cwd,
                offline: false,
                emit_json_stdout: emit_json,
                http_transport: http,
                now: SystemTime::now(),
            }
        }

        // 1. study_cli_failure non-json stdout empty & normalize_study_json array
        let non_json_err = study_cli_failure(&study_err("INVALID_ARGS", None), false);
        assert!(non_json_err.stdout.is_empty());
        assert_eq!(study_json(&json!([{"b": 1, "a": 2}])), r#"[{"a":2,"b":1}]"#);

        // 2. prepare_study_request unsafe payload, read_study_intent bad json/unsafe/missing request/bad op/root parent/bad file
        assert_eq!(
            prepare_study_request(
                "capability.read",
                &json!({"password": "x"}),
                StudyApiVersion::V2
            )
            .unwrap_err()
            .code,
            "STUDY_PRIVATE_PAYLOAD"
        );
        let bad_dir = dir.join("bad-int2");
        mkdir_mode_700(&bad_dir).unwrap();
        let bad_f = bad_dir.join("intent.json");
        fs::write(&bad_f, "{").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bad_f, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(read_study_intent(&bad_f).is_err());
        fs::write(
            &bad_f,
            serde_json::to_vec(&json!({"password": "x"})).unwrap(),
        )
        .unwrap();
        assert!(read_study_intent(&bad_f).is_err());
        fs::write(&bad_f, serde_json::to_vec(&json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "other": 1, "requestSha256": ""})).unwrap()).unwrap();
        assert!(read_study_intent(&bad_f).is_err());
        fs::write(&bad_f, serde_json::to_vec(&json!({"schemaVersion": "tiangong.cli.study-intent.v1", "binding": {"endpoint": "e", "actorId": "a", "clientId": null}, "request": {"schemaVersion": STUDY_API_V2, "operation": "nope"}, "requestSha256": ""})).unwrap()).unwrap();
        assert!(read_study_intent(&bad_f).is_err());
        // read_study_intent on a valid path whose grandparent is missing (impossible on unix unless parent is "/"; instead test persist_study_intent corrupt existing intent & write_artifact_output verify err)
        let binding = StudyActorBinding {
            endpoint: "http://127.0.0.1:54321/functions/v1/app_lca_study".to_string(),
            actor_id: U1.to_string(),
            client_id: Some(U2.to_string()),
        };
        let req_v2 = prepare_study_request("study.create", &json!({"requestId": "r1", "idempotencyKey": "k-corrupt", "scope": {"kind": "personal"}, "title": "S"}), StudyApiVersion::V2).unwrap();
        let corrupt_state = dir.join("corrupt-state");
        let leaf = corrupt_state
            .join("study")
            .join("v2")
            .join(scope_hash(&binding, &req_v2));
        mkdir_mode_700(&leaf).unwrap();
        fs::write(leaf.join("intent.json"), "bad").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(leaf.join("intent.json"), fs::Permissions::from_mode(0o600))
                .unwrap();
        }
        assert!(
            persist_study_intent(
                &req_v2,
                &binding,
                &env,
                &dir,
                Some(corrupt_state.to_str().unwrap())
            )
            .is_err()
        );
        // Force persist_study_intent write_res err when !file.exists() (dangling symlink on Unix)
        #[cfg(unix)]
        {
            let dang_state = dir.join("dang-state");
            let dleaf = dang_state
                .join("study")
                .join("v2")
                .join(scope_hash(&binding, &req_v2));
            mkdir_mode_700(&dleaf).unwrap();
            std::os::unix::fs::symlink(dir.join("no-such-target"), dleaf.join("intent.json"))
                .unwrap();
            assert_eq!(
                persist_study_intent(
                    &req_v2,
                    &binding,
                    &env,
                    &dir,
                    Some(dang_state.to_str().unwrap())
                )
                .unwrap_err()
                .code,
                "STUDY_STATE_WRITE_FAILED"
            );
        }
        assert!(write_artifact_output(&json!({}), &json!({}), &dir.join("x"), false, &[]).is_err());

        // 3. parse_study_response_envelope: parse_request err (L985) & V6 content mismatch (L988)
        let bad_req_for_resp =
            json!({"schemaVersion": STUDY_API_V2, "requestId": U1, "operation": "study.create"});
        let valid_v2_study_resp = json!({
            "schemaVersion": STUDY_API_V2,
            "requestId": U1,
            "ok": true,
            "data": {
                "type": "study",
                "value": {
                    "studyId": U1, "revision": 1, "scope": {"kind": "user", "id": U1},
                    "title": "T", "status": "active", "currentRevisionId": null
                }
            }
        });
        assert_eq!(
            parse_study_response_envelope(
                StudyApiVersion::V2,
                &valid_v2_study_resp,
                &bad_req_for_resp,
                200
            )
            .unwrap_err()
            .code,
            "STUDY_RESPONSE_SELECTION"
        );
        let valid_v2_list_req = prepare_study_request(
            "study.list",
            &json!({"requestId": U1, "cursor": null, "limit": 1}),
            StudyApiVersion::V2,
        )
        .unwrap();
        assert_eq!(
            parse_study_response_envelope(
                StudyApiVersion::V2,
                &valid_v2_study_resp,
                &valid_v2_list_req,
                200
            )
            .unwrap_err()
            .code,
            "STUDY_RESPONSE_SELECTION"
        );
        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let good_ev = json!({
            "schemaVersion": "lca.study-method-evidence.v1",
            "requirementId": "PEF-01",
            "declaredKind": "sourceRecord",
            "title": "Title",
            "statement": "Statement",
            "citations": []
        });
        let ev_req = prepare_study_request(
            "method.evidence.create",
            &json!({"requestId": U1, "idempotencyKey": "k1", "studyId": U1, "content": good_ev}),
            StudyApiVersion::V6,
        )
        .unwrap();
        let ev_bad_resp = json!({
            "schemaVersion": "lca.study-api.v6",
            "requestId": U1,
            "ok": true,
            "data": {
                "type": "methodEvidence",
                "value": {
                    "schemaVersion": "lca.study-method-evidence-record.v1",
                    "evidenceId": U2, "studyId": U1, "requirementId": "PEF-01", "declaredKind": "sourceRecord",
                    "status": "recorded_unverified",
                    "recordedAt": T0,
                    "artifactRef": {
                        "type": "methodEvidence",
                        "id": U1,
                        "schemaVersion": "lca.study-method-evidence.v1",
                        "mediaType": "application/json",
                        "contentHash": h('0'),
                        "digestScope": "artifact_bytes_sha256",
                        "byteSize": 10
                    }
                }
            }
        });
        assert_eq!(
            parse_study_response_envelope(StudyApiVersion::V6, &ev_bad_resp, &ev_req, 200)
                .unwrap_err()
                .code,
            "STUDY_RESPONSE_SELECTION"
        );

        // 4. run_study_request direct edge cases: bad timeout, missing recover file, explicit api_version mismatch, mutated recover input, bad runtime env, bad endpoint, v3/v5/v6 configHash compute & mismatch, recover endpoint mismatch, missing output_path, unexpected output_path
        let auth_only_http = DynamicHttp::new(|method, url, _| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            json_resp(200, &json!({}))
        });
        let _ = auth_only_http.request_raw(
            "POST",
            "http://127.0.0.1:54321",
            &[],
            None,
            HttpRequestOptions::default(),
        );
        let opts_base = StudyRequestOpts {
            api_version: Some(StudyApiVersion::V2),
            timeout_ms: 5000,
            state_dir: None,
            recover_file: None,
            output_path: None,
            force: false,
        };
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &StudyRequestOpts {
                    timeout_ms: 0,
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "INVALID_ARGS"
        );
        assert!(
            run_study_request(
                "study.create",
                &json!({}),
                &StudyRequestOpts {
                    recover_file: Some("missing.json"),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .is_err()
        );

        // Persist valid v2 intent to test recovery mismatches
        let rec_req = prepare_study_request("study.create", &json!({"requestId": "r-rec", "idempotencyKey": "k-rec", "scope": {"kind": "personal"}, "title": "Rec"}), StudyApiVersion::V2).unwrap();
        let rec_file = persist_study_intent(&rec_req, &binding, &env, &dir, None).unwrap();
        let rec_str = rec_file.to_str().unwrap();
        assert_eq!(
            run_study_request(
                "study.create",
                &rec_req,
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V3),
                    recover_file: Some(rec_str),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_RECOVERY_BINDING_MISMATCH"
        );
        assert_eq!(run_study_request("study.create", &json!({"requestId": "r-rec", "idempotencyKey": "k-rec", "scope": {"kind": "personal"}, "title": "Changed"}), &StudyRequestOpts { api_version: None, recover_file: Some(rec_str), ..opts_base }, &mk_ctx(&env, &dir, &auth_only_http, true)).unwrap_err().code, "STUDY_INTENT_INVALID");
        assert!(
            run_study_request(
                "nope",
                &json!({}),
                &opts_base,
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .is_err()
        );
        let mut bad_rt_env = env.clone();
        bad_rt_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-url".to_string(),
        );
        assert!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&bad_rt_env, &dir, &auth_only_http, true)
            )
            .is_err()
        );
        assert_eq!(
            run_study_request(
                "study.create",
                &json!({"title": "missing-scope"}),
                &opts_base,
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "INVALID_REQUEST"
        );
        assert!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&BTreeMap::new(), &dir, &auth_only_http, true)
            )
            .is_err()
        );
        let mut bad_url_env = env.clone();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://example.com".to_string(),
        );
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&bad_url_env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_DESTINATION_INVALID"
        );
        let mut other_ep_env = env.clone();
        other_ep_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://localhost:54321".to_string(),
        );
        assert_eq!(
            run_study_request(
                "study.create",
                &rec_req,
                &StudyRequestOpts {
                    api_version: None,
                    recover_file: Some(rec_str),
                    ..opts_base
                },
                &mk_ctx(&other_ep_env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_RECOVERY_BINDING_MISMATCH"
        );
        // Recover actor mismatch (different JWT client_id)
        let mut other_actor_env = env.clone();
        other_actor_env.insert(
            "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
            make_jwt(&json!({"sub": U1})),
        );
        assert_eq!(
            run_study_request(
                "study.create",
                &rec_req,
                &StudyRequestOpts {
                    api_version: None,
                    recover_file: Some(rec_str),
                    ..opts_base
                },
                &mk_ctx(&other_actor_env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_RECOVERY_BINDING_MISMATCH"
        );

        // V3/V5 analysis.request configHash compute + bad config + REFERENCE_MISMATCH; V6 method.assessment.request configHash compute + bad config + REFERENCE_MISMATCH
        let v3_cfg = json!({"schemaVersion": "lca.study-analysis-config.v1", "kind": "contribution", "runIds": [U1]});
        assert_eq!(run_study_request("analysis.request", &json!({"studyId": U1, "profileId": "lca.study-analysis-explicit-v1", "config": {}}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V3), ..opts_base }, &mk_ctx(&env, &dir, &auth_only_http, true)).unwrap_err().code, "INVALID_REQUEST");
        assert_eq!(run_study_request("analysis.request", &json!({"studyId": U1, "profileId": "lca.study-analysis-explicit-v1", "config": v3_cfg, "configHash": h('0')}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V3), ..opts_base }, &mk_ctx(&env, &dir, &auth_only_http, true)).unwrap_err().code, "REFERENCE_MISMATCH");
        let m_cfg = fx["view"]["methodAssessment"]["config"].clone();
        assert_eq!(run_study_request("method.assessment.request", &json!({"studyId": U1, "profileId": "lca.study-method-pef-2021-ef31-cement-intermediate.v1", "config": {}}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V6), ..opts_base }, &mk_ctx(&env, &dir, &auth_only_http, true)).unwrap_err().code, "INVALID_REQUEST");
        assert_eq!(run_study_request("method.assessment.request", &json!({"studyId": U1, "profileId": "lca.study-method-pef-2021-ef31-cement-intermediate.v1", "config": m_cfg, "configHash": h('0')}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V6), ..opts_base }, &mk_ctx(&env, &dir, &auth_only_http, true)).unwrap_err().code, "REFERENCE_MISMATCH");
        // Missing output_path for download & unexpected output_path for non-download
        let art_in_v2 = json!({"studyId": U1, "artifactRef": ref_obj("runResult", "lca.run-result.v1", 1, &h('a'))});
        assert_eq!(
            run_study_request(
                "artifact.read",
                &art_in_v2,
                &opts_base,
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_OUTPUT_REQUIRED"
        );
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &StudyRequestOpts {
                    output_path: Some(&dir.join("x")),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "INVALID_ARGS"
        );

        // Auth resolution errors (resolve_user_session err, fetch_current_user err, client_binding err), dispatch expired deadline, cap dispatch err & secret in request
        let bad_auth_http = DynamicHttp::new(|_, _, _| Err(AppError::cli("NET_ERR", "fail", 1)));
        assert!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&env, &dir, &bad_auth_http, true)
            )
            .is_err()
        );
        let unauth_n = RefCell::new(0usize);
        let unauth_user_http = DynamicHttp::new(move |_, _, _| {
            let mut n = unauth_n.borrow_mut();
            *n += 1;
            if *n == 1 {
                json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                )
            } else {
                json_resp(401, &json!({"msg": "unauthorized"}))
            }
        });
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&env, &dir, &unauth_user_http, true)
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_REQUEST_FAILED"
        );
        let slow_n = RefCell::new(0usize);
        let slow_user_http = DynamicHttp::new(move |_, _, _| {
            let mut n = slow_n.borrow_mut();
            *n += 1;
            if *n == 2 {
                std::thread::sleep(Duration::from_millis(250));
            }
            json_resp(
                200,
                &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
            )
        });
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &StudyRequestOpts {
                    timeout_ms: 200,
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &slow_user_http, true)
            )
            .unwrap_err()
            .code,
            "DEADLINE_EXCEEDED"
        );
        let cap_fail_http = DynamicHttp::new(|method, url, _| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            Err(AppError::cli("NET_ERR", "cap fail", 1))
        });
        assert_eq!(
            run_study_request(
                "study.list",
                &json!({"cursor": null, "limit": 1}),
                &opts_base,
                &mk_ctx(&env, &dir, &cap_fail_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_TRANSPORT_UNKNOWN"
        );
        let user_ok_bad_jwt = DynamicHttp::new(|_, _, _| {
            json_resp(
                200,
                &json!({"id": U2, "email": "u@example.com", "role": "authenticated"}),
            )
        });
        assert_eq!(
            run_study_request(
                "capability.read",
                &json!({}),
                &opts_base,
                &mk_ctx(&env, &dir, &user_ok_bad_jwt, true)
            )
            .unwrap_err()
            .code,
            "STUDY_SESSION_BINDING_INVALID"
        );
        assert_eq!(
            run_study_request(
                "study.create",
                &json!({"scope": {"kind": "personal"}, "title": jwt}),
                &opts_base,
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_PRIVATE_PAYLOAD"
        );

        // 5. Transport & response parsing errors in dispatch
        let seq_replies: RefCell<VecDeque<Result<RawHttpResponse, AppError>>> =
            RefCell::new(VecDeque::from([
                Err(AppError::cli("PAYLOAD_TOO_LARGE", "big", 1)),
                Err(AppError::cli("DEADLINE_EXCEEDED", "slow", 1)),
                Err(AppError::cli("OFFLINE_NETWORK_DISABLED", "off", 1)),
                Err(AppError::cli("OTHER_NET", "net", 1)),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "text/plain".to_string(),
                    )]),
                    body: b"{}".to_vec(),
                }),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/json".to_string(),
                    )]),
                    body: vec![b' '; STUDY_RESPONSE_LIMIT + 1],
                }),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/json".to_string(),
                    )]),
                    body: vec![0xff, 0xfe],
                }),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/json".to_string(),
                    )]),
                    body: b"{".to_vec(),
                }),
                json_resp(200, &json!({"leak": jwt})),
            ]));
        let seq_http = DynamicHttp::new(move |method, url, _| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            seq_replies.borrow_mut().pop_front().unwrap()
        });
        for expected_code in [
            "PAYLOAD_TOO_LARGE",
            "DEADLINE_EXCEEDED",
            "OFFLINE_NETWORK_DISABLED",
            "STUDY_TRANSPORT_UNKNOWN",
            "STUDY_RESPONSE_INVALID",
            "PAYLOAD_TOO_LARGE",
            "STUDY_RESPONSE_INVALID",
            "STUDY_RESPONSE_INVALID",
            "STUDY_PRIVATE_PAYLOAD",
        ] {
            assert_eq!(
                run_study_request(
                    "capability.read",
                    &json!({}),
                    &opts_base,
                    &mk_ctx(&env, &dir, &seq_http, true)
                )
                .unwrap_err()
                .code,
                expected_code
            );
        }

        // 6. Capability pre-check failures (v2 runtimeEnabled=false, v2 profileId, v3 analysisProfiles/reportTemplates, v4 finalizationProfiles/reviewClasses/disclosurePolicies, v6 methodProfiles/reportTemplates) + actor binding failures
        let cap_mode = std::rc::Rc::new(RefCell::new(0usize));
        let cap_mode_cl = std::rc::Rc::clone(&cap_mode);
        let cap_http = DynamicHttp::new(move |method, url, body| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let sv = req["schemaVersion"].as_str().unwrap();
            let rid = req["requestId"].clone();
            let op = req["operation"].as_str().unwrap();
            let mode = *cap_mode_cl.borrow();
            if op == "capability.read" {
                let mut alt_calc = calc_ref();
                alt_calc["sha256"] = json!(h('f'));
                let data = match mode {
                    0 => {
                        json!({"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": false, "operations": ["capability.read"], "profiles": []})
                    }
                    1 => {
                        json!({"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read", "run.submit", "artifact.read"], "profiles": [{"profileId": "p1", "calculationContractRef": alt_calc}]})
                    }
                    8 => {
                        json!({"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read", "run.submit", "artifact.read"], "profiles": [{"profileId": "p1", "calculationContractRef": calc_ref()}]})
                    }
                    2 => {
                        json!({"type": "capabilities", "contractVersion": "3.0.0", "runtimeEnabled": true, "operations": ["capability.read", "analysis.request", "report.create"], "analysisProfiles": [], "reportTemplates": []})
                    }
                    9 => {
                        json!({"type": "capabilities", "contractVersion": "3.0.0", "runtimeEnabled": true, "operations": ["capability.read", "analysis.request", "report.create"], "analysisProfiles": ["lca.study-analysis-explicit-v1"], "reportTemplates": ["lca.study-report.v1"]})
                    }
                    3 => {
                        json!({"type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": true, "operations": ["capability.read", "comment.append", "share.create", "report.finalize"], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []})
                    }
                    4 => {
                        json!({"type": "capabilities", "contractVersion": "6.0.0", "runtimeEnabled": true, "operations": ["capability.read", "method.assessment.request", "report.create"], "methodProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": [], "limits": {"maxEvidenceRefs": 16, "maxSelectedFactorRecords": 10, "maxFactsBytes": 4194304, "maxProjectionBytes": 2000000}})
                    }
                    10 => {
                        json!({"type": "capabilities", "contractVersion": "6.0.0", "runtimeEnabled": true, "operations": ["capability.read", "method.assessment.request", "report.create"], "methodProfiles": ["lca.study-method-pef-2021-ef31-cement-intermediate.v1"], "reportTemplates": ["lca.study-method-report.v1"], "finalizationProfiles": ["lca.study-report-unreviewed.v1"], "reviewClasses": ["internal"], "disclosurePolicies": ["lca.study-report-summary-share.v1"], "limits": {"maxEvidenceRefs": 16, "maxSelectedFactorRecords": 10, "maxFactsBytes": 4194304, "maxProjectionBytes": 2000000}})
                    }
                    _ => {
                        json!({"type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": true, "operations": ["capability.read", "comment.append", "share.create"], "finalizationProfiles": ["lca.study-report-unreviewed.v1"], "reviewClasses": ["internal"], "disclosurePolicies": ["lca.study-report-summary-share.v1"]})
                    }
                };
                return json_resp(
                    200,
                    &json!({"schemaVersion": sv, "requestId": rid, "ok": true, "data": data}),
                );
            }
            if matches!(
                op,
                "run.submit" | "analysis.request" | "report.create" | "method.assessment.request"
            ) {
                return json_resp(
                    404,
                    &json!({"schemaVersion": sv, "requestId": rid, "ok": false, "code": "NOT_FOUND", "message": "not found", "retryable": false, "issues": []}),
                );
            }
            if op == "artifact.read" {
                return json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "artifact",
                            "studyId": req["studyId"],
                            "artifactRef": req["artifactRef"],
                            "encoding": "base64",
                            "bytes": base64_std_encode(b"tampered-bytes")
                        }
                    }),
                );
            }
            if op == "comment.append" {
                let bad_actor = if mode == 5 { U2 } else { U1 };
                let bad_client = if mode == 6 { U1 } else { U2 };
                return json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {"type": "comment", "value": {"commentId": "c1", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'), "actorId": bad_actor, "clientId": bad_client, "text": "hi", "createdAt": T0}}
                    }),
                );
            }
            // share.create with wrong issuerId
            json_resp(
                200,
                &json!({
                    "schemaVersion": sv, "requestId": rid, "ok": true,
                    "data": {"type": "share", "value": {
                        "shareId": "s1", "studyId": U1, "reportRevisionId": U2, "reportContentHash": h('a'),
                        "exportId": "e1", "finalizationId": "f1", "issuerId": U2, "recipientId": U2,
                        "disclosurePolicyId": "lca.study-report-summary-share.v1", "disclosureContextHash": h('e'),
                        "grantEpoch": 1, "status": "active", "createdAt": T0, "expiresAt": T1, "revokedAt": null,
                        "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10, &h('a')),
                        "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v2", 10, &h('b'))
                    }}
                }),
            )
        });

        *cap_mode.borrow_mut() = 0;
        assert_eq!(
            run_study_request(
                "study.list",
                &json!({"cursor": null, "limit": 1}),
                &opts_base,
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "CAPABILITY_UNAVAILABLE"
        );
        *cap_mode.borrow_mut() = 1;
        assert_eq!(run_study_request("run.submit", &json!({"studyRevisionId": U1, "scenarioRevisionId": U2, "expectedInputHash": h('a'), "profileId": "p1", "calculationContractRef": calc_ref()}), &opts_base, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "CAPABILITY_UNAVAILABLE");
        *cap_mode.borrow_mut() = 8;
        assert_eq!(run_study_request("run.submit", &json!({"studyRevisionId": U1, "scenarioRevisionId": U2, "expectedInputHash": h('a'), "profileId": "p1", "calculationContractRef": calc_ref(), "idempotencyKey": "k-run-ok"}), &opts_base, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "NOT_FOUND");
        assert_eq!(
            run_study_request(
                "artifact.read",
                &art_in_v2,
                &StudyRequestOpts {
                    output_path: Some(&dir.join("bad-art.bin")),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_ARTIFACT_INTEGRITY"
        );
        *cap_mode.borrow_mut() = 2;
        assert_eq!(run_study_request("analysis.request", &json!({"studyId": U1, "profileId": "lca.study-analysis-explicit-v1", "config": v3_cfg}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V3), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "CAPABILITY_UNAVAILABLE");
        let v3_rep_in = json!({
            "studyId": U1, "parentReportRevisionId": null, "templateId": "lca.study-report.v1",
            "runIds": [U1], "analysisIds": [U2],
            "content": { "schemaVersion": "lca.study-report-draft.v1", "title": "T", "claims": [{"claimId": "c1", "bundleRef": ref_obj("analysisFacts", "lca.study-analysis-facts.v1", 10, &h('a')), "factId": "f1", "canonicalValue": "1", "unit": "kg", "display": {"style": "exact"}}], "sections": [], "tables": [], "charts": [], "additionalLimitations": [] }
        });
        assert_eq!(
            run_study_request(
                "report.create",
                &v3_rep_in,
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V3),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "CAPABILITY_UNAVAILABLE"
        );
        *cap_mode.borrow_mut() = 9;
        assert_eq!(run_study_request("analysis.request", &json!({"studyId": U1, "profileId": "lca.study-analysis-explicit-v1", "config": v3_cfg, "idempotencyKey": "k-v3-ok"}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V3), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "NOT_FOUND");
        let mut v3_rep_ok = v3_rep_in.clone();
        v3_rep_ok["idempotencyKey"] = json!("k-v3-rep-ok");
        assert_eq!(
            run_study_request(
                "report.create",
                &v3_rep_ok,
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V3),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "NOT_FOUND"
        );
        *cap_mode.borrow_mut() = 3;
        assert_eq!(run_study_request("report.finalize", &json!({"target": {"type": "reportRevision", "id": U2, "expectedRevision": 1}, "expectedContentHash": h('a'), "expectedReviewStateHash": h('b'), "profileId": "lca.study-report-unreviewed.v1", "acceptedReviewIds": []}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V4), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "CAPABILITY_UNAVAILABLE");
        *cap_mode.borrow_mut() = 4;
        assert_eq!(run_study_request("method.assessment.request", &json!({"studyId": U1, "profileId": "lca.study-method-pef-2021-ef31-cement-intermediate.v1", "config": m_cfg}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V6), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "CAPABILITY_UNAVAILABLE");
        let v6_rep_in = json!({
            "studyId": U1, "parentReportRevisionId": null, "templateId": "lca.study-method-report.v1",
            "runIds": [U1], "methodAssessmentIds": [U2],
            "content": { "schemaVersion": "lca.study-method-report-draft.v1", "title": "T", "claims": [{"claimId": "c1", "bundleRef": {"type": "methodAssessmentFacts", "id": U1, "schemaVersion": "lca.study-method-assessment-facts.v1", "mediaType": "application/json", "contentHash": h('a'), "digestScope": "artifact_bytes_sha256", "byteSize": 10}, "factId": "f1", "canonicalValue": "1", "unit": "kg", "display": {"style": "exact"}}], "sections": [], "tables": [], "charts": [], "additionalLimitations": [] }
        });
        assert_eq!(
            run_study_request(
                "report.create",
                &v6_rep_in,
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V6),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "CAPABILITY_UNAVAILABLE"
        );
        *cap_mode.borrow_mut() = 10;
        assert_eq!(run_study_request("method.assessment.request", &json!({"studyId": U1, "profileId": "lca.study-method-pef-2021-ef31-cement-intermediate.v1", "config": m_cfg, "idempotencyKey": "k-v6-ok"}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V6), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "NOT_FOUND");
        let mut v6_rep_ok = v6_rep_in.clone();
        v6_rep_ok["idempotencyKey"] = json!("k-v6-rep-ok");
        assert_eq!(
            run_study_request(
                "report.create",
                &v6_rep_ok,
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V6),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "NOT_FOUND"
        );

        // Actor & clientId & issuerId binding failures
        *cap_mode.borrow_mut() = 5;
        assert_eq!(
            run_study_request(
                "comment.append",
                &json!({"reportRevisionId": U2, "expectedContentHash": h('a'), "text": "hi"}),
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V4),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_RESPONSE_ACTOR_BINDING"
        );
        *cap_mode.borrow_mut() = 6;
        assert_eq!(
            run_study_request(
                "comment.append",
                &json!({"reportRevisionId": U2, "expectedContentHash": h('a'), "text": "hi"}),
                &StudyRequestOpts {
                    api_version: Some(StudyApiVersion::V4),
                    ..opts_base
                },
                &mk_ctx(&env, &dir, &cap_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_RESPONSE_ACTOR_BINDING"
        );
        *cap_mode.borrow_mut() = 7;
        assert_eq!(run_study_request("share.create", &json!({"reportRevisionId": U2, "expectedContentHash": h('a'), "exportId": "e1", "recipientId": U2, "disclosurePolicyId": "lca.study-report-summary-share.v1", "expiresAt": T1}), &StudyRequestOpts { api_version: Some(StudyApiVersion::V4), ..opts_base }, &mk_ctx(&env, &dir, &cap_http, true)).unwrap_err().code, "STUDY_RESPONSE_ACTOR_BINDING");

        // 7. Export/share download error branches + trust/directory missing files + v3/v4/v5/v6 CLI dispatch
        let fx2 = build_signed_export(StudyRendererVersion::V1, true);
        let a_f = dir.join("anc.json");
        let e_f = dir.join("exp.json");
        fs::write(&a_f, serde_json::to_vec(&fx2.anchors).unwrap()).unwrap();
        fs::write(&e_f, serde_json::to_vec(&fx2.expected).unwrap()).unwrap();
        let bad_sec = dir.join("bad-sec.json");
        fs::write(&bad_sec, "{\"password\":\"x\"}").unwrap();
        assert!(read_study_export_trust(&dir.join("missing"), &e_f).is_err());
        assert!(read_study_export_trust(&a_f, &dir.join("missing")).is_err());
        assert!(read_study_export_trust(&bad_sec, &e_f).is_err());
        assert!(read_study_export_trust(&a_f, &bad_sec).is_err());
        let (a_vec, exp_s, _) = read_study_export_trust(&a_f, &e_f).unwrap();
        assert_eq!(
            verify_study_export_directory(&dir.join("no-dir"), &a_vec, &exp_s, StudyApiVersion::V4)
                .err()
                .unwrap()
                .code,
            "STUDY_EXPORT_DIRECTORY_INVALID"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let no_rd = dir.join("no-read-dir");
            fs::create_dir_all(&no_rd).unwrap();
            fs::set_permissions(&no_rd, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(
                verify_study_export_directory(&no_rd, &a_vec, &exp_s, StudyApiVersion::V4).is_err()
            );
            fs::set_permissions(&no_rd, fs::Permissions::from_mode(0o700)).unwrap();
            // Directory with all 4 files where one is unreadable -> covers read_study_bytes errors on each file
            for fname in EXPORT_DIR_FILES {
                let d4 = dir.join(format!("d4-{fname}"));
                fs::create_dir_all(&d4).unwrap();
                for f in EXPORT_DIR_FILES {
                    fs::write(d4.join(f), "{}").unwrap();
                }
                fs::set_permissions(d4.join(fname), fs::Permissions::from_mode(0o000)).unwrap();
                assert!(
                    verify_study_export_directory(&d4, &a_vec, &exp_s, StudyApiVersion::V4)
                        .is_err()
                );
                fs::set_permissions(d4.join(fname), fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        // verify_export_parts invalid receipt & invalid signature
        assert!(
            verify_export_parts(
                ParsedExportBundle {
                    manifest_bytes: b"{}".to_vec(),
                    receipt: json!({}),
                    files: vec![]
                },
                &a_vec,
                &exp_s,
                StudyApiVersion::V4,
                None
            )
            .is_err()
        );
        let mut bad_p = parse_export_bundle(StudyApiVersion::V4, &fx2.bundle_bytes).unwrap();
        bad_p.manifest_bytes = b"{}".to_vec();
        assert!(verify_export_parts(bad_p, &a_vec, &exp_s, StudyApiVersion::V4, None).is_err());

        // run_study_export_files error paths: bad bundle file, bad bundle bytes, non-obj input, bad selection, output exists, corrupt downloaded bundle, manifest version mismatch, record field mismatch
        let bad_b = dir.join("bad-b.json");
        fs::write(&bad_b, "not-bundle").unwrap();
        assert!(
            run_study_export_files(
                "verify",
                &a_f,
                &e_f,
                None,
                Some(&dir.join("no-b")),
                None,
                None,
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .is_err()
        );
        assert_eq!(
            run_study_export_files(
                "verify",
                &a_f,
                &e_f,
                None,
                Some(&bad_b),
                None,
                None,
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_EXPORT_VERIFICATION_FAILED"
        );
        let non_obj_in = dir.join("non-obj.json");
        fs::write(&non_obj_in, "[]").unwrap();
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&non_obj_in),
                Some(&dir.join("d1")),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_EXPORT_SELECTION"
        );
        let existing_out = dir.join("existing-out");
        fs::create_dir_all(&existing_out).unwrap();
        let good_dl_in = dir.join("good-dl.json");
        fs::write(&good_dl_in, "{\"exportId\":\"exp-1\"}").unwrap();
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&existing_out),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &auth_only_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_OUTPUT_EXISTS"
        );

        // Corrupt downloaded bundle + schema mismatch + record mismatch in run_study_export_files
        let dl_err_mode = std::rc::Rc::new(RefCell::new(0usize));
        let dl_err_mode_cl = std::rc::Rc::clone(&dl_err_mode);
        let fx2_bytes = fx2.bundle_bytes.clone();
        let fx2_man = fx2.manifest.clone();
        let fx2_rec = fx2.receipt.clone();
        let fx2_exp = fx2.expected.clone();
        let fx2_psha = fx2.projection_sha.clone();
        let dl_err_http = DynamicHttp::new(move |method, url, body| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let sv = req["schemaVersion"].as_str().unwrap();
            let rid = req["requestId"].clone();
            if req["operation"].as_str() == Some("capability.read") {
                let data = if sv == "lca.study-api.v5" {
                    json!({"type": "capabilities", "contractVersion": "5.0.0", "runtimeEnabled": true, "operations": ["capability.read", "export.download"], "analysisProfiles": [], "reportTemplates": [], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []})
                } else {
                    json!({"type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": true, "operations": ["capability.read", "export.download"], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []})
                };
                return json_resp(
                    200,
                    &json!({"schemaVersion": sv, "requestId": rid, "ok": true, "data": data}),
                );
            }
            let m = *dl_err_mode_cl.borrow();
            let (raw_b, proj_sha, bund_sv, man_sv, view_sv) = match m {
                0 => (
                    b"{}".to_vec(),
                    fx2_psha.clone(),
                    "lca.study-export-bundle.v2",
                    "lca.study-export-manifest.v2",
                    "lca.study-report-view.v1",
                ),
                1 => (
                    fx2_bytes.clone(),
                    fx2_psha.clone(),
                    "lca.study-export-bundle.v3",
                    "lca.study-export-manifest.v3",
                    "lca.study-report-view.v2",
                ),
                _ => (
                    fx2_bytes.clone(),
                    h('0'),
                    "lca.study-export-bundle.v2",
                    "lca.study-export-manifest.v2",
                    "lca.study-report-view.v1",
                ),
            };
            json_resp(
                200,
                &json!({
                    "schemaVersion": sv, "requestId": rid, "ok": true,
                    "data": {
                        "type": "exportDownload",
                        "export": {
                            "exportId": "exp-1",
                            "studyId": fx2_exp["studyId"],
                            "reportRevisionId": fx2_exp["reportRevisionId"],
                            "reportContentHash": fx2_exp["reportContentHash"],
                            "finalization": fx2_man["finalization"],
                            "generatedAt": fx2_man["generatedAt"],
                            "projectionRef": ref_obj("reportProjection", view_sv, 10, &proj_sha),
                            "resourcesRef": ref_obj("renderResources", man_sv, 10, &h('a')),
                            "bundleRef": ref_obj("reportExportBundle", bund_sv, raw_b.len() as u64, &sha256_hex(&raw_b)),
                            "receipt": fx2_rec
                        },
                        "encoding": "base64",
                        "bytes": base64_std_encode(&raw_b)
                    }
                }),
            )
        });
        *dl_err_mode.borrow_mut() = 0;
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&dir.join("dl-e0")),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &dl_err_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_EXPORT_VERIFICATION_FAILED"
        );
        *dl_err_mode.borrow_mut() = 1;
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&dir.join("dl-e1")),
                5000,
                StudyApiVersion::V5,
                "export",
                &mk_ctx(&env, &dir, &dl_err_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_EXPORT_SELECTION"
        );
        *dl_err_mode.borrow_mut() = 2;
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&dir.join("dl-e2")),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &dl_err_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_EXPORT_SELECTION"
        );
        // Valid download bytes with wrong expected trust -> verify_export_parts error (L1865) & publish_study_export error (L1917) + !stage.exists() (L1768)
        let mut wrong_exp = fx2.expected.clone();
        wrong_exp["studyId"] = json!(U2);
        let wrong_e_f = dir.join("wrong-exp.json");
        fs::write(&wrong_e_f, serde_json::to_vec(&wrong_exp).unwrap()).unwrap();
        let ok_dl_http = DynamicHttp::new({
            let fx2_bytes = fx2.bundle_bytes.clone();
            let fx2_man = fx2.manifest.clone();
            let fx2_rec = fx2.receipt.clone();
            let fx2_exp = fx2.expected.clone();
            let fx2_psha = fx2.projection_sha.clone();
            move |method, url, body| {
                if method == "GET" && url.ends_with("/auth/v1/user") {
                    return json_resp(
                        200,
                        &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                    );
                }
                let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
                let sv = req["schemaVersion"].as_str().unwrap();
                let rid = req["requestId"].clone();
                if req["operation"].as_str() == Some("capability.read") {
                    return json_resp(
                        200,
                        &json!({"schemaVersion": sv, "requestId": rid, "ok": true, "data": {"type": "capabilities", "contractVersion": "4.0.0", "runtimeEnabled": true, "operations": ["capability.read", "export.download"], "finalizationProfiles": [], "reviewClasses": [], "disclosurePolicies": []}}),
                    );
                }
                json_resp(
                    200,
                    &json!({
                        "schemaVersion": sv, "requestId": rid, "ok": true,
                        "data": {
                            "type": "exportDownload",
                            "export": {
                                "exportId": "exp-1",
                                "studyId": fx2_exp["studyId"],
                                "reportRevisionId": fx2_exp["reportRevisionId"],
                                "reportContentHash": fx2_exp["reportContentHash"],
                                "finalization": fx2_man["finalization"],
                                "generatedAt": fx2_man["generatedAt"],
                                "projectionRef": ref_obj("reportProjection", "lca.study-report-view.v1", 10, &fx2_psha),
                                "resourcesRef": ref_obj("renderResources", "lca.study-export-manifest.v2", 10, &h('a')),
                                "bundleRef": ref_obj("reportExportBundle", "lca.study-export-bundle.v2", fx2_bytes.len() as u64, &sha256_hex(&fx2_bytes)),
                                "receipt": fx2_rec
                            },
                            "encoding": "base64",
                            "bytes": base64_std_encode(&fx2_bytes)
                        }
                    }),
                )
            }
        });
        assert!(
            run_study_export_files(
                "download",
                &a_f,
                &wrong_e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&dir.join("dl-bad-ver")),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &ok_dl_http, true)
            )
            .is_err()
        );
        let block_file = dir.join("block-file");
        fs::write(&block_file, "x").unwrap();
        assert_eq!(
            run_study_export_files(
                "download",
                &a_f,
                &e_f,
                None,
                None,
                Some(&good_dl_in),
                Some(&block_file.join("out")),
                5000,
                StudyApiVersion::V4,
                "export",
                &mk_ctx(&env, &dir, &ok_dl_http, true)
            )
            .unwrap_err()
            .code,
            "STUDY_OUTPUT_WRITE_FAILED"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dir.join("ro-stage-parent");
            fs::create_dir_all(&ro_dir).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
            let v_ok = verify_export_parts(
                parse_export_bundle(StudyApiVersion::V4, &fx2.bundle_bytes).unwrap(),
                &a_vec,
                &exp_s,
                StudyApiVersion::V4,
                None,
            )
            .unwrap();
            let pub_err =
                publish_study_export(&ro_dir.join("missing-sub").join("out"), &v_ok).unwrap_err();
            assert_eq!(pub_err.code, "STUDY_OUTPUT_WRITE_FAILED");
            assert_eq!(pub_err.details.as_deref(), Some(&json!({})));
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        // Remaining run_study_export_files error propagations + CLI L2177
        let valid_b_file = dir.join("valid-fx2.json");
        fs::write(&valid_b_file, &fx2.bundle_bytes).unwrap();
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "verify",
                    "--bundle",
                    valid_b_file.to_str().unwrap(),
                    "--anchors",
                    "missing-a.json",
                    "--expected",
                    e_f.to_str().unwrap()
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "verify",
                    "--directory",
                    "missing-dir",
                    "--anchors",
                    a_f.to_str().unwrap(),
                    "--expected",
                    e_f.to_str().unwrap()
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "verify",
                    "--bundle",
                    valid_b_file.to_str().unwrap(),
                    "--anchors",
                    a_f.to_str().unwrap(),
                    "--expected",
                    wrong_e_f.to_str().unwrap()
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "download",
                    "--api-version",
                    "4",
                    "--input",
                    "missing-in.json",
                    "--output-dir",
                    dir.join("no-out").to_str().unwrap(),
                    "--anchors",
                    a_f.to_str().unwrap(),
                    "--expected",
                    e_f.to_str().unwrap()
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "download",
                    "--api-version",
                    "4",
                    "--input",
                    good_dl_in.to_str().unwrap(),
                    "--output-dir",
                    dir.join("no-out2").to_str().unwrap(),
                    "--anchors",
                    a_f.to_str().unwrap(),
                    "--expected",
                    e_f.to_str().unwrap()
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );

        // 8. CLI dispatch for capabilities across v3, v4, v5, v6 + bad wait-ms/poll-ms/timeout-ms/missing-input/missing-intent + task wait poll-ms invalid & 2nd poll err
        for ver in ["3", "4", "5", "6"] {
            let r = run_study_command(
                &s_args(&["capabilities", "--api-version", ver, "--json"]),
                &mk_ctx(&env, &dir, &bad_auth_http, true),
            );
            assert_eq!(r.exit_code, 1);
        }
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "export",
                    "verify",
                    "--bundle",
                    bad_b.to_str().unwrap(),
                    "--anchors",
                    a_f.to_str().unwrap(),
                    "--expected",
                    e_f.to_str().unwrap(),
                    "--timeout-ms",
                    "bad"
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_study_command(
                &s_args(&["request", "recover", "--intent-file", "no-intent.json"]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&["get", "--input", "no-input.json"]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "task",
                    "wait",
                    "--input",
                    good_dl_in.to_str().unwrap(),
                    "--wait-ms",
                    "bad"
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "task",
                    "wait",
                    "--input",
                    dir.join("no-t").to_str().unwrap(),
                    "--poll-ms",
                    "0"
                ]),
                &mk_ctx(&env, &dir, &bad_auth_http, false)
            )
            .exit_code,
            1
        );
        let task_in = dir.join("task-edge.json");
        fs::write(
            &task_in,
            serde_json::to_vec(&json!({"studyId": U1, "resource": {"type": "run", "id": U2}}))
                .unwrap(),
        )
        .unwrap();
        let poll_count = RefCell::new(0usize);
        let wait_err_http = DynamicHttp::new(move |method, url, body| {
            if method == "GET" && url.ends_with("/auth/v1/user") {
                return json_resp(
                    200,
                    &json!({"id": U1, "email": "u@example.com", "role": "authenticated"}),
                );
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let rid = req["requestId"].clone();
            if req["operation"].as_str() == Some("capability.read") {
                return json_resp(
                    200,
                    &json!({"schemaVersion": STUDY_API_V2, "requestId": rid, "ok": true, "data": {"type": "capabilities", "contractVersion": "2.0.0", "runtimeEnabled": true, "operations": ["capability.read", "task.read"], "profiles": []}}),
                );
            }
            let mut n = poll_count.borrow_mut();
            *n += 1;
            if *n == 3 {
                return Err(AppError::cli("NET_ERR", "poll fail", 1));
            }
            json_resp(
                200,
                &json!({
                    "schemaVersion": STUDY_API_V2, "requestId": rid, "ok": true,
                    "data": {"type": "task", "value": {"studyId": U1, "resource": req["resource"], "execution": {"jobId": "j1", "status": "queued", "phase": null, "progress": null}, "errorCode": null}}
                }),
            )
        });
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "task",
                    "wait",
                    "--input",
                    task_in.to_str().unwrap(),
                    "--poll-ms",
                    "0"
                ]),
                &mk_ctx(&env, &dir, &wait_err_http, true)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_study_command(
                &s_args(&[
                    "task",
                    "wait",
                    "--input",
                    task_in.to_str().unwrap(),
                    "--wait-ms",
                    "500",
                    "--poll-ms",
                    "1"
                ]),
                &mk_ctx(&env, &dir, &wait_err_http, true)
            )
            .exit_code,
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
