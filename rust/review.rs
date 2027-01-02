use crate::dataset_local::list_content_references;
use crate::dataset_remote::{
    DatasetQueryParams, dataset_read_page, dataset_table, is_exact_version,
};
use crate::dataset_write::{
    apply_service_rejection, command_result_from_value, home_state_operations_dir,
    service_rejection, with_mutation_journal,
};
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, assert_separate_command_files,
    attach_reply_template, command_failure, content_digest, format_utc_iso8601, next_cursor,
    parse_strict_options, query_cursor, read_command_input_from, render_command_help,
    render_result, require_json_object, require_json_text, require_text, sha256_json,
    shell_argument, write_command_output_checked,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, SupabaseRestRuntime, assert_online,
    build_supabase_auth_headers, fetch_current_user, http_request_text,
    require_supabase_rest_runtime, resolve_user_session,
};
use crate::tidas_exec::{TidasRunner, run_document_analysis};
use crate::{CliResult, NextAction, suggestion_next_actions};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use url::Url;

pub const REVIEW_ACTIONS: &[&str] = &[
    "submit",
    "resubmit",
    "get",
    "list",
    "opinions",
    "materials",
    "comment",
    "decide",
    "capabilities",
    "package",
    "workload",
    "draft save",
];

const ALL_REVIEW_ACTIONS: &[&str] = &[
    "submit",
    "resubmit",
    "get",
    "list",
    "opinions",
    "materials",
    "comment",
    "decide",
    "capabilities",
    "package",
    "workload",
    "draft save",
    "draft",
    "withdraw",
];

const EDITABLE_TYPES: &[&str] = &["flow", "process", "model", "source", "contact"];
const REVIEW_ADMIN_QUEUES: &[&str] = &["unassigned", "in-progress", "completed"];
const REVIEWER_QUEUES: &[&str] = &["pending", "submitted", "completed"];
const REVIEW_SCOPE_TABLES: &[&str] = &[
    "contacts",
    "sources",
    "unitgroups",
    "flowproperties",
    "flows",
    "processes",
    "lifecyclemodels",
];
const ROUTE_DENIED: &str = "OAuth client is not authorized for this API route";
const REVIEW_HTTP_TIMEOUT_MS: u64 = 10_000;

const SUBMISSION_REFUSALS: &[(&str, u16, CommandErrorCategory)] = &[
    ("INVALID_DATASET_TABLE", 400, CommandErrorCategory::Input),
    (
        "ROOT_DATASET_NOT_OWNED",
        403,
        CommandErrorCategory::Authentication,
    ),
    (
        "APPROVED_DATASET_IMMUTABLE",
        409,
        CommandErrorCategory::Conflict,
    ),
    ("DATA_UNDER_REVIEW", 409, CommandErrorCategory::Conflict),
    ("REVIEW_SCOPE_DRIFT", 409, CommandErrorCategory::Conflict),
];

const COMMENT_REFUSALS: &[(&str, u16, CommandErrorCategory)] = &[
    (
        "REVIEWER_REQUIRED",
        403,
        CommandErrorCategory::Authentication,
    ),
    ("PGRST301", 401, CommandErrorCategory::Authentication),
    (
        "INVALID_REVISION_CHECKSUM",
        400,
        CommandErrorCategory::Input,
    ),
    (
        "REVIEW_COMMENT_ALREADY_SUBMITTED",
        409,
        CommandErrorCategory::Conflict,
    ),
    (
        "REVIEW_REVISION_MISMATCH",
        409,
        CommandErrorCategory::Conflict,
    ),
    ("INVALID_COMMENT_JSON", 400, CommandErrorCategory::Input),
    ("INVALID_REVIEW_STATE", 409, CommandErrorCategory::Conflict),
    ("INVALID_COMMENT_STATE", 409, CommandErrorCategory::Conflict),
];

const DECIDE_REFUSALS: &[(&str, u16, CommandErrorCategory)] = &[
    (
        "REVIEWER_REQUIRED",
        403,
        CommandErrorCategory::Authentication,
    ),
    ("PGRST301", 401, CommandErrorCategory::Authentication),
    (
        "REVIEW_COMMENT_NOT_PENDING",
        409,
        CommandErrorCategory::Conflict,
    ),
];

const PROGRESS_FIELDS: &[&str] = &[
    "reference_review_id",
    "target_table",
    "data_id",
    "data_version",
    "data_name",
    "submitted_revision_checksum",
    "state_code",
    "reviewer_count",
    "completed_reviewer_count",
    "actor_comment_state_code",
    "actor_comment_modified_at",
];

pub fn is_data_api_auth_refresh_replay_safe(url: &str, method: &str) -> bool {
    let upper = method.to_ascii_uppercase();
    if upper == "GET" || upper == "HEAD" {
        return true;
    }
    if upper != "POST" {
        return false;
    }
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let path = parsed.path().trim_end_matches('/');
    let Some(rpc) = path.strip_prefix("/rest/v1/rpc/") else {
        return false;
    };
    if rpc.contains('/') {
        return false;
    }
    matches!(
        rpc,
        "qry_review_get_capabilities_v1"
            | "qry_review_get_admin_queue_items_strict_v1"
            | "qry_review_get_member_queue_items_strict_v1"
            | "qry_root_review_reference_progress_v2"
            | "qry_review_get_member_workload_summary_v1"
            | "qry_review_get_comment_items"
            | "qry_review_get_items"
            | "qry_review_submit_scope"
            | "cmd_dataset_derivative_rebuild_read"
            | "cmd_dataset_derivative_rebuild_snapshot"
    )
}

fn is_hex_uuid(value: &str) -> bool {
    let b = value.as_bytes();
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

fn is_hex64(value: &str, lowercase_only: bool) -> bool {
    value.len() == 64
        && value.bytes().all(|b| {
            if lowercase_only {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn is_safe_service_code_pattern(code: &str) -> bool {
    let b = code.as_bytes();
    if b.len() == 5 {
        return b
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    }
    if b.len() == 8 && &b[..5] == b"PGRST" {
        return b[5..].iter().all(u8::is_ascii_digit);
    }
    false
}

fn safe_service_reasons(status: u16, code: &str) -> Option<&'static [&'static str]> {
    match (status, code) {
        (403, "42501") => Some(&[ROUTE_DENIED, "AUTH_REQUIRED", "REVIEW_ROLE_REQUIRED"]),
        (400, "22023") => Some(&["INVALID_REVIEW_QUEUE_STATUS", "INVALID_REVIEW_ROLE_FILTER"]),
        (400, "INVALID_REVISION_CHECKSUM") => {
            Some(&["Expected revision checksum must contain 64 hexadecimal characters"])
        }
        (409, "REVIEW_COMMENT_ALREADY_SUBMITTED") => {
            Some(&["Submitted reviewer opinion cannot be overwritten via draft capability"])
        }
        (409, "REVIEW_REVISION_MISMATCH") => Some(&["The submitted review revision has changed"]),
        (401, "PGRST301") => Some(&["JWT expired"]),
        (401, "AUTH_REQUIRED") => Some(&["Authentication required"]),
        (404, "DATASET_NOT_FOUND") => Some(&["Dataset not found"]),
        (400, "INVALID_DATASET_TABLE") => {
            Some(&["Unsupported dataset table for review submission"])
        }
        (403, "ROOT_DATASET_NOT_OWNED") => Some(&["Only the dataset owner can submit review"]),
        (403, "REFERENCE_ACCESS_DENIED") => Some(&["A referenced dataset is not accessible"]),
        (409, "APPROVED_DATASET_IMMUTABLE") => Some(&["Only a Draft dataset can be submitted"]),
        (409, "DATA_UNDER_REVIEW") => Some(&[
            "Only a Draft dataset can be submitted",
            "An active Root Review already exists",
        ]),
        (409, "ROOT_OWNER_UNRESOLVED") | (409, "REFERENCE_OWNER_UNRESOLVED") => {
            Some(&["Dataset owner could not be resolved"])
        }
        (409, "REVIEW_SCOPE_DRIFT") => {
            Some(&["Related review submission scope does not match the authorized scope"])
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServiceDiagnostic {
    http_status: Option<u16>,
    service_code: Option<String>,
    message: Option<String>,
}

impl ServiceDiagnostic {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        if let Some(s) = self.http_status {
            m.insert("httpStatus".to_string(), json!(s));
        }
        if let Some(ref sc) = self.service_code {
            m.insert("serviceCode".to_string(), json!(sc));
        }
        if let Some(ref msg) = self.message {
            m.insert("message".to_string(), json!(msg));
        }
        Value::Object(m)
    }
}

fn review_service_diagnostic(payload: &Value, status: Option<u16>) -> ServiceDiagnostic {
    let obj = payload.as_object();
    let code = obj.and_then(|o| o.get("code")).and_then(Value::as_str);
    let message = obj.and_then(|o| o.get("message")).and_then(Value::as_str);
    let reasons = match (status, code) {
        (Some(s), Some(c)) => safe_service_reasons(s, c),
        _ => None,
    };
    let reason = message
        .filter(|m| reasons.is_some_and(|list| list.contains(m)))
        .map(ToString::to_string);
    let service_code = code
        .filter(|c| reasons.is_some() || is_safe_service_code_pattern(c))
        .map(ToString::to_string);
    ServiceDiagnostic {
        http_status: status.filter(|&s| s > 0),
        service_code,
        message: reason,
    }
}

fn is_review_oauth_route_denial(message: Option<&str>) -> bool {
    message == Some(ROUTE_DENIED)
}

fn review_failure_kind(diag: &ServiceDiagnostic) -> Option<(&'static str, CommandErrorCategory)> {
    let msg = diag.message.as_deref();
    let sc = diag.service_code.as_deref();
    if msg == Some("AUTH_REQUIRED")
        || (diag.http_status == Some(401) && matches!(sc, Some("AUTH_REQUIRED") | Some("PGRST301")))
    {
        return Some(("AUTH_REQUIRED", CommandErrorCategory::Authentication));
    }
    if msg == Some("REVIEW_ROLE_REQUIRED") {
        return Some(("ROLE_REQUIRED", CommandErrorCategory::Authorization));
    }
    if is_review_oauth_route_denial(msg) {
        return Some((
            "CLIENT_CAPABILITY_MISSING",
            CommandErrorCategory::Authorization,
        ));
    }
    if let Some(m) = msg
        && matches!(
            m,
            "INVALID_REVIEW_QUEUE_STATUS" | "INVALID_REVIEW_ROLE_FILTER"
        )
    {
        return Some((
            if m == "INVALID_REVIEW_QUEUE_STATUS" {
                "INVALID_REVIEW_QUEUE_STATUS"
            } else {
                "INVALID_REVIEW_ROLE_FILTER"
            },
            CommandErrorCategory::Input,
        ));
    }
    if sc == Some("INVALID_REVISION_CHECKSUM") {
        return Some(("INVALID_REVISION_CHECKSUM", CommandErrorCategory::Input));
    }
    if sc == Some("REVIEW_COMMENT_ALREADY_SUBMITTED") {
        return Some((
            "REVIEW_COMMENT_ALREADY_SUBMITTED",
            CommandErrorCategory::Conflict,
        ));
    }
    if sc == Some("REVIEW_REVISION_MISMATCH") {
        return Some(("REVIEW_REVISION_MISMATCH", CommandErrorCategory::Conflict));
    }
    None
}

#[derive(Debug, Clone)]
struct ReviewReadServiceError {
    diagnostic: CommandErrorBody,
}

impl ReviewReadServiceError {
    fn from_parts(
        code: &str,
        category: CommandErrorCategory,
        message: impl Into<String>,
        http_status: Option<u16>,
        service_code: Option<&str>,
    ) -> Self {
        Self {
            diagnostic: CommandErrorBody {
                category,
                code: code.to_string(),
                message: message.into(),
                http_status: http_status.filter(|&s| s > 0),
                service_code: service_code.map(ToString::to_string),
                timed_out: None,
            },
        }
    }

    fn invalid_response(status: u16) -> Self {
        Self::from_parts(
            "REVIEW_READ_INVALID_RESPONSE",
            CommandErrorCategory::Service,
            "Review read returned an invalid response.",
            if status > 0 { Some(status) } else { None },
            None,
        )
    }
}

#[derive(Debug)]
enum ReviewErr {
    App(AppError),
    Service(ReviewReadServiceError),
}

impl From<AppError> for ReviewErr {
    fn from(e: AppError) -> Self {
        Self::App(e)
    }
}

impl From<ReviewReadServiceError> for ReviewErr {
    fn from(e: ReviewReadServiceError) -> Self {
        Self::Service(e)
    }
}

fn check_service_response(
    status: u16,
    error_payload: Option<&Value>,
) -> Result<(), ReviewReadServiceError> {
    if error_payload.is_some() || !(200..300).contains(&status) {
        let payload = error_payload.unwrap_or(&Value::Null);
        let diag = review_service_diagnostic(payload, if status > 0 { Some(status) } else { None });
        let (code, category) = review_failure_kind(&diag).unwrap_or((
            "REVIEW_READ_FAILED",
            if status == 401 {
                CommandErrorCategory::Authentication
            } else {
                CommandErrorCategory::Service
            },
        ));
        let msg = diag.message.unwrap_or_else(|| {
            if status == 0 {
                "Review read failed before receiving an HTTP response.".to_string()
            } else {
                "Review read failed at the service.".to_string()
            }
        });
        return Err(ReviewReadServiceError::from_parts(
            code,
            category,
            msg,
            diag.http_status,
            diag.service_code.as_deref(),
        ));
    }
    Ok(())
}

struct ReviewSession {
    runtime: SupabaseRestRuntime,
    environment: String,
    actor: String,
    access_token: String,
}

fn extract_origin(url: &str) -> String {
    let parsed = Url::parse(url).unwrap();
    parsed.origin().ascii_serialization()
}

fn establish_review_session(
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<ReviewSession, ReviewErr> {
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session = resolve_user_session(
        &runtime,
        transport,
        REVIEW_HTTP_TIMEOUT_MS,
        false,
        SystemTime::now(),
    )?;
    let environment = extract_origin(&runtime.rest_base_url);
    let (actor, _) = match fetch_current_user(
        &runtime.project_base_url,
        &runtime.publishable_key,
        &session.access_token,
        REVIEW_HTTP_TIMEOUT_MS,
        transport,
    ) {
        Ok(u) => u,
        Err(err) => {
            if err
                .details
                .as_ref()
                .and_then(|d| d.get("status"))
                .and_then(Value::as_u64)
                == Some(401)
            {
                return Err(ReviewReadServiceError::from_parts(
                    "AUTH_REQUIRED",
                    CommandErrorCategory::Authentication,
                    "Authentication required",
                    Some(401),
                    None,
                )
                .into());
            }
            return Err(err.into());
        }
    };
    Ok(ReviewSession {
        runtime,
        environment,
        actor,
        access_token: session.access_token,
    })
}

struct PostgrestRpcResponse {
    status: u16,
    data: Value,
    error: Option<Value>,
    count: Option<usize>,
}

fn parse_content_range_total(header: Option<&str>) -> Option<usize> {
    let raw = header?.trim();
    let (_, total_str) = raw.rsplit_once('/')?;
    if total_str == "*" {
        return None;
    }
    total_str.trim().parse::<usize>().ok()
}

#[allow(clippy::too_many_arguments)]
fn call_api_rpc_raw(
    rest_base_url: &str,
    rpc_name: &str,
    method: &str,
    query_params: &[(String, String)],
    json_body: Option<&Value>,
    exact_count: bool,
    publishable_key: &str,
    access_token: &str,
    transport: &dyn HttpTransport,
) -> PostgrestRpcResponse {
    let mut url = Url::parse(&format!(
        "{}/rpc/{rpc_name}",
        rest_base_url.trim_end_matches('/')
    ))
    .unwrap();
    if !query_params.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in query_params {
            pairs.append_pair(k, v);
        }
    }
    let url_str = url.to_string();
    let upper = method.to_ascii_uppercase();
    let body_text_req = json_body.map(|v| serde_json::to_string(v).unwrap());
    let mut headers = build_supabase_auth_headers(publishable_key, access_token);
    if upper == "GET" || upper == "HEAD" {
        headers.push(("Accept-Profile".to_string(), "api".to_string()));
    } else {
        headers.push(("Content-Profile".to_string(), "api".to_string()));
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
    }
    if exact_count {
        headers.push(("Prefer".to_string(), "count=exact".to_string()));
    }
    let resp = match http_request_text(
        transport,
        &upper,
        &url_str,
        &headers,
        body_text_req.as_deref(),
        HttpRequestOptions {
            timeout_ms: REVIEW_HTTP_TIMEOUT_MS,
            max_bytes: None,
            allow_redirects: false,
        },
    ) {
        Ok(r) => r,
        Err(_) => {
            return PostgrestRpcResponse {
                status: 0,
                data: Value::Null,
                error: Some(Value::Null),
                count: None,
            };
        }
    };

    // Match reviewFetch: 404 with non-object body must remain a service failure, never an empty array.
    let body_text = if resp.status == 404 && !resp.body.trim_start().starts_with('{') {
        "{}".to_string()
    } else {
        resp.body.clone()
    };

    let cr_hdr = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-range"))
        .map(|(_, v)| v.as_str());
    let count = parse_content_range_total(cr_hdr);
    if !(200..300).contains(&resp.status) {
        let err_val = serde_json::from_str::<Value>(&body_text).unwrap_or(Value::Null);
        return PostgrestRpcResponse {
            status: resp.status,
            data: Value::Null,
            error: Some(err_val),
            count,
        };
    }
    match serde_json::from_str::<Value>(&body_text) {
        Ok(parsed) => PostgrestRpcResponse {
            status: resp.status,
            data: parsed,
            error: None,
            count,
        },
        Err(_) => PostgrestRpcResponse {
            status: resp.status,
            data: Value::Null,
            error: Some(Value::Null),
            count,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn call_checked_api_rpc(
    rest_base_url: &str,
    rpc_name: &str,
    method: &str,
    query_params: &[(String, String)],
    json_body: Option<&Value>,
    exact_count: bool,
    publishable_key: &str,
    access_token: &mut String,
    refresh_runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
) -> Result<PostgrestRpcResponse, ReviewErr> {
    let url_str = format!("{}/rpc/{rpc_name}", rest_base_url.trim_end_matches('/'));
    let upper = method.to_ascii_uppercase();
    let mut resp = call_api_rpc_raw(
        rest_base_url,
        rpc_name,
        method,
        query_params,
        json_body,
        exact_count,
        publishable_key,
        access_token,
        transport,
    );
    if is_data_api_auth_refresh_replay_safe(&url_str, &upper)
        && matches!(resp.status, 401 | 403)
        && refresh_runtime.auth_mode == crate::supabase_http::SupabaseAuthMode::OAuth
    {
        let refreshed = resolve_user_session(
            refresh_runtime,
            transport,
            REVIEW_HTTP_TIMEOUT_MS,
            true,
            SystemTime::now(),
        )?;
        *access_token = refreshed.access_token;
        resp = call_api_rpc_raw(
            rest_base_url,
            rpc_name,
            method,
            query_params,
            json_body,
            exact_count,
            publishable_key,
            access_token,
            transport,
        );
    }
    check_service_response(resp.status, resp.error.as_ref())?;
    Ok(resp)
}

#[derive(Debug, Clone)]
struct ReviewTarget {
    dataset_type: String,
    id: String,
    version: String,
}

impl ReviewTarget {
    fn to_json(&self) -> Value {
        json!({
            "type": self.dataset_type,
            "id": self.id,
            "version": self.version,
        })
    }
}

fn exact_review_target(
    dataset_type: Option<&str>,
    id: Option<&str>,
    version: Option<&str>,
) -> Result<ReviewTarget, AppError> {
    let Some(t) = dataset_type.filter(|t| EDITABLE_TYPES.contains(t)) else {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Provide --type flow|process|model|source|contact, --data-id UUID and --data-version 00.00.000 together.",
        ));
    };
    let (Some(i), Some(v)) = (id, version) else {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Provide --type flow|process|model|source|contact, --data-id UUID and --data-version 00.00.000 together.",
        ));
    };
    if !is_hex_uuid(i) || !is_exact_version(v) {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Provide --type flow|process|model|source|contact, --data-id UUID and --data-version 00.00.000 together.",
        ));
    }
    Ok(ReviewTarget {
        dataset_type: t.to_string(),
        id: i.to_ascii_lowercase(),
        version: v.to_string(),
    })
}

fn dataset_type_for_table(table: &str) -> Option<&'static str> {
    match table {
        "flows" => Some("flow"),
        "processes" => Some("process"),
        "lifecyclemodels" => Some("model"),
        "sources" => Some("source"),
        "contacts" => Some("contact"),
        "flowproperties" => Some("flowproperty"),
        "unitgroups" => Some("unitgroup"),
        "lciamethods" => Some("lciamethod"),
        _ => None,
    }
}

fn opinion_review(row: &Map<String, Value>) -> Option<Value> {
    let json_obj = row.get("json").and_then(Value::as_object);
    let data_obj = json_obj
        .and_then(|j| j.get("data"))
        .and_then(Value::as_object);
    let id_str = row.get("id").and_then(Value::as_str)?;
    let table = row.get("target_table").and_then(Value::as_str)?;
    let data_id = row
        .get("data_id")
        .filter(|v| !v.is_null())
        .or_else(|| data_obj.and_then(|d| d.get("id")))
        .and_then(Value::as_str)?;
    let data_version = row
        .get("data_version")
        .filter(|v| !v.is_null())
        .or_else(|| data_obj.and_then(|d| d.get("version")))
        .and_then(Value::as_str)?;
    let state_code = row.get("state_code").and_then(Value::as_i64)?;
    let scope = row.get("opinion_scope").and_then(Value::as_str)?;
    let checksum = match row.get("submitted_revision_checksum") {
        Some(Value::Null) => Value::Null,
        Some(Value::String(s)) if is_hex64(s, true) => Value::String(s.clone()),
        _ => return None,
    };
    if !is_hex_uuid(id_str)
        || !is_hex_uuid(data_id)
        || !is_exact_version(data_version)
        || !matches!(scope, "admin" | "reviewer" | "returned")
    {
        return None;
    }
    let dtype = dataset_type_for_table(table)?;
    let rejection_message = if state_code == -1 {
        json_obj
            .and_then(|j| j.get("comment"))
            .and_then(Value::as_object)
            .and_then(|c| c.get("message"))
            .and_then(Value::as_str)
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Some(json!({
        "review_id": id_str,
        "target": {
            "type": dtype,
            "table": table,
            "data_id": data_id,
            "data_version": data_version,
        },
        "submitted_revision_checksum": checksum,
        "state_code": state_code,
        "opinion_scope": scope,
        "rejection_message": rejection_message,
    }))
}

fn review_window(
    data: &Value,
    status: u16,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, Option<usize>), ReviewReadServiceError> {
    let Some(arr) = data.as_array() else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    if arr.len() > limit || arr.iter().any(|r| !r.is_object()) {
        return Err(ReviewReadServiceError::invalid_response(status));
    }
    if arr.is_empty() {
        return Ok((Vec::new(), if offset == 0 { Some(0) } else { None }));
    }
    let total = arr[0]
        .get("total_count")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| ReviewReadServiceError::invalid_response(status))?;
    if total < offset + arr.len()
        || (arr.len() < limit && offset + arr.len() < total)
        || arr
            .iter()
            .any(|row| row.get("total_count").and_then(Value::as_u64) != Some(total as u64))
    {
        return Err(ReviewReadServiceError::invalid_response(status));
    }
    Ok((arr.clone(), Some(total)))
}

fn capability_facts(data: &Value, status: u16) -> Result<(Value, Value), ReviewReadServiceError> {
    let Some(obj) = data.as_object() else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    let Some(roles) = obj.get("roles").and_then(Value::as_array) else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    let Some(caps) = obj.get("capabilities").and_then(Value::as_object) else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    if roles.iter().any(|r| !r.is_string()) || caps.values().any(|v| !v.is_boolean()) {
        return Err(ReviewReadServiceError::invalid_response(status));
    }
    Ok((Value::Array(roles.clone()), Value::Object(caps.clone())))
}

fn workload_item(row: &Value, status: u16) -> Result<Value, ReviewReadServiceError> {
    let Some(obj) = row.as_object() else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    let user_id = obj
        .get("user_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ReviewReadServiceError::invalid_response(status))?;
    let role = obj
        .get("role")
        .and_then(Value::as_str)
        .filter(|r| matches!(*r, "review-admin" | "review-member"))
        .ok_or_else(|| ReviewReadServiceError::invalid_response(status))?;
    let pending = obj
        .get("pending_count")
        .and_then(Value::as_i64)
        .ok_or_else(|| ReviewReadServiceError::invalid_response(status))?;
    let reviewed = obj
        .get("reviewed_count")
        .and_then(Value::as_i64)
        .ok_or_else(|| ReviewReadServiceError::invalid_response(status))?;
    let display_name = match obj.get("display_name").and_then(Value::as_str) {
        Some(name) if !name.contains('@') => name,
        _ => "-",
    };
    Ok(json!({
        "user_id": user_id,
        "team_id": obj.get("team_id").cloned().unwrap_or(Value::Null),
        "role": role,
        "display_name": display_name,
        "pending_count": pending,
        "reviewed_count": reviewed,
        "created_at": obj.get("created_at").cloned().unwrap_or(Value::Null),
        "modified_at": obj.get("modified_at").cloned().unwrap_or(Value::Null),
    }))
}

fn reference_progress(data: &Value, status: u16) -> Result<Vec<Value>, ReviewReadServiceError> {
    let Some(arr) = data.as_array() else {
        return Err(ReviewReadServiceError::invalid_response(status));
    };
    let mut out = Vec::with_capacity(arr.len());
    for row in arr {
        let Some(obj) = row.as_object() else {
            return Err(ReviewReadServiceError::invalid_response(status));
        };
        if !obj.get("reference_review_id").is_some_and(Value::is_string)
            || PROGRESS_FIELDS.iter().any(|f| !obj.contains_key(*f))
        {
            return Err(ReviewReadServiceError::invalid_response(status));
        }
        let mut projected = Map::new();
        for f in PROGRESS_FIELDS {
            projected.insert((*f).to_string(), obj[*f].clone());
        }
        out.push(Value::Object(projected));
    }
    Ok(out)
}

struct ReviewReadQuery<'a> {
    queue: Option<&'a str>,
    id: Option<&'a str>,
    role: Option<&'a str>,
    target: Option<&'a ReviewTarget>,
    opinions: bool,
    state: Option<i64>,
    limit: usize,
    offset: usize,
}

struct ReviewReadPage {
    records: Vec<Value>,
    total: Option<usize>,
    environment: String,
    actor: String,
}

fn review_read_with_session(
    session: &mut ReviewSession,
    input: &ReviewReadQuery<'_>,
    transport: &dyn HttpTransport,
) -> Result<ReviewReadPage, ReviewErr> {
    if let Some(queue) = input.queue {
        let rpc = if input.role == Some("review-admin") {
            "qry_review_get_admin_queue_items_strict_v1"
        } else {
            "qry_review_get_member_queue_items_strict_v1"
        };
        let params = json!({
            "p_status": queue,
            "p_page": (input.offset / input.limit) + 1,
            "p_page_size": input.limit,
        });
        let resp = call_checked_api_rpc(
            &session.runtime.rest_base_url,
            rpc,
            "POST",
            &[],
            Some(&params),
            false,
            &session.runtime.publishable_key,
            &mut session.access_token,
            &session.runtime,
            transport,
        )?;
        let (records, total) = review_window(&resp.data, resp.status, input.offset, input.limit)?;
        if records
            .iter()
            .any(|row| !row.get("id").is_some_and(Value::is_string))
        {
            return Err(ReviewReadServiceError::invalid_response(resp.status).into());
        }
        return Ok(ReviewReadPage {
            records,
            total,
            environment: session.environment.clone(),
            actor: session.actor.clone(),
        });
    }

    let mut query_params: Vec<(String, String)> = Vec::new();
    match input.role {
        Some("submitter") => {
            query_params.push((
                "json->user->>id".to_string(),
                format!("eq.{}", session.actor),
            ));
        }
        Some("reviewer") => {
            query_params.push((
                "reviewer_id".to_string(),
                format!("cs.{}", serde_json::to_string(&[&session.actor]).unwrap()),
            ));
        }
        Some("review-admin") => {
            query_params.push(("opinion_scope".to_string(), "eq.admin".to_string()));
        }
        _ => {}
    }
    if let Some(target) = input.target {
        query_params.push((
            "target_table".to_string(),
            format!("eq.{}", dataset_table(&target.dataset_type)),
        ));
    }
    query_params.push(("order".to_string(), "id.asc".to_string()));
    query_params.push(("offset".to_string(), input.offset.to_string()));
    query_params.push(("limit".to_string(), input.limit.to_string()));

    let rpc_body = json!({
        "p_review_ids": input.id.map(|i| vec![i]),
        "p_data_id": input.target.map(|t| t.id.as_str()),
        "p_data_version": input.target.map(|t| t.version.as_str()),
        "p_state_codes": input.state.map(|s| vec![s]),
    });
    let resp = call_checked_api_rpc(
        &session.runtime.rest_base_url,
        "qry_review_get_items",
        "POST",
        &query_params,
        Some(&rpc_body),
        true,
        &session.runtime.publishable_key,
        &mut session.access_token,
        &session.runtime,
        transport,
    )?;
    let Some(rows) = resp.data.as_array() else {
        return Err(ReviewReadServiceError::invalid_response(resp.status).into());
    };
    if rows.iter().any(|row| {
        let Some(o) = row.as_object() else {
            return true;
        };
        let Some(rid) = o.get("id").and_then(Value::as_str) else {
            return true;
        };
        input.id.is_some_and(|want| rid != want)
    }) {
        return Err(ReviewReadServiceError::invalid_response(resp.status).into());
    }

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let obj = row.as_object().unwrap();
        if input.opinions && !obj.contains_key("opinion_scope") {
            return Err(ReviewReadServiceError::from_parts(
                "REVIEW_OPINIONS_UNAVAILABLE",
                CommandErrorCategory::Service,
                "This service does not provide the role-scoped review opinion contract. Update the database before using review opinions.",
                Some(resp.status),
                None,
            )
            .into());
        }
        let facts = if input.target.is_some() || input.opinions {
            opinion_review(obj)
        } else {
            None
        };
        if let Some(target) = input.target {
            let matches = facts.as_ref().is_some_and(|f| {
                f["target"]["type"].as_str() == Some(target.dataset_type.as_str())
                    && f["target"]["data_id"].as_str() == Some(target.id.as_str())
                    && f["target"]["data_version"].as_str() == Some(target.version.as_str())
            });
            if !matches {
                return Err(ReviewReadServiceError::invalid_response(resp.status).into());
            }
        }
        if !input.opinions {
            records.push(row.clone());
            continue;
        }
        let Some(mut facts_val) = facts else {
            return Err(ReviewReadServiceError::invalid_response(resp.status).into());
        };
        let review_id = facts_val["review_id"].as_str().unwrap().to_string();
        let opinion_scope = facts_val["opinion_scope"].as_str().unwrap().to_string();
        let state_code = facts_val["state_code"].as_i64().unwrap();
        let target_type = facts_val["target"]["type"].as_str().unwrap().to_string();
        let p_scope = if opinion_scope == "returned" {
            "returned"
        } else {
            "opinions"
        };
        let mut comments = Vec::new();
        loop {
            let c_params = vec![
                ("p_review_id".to_string(), review_id.clone()),
                ("p_scope".to_string(), p_scope.to_string()),
                ("offset".to_string(), comments.len().to_string()),
                ("limit".to_string(), "100".to_string()),
            ];
            let page = call_checked_api_rpc(
                &session.runtime.rest_base_url,
                "qry_review_get_comment_items",
                "GET",
                &c_params,
                None,
                true,
                &session.runtime.publishable_key,
                &mut session.access_token,
                &session.runtime,
                transport,
            )?;
            let (Some(arr), Some(total)) = (page.data.as_array(), page.count) else {
                return Err(ReviewReadServiceError::invalid_response(page.status).into());
            };
            if comments.len() + arr.len() > total || (arr.is_empty() && comments.len() < total) {
                return Err(ReviewReadServiceError::invalid_response(page.status).into());
            }
            for opinion in arr {
                let Some(o) = opinion.as_object() else {
                    return Err(ReviewReadServiceError::invalid_response(page.status).into());
                };
                let ok_base = o.get("review_id").and_then(Value::as_str)
                    == Some(review_id.as_str())
                    && o.get("state_code").and_then(Value::as_i64).is_some()
                    && o.get("json").is_some_and(Value::is_object);
                let ok_scope = if opinion_scope == "returned" {
                    o.get("reviewer_id") == Some(&Value::Null)
                        && o.get("state_code").and_then(Value::as_i64) == Some(-1)
                        && state_code == -1
                        && target_type == "process"
                } else {
                    o.get("reviewer_id")
                        .and_then(Value::as_str)
                        .is_some_and(|r| opinion_scope != "reviewer" || r == session.actor)
                };
                if !ok_base || !ok_scope {
                    return Err(ReviewReadServiceError::invalid_response(page.status).into());
                }
                let o_json = o.get("json").unwrap();
                comments.push(json!({
                    "review_id": review_id,
                    "reviewer_id": o.get("reviewer_id").cloned().unwrap_or(Value::Null),
                    "state_code": o["state_code"],
                    "json": o_json,
                    "json_digest": sha256_json(o_json),
                    "created_at": o.get("created_at").cloned().unwrap_or(Value::Null),
                    "modified_at": o.get("modified_at").cloned().unwrap_or(Value::Null),
                }));
            }
            if comments.len() >= total {
                break;
            }
        }
        facts_val
            .as_object_mut()
            .unwrap()
            .insert("comments".to_string(), Value::Array(comments));
        records.push(facts_val);
    }

    Ok(ReviewReadPage {
        records,
        total: resp.count,
        environment: session.environment.clone(),
        actor: session.actor.clone(),
    })
}

fn read_context(environment: &str, actor: &str, effective_input: Value) -> Value {
    json!({
        "environment": environment,
        "actor": { "id": actor, "source": "online" },
        "effectiveInput": effective_input,
        "observation": {
            "source": "review_query_service",
            "time": format_utc_iso8601(SystemTime::now()),
        },
    })
}

fn web_sign_off(value: &mut CommandResult) {
    if value.operation == "review decide"
        && value
            .error
            .as_ref()
            .is_some_and(|e| e.code == "CLIENT_CAPABILITY_MISSING")
    {
        value.next_actions.insert(
            0,
            NextAction {
                description: "Complete the final decision sign-off in the TianGong Web UI."
                    .to_string(),
                command: String::new(),
            },
        );
    }
}

fn review_mutation_continuation(value: &mut CommandResult, request: &Map<String, Value>) {
    let review_id = value.data.get("reviewId").and_then(Value::as_str);
    let submitting = matches!(
        value.operation.as_str(),
        "review submit" | "review resubmit"
    );
    let (description, command) = if let Some(rid) = review_id {
        (
            "Read the accepted review.".to_string(),
            format!("tiangong-lca review get --id {rid} --json"),
        )
    } else {
        let cmd = if submitting {
            "tiangong-lca review list --role submitter --json".to_string()
        } else {
            let rid = request
                .get("reviewId")
                .and_then(Value::as_str)
                .unwrap_or("undefined");
            format!("tiangong-lca review get --id {rid} --json")
        };
        (
            "Read the actual current review record; acceptance is not approval.".to_string(),
            cmd,
        )
    };
    value.next_actions = vec![NextAction {
        description,
        command,
    }];
}

// --- Draft metadata validation ---

fn clean_draft_metadata(value: &Value) -> Option<Value> {
    match value {
        Value::Array(items) => {
            let cleaned: Vec<Value> = items.iter().filter_map(clean_draft_metadata).collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(Value::Array(cleaned))
            }
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if let Some(cv) = clean_draft_metadata(v) {
                    out.insert(k.clone(), cv);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(Value::Object(out))
            }
        }
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() || s == "undefined" => None,
        other => Some(other.clone()),
    }
}

fn check_draft_metadata_issues_for_root(issues: &[Value], root: &str, metadata: &Value) -> bool {
    let Some(meta_obj) = metadata.as_object() else {
        return false;
    };
    !issues.iter().any(|issue| {
        let Some(path) = issue.get("path").and_then(Value::as_array) else {
            return false;
        };
        if path.len() < 2
            || path[0].as_str() != Some(root)
            || path[1].as_str() != Some("modellingAndValidation")
        {
            return false;
        }
        if path.len() == 2 {
            // JSON Schema reports missing required properties on the parent object (`path.len() == 2`).
            // Ignore missing-property `required` checks for omitted sibling keys in partial metadata.
            return issue
                .get("params")
                .and_then(|p| p.get("jsonSchemaKeyword"))
                .and_then(Value::as_str)
                != Some("required");
        }
        matches!(
            path[2].as_str(),
            Some("validation") | Some("complianceDeclarations")
        ) && meta_obj.contains_key(path[2].as_str().unwrap())
    })
}

fn check_draft_metadata_both(
    metadata: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> (bool, bool) {
    if !metadata.is_object() {
        return (false, false);
    }
    let req = json!({
        "operation": "validate_schema",
        "items": [
            {
                "category": "processes",
                "document": { "processDataSet": { "modellingAndValidation": metadata } }
            },
            {
                "category": "lifecyclemodels",
                "document": { "lifeCycleModelDataSet": { "modellingAndValidation": metadata } }
            }
        ]
    });
    let Ok(analysis) = run_document_analysis(&req, cwd, env, runner, None) else {
        return (false, false);
    };
    let Some(results) = analysis.get("results").and_then(Value::as_array) else {
        return (false, false);
    };
    if results.len() < 2 {
        return (false, false);
    }
    let proc_issues = results[0]
        .get("issues")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let model_issues = results[1]
        .get("issues")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    (
        check_draft_metadata_issues_for_root(proc_issues, "processDataSet", metadata),
        check_draft_metadata_issues_for_root(model_issues, "lifeCycleModelDataSet", metadata),
    )
}

struct PreparedDraft {
    guards: Map<String, Value>,
    expected_revision_checksum: Option<String>,
    process_valid: bool,
    model_valid: bool,
}

impl PreparedDraft {
    fn verify(&self, review: &Map<String, Value>) -> Result<(), AppError> {
        if let Some(ref want) = self.expected_revision_checksum {
            let actual = review
                .get("submitted_revision_checksum")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase);
            if actual.as_deref() != Some(want.as_str()) {
                return Err(AppError::input_cat(
                    "REVIEW_REVISION_MISMATCH",
                    "The submitted review revision has changed.",
                    CommandErrorCategory::Conflict,
                ));
            }
        }
        let table = review
            .get("target_table")
            .and_then(Value::as_str)
            .or_else(|| {
                review
                    .get("json")
                    .and_then(Value::as_object)
                    .and_then(|j| j.get("data"))
                    .and_then(Value::as_object)
                    .and_then(|d| d.get("table"))
                    .and_then(Value::as_str)
            });
        if (table == Some("processes") && !self.process_valid)
            || (table == Some("lifecyclemodels") && !self.model_valid)
        {
            return Err(AppError::input_cat(
                "REVIEW_METADATA_INVALID",
                "Check modellingAndValidation.validation and complianceDeclarations against the review metadata schema.",
                CommandErrorCategory::Input,
            ));
        }
        Ok(())
    }
}

fn prepare_draft(
    request: &Map<String, Value>,
    required: bool,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<PreparedDraft, AppError> {
    let json_obj = require_json_object(request.get("json"), "json")?;
    if required && request.get("expectedState").and_then(Value::as_i64) != Some(1) {
        return Err(AppError::input_cat(
            "INVALID_REVIEW_STATE",
            "A reviewer draft requires expectedState 1.",
            CommandErrorCategory::Input,
        ));
    }
    let exp_comment_state = request.get("expectedCommentState");
    if (required || exp_comment_state.is_some())
        && exp_comment_state.and_then(Value::as_i64) != Some(0)
    {
        return Err(AppError::input_cat(
            "INVALID_COMMENT_STATE",
            "A pending draft requires expectedCommentState 0.",
            CommandErrorCategory::Input,
        ));
    }
    let exp_rev_raw = request.get("expectedRevisionChecksum");
    let exp_rev = if required || exp_rev_raw.is_some() {
        let Some(s) = exp_rev_raw
            .and_then(Value::as_str)
            .filter(|s| is_hex64(s, false))
        else {
            return Err(AppError::input_cat(
                "INVALID_REVISION_CHECKSUM",
                "Provide expectedRevisionChecksum as 64 hexadecimal characters.",
                CommandErrorCategory::Input,
            ));
        };
        Some(s.to_ascii_lowercase())
    } else {
        None
    };

    let mut guards = Map::new();
    if exp_comment_state.is_some() {
        guards.insert("expectedCommentState".to_string(), json!(0));
    }
    if let Some(ref rev) = exp_rev {
        guards.insert("expectedRevisionChecksum".to_string(), json!(rev));
    }

    let cleaned = if required {
        json_obj
            .get("modellingAndValidation")
            .and_then(clean_draft_metadata)
    } else {
        None
    };
    let (process_valid, model_valid) = match cleaned {
        None => (true, true),
        Some(ref meta) => check_draft_metadata_both(meta, cwd, env, runner),
    };
    if !process_valid && !model_valid {
        return Err(AppError::input_cat(
            "REVIEW_METADATA_INVALID",
            "Check modellingAndValidation.validation and complianceDeclarations against the review metadata schema.",
            CommandErrorCategory::Input,
        ));
    }
    Ok(PreparedDraft {
        guards,
        expected_revision_checksum: exp_rev,
        process_valid,
        model_valid,
    })
}

// --- Submission scope ---

#[derive(Debug, Clone)]
struct NormalizedExpectedScopeTarget {
    table: String,
    id: String,
    version: String,
    proposed_state_code: Option<i64>,
}

impl NormalizedExpectedScopeTarget {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("table".to_string(), json!(self.table));
        m.insert("id".to_string(), json!(self.id));
        m.insert("version".to_string(), json!(self.version));
        if let Some(p) = self.proposed_state_code {
            m.insert("proposed_state_code".to_string(), json!(p));
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone)]
struct ReviewScopeTarget {
    table: String,
    id: String,
    version: String,
    is_root: bool,
    previous_state_code: i64,
    proposed_state_code: i64,
    raw: Value,
}

#[derive(Debug, Clone)]
struct ReviewSubmitScope {
    submission_mode: String,
    scope_digest: String,
    targets: Vec<ReviewScopeTarget>,
}

impl ReviewSubmitScope {
    fn to_json(&self) -> Value {
        json!({
            "submissionMode": self.submission_mode,
            "scopeDigest": self.scope_digest,
            "targets": self.targets.iter().map(|t| t.raw.clone()).collect::<Vec<_>>(),
        })
    }
}

fn normalize_expected_scope_digest(raw: Option<&Value>) -> Result<Option<String>, AppError> {
    let Some(v) = raw else {
        return Ok(None);
    };
    let Some(s) = v.as_str().map(str::trim).filter(|s| is_hex64(s, false)) else {
        return Err(AppError::input(
            "REVIEW_SCOPE_INVALID",
            "expectedScopeDigest must be a 64-character hex digest.",
        ));
    };
    Ok(Some(s.to_ascii_lowercase()))
}

fn normalize_expected_scope_targets(
    raw: Option<&Value>,
) -> Result<Option<Vec<NormalizedExpectedScopeTarget>>, AppError> {
    let Some(v) = raw else {
        return Ok(None);
    };
    let Some(arr) = v.as_array().filter(|a| !a.is_empty()) else {
        return Err(AppError::input(
            "REVIEW_SCOPE_INVALID",
            "expectedScopeTargets must be a non-empty array.",
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(AppError::input(
                "REVIEW_SCOPE_INVALID",
                "Each expectedScopeTargets item must be a JSON object.",
            ));
        };
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "type" | "table" | "id" | "version" | "proposedStateCode"
            )
        }) {
            return Err(AppError::input(
                "REVIEW_SCOPE_INVALID",
                "Unsupported field inside expectedScopeTargets.",
            ));
        }
        let type_table = obj.get("type").and_then(Value::as_str).and_then(|t| {
            if crate::DATASET_TYPES.contains(&t) {
                Some(dataset_table(t))
            } else {
                None
            }
        });
        let raw_table = obj
            .get("table")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        let table = raw_table
            .clone()
            .or_else(|| type_table.map(ToString::to_string));
        if (obj.contains_key("type") && type_table.is_none())
            || (type_table.is_some() && raw_table.is_some() && type_table != raw_table.as_deref())
            || table
                .as_deref()
                .is_none_or(|t| !REVIEW_SCOPE_TABLES.contains(&t))
        {
            return Err(AppError::input(
                "REVIEW_SCOPE_INVALID",
                "Each expectedScopeTargets entry must identify a supported dataset table or type.",
            ));
        }
        let id = obj.get("id").and_then(Value::as_str);
        let version = obj.get("version").and_then(Value::as_str);
        let proposed = match obj.get("proposedStateCode") {
            None => Some(None),
            Some(v) => v.as_i64().map(Some),
        };
        if id.is_none_or(|i| !is_hex_uuid(i))
            || version.is_none_or(|ver| !is_exact_version(ver))
            || proposed.is_none()
        {
            return Err(AppError::input(
                "REVIEW_SCOPE_INVALID",
                "Each expectedScopeTargets entry requires UUID id, 00.00.000 version, and integer proposedStateCode when given.",
            ));
        }
        out.push(NormalizedExpectedScopeTarget {
            table: table.unwrap(),
            id: id.unwrap().to_ascii_lowercase(),
            version: version.unwrap().to_string(),
            proposed_state_code: proposed.unwrap(),
        });
    }
    Ok(Some(out))
}

fn parse_preview_scope(
    ok: bool,
    payload: &Value,
    status: u16,
) -> Result<ReviewSubmitScope, ReviewReadServiceError> {
    if !ok || payload.get("ok") != Some(&Value::Bool(true)) {
        let http_status = payload
            .get("status")
            .and_then(Value::as_u64)
            .map(|n| n as u16)
            .or(if status > 0 { Some(status) } else { None });
        let diag = review_service_diagnostic(payload, http_status);
        let code = diag
            .service_code
            .as_deref()
            .unwrap_or("REVIEW_SCOPE_PREVIEW_FAILED");
        let oauth_denied = is_review_oauth_route_denial(diag.message.as_deref());
        let category = if oauth_denied || code == "REFERENCE_ACCESS_DENIED" {
            CommandErrorCategory::Authorization
        } else if code == "AUTH_REQUIRED"
            || code == "ROOT_DATASET_NOT_OWNED"
            || http_status == Some(401)
        {
            CommandErrorCategory::Authentication
        } else if code == "DATA_UNDER_REVIEW" || code == "APPROVED_DATASET_IMMUTABLE" {
            CommandErrorCategory::Conflict
        } else {
            CommandErrorCategory::Service
        };
        return Err(ReviewReadServiceError::from_parts(
            code,
            category,
            diag.message
                .unwrap_or_else(|| "Review submission scope preview failed.".to_string()),
            http_status,
            None,
        ));
    }
    let bad = || {
        ReviewReadServiceError::from_parts(
            "REVIEW_SCOPE_INVALID_RESPONSE",
            CommandErrorCategory::Service,
            "Review submission scope preview returned an invalid response.",
            None,
            None,
        )
    };
    let Some(data) = payload.get("data").and_then(Value::as_object) else {
        return Err(bad());
    };
    let mode = data
        .get("submissionMode")
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "root" | "reference_repair"))
        .ok_or_else(bad)?;
    let digest = data
        .get("scopeDigest")
        .and_then(Value::as_str)
        .filter(|s| is_hex64(s, false))
        .ok_or_else(bad)?;
    let arr = data
        .get("targets")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(bad)?;
    let mut targets = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(o) = item.as_object() else {
            return Err(bad());
        };
        let (Some(table), Some(id), Some(version), Some(is_root), Some(prev), Some(prop), Some(_)) = (
            o.get("table").and_then(Value::as_str),
            o.get("id").and_then(Value::as_str),
            o.get("version").and_then(Value::as_str),
            o.get("is_root").and_then(Value::as_bool),
            o.get("previous_state_code").and_then(Value::as_i64),
            o.get("proposed_state_code").and_then(Value::as_i64),
            o.get("owner_match").and_then(Value::as_bool),
        ) else {
            return Err(bad());
        };
        targets.push(ReviewScopeTarget {
            table: table.to_string(),
            id: id.to_string(),
            version: version.to_string(),
            is_root,
            previous_state_code: prev,
            proposed_state_code: prop,
            raw: item.clone(),
        });
    }
    Ok(ReviewSubmitScope {
        submission_mode: mode.to_string(),
        scope_digest: digest.to_ascii_lowercase(),
        targets,
    })
}

fn has_scope_drift(
    scope: &ReviewSubmitScope,
    expected_digest: Option<&str>,
    expected_targets: Option<&[NormalizedExpectedScopeTarget]>,
) -> bool {
    if expected_digest.is_some_and(|d| d != scope.scope_digest) {
        return true;
    }
    let Some(expected_list) = expected_targets else {
        return false;
    };
    for exp in expected_list {
        let matched = scope
            .targets
            .iter()
            .find(|a| a.table == exp.table && a.id == exp.id && a.version == exp.version);
        let Some(actual) = matched else {
            return true;
        };
        if exp
            .proposed_state_code
            .is_some_and(|p| p != actual.proposed_state_code)
        {
            return true;
        }
    }
    for actual in &scope.targets {
        if !actual.is_root && actual.previous_state_code >= 20 {
            continue;
        }
        let matched = expected_list.iter().any(|exp| {
            exp.table == actual.table
                && exp.id == actual.id
                && exp.version == actual.version
                && exp
                    .proposed_state_code
                    .is_none_or(|p| p == actual.proposed_state_code)
        });
        if !matched {
            return true;
        }
    }
    false
}

fn review_endpoint(action: &str) -> &'static str {
    match action {
        "submit" | "resubmit" => "app_dataset_submit_review",
        "comment" => "app_review_save_comment_draft",
        _ => "app_review_batch_decision",
    }
}

fn review_refusal_rules(action: &str) -> &'static [(&'static str, u16, CommandErrorCategory)] {
    match action {
        "submit" | "resubmit" => SUBMISSION_REFUSALS,
        "comment" => COMMENT_REFUSALS,
        _ => DECIDE_REFUSALS,
    }
}

// --- Write execution ---

#[allow(clippy::too_many_arguments)]
fn execute_review_write(
    operation: &str,
    request: &Map<String, Value>,
    dry_run: bool,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    journal_dir: &Path,
    transport: &dyn HttpTransport,
    runner: &dyn TidasRunner,
) -> Result<CommandResult, ReviewErr> {
    let action = if operation == "draft save" {
        "comment"
    } else {
        operation
    };
    let submitting = matches!(action, "submit" | "resubmit");
    let mut allowed: Vec<&str> = vec!["requestId", "expectedActor", "expectedEnvironment"];
    if submitting {
        allowed.extend([
            "targets",
            "includeRelated",
            "expectedScopeDigest",
            "expectedScopeTargets",
        ]);
        if action == "resubmit" {
            allowed.extend(["reviewId", "expectedState", "changeSummary"]);
        }
    } else {
        allowed.extend(["reviewId", "expectedState"]);
        if action == "decide" {
            allowed.extend(["decision", "reason"]);
        } else {
            allowed.extend(["json", "expectedCommentState", "expectedRevisionChecksum"]);
        }
    }
    if request.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(AppError::input(
            "REQUEST_FIELD_UNSUPPORTED",
            "Unsupported Review request field. Explicit packages and historical rounds are deferred; inspect --help.",
        )
        .into());
    }
    let request_id = require_json_text(request.get("requestId"), "requestId")?.to_string();
    let expected_actor =
        require_json_text(request.get("expectedActor"), "expectedActor")?.to_string();
    let expected_environment =
        require_json_text(request.get("expectedEnvironment"), "expectedEnvironment")?.to_string();

    if submitting {
        let targets_ok = request
            .get("targets")
            .and_then(Value::as_array)
            .is_some_and(|a| a.len() == 1);
        let inc_ok = matches!(
            request.get("includeRelated"),
            None | Some(Value::Bool(true))
        );
        if !targets_ok || !inc_ok {
            return Err(AppError::input(
                "REVIEW_SELECTION_UNSUPPORTED",
                "Existing submission accepts one starting object and always includes business-related data.",
            )
            .into());
        }
    }
    let target_obj = if submitting {
        let first = &request["targets"].as_array().unwrap()[0];
        let obj = require_json_object(Some(first), "targets[0]")?;
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "type" | "id" | "version"))
        {
            return Err(AppError::input(
                "REVIEW_SELECTION_UNSUPPORTED",
                "Existing submission selects exact type/id/version; custom revisions or package bindings are deferred.",
            )
            .into());
        }
        Some(obj)
    } else {
        None
    };

    let target_type = match target_obj {
        Some(t) => {
            let ty = require_json_text(t.get("type"), "target.type")?;
            if !EDITABLE_TYPES.contains(&ty) {
                return Err(AppError::input(
                    "REVIEW_TYPE_UNSUPPORTED",
                    "Select flow, process, model, source or contact.",
                )
                .into());
            }
            Some(ty.to_string())
        }
        None => None,
    };
    let id = match target_obj {
        Some(t) => require_json_text(t.get("id"), "target.id")?.to_string(),
        None => require_json_text(request.get("reviewId"), "reviewId")?.to_string(),
    };
    let version = match target_obj {
        Some(t) => Some(require_json_text(t.get("version"), "target.version")?.to_string()),
        None => None,
    };
    if !is_hex_uuid(&id) || version.as_deref().is_some_and(|v| !is_exact_version(v)) {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Review requires explicit UUID and exact dataset version.",
        )
        .into());
    }
    let expected_state = if action != "submit" {
        let Some(st) = request.get("expectedState").and_then(Value::as_i64) else {
            return Err(AppError::input(
                "STATE_REQUIRED",
                "expectedState must be the observed review state integer.",
            )
            .into());
        };
        Some(st)
    } else {
        None
    };
    if action == "resubmit" {
        let _ = require_json_text(request.get("reviewId"), "reviewId")?;
        let _ = require_json_text(request.get("changeSummary"), "changeSummary")?;
        if expected_state != Some(-1) {
            return Err(AppError::input(
                "REVIEW_STATE_UNSUPPORTED",
                "Existing resubmission starts from a rejected review (state -1).",
            )
            .into());
        }
    }
    if action == "decide" {
        let decision = request.get("decision").and_then(Value::as_str);
        let ok = match decision {
            Some("approve") => !request.contains_key("reason"),
            Some("reject") => request
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(|r| !r.trim().is_empty() && r.chars().count() <= 1000),
            _ => false,
        };
        if !ok {
            return Err(AppError::input(
                "DECISION_INVALID",
                "Choose approve without reason, or reject with a nonempty reason of at most 1000 characters.",
            )
            .into());
        }
    }

    let draft = if action == "comment" {
        Some(prepare_draft(
            request,
            operation == "draft save",
            cwd,
            env,
            runner,
        )?)
    } else {
        None
    };
    let expected_scope_digest = if submitting {
        normalize_expected_scope_digest(request.get("expectedScopeDigest"))?
    } else {
        None
    };
    let expected_scope_targets = if submitting {
        normalize_expected_scope_targets(request.get("expectedScopeTargets"))?
    } else {
        None
    };

    // Resolve identity + transport (enforces offline fail-closed here, matching TS).
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session_rec = resolve_user_session(
        &runtime,
        transport,
        REVIEW_HTTP_TIMEOUT_MS,
        false,
        SystemTime::now(),
    )?;
    let functions_base_url = runtime.functions_base_url.clone();
    let environment = extract_origin(&functions_base_url);
    let (actor_user_id, _) = fetch_current_user(
        &runtime.project_base_url,
        &runtime.publishable_key,
        &session_rec.access_token,
        REVIEW_HTTP_TIMEOUT_MS,
        transport,
    )?;
    if actor_user_id != expected_actor || environment != expected_environment {
        return Err(AppError::input(
            "IDENTITY_BINDING_MISMATCH",
            "Current actor or environment differs from the request.",
        )
        .into());
    }

    let mut value = CommandResult::new(format!("review {operation}"));
    let mut eff = Map::new();
    if let Some(t) = target_obj {
        eff.insert("target".to_string(), Value::Object(t.clone()));
    } else {
        eff.insert("reviewId".to_string(), json!(id));
        eff.insert("expectedState".to_string(), json!(expected_state.unwrap()));
    }
    if submitting {
        eff.insert("includeRelated".to_string(), json!(true));
    }
    if let Some(ref d) = expected_scope_digest {
        eff.insert("expectedScopeDigest".to_string(), json!(d));
    }
    if let Some(ref ts) = expected_scope_targets {
        eff.insert(
            "expectedScopeTargets".to_string(),
            Value::Array(
                ts.iter()
                    .map(NormalizedExpectedScopeTarget::to_json)
                    .collect(),
            ),
        );
    }
    if let Some(ref dr) = draft {
        eff.insert(
            "draftDigest".to_string(),
            json!(content_digest(request.get("json").unwrap())),
        );
        for (k, v) in &dr.guards {
            eff.insert(k.clone(), v.clone());
        }
    }
    if action == "decide" {
        eff.insert("decision".to_string(), request["decision"].clone());
    }
    let defaulted_inputs = if submitting && !request.contains_key("includeRelated") {
        json!({ "includeRelated": true })
    } else {
        json!({})
    };
    value.context = json!({
        "environment": environment,
        "actor": { "id": actor_user_id, "source": "online" },
        "requestId": request_id,
        "effectiveInput": Value::Object(eff),
        "defaultedInputs": defaulted_inputs,
        "observation": {
            "source": "current_service",
            "time": format_utc_iso8601(SystemTime::now()),
        },
    });
    let mut not_checked = vec![
        json!("historical_package"),
        json!("server_request_idempotency"),
    ];
    if action != "submit" {
        not_checked.push(json!("server_expected_review_state_compare"));
    }
    value.completeness = json!({ "notChecked": not_checked });

    let submission = target_type.as_ref().map(|ty| {
        (
            dataset_table(ty).to_string(),
            id.clone(),
            version.clone().unwrap(),
        )
    });
    let endpoint = review_endpoint(action);
    let body = if let Some((ref table, ref tid, ref ver)) = submission {
        json!({ "table": table, "id": tid, "version": ver })
    } else if let Some(ref dr) = draft {
        let mut m = Map::new();
        m.insert("reviewId".to_string(), json!(id));
        m.insert("json".to_string(), request["json"].clone());
        for (k, v) in &dr.guards {
            m.insert(k.clone(), v.clone());
        }
        Value::Object(m)
    } else {
        let mut m = Map::new();
        m.insert("reviewIds".to_string(), json!([id]));
        m.insert("decision".to_string(), request["decision"].clone());
        if let Some(reason) = request.get("reason") {
            m.insert("reason".to_string(), reason.clone());
        }
        Value::Object(m)
    };
    let mut req_meta = Map::new();
    req_meta.insert("endpoint".to_string(), json!(endpoint));
    req_meta.insert("bodyDigest".to_string(), json!(content_digest(&body)));
    if let Some(t) = target_obj {
        req_meta.insert("target".to_string(), Value::Object(t.clone()));
    } else {
        req_meta.insert("reviewId".to_string(), json!(id));
    }
    value.data["request"] = Value::Object(req_meta);

    let run_preflight = |val: &mut CommandResult,
                         previewed: &mut Option<ReviewSubmitScope>|
     -> Result<(), ReviewErr> {
        if action != "submit" {
            let review_id = request
                .get("reviewId")
                .and_then(Value::as_str)
                .unwrap()
                .trim()
                .to_string();
            let mut r_sess = ReviewSession {
                runtime: runtime.clone(),
                environment: environment.clone(),
                actor: actor_user_id.clone(),
                access_token: session_rec.access_token.clone(),
            };
            let page = review_read_with_session(
                &mut r_sess,
                &ReviewReadQuery {
                    queue: None,
                    id: Some(&review_id),
                    role: None,
                    target: None,
                    opinions: false,
                    state: None,
                    limit: 1,
                    offset: 0,
                },
                transport,
            )?;
            let review_obj = page.records.first().and_then(Value::as_object);
            let Some(review) = review_obj else {
                return Err(AppError::input(
                    "REVIEW_STATE_CONFLICT",
                    "Review is missing, invisible or has changed state.",
                )
                .into());
            };
            if review.get("state_code").and_then(Value::as_i64) != expected_state {
                return Err(AppError::input(
                    "REVIEW_STATE_CONFLICT",
                    "Review is missing, invisible or has changed state.",
                )
                .into());
            }
            if let Some(ref dr) = draft {
                dr.verify(review)?;
            }
            if action == "resubmit" {
                let rj = require_json_object(review.get("json"), "review.json")?;
                let rd = require_json_object(rj.get("data"), "review.json.data")?;
                let want_table = dataset_table(target_type.as_deref().unwrap());
                if rd.get("table").and_then(Value::as_str) != Some(want_table)
                    || rd.get("id").and_then(Value::as_str) != Some(id.as_str())
                    || rd.get("version").and_then(Value::as_str) != version.as_deref()
                {
                    return Err(AppError::input(
                        "REVIEW_TARGET_CONFLICT",
                        "Resubmission must identify the rejected review dataset exactly.",
                    )
                    .into());
                }
                val.data["previousReview"] = json!({
                    "id": review_id,
                    "state": review["state_code"],
                    "changeSummary": request["changeSummary"],
                    "association": "caller_observed_not_server_round_link",
                });
            }
        }
        if let Some((ref table, ref tid, ref ver)) = submission {
            let mut tok = session_rec.access_token.clone();
            let dpage = dataset_read_page(
                target_type.as_deref().unwrap(),
                &DatasetQueryParams {
                    id: Some(tid),
                    version: Some(ver),
                    owner: None,
                    state: None,
                    limit: 1,
                    offset: 0,
                    include_content: true,
                    omit_exact_count: false,
                },
                &runtime,
                transport,
                &mut tok,
                true,
                false,
            )?;
            let row = dpage.records.first();
            if row.is_none_or(|r| {
                r.owner.as_deref() != Some(actor_user_id.as_str()) || r.state_code != Some(0)
            }) {
                return Err(AppError::input(
                    "REVIEW_TARGET_CONFLICT",
                    "Submission requires the exact owned draft dataset.",
                )
                .into());
            }
            let scope_resp = call_api_rpc_raw(
                &runtime.rest_base_url,
                "qry_review_submit_scope",
                "POST",
                &[],
                Some(&json!({
                    "p_target_table": table,
                    "p_target_id": tid,
                    "p_target_version": ver,
                })),
                false,
                &runtime.publishable_key,
                &tok,
                transport,
            );
            let (ok, payload, status) = if let Some(ref err_val) = scope_resp.error {
                let diag = review_service_diagnostic(
                    err_val,
                    if scope_resp.status > 0 {
                        Some(scope_resp.status)
                    } else {
                        None
                    },
                );
                let mut m = Map::new();
                m.insert("ok".to_string(), json!(false));
                m.insert(
                    "code".to_string(),
                    json!(
                        diag.service_code
                            .as_deref()
                            .unwrap_or("REVIEW_SCOPE_PREVIEW_FAILED")
                    ),
                );
                m.insert("status".to_string(), json!(scope_resp.status));
                if let Some(msg) = diag.message {
                    m.insert("message".to_string(), json!(msg));
                }
                (false, Value::Object(m), scope_resp.status)
            } else {
                (true, scope_resp.data, scope_resp.status)
            };
            let parsed_scope = parse_preview_scope(ok, &payload, status)?;
            val.data["scope"] = parsed_scope.to_json();
            *previewed = Some(parsed_scope);
        }
        Ok(())
    };

    let mut previewed_scope: Option<ReviewSubmitScope> = None;
    if dry_run {
        run_preflight(&mut value, &mut previewed_scope)?;
        let mut nc = value.completeness["notChecked"].as_array().unwrap().clone();
        nc.push(json!("server_write_time_admission"));
        value.completeness = json!({ "notChecked": nc, "dryRun": true });
        if let Some(ref sc) = previewed_scope
            && has_scope_drift(
                sc,
                expected_scope_digest.as_deref(),
                expected_scope_targets.as_deref(),
            )
        {
            value.status = "failed".to_string();
            value.outcome = "rejected".to_string();
            value.summary =
                "Related review submission scope does not match the authorized scope.".to_string();
            value.error = Some(CommandErrorBody {
                category: CommandErrorCategory::Conflict,
                code: "REVIEW_SCOPE_DRIFT".to_string(),
                message: value.summary.clone(),
                http_status: Some(409),
                service_code: None,
                timed_out: None,
            });
            value.data["receipt"] = json!({
                "ok": false,
                "code": "REVIEW_SCOPE_DRIFT",
                "httpStatus": 409,
                "details": {
                    "submissionMode": sc.submission_mode,
                    "expectedScopeDigest": expected_scope_digest,
                    "actualScopeDigest": sc.scope_digest,
                    "actualTargets": sc.targets.iter().map(|t| t.raw.clone()).collect::<Vec<_>>(),
                },
            });
            return Ok(value);
        }
        value.outcome = "preview_completed".to_string();
        value.summary = if submitting {
            "Readable preconditions and server related scope checked without mutation. Final write-time admission and scope binding are enforced atomically by the server at dispatch."
                .to_string()
        } else {
            "Readable review preconditions checked without mutation. The server checks authorization and final admission at dispatch."
                .to_string()
        };
        return Ok(value);
    }

    let binding_obj = json!({
        "action": action,
        "request": Value::Object(request.clone()),
        "actor": actor_user_id,
        "environment": environment,
    });
    let binding_digest = content_digest(&binding_obj);
    let journal_target = if submitting {
        format!(
            "{environment}:{}:{id}:{}",
            target_type.as_deref().unwrap(),
            version.as_deref().unwrap()
        )
    } else {
        format!("{environment}:{id}")
    };

    let journal_target_val = json!(journal_target);
    let mut inner_err: Option<ReviewErr> = None;
    let journal_res = with_mutation_journal(
        journal_dir,
        &request_id,
        &journal_target_val,
        "review",
        2_000,
        &mut |store| {
            let journal_path = store.path.to_string_lossy().into_owned();
            let make_unknown = |val: &mut CommandResult| {
                let hs = val
                    .data
                    .get("serviceResponse")
                    .and_then(|s| s.get("httpStatus"))
                    .and_then(Value::as_u64)
                    .map(|n| n as u16);
                val.status = "unknown".to_string();
                val.error = Some(CommandErrorBody {
                    category: CommandErrorCategory::Service,
                    code: "WRITE_OUTCOME_UNKNOWN".to_string(),
                    message:
                        "The original mutation outcome could not be established. Do not replay."
                            .to_string(),
                    http_status: hs,
                    service_code: None,
                    timed_out: None,
                });
                val.outcome = "write_outcome_unknown".to_string();
                val.summary =
                    "Original request outcome is unknown. No automatic replay is permitted."
                        .to_string();
                val.data["recovery"] = json!({
                    "requestId": request_id,
                    "journal": journal_path,
                    "replayAllowed": false,
                });
            };

            if let Some(previous) = store.read()? {
                if previous.get("binding").and_then(Value::as_str) != Some(binding_digest.as_str())
                {
                    return Err(AppError::input(
                        "REQUEST_CONFLICT",
                        "requestId is already bound to another intent, actor or environment.",
                    ));
                }
                let state = previous.get("state").and_then(Value::as_str);
                if matches!(state, Some("completed") | Some("rejected")) {
                    let mut original =
                        command_result_from_value(previous.get("result").unwrap_or(&Value::Null))?;
                    original.outcome = if state == Some("rejected") {
                        "service_rejected".to_string()
                    } else {
                        "original_result_returned".to_string()
                    };
                    original.summary = format!(
                        "Original result returned without dispatch: {}",
                        original.summary
                    );
                    return Ok(original);
                }
                if let Some((ref table, ref tid, ref ver)) = submission {
                    let rec_params = vec![
                        ("p_operation_key".to_string(), binding_digest.clone()),
                        ("p_target_table".to_string(), table.clone()),
                        ("p_target_id".to_string(), tid.clone()),
                        ("p_target_version".to_string(), ver.clone()),
                    ];
                    let rec_resp = call_api_rpc_raw(
                        &runtime.rest_base_url,
                        "qry_review_submit_receipt",
                        "GET",
                        &rec_params,
                        None,
                        false,
                        &runtime.publishable_key,
                        &session_rec.access_token,
                        transport,
                    );
                    if rec_resp.error.is_none()
                        && let Some(rid) = rec_resp.data.as_str().filter(|s| is_hex_uuid(s))
                    {
                        value.status = "accepted".to_string();
                        value.outcome = "review_submission_recovered".to_string();
                        value.summary = "Original submission confirmed. Review ID recovered without another submission.".to_string();
                        value.data["reviewId"] = json!(rid);
                        value.data["recovery"] = json!({
                            "requestId": request_id,
                            "journal": journal_path,
                            "replayAllowed": false,
                        });
                        value.completeness["notChecked"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("original_submission_receipt"));
                        return Ok(value.clone());
                    }
                }
                make_unknown(&mut value);
                return Ok(value.clone());
            }

            if let Err(err) = run_preflight(&mut value, &mut previewed_scope) {
                match err {
                    ReviewErr::App(app) => return Err(app),
                    ReviewErr::Service(svc) => {
                        inner_err = Some(ReviewErr::Service(svc));
                        return Ok(value.clone());
                    }
                }
            }

            store.write(
                &json!({
                    "schemaVersion": 1,
                    "binding": binding_digest,
                    "intent": binding_obj,
                    "state": "dispatched",
                }),
                false,
            )?;

            let dispatch_body = if let Some((ref table, ref tid, ref ver)) = submission {
                let mut m = Map::new();
                m.insert("table".to_string(), json!(table));
                m.insert("id".to_string(), json!(tid));
                m.insert("version".to_string(), json!(ver));
                let d = expected_scope_digest
                    .as_deref()
                    .unwrap_or_else(|| previewed_scope.as_ref().unwrap().scope_digest.as_str());
                m.insert("expectedScopeDigest".to_string(), json!(d));
                if let Some(ref ts) = expected_scope_targets {
                    m.insert(
                        "expectedScopeTargets".to_string(),
                        Value::Array(
                            ts.iter()
                                .map(NormalizedExpectedScopeTarget::to_json)
                                .collect(),
                        ),
                    );
                }
                Value::Object(m)
            } else {
                body.clone()
            };

            let dispatch_url = format!("{functions_base_url}/{endpoint}");
            let mut headers =
                build_supabase_auth_headers(&runtime.publishable_key, &session_rec.access_token);
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            if submitting {
                headers.push(("X-Review-Operation-Key".to_string(), binding_digest.clone()));
            }
            let body_str = serde_json::to_string(&dispatch_body).unwrap();
            let http_resp = match http_request_text(
                transport,
                "POST",
                &dispatch_url,
                &headers,
                Some(&body_str),
                HttpRequestOptions {
                    timeout_ms: REVIEW_HTTP_TIMEOUT_MS,
                    max_bytes: None,
                    allow_redirects: false,
                },
            ) {
                Ok(r) => r,
                Err(_) => {
                    make_unknown(&mut value);
                    return Ok(value.clone());
                }
            };

            let ok_http = (200..300).contains(&http_resp.status);
            let raw_payload = serde_json::from_str::<Value>(&http_resp.body).unwrap_or(Value::Null);
            let diag = review_service_diagnostic(&raw_payload, Some(http_resp.status));
            value.data["serviceResponse"] = diag.to_json();

            let normalized_payload = if !submitting
                && !ok_http
                && is_review_oauth_route_denial(diag.message.as_deref())
                && let Some(obj) = raw_payload.as_object()
                && !obj.contains_key("ok")
                && !obj.contains_key("results")
                && !obj.contains_key("data")
            {
                let mut m = obj.clone();
                m.insert("ok".to_string(), Value::Bool(false));
                Value::Object(m)
            } else {
                raw_payload
            };

            let Some(payload_ok) = normalized_payload.get("ok").and_then(Value::as_bool) else {
                make_unknown(&mut value);
                return Ok(value.clone());
            };
            if !ok_http && payload_ok {
                make_unknown(&mut value);
                return Ok(value.clone());
            }
            if action == "decide" && (payload_ok || normalized_payload.get("results").is_some()) {
                let valid_decide = normalized_payload
                    .get("results")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.len() == 1
                            && arr[0].get("reviewId").and_then(Value::as_str) == Some(id.as_str())
                            && arr[0].get("ok").and_then(Value::as_bool) == Some(payload_ok)
                    });
                if !valid_decide {
                    make_unknown(&mut value);
                    return Ok(value.clone());
                }
            }

            if !payload_ok {
                let selected = if action == "decide"
                    && let Some(arr) = normalized_payload.get("results").and_then(Value::as_array)
                {
                    &arr[0]
                } else {
                    &normalized_payload
                };
                let Some(rejection) = service_rejection(
                    selected,
                    http_resp.status,
                    Some(review_refusal_rules(action)),
                ) else {
                    make_unknown(&mut value);
                    return Ok(value.clone());
                };
                let item_status = if action == "decide"
                    && http_resp.status == 200
                    && let Some(s) = selected.get("status").and_then(Value::as_u64)
                {
                    s as u16
                } else {
                    http_resp.status
                };
                let item_diag = review_service_diagnostic(selected, Some(item_status));
                let kind = if !submitting {
                    review_failure_kind(&item_diag)
                } else {
                    None
                };
                apply_service_rejection(&mut value, &rejection);
                let chosen_diag = if kind.is_some() {
                    item_diag
                } else {
                    review_service_diagnostic(selected, Some(http_resp.status))
                };
                let (err_code, err_cat, svc_code) = if let Some((k_code, k_cat)) = kind {
                    (k_code.to_string(), k_cat, Some(rejection.code.clone()))
                } else {
                    let cat = if is_review_oauth_route_denial(chosen_diag.message.as_deref()) {
                        CommandErrorCategory::Authorization
                    } else {
                        rejection.category
                    };
                    (rejection.code.clone(), cat, None)
                };
                value.error = Some(CommandErrorBody {
                    category: err_cat,
                    code: err_code,
                    message: chosen_diag
                        .message
                        .as_deref()
                        .unwrap_or(&value.summary)
                        .to_string(),
                    http_status: chosen_diag.http_status,
                    service_code: svc_code,
                    timed_out: None,
                });

                let mut receipt = Map::new();
                receipt.insert("ok".to_string(), json!(false));
                receipt.insert("code".to_string(), json!(rejection.code));
                receipt.insert(
                    "httpStatus".to_string(),
                    json!(chosen_diag.http_status.unwrap()),
                );
                if let Some(msg) = chosen_diag.message {
                    receipt.insert("message".to_string(), json!(msg));
                }
                if rejection.code == "REVIEW_SCOPE_DRIFT"
                    && let Some(details) = selected.get("details").filter(|d| d.is_object())
                {
                    receipt.insert("details".to_string(), details.clone());
                }
                value.data["receipt"] = Value::Object(receipt);
            } else {
                if submitting {
                    let Some(data_obj) = normalized_payload.get("data").and_then(Value::as_object)
                    else {
                        make_unknown(&mut value);
                        return Ok(value.clone());
                    };
                    let Some(rid) = data_obj
                        .get("reviewId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| is_hex_uuid(s))
                    else {
                        make_unknown(&mut value);
                        return Ok(value.clone());
                    };
                    value.data["reviewId"] = json!(rid);
                    if let Some(mode) = data_obj.get("submissionMode").and_then(Value::as_str) {
                        value.data["submissionMode"] = json!(mode);
                    }
                    if let Some(affected) =
                        data_obj.get("affectedDatasets").and_then(Value::as_array)
                    {
                        value.data["affectedDatasets"] = Value::Array(affected.clone());
                    }
                }
                value.data["receipt"] = normalized_payload;
                value.status = if submitting { "accepted" } else { "completed" }.to_string();
                value.outcome = if submitting {
                    "review_submitted"
                } else if action == "comment" {
                    "review_draft_saved"
                } else {
                    "reviewer_decision_recorded"
                }
                .to_string();
                value.summary = if submitting {
                    "Existing service accepted the submission with its business-related data."
                } else if action == "comment" {
                    "Reviewer draft saved; this can replace the current draft and does not record a decision."
                } else {
                    "Reviewer decision recorded; this is not a claim of overall review completion."
                }
                .to_string();
            }
            let _ = value
                .data
                .as_object_mut()
                .map(|o| o.remove("serviceResponse"));

            let state_str = if value.outcome == "service_rejected" {
                "rejected"
            } else {
                "completed"
            };
            if let Err(_werr) = store.write(
                &json!({
                    "schemaVersion": 1,
                    "binding": binding_digest,
                    "intent": binding_obj,
                    "state": state_str,
                    "result": serde_json::to_value(&value).unwrap(),
                }),
                true,
            ) {
                if value.outcome != "service_rejected" {
                    make_unknown(&mut value);
                    return Ok(value.clone());
                }
                value.warnings.push(crate::envelope::WarningRecord {
                    code: "JOURNAL_UPDATE_UNAVAILABLE".to_string(),
                    message: "The refusal was observed, but its durable result could not be saved. The original request remains non-replayable.".to_string(),
                });
            }
            Ok(value.clone())
        },
    );
    if let Some(err) = inner_err {
        return Err(err);
    }
    Ok(journal_res?)
}

// --- Help manifest & CLI entrypoint ---

fn build_review_help_manifest(action: Option<&str>, allowed: &[&str]) -> Map<String, Value> {
    let valid_action = action.filter(|a| ALL_REVIEW_ACTIONS.contains(a));
    let command = match valid_action {
        Some(a) => format!("review {a}"),
        None => "review".to_string(),
    };
    let actions_list: Vec<Value> = if valid_action == Some("draft") {
        vec![json!("save")]
    } else {
        ALL_REVIEW_ACTIONS.iter().map(|a| json!(a)).collect()
    };
    let implemented: Vec<Value> = if valid_action == Some("draft") {
        vec![json!("save")]
    } else {
        REVIEW_ACTIONS.iter().map(|a| json!(a)).collect()
    };
    let defaults = match valid_action {
        Some("list") => json!({
            "limit": 20,
            "queueByRole": {
                "review-admin": REVIEW_ADMIN_QUEUES[0],
                "reviewer": REVIEWER_QUEUES[0],
            },
        }),
        Some("opinions") | Some("workload") => json!({ "limit": 20 }),
        _ => json!({}),
    };
    let manifest_val = json!({
        "schemaVersion": 1,
        "command": command,
        "actions": actions_list,
        "options": allowed,
        "defaults": defaults,
        "errors": {
            "0": "completed or accepted",
            "1": "business failure, incomplete or unknown result",
            "2": "invalid input or unsupported capability",
        },
        "examples": [
            "tiangong-lca review capabilities --json",
            "tiangong-lca review list --role reviewer --queue pending --json",
            "tiangong-lca review workload --role review-member --limit 20 --json",
            "tiangong-lca review package --id 00000000-0000-4000-8000-000000000001 --json",
            "tiangong-lca review draft save --input draft.json --dry-run --json",
            "tiangong-lca review list --role submitter --json",
            "tiangong-lca review opinions --type process --data-id 00000000-0000-4000-8000-000000000001 --data-version 01.00.000 --json",
            "tiangong-lca review submit --input submission.json --dry-run --json",
        ],
        "implementedActions": implemented,
        "limitations": {
            "capabilities": "Informational only. The server enforces authorization on every operation.",
            "package": "Current visible references only. Separate reads do not establish a historical or atomic snapshot.",
            "list": "Queue defaults apply only without state or target filters. An explicit queue cannot be combined with either filter or used by submitters.",
            "draft": "Save only a pending reviewer draft. Process and Model review metadata is validated locally. The server checks admission at write time.",
            "decide": "Requires decision capability. If denied with CLIENT_CAPABILITY_MISSING, complete the final decision sign-off in the TianGong Web UI.",
            "submit": "One starting object; related business data is always included. Server-computed related scope is previewed read-only and bound atomically on dispatch. Explicit multi-root packages and includeRelated:false are deferred.",
            "resubmit": "Rejected review and same exact dataset; the server determines the actual new or reused review. No server round link is claimed.",
            "comment": "Saves the current reviewer draft, possibly replacing it; no append-only history or decision.",
            "materials": "Current readable target only, not a historical package snapshot.",
            "withdraw": "No existing review-withdraw service mapping; dataset unpublication is a different operation.",
        },
        "input": {
            "submit": {
                "requestId": "stable identity",
                "expectedActor": "online user UUID",
                "expectedEnvironment": "exact project origin",
                "targets": [
                    { "type": "flow|process|model|source|contact", "id": "UUID", "version": "00.00.000" }
                ],
                "includeRelated": "true, default true",
                "expectedScopeDigest": "optional 64-hex server scope digest for atomic drift rejection",
                "expectedScopeTargets": "optional allow-set of { type|table, id, version, proposedStateCode? }",
            },
            "resubmit": "submit fields plus reviewId, expectedState:-1, changeSummary",
            "comment": "requestId, expectedActor, expectedEnvironment, reviewId, expectedState (observed integer), json (legacy reviewer comment payload), optional expectedCommentState 0 and expectedRevisionChecksum (64 hex characters). Local metadata validation applies to draft save.",
            "draft save": "requestId, expectedActor, expectedEnvironment, reviewId, expectedState 1, expectedCommentState 0, expectedRevisionChecksum (64 hex characters), json",
            "package": "--id <root review UUID>",
            "workload": "[--role review-admin|review-member] [--limit 1..100] [--cursor <opaque>]",
            "decide": "requestId, expectedActor, expectedEnvironment, reviewId, expectedState, decision:approve|reject, reason (reject only; max 1000 characters). Process/Model approve requires an existing review draft.",
            "opinions": "--id <review UUID> or --type <dataset type> --data-id <UUID> --data-version <00.00.000>; returns visible opinions grouped by review with submission and opinion digests.",
            "list": format!("[--role submitter|reviewer|review-admin] [--queue {} (review-admin) or {} (reviewer)] [--target type:UUID:version or --type TYPE --data-id UUID --data-version 00.00.000] [--state <integer>] [--limit 1..100] [--cursor <opaque>]", REVIEW_ADMIN_QUEUES.join("|"), REVIEWER_QUEUES.join("|")),
            "get": "--id <review UUID>",
            "materials": "--id <review UUID> [--output <file>]",
        },
        "effects": "Submit/resubmit preview related submission scope read-only, bind it atomically at dispatch, and create or reuse the actual review; draft save and comment save a reviewer draft; decide records the current assigned reviewer decision. --dry-run checks readable preconditions and server-related scope without effects.",
        "recovery": "After an unknown submit or resubmit result, use the original input again to look up its Review ID without repeating the write. Missing evidence remains unknown.",
    });
    manifest_val.as_object().unwrap().clone()
}

fn allowed_review_options(action: Option<&str>) -> Vec<&'static str> {
    let mut out = vec!["help", "json"];
    match action {
        None => {}
        Some("get") => out.extend(["id", "output", "force"]),
        Some("list") => out.extend([
            "role",
            "queue",
            "state",
            "target",
            "type",
            "data-id",
            "data-version",
            "limit",
            "cursor",
            "output",
            "force",
        ]),
        Some("opinions") => out.extend([
            "id",
            "type",
            "data-id",
            "data-version",
            "limit",
            "cursor",
            "output",
            "force",
        ]),
        Some("materials") => out.extend(["id", "round", "output", "force"]),
        Some("capabilities") | Some("draft") => {}
        Some("package") => out.push("id"),
        Some("workload") => out.extend(["role", "limit", "cursor"]),
        Some(_) => out.extend(["input", "dry-run", "output", "force"]),
    }
    out
}

fn list_queue(
    singles: &BTreeMap<String, String>,
    role: Option<&str>,
) -> Result<Option<&'static str>, AppError> {
    let filtered = singles.contains_key("state")
        || singles.contains_key("target")
        || singles.contains_key("type")
        || singles.contains_key("data-id")
        || singles.contains_key("data-version");
    let queues: Option<&[&str]> = match role {
        Some("review-admin") => Some(REVIEW_ADMIN_QUEUES),
        Some("reviewer") => Some(REVIEWER_QUEUES),
        _ => None,
    };
    let Some(raw_q) = singles.get("queue") else {
        return Ok(if filtered { None } else { queues.map(|q| q[0]) });
    };
    let found = queues.and_then(|qs| qs.iter().copied().find(|&q| q == raw_q));
    if filtered || found.is_none() {
        return Err(AppError::input(
            "QUERY_INVALID",
            "Select a queue for the specified reviewer or review-admin role without a state or exact target.",
        ));
    }
    Ok(found)
}

fn selected_target(singles: &BTreeMap<String, String>) -> Result<Option<ReviewTarget>, AppError> {
    let explicit = singles.contains_key("type")
        || singles.contains_key("data-id")
        || singles.contains_key("data-version");
    if let Some(raw_target) = singles.get("target") {
        let parts: Vec<&str> = raw_target.split(':').collect();
        if explicit || parts.len() != 3 {
            return Err(AppError::input(
                "QUERY_INVALID",
                "Use --target type:UUID:version or the separate exact target flags.",
            ));
        }
        return Ok(Some(exact_review_target(
            Some(parts[0]),
            Some(parts[1]),
            Some(parts[2]),
        )?));
    }
    if explicit {
        return Ok(Some(exact_review_target(
            singles.get("type").map(String::as_str),
            singles.get("data-id").map(String::as_str),
            singles.get("data-version").map(String::as_str),
        )?));
    }
    Ok(None)
}

pub struct ReviewCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub is_windows: bool,
    pub package_root: Option<&'a Path>,
    pub journal_dir: Option<PathBuf>,
    pub stdin: &'a mut dyn Read,
    pub http_transport: &'a dyn HttpTransport,
    pub tidas_runner: &'a dyn TidasRunner,
}

pub fn run_review_command(args: &[String], ctx: &mut ReviewCommandContext<'_>) -> CliResult {
    let action_owned: Option<String> = if args.first().map(String::as_str) == Some("draft")
        && args.get(1).map(String::as_str) == Some("save")
    {
        Some("draft save".to_string())
    } else {
        args.first().cloned()
    };
    let action = action_owned.as_deref();
    let json_flag = args.iter().any(|a| a == "--json");
    let valid_action = action.filter(|a| ALL_REVIEW_ACTIONS.contains(a));
    let mut value = CommandResult::new(match valid_action {
        Some(a) => format!("review {a}"),
        None => "review".to_string(),
    });

    let outcome = run_review_inner(args, action, json_flag, &mut value, ctx);
    match outcome {
        Ok(res) => res,
        Err(err) => {
            value.status = "failed".to_string();
            value.outcome = "operation_failed".to_string();
            let exit_code = match err {
                ReviewErr::Service(svc) => {
                    value.summary = svc.diagnostic.message.clone();
                    value.error = Some(svc.diagnostic);
                    1
                }
                ReviewErr::App(app) => {
                    let failure = command_failure(&app);
                    value.summary = failure.message.clone();
                    value.error = Some(CommandErrorBody {
                        category: failure.category,
                        code: failure.code,
                        message: failure.message,
                        http_status: None,
                        service_code: None,
                        timed_out: None,
                    });
                    failure.exit_code
                }
            };
            web_sign_off(&mut value);
            if let Some(a) = action
                && !a.starts_with("--")
                && !ALL_REVIEW_ACTIONS.contains(&a)
            {
                value
                    .next_actions
                    .extend(suggestion_next_actions(a, REVIEW_ACTIONS, |cand| {
                        format!("tiangong-lca review {cand} --help --json")
                    }));
            }
            value.next_actions.push(NextAction {
                description: "Inspect supported Review capabilities.".to_string(),
                command: "tiangong-lca review --help --json".to_string(),
            });
            attach_reply_template(&mut value, "command-failed", ctx.package_root);
            render_result(&value, json_flag, exit_code)
        }
    }
}

fn run_review_inner(
    args: &[String],
    action: Option<&str>,
    json_flag: bool,
    value: &mut CommandResult,
    ctx: &mut ReviewCommandContext<'_>,
) -> Result<CliResult, ReviewErr> {
    if let Some(a) = action
        && !a.starts_with("--")
        && !ALL_REVIEW_ACTIONS.contains(&a)
    {
        return Err(AppError::input(
            "CAPABILITY_UNSUPPORTED",
            "Select a supported Review action.",
        )
        .into());
    }
    let group = action.is_none_or(|a| a.starts_with("--"));
    let allowed = allowed_review_options(if group { None } else { action });
    let opt_args = if group {
        args
    } else if action == Some("draft save") {
        &args[2..]
    } else {
        &args[1..]
    };
    let bool_opts: Vec<&str> = allowed
        .iter()
        .copied()
        .filter(|n| matches!(*n, "help" | "json" | "force" | "dry-run"))
        .collect();
    let parsed = parse_strict_options(
        opt_args,
        &allowed,
        &bool_opts,
        &[],
        "Unknown, duplicated or malformed Review option. Inspect --help.",
    )?;

    if group || action == Some("draft") || parsed.flags.contains("help") {
        let manifest = build_review_help_manifest(action, &allowed);
        let stdout = if parsed.flags.contains("json") {
            format!(
                "{}\n",
                serde_json::to_string(&Value::Object(manifest)).unwrap()
            )
        } else {
            render_command_help(&manifest)
        };
        return Ok(CliResult {
            exit_code: 0,
            stdout,
            stderr: String::new(),
        });
    }

    let action = action.unwrap();
    if parsed.flags.contains("force") && !parsed.singles.contains_key("output") {
        return Err(AppError::input("OUTPUT_REQUIRED", "--force requires --output.").into());
    }

    if action == "capabilities" || action == "package" {
        if action == "capabilities" {
            let mut sess =
                establish_review_session(ctx.cwd, ctx.env, ctx.offline, ctx.http_transport)?;
            let resp = call_checked_api_rpc(
                &sess.runtime.rest_base_url,
                "qry_review_get_capabilities_v1",
                "POST",
                &[],
                Some(&json!({})),
                false,
                &sess.runtime.publishable_key,
                &mut sess.access_token,
                &sess.runtime,
                ctx.http_transport,
            )?;
            let (roles, capabilities) = capability_facts(&resp.data, resp.status)?;
            value.data = json!({ "roles": roles, "capabilities": capabilities });
            value.context = read_context(&sess.environment, &sess.actor, json!({}));
            value.completeness = json!({
                "informationalOnly": true,
                "serverEnforcedPerOperation": true,
            });
            value.outcome = "review_capabilities_read".to_string();
            value.summary =
                "Current review roles and capabilities read. The server authorizes each operation."
                    .to_string();
        } else {
            let id = require_text(parsed.singles.get("id"), "--id")?.to_ascii_lowercase();
            if !is_hex_uuid(&id) {
                return Err(
                    AppError::input("IDENTITY_INVALID", "Provide a root review UUID.").into(),
                );
            }
            let mut sess =
                establish_review_session(ctx.cwd, ctx.env, ctx.offline, ctx.http_transport)?;
            let root_page = review_read_with_session(
                &mut sess,
                &ReviewReadQuery {
                    queue: None,
                    id: Some(&id),
                    role: None,
                    target: None,
                    opinions: false,
                    state: None,
                    limit: 1,
                    offset: 0,
                },
                ctx.http_transport,
            )?;
            let Some(root) = root_page.records.into_iter().next() else {
                return Err(AppError::input(
                    "REVIEW_NOT_FOUND",
                    "Review is missing or not visible.",
                )
                .into());
            };
            let mut references = Vec::new();
            let mut expected_total: Option<usize> = None;
            loop {
                let page = call_checked_api_rpc(
                    &sess.runtime.rest_base_url,
                    "qry_root_review_reference_progress_v2",
                    "POST",
                    &[
                        ("offset".to_string(), references.len().to_string()),
                        ("limit".to_string(), "100".to_string()),
                    ],
                    Some(&json!({ "p_root_review_id": id })),
                    true,
                    &sess.runtime.publishable_key,
                    &mut sess.access_token,
                    &sess.runtime,
                    ctx.http_transport,
                )?;
                if expected_total.is_some() && page.count != expected_total {
                    return Err(ReviewReadServiceError::invalid_response(page.status).into());
                }
                if page.count.is_some() {
                    expected_total = page.count;
                }
                let rows = reference_progress(&page.data, page.status)?;
                let rows_len = rows.len();
                references.extend(rows);
                if page.count.is_none() && rows_len < 100 {
                    break;
                }
                let Some(total) = page.count else {
                    return Err(ReviewReadServiceError::invalid_response(page.status).into());
                };
                if references.len() > total || (rows_len == 0 && references.len() < total) {
                    return Err(ReviewReadServiceError::invalid_response(page.status).into());
                }
                if references.len() == total {
                    break;
                }
            }
            let ref_count = references.len();
            value.data = json!({ "root": root, "references": references });
            value.context = read_context(&sess.environment, &sess.actor, json!({ "id": id }));
            value.completeness = json!({
                "scope": "current_visible_references",
                "returned": ref_count,
                "snapshot": false,
            });
            value.outcome = "review_package_read".to_string();
            value.summary = format!("Root review and {ref_count} visible reference(s) read.");
        }
        attach_reply_template(value, "query-result", ctx.package_root);
        return Ok(render_result(value, json_flag, 0));
    }

    if !matches!(action, "get" | "list" | "opinions" | "workload") {
        if action == "withdraw" {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Existing Review withdrawal is not exposed. Dataset unpublication cannot substitute for it.",
            )
            .into());
        }
        if action == "materials" && parsed.singles.contains_key("round") {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Historical round materials are deferred. Omit --round for current readable target content.",
            )
            .into());
        }

        let artifact: Value;
        if action == "materials" {
            let id = require_text(parsed.singles.get("id"), "--id")?;
            let mut sess =
                establish_review_session(ctx.cwd, ctx.env, ctx.offline, ctx.http_transport)?;
            let page = review_read_with_session(
                &mut sess,
                &ReviewReadQuery {
                    queue: None,
                    id: Some(&id),
                    role: None,
                    target: None,
                    opinions: false,
                    state: None,
                    limit: 1,
                    offset: 0,
                },
                ctx.http_transport,
            )?;
            let Some(review) = page.records.into_iter().next() else {
                return Err(AppError::input(
                    "REVIEW_NOT_FOUND",
                    "Review is missing or not visible.",
                )
                .into());
            };
            let rj = require_json_object(review.get("json"), "review.json")?;
            let rd = require_json_object(rj.get("data"), "review.json.data")?;
            let table = rd.get("table").and_then(Value::as_str);
            let Some(dtype) = table
                .and_then(dataset_type_for_table)
                .filter(|t| EDITABLE_TYPES.contains(t))
            else {
                return Err(AppError::input(
                    "REVIEW_TYPE_UNSUPPORTED",
                    "Review target type is outside the editable dataset interface.",
                )
                .into());
            };
            let target_id = require_json_text(rd.get("id"), "review target id")?.to_string();
            let version =
                require_json_text(rd.get("version"), "review target version")?.to_string();
            if version == "latest" {
                return Err(AppError::input(
                    "EXACT_VERSION_REQUIRED",
                    "Review materials require the recorded exact dataset version.",
                )
                .into());
            }
            let dpage = dataset_read_page(
                dtype,
                &DatasetQueryParams {
                    id: Some(&target_id),
                    version: Some(&version),
                    owner: None,
                    state: None,
                    limit: 1,
                    offset: 0,
                    include_content: true,
                    omit_exact_count: false,
                },
                &sess.runtime,
                ctx.http_transport,
                &mut sess.access_token,
                true,
                false,
            )?;
            let Some(row) = dpage.records.into_iter().next() else {
                return Err(AppError::input(
                    "REVIEW_MATERIALS_UNAVAILABLE",
                    "Current target content is missing or not visible.",
                )
                .into());
            };
            let current_content = row.content.unwrap();
            let digest = content_digest(&current_content);
            let refs = list_content_references(&current_content);
            let subject = json!({ "type": dtype, "id": target_id, "version": version });
            artifact = json!({
                "review": review,
                "subject": subject,
                "currentContent": current_content,
                "contentDigest": digest,
                "references": refs,
                "environment": page.environment,
                "actor": page.actor,
                "scope": "current_readable_target",
                "historicalSnapshot": false,
                "consistentSnapshot": false,
            });
            value.data = json!({
                "subject": subject,
                "contentDigest": digest,
                "scope": "current_readable_target",
                "historicalSnapshot": false,
            });
            value.context = json!({
                "environment": page.environment,
                "actor": { "id": page.actor, "source": "online" },
                "observation": {
                    "source": "current_service",
                    "time": format_utc_iso8601(SystemTime::now()),
                },
            });
            value.completeness = json!({
                "snapshot": false,
                "notChecked": ["historical_package", "consistent_multi_object_snapshot"],
            });
            value.outcome = "current_materials_read".to_string();
            value.summary = "Current readable review target material obtained. This is not a historical review package.".to_string();
            if !parsed.singles.contains_key("output") {
                value.next_actions.push(NextAction {
                    description: "Use --output to save complete current material.".to_string(),
                    command: String::new(),
                });
            }
        } else {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let request_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let request_obj = request_val.as_object().unwrap();
            if let Some(out_path) = parsed.singles.get("output") {
                let out_txt = require_text(Some(out_path), "--output")?;
                assert_separate_command_files(ctx.cwd, &out_txt, Some(&input_path))?;
            }
            let jdir = ctx
                .journal_dir
                .clone()
                .unwrap_or_else(|| home_state_operations_dir(ctx.env, "review-operations"));
            let mut mutated = execute_review_write(
                action,
                request_obj,
                parsed.flags.contains("dry-run"),
                ctx.cwd,
                ctx.env,
                ctx.offline,
                &jdir,
                ctx.http_transport,
                ctx.tidas_runner,
            )?;
            review_mutation_continuation(&mut mutated, request_obj);
            web_sign_off(&mut mutated);
            *value = mutated;
            artifact = value.data.clone();
        }

        if let Some(out_raw) = parsed.singles.get("output") {
            let out_txt = require_text(Some(out_raw), "--output")?;
            let input_opt = parsed.singles.get("input").map(String::as_str);
            match write_command_output_checked(
                ctx.cwd,
                &out_txt,
                &artifact,
                parsed.flags.contains("force"),
                input_opt,
            ) {
                Ok(rec) => value.artifacts.push(rec),
                Err(_) => {
                    if matches!(value.status.as_str(), "completed" | "accepted") {
                        value.status = "partial".to_string();
                    }
                    value.warnings.push(crate::envelope::WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message: "Operation facts preserved; artifact could not be written. Do not replay the operation.".to_string(),
                    });
                }
            }
        }
        let template = match value.status.as_str() {
            "unknown" => "outcome-unknown",
            "failed" => "command-failed",
            "partial" => "partial-result",
            _ if parsed.flags.contains("dry-run") => "preview-result",
            "accepted" => "operation-accepted",
            _ if action == "materials" => "query-result",
            _ => "operation-completed",
        };
        attach_reply_template(value, template, ctx.package_root);
        let exit_code = if matches!(value.status.as_str(), "failed" | "unknown" | "partial") {
            1
        } else {
            0
        };
        return Ok(render_result(value, json_flag, exit_code));
    }

    // Read queries: get, list, opinions, workload
    let role = match parsed.singles.get("role") {
        Some(r) => Some(require_text(Some(r), "--role")?),
        None => None,
    };
    let queue = if action == "list" {
        list_queue(&parsed.singles, role.as_deref())?
    } else {
        None
    };
    let target = selected_target(&parsed.singles)?;
    let id = if action == "get" || parsed.singles.contains_key("id") {
        Some(require_text(parsed.singles.get("id"), "--id")?.to_ascii_lowercase())
    } else {
        None
    };
    if action == "opinions"
        && (id.is_some() == target.is_some()
            || id.as_deref().is_some_and(|i| !is_hex_uuid(i))
            || (id.is_some()
                && (parsed.singles.contains_key("limit") || parsed.singles.contains_key("cursor"))))
    {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Select one review UUID or one exact dataset target. Pagination applies to target lookups.",
        )
        .into());
    }
    if action == "list" && target.is_none() && role.is_none() {
        return Err(AppError::input("VALUE_REQUIRED", "Provide --role or an exact target.").into());
    }
    if action == "workload"
        && let Some(ref r) = role
        && !matches!(r.as_str(), "review-admin" | "review-member")
    {
        return Err(AppError::input(
            "QUERY_INVALID",
            "Workload role must be review-admin or review-member.",
        )
        .into());
    }
    if action == "list"
        && let Some(ref r) = role
        && !matches!(r.as_str(), "submitter" | "reviewer" | "review-admin")
    {
        return Err(AppError::input(
            "ROLE_INVALID",
            "--role must be submitter, reviewer or review-admin.",
        )
        .into());
    }

    let limit: usize = if id.is_some() {
        1
    } else if let Some(raw_l) = parsed.singles.get("limit") {
        let parsed_l = raw_l.trim().parse::<i64>().ok();
        match parsed_l {
            Some(n) if (1..=100).contains(&n) => n as usize,
            _ => {
                return Err(AppError::input(
                    "QUERY_INVALID",
                    "limit must be 1..100; state must be an integer.",
                )
                .into());
            }
        }
    } else {
        20
    };
    let state: Option<i64> = if let Some(raw_s) = parsed.singles.get("state") {
        let parsed_s = raw_s.trim().parse::<i64>().ok();
        let Some(n) = parsed_s else {
            return Err(AppError::input(
                "QUERY_INVALID",
                "limit must be 1..100; state must be an integer.",
            )
            .into());
        };
        Some(n)
    } else {
        None
    };

    let mut binding_map = Map::new();
    binding_map.insert("action".to_string(), json!(action));
    if let Some(ref r) = role {
        binding_map.insert("role".to_string(), json!(r));
    }
    if let Some(q) = queue {
        binding_map.insert("queue".to_string(), json!(q));
    }
    if let Some(ref t) = target {
        binding_map.insert("target".to_string(), t.to_json());
    }
    if let Some(s) = state {
        binding_map.insert("state".to_string(), json!(s));
    }
    binding_map.insert("limit".to_string(), json!(limit));
    let binding = Value::Object(binding_map);
    let offset = query_cursor(parsed.singles.get("cursor").map(String::as_str), &binding)?;

    let mut sess = establish_review_session(ctx.cwd, ctx.env, ctx.offline, ctx.http_transport)?;
    let page = if action == "workload" {
        let resp = call_checked_api_rpc(
            &sess.runtime.rest_base_url,
            "qry_review_get_member_workload_summary_v1",
            "POST",
            &[],
            Some(&json!({
                "p_page": (offset / limit) + 1,
                "p_page_size": limit,
                "p_role": role,
            })),
            false,
            &sess.runtime.publishable_key,
            &mut sess.access_token,
            &sess.runtime,
            ctx.http_transport,
        )?;
        let (rows, total) = review_window(&resp.data, resp.status, offset, limit)?;
        let projected: Vec<Value> = rows
            .iter()
            .map(|r| workload_item(r, resp.status))
            .collect::<Result<Vec<_>, _>>()?;
        ReviewReadPage {
            records: projected,
            total,
            environment: sess.environment,
            actor: sess.actor,
        }
    } else {
        review_read_with_session(
            &mut sess,
            &ReviewReadQuery {
                queue,
                id: id.as_deref(),
                role: role.as_deref(),
                target: target.as_ref(),
                opinions: action == "opinions",
                state,
                limit,
                offset,
            },
            ctx.http_transport,
        )?
    };

    value.context = read_context(&page.environment, &page.actor, binding.clone());
    let returned = page.records.len();
    if id.is_some() && page.records.is_empty() {
        value.status = "failed".to_string();
        value.outcome = "not_found_or_not_visible".to_string();
        value.summary = "Review not found or not visible.".to_string();
        value.error = Some(CommandErrorBody {
            category: CommandErrorCategory::NotFoundOrNotVisible,
            code: "REVIEW_NOT_FOUND".to_string(),
            message: value.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
    } else if action == "workload" {
        value.outcome = "review_workload_read".to_string();
        value.summary = format!("{returned} review workload record(s) read.");
    } else {
        value.outcome = if action == "opinions" {
            "review_opinions_read"
        } else {
            "review_records_read"
        }
        .to_string();
        value.summary = format!("{returned} visible current review record(s) read.");
    }
    if id.is_some() {
        value.data = json!({
            "review": page.records.into_iter().next().unwrap_or(Value::Null),
        });
    } else {
        value.data = json!({ "items": page.records });
    }

    let more = page.total.map(|t| offset + returned < t);
    let next_cur = if more == Some(true) && returned > 0 {
        let step = if queue.is_some() || action == "workload" {
            limit
        } else {
            returned
        };
        Some(next_cursor(offset + step, &binding))
    } else {
        None
    };
    let not_checked = if action == "workload" {
        json!([])
    } else {
        json!(["historical_package", "server_aggregated_package_progress"])
    };
    value.completeness = json!({
        "scope": if id.is_some() { "one_visible_review" } else { "current_visible_query" },
        "truncated": more.is_none(),
        "returned": returned,
        "total": page.total,
        "hasMore": more,
        "nextCursor": next_cur,
        "notChecked": not_checked,
        "snapshot": false,
    });
    if let Some(ref cur) = next_cur {
        let mut parts = vec![format!("tiangong-lca review {action}")];
        if let Some(ref r) = role {
            parts.push("--role".to_string());
            parts.push(r.clone());
        }
        if let Some(q) = queue {
            parts.push("--queue".to_string());
            parts.push(q.to_string());
        }
        if let Some(ref t) = target {
            parts.extend([
                "--type".to_string(),
                t.dataset_type.clone(),
                "--data-id".to_string(),
                t.id.clone(),
                "--data-version".to_string(),
                t.version.clone(),
            ]);
        }
        parts.push("--limit".to_string());
        parts.push(limit.to_string());
        if let Some(s) = state {
            parts.push("--state".to_string());
            parts.push(s.to_string());
        }
        parts.push("--cursor".to_string());
        parts.push(shell_argument(cur, ctx.is_windows));
        parts.push("--json".to_string());
        value.next_actions.push(NextAction {
            description: "Read the next visible review page.".to_string(),
            command: parts.join(" "),
        });
    }
    if let Some(out_raw) = parsed.singles.get("output") {
        let out_txt = require_text(Some(out_raw), "--output")?;
        let data_val = value.data.clone();
        match write_command_output_checked(
            ctx.cwd,
            &out_txt,
            &data_val,
            parsed.flags.contains("force"),
            None,
        ) {
            Ok(rec) => value.artifacts.push(rec),
            Err(_) => {
                value.status = "partial".to_string();
                value.warnings.push(crate::envelope::WarningRecord {
                    code: "OUTPUT_UNAVAILABLE".to_string(),
                    message: "Review facts preserved; output file could not be written."
                        .to_string(),
                });
            }
        }
    }
    let template = match value.status.as_str() {
        "partial" => "partial-result",
        "failed" => "command-failed",
        _ => "query-result",
    };
    attach_reply_template(value, template, ctx.package_root);
    let exit_code = if value.status == "completed" { 0 } else { 1 };
    Ok(render_result(value, json_flag, exit_code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::{HttpRequestOptions, RawHttpResponse};
    use crate::tidas_exec::{TidasProcessOutput, TidasRunner};
    use std::fs;
    use std::sync::Mutex;

    const ACTOR: &str = "00000000-0000-4000-8000-000000000001";
    const REVIEW_ID: &str = "00000000-0000-4000-8000-000000000002";
    const DATA_ID: &str = "00000000-0000-4000-8000-000000000003";
    const ORIGIN: &str = "https://example.supabase.co";

    fn s_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn test_env(dir: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("TIANGONG_LCA_API_BASE_URL".to_string(), ORIGIN.to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "sb_publishable_test".to_string(),
            ),
            (
                "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
                "tok-test".to_string(),
            ),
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

    fn json_resp(status: u16, body: Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    fn json_resp_range(
        status: u16,
        body: Value,
        range: Option<&str>,
    ) -> Result<RawHttpResponse, AppError> {
        let mut headers =
            BTreeMap::from([("content-type".to_string(), "application/json".to_string())]);
        if let Some(r) = range {
            headers.insert("content-range".to_string(), r.to_string());
        }
        Ok(RawHttpResponse {
            status,
            headers,
            body: serde_json::to_vec(&body).unwrap(),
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

    type TidasFn = Box<dyn Fn(&[u8]) -> Result<Value, AppError> + Send + Sync>;
    struct MockTidas(TidasFn);
    impl TidasRunner for MockTidas {
        fn run(
            &self,
            _bin: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            self.run_with_stdin(_bin, _args, _cwd, _env, &[])
        }

        fn run_with_stdin(
            &self,
            _bin: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            stdin_bytes: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            let val = (self.0)(stdin_bytes)?;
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
                    "summary": { "analysis": val },
                    "diagnostics": [],
                    "artifacts": [],
                    "next_actions": []
                })
                .to_string(),
                stderr: String::new(),
            })
        }
    }

    fn mk_tmp(label: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-review-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("tidas-stub"), "#!/bin/sh\n").unwrap();
        p
    }

    fn run_rev(
        args: &[&str],
        dir: &Path,
        env: &BTreeMap<String, String>,
        offline: bool,
        http: &dyn HttpTransport,
        tidas: &dyn TidasRunner,
    ) -> CliResult {
        let mut stdin: &[u8] = &[];
        let mut ctx = ReviewCommandContext {
            cwd: dir,
            env,
            offline,
            is_windows: false,
            package_root: None,
            journal_dir: Some(dir.join("review-ops")),
            stdin: &mut stdin,
            http_transport: http,
            tidas_runner: tidas,
        };
        run_review_command(&s_args(args), &mut ctx)
    }

    #[test]
    fn review_helpers_diagnostics_and_help_cover_all_branches() {
        assert!(is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/rpc/qry_review_get_items",
            "GET"
        ));
        assert!(is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/rpc/qry_review_get_items",
            "POST"
        ));
        assert!(!is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/rpc/qry_review_submit_receipt",
            "POST"
        ));
        assert!(!is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/rpc/cmd_dataset_delete",
            "POST"
        ));
        assert!(!is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/flows",
            "DELETE"
        ));
        assert!(!is_data_api_auth_refresh_replay_safe("not-a-url", "POST"));
        assert!(!is_data_api_auth_refresh_replay_safe(
            "https://x.co/other",
            "POST"
        ));
        assert!(!is_data_api_auth_refresh_replay_safe(
            "https://x.co/rest/v1/rpc/a/b",
            "POST"
        ));

        assert!(!is_hex_uuid("short"));
        assert!(!is_hex_uuid("00000000x0000-4000-8000-000000000001"));
        assert!(!is_hex_uuid("00000000-0000-4000-8000-00000000000z"));
        assert!(is_hex_uuid(ACTOR));
        assert!(is_hex64(&"a".repeat(64), true));
        assert!(!is_hex64(&"A".repeat(64), true));
        assert!(is_hex64(&"A".repeat(64), false));
        assert!(is_safe_service_code_pattern("42501"));
        assert!(is_safe_service_code_pattern("PGRST301"));
        assert!(!is_safe_service_code_pattern("CUSTOM"));

        for (st, code, msg) in [
            (403, "42501", ROUTE_DENIED),
            (403, "42501", "AUTH_REQUIRED"),
            (403, "42501", "REVIEW_ROLE_REQUIRED"),
            (400, "22023", "INVALID_REVIEW_QUEUE_STATUS"),
            (400, "22023", "INVALID_REVIEW_ROLE_FILTER"),
            (
                400,
                "INVALID_REVISION_CHECKSUM",
                "Expected revision checksum must contain 64 hexadecimal characters",
            ),
            (
                409,
                "REVIEW_COMMENT_ALREADY_SUBMITTED",
                "Submitted reviewer opinion cannot be overwritten via draft capability",
            ),
            (
                409,
                "REVIEW_REVISION_MISMATCH",
                "The submitted review revision has changed",
            ),
            (401, "PGRST301", "JWT expired"),
            (401, "AUTH_REQUIRED", "Authentication required"),
            (404, "DATASET_NOT_FOUND", "Dataset not found"),
            (
                400,
                "INVALID_DATASET_TABLE",
                "Unsupported dataset table for review submission",
            ),
            (
                403,
                "ROOT_DATASET_NOT_OWNED",
                "Only the dataset owner can submit review",
            ),
            (
                403,
                "REFERENCE_ACCESS_DENIED",
                "A referenced dataset is not accessible",
            ),
            (
                409,
                "APPROVED_DATASET_IMMUTABLE",
                "Only a Draft dataset can be submitted",
            ),
            (
                409,
                "DATA_UNDER_REVIEW",
                "An active Root Review already exists",
            ),
            (
                409,
                "ROOT_OWNER_UNRESOLVED",
                "Dataset owner could not be resolved",
            ),
            (
                409,
                "REVIEW_SCOPE_DRIFT",
                "Related review submission scope does not match the authorized scope",
            ),
        ] {
            let d = review_service_diagnostic(&json!({"code": code, "message": msg}), Some(st));
            assert_eq!(d.message.as_deref(), Some(msg));
            let _ = review_failure_kind(&d);
            let _ = d.to_json();
        }
        assert_eq!(parse_content_range_total(Some("0-1/5")), Some(5));
        assert_eq!(parse_content_range_total(Some("0-1/*")), None);
        assert_eq!(parse_content_range_total(None), None);

        for tbl in [
            "flows",
            "processes",
            "lifecyclemodels",
            "sources",
            "contacts",
            "flowproperties",
            "unitgroups",
            "lciamethods",
            "unknown",
        ] {
            let _ = dataset_type_for_table(tbl);
        }

        // Help & CLI arg errors
        let dir = mk_tmp("help");
        let env = test_env(&dir);
        let http = FnHttp(Box::new(|_, _, _, _| {
            Err(AppError::input("UNUSED", "unused"))
        }));
        assert!(
            http.request_raw("GET", "http://x", &[], None, HttpRequestOptions::default())
                .is_err()
        );
        let tidas = MockTidas(Box::new(|_| {
            Ok(
                json!({"protocol": "document-analysis.v1", "operation": "validate_schema", "results": [{"ok": true, "issues": []}, {"ok": true, "issues": []}]}),
            )
        }));
        assert!(tidas.run("t", &[], &dir, &env).is_ok());

        for a in [
            vec![],
            vec!["--help"],
            vec!["--help", "--json"],
            vec!["draft"],
            vec!["draft", "--json"],
            vec!["draft", "save", "--help", "--json"],
            vec!["list", "--help", "--json"],
            vec!["opinions", "--help", "--json"],
            vec!["workload", "--help", "--json"],
            vec!["capabilities", "--help"],
            vec!["package", "--help"],
            vec!["get", "--help"],
            vec!["materials", "--help"],
        ] {
            let r = run_rev(&a, &dir, &env, false, &http, &tidas);
            assert_eq!(r.exit_code, 0, "args={a:?} out={}", r.stdout);
        }

        // Errors: unknown action, malformed/positional/dup args, --force without --output, withdraw, materials --round
        assert_eq!(
            run_rev(&["submt", "--json"], &dir, &env, false, &http, &tidas).exit_code,
            2
        );
        assert_eq!(
            run_rev(
                &["list", "--bad", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_rev(&["list", "pos", "--json"], &dir, &env, false, &http, &tidas).exit_code,
            2
        );
        assert_eq!(
            run_rev(
                &["get", "--force", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_rev(&["withdraw", "--json"], &dir, &env, false, &http, &tidas).exit_code,
            2
        );
        assert_eq!(
            run_rev(
                &["materials", "--id", REVIEW_ID, "--round", "1", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        // Query validation errors
        for bad in [
            vec!["list", "--json"],
            vec!["list", "--role", "bad", "--json"],
            vec![
                "list",
                "--role",
                "submitter",
                "--queue",
                "pending",
                "--json",
            ],
            vec![
                "list", "--role", "reviewer", "--queue", "pending", "--state", "1", "--json",
            ],
            vec!["list", "--target", "bad", "--json"],
            vec!["list", "--target", "bad:1:2", "--json"],
            vec![
                "list",
                "--type",
                "process",
                "--data-id",
                "bad",
                "--data-version",
                "01.00.000",
                "--json",
            ],
            vec!["list", "--type", "process", "--json"],
            vec!["list", "--role", "submitter", "--limit", "0", "--json"],
            vec!["list", "--role", "submitter", "--state", "abc", "--json"],
            vec!["workload", "--role", "bad", "--json"],
            vec!["opinions", "--json"],
            vec!["opinions", "--id", "bad", "--json"],
            vec!["opinions", "--id", REVIEW_ID, "--limit", "5", "--json"],
            vec!["package", "--id", "bad", "--json"],
        ] {
            let r = run_rev(&bad, &dir, &env, false, &http, &tidas);
            assert_eq!(r.exit_code, 2, "bad={bad:?} out={}", r.stdout);
        }

        // Offline enforcement
        let off = run_rev(&["capabilities", "--json"], &dir, &env, true, &http, &tidas);
        assert_eq!(off.exit_code, 69);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_reads_capabilities_package_workload_list_opinions_and_materials() {
        let dir = mk_tmp("reads");
        let env = test_env(&dir);
        let mode = std::sync::Arc::new(Mutex::new("ok".to_string()));
        let mode_c = mode.clone();
        let checksum = "a".repeat(64);
        let chk_c = checksum.clone();

        let http = FnHttp(Box::new(move |_method, url, _headers, body| {
            let m = mode_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                if m == "auth_401" {
                    return json_resp(401, json!({"message": "nope"}));
                }
                if m == "auth_500" {
                    return json_resp(500, json!({"message": "err"}));
                }
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            if m == "net_err" {
                return Err(AppError::cli("NET", "net", 1));
            }
            if m == "http_404_arr" {
                return Ok(RawHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: b"[]".to_vec(),
                });
            }
            if m == "http_404_obj" {
                return json_resp(
                    404,
                    json!({"code": "DATASET_NOT_FOUND", "message": "Dataset not found"}),
                );
            }
            if m == "bad_json_200" {
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: b"not-json".to_vec(),
                });
            }
            if url.contains("qry_review_get_capabilities_v1") {
                if m == "bad_cap_root" {
                    return json_resp(200, json!(1));
                }
                if m == "bad_cap_roles" {
                    return json_resp(200, json!({"capabilities": {}}));
                }
                if m == "bad_cap_caps" {
                    return json_resp(200, json!({"roles": []}));
                }
                if m == "bad_cap_types" {
                    return json_resp(200, json!({"roles": [1], "capabilities": {}}));
                }
                return json_resp(
                    200,
                    json!({"roles": ["review-member"], "capabilities": {"decide": false}}),
                );
            }
            if url.contains("qry_review_get_member_workload_summary_v1") {
                if m == "wl_bad_row" {
                    return json_resp(200, json!([{"user_id": 1, "total_count": 1}]));
                }
                if m == "wl_bad_role" {
                    return json_resp(
                        200,
                        json!([{"user_id": ACTOR, "role": "x", "pending_count": 1, "reviewed_count": 1, "total_count": 1}]),
                    );
                }
                if m == "wl_bad_cnt" {
                    return json_resp(
                        200,
                        json!([{"user_id": ACTOR, "role": "review-member", "pending_count": "x", "reviewed_count": 1, "total_count": 1}]),
                    );
                }
                if m == "wl_bad_rev" {
                    return json_resp(
                        200,
                        json!([{"user_id": ACTOR, "role": "review-member", "pending_count": 1, "reviewed_count": "x", "total_count": 1}]),
                    );
                }
                if m == "wl_empty" {
                    return json_resp(200, json!([]));
                }
                if m == "wl_bad_total" {
                    return json_resp(
                        200,
                        json!([{"user_id": ACTOR, "role": "review-member", "pending_count": 1, "reviewed_count": 1, "total_count": 0}]),
                    );
                }
                if m == "wl_bad_shape" {
                    return json_resp(200, json!({}));
                }
                return json_resp(
                    200,
                    json!([
                        {"user_id": ACTOR, "team_id": DATA_ID, "role": "review-member", "display_name": "a@b.co", "pending_count": 2, "reviewed_count": 3, "created_at": "t", "modified_at": null, "total_count": 2},
                        {"user_id": DATA_ID, "team_id": DATA_ID, "role": "review-admin", "display_name": "Alice", "pending_count": 0, "reviewed_count": 1, "created_at": "t", "modified_at": "t", "total_count": 2}
                    ]),
                );
            }
            if url.contains("qry_review_get_admin_queue_items_strict_v1")
                || url.contains("qry_review_get_member_queue_items_strict_v1")
            {
                if m == "q_no_id" {
                    return json_resp(200, json!([{"total_count": 1}]));
                }
                return json_resp(200, json!([{"id": REVIEW_ID, "total_count": 2}]));
            }
            if url.contains("qry_root_review_reference_progress_v2") {
                let ref_row = json!({
                    "reference_review_id": DATA_ID, "target_table": "flows", "data_id": ACTOR,
                    "data_version": "01.00.000", "data_name": {"en": "F"}, "submitted_revision_checksum": null,
                    "state_code": 1, "reviewer_count": 1, "completed_reviewer_count": 0,
                    "actor_comment_state_code": null, "actor_comment_modified_at": null
                });
                if m == "pkg_bad_arr" {
                    return json_resp(200, json!({}));
                }
                if m == "pkg_bad_item" {
                    return json_resp(200, json!([1]));
                }
                if m == "pkg_bad_fields" {
                    return json_resp(200, json!([{"reference_review_id": DATA_ID}]));
                }
                if m == "pkg_no_count_small" {
                    return json_resp_range(200, json!([ref_row]), None);
                }
                if m == "pkg_no_count_100" {
                    return json_resp_range(200, Value::Array(vec![ref_row; 100]), None);
                }
                if m == "pkg_drift" {
                    let off = Url::parse(url)
                        .unwrap()
                        .query_pairs()
                        .find(|(k, _)| k == "offset")
                        .map(|(_, v)| v.to_string())
                        .unwrap_or_default();
                    return if off == "0" {
                        json_resp_range(200, json!([ref_row]), Some("0-0/2"))
                    } else {
                        json_resp_range(200, json!([ref_row]), Some("1-1/3"))
                    };
                }
                if m == "pkg_empty_short" {
                    return json_resp_range(200, json!([]), Some("0-0/2"));
                }
                return json_resp_range(200, json!([ref_row]), Some("0-0/1"));
            }
            if url.contains("qry_review_get_items") {
                let b: Value = body
                    .and_then(|d| serde_json::from_slice(d).ok())
                    .unwrap_or(Value::Null);
                if m == "items_empty" {
                    return json_resp_range(200, json!([]), Some("*/0"));
                }
                if m == "items_bad_arr" {
                    return json_resp(200, json!({}));
                }
                if m == "items_bad_row" {
                    return json_resp(200, json!([1]));
                }
                if m == "items_no_id" {
                    return json_resp(200, json!([{}]));
                }
                if m == "items_wrong_id" {
                    return json_resp(200, json!([{"id": DATA_ID}]));
                }
                if m == "items_no_op_scope" {
                    return json_resp_range(200, json!([{"id": REVIEW_ID}]), Some("0-0/1"));
                }
                if m == "items_bad_facts" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "opinion_scope": "admin", "target_table": "unknown", "data_id": DATA_ID, "data_version": "01.00.000", "state_code": 1, "submitted_revision_checksum": chk_c}]),
                        Some("0-0/1"),
                    );
                }
                if m == "items_bad_target" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "opinion_scope": "admin", "target_table": "flows", "data_id": DATA_ID, "data_version": "01.00.000", "state_code": 1, "submitted_revision_checksum": chk_c}]),
                        Some("0-0/1"),
                    );
                }
                if m == "mat_bad_type" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "json": {"data": {"table": "unitgroups", "id": DATA_ID, "version": "01.00.000"}}}]),
                        Some("0-0/1"),
                    );
                }
                if m == "mat_latest" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "json": {"data": {"table": "processes", "id": DATA_ID, "version": "latest"}}}]),
                        Some("0-0/1"),
                    );
                }
                let _ = b;
                let scope = if m == "op_returned" {
                    "returned"
                } else if m == "op_reviewer" || m == "op_bad_reviewer" {
                    "reviewer"
                } else {
                    "admin"
                };
                let sc = if m == "op_returned" { -1 } else { 1 };
                return json_resp_range(
                    200,
                    json!([{
                        "id": REVIEW_ID,
                        "data_id": DATA_ID,
                        "data_version": "01.00.000",
                        "target_table": "processes",
                        "submitted_revision_checksum": chk_c,
                        "state_code": sc,
                        "opinion_scope": scope,
                        "json": {"data": {"table": "processes", "id": DATA_ID, "version": "01.00.000"}, "comment": {"message": "fix it"}}
                    }]),
                    Some("0-0/2"),
                );
            }
            if url.contains("qry_review_get_comment_items") {
                if m == "op_bad_page" {
                    return json_resp_range(200, json!({}), Some("0-0/1"));
                }
                if m == "op_short_page" {
                    return json_resp_range(200, json!([]), Some("0-0/2"));
                }
                if m == "op_bad_entry" {
                    return json_resp_range(200, json!([1]), Some("0-0/1"));
                }
                if m == "op_bad_reviewer" {
                    return json_resp_range(
                        200,
                        json!([{"review_id": REVIEW_ID, "reviewer_id": DATA_ID, "state_code": 1, "json": {}}]),
                        Some("0-0/1"),
                    );
                }
                if m == "op_returned" {
                    return json_resp_range(
                        200,
                        json!([{"review_id": REVIEW_ID, "reviewer_id": null, "state_code": -1, "json": {"a": 1}, "created_at": "t", "modified_at": "t"}]),
                        Some("0-0/1"),
                    );
                }
                let off = Url::parse(url)
                    .unwrap()
                    .query_pairs()
                    .find(|(k, _)| k == "offset")
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default();
                let rid_rev = if m == "op_reviewer" { ACTOR } else { DATA_ID };
                return if off == "0" {
                    json_resp_range(
                        200,
                        json!([{"review_id": REVIEW_ID, "reviewer_id": rid_rev, "state_code": 1, "json": {"b": 1, "a": 2}, "created_at": "t", "modified_at": "t"}]),
                        Some("0-0/2"),
                    )
                } else {
                    json_resp_range(
                        200,
                        json!([{"review_id": REVIEW_ID, "reviewer_id": rid_rev, "state_code": 0, "json": {"a": 2, "b": 1}, "created_at": "t", "modified_at": "t"}]),
                        Some("1-1/2"),
                    )
                };
            }
            if m == "mat_missing_ds" {
                return json_resp_range(200, json!([]), Some("*/0"));
            }
            if m == "mat_ds_err" {
                return json_resp(500, json!({"message": "db down"}));
            }
            json_resp_range(
                200,
                json!([{
                    "id": DATA_ID, "version": "01.00.000", "user_id": ACTOR, "state_code": 0,
                    "modified_at": "t", "json": {"processDataSet": {}}
                }]),
                Some("0-0/1"),
            )
        }));
        let tidas = MockTidas(Box::new(|_| Ok(json!({}))));
        let _ = tidas.run_with_stdin("tidas", &[], &dir, &env, b"{}");

        // Capabilities ok + error branches
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for m in [
            "auth_401",
            "auth_500",
            "net_err",
            "http_404_arr",
            "http_404_obj",
            "bad_json_200",
            "bad_cap_root",
            "bad_cap_roles",
            "bad_cap_caps",
            "bad_cap_types",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_eq!(
                run_rev(
                    &["capabilities", "--json"],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                1,
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "ok".to_string();
        // Missing/invalid supabase env + CLI flag errors + parse_content_range_total without slash + status 0 invalid_response
        let mut bad_url_env = BTreeMap::new();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-url".to_string(),
        );
        assert_ne!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &bad_url_env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(parse_content_range_total(Some("noslash")), None);
        assert_eq!(
            ReviewReadServiceError::invalid_response(0)
                .diagnostic
                .http_status,
            None
        );
        assert_eq!(
            ServiceDiagnostic {
                http_status: None,
                service_code: None,
                message: None,
            }
            .to_json(),
            json!({})
        );
        for bad_cli in [
            vec!["package", "--json"],
            vec!["package", "--id", REVIEW_ID, "--json"],
            vec!["materials", "--json"],
            vec!["materials", "--id", REVIEW_ID, "--output", " ", "--json"],
            vec!["list", "--role", " ", "--json"],
            vec!["get", "--json"],
            vec!["get", "--id", REVIEW_ID, "--output", " ", "--json"],
            vec![
                "list",
                "--role",
                "submitter",
                "--cursor",
                "not-base64",
                "--json",
            ],
        ] {
            let is_offline = bad_cli == vec!["package", "--id", REVIEW_ID, "--json"];
            assert_ne!(
                run_rev(&bad_cli, &dir, &env, is_offline, &http, &tidas).exit_code,
                0,
                "{bad_cli:?}"
            );
        }
        assert_ne!(
            run_rev(
                &["materials", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                true,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_ne!(
            run_rev(&["workload", "--json"], &dir, &env, true, &http, &tidas).exit_code,
            0
        );
        // Service 401 on review RPC -> Authentication category
        let http_401 = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            json_resp(
                401,
                json!({"code": "AUTH_REQUIRED", "message": "Authentication required"}),
            )
        }));
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &env,
                false,
                &http_401,
                &tidas
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_rev(
                &["workload", "--json"],
                &dir,
                &env,
                false,
                &http_401,
                &tidas
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_rev(
                &["list", "--role", "review-admin", "--json"],
                &dir,
                &env,
                false,
                &http_401,
                &tidas
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_rev(
                &["get", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http_401,
                &tidas
            )
            .exit_code,
            1
        );
        // Direct opinion_review, review_window & workload_item edge cases
        assert!(opinion_review(&Map::new()).is_none());
        assert!(opinion_review(json!({"id": REVIEW_ID}).as_object().unwrap()).is_none());
        assert!(
            opinion_review(
                json!({"id": REVIEW_ID, "target_table": "processes"})
                    .as_object()
                    .unwrap()
            )
            .is_none()
        );
        assert!(
            opinion_review(
                json!({"id": REVIEW_ID, "target_table": "processes", "data_id": DATA_ID})
                    .as_object()
                    .unwrap()
            )
            .is_none()
        );
        assert!(opinion_review(json!({"id": REVIEW_ID, "target_table": "processes", "data_id": DATA_ID, "data_version": "01.00.000"}).as_object().unwrap()).is_none());
        assert!(opinion_review(json!({"id": REVIEW_ID, "target_table": "processes", "data_id": DATA_ID, "data_version": "01.00.000", "state_code": 1}).as_object().unwrap()).is_none());
        assert!(opinion_review(json!({"id": REVIEW_ID, "target_table": "processes", "data_id": DATA_ID, "data_version": "01.00.000", "state_code": 1, "opinion_scope": "admin", "submitted_revision_checksum": "bad"}).as_object().unwrap()).is_none());
        assert!(opinion_review(json!({"id": "bad", "target_table": "processes", "data_id": DATA_ID, "data_version": "01.00.000", "state_code": 1, "opinion_scope": "admin", "submitted_revision_checksum": null}).as_object().unwrap()).is_none());
        assert!(opinion_review(json!({"id": REVIEW_ID, "target_table": "processes", "data_id": null, "data_version": null, "state_code": 1, "opinion_scope": "admin", "submitted_revision_checksum": null, "json": {"data": {"id": DATA_ID, "version": "01.00.000"}}}).as_object().unwrap()).is_some());
        assert_eq!(review_window(&json!([]), 200, 1, 10).unwrap().1, None);
        assert!(review_window(&json!([{"id": REVIEW_ID}]), 200, 0, 10).is_err());
        assert!(workload_item(&json!(1), 200).is_err());

        // Package ok + error branches
        assert_eq!(
            run_rev(
                &["package", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for m in [
            "items_empty",
            "pkg_bad_arr",
            "pkg_bad_item",
            "pkg_bad_fields",
            "pkg_no_count_small",
            "pkg_no_count_100",
            "pkg_drift",
            "pkg_empty_short",
            "net_err",
        ] {
            *mode.lock().unwrap() = m.to_string();
            let r = run_rev(
                &["package", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas,
            );
            assert_eq!(
                r.exit_code,
                if m == "pkg_no_count_small" { 0 } else { 1 },
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "ok".to_string();
        // Package reference RPC error after root read succeeds
        let pkg_ref_err_http = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            if url.contains("qry_review_get_items") {
                return json_resp_range(200, json!([{"id": REVIEW_ID}]), Some("0-0/1"));
            }
            json_resp(500, json!({"message": "ref err"}))
        }));
        assert_eq!(
            run_rev(
                &["package", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &pkg_ref_err_http,
                &tidas
            )
            .exit_code,
            1
        );

        // Workload ok + error branches
        let wl = run_rev(
            &[
                "workload",
                "--role",
                "review-member",
                "--limit",
                "1",
                "--json",
            ],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(wl.exit_code, 1); // 2 rows > limit 1 -> invalid_response
        let wl2 = run_rev(
            &[
                "workload",
                "--role",
                "review-member",
                "--limit",
                "2",
                "--json",
            ],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(wl2.exit_code, 0);
        assert!(wl2.stdout.contains("\"display_name\":\"-\""));
        for m in [
            "wl_bad_row",
            "wl_bad_role",
            "wl_bad_cnt",
            "wl_bad_rev",
            "wl_empty",
            "wl_bad_total",
            "wl_bad_shape",
        ] {
            *mode.lock().unwrap() = m.to_string();
            let r = run_rev(&["workload", "--json"], &dir, &env, false, &http, &tidas);
            assert_eq!(r.exit_code, if m == "wl_empty" { 0 } else { 1 }, "m={m}");
        }
        *mode.lock().unwrap() = "ok".to_string();

        // List (queues + roles + target + cursor + output + output failure)
        let q1 = run_rev(
            &["list", "--role", "review-admin", "--limit", "1", "--json"],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(q1.exit_code, 0);
        let cur = serde_json::from_str::<Value>(&q1.stdout).unwrap()["completeness"]["nextCursor"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            run_rev(
                &[
                    "list",
                    "--role",
                    "review-admin",
                    "--limit",
                    "1",
                    "--cursor",
                    &cur,
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &[
                    "list", "--role", "reviewer", "--queue", "pending", "--limit", "1", "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        *mode.lock().unwrap() = "q_no_id".to_string();
        assert_eq!(
            run_rev(
                &["list", "--role", "reviewer", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *mode.lock().unwrap() = "ok".to_string();
        let q_bad_win = FnHttp(Box::new(|_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            json_resp(200, json!({}))
        }));
        assert_eq!(
            run_rev(
                &["list", "--role", "reviewer", "--json"],
                &dir,
                &env,
                false,
                &q_bad_win,
                &tidas
            )
            .exit_code,
            1
        );

        let out_file = dir.join("list-out.json");
        assert_eq!(
            run_rev(
                &[
                    "list",
                    "--role",
                    "submitter",
                    "--target",
                    &format!("process:{DATA_ID}:01.00.000"),
                    "--state",
                    "1",
                    "--limit",
                    "1",
                    "--output",
                    out_file.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &["list", "--role", "reviewer", "--state", "1", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &["list", "--role", "review-admin", "--state", "1", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        // Output unavailable -> partial
        let out_dir = dir.join("out-dir");
        fs::create_dir_all(&out_dir).unwrap();
        assert_eq!(
            run_rev(
                &[
                    "list",
                    "--role",
                    "submitter",
                    "--output",
                    out_dir.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );

        // Get + not found + invalid responses
        assert_eq!(
            run_rev(
                &["get", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for m in [
            "items_empty",
            "items_bad_arr",
            "items_bad_row",
            "items_no_id",
            "items_wrong_id",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_eq!(
                run_rev(
                    &["get", "--id", REVIEW_ID, "--json"],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                1,
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "ok".to_string();

        // Opinions (admin, reviewer, returned, target lookup, errors)
        assert_eq!(
            run_rev(
                &["opinions", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &[
                    "opinions",
                    "--type",
                    "process",
                    "--data-id",
                    DATA_ID,
                    "--data-version",
                    "01.00.000",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for (m, ok) in [
            ("op_returned", true),
            ("op_reviewer", true),
            ("items_no_op_scope", false),
            ("items_bad_facts", false),
            ("items_bad_target", false),
            ("op_bad_page", false),
            ("op_short_page", false),
            ("op_bad_entry", false),
            ("op_bad_reviewer", false),
        ] {
            *mode.lock().unwrap() = m.to_string();
            let args = if m == "items_bad_target" {
                vec![
                    "opinions",
                    "--type",
                    "process",
                    "--data-id",
                    DATA_ID,
                    "--data-version",
                    "01.00.000",
                    "--json",
                ]
            } else {
                vec!["opinions", "--id", REVIEW_ID, "--json"]
            };
            assert_eq!(
                run_rev(&args, &dir, &env, false, &http, &tidas).exit_code,
                if ok { 0 } else { 1 },
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "ok".to_string();
        // Opinions comment RPC failure
        let op_rpc_err = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            if url.contains("qry_review_get_items") {
                return json_resp_range(
                    200,
                    json!([{
                        "id": REVIEW_ID, "data_id": DATA_ID, "data_version": "01.00.000",
                        "target_table": "processes", "submitted_revision_checksum": null,
                        "state_code": 1, "opinion_scope": "admin",
                        "json": {"data": {"table": "processes", "id": DATA_ID, "version": "01.00.000"}}
                    }]),
                    Some("0-0/1"),
                );
            }
            json_resp(500, json!({"message": "op err"}))
        }));
        assert_eq!(
            run_rev(
                &["opinions", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &op_rpc_err,
                &tidas
            )
            .exit_code,
            1
        );

        // Materials ok (with & without --output) + errors
        assert_eq!(
            run_rev(
                &["materials", "--id", REVIEW_ID, "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        let mat_out = dir.join("mat.json");
        assert_eq!(
            run_rev(
                &[
                    "materials",
                    "--id",
                    REVIEW_ID,
                    "--output",
                    mat_out.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &[
                    "materials",
                    "--id",
                    REVIEW_ID,
                    "--output",
                    out_dir.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        for m in [
            "items_empty",
            "mat_bad_type",
            "mat_latest",
            "mat_missing_ds",
            "mat_ds_err",
            "net_err",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_ne!(
                run_rev(
                    &["materials", "--id", REVIEW_ID, "--json"],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                0,
                "m={m}"
            );
        }
        // Materials malformed review.json / json.data / id / version
        for row_json in [
            json!({"id": REVIEW_ID}),
            json!({"id": REVIEW_ID, "json": {}}),
            json!({"id": REVIEW_ID, "json": {"data": {"table": "processes"}}}),
            json!({"id": REVIEW_ID, "json": {"data": {"table": "processes", "id": DATA_ID}}}),
        ] {
            let rj = row_json.clone();
            let bad_mat_http = FnHttp(Box::new(move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                    );
                }
                json_resp_range(200, json!([rj]), Some("0-0/1"))
            }));
            assert_ne!(
                run_rev(
                    &["materials", "--id", REVIEW_ID, "--json"],
                    &dir,
                    &env,
                    false,
                    &bad_mat_http,
                    &tidas
                )
                .exit_code,
                0
            );
        }

        // OAuth refresh on 401 for safe read RPC
        let mut oauth_env = env.clone();
        oauth_env.insert("TIANGONG_LCA_AUTH_MODE".to_string(), "oauth".to_string());
        oauth_env.insert(
            "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
            ACTOR.to_string(),
        );
        let sess_file = dir.join("sess.json");
        oauth_env.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            sess_file.to_string_lossy().into_owned(),
        );
        let (o_fp, c_fp) = crate::supabase_http::runtime_fingerprints(
            &require_supabase_rest_runtime(&oauth_env, &dir).unwrap(),
        );
        crate::supabase_http::write_cached_session(
            &sess_file,
            &crate::supabase_http::CachedSession {
                supabase_url: ORIGIN.to_string(),
                publishable_key_fingerprint: o_fp,
                auth_binding_fingerprint: c_fp,
                user_email: "u@e.co".to_string(),
                access_token: "tok-old".to_string(),
                refresh_token: "rt-1".to_string(),
                expires_at: Some(4_102_444_800),
                granted_scopes: vec!["openid".to_string()],
                updated_at_utc: "2026-01-01T00:00:00.000Z".to_string(),
            },
        )
        .unwrap();
        let refresh_mode = std::sync::Arc::new(Mutex::new("ok".to_string()));
        let rm = refresh_mode.clone();
        let refresh_http = FnHttp(Box::new(move |_, url, headers, _| {
            let m = rm.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                if m == "user_401" {
                    return json_resp(401, json!({"message": "expired"}));
                }
                if m == "user_500" {
                    return json_resp(500, json!({"message": "down"}));
                }
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            if url.contains("/oauth/userinfo") {
                return json_resp(200, json!({"sub": ACTOR, "email": "u@e.co"}));
            }
            if url.contains("/oauth/token") {
                if m == "refresh_fail" {
                    return Err(AppError::cli("NET", "net", 1));
                }
                return json_resp(
                    200,
                    json!({"access_token": "tok-new", "refresh_token": "rt-2", "expires_in": 3600, "token_type": "bearer"}),
                );
            }
            let auth = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            if auth == "Bearer tok-old" {
                return json_resp(401, json!({"code": "PGRST301", "message": "JWT expired"}));
            }
            json_resp(200, json!({"roles": [], "capabilities": {}}))
        }));
        // Cover establish_review_session fetch_current_user 401 & 500
        *refresh_mode.lock().unwrap() = "user_401".to_string();
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &oauth_env,
                false,
                &refresh_http,
                &tidas
            )
            .exit_code,
            1
        );
        *refresh_mode.lock().unwrap() = "user_500".to_string();
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &oauth_env,
                false,
                &refresh_http,
                &tidas
            )
            .exit_code,
            1
        );
        // Cover OAuth refresh failure inside call_checked_api_rpc
        *refresh_mode.lock().unwrap() = "refresh_fail".to_string();
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &oauth_env,
                false,
                &refresh_http,
                &tidas
            )
            .exit_code,
            1
        );
        // Cover successful OAuth refresh + retry
        *refresh_mode.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_rev(
                &["capabilities", "--json"],
                &dir,
                &oauth_env,
                false,
                &refresh_http,
                &tidas
            )
            .exit_code,
            0
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_writes_submit_resubmit_comment_draft_save_and_decide() {
        let dir = mk_tmp("writes");
        let env = test_env(&dir);
        let checksum = "a".repeat(64);
        let scope_digest = "b".repeat(64);

        let state = std::sync::Arc::new(Mutex::new("ok".to_string()));
        let st_c = state.clone();
        let chk_c = checksum.clone();
        let sd_c = scope_digest.clone();
        let http = FnHttp(Box::new(move |_method, url, _headers, _body| {
            let m = st_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                if m == "write_user_fail" {
                    return json_resp(500, json!({"message": "user err"}));
                }
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            if url.contains("qry_review_get_items") {
                if m == "rev_missing" {
                    return json_resp_range(200, json!([]), Some("*/0"));
                }
                if m == "rev_svc_err" {
                    return json_resp(403, json!({"code": "42501", "message": ROUTE_DENIED}));
                }
                if m == "rev_bad_json" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "state_code": -1}]),
                        Some("0-0/1"),
                    );
                }
                if m == "rev_bad_data" {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "state_code": -1, "json": {}}]),
                        Some("0-0/1"),
                    );
                }
                let sc = if m == "rev_rejected" || m == "rev_wrong_target" {
                    -1
                } else if m == "rev_state_0" {
                    0
                } else {
                    1
                };
                let tbl = if m == "rev_model" {
                    "lifecyclemodels"
                } else {
                    "processes"
                };
                let rid_data = if m == "rev_wrong_target" {
                    ACTOR
                } else {
                    DATA_ID
                };
                let mut row = json!({
                    "id": REVIEW_ID, "state_code": sc,
                    "submitted_revision_checksum": if m == "rev_bad_chk" { "c".repeat(64) } else { chk_c.clone() },
                    "json": {"data": {"table": tbl, "id": rid_data, "version": "01.00.000"}}
                });
                if m != "rev_no_target_table" {
                    row["target_table"] = json!(tbl);
                }
                return json_resp_range(200, json!([row]), Some("0-0/1"));
            }
            if url.contains("/rest/v1/processes") {
                if m == "ds_missing" {
                    return json_resp_range(200, json!([]), Some("*/0"));
                }
                if m == "ds_err" {
                    return json_resp(500, json!({"message": "ds err"}));
                }
                return json_resp_range(
                    200,
                    json!([{
                        "id": DATA_ID, "version": "01.00.000", "user_id": ACTOR, "state_code": 0, "json": {"processDataSet": {}}
                    }]),
                    Some("0-0/1"),
                );
            }
            if url.contains("qry_review_submit_scope") {
                if m == "scope_net" {
                    return Err(AppError::cli("NET", "net", 1));
                }
                if m == "scope_err_authz" {
                    return json_resp(403, json!({"code": "42501", "message": ROUTE_DENIED}));
                }
                if m == "scope_err_authn" {
                    return json_resp(
                        401,
                        json!({"code": "AUTH_REQUIRED", "message": "Authentication required"}),
                    );
                }
                if m == "scope_err_conflict" {
                    return json_resp(
                        409,
                        json!({"code": "DATA_UNDER_REVIEW", "message": "An active Root Review already exists"}),
                    );
                }
                if m == "scope_err_svc" {
                    return json_resp(500, json!({"code": "50000"}));
                }
                if m == "scope_bad_data" {
                    return json_resp(200, json!({"ok": true, "data": 1}));
                }
                if m == "scope_bad_mode" {
                    return json_resp(
                        200,
                        json!({"ok": true, "data": {"submissionMode": "weird", "scopeDigest": sd_c, "targets": []}}),
                    );
                }
                if m == "scope_bad_digest" {
                    return json_resp(
                        200,
                        json!({"ok": true, "data": {"submissionMode": "root", "scopeDigest": "bad", "targets": []}}),
                    );
                }
                if m == "scope_empty_targets" {
                    return json_resp(
                        200,
                        json!({"ok": true, "data": {"submissionMode": "root", "scopeDigest": sd_c, "targets": []}}),
                    );
                }
                if m == "scope_bad_target" {
                    return json_resp(
                        200,
                        json!({"ok": true, "data": {"submissionMode": "root", "scopeDigest": sd_c, "targets": [1]}}),
                    );
                }
                if m == "scope_bad_target_fields" {
                    return json_resp(
                        200,
                        json!({"ok": true, "data": {"submissionMode": "root", "scopeDigest": sd_c, "targets": [{}]}}),
                    );
                }
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "data": {
                            "submissionMode": "root",
                            "scopeDigest": sd_c,
                            "targets": [
                                {"table": "processes", "id": DATA_ID, "version": "01.00.000", "is_root": true, "previous_state_code": 0, "proposed_state_code": 20, "owner_match": true},
                                {"table": "flows", "id": ACTOR, "version": "01.00.000", "is_root": false, "previous_state_code": 100, "proposed_state_code": 100, "owner_match": true}
                            ]
                        }
                    }),
                );
            }
            if url.contains("qry_review_submit_receipt") {
                if m == "recover_ok" {
                    return json_resp(200, json!(REVIEW_ID));
                }
                return json_resp(200, Value::Null);
            }
            if m == "disp_net" {
                return Err(AppError::cli("NET", "net", 1));
            }
            if m == "disp_bad_ack" {
                return json_resp(200, json!({}));
            }
            if m == "disp_contra" {
                return json_resp(500, json!({"ok": true}));
            }
            if m == "disp_bad_decide" {
                return json_resp(200, json!({"ok": true, "results": []}));
            }
            if m == "disp_unproven" {
                return json_resp(500, json!({"ok": false, "code": "WEIRD"}));
            }
            if m == "disp_oauth_deny" {
                return json_resp(403, json!({"code": "42501", "message": ROUTE_DENIED}));
            }
            if m == "disp_sub_oauth_deny" {
                return json_resp(
                    403,
                    json!({"ok": false, "code": "42501", "message": ROUTE_DENIED}),
                );
            }
            if m == "disp_comment_reject" {
                return json_resp(409, json!({"ok": false, "code": "REVIEW_NOT_FOUND"}));
            }
            if m == "disp_decide_no_msg_status" {
                return json_resp(
                    200,
                    json!({"ok": false, "results": [{"reviewId": REVIEW_ID, "ok": false, "code": "REVIEW_NOT_FOUND"}]}),
                );
            }
            if m == "disp_decide_item_reject" {
                return json_resp(
                    200,
                    json!({"ok": false, "results": [{"reviewId": REVIEW_ID, "ok": false, "status": 403, "code": "42501", "message": ROUTE_DENIED}]}),
                );
            }
            if m == "disp_scope_drift" {
                return json_resp(
                    409,
                    json!({"ok": false, "code": "REVIEW_SCOPE_DRIFT", "message": "Related review submission scope does not match the authorized scope", "details": {"actual": 1}}),
                );
            }
            if m == "disp_bad_sub_data" {
                return json_resp(200, json!({"ok": true, "data": 1}));
            }
            if m == "disp_bad_sub_rid" {
                return json_resp(200, json!({"ok": true, "data": {"reviewId": "bad"}}));
            }
            if m == "disp_sub_minimal" {
                return json_resp(200, json!({"ok": true, "data": {"reviewId": REVIEW_ID}}));
            }
            if url.contains("app_dataset_submit_review") {
                return json_resp(
                    200,
                    json!({"ok": true, "data": {"reviewId": REVIEW_ID, "submissionMode": "root", "affectedDatasets": []}}),
                );
            }
            if url.contains("app_review_batch_decision") {
                return json_resp(
                    200,
                    json!({"ok": true, "results": [{"reviewId": REVIEW_ID, "ok": true}]}),
                );
            }
            json_resp(200, json!({"ok": true}))
        }));

        let tidas_mode = std::sync::Arc::new(Mutex::new("ok".to_string()));
        let tm_c = tidas_mode.clone();
        let tidas = MockTidas(Box::new(move |_| {
            let m = tm_c.lock().unwrap().clone();
            if m == "err" {
                return Err(AppError::cli("T", "t", 1));
            }
            if m == "no_results" {
                return Ok(
                    json!({"protocol": "document-analysis.v1", "operation": "validate_schema"}),
                );
            }
            if m == "short_results" {
                return Ok(
                    json!({"protocol": "document-analysis.v1", "operation": "validate_schema", "results": [{"ok": true}]}),
                );
            }
            if m == "fail_proc" {
                return Ok(json!({
                    "protocol": "document-analysis.v1", "operation": "validate_schema",
                    "results": [
                        {"ok": false, "issues": [
                            {},
                            {"path": ["other"]},
                            {"path": ["processDataSet", "modellingAndValidation"], "params": {"jsonSchemaKeyword": "required"}},
                            {"path": ["processDataSet", "modellingAndValidation", "validation"]}
                        ]},
                        {"ok": true, "issues": []}
                    ]
                }));
            }
            if m == "fail_both" {
                return Ok(json!({
                    "protocol": "document-analysis.v1", "operation": "validate_schema",
                    "results": [
                        {"ok": false, "issues": [{"path": ["processDataSet", "modellingAndValidation"], "params": {"jsonSchemaKeyword": "type"}}]},
                        {"ok": false, "issues": [{"path": ["lifeCycleModelDataSet", "modellingAndValidation"], "params": {"jsonSchemaKeyword": "type"}}]}
                    ]
                }));
            }
            Ok(
                json!({"protocol": "document-analysis.v1", "operation": "validate_schema", "results": [{"ok": true, "issues": []}, {"ok": true, "issues": []}]}),
            )
        }));

        let write_req = |name: &str, v: Value| -> PathBuf {
            let p = dir.join(name);
            fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
            p
        };

        let base_submit = json!({
            "requestId": "req-sub-1",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]
        });
        // Input validation errors across submit/resubmit/comment/draft save/decide
        assert_eq!(
            run_rev(&["submit", "--json"], &dir, &env, false, &http, &tidas).exit_code,
            2
        );
        assert_eq!(
            run_rev(
                &["submit", "--input", "/nonexistent/review.json", "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        for (act, req) in [
            (vec!["submit"], json!({})),
            (vec!["submit"], json!({"requestId": "r"})),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "extra": 1}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [1]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [], "includeRelated": false}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000", "x": 1}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "unitgroup", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": "bad", "version": "01.00.000"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeDigest": "bad"}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": []}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": [1]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": [{"x": 1}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": [{"type": "bad", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": [{"type": "process", "table": "flows", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}], "expectedScopeTargets": [{"table": "processes", "id": "bad", "version": "01.00.000"}]}),
            ),
            (
                vec!["submit"],
                json!({"requestId": "r", "expectedActor": DATA_ID, "expectedEnvironment": ORIGIN, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["resubmit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "expectedState": -1, "changeSummary": "s", "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["resubmit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": -1, "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["resubmit"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 0, "changeSummary": "s", "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]}),
            ),
            (
                vec!["comment"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "expectedState": 1, "json": {}}),
            ),
            (
                vec!["comment"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "json": 1}),
            ),
            (
                vec!["comment"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "json": {}}),
            ),
            (
                vec!["draft", "save"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 0, "expectedCommentState": 0, "expectedRevisionChecksum": checksum, "json": {}}),
            ),
            (
                vec!["draft", "save"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "expectedCommentState": 1, "expectedRevisionChecksum": checksum, "json": {}}),
            ),
            (
                vec!["draft", "save"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "expectedCommentState": 0, "expectedRevisionChecksum": "bad", "json": {}}),
            ),
            (
                vec!["draft", "save"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "expectedCommentState": 0, "expectedRevisionChecksum": checksum, "json": {"modellingAndValidation": 42}}),
            ),
            (
                vec!["decide"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "decision": "reject", "reason": "  "}),
            ),
            (
                vec!["decide"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "decision": "approve", "reason": "no"}),
            ),
            (
                vec!["decide"],
                json!({"requestId": "r", "expectedActor": ACTOR, "expectedEnvironment": ORIGIN, "reviewId": REVIEW_ID, "expectedState": 1, "decision": "maybe"}),
            ),
        ] {
            let p = write_req("bad.json", req);
            let mut a = act.clone();
            a.extend(["--input", p.to_str().unwrap(), "--json"]);
            assert_ne!(
                run_rev(&a, &dir, &env, false, &http, &tidas).exit_code,
                0,
                "act={act:?}"
            );
        }
        // Offline, invalid env, auth/user failure (2nd /auth/v1/user call fails), empty --output
        let p_sub_chk = write_req("sub-chk.json", base_submit.clone());
        assert_eq!(
            run_rev(
                &[
                    "submit",
                    "--input",
                    p_sub_chk.to_str().unwrap(),
                    "--output",
                    " ",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_chk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                true,
                &http,
                &tidas
            )
            .exit_code,
            69
        );
        let mut bad_url_env = BTreeMap::new();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "not-a-url".to_string(),
        );
        assert_ne!(
            run_rev(
                &["submit", "--input", p_sub_chk.to_str().unwrap(), "--json"],
                &dir,
                &bad_url_env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        *state.lock().unwrap() = "write_user_fail".to_string();
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_chk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "ok".to_string();
        let user_calls = std::sync::Arc::new(Mutex::new(0usize));
        let uc = user_calls.clone();
        let fail_2nd_user = FnHttp(Box::new(move |_, _url, _, _| {
            let mut g = uc.lock().unwrap();
            *g += 1;
            if *g == 1 {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            json_resp(500, json!({"message": "user err"}))
        }));
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_chk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &fail_2nd_user,
                &tidas
            )
            .exit_code,
            1
        );
        // Direct execute_review_write with OAuth session missing user_id on fetch_current_user
        let bad_res_err = parse_preview_scope(false, &json!({"ok": false}), 0);
        assert!(bad_res_err.is_err());

        // Submit dry-run ok + drift (digest, missing target, not-in-actual target, proposed mismatch, extra target)
        let p_sub = write_req("sub.json", base_submit.clone());
        let p_out = dir.join("sub-out.json");
        assert_eq!(
            run_rev(
                &[
                    "submit",
                    "--input",
                    p_sub.to_str().unwrap(),
                    "--dry-run",
                    "--output",
                    p_out.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &[
                    "submit",
                    "--input",
                    p_sub.to_str().unwrap(),
                    "--dry-run",
                    "--output",
                    p_sub.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        for drift in [
            json!({"expectedScopeDigest": "f".repeat(64)}),
            json!({"expectedScopeTargets": [{"type": "flow", "id": ACTOR, "version": "01.00.000"}]}),
            json!({"expectedScopeTargets": [{"table": "flows", "id": REVIEW_ID, "version": "01.00.000"}]}),
            json!({"expectedScopeTargets": [{"table": "processes", "id": DATA_ID, "version": "01.00.000", "proposedStateCode": 99}]}),
            json!({"expectedScopeTargets": [{"table": "flows", "id": ACTOR, "version": "01.00.000", "proposedStateCode": 100}]}),
        ] {
            let mut v = base_submit.clone();
            for (k, val) in drift.as_object().unwrap() {
                v.as_object_mut().unwrap().insert(k.clone(), val.clone());
            }
            let pd = write_req("drift.json", v);
            assert_eq!(
                run_rev(
                    &[
                        "submit",
                        "--input",
                        pd.to_str().unwrap(),
                        "--dry-run",
                        "--json"
                    ],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                1
            );
        }
        // Scope preview errors + ds_missing + ds_err
        for m in [
            "ds_missing",
            "ds_err",
            "scope_net",
            "scope_err_authz",
            "scope_err_authn",
            "scope_err_conflict",
            "scope_err_svc",
            "scope_bad_data",
            "scope_bad_mode",
            "scope_bad_digest",
            "scope_empty_targets",
            "scope_bad_target",
            "scope_bad_target_fields",
        ] {
            *state.lock().unwrap() = m.to_string();
            assert_eq!(
                run_rev(
                    &[
                        "submit",
                        "--input",
                        p_sub.to_str().unwrap(),
                        "--dry-run",
                        "--json"
                    ],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                1,
                "m={m}"
            );
        }
        *state.lock().unwrap() = "ok".to_string();

        // Live submit (and dry-run with matching expectedScopeTargets covering has_scope_drift false + prev>=20 skip) + idempotent replay + conflict
        let mut sub_with_targets = base_submit.clone();
        sub_with_targets
            .as_object_mut()
            .unwrap()
            .insert("expectedScopeDigest".to_string(), json!(scope_digest));
        sub_with_targets.as_object_mut().unwrap().insert("expectedScopeTargets".to_string(), json!([{"type": "process", "id": DATA_ID, "version": "01.00.000", "proposedStateCode": 20}]));
        let p_sub_live = write_req("sub-live.json", sub_with_targets.clone());
        assert_eq!(
            run_rev(
                &[
                    "submit",
                    "--input",
                    p_sub_live.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_live.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        // Submit minimal receipt (no submissionMode/affectedDatasets) + submit OAuth denial
        let mut sub_min = base_submit.clone();
        sub_min["requestId"] = json!("req-sub-min");
        let p_sub_min = write_req("sub-min.json", sub_min);
        *state.lock().unwrap() = "disp_sub_minimal".to_string();
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_min.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        let mut sub_oauth = base_submit.clone();
        sub_oauth["requestId"] = json!("req-sub-oauth");
        let p_sub_oauth = write_req("sub-oauth.json", sub_oauth);
        *state.lock().unwrap() = "disp_sub_oauth_deny".to_string();
        assert_eq!(
            run_rev(
                &["submit", "--input", p_sub_oauth.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "ok".to_string();
        let replay = run_rev(
            &["submit", "--input", p_sub_live.to_str().unwrap(), "--json"],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(replay.exit_code, 0);
        assert!(replay.stdout.contains("original_result_returned"));
        let mut conflict_sub = sub_with_targets.clone();
        conflict_sub
            .as_object_mut()
            .unwrap()
            .insert("includeRelated".to_string(), json!(true));
        let p_conf = write_req("sub-conf.json", conflict_sub);
        assert_eq!(
            run_rev(
                &["submit", "--input", p_conf.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );

        // Live submit unknown + receipt recovery + non-recoverable unknown
        let mut sub_unk = base_submit.clone();
        sub_unk["requestId"] = json!("req-sub-unk");
        let p_unk = write_req("sub-unk.json", sub_unk);
        *state.lock().unwrap() = "disp_net".to_string();
        assert_eq!(
            run_rev(
                &["submit", "--input", p_unk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_rev(
                &["submit", "--input", p_unk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "recover_ok".to_string();
        let rec = run_rev(
            &["submit", "--input", p_unk.to_str().unwrap(), "--json"],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(rec.exit_code, 0);
        assert!(rec.stdout.contains("review_submission_recovered"));

        // Submit scope drift rejection + bad sub data/rid
        for (idx, m) in ["disp_scope_drift", "disp_bad_sub_data", "disp_bad_sub_rid"]
            .iter()
            .enumerate()
        {
            let mut s = base_submit.clone();
            s["requestId"] = json!(format!("req-sub-e-{idx}"));
            let ps = write_req("sub-e.json", s);
            *state.lock().unwrap() = (*m).to_string();
            assert_eq!(
                run_rev(
                    &["submit", "--input", ps.to_str().unwrap(), "--json"],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                1,
                "m={m}"
            );
            if *m == "disp_scope_drift" {
                // Replaying rejected record returns service_rejected without dispatch
                assert!(
                    run_rev(
                        &["submit", "--input", ps.to_str().unwrap(), "--json"],
                        &dir,
                        &env,
                        false,
                        &http,
                        &tidas
                    )
                    .stdout
                    .contains("service_rejected")
                );
            }
        }
        *state.lock().unwrap() = "ok".to_string();

        // Resubmit dry-run + wrong target + missing/wrong state
        let resub = json!({
            "requestId": "req-resub-1",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": -1,
            "changeSummary": "updated",
            "targets": [{"type": "process", "id": DATA_ID, "version": "01.00.000"}]
        });
        let p_resub = write_req("resub.json", resub);
        *state.lock().unwrap() = "rev_rejected".to_string();
        assert_eq!(
            run_rev(
                &[
                    "resubmit",
                    "--input",
                    p_resub.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for m in [
            "rev_missing",
            "rev_state_0",
            "rev_wrong_target",
            "rev_bad_json",
            "rev_bad_data",
            "rev_svc_err",
        ] {
            *state.lock().unwrap() = m.to_string();
            assert_ne!(
                run_rev(
                    &["resubmit", "--input", p_resub.to_str().unwrap(), "--json"],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                0,
                "m={m}"
            );
        }
        *state.lock().unwrap() = "ok".to_string();
        // Comment without optional expectedCommentState/expectedRevisionChecksum + rev_no_target_table fallback + comment service rejection + stuck dispatched non-submission journal
        let comm_min = json!({
            "requestId": "req-comm-min",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": 1,
            "json": {}
        });
        let p_cmin = write_req("comm-min.json", comm_min.clone());
        *state.lock().unwrap() = "rev_no_target_table".to_string();
        assert_eq!(
            run_rev(
                &[
                    "comment",
                    "--input",
                    p_cmin.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        *state.lock().unwrap() = "disp_comment_reject".to_string();
        let r_crej = run_rev(
            &["comment", "--input", p_cmin.to_str().unwrap(), "--json"],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(r_crej.exit_code, 1);
        assert!(r_crej.stdout.contains("REVIEW_NOT_FOUND"));
        let mut comm_unk = comm_min.clone();
        comm_unk["requestId"] = json!("req-comm-unk");
        let p_cunk = write_req("comm-unk.json", comm_unk);
        *state.lock().unwrap() = "disp_net".to_string();
        assert_eq!(
            run_rev(
                &["comment", "--input", p_cunk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_rev(
                &["comment", "--input", p_cunk.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );

        // Draft save + metadata check branches + comment
        let draft_req = json!({
            "requestId": "req-draft-1",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": 1,
            "expectedCommentState": 0,
            "expectedRevisionChecksum": checksum,
            "json": {"modellingAndValidation": {"validation": {"review": [null, "undefined", " ", {}, []]}}}
        });
        let p_draft = write_req("draft.json", draft_req.clone());
        assert_eq!(
            run_rev(
                &[
                    "draft",
                    "save",
                    "--input",
                    p_draft.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_rev(
                &[
                    "draft",
                    "save",
                    "--input",
                    p_draft.to_str().unwrap(),
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        // Draft save with non-empty cleaned metadata + per-table failure + tidas error paths
        let draft_meta = json!({
            "requestId": "req-draft-2",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": 1,
            "expectedCommentState": 0,
            "expectedRevisionChecksum": checksum,
            "json": {"modellingAndValidation": {"validation": {"review": [{"@type": "x"}]}}}
        });
        let p_dm = write_req("draft-m.json", draft_meta);
        *tidas_mode.lock().unwrap() = "fail_proc".to_string();
        assert_eq!(
            run_rev(
                &[
                    "draft",
                    "save",
                    "--input",
                    p_dm.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            2
        );
        *state.lock().unwrap() = "rev_model".to_string();
        assert_eq!(
            run_rev(
                &[
                    "draft",
                    "save",
                    "--input",
                    p_dm.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );
        for tm in ["fail_both", "err", "no_results", "short_results"] {
            *tidas_mode.lock().unwrap() = tm.to_string();
            assert_eq!(
                run_rev(
                    &[
                        "draft",
                        "save",
                        "--input",
                        p_dm.to_str().unwrap(),
                        "--dry-run",
                        "--json"
                    ],
                    &dir,
                    &env,
                    false,
                    &http,
                    &tidas
                )
                .exit_code,
                2,
                "tm={tm}"
            );
        }
        *tidas_mode.lock().unwrap() = "ok".to_string();
        *state.lock().unwrap() = "rev_bad_chk".to_string();
        assert_eq!(
            run_rev(
                &[
                    "draft",
                    "save",
                    "--input",
                    p_dm.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            1
        );
        *state.lock().unwrap() = "ok".to_string();

        // Decide approve (no reason) + reject with reason + output unavailable on failed status
        let approve_req = json!({
            "requestId": "req-dec-approve",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": 1,
            "decision": "approve"
        });
        let p_app = write_req("dec-app.json", approve_req);
        assert_eq!(
            run_rev(
                &["decide", "--input", p_app.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas
            )
            .exit_code,
            0
        );

        let decide_req = json!({
            "requestId": "req-dec-1",
            "expectedActor": ACTOR,
            "expectedEnvironment": ORIGIN,
            "reviewId": REVIEW_ID,
            "expectedState": 1,
            "decision": "reject",
            "reason": "needs fixes"
        });
        let p_dec = write_req("dec.json", decide_req.clone());
        let out_dir = dir.join("dec-out-dir");
        fs::create_dir_all(&out_dir).unwrap();
        let r_dec = run_rev(
            &[
                "decide",
                "--input",
                p_dec.to_str().unwrap(),
                "--output",
                out_dir.to_str().unwrap(),
                "--json",
            ],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(r_dec.exit_code, 1);
        assert!(r_dec.stdout.contains("OUTPUT_UNAVAILABLE"));
        // Output unavailable when status is already "failed"
        let mut fail_out_dec = decide_req.clone();
        fail_out_dec["requestId"] = json!("req-dec-fail-out");
        let p_fod = write_req("dec-fod.json", fail_out_dec);
        *state.lock().unwrap() = "disp_decide_no_msg_status".to_string();
        let r_fod = run_rev(
            &[
                "decide",
                "--input",
                p_fod.to_str().unwrap(),
                "--output",
                out_dir.to_str().unwrap(),
                "--json",
            ],
            &dir,
            &env,
            false,
            &http,
            &tidas,
        );
        assert_eq!(r_fod.exit_code, 1);
        assert!(r_fod.stdout.contains("OUTPUT_UNAVAILABLE"));
        *state.lock().unwrap() = "ok".to_string();

        for (idx, m) in [
            "disp_oauth_deny",
            "disp_decide_item_reject",
            "disp_decide_no_msg_status",
            "disp_bad_ack",
            "disp_contra",
            "disp_bad_decide",
            "disp_unproven",
        ]
        .iter()
        .enumerate()
        {
            let mut d = decide_req.clone();
            d["requestId"] = json!(format!("req-dec-m-{idx}"));
            let pd = write_req("dec-m.json", d);
            *state.lock().unwrap() = (*m).to_string();
            let r = run_rev(
                &["decide", "--input", pd.to_str().unwrap(), "--json"],
                &dir,
                &env,
                false,
                &http,
                &tidas,
            );
            assert_eq!(r.exit_code, 1, "m={m}");
            if matches!(*m, "disp_oauth_deny" | "disp_decide_item_reject") {
                assert!(
                    r.stdout.contains("TianGong Web UI"),
                    "m={m} out={}",
                    r.stdout
                );
            }
        }

        // Cover corrupt existing journal (store.read error), bad result in journal, initial store.write error,
        // and post-dispatch journal write failures (both completed->unknown and rejected->JOURNAL_UPDATE_UNAVAILABLE)
        *state.lock().unwrap() = "ok".to_string();
        let bad_jdir = dir.join("bad-journals");
        fs::create_dir_all(&bad_jdir).unwrap();
        let corrupt_id = "req-corrupt-j";
        let key_hex = content_digest(&Value::String(corrupt_id.to_string()));
        fs::write(bad_jdir.join(format!("{key_hex}.json")), "not-json").unwrap();
        let mut c_req = decide_req.clone();
        c_req["requestId"] = json!(corrupt_id);
        let p_cj = write_req("cj.json", c_req);
        let mut stdin0: &[u8] = &[];
        let mut ctx_bad = ReviewCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            journal_dir: Some(bad_jdir.clone()),
            stdin: &mut stdin0,
            http_transport: &http,
            tidas_runner: &tidas,
        };
        assert_ne!(
            run_review_command(
                &s_args(&["decide", "--input", p_cj.to_str().unwrap(), "--json"]),
                &mut ctx_bad
            )
            .exit_code,
            0
        );

        // Corrupt journal result payload (run once so file has 0600 mode, then corrupt result -> command_result_from_value Err)
        let bad_res_id = "req-bad-res-j";
        let bad_res_key = content_digest(&Value::String(bad_res_id.to_string()));
        let mut br_req = decide_req.clone();
        br_req["requestId"] = json!(bad_res_id);
        let p_br = write_req("br.json", br_req.clone());
        assert_eq!(
            run_review_command(
                &s_args(&["decide", "--input", p_br.to_str().unwrap(), "--json"]),
                &mut ctx_bad
            )
            .exit_code,
            0
        );
        let br_file = bad_jdir.join(format!("{bad_res_key}.json"));
        let mut stored: Value =
            serde_json::from_str(&fs::read_to_string(&br_file).unwrap()).unwrap();
        stored["result"] = Value::Null;
        fs::write(&br_file, serde_json::to_string(&stored).unwrap()).unwrap();
        assert_ne!(
            run_review_command(
                &s_args(&["decide", "--input", p_br.to_str().unwrap(), "--json"]),
                &mut ctx_bad
            )
            .exit_code,
            0
        );

        // Journal write failure on initial write (create directory at journal path during preflight!)
        let init_fail_id = "req-init-fail";
        let init_fail_key = content_digest(&Value::String(init_fail_id.to_string()));
        let init_fail_path = bad_jdir.join(format!("{init_fail_key}.json"));
        let ifp_c = init_fail_path.clone();
        let init_saboteur = FnHttp(Box::new(move |_, url, _, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                );
            }
            let _ = fs::create_dir_all(&ifp_c);
            json_resp_range(
                200,
                json!([{"id": REVIEW_ID, "state_code": 1}]),
                Some("0-0/1"),
            )
        }));
        let mut if_req = decide_req.clone();
        if_req["requestId"] = json!(init_fail_id);
        let p_if = write_req("if.json", if_req);
        let mut stdin_if: &[u8] = &[];
        let mut ctx_if = ReviewCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            journal_dir: Some(bad_jdir.clone()),
            stdin: &mut stdin_if,
            http_transport: &init_saboteur,
            tidas_runner: &tidas,
        };
        assert_ne!(
            run_review_command(
                &s_args(&["decide", "--input", p_if.to_str().unwrap(), "--json"]),
                &mut ctx_if
            )
            .exit_code,
            0
        );

        // Post-dispatch journal write failures: replace journal file with a directory during dispatch!
        for (req_id, reject_mode) in [("req-post-ok-jfail", false), ("req-post-rej-jfail", true)] {
            let jfile_key = content_digest(&Value::String(req_id.to_string()));
            let jfile_path = bad_jdir.join(format!("{jfile_key}.json"));
            let jp_c = jfile_path.clone();
            let saboteur_http = FnHttp(Box::new(move |_, url, _, _| {
                if url.contains("/auth/v1/user") {
                    return json_resp(
                        200,
                        json!({"id": ACTOR, "role": "authenticated", "email": "u@e.co"}),
                    );
                }
                if url.contains("qry_review_get_items") {
                    return json_resp_range(
                        200,
                        json!([{"id": REVIEW_ID, "state_code": 1}]),
                        Some("0-0/1"),
                    );
                }
                // Sabotage journal path during dispatch so post-dispatch store.write fails!
                let _ = fs::remove_file(&jp_c);
                let _ = fs::create_dir_all(&jp_c);
                if reject_mode {
                    json_resp(409, json!({"ok": false, "code": "REVIEW_NOT_FOUND"}))
                } else {
                    json_resp(
                        200,
                        json!({"ok": true, "results": [{"reviewId": REVIEW_ID, "ok": true}]}),
                    )
                }
            }));
            let mut sr = decide_req.clone();
            sr["requestId"] = json!(req_id);
            let psr = write_req("sr.json", sr);
            let mut stdin_s: &[u8] = &[];
            let mut ctx_s = ReviewCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: None,
                journal_dir: Some(bad_jdir.clone()),
                stdin: &mut stdin_s,
                http_transport: &saboteur_http,
                tidas_runner: &tidas,
            };
            let out = run_review_command(
                &s_args(&["decide", "--input", psr.to_str().unwrap(), "--json"]),
                &mut ctx_s,
            );
            assert_eq!(out.exit_code, 1);
            if reject_mode {
                assert!(out.stdout.contains("JOURNAL_UPDATE_UNAVAILABLE"));
            } else {
                assert!(out.stdout.contains("outcome_unknown"));
            }
        }

        // Cover default journal_dir (None) and non-object check_draft_metadata_issues_for_root
        assert!(!check_draft_metadata_issues_for_root(
            &[],
            "processDataSet",
            &json!(1)
        ));
        let mut stdin: &[u8] = &[];
        let mut ctx_default = ReviewCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            journal_dir: None,
            stdin: &mut stdin,
            http_transport: &http,
            tidas_runner: &tidas,
        };
        *state.lock().unwrap() = "ok".to_string();
        let mut comm = draft_req.clone();
        comm["requestId"] = json!("req-default-jdir");
        let pc = write_req("comm.json", comm);
        let r_def = run_review_command(
            &s_args(&["comment", "--input", pc.to_str().unwrap(), "--json"]),
            &mut ctx_default,
        );
        assert_eq!(r_def.exit_code, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
