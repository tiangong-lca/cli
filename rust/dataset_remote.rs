use icu_normalizer::ComposingNormalizerBorrowed;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};
use url::Url;

use crate::NextAction;
use crate::dataset_local::list_content_references;
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, ParsedOptions, content_digest,
    format_utc_iso8601, json_f64, next_cursor, optional_text, query_cursor,
    read_command_input_from, require_json_text, require_text, resolve_path, sha256_json,
    shell_argument,
};
use crate::supabase_http::{
    DEFAULT_TIMEOUT_MS, HttpRequestOptions, HttpTransport, SupabaseAuthMode, SupabaseRestRuntime,
    assert_online, build_dataset_read_error, build_supabase_auth_headers, fetch_current_user,
    http_request_text, is_canonical_lowercase_uuid, is_safe_service_code, normalize_payload,
    require_supabase_rest_runtime, resolve_access_token, resolve_user_session,
};
use crate::validation::parse_csv_selection;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn dataset_table(dataset_type: &str) -> &'static str {
    match dataset_type {
        "flow" => "flows",
        "process" => "processes",
        "model" => "lifecyclemodels",
        "source" => "sources",
        "contact" => "contacts",
        "flowproperty" => "flowproperties",
        "unitgroup" => "unitgroups",
        _ => "lciamethods",
    }
}

pub fn dataset_kind(dataset_type: &str) -> &'static str {
    match dataset_type {
        "model" => "lifecyclemodel",
        "flow" => "flow",
        "process" => "process",
        "source" => "source",
        "contact" => "contact",
        "flowproperty" => "flowproperty",
        "unitgroup" => "unitgroup",
        _ => "lciamethod",
    }
}

pub fn dataset_wrapper(dataset_type: &str) -> &'static str {
    match dataset_type {
        "flow" => "flowDataSet",
        "process" => "processDataSet",
        "model" => "lifeCycleModelDataSet",
        "source" => "sourceDataSet",
        "contact" => "contactDataSet",
        "flowproperty" => "flowPropertyDataSet",
        "unitgroup" => "unitGroupDataSet",
        _ => "LCIAMethodDataSet",
    }
}

fn information_key(dataset_type: &str) -> &'static str {
    match dataset_type {
        "flow" => "flowInformation",
        "process" => "processInformation",
        "model" => "lifeCycleModelInformation",
        "source" => "sourceInformation",
        "contact" => "contactInformation",
        "flowproperty" => "flowPropertiesInformation",
        "unitgroup" => "unitGroupInformation",
        _ => "LCIAMethodInformation",
    }
}

pub fn is_exact_version(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 9
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b'.'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[5] == b'.'
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
}

fn is_uuid_any_version(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, ch) in b.iter().enumerate() {
        match idx {
            8 | 13 | 18 | 23 => {
                if *ch != b'-' {
                    return false;
                }
            }
            _ => {
                if !ch.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

fn parse_content_range_total(header: Option<&str>) -> Option<usize> {
    let raw = header?.trim();
    let (_, after) = raw.rsplit_once('/')?;
    if !after.is_empty() && after.bytes().all(|b| b.is_ascii_digit()) {
        after.parse::<usize>().ok()
    } else {
        None
    }
}

fn parse_safe_i64(raw: &str) -> Option<i64> {
    let parsed = raw.trim().parse::<i64>().ok()?;
    (-9_007_199_254_740_991i64..=9_007_199_254_740_991i64)
        .contains(&parsed)
        .then_some(parsed)
}

fn positive_limit(raw: Option<&String>) -> Result<usize, AppError> {
    match raw {
        None => Ok(20),
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| (1..=100).contains(&n))
            .ok_or_else(|| {
                AppError::input("LIMIT_INVALID", "--limit must be an integer from 1 to 100.")
            }),
    }
}

pub struct DatasetQueryParams<'a> {
    pub id: Option<&'a str>,
    pub version: Option<&'a str>,
    pub owner: Option<&'a str>,
    pub state: Option<i64>,
    pub limit: usize,
    pub offset: usize,
    pub include_content: bool,
    pub omit_exact_count: bool,
}

#[derive(Debug, Clone)]
pub struct DatasetRecordRow {
    pub dataset_type: String,
    pub id: String,
    pub version: String,
    pub modified_at: Option<String>,
    pub state_code: Option<i64>,
    pub owner: Option<String>,
    pub content: Option<Value>,
    pub model_graph: Option<Value>,
    pub model_id: Option<String>,
    pub model_version: Option<String>,
}

impl DatasetRecordRow {
    pub fn to_subject_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".to_string(), json!(self.dataset_type));
        map.insert("id".to_string(), json!(self.id));
        map.insert("version".to_string(), json!(self.version));
        map.insert("modifiedAt".to_string(), json!(self.modified_at));
        map.insert("stateCode".to_string(), json!(self.state_code));
        map.insert("owner".to_string(), json!(self.owner));
        if self.dataset_type == "process" {
            if let Some(ref mid) = self.model_id {
                map.insert("model_id".to_string(), json!(mid));
            }
            if let Some(ref mver) = self.model_version {
                map.insert("model_version".to_string(), json!(mver));
            }
        }
        Value::Object(map)
    }
}

pub struct DatasetReadPage {
    pub records: Vec<DatasetRecordRow>,
    pub total: Option<usize>,
    pub has_more: Option<bool>,
    pub environment: String,
}

#[allow(clippy::too_many_arguments)]
fn postgrest_get_with_auth_retry(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    access_token: &mut String,
    allow_refresh: bool,
    url: &str,
    range_header: Option<&str>,
    prefer_exact_count: bool,
    allow_redirects: bool,
    refresh_on_403: bool,
) -> Result<crate::supabase_http::HttpResponse, AppError> {
    let build_headers = |tok: &str| {
        let mut headers = vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("Accept-Profile".to_string(), "public".to_string()),
            ("Authorization".to_string(), format!("Bearer {tok}")),
            ("apikey".to_string(), runtime.publishable_key.clone()),
        ];
        if let Some(rng) = range_header {
            headers.push(("Range".to_string(), rng.to_string()));
            headers.push(("Range-Unit".to_string(), "items".to_string()));
        }
        if prefer_exact_count {
            headers.push(("Prefer".to_string(), "count=exact".to_string()));
        }
        headers
    };
    let opts = HttpRequestOptions {
        timeout_ms: DEFAULT_TIMEOUT_MS,
        max_bytes: None,
        allow_redirects: false,
    };
    let _ = allow_redirects;
    let mut resp = http_request_text(
        transport,
        "GET",
        url,
        &build_headers(access_token),
        None,
        opts,
    )?;
    let should_refresh = resp.status == 401 || (refresh_on_403 && resp.status == 403);
    if should_refresh && allow_refresh && runtime.auth_mode == SupabaseAuthMode::OAuth {
        *access_token = resolve_access_token(runtime, transport, true)?;
        resp = http_request_text(
            transport,
            "GET",
            url,
            &build_headers(access_token),
            None,
            opts,
        )?;
    }
    Ok(resp)
}

fn build_postgrest_query_url(
    rest_base_url: &str,
    table: &str,
    select: &str,
    query: &DatasetQueryParams<'_>,
) -> String {
    let mut url = Url::parse(&format!("{rest_base_url}/{table}")).unwrap();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("select", select);
        if let Some(id) = query.id {
            pairs.append_pair("id", &format!("eq.{id}"));
        }
        if let Some(ver) = query.version
            && ver != "latest"
        {
            pairs.append_pair("version", &format!("eq.{ver}"));
        }
        if let Some(owner) = query.owner {
            pairs.append_pair("user_id", &format!("eq.{owner}"));
        }
        if let Some(state) = query.state {
            pairs.append_pair("state_code", &format!("eq.{state}"));
        }
        if query.version == Some("latest") {
            pairs.append_pair("order", "version.desc");
        } else {
            pairs.append_pair("order", "id.asc,version.asc");
        }
    }
    url.to_string()
}

pub fn dataset_read_page(
    dataset_type: &str,
    query: &DatasetQueryParams<'_>,
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    access_token: &mut String,
    allow_refresh: bool,
    allow_redirects: bool,
) -> Result<DatasetReadPage, AppError> {
    let table = dataset_table(dataset_type);
    let wrapper = dataset_wrapper(dataset_type);
    let mut cols = vec!["id", "version", "user_id", "state_code", "modified_at"];
    if query.include_content {
        cols.push("json");
        if dataset_type == "model" {
            cols.push("json_tg");
        }
    }
    if dataset_type == "process" {
        cols.push("model_id");
        cols.push("model_version");
    }
    let select = cols.join(",");
    let url = build_postgrest_query_url(&runtime.rest_base_url, table, &select, query);
    let range_end = if query.omit_exact_count {
        query.offset + query.limit
    } else {
        query.offset + query.limit - 1
    };
    let range_str = format!("{}-{range_end}", query.offset);
    let resp = postgrest_get_with_auth_retry(
        runtime,
        transport,
        access_token,
        allow_refresh,
        &url,
        Some(&range_str),
        !query.omit_exact_count,
        allow_redirects,
        true,
    )?;
    if resp.status == 404 || !(200..300).contains(&resp.status) {
        return Err(build_dataset_read_error(resp.status, &resp.body));
    }
    let parsed: Value = serde_json::from_str(&resp.body).map_err(|_| {
        AppError::cli(
            "DATASET_RESPONSE_INVALID",
            "Dataset response was not an array.",
            1,
        )
    })?;
    let rows = parsed.as_array().ok_or_else(|| {
        AppError::cli(
            "DATASET_RESPONSE_INVALID",
            "Dataset response was not an array.",
            1,
        )
    })?;
    let total = parse_content_range_total(resp.headers.get("content-range").map(String::as_str));
    let max_rows = if query.omit_exact_count {
        query.limit + 1
    } else {
        query.limit
    };
    if rows.len() > max_rows {
        return Err(AppError::cli(
            "DATASET_RESPONSE_INVALID",
            "Dataset response was not an array.",
            1,
        ));
    }

    let has_more = if query.omit_exact_count {
        if rows.len() > query.limit {
            Some(true)
        } else if rows.is_empty() {
            Some(false)
        } else if let Some(tot) = total {
            Some(query.offset + rows.len() < tot)
        } else {
            let probe_offset = query.offset + rows.len();
            let probe_url = build_postgrest_query_url(&runtime.rest_base_url, table, "id", query);
            let probe_range = format!("{probe_offset}-{probe_offset}");
            let probe_resp = postgrest_get_with_auth_retry(
                runtime,
                transport,
                access_token,
                allow_refresh,
                &probe_url,
                Some(&probe_range),
                false,
                allow_redirects,
                true,
            )?;
            if probe_resp.status == 404 || !(200..300).contains(&probe_resp.status) {
                return Err(build_dataset_read_error(
                    probe_resp.status,
                    &probe_resp.body,
                ));
            }
            let probe_val: Value = serde_json::from_str(&probe_resp.body).map_err(|_| {
                AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response was not an array.",
                    1,
                )
            })?;
            let probe_rows = probe_val.as_array().ok_or_else(|| {
                AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response was not an array.",
                    1,
                )
            })?;
            if probe_rows.len() > 1 {
                return Err(AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response was not an array.",
                    1,
                ));
            }
            Some(!probe_rows.is_empty())
        }
    } else {
        None
    };

    let slice = if query.omit_exact_count && rows.len() > query.limit {
        &rows[..query.limit]
    } else {
        rows.as_slice()
    };

    let mut records = Vec::with_capacity(slice.len());
    for row in slice {
        let obj = row.as_object().ok_or_else(|| {
            AppError::cli(
                "DATASET_RESPONSE_INVALID",
                "Dataset response has invalid identity.",
                1,
            )
        })?;
        let row_id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response has invalid identity.",
                    1,
                )
            })?;
        let row_version = obj
            .get("version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response has invalid identity.",
                    1,
                )
            })?;
        if query.id.is_some_and(|expected| row_id != expected)
            || query
                .version
                .is_some_and(|expected| expected != "latest" && row_version != expected)
        {
            return Err(AppError::cli(
                "DATASET_RESPONSE_INVALID",
                "Dataset response has invalid identity.",
                1,
            ));
        }
        let content = if query.include_content {
            let lookup_key = format!("{row_id}@{row_version}");
            let normalized =
                normalize_payload(obj.get("json").unwrap_or(&Value::Null), &lookup_key)?;
            if !normalized.get(wrapper).is_some_and(Value::is_object) {
                return Err(AppError::cli(
                    "DATASET_RESPONSE_INVALID",
                    "Dataset response has an unexpected content type.",
                    1,
                ));
            }
            Some(Value::Object(normalized))
        } else {
            None
        };
        let model_graph = if query.include_content && dataset_type == "model" {
            obj.get("json_tg").filter(|v| v.is_object()).cloned()
        } else {
            None
        };
        let model_id = obj
            .get("model_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let model_version = obj
            .get("model_version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        records.push(DatasetRecordRow {
            dataset_type: dataset_type.to_string(),
            id: row_id.to_string(),
            version: row_version.to_string(),
            modified_at: obj
                .get("modified_at")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            state_code: obj.get("state_code").and_then(Value::as_i64),
            owner: obj
                .get("user_id")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            content,
            model_graph,
            model_id,
            model_version,
        });
    }

    let environment = Url::parse(&runtime.rest_base_url)
        .unwrap()
        .origin()
        .ascii_serialization();

    Ok(DatasetReadPage {
        records,
        total,
        has_more,
        environment,
    })
}

fn query_continuation(
    dataset_type: &str,
    action: &str,
    binding: &Map<String, Value>,
    cursor: &str,
    is_windows: bool,
) -> String {
    let mut flags = Vec::new();
    for (k, v) in binding {
        if matches!(k.as_str(), "type" | "action") || v.is_null() {
            continue;
        }
        let val_str = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        flags.push(format!("--{k} {}", shell_argument(&val_str, is_windows)));
    }
    format!(
        "tiangong-lca dataset {dataset_type} {action} {} --cursor {} --json",
        flags.join(" "),
        shell_argument(cursor, is_windows)
    )
}

fn project_row(row: &Value, fields: &[String]) -> Value {
    let mut out = Map::new();
    if let Some(obj) = row.as_object() {
        for (k, v) in obj {
            if matches!(k.as_str(), "type" | "id" | "version") || fields.contains(k) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_discover_action(
    dataset_type: &str,
    action: &str,
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    is_windows: bool,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
    parsed_owner_out: &mut Option<String>,
) -> Result<Value, AppError> {
    let id = if matches!(action, "get" | "versions") {
        Some(require_text(parsed.singles.get("id"), "--id")?)
    } else {
        None
    };
    let version = if action == "get" {
        Some(require_text(parsed.singles.get("version"), "--version")?)
    } else {
        None
    };
    let state =
        match parsed.singles.get("state") {
            None => None,
            Some(raw) => Some(parse_safe_i64(raw).ok_or_else(|| {
                AppError::input("STATE_INVALID", "--state must be an integer code.")
            })?),
        };
    let limit = if action == "get" {
        1
    } else {
        positive_limit(parsed.singles.get("limit"))?
    };
    let mut allowed_fields = vec![
        "type",
        "id",
        "version",
        "modifiedAt",
        "stateCode",
        "owner",
        "content",
    ];
    if dataset_type == "process" {
        allowed_fields.extend(["model_id", "model_version"]);
        if action == "get" {
            allowed_fields.push("exchanges");
        }
    }
    let fields = match parsed.singles.get("fields") {
        None => None,
        Some(raw) => Some(parse_csv_selection(raw, &allowed_fields, "--fields")?),
    };
    let owner = optional_text(parsed.singles.get("owner"), "--owner")?;
    *parsed_owner_out = owner.clone();

    let mut binding_map = Map::new();
    binding_map.insert("type".to_string(), json!(dataset_type));
    binding_map.insert("action".to_string(), json!(action));
    if let Some(ref i) = id {
        binding_map.insert("id".to_string(), json!(i));
    }
    if let Some(ref v) = version {
        binding_map.insert("version".to_string(), json!(v));
    }
    if let Some(raw_owner) = parsed.singles.get("owner").filter(|s| !s.is_empty()) {
        binding_map.insert("owner".to_string(), json!(raw_owner));
    }
    if let Some(st) = state {
        binding_map.insert("state".to_string(), json!(st));
    }
    if let Some(ref f) = fields {
        binding_map.insert("fields".to_string(), json!(f.join(",")));
    }
    binding_map.insert("limit".to_string(), json!(limit));
    let binding_val = Value::Object(binding_map.clone());

    let cursor_str = optional_text(parsed.singles.get("cursor"), "--cursor")?;
    let offset = query_cursor(cursor_str.as_deref(), &binding_val)?;

    let include_content = action == "get"
        || fields
            .as_ref()
            .is_some_and(|f| f.iter().any(|item| item == "content"));
    let omit_exact_count = action == "list";

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let page = dataset_read_page(
        dataset_type,
        &DatasetQueryParams {
            id: id.as_deref(),
            version: version.as_deref(),
            owner: owner.as_deref(),
            state,
            limit,
            offset,
            include_content,
            omit_exact_count,
        },
        &runtime,
        transport,
        &mut token,
        true,
        true,
    )?;

    let now_iso = format_utc_iso8601(SystemTime::now());
    value.context = json!({
        "environment": page.environment,
        "actor": { "status": "not_independently_verified" },
        "observation": { "source": "remote", "time": now_iso },
        "effectiveInput": binding_val,
        "defaultedInputs": if action != "get" && !parsed.singles.contains_key("limit") {
            json!({ "limit": 20 })
        } else {
            json!({})
        },
    });
    let more = match page.has_more {
        Some(m) => Some(m),
        None => page.total.map(|t| offset + page.records.len() < t),
    };
    let next_cur = if more == Some(true) && !page.records.is_empty() {
        Some(next_cursor(offset + page.records.len(), &binding_val))
    } else {
        None
    };
    value.completeness = json!({
        "scope": "current_visible_query",
        "returned": page.records.len(),
        "total": page.total,
        "hasMore": more,
        "nextCursor": next_cur,
        "truncated": more.is_none(),
        "snapshot": false,
    });

    if action == "get" {
        if page.records.is_empty() {
            value.status = "failed".to_string();
            value.outcome = "not_found_or_not_visible".to_string();
            value.summary =
                "Requested dataset version was not found or is not visible.".to_string();
            value.error = Some(CommandErrorBody {
                category: CommandErrorCategory::NotFoundOrNotVisible,
                code: "DATASET_NOT_FOUND".to_string(),
                message: value.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            return Ok(value.data.clone());
        }
        let rec = &page.records[0];
        let subject = rec.to_subject_json();
        let content = rec.content.clone().unwrap();
        value.context["subjects"] = json!([subject.clone()]);
        value.completeness = json!({
            "scope": "one_dataset_version",
            "returned": 1,
            "hasMore": false,
            "nextCursor": Value::Null,
            "truncated": false,
        });
        let mut data_map = Map::new();
        if let Some(ref f) = fields {
            if f.iter().any(|x| x == "exchanges") {
                let exchanges = content
                    .get("processDataSet")
                    .and_then(|p| p.get("exchanges"))
                    .cloned()
                    .unwrap_or(Value::Null);
                data_map.insert("exchanges".to_string(), exchanges);
            }
            if f.iter().any(|x| x == "content") {
                data_map.insert("content".to_string(), content.clone());
            }
            data_map.insert("subject".to_string(), project_row(&subject, f));
            let comp = value.completeness.as_object_mut().unwrap();
            comp.insert("contentProjection".to_string(), json!(f));
            comp.insert(
                "completeContent".to_string(),
                json!(f.iter().any(|x| x == "content")),
            );
        } else {
            data_map.insert("subject".to_string(), subject);
            data_map.insert("content".to_string(), content);
        }
        value.data = Value::Object(data_map);
        value.outcome = "dataset_read".to_string();
        value.summary = format!("{dataset_type}: 1 visible record(s) read.");
        let art = value
            .data
            .get("content")
            .cloned()
            .unwrap_or_else(|| value.data.clone());
        Ok(art)
    } else {
        let include_row_content = binding_map
            .get("fields")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(',')
            .any(|s| s == "content");
        let items: Vec<Value> = page
            .records
            .iter()
            .map(|rec| {
                let mut item = rec.to_subject_json();
                if include_row_content && let Some(ref c) = rec.content {
                    item.as_object_mut()
                        .unwrap()
                        .insert("content".to_string(), c.clone());
                }
                if let Some(ref f) = fields {
                    project_row(&item, f)
                } else {
                    item
                }
            })
            .collect();
        value.data = json!({ "items": items });
        value.outcome = "datasets_listed".to_string();
        value.summary = format!(
            "{dataset_type}: {} visible record(s) read.",
            page.records.len()
        );
        if let Some(ref cur) = next_cur {
            value.next_actions.push(NextAction {
                description: "Read the next visible page.".to_string(),
                command: query_continuation(dataset_type, action, &binding_map, cur, is_windows),
            });
        }
        Ok(value.data.clone())
    }
}

#[allow(clippy::too_many_arguments)]
pub fn apply_dataset_list_references_remote_action(
    dataset_type: &str,
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    is_windows: bool,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let id = require_text(parsed.singles.get("id"), "--id")?;
    let version = require_text(parsed.singles.get("version"), "--version")?;
    if version == "latest" {
        return Err(AppError::input(
            "EXACT_VERSION_REQUIRED",
            "Reference discovery requires an exact version.",
        ));
    }
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let page = dataset_read_page(
        dataset_type,
        &DatasetQueryParams {
            id: Some(&id),
            version: Some(&version),
            owner: None,
            state: None,
            limit: 1,
            offset: 0,
            include_content: true,
            omit_exact_count: false,
        },
        &runtime,
        transport,
        &mut token,
        true,
        true,
    )?;
    let now_iso = format_utc_iso8601(SystemTime::now());
    value.context = json!({
        "environment": page.environment,
        "actor": { "status": "not_independently_verified" },
        "observation": { "source": "remote", "time": now_iso },
        "effectiveInput": { "id": id, "version": version },
        "defaultedInputs": {},
    });
    if page.records.is_empty() {
        value.status = "failed".to_string();
        value.outcome = "not_found_or_not_visible".to_string();
        value.summary = "Requested dataset version was not found or is not visible.".to_string();
        value.error = Some(CommandErrorBody {
            category: CommandErrorCategory::NotFoundOrNotVisible,
            code: "DATASET_NOT_FOUND".to_string(),
            message: value.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
        value.completeness = json!({
            "scope": "current_visible_query",
            "returned": 0,
            "total": page.total,
            "hasMore": false,
            "nextCursor": Value::Null,
            "truncated": page.total.is_none(),
            "snapshot": false,
        });
        return Ok(value.data.clone());
    }
    let rec = &page.records[0];
    let subject = rec.to_subject_json();
    let content = rec.content.as_ref().unwrap();
    value.context["subjects"] = json!([subject]);
    let references = list_content_references(content);
    let limit = positive_limit(parsed.singles.get("limit"))?;
    let digest = content_digest(content);
    let binding = json!({
        "type": dataset_type,
        "action": "list-references",
        "digest": digest,
        "limit": limit,
    });
    let cursor_str = optional_text(parsed.singles.get("cursor"), "--cursor")?;
    let offset = query_cursor(cursor_str.as_deref(), &binding)?;
    let page_refs: Vec<Value> = references
        .iter()
        .skip(offset)
        .take(limit)
        .cloned()
        .collect();
    let has_more = offset + limit < references.len();
    let next_cur = if has_more {
        Some(next_cursor(offset + limit, &binding))
    } else {
        None
    };
    value.data = json!({
        "contentDigest": digest,
        "references": page_refs,
    });
    let art = json!({
        "contentDigest": digest,
        "references": references,
    });
    value.completeness = json!({
        "scope": "outgoing_references",
        "total": references.len(),
        "returned": page_refs.len(),
        "hasMore": has_more,
        "nextCursor": next_cur,
        "truncated": false,
        "targetsChecked": false,
    });
    value.summary = format!(
        "{} outgoing reference occurrence(s); targets were not checked.",
        references.len()
    );
    value.outcome = "references_listed".to_string();
    if let Some(cur) = next_cur {
        value.next_actions.push(NextAction {
            description: "Continue reference discovery using the same input and cursor.".to_string(),
            command: format!(
                "tiangong-lca dataset {dataset_type} list-references --id {} --version {} --limit {limit} --cursor {} --json",
                shell_argument(&id, is_windows),
                shell_argument(&version, is_windows),
                shell_argument(&cur, is_windows),
            ),
        });
    }
    Ok(art)
}

pub fn apply_dataset_search_action(
    dataset_type: &str,
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let query = require_text(parsed.singles.get("query"), "--query")?;
    let limit = positive_limit(parsed.singles.get("limit"))?;
    let state =
        match parsed.singles.get("state") {
            None => None,
            Some(raw) => Some(parse_safe_i64(raw).ok_or_else(|| {
                AppError::input("STATE_INVALID", "--state must be an integer code.")
            })?),
        };
    let scope = optional_text(parsed.singles.get("scope"), "--scope")?
        .unwrap_or_else(|| "current-user".to_string());
    if !matches!(scope.as_str(), "public" | "current-user") {
        return Err(AppError::input(
            "SEARCH_SCOPE_INVALID",
            "--scope must be public or current-user.",
        ));
    }
    if scope == "public" && state.is_some_and(|s| s != 100) {
        return Err(AppError::input(
            "SEARCH_STATE_INVALID",
            "Public search uses state 100. Select current-user for other states.",
        ));
    }

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session = resolve_user_session(
        &runtime,
        transport,
        DEFAULT_TIMEOUT_MS,
        false,
        SystemTime::now(),
    )?;
    let versioned = matches!(dataset_type, "process" | "flow");
    let kind = dataset_kind(dataset_type);
    let url = format!("{}/{kind}_hybrid_search", runtime.functions_base_url);
    let mut body = Map::new();
    body.insert("query".to_string(), json!(query));
    body.insert("page_size".to_string(), json!(limit));
    body.insert("page_current".to_string(), json!(1));
    body.insert(
        "match_count".to_string(),
        json!(if versioned { 200 } else { 100 }),
    );
    if versioned {
        body.insert("version_scope".to_string(), json!("matched"));
    }
    body.insert(
        "data_source".to_string(),
        json!(if scope == "public" { "tg" } else { "my" }),
    );
    if let Some(st) = state {
        body.insert("state_code".to_string(), json!(st));
    }
    let mut headers = build_supabase_auth_headers(&runtime.publishable_key, &session.access_token);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    let resp = http_request_text(
        transport,
        "POST",
        &url,
        &headers,
        Some(&serde_json::to_string(&Value::Object(body)).unwrap()),
        HttpRequestOptions {
            timeout_ms: 30_000,
            max_bytes: None,
            allow_redirects: false,
        },
    )?;
    if !(200..300).contains(&resp.status) {
        return Err(AppError::cli(
            "REMOTE_REQUEST_FAILED",
            format!("HTTP {} returned from {url}", resp.status),
            1,
        ));
    }
    let parsed_resp: Value = serde_json::from_str(&resp.body).map_err(|_| {
        AppError::cli(
            "REMOTE_INVALID_JSON",
            format!("Remote response was not valid JSON for {url}"),
            1,
        )
    })?;
    let rows = parsed_resp
        .as_array()
        .or_else(|| parsed_resp.get("data").and_then(Value::as_array))
        .filter(|arr| arr.len() <= limit)
        .ok_or_else(|| {
            AppError::cli("SEARCH_RESPONSE_INVALID", "Search response was invalid.", 1)
        })?;
    let wrapper = dataset_wrapper(dataset_type);
    let info_key = information_key(dataset_type);
    let mut candidates = Vec::with_capacity(rows.len());
    for row in rows {
        let obj = row.as_object().ok_or_else(|| {
            AppError::cli(
                "SEARCH_RESPONSE_INVALID",
                "Search candidate identity was invalid.",
                1,
            )
        })?;
        let (Some(rid), Some(rver)) = (
            obj.get("id").and_then(Value::as_str),
            obj.get("version").and_then(Value::as_str),
        ) else {
            return Err(AppError::cli(
                "SEARCH_RESPONSE_INVALID",
                "Search candidate identity was invalid.",
                1,
            ));
        };
        let identity = obj
            .get("json")
            .and_then(|j| j.get(wrapper))
            .and_then(|w| w.get(info_key))
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(Value::as_object);
        let name = identity
            .and_then(|d| d.get("name").or_else(|| d.get("common:shortName")))
            .cloned()
            .unwrap_or(Value::Null);
        let score = obj
            .get("combined_score")
            .or_else(|| obj.get("score"))
            .cloned()
            .unwrap_or(Value::Null);
        candidates.push(json!({
            "type": dataset_type,
            "id": rid,
            "version": rver,
            "name": name,
            "score": score,
            "match": {
                "source": "domain_hybrid_search",
                "semanticRoute": obj.get("semantic_route").cloned().unwrap_or(Value::Null),
            },
            "stateCode": obj.get("state_code").cloned().unwrap_or(Value::Null),
        }));
    }

    let candidate_budget = if versioned { 200 } else { 100 };
    let state_filter = if scope == "public" {
        json!(100)
    } else {
        json!(state)
    };
    let returned = candidates.len();
    let version_scope = if versioned {
        "matched"
    } else {
        "service_default"
    };
    let found_artifact = json!({
        "candidates": candidates,
        "environment": session.project_base_url,
        "scope": scope,
        "versionScope": version_scope,
        "stateFilter": state_filter,
        "hasMore": Value::Null,
        "nextCursor": Value::Null,
        "truncated": true,
        "returned": returned,
        "total": Value::Null,
        "candidateBudget": candidate_budget,
    });

    let mut eff = Map::new();
    eff.insert("query".to_string(), json!(query));
    eff.insert("limit".to_string(), json!(limit));
    if let Some(st) = state {
        eff.insert("state".to_string(), json!(st));
    }
    eff.insert("scope".to_string(), json!(scope));
    value.data = json!({ "candidates": found_artifact["candidates"] });
    value.context = json!({
        "environment": session.project_base_url,
        "actor": { "status": "online_session" },
        "observation": { "source": "domain_search", "time": format_utc_iso8601(SystemTime::now()) },
        "effectiveInput": Value::Object(eff),
        "defaultedInputs": if !parsed.singles.contains_key("limit") {
            json!({ "limit": 20 })
        } else {
            json!({})
        },
    });
    value.completeness = json!({
        "scope": scope,
        "versionScope": version_scope,
        "stateFilter": state_filter,
        "hasMore": Value::Null,
        "nextCursor": Value::Null,
        "truncated": true,
        "returned": returned,
        "total": Value::Null,
        "candidateBudget": candidate_budget,
    });
    value.summary = format!(
        "{dataset_type}: {returned} search candidate(s), within the declared search scope."
    );
    value.outcome = "candidates_returned".to_string();
    value.next_actions = vec![NextAction {
        description:
            "Choose a candidate identity and read its exact version; scores do not establish equivalence."
                .to_string(),
        command: String::new(),
    }];
    Ok(found_artifact)
}

// --- Process published results (results / get-result) ---

fn result_problem(code: &str, message: impl Into<String>) -> AppError {
    AppError::input_cat(code, message, CommandErrorCategory::Precondition)
}

fn result_invalid() -> AppError {
    result_problem(
        "RESULT_RESPONSE_INVALID",
        "The result service returned incomplete or inconsistent data. Retry the read.",
    )
}

fn validate_exact_result_row(val: &Value) -> Result<&Map<String, Value>, AppError> {
    let obj = val.as_object().ok_or_else(result_invalid)?;
    let uuid_ok = obj
        .get("uuid")
        .and_then(Value::as_str)
        .is_some_and(is_uuid_any_version);
    let ver_ok = obj
        .get("version")
        .and_then(Value::as_str)
        .is_some_and(is_exact_version);
    if !uuid_ok || !ver_ok {
        return Err(result_invalid());
    }
    Ok(obj)
}

fn validate_inventory_key(val: &Map<String, Value>) -> Result<(), AppError> {
    let flow_ok = val
        .get("flowId")
        .and_then(Value::as_str)
        .is_some_and(is_uuid_any_version)
        && val
            .get("flowVersion")
            .and_then(Value::as_str)
            .is_some_and(is_exact_version);
    let dir_ok = matches!(
        val.get("direction").and_then(Value::as_str),
        Some("Input" | "Output")
    );
    let unit = val
        .get("unit")
        .and_then(Value::as_object)
        .ok_or_else(result_invalid)?;
    let unit_ok = unit
        .get("flowPropertyId")
        .and_then(Value::as_str)
        .is_some_and(is_uuid_any_version)
        && unit
            .get("unitGroupId")
            .and_then(Value::as_str)
            .is_some_and(is_uuid_any_version)
        && unit
            .get("flowPropertyVersion")
            .and_then(Value::as_str)
            .is_some_and(is_exact_version)
        && unit
            .get("unitGroupVersion")
            .and_then(Value::as_str)
            .is_some_and(is_exact_version)
        && unit.get("internalId").and_then(Value::as_str).is_some()
        && unit
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
    if !flow_ok || !dir_ok || !unit_ok {
        return Err(result_invalid());
    }
    Ok(())
}

fn validate_result_reference(
    val: &Value,
    selected: &Map<String, Value>,
) -> Result<Value, AppError> {
    let row = validate_exact_result_row(val)?;
    if row.get("uuid") != selected.get("uuid")
        || row.get("version") != selected.get("version")
        || row.get("relationKind").and_then(Value::as_str) != Some("direct")
    {
        return Err(result_invalid());
    }
    let qref = row
        .get("quantitativeReference")
        .and_then(Value::as_object)
        .ok_or_else(result_invalid)?;
    let qval = qref.get("value").and_then(Value::as_f64).unwrap_or(0.0);
    if !qval.is_finite()
        || qval == 0.0
        || qref.get("amountField").and_then(Value::as_str) != Some("resultingAmount")
    {
        return Err(result_invalid());
    }
    validate_inventory_key(qref)?;
    Ok(val.clone())
}

enum ResultQueryOutcome {
    Data(Value),
    Changed,
}

fn call_release_results(
    url: &str,
    headers: &[(String, String)],
    body: &Value,
    transport: &dyn HttpTransport,
) -> Result<ResultQueryOutcome, AppError> {
    let resp = http_request_text(
        transport,
        "POST",
        url,
        headers,
        Some(&serde_json::to_string(body).unwrap()),
        HttpRequestOptions {
            timeout_ms: 15_000,
            max_bytes: None,
            allow_redirects: false,
        },
    )?;
    if resp.status == 409 {
        let parsed: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        let detail = parsed
            .get("error")
            .filter(|v| v.is_object())
            .unwrap_or(&parsed);
        if matches!(
            detail.get("code").and_then(Value::as_str),
            Some("PUBLICATION_CHANGED" | "RESULT_RUNTIME_CHANGED")
        ) {
            return Ok(ResultQueryOutcome::Changed);
        }
    }
    if resp.status == 404 {
        return Err(result_problem(
            "PROCESS_RESULT_UNAVAILABLE",
            "The selected Process or published result is not available to this account.",
        ));
    }
    if !(200..300).contains(&resp.status) {
        return Err(AppError::cli(
            "REMOTE_REQUEST_FAILED",
            format!("HTTP {} returned from {url}", resp.status),
            1,
        ));
    }
    let parsed: Value = serde_json::from_str(&resp.body).map_err(|_| {
        AppError::cli(
            "REMOTE_INVALID_JSON",
            format!("Remote response was not valid JSON for {url}"),
            1,
        )
    })?;
    if parsed.get("ok") != Some(&Value::Bool(true))
        || !parsed.get("data").is_some_and(Value::is_object)
    {
        return Err(result_problem(
            "RESULT_RESPONSE_INVALID",
            "The result service did not return a complete result.",
        ));
    }
    Ok(ResultQueryOutcome::Data(parsed["data"].clone()))
}

struct ProcessResultParams {
    id: String,
    version: String,
    result_id: Option<String>,
    kind: String,
    max_items: usize,
}

fn read_process_results_once(
    params: &ProcessResultParams,
    list_mode: bool,
    url: &str,
    headers: &[(String, String)],
    transport: &dyn HttpTransport,
) -> Result<ResultQueryOutcome, AppError> {
    let mut publication: Option<Value> = None;
    let mut after_key: Option<String> = None;
    let mut results: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for page_idx in 0..20 {
        let mut req = Map::new();
        req.insert("mode".to_string(), json!("source_results"));
        req.insert("sourceId".to_string(), json!(params.id));
        req.insert("sourceVersion".to_string(), json!(params.version));
        req.insert("limit".to_string(), json!(100));
        if let Some(ref pub_obj) = publication {
            req.insert(
                "publicationId".to_string(),
                pub_obj["publicationId"].clone(),
            );
        }
        if let Some(ref ak) = after_key {
            req.insert("afterKey".to_string(), json!(ak));
        }
        let data = match call_release_results(url, headers, &Value::Object(req), transport)? {
            ResultQueryOutcome::Changed => return Ok(ResultQueryOutcome::Changed),
            ResultQueryOutcome::Data(d) => d,
        };
        let rows = data
            .get("results")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 100)
            .ok_or_else(result_invalid)?;
        if data.get("publication") == Some(&Value::Null) {
            if publication.is_some()
                || !rows.is_empty()
                || data.get("nextResultKey") != Some(&Value::Null)
            {
                return Err(result_invalid());
            }
            break;
        }
        let cur_pub = data
            .get("publication")
            .and_then(Value::as_object)
            .ok_or_else(result_invalid)?;
        let pub_id = cur_pub
            .get("publicationId")
            .and_then(Value::as_str)
            .filter(|s| is_uuid_any_version(s))
            .ok_or_else(result_invalid)?;
        if let Some(ref existing) = publication
            && existing["publicationId"].as_str() != Some(pub_id)
        {
            return Err(result_invalid());
        }
        publication = Some(Value::Object(cur_pub.clone()));
        for raw in rows {
            let row = validate_exact_result_row(raw)?;
            let key = format!(
                "{}@{}",
                row["uuid"].as_str().unwrap(),
                row["version"].as_str().unwrap()
            );
            if !seen.insert(key)
                || row.get("relationKind").and_then(Value::as_str) != Some("direct")
                || !row.get("lciAvailable").is_some_and(Value::is_boolean)
                || !row.get("lciaAvailable").is_some_and(Value::is_boolean)
            {
                return Err(result_invalid());
            }
            results.push(raw.clone());
        }
        if data.get("nextResultKey") == Some(&Value::Null) {
            break;
        }
        let next_key = data
            .get("nextResultKey")
            .and_then(Value::as_str)
            .filter(|k| k.len() <= 128 && Some(*k) != after_key.as_deref() && !rows.is_empty())
            .ok_or_else(result_invalid)?;
        after_key = Some(next_key.to_string());
        if page_idx == 19 {
            return Err(result_problem(
                "RESULT_SELECTION_LIMIT",
                "Too many result candidates. Narrow the source selection before reading.",
            ));
        }
    }

    let source = json!({ "id": params.id, "version": params.version });
    if list_mode {
        return Ok(ResultQueryOutcome::Data(json!({
            "source": source,
            "publication": publication,
            "results": results,
            "complete": true,
        })));
    }
    let candidates: Vec<&Value> = results
        .iter()
        .filter(|row| {
            params
                .result_id
                .as_deref()
                .is_none_or(|rid| row["uuid"].as_str() == Some(rid))
        })
        .collect();
    let Some(pub_val) = publication.filter(|_| !candidates.is_empty()) else {
        return Err(result_problem(
            "PROCESS_RESULT_UNAVAILABLE",
            "No published result is available for this Process version and selection. Use results to inspect available candidates.",
        ));
    };
    if candidates.len() != 1 {
        return Err(result_problem(
            "PROCESS_RESULT_AMBIGUOUS",
            "Several results match this Process. Use results, then select one with --result-id.",
        ));
    }
    let selected = candidates[0].as_object().unwrap();
    if (params.kind == "lci" && selected.get("lciAvailable") != Some(&Value::Bool(true)))
        || (params.kind == "lcia" && selected.get("lciaAvailable") != Some(&Value::Bool(true)))
    {
        return Err(result_problem(
            "PROCESS_RESULT_LAYER_UNAVAILABLE",
            format!(
                "This result does not provide {}.",
                params.kind.to_ascii_uppercase()
            ),
        ));
    }

    let mut runtime_revision: Option<String> = None;
    let mut ref_result: Option<Value> = None;
    let mut read_query = |selection: Value| -> Result<ResultQueryOutcome, AppError> {
        let mut req = Map::new();
        req.insert("mode".to_string(), json!("final_query"));
        req.insert("resultId".to_string(), selected["uuid"].clone());
        req.insert("resultVersion".to_string(), selected["version"].clone());
        req.insert(
            "publicationId".to_string(),
            pub_val["publicationId"].clone(),
        );
        if let Some(ref rev) = runtime_revision {
            req.insert("runtimeRevision".to_string(), json!(rev));
        }
        req.insert("query".to_string(), selection);
        let env_val = match call_release_results(url, headers, &Value::Object(req), transport)? {
            ResultQueryOutcome::Changed => return Ok(ResultQueryOutcome::Changed),
            ResultQueryOutcome::Data(d) => d,
        };
        if env_val.get("schemaVersion").and_then(Value::as_str) != Some("result.query.response.v2")
            || env_val.get("publicationId") != pub_val.get("publicationId")
        {
            return Err(result_invalid());
        }
        let ident = validate_exact_result_row(env_val.get("result").unwrap_or(&Value::Null))?;
        if ident.get("uuid") != selected.get("uuid")
            || ident.get("version") != selected.get("version")
        {
            return Err(result_invalid());
        }
        let rev = env_val
            .get("runtimeRevision")
            .and_then(Value::as_str)
            .filter(|s| is_uuid_any_version(s))
            .ok_or_else(result_invalid)?;
        if runtime_revision.as_deref().is_some_and(|prev| prev != rev) {
            return Err(result_invalid());
        }
        runtime_revision = Some(rev.to_string());
        let data = env_val
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(result_invalid)?;
        if data.get("status").and_then(Value::as_str) == Some("preparing") {
            return Err(result_problem(
                "RESULT_PREPARING",
                "The result is being prepared for reading. Retry shortly; no calculation was started.",
            ));
        }
        let current =
            validate_result_reference(data.get("result").unwrap_or(&Value::Null), selected)?;
        if let Some(ref prev) = ref_result
            && serde_json::to_string(prev).unwrap() != serde_json::to_string(&current).unwrap()
        {
            return Err(result_invalid());
        }
        ref_result = Some(current);
        Ok(ResultQueryOutcome::Data(Value::Object(data.clone())))
    };

    let final_data = if params.kind != "lci" {
        let data = match read_query(json!({ "kind": params.kind }))? {
            ResultQueryOutcome::Changed => return Ok(ResultQueryOutcome::Changed),
            ResultQueryOutcome::Data(d) => d,
        };
        if params.kind == "overview" {
            if !data.get("lciAvailable").is_some_and(Value::is_boolean)
                || !data.get("lciaAvailable").is_some_and(Value::is_boolean)
            {
                return Err(result_invalid());
            }
        } else {
            let impacts = data
                .get("impacts")
                .and_then(Value::as_array)
                .filter(|a| a.len() <= 4096)
                .ok_or_else(result_invalid)?;
            for imp in impacts {
                let row = imp.as_object().ok_or_else(result_invalid)?;
                let method = row
                    .get("method")
                    .and_then(Value::as_object)
                    .ok_or_else(result_invalid)?;
                let ok = row
                    .get("amount")
                    .and_then(Value::as_f64)
                    .is_some_and(f64::is_finite)
                    && method
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(is_uuid_any_version)
                    && method
                        .get("version")
                        .and_then(Value::as_str)
                        .is_some_and(is_exact_version)
                    && method.get("unit").and_then(Value::as_str).is_some();
                if !ok {
                    return Err(result_invalid());
                }
            }
        }
        data
    } else {
        let mut items = Vec::new();
        let mut cursors: BTreeSet<String> = BTreeSet::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut total: Option<usize> = None;
        loop {
            if cursors.len() >= 2000 {
                return Err(result_problem(
                    "RESULT_PAGE_LIMIT",
                    "Result reading exceeded the page budget. No partial inventory was accepted.",
                ));
            }
            let mut q = Map::new();
            q.insert("kind".to_string(), json!("lci"));
            q.insert("limit".to_string(), json!(1000));
            if let Some(ref c) = cursor {
                q.insert("cursor".to_string(), json!(c));
            }
            let page = match read_query(Value::Object(q))? {
                ResultQueryOutcome::Changed => return Ok(ResultQueryOutcome::Changed),
                ResultQueryOutcome::Data(d) => d,
            };
            let nz = page
                .get("nonzeroCount")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .ok_or_else(result_invalid)?;
            let page_items = page
                .get("items")
                .and_then(Value::as_array)
                .filter(|a| a.len() <= 1000)
                .ok_or_else(result_invalid)?;
            if total.is_some_and(|t| t != nz) {
                return Err(result_invalid());
            }
            total = Some(nz);
            if nz > params.max_items {
                return Err(result_problem(
                    "RESULT_ITEM_LIMIT",
                    format!(
                        "The inventory has {nz} items. Increase --max-items to read it completely."
                    ),
                ));
            }
            for raw_item in page_items {
                let row = raw_item.as_object().ok_or_else(result_invalid)?;
                let key = row
                    .get("key")
                    .and_then(Value::as_object)
                    .ok_or_else(result_invalid)?;
                validate_inventory_key(key)?;
                if !row
                    .get("amount")
                    .and_then(Value::as_f64)
                    .is_some_and(f64::is_finite)
                {
                    return Err(result_invalid());
                }
                let unit = key["unit"].as_object().unwrap();
                let ident = serde_json::to_string(&json!([
                    key.get("flowId"),
                    key.get("flowVersion"),
                    key.get("direction"),
                    key.get("location"),
                    key.get("functionType"),
                    unit.get("flowPropertyId"),
                    unit.get("flowPropertyVersion"),
                    unit.get("unitGroupId"),
                    unit.get("unitGroupVersion"),
                    unit.get("internalId"),
                ]))
                .unwrap();
                if !keys.insert(ident) {
                    return Err(result_invalid());
                }
                items.push(raw_item.clone());
            }
            if items.len() > nz {
                return Err(result_invalid());
            }
            if page.get("nextCursor") == Some(&Value::Null) {
                break;
            }
            let next_c = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 4096 && !cursors.contains(*s))
                .ok_or_else(result_invalid)?;
            cursors.insert(next_c.to_string());
            cursor = Some(next_c.to_string());
        }
        let nz = total.unwrap();
        if items.len() != nz {
            return Err(result_invalid());
        }
        json!({
            "result": ref_result,
            "items": items,
            "nonzeroCount": nz,
        })
    };

    Ok(ResultQueryOutcome::Data(json!({
        "schemaVersion": 1,
        "source": source,
        "publication": pub_val,
        "result": candidates[0],
        "kind": params.kind,
        "data": final_data,
        "complete": true,
    })))
}

pub fn apply_dataset_process_results_action(
    action: &str,
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<Value, AppError> {
    let id = optional_text(parsed.singles.get("id"), "--id")?;
    let version = optional_text(parsed.singles.get("version"), "--version")?;
    let (Some(id), Some(version)) = (
        id.filter(|s| is_uuid_any_version(s)),
        version.filter(|s| is_exact_version(s)),
    ) else {
        return Err(AppError::input(
            "PROCESS_RESULT_SOURCE_INVALID",
            "Provide --id with a Process UUID and --version with an exact 00.00.000 version.",
        ));
    };
    let result_id = match optional_text(parsed.singles.get("result-id"), "--result-id")? {
        None => None,
        Some(rid) if is_uuid_any_version(&rid) => Some(rid),
        Some(_) => {
            return Err(AppError::input(
                "PROCESS_RESULT_SELECTION_INVALID",
                "--result-id must be a Result UUID returned by results.",
            ));
        }
    };
    let kind = optional_text(parsed.singles.get("kind"), "--kind")?
        .unwrap_or_else(|| "overview".to_string());
    if !matches!(kind.as_str(), "overview" | "lci" | "lcia") {
        return Err(AppError::input(
            "PROCESS_RESULT_KIND_INVALID",
            "--kind must be overview, lci or lcia.",
        ));
    }
    let max_items = match parsed.singles.get("max-items") {
        None => 100_000usize,
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| (1..=2_000_000).contains(&n))
            .ok_or_else(|| {
                AppError::input(
                    "PROCESS_RESULT_BUDGET_INVALID",
                    "--max-items must be an integer from 1 to 2000000 (default 100000).",
                )
            })?,
    };
    if action == "get-result" && kind == "lci" && !parsed.singles.contains_key("output") {
        return Err(AppError::input(
            "OUTPUT_REQUIRED",
            "Complete LCI inventories require --output <file>. Use --kind overview for a compact preview.",
        ));
    }
    let params = ProcessResultParams {
        id,
        version,
        result_id,
        kind,
        max_items,
    };

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session = resolve_user_session(
        &runtime,
        transport,
        DEFAULT_TIMEOUT_MS,
        false,
        SystemTime::now(),
    )?;
    let url = format!("{}/lca_release_results", runtime.functions_base_url);
    let mut headers = build_supabase_auth_headers(&runtime.publishable_key, &session.access_token);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    let list_mode = action == "results";
    let data = match read_process_results_once(&params, list_mode, &url, &headers, transport)? {
        ResultQueryOutcome::Data(d) => d,
        ResultQueryOutcome::Changed => {
            match read_process_results_once(&params, list_mode, &url, &headers, transport)? {
                ResultQueryOutcome::Data(d) => d,
                ResultQueryOutcome::Changed => {
                    return Err(result_problem(
                        "RESULT_CHANGED_DURING_READ",
                        "Published results changed repeatedly during reading. Retry later; no mixed or partial inventory was accepted.",
                    ));
                }
            }
        }
    };

    let mut eff = Map::new();
    eff.insert("id".to_string(), json!(params.id));
    eff.insert("version".to_string(), json!(params.version));
    if let Some(ref rid) = params.result_id {
        eff.insert("resultId".to_string(), json!(rid));
    }
    eff.insert("kind".to_string(), json!(params.kind));
    eff.insert("maxItems".to_string(), json!(params.max_items));

    value.data = data.clone();
    value.context = json!({
        "environment": session.project_base_url,
        "effectiveInput": Value::Object(eff),
        "observation": {
            "source": "published_result",
            "time": format_utc_iso8601(SystemTime::now()),
        },
    });
    value.completeness = json!({
        "scope": "one_process_published_results",
        "complete": true,
        "truncated": false,
    });
    value.outcome = if list_mode {
        "result_candidates_returned"
    } else {
        "published_result_read"
    }
    .to_string();
    value.summary = if list_mode {
        "Published result candidates read; no calculation started.".to_string()
    } else {
        format!(
            "Published {} read completely; no calculation started.",
            params.kind.to_ascii_uppercase()
        )
    };
    value.next_actions = vec![NextAction {
        description: if list_mode {
            "Read one result with get-result; select --result-id when several candidates exist."
        } else {
            "Use this result as evidence; full LCI can be prepared as an explicit background input."
        }
        .to_string(),
        command: String::new(),
    }];
    Ok(data)
}

// --- Process statistics ---

fn get_lang_list(val: Option<&Value>) -> Vec<&Map<String, Value>> {
    match val {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) if s.is_empty() => Vec::new(),
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(obj)) => {
            if let Some(ls) = obj.get("common:langString") {
                if let Some(arr) = ls.as_array() {
                    return arr.iter().filter_map(Value::as_object).collect();
                }
                if let Some(o) = ls.as_object() {
                    return vec![o];
                }
            }
            if obj.get("#text").is_some_and(Value::is_string)
                || obj.get("@xml:lang").is_some_and(Value::is_string)
            {
                vec![obj]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn get_lang_text(val: Option<&Value>, lang: Option<&str>) -> String {
    if let Some(Value::String(s)) = val {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let list = get_lang_list(val);
    if let Some(target) = lang {
        return list
            .iter()
            .find(|item| {
                item.get("@xml:lang")
                    .and_then(Value::as_str)
                    .is_some_and(|l| l.trim().eq_ignore_ascii_case(target))
                    && item
                        .get("#text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.trim().is_empty())
            })
            .map(|hit| hit["#text"].as_str().unwrap().trim().to_string())
            .unwrap_or_default();
    }
    list.iter()
        .find_map(|item| {
            item.get("#text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
        })
        .unwrap_or("")
        .to_string()
}

fn preferred_lang_text(val: Option<&Value>) -> String {
    let en = get_lang_text(val, Some("en"));
    if !en.is_empty() {
        return en;
    }
    let zh = get_lang_text(val, Some("zh"));
    if !zh.is_empty() {
        return zh;
    }
    get_lang_text(val, None)
}

fn normalize_signature(text: &str) -> String {
    let normalizer = ComposingNormalizerBorrowed::new_nfkc();
    let nfkc = normalizer.normalize(text.trim()).to_lowercase();
    let mut cleaned = String::with_capacity(nfkc.len());
    let mut prev_space = true;
    for ch in nfkc.chars() {
        let is_sep = ch.is_whitespace()
            || matches!(
                ch,
                '\u{3000}'
                    | '\u{00a0}'
                    | '，'
                    | ','
                    | ';'
                    | '；'
                    | ':'
                    | '：'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | '|'
                    | '/'
                    | '\\'
            );
        if is_sep {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    cleaned.trim().to_string()
}

fn first_clause(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .split(['.', ';', '；', '。'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn summarize_process_rows(
    rows: &[DatasetRecordRow],
    scope: &str,
    state_codes: Option<&[i64]>,
    actor: Option<&str>,
    total_reported: Option<usize>,
    generated_at: &str,
) -> Value {
    let mut state_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut owner_counts: BTreeSet<String> = BTreeSet::new();
    let mut domain_primary: BTreeSet<String> = BTreeSet::new();
    let mut domain_leaf: BTreeSet<String> = BTreeSet::new();
    let mut crafts: BTreeSet<String> = BTreeSet::new();
    let mut products: BTreeMap<String, bool> = BTreeMap::new();
    let mut rows_missing_classification = 0usize;
    let mut rows_missing_craft = 0usize;
    let mut rows_missing_product = 0usize;
    let mut rows_missing_ref_exchange = 0usize;
    let mut unit_process_rows = 0usize;

    for row in rows {
        let sc_key = row
            .state_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".to_string());
        *state_counts.entry(sc_key).or_insert(0) += 1;
        owner_counts.insert(row.owner.clone().unwrap_or_else(|| "missing".to_string()));

        let content = row.content.as_ref().unwrap();
        let pds = content.get("processDataSet").and_then(Value::as_object);
        let pinfo = pds
            .and_then(|p| p.get("processInformation"))
            .and_then(Value::as_object);
        let dsi = pinfo
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(Value::as_object);
        let tech = pinfo
            .and_then(|i| i.get("technology"))
            .and_then(Value::as_object);
        let lci_method = pds
            .and_then(|p| p.get("modellingAndValidation"))
            .and_then(|m| m.get("LCIMethodAndAllocation"))
            .and_then(Value::as_object);
        let tod = lci_method
            .and_then(|m| m.get("typeOfDataSet"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if tod.to_ascii_lowercase().contains("unit process") {
            unit_process_rows += 1;
        }

        // Classification entries sorted by level.
        let mut cls_entries: Vec<(i64, String)> = Vec::new();
        if let Some(cls_val) = dsi
            .and_then(|d| d.get("classificationInformation"))
            .and_then(|c| c.get("common:classification"))
            .and_then(|c| c.get("common:class"))
        {
            let items: Vec<&Value> = if let Some(arr) = cls_val.as_array() {
                arr.iter().collect()
            } else {
                vec![cls_val]
            };
            for entry in items {
                if let Some(obj) = entry.as_object()
                    && let Some(txt) = obj
                        .get("#text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    let lvl = obj
                        .get("@level")
                        .and_then(Value::as_str)
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .unwrap_or(0);
                    cls_entries.push((lvl, txt.to_string()));
                }
            }
        }
        cls_entries.sort_by_key(|(lvl, _)| *lvl);
        let primary = cls_entries
            .iter()
            .find(|(l, _)| *l == 1)
            .or_else(|| cls_entries.last())
            .map(|(_, t)| t.as_str())
            .unwrap_or("");
        let leaf = cls_entries.last().map(|(_, t)| t.as_str()).unwrap_or("");
        if !primary.is_empty() {
            domain_primary.insert(primary.to_string());
        } else {
            rows_missing_classification += 1;
        }
        if !leaf.is_empty() {
            domain_leaf.insert(leaf.to_string());
        }

        // Craft candidate.
        let name_obj = dsi.and_then(|d| d.get("name")).and_then(Value::as_object);
        let craft_label = {
            let tsr = preferred_lang_text(name_obj.and_then(|n| n.get("treatmentStandardsRoutes")));
            if !tsr.is_empty() {
                tsr
            } else {
                let td = tech.and_then(|t| t.get("technologyDescriptionAndIncludedProcesses"));
                let td_clause = [
                    first_clause(&get_lang_text(td, Some("en"))),
                    first_clause(&get_lang_text(td, Some("zh"))),
                    first_clause(&get_lang_text(td, None)),
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or_default();
                if !td_clause.is_empty() {
                    td_clause
                } else {
                    preferred_lang_text(name_obj.and_then(|n| n.get("baseName")))
                }
            }
        };
        let craft_sig = normalize_signature(&craft_label);
        if !craft_sig.is_empty() {
            crafts.insert(craft_sig);
        } else {
            rows_missing_craft += 1;
        }

        // Reference product.
        let ref_id = pinfo
            .and_then(|i| i.get("quantitativeReference"))
            .and_then(|q| q.get("referenceToReferenceFlow"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let exch_val = pds
            .and_then(|p| p.get("exchanges"))
            .and_then(|e| e.get("exchange"));
        let exch_items: Vec<&Value> = match exch_val {
            Some(Value::Array(arr)) => arr.iter().collect(),
            Some(other) if !other.is_null() => vec![other],
            _ => Vec::new(),
        };
        let ref_exch = exch_items.iter().find_map(|e| {
            let obj = e.as_object()?;
            let id_match = obj
                .get("@dataSetInternalID")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(ref_id);
            id_match.then_some(obj)
        });
        if ref_exch.is_none() {
            rows_missing_ref_exchange += 1;
        }
        let flow_ref = ref_exch
            .and_then(|e| e.get("referenceToFlowDataSet"))
            .and_then(Value::as_object);
        let flow_ref_id = flow_ref
            .and_then(|f| f.get("@refObjectId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let short_desc =
            preferred_lang_text(flow_ref.and_then(|f| f.get("common:shortDescription")));
        let base_name = preferred_lang_text(name_obj.and_then(|n| n.get("baseName")));
        if !flow_ref_id.is_empty() {
            products
                .entry(format!("flow:{flow_ref_id}"))
                .or_insert(true);
        } else if !short_desc.is_empty() {
            products
                .entry(format!("label:{}", normalize_signature(&short_desc)))
                .or_insert(false);
        } else if !base_name.is_empty() {
            products
                .entry(format!("base:{}", normalize_signature(&base_name)))
                .or_insert(false);
        } else {
            rows_missing_product += 1;
        }
    }

    let products_with_flow_id = products.values().filter(|&&has_id| has_id).count();
    let products_without_flow_id = products.len() - products_with_flow_id;
    let unit_process_share = if rows.is_empty() {
        0.0
    } else {
        unit_process_rows as f64 / rows.len() as f64
    };
    let rows_by_state: Map<String, Value> = state_counts
        .into_iter()
        .map(|(k, v)| (k, json!(v)))
        .collect();

    json!({
        "schema_version": 1,
        "generated_at_utc": generated_at,
        "scope": scope,
        "state_codes": state_codes,
        "user_id": actor,
        "masked_user_email": Value::Null,
        "total_process_rows": rows.len(),
        "total_rows_reported_by_remote": total_reported,
        "rows_by_state_code": Value::Object(rows_by_state),
        "distinct_visible_owner_user_ids": owner_counts.len(),
        "domain_count_primary": domain_primary.len(),
        "domain_count_leaf": domain_leaf.len(),
        "craft_count": crafts.len(),
        "unit_process_rows": unit_process_rows,
        "unit_process_share": json_f64(unit_process_share),
        "product_count": products.len(),
        "products_with_flow_id": products_with_flow_id,
        "products_without_flow_id": products_without_flow_id,
        "rows_missing_classification": rows_missing_classification,
        "rows_missing_craft": rows_missing_craft,
        "rows_missing_product": rows_missing_product,
        "rows_missing_reference_exchange": rows_missing_ref_exchange,
        "metric_definitions": {
            "domain_count_primary": "Unique level-1 classification text; fallback to the deepest available classification when level 1 is missing.",
            "craft_count": "Unique normalized craft or route signatures derived from treatmentStandardsRoutes, or fallback technology/base-name text.",
            "unit_process_rows": "Rows whose typeOfDataSet contains the phrase \"Unit process\".",
            "product_count": "Unique reference products, keyed by reference flow ID when present and by normalized label fallback otherwise.",
        },
    })
}

fn group_process_rows(rows: &[DatasetRecordRow], dimensions: &[String]) -> Vec<Value> {
    let mut grouped: BTreeMap<String, (Map<String, Value>, usize)> = BTreeMap::new();
    for row in rows {
        let mut group = Map::new();
        if dimensions.iter().any(|d| d == "state") {
            group.insert("state".to_string(), json!(row.state_code));
        }
        if dimensions.iter().any(|d| d == "classification") {
            let cls_val = row
                .content
                .as_ref()
                .and_then(|c| c.get("processDataSet"))
                .and_then(|p| p.get("processInformation"))
                .and_then(|i| i.get("dataSetInformation"))
                .and_then(|d| d.get("classificationInformation"))
                .and_then(|c| c.get("common:classification"))
                .and_then(|c| c.get("common:class"));
            let entries: Vec<&Value> = match cls_val {
                Some(Value::Array(arr)) => arr.iter().collect(),
                Some(v) if v.is_object() => vec![v],
                _ => Vec::new(),
            };
            let mapped = if entries.is_empty() {
                Value::Null
            } else {
                Value::Array(
                    entries
                        .into_iter()
                        .map(|entry| {
                            if let Some(obj) = entry.as_object() {
                                json!({
                                    "level": obj.get("@level").cloned().unwrap_or(Value::Null),
                                    "code": obj.get("@classId").cloned().unwrap_or(Value::Null),
                                })
                            } else {
                                json!({ "level": Value::Null, "code": Value::Null })
                            }
                        })
                        .collect(),
                )
            };
            group.insert("classification".to_string(), mapped);
        }
        let key = serde_json::to_string(&Value::Object(group.clone())).unwrap();
        let entry = grouped.entry(key).or_insert((group, 0));
        entry.1 += 1;
    }
    grouped
        .into_values()
        .map(|(mut map, count)| {
            map.insert("count".to_string(), json!(count));
            Value::Object(map)
        })
        .collect()
}

pub fn apply_dataset_process_statistics_action(
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    stdin: &mut dyn std::io::Read,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<(Value, Option<String>), AppError> {
    let selection_flags = ["scope", "owner", "state", "group-by", "max-rows"];
    if parsed.singles.contains_key("input")
        && selection_flags
            .iter()
            .any(|k| parsed.singles.contains_key(*k))
    {
        return Err(AppError::input(
            "INPUT_AMBIGUOUS",
            "Use --input or explicit statistics selection options, not both.",
        ));
    }
    let (request_val, input_for_output) = if let Some(raw_in) = parsed.singles.get("input") {
        let p = require_text(Some(raw_in), "--input")?;
        (read_command_input_from(cwd, &p, stdin)?, Some(p))
    } else {
        let mut req = Map::new();
        if let Some(sc) = parsed.singles.get("scope") {
            req.insert("scope".to_string(), json!(sc));
        }
        if let Some(ow) = parsed.singles.get("owner") {
            req.insert("owner".to_string(), json!(ow));
        }
        if let Some(st) = parsed.singles.get("state") {
            let num = parse_safe_i64(st).ok_or_else(|| {
                AppError::input(
                    "STATE_INVALID",
                    "stateCodes must contain distinct integer states.",
                )
            })?;
            req.insert("stateCodes".to_string(), json!([num]));
        }
        if let Some(gb) = parsed.singles.get("group-by") {
            let parts: Vec<String> = gb.split(',').map(ToString::to_string).collect();
            req.insert("groupBy".to_string(), json!(parts));
        }
        if let Some(mr) = parsed.singles.get("max-rows") {
            let num = parse_safe_i64(mr).ok_or_else(|| {
                AppError::input(
                    "SCAN_LIMIT_INVALID",
                    "maxRows must be an integer from 1 to 100000.",
                )
            })?;
            req.insert("maxRows".to_string(), json!(num));
        }
        (Value::Object(req), Some("-".to_string()))
    };

    let req_obj = request_val.as_object().unwrap();
    if req_obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "scope" | "owner" | "stateCodes" | "groupBy" | "maxRows"
        )
    }) {
        return Err(AppError::input(
            "REQUEST_FIELD_UNSUPPORTED",
            "Unsupported statistics selection field.",
        ));
    }
    let scope = match req_obj.get("scope") {
        None => "visible",
        Some(Value::String(s)) if matches!(s.as_str(), "visible" | "current-user") => s.as_str(),
        _ => {
            return Err(AppError::input(
                "SCOPE_INVALID",
                "scope must be visible or current-user.",
            ));
        }
    };
    let mut owner = match req_obj.get("owner") {
        None => None,
        Some(v) => Some(require_json_text(Some(v), "owner")?.to_string()),
    };
    let state_codes: Option<Vec<i64>> = match req_obj.get("stateCodes") {
        None => None,
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut out = Vec::with_capacity(arr.len());
            let mut seen = BTreeSet::new();
            for item in arr {
                let n = item.as_i64().filter(|&v| {
                    (-9_007_199_254_740_991i64..=9_007_199_254_740_991i64).contains(&v)
                });
                let Some(val) = n else {
                    return Err(AppError::input(
                        "STATE_INVALID",
                        "stateCodes must contain distinct integer states.",
                    ));
                };
                if !seen.insert(val) {
                    return Err(AppError::input(
                        "STATE_INVALID",
                        "stateCodes must contain distinct integer states.",
                    ));
                }
                out.push(val);
            }
            Some(out)
        }
        _ => {
            return Err(AppError::input(
                "STATE_INVALID",
                "stateCodes must contain distinct integer states.",
            ));
        }
    };
    let group_by: Vec<String> = match req_obj.get("groupBy") {
        None => vec!["state".to_string()],
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut out = Vec::with_capacity(arr.len());
            let mut seen = BTreeSet::new();
            for item in arr {
                let Some(s) = item
                    .as_str()
                    .filter(|g| matches!(*g, "state" | "classification"))
                else {
                    return Err(AppError::input(
                        "GROUP_BY_INVALID",
                        "groupBy must contain distinct state/classification dimensions.",
                    ));
                };
                if !seen.insert(s) {
                    return Err(AppError::input(
                        "GROUP_BY_INVALID",
                        "groupBy must contain distinct state/classification dimensions.",
                    ));
                }
                out.push(s.to_string());
            }
            out
        }
        _ => {
            return Err(AppError::input(
                "GROUP_BY_INVALID",
                "groupBy must contain distinct state/classification dimensions.",
            ));
        }
    };
    let max_rows: usize = match req_obj.get("maxRows") {
        None => 10_000,
        Some(v) => v
            .as_u64()
            .filter(|&n| (1..=100_000).contains(&n))
            .map(|n| n as usize)
            .ok_or_else(|| {
                AppError::input(
                    "SCAN_LIMIT_INVALID",
                    "maxRows must be an integer from 1 to 100000.",
                )
            })?,
    };

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let requested_owner = owner.clone();
    let mut actor: Option<String> = None;
    if scope == "current-user" {
        let (uid, _) = fetch_current_user(
            &runtime.project_base_url,
            &runtime.publishable_key,
            &token,
            DEFAULT_TIMEOUT_MS,
            transport,
        )?;
        if owner.as_deref().is_some_and(|o| o != uid) {
            return Err(AppError::input(
                "OWNER_CONFLICT",
                "current-user scope cannot select another owner.",
            ));
        }
        owner = Some(uid.clone());
        actor = Some(uid);
    }

    let mut rows: Vec<DatasetRecordRow> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut reasons: Vec<&'static str> = Vec::new();
    let mut add_reason = |r: &'static str| {
        if !reasons.contains(&r) {
            reasons.push(r);
        }
    };
    let mut environment: Option<String> = None;
    let mut total: Option<usize> = Some(0);
    let states_to_scan: Vec<Option<i64>> = match &state_codes {
        Some(list) => list.iter().copied().map(Some).collect(),
        None => vec![None],
    };

    'scan: for (idx, st) in states_to_scan.iter().enumerate() {
        let mut offset = 0usize;
        let mut expected: Option<Option<usize>> = None;
        while rows.len() < max_rows {
            let limit = 100.min(max_rows - rows.len());
            let page = dataset_read_page(
                "process",
                &DatasetQueryParams {
                    id: None,
                    version: None,
                    owner: owner.as_deref(),
                    state: *st,
                    limit,
                    offset,
                    include_content: true,
                    omit_exact_count: false,
                },
                &runtime,
                transport,
                &mut token,
                true,
                true,
            )?;
            environment = Some(page.environment);
            if let Some(exp) = expected {
                if page.total != exp {
                    add_reason("remote_count_changed");
                }
            } else {
                expected = Some(page.total);
                total = match (total, page.total) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
            }
            if page.records.iter().any(|r| {
                owner
                    .as_deref()
                    .is_some_and(|o| r.owner.as_deref() != Some(o))
                    || st.is_some_and(|s| r.state_code != Some(s))
            }) {
                return Err(AppError::input(
                    "STATISTICS_RESPONSE_INVALID",
                    "Statistics rows do not match the selected scope.",
                ));
            }
            let page_len = page.records.len();
            for row in page.records {
                let ident = format!("{}@{}", row.id, row.version);
                if !seen.insert(ident) {
                    add_reason("repeated_identity_during_scan");
                    break 'scan;
                }
                rows.push(row);
            }
            offset += page_len;
            let exp_total = expected.unwrap();
            if page_len == 0 || exp_total.is_some_and(|et| offset >= et) {
                if exp_total.is_some_and(|et| offset != et) {
                    add_reason("reported_count_mismatch");
                }
                break;
            }
            if rows.len() == max_rows {
                add_reason("scan_limit_reached");
                break 'scan;
            }
        }
        if rows.len() == max_rows && idx + 1 < states_to_scan.len() {
            add_reason("scan_limit_reached");
            break;
        }
    }

    let generated_at = format_utc_iso8601(SystemTime::now());
    let effective_total = if reasons.is_empty() { total } else { None };
    let summary = summarize_process_rows(
        &rows,
        scope,
        state_codes.as_deref(),
        actor.as_deref(),
        effective_total,
        &generated_at,
    );
    let groups = group_process_rows(&rows, &group_by);
    let partial = !reasons.is_empty();
    let status = if partial { "partial" } else { "completed" };

    let mut defaulted = Map::new();
    if !req_obj.contains_key("scope") {
        defaulted.insert("scope".to_string(), json!("visible"));
    }
    if !req_obj.contains_key("groupBy") {
        defaulted.insert("groupBy".to_string(), json!(["state"]));
    }
    if !req_obj.contains_key("maxRows") {
        defaulted.insert("maxRows".to_string(), json!(10_000));
    }
    let mut eff_sel = Map::new();
    eff_sel.insert("scope".to_string(), json!(scope));
    if let Some(ref o) = requested_owner {
        eff_sel.insert("owner".to_string(), json!(o));
    }
    if let Some(ref sc) = state_codes {
        eff_sel.insert("stateCodes".to_string(), json!(sc));
    }
    eff_sel.insert("groupBy".to_string(), json!(group_by));
    eff_sel.insert("maxRows".to_string(), json!(max_rows));

    let completeness = json!({
        "scope": "selected_visible_process_rows",
        "scanned": rows.len(),
        "total": effective_total,
        "partial": partial,
        "reasons": reasons,
        "snapshot": false,
        "hasMore": partial,
    });
    let data = json!({
        "total_process_rows": rows.len(),
        "domain_count_primary": summary["domain_count_primary"],
        "domain_count_leaf": summary["domain_count_leaf"],
        "craft_count": summary["craft_count"],
        "unit_process_rows": summary["unit_process_rows"],
        "product_count": summary["product_count"],
        "state_codes": state_codes,
        "status": status,
        "summary": summary,
        "groups": groups,
        "selection": {
            "scope": scope,
            "owner": owner,
            "stateCodes": state_codes,
            "groupBy": group_by,
            "maxRows": max_rows,
        },
        "completeness": completeness.clone(),
    });
    value.status = status.to_string();
    value.outcome = "content_processed".to_string();
    value.summary =
        "process statistics completed; remote dataset content was not saved.".to_string();
    value.context = json!({
        "environment": environment,
        "actor": if let Some(ref uid) = actor {
            json!({ "id": uid, "source": "online" })
        } else {
            json!({ "status": "not_independently_verified" })
        },
        "observation": { "source": "visible_process_scan", "time": generated_at },
        "effectiveInput": Value::Object(eff_sel),
        "defaultedInputs": Value::Object(defaulted),
    });
    value.completeness = completeness;
    value.data = data.clone();
    Ok((data, input_for_output))
}

// --- Source attachment download ---

pub(crate) fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn source_attachment_keys(content: &Value) -> Result<Vec<(String, String)>, AppError> {
    let dsi = content
        .get("sourceDataSet")
        .and_then(|s| s.get("sourceInformation"))
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AppError::input(
                "OBJECT_REQUIRED",
                "dataSetInformation must be a JSON object.",
            )
        })?;
    let raw = dsi.get("referenceToDigitalFile");
    let entries: Vec<&Value> = match raw {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(other) => vec![other],
    };
    if entries.is_empty() {
        return Err(AppError::input_cat(
            "SOURCE_ATTACHMENTS_MISSING",
            "This Source has no digital file references.",
            CommandErrorCategory::Precondition,
        ));
    }
    const PREFIX: &str = "../external_docs/";
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in entries {
        let uri_val = entry
            .as_object()
            .and_then(|o| o.get("@uri"))
            .unwrap_or(entry);
        let Some(uri) = uri_val.as_str() else {
            return Err(AppError::input_cat(
                "SOURCE_ATTACHMENT_URI_INVALID",
                "Every file must use a safe ../external_docs/ object path.",
                CommandErrorCategory::Precondition,
            ));
        };
        let rest = uri.strip_prefix(PREFIX);
        let has_bad_char = uri
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '%' | '?' | '#' | ':'));
        let parts_ok = rest.is_some_and(|r| {
            r.split('/')
                .all(|p| !p.is_empty() && p != "." && p != ".." && p.trim() == p)
        });
        if has_bad_char || !parts_ok {
            return Err(AppError::input_cat(
                "SOURCE_ATTACHMENT_URI_INVALID",
                "Every file must use a safe ../external_docs/ object path.",
                CommandErrorCategory::Precondition,
            ));
        }
        let encoded = rest
            .unwrap()
            .split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/");
        if !map.contains_key(uri) {
            order.push(uri.to_string());
        }
        map.insert(uri.to_string(), encoded);
    }
    Ok(order
        .into_iter()
        .map(|u| {
            let k = map.remove(&u).unwrap();
            (u, k)
        })
        .collect())
}

fn is_valid_mime_type(ct: &str) -> bool {
    let Some((a, b)) = ct.split_once('/') else {
        return false;
    };
    let ok_part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'+' | b'-'))
    };
    ok_part(a) && ok_part(b)
}

fn safe_attachment_suffix(key: &str) -> String {
    let name = key.rsplit('/').next().unwrap_or("");
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        ".pdf"
            | ".doc"
            | ".docx"
            | ".xls"
            | ".xlsx"
            | ".csv"
            | ".txt"
            | ".png"
            | ".jpg"
            | ".jpeg"
            | ".zip"
            | ".json"
            | ".xml"
    ) {
        ext
    } else {
        ".bin".to_string()
    }
}

fn require_unused_path(path: &Path) -> Result<(), AppError> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(AppError::input_cat(
            "OUTPUT_EXISTS",
            "Choose a new output directory. Existing paths cannot be replaced.",
            CommandErrorCategory::Conflict,
        ));
    }
    Ok(())
}

fn write_staged_attachment_file(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|_| {
            AppError::input_cat(
                "SOURCE_ATTACHMENT_UNAVAILABLE",
                "Could not write staged attachment file.",
                CommandErrorCategory::Precondition,
            )
        })
}

fn finalize_staged_dir(staging: &Path, destination: &Path) -> Result<(), AppError> {
    require_unused_path(destination)?;
    fs::rename(staging, destination).map_err(|_| {
        AppError::input_cat(
            "OUTPUT_EXISTS",
            "Could not move downloaded attachments into output directory.",
            CommandErrorCategory::Conflict,
        )
    })
}

pub fn apply_dataset_source_download_attachments_action(
    parsed: &ParsedOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
    value: &mut CommandResult,
) -> Result<(), AppError> {
    let id = require_text(parsed.singles.get("id"), "--id")?.to_ascii_lowercase();
    let version = require_text(parsed.singles.get("version"), "--version")?;
    if !is_canonical_lowercase_uuid(&id) || !is_exact_version(&version) {
        return Err(AppError::input(
            "IDENTITY_INVALID",
            "Provide a Source UUID and an exact version in 00.00.000 format.",
        ));
    }
    let output_raw = require_text(parsed.singles.get("output"), "--output")?;
    let destination = resolve_path(cwd, &output_raw);
    require_unused_path(&destination)?;

    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let session = resolve_user_session(
        &runtime,
        transport,
        DEFAULT_TIMEOUT_MS,
        false,
        SystemTime::now(),
    )?;
    let mut pinned_token = session.access_token.clone();
    let page = dataset_read_page(
        "source",
        &DatasetQueryParams {
            id: Some(&id),
            version: Some(&version),
            owner: None,
            state: None,
            limit: 1,
            offset: 0,
            include_content: true,
            omit_exact_count: false,
        },
        &runtime,
        transport,
        &mut pinned_token,
        false,
        false,
    )?;
    let row = page.records.first().ok_or_else(|| {
        AppError::input_cat(
            "DATASET_NOT_FOUND",
            "Source version is missing or not visible.",
            CommandErrorCategory::NotFoundOrNotVisible,
        )
    })?;
    let content = row.content.as_ref().unwrap();
    let content_id = content
        .get("sourceDataSet")
        .and_then(|s| s.get("sourceInformation"))
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(|d| d.get("common:UUID"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let content_ver = content
        .get("sourceDataSet")
        .and_then(|s| s.get("administrativeInformation"))
        .and_then(|a| a.get("publicationAndOwnership"))
        .and_then(|p| p.get("common:dataSetVersion"))
        .and_then(Value::as_str)
        .map(str::trim);
    if content_id
        .as_deref()
        .is_some_and(|cid| !cid.is_empty() && cid != id)
        || content_ver.is_some_and(|cv| !cv.is_empty() && cv != version)
    {
        return Err(AppError::input_cat(
            "SOURCE_IDENTITY_MISMATCH",
            "Source content conflicts with the requested version.",
            CommandErrorCategory::Precondition,
        ));
    }

    let keys = source_attachment_keys(content)?;
    let parent = destination.parent().unwrap_or(cwd);
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = parent.join(format!(".source-download-{}-{seq}", std::process::id()));
    fs::create_dir(&staging).map_err(|_| {
        AppError::input_cat(
            "OUTPUT_UNAVAILABLE",
            "Could not create staging directory in output parent.",
            CommandErrorCategory::Precondition,
        )
    })?;

    let headers = vec![
        ("Accept".to_string(), "*/*".to_string()),
        ("Accept-Encoding".to_string(), "identity".to_string()),
        (
            "Authorization".to_string(),
            format!("Bearer {}", session.access_token),
        ),
        ("apikey".to_string(), runtime.publishable_key.clone()),
    ];

    let download_result = (|| -> Result<Vec<Value>, AppError> {
        let mut files = Vec::with_capacity(keys.len());
        for (source_uri, key) in keys {
            let suffix = safe_attachment_suffix(&key);
            let filename = format!("{:04}{suffix}", files.len() + 1);
            let url = format!(
                "{}/storage/v1/object/external_docs/{key}",
                session.project_base_url
            );
            let resp = transport.request_raw(
                "GET",
                &url,
                &headers,
                None,
                HttpRequestOptions {
                    timeout_ms: 60_000,
                    max_bytes: None,
                    allow_redirects: false,
                },
            )?;
            let ct = resp
                .headers
                .get("content-type")
                .map(|s| {
                    s.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                })
                .unwrap_or_default();
            if resp.status != 200
                || !is_valid_mime_type(&ct)
                || resp.headers.contains_key("content-range")
            {
                return Err(AppError::input_cat(
                    "SOURCE_ATTACHMENT_UNAVAILABLE",
                    "An attachment is missing, inaccessible or incomplete.",
                    CommandErrorCategory::Precondition,
                ));
            }
            let advertised = resp
                .headers
                .get("content-length")
                .and_then(|s| s.trim().parse::<usize>().ok());
            if resp.body.is_empty() || advertised.is_some_and(|n| n != resp.body.len()) {
                return Err(AppError::input_cat(
                    "SOURCE_ATTACHMENT_INCOMPLETE",
                    "Attachment is empty or does not match its advertised length.",
                    CommandErrorCategory::Precondition,
                ));
            }
            let staged_file = staging.join(&filename);
            write_staged_attachment_file(&staged_file, &resp.body)?;
            let mut hasher = Sha256::new();
            hasher.update(&resp.body);
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(64);
            for b in digest {
                hex.push_str(&format!("{b:02x}"));
            }
            files.push(json!({
                "source_uri": source_uri,
                "path": destination.join(&filename).to_string_lossy(),
                "bytes": resp.body.len(),
                "sha256": hex,
                "content_type": ct,
            }));
        }
        finalize_staged_dir(&staging, &destination)?;
        Ok(files)
    })();

    let files = match download_result {
        Ok(f) => f,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    };

    value.context = json!({
        "environment": page.environment,
        "actor": { "status": "not_independently_verified" },
        "effectiveInput": { "id": id, "version": version, "output": output_raw },
        "defaultedInputs": {},
        "observation": { "source": "remote", "time": format_utc_iso8601(SystemTime::now()) },
    });
    value.outcome = "attachments_downloaded".to_string();
    value.summary = format!("Downloaded {} distinct Source attachment(s).", files.len());
    value.artifacts = files
        .iter()
        .map(|f| crate::envelope::ArtifactRecord {
            path: f["path"].as_str().unwrap().to_string(),
            bytes: f["bytes"].as_u64().unwrap() as usize,
            purpose: "Source attachment".to_string(),
        })
        .collect();
    value.data = json!({
        "subject": { "type": "source", "id": id, "version": version },
        "files": files,
    });
    value.completeness = json!({
        "scope": "current_source_attachments",
        "returned": files.len(),
        "snapshot": false,
        "notChecked": ["publisher_digest"],
    });
    Ok(())
}

// --- Remote model graph / prepare dependency lookup ---

pub fn load_remote_dataset_exact(
    dataset_type: &str,
    id: &str,
    version: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<(Option<Value>, String), AppError> {
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let page = dataset_read_page(
        dataset_type,
        &DatasetQueryParams {
            id: Some(id),
            version: Some(version),
            owner: None,
            state: None,
            limit: 1,
            offset: 0,
            include_content: true,
            omit_exact_count: false,
        },
        &runtime,
        transport,
        &mut token,
        true,
        true,
    )?;
    let doc = page.records.into_iter().next().and_then(|r| r.content);
    Ok((doc, page.environment))
}

// --- Online validation: remote Flow names, annual evidence, and reference verification ---

fn table_from_type_str(value: Option<&str>) -> Option<&'static str> {
    let raw = value?;
    let norm = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    match norm.as_str() {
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

fn table_from_path(path: &str) -> Option<&'static str> {
    let tail = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    if tail.ends_with("referenceToFlowDataSet") {
        Some("flows")
    } else if tail.ends_with("referenceToProcess") || tail.ends_with("referenceToResultingProcess")
    {
        Some("processes")
    } else if tail.ends_with("referenceToFlowPropertyDataSet") {
        Some("flowproperties")
    } else if tail.ends_with("referenceToReferenceUnitGroup") {
        Some("unitgroups")
    } else if tail.ends_with("referenceToLCIAMethodDataSet") {
        Some("lciamethods")
    } else if tail.ends_with("referenceToDataSource")
        || tail.ends_with("referenceToExternalDocumentation")
        || tail.ends_with("referenceToDataSetFormat")
        || tail.ends_with("referenceToComplianceSystem")
        || tail.ends_with("referenceToDataSetUseApproval")
    {
        Some("sources")
    } else if tail.ends_with("referenceToContact")
        || tail.ends_with("referenceToCommissioner")
        || tail.contains("referenceToPersonOrEntity")
        || tail.ends_with("referenceToNameOfReviewerAndInstitution")
    {
        Some("contacts")
    } else {
        None
    }
}

fn is_foundry_trace_path(path: &str) -> bool {
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect();
    segments.iter().any(|s| s == "common:other")
        && segments
            .iter()
            .any(|s| s.starts_with("tiangongfoundry:") && s.to_ascii_lowercase().contains("trace"))
}

fn short_desc_text(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Array(arr) => arr.iter().find_map(|item| short_desc_text(Some(item))),
        Value::Object(obj) => obj
            .get("#text")
            .or_else(|| obj.get("text"))
            .or_else(|| obj.get("value"))
            .and_then(|v| match v {
                Value::String(s) => {
                    let t = s.trim();
                    (!t.is_empty()).then(|| t.to_string())
                }
                _ => None,
            }),
        _ => None,
    }
}

fn first_non_empty_str(vals: &[Option<&Value>]) -> Option<String> {
    for val in vals.iter().flatten() {
        match val {
            Value::String(s) => {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
            Value::Number(n) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone)]
struct RemoteRef {
    role: &'static str,
    table: Option<&'static str>,
    ref_type: Option<String>,
    id: Option<String>,
    version: Option<String>,
    path: String,
    short_description: Option<String>,
}

fn collect_remote_refs_for_candidate(content: &Value) -> Vec<RemoteRef> {
    let mut refs = Vec::new();
    let descriptors = [
        (
            "processDataSet",
            "processes",
            "process data set",
            "processInformation",
        ),
        ("flowDataSet", "flows", "flow data set", "flowInformation"),
        (
            "lifeCycleModelDataSet",
            "lifecyclemodels",
            "life cycle model data set",
            "lifeCycleModelInformation",
        ),
        (
            "sourceDataSet",
            "sources",
            "source data set",
            "sourceInformation",
        ),
        (
            "contactDataSet",
            "contacts",
            "contact data set",
            "contactInformation",
        ),
        (
            "flowPropertyDataSet",
            "flowproperties",
            "flow property data set",
            "flowPropertiesInformation",
        ),
        (
            "unitGroupDataSet",
            "unitgroups",
            "unit group data set",
            "unitGroupInformation",
        ),
        (
            "LCIAMethodDataSet",
            "lciamethods",
            "LCIA method data set",
            "LCIAMethodInformation",
        ),
    ];
    for (wrapper, table, dtype, info_k) in descriptors {
        if let Some(root) = content.get(wrapper).and_then(Value::as_object) {
            let dsi = root
                .get(info_k)
                .and_then(|i| i.get("dataSetInformation"))
                .and_then(Value::as_object);
            let pao = root
                .get("administrativeInformation")
                .and_then(|a| a.get("publicationAndOwnership"))
                .and_then(Value::as_object);
            refs.push(RemoteRef {
                role: "root",
                table: Some(table),
                ref_type: Some(dtype.to_string()),
                id: first_non_empty_str(&[dsi.and_then(|d| d.get("common:UUID"))]),
                version: first_non_empty_str(&[pao.and_then(|p| p.get("common:dataSetVersion"))]),
                path: format!("/{wrapper}"),
                short_description: short_desc_text(
                    dsi.and_then(|d| d.get("name").or_else(|| d.get("shortName"))),
                ),
            });
            break;
        }
    }

    fn walk(value: &Value, path: &str, out: &mut Vec<RemoteRef>) {
        if is_foundry_trace_path(path) {
            return;
        }
        match value {
            Value::Array(arr) => {
                for (i, item) in arr.iter().enumerate() {
                    walk(item, &format!("{path}/{i}"), out);
                }
            }
            Value::Object(map) => {
                if let Some(id) = first_non_empty_str(&[
                    map.get("@refObjectId"),
                    map.get("refObjectId"),
                    map.get("id"),
                ]) {
                    let ref_type = first_non_empty_str(&[map.get("@type"), map.get("type")]);
                    let table =
                        table_from_type_str(ref_type.as_deref()).or_else(|| table_from_path(path));
                    out.push(RemoteRef {
                        role: "reference",
                        table,
                        ref_type,
                        id: Some(id),
                        version: first_non_empty_str(&[map.get("@version"), map.get("version")]),
                        path: path.to_string(),
                        short_description: short_desc_text(map.get("common:shortDescription")),
                    });
                }
                if let Some(flow_uuid) = first_non_empty_str(&[map.get("@flowUUID")]) {
                    out.push(RemoteRef {
                        role: "reference",
                        table: Some("flows"),
                        ref_type: Some("flow data set".to_string()),
                        id: Some(flow_uuid),
                        version: first_non_empty_str(&[map.get("@version"), map.get("version")]),
                        path: format!("{path}/@flowUUID"),
                        short_description: None,
                    });
                }
                for (k, v) in map {
                    let esc = k.replace('~', "~0").replace('/', "~1");
                    walk(v, &format!("{path}/{esc}"), out);
                }
            }
            _ => {}
        }
    }
    walk(content, "", &mut refs);
    refs
}

fn compare_versions(left: Option<&str>, right: Option<&str>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(l), Some(r)) => {
            let lp: Vec<&str> = l.split(['.', '_', '-']).collect();
            let rp: Vec<&str> = r.split(['.', '_', '-']).collect();
            let n = lp.len().max(rp.len());
            for i in 0..n {
                let a = lp.get(i).copied().unwrap_or("0");
                let b = rp.get(i).copied().unwrap_or("0");
                let ord = match (a.parse::<i64>(), b.parse::<i64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    _ => a.cmp(b),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        }
    }
}

fn is_preceding_version_path(path: &str) -> bool {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&last) = segs.last() else {
        return false;
    };
    let target = if last.bytes().all(|b| b.is_ascii_digit()) && segs.len() >= 2 {
        segs[segs.len() - 2]
    } else {
        last
    };
    target == "referenceToPrecedingDataSetVersion"
        || target.ends_with(":referenceToPrecedingDataSetVersion")
        || target.ends_with(".referenceToPrecedingDataSetVersion")
}

struct RemoteLookupResult {
    exact_version: Option<String>,
    latest_version: Option<String>,
    exact_url: Option<String>,
    latest_url: String,
}

fn lookup_remote_ref(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    access_token: &mut String,
    table: &str,
    id: &str,
    version: Option<&str>,
) -> Result<RemoteLookupResult, AppError> {
    let make_url = |ver: Option<&str>| {
        let mut u = Url::parse(&format!("{}/{table}", runtime.rest_base_url)).unwrap();
        {
            let mut pairs = u.query_pairs_mut();
            pairs.append_pair("select", "id,version");
            pairs.append_pair("id", &format!("eq.{id}"));
            if let Some(v) = ver {
                pairs.append_pair("version", &format!("eq.{v}"));
            } else {
                pairs.append_pair("state_code", "eq.100");
                pairs.append_pair("order", "version.desc");
                pairs.append_pair("limit", "1");
            }
        }
        u.to_string()
    };
    let display_url = |ver: Option<&str>| {
        let mut u = Url::parse(&format!("{}/{table}", runtime.rest_base_url)).unwrap();
        {
            let mut pairs = u.query_pairs_mut();
            pairs.append_pair("id", &format!("eq.{id}"));
            if let Some(v) = ver {
                pairs.append_pair("version", &format!("eq.{v}"));
            } else {
                pairs.append_pair("state_code", "eq.100");
                pairs.append_pair("order", "version.desc");
                pairs.append_pair("limit", "1");
            }
        }
        u.to_string()
    };
    let mut query_first_version = |u: &str| -> Result<Option<String>, AppError> {
        let resp = postgrest_get_with_auth_retry(
            runtime,
            transport,
            access_token,
            true,
            u,
            None,
            false,
            true,
            true,
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(AppError::cli("REMOTE_REQUEST_FAILED", "lookup failed", 1));
        }
        let val: Value = serde_json::from_str(&resp.body)
            .map_err(|_| AppError::cli("REMOTE_INVALID_JSON", "bad json", 1))?;
        let rows = val
            .as_array()
            .ok_or_else(|| AppError::cli("REMOTE_INVALID_JSON", "expected array", 1))?;
        Ok(rows.first().and_then(|r| {
            let obj = r.as_object()?;
            let _ = first_non_empty_str(&[obj.get("id")])?;
            first_non_empty_str(&[obj.get("version")])
        }))
    };

    let exact_version = match version {
        Some(v) => query_first_version(&make_url(Some(v)))?,
        None => None,
    };
    let latest_version = query_first_version(&make_url(None))?;
    Ok(RemoteLookupResult {
        exact_version,
        latest_version,
        exact_url: version.map(|v| display_url(Some(v))),
        latest_url: display_url(None),
    })
}

pub fn check_dataset_references(
    content: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<Value, AppError> {
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let refs = collect_remote_refs_for_candidate(content);

    let mut cache: BTreeMap<String, Result<RemoteLookupResult, ()>> = BTreeMap::new();
    for r in &refs {
        if let (Some(table), Some(id)) = (r.table, r.id.as_deref()) {
            let key = format!("{table}:{id}:{}", r.version.as_deref().unwrap_or(""));
            cache.entry(key).or_insert_with(|| {
                lookup_remote_ref(
                    &runtime,
                    transport,
                    &mut token,
                    table,
                    id,
                    r.version.as_deref(),
                )
                .map_err(|_| ())
            });
        }
    }

    let mut checks = Vec::with_capacity(refs.len());
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let mut by_status: Map<String, Value> = Map::new();
    for st in [
        "ok",
        "lookup_failed",
        "missing_dataset",
        "missing_version",
        "owner_mismatch",
        "payload_mismatch",
        "remote_payload_missing",
        "state_code_mismatch",
        "unsupported_type",
        "version_missing",
        "version_outdated",
    ] {
        by_status.insert(st.to_string(), json!(0));
    }
    let mut by_table: Map<String, Value> = Map::new();
    for tbl in [
        "contacts",
        "flowproperties",
        "flows",
        "lciamethods",
        "lifecyclemodels",
        "processes",
        "sources",
        "unitgroups",
    ] {
        by_table.insert(tbl.to_string(), json!(0));
    }

    for r in &refs {
        let (lookup_opt, lookup_failed) = match (r.table, r.id.as_deref()) {
            (Some(table), Some(id)) => {
                let key = format!("{table}:{id}:{}", r.version.as_deref().unwrap_or(""));
                match cache.get(&key).unwrap() {
                    Ok(res) => (Some(res), false),
                    Err(()) => (None, true),
                }
            }
            _ => (None, false),
        };
        let status = if r.table.is_none() || r.id.is_none() {
            "unsupported_type"
        } else if lookup_failed {
            "lookup_failed"
        } else if r.version.is_none() {
            "version_missing"
        } else if r.role == "reference"
            && is_preceding_version_path(&r.path)
            && lookup_opt.is_some_and(|l| l.exact_version.is_some())
        {
            "ok"
        } else if r.role == "root" {
            let l = lookup_opt.unwrap();
            if l.latest_version.is_none() {
                "ok"
            } else if l.exact_version.is_none() {
                match compare_versions(r.version.as_deref(), l.latest_version.as_deref()) {
                    std::cmp::Ordering::Greater => "ok",
                    std::cmp::Ordering::Less => "version_outdated",
                    std::cmp::Ordering::Equal => "missing_version",
                }
            } else if compare_versions(l.latest_version.as_deref(), r.version.as_deref())
                == std::cmp::Ordering::Greater
            {
                "version_outdated"
            } else {
                "ok"
            }
        } else {
            let l = lookup_opt.unwrap();
            if l.latest_version.is_none() && l.exact_version.is_none() {
                "missing_dataset"
            } else if l.exact_version.is_none() {
                "missing_version"
            } else if compare_versions(l.latest_version.as_deref(), r.version.as_deref())
                == std::cmp::Ordering::Greater
            {
                "version_outdated"
            } else {
                "ok"
            }
        };

        let label = format!(
            "{}:{}@{}",
            r.table.or(r.ref_type.as_deref()).unwrap_or("unknown"),
            r.id.as_deref().unwrap_or("-"),
            r.version.as_deref().unwrap_or("-"),
        );
        let message = match status {
            "ok" => format!("Remote dataset reference is resolvable: {label}."),
            "lookup_failed" => format!("Remote lookup failed for dataset reference: {label}."),
            "missing_dataset" => format!("Remote dataset id does not exist: {label}."),
            "missing_version" => format!(
                "Remote dataset id exists, but the requested version does not exist: {label}."
            ),
            "unsupported_type" => {
                format!("Dataset reference type cannot be mapped to a TianGong table: {label}.")
            }
            "version_missing" => format!(
                "Dataset reference is missing @version and cannot pass publish-readiness verification: {label}."
            ),
            _ => format!(
                "Requested dataset version is lower than the latest published version: {label}."
            ),
        };
        let exact_ver = lookup_opt.and_then(|l| l.exact_version.clone());
        let latest_ver = lookup_opt.and_then(|l| l.latest_version.clone());
        let check_val = json!({
            "row_index": 0,
            "role": r.role,
            "table": r.table,
            "type": r.ref_type,
            "id": r.id,
            "version": r.version,
            "path": r.path,
            "short_description": r.short_description,
            "status": status,
            "exact_version": exact_ver,
            "latest_version": latest_ver,
            "exact_source_url": lookup_opt.and_then(|l| l.exact_url.clone()),
            "latest_source_url": lookup_opt.map(|l| l.latest_url.clone()),
            "message": message,
        });
        let cur_st = by_status[status].as_u64().unwrap() + 1;
        by_status.insert(status.to_string(), json!(cur_st));
        if let Some(tbl) = r.table {
            let cur_t = by_table[tbl].as_u64().unwrap() + 1;
            by_table.insert(tbl.to_string(), json!(cur_t));
        }
        if status != "ok" {
            let is_advisory =
                r.role == "reference" && status == "version_outdated" && exact_ver.is_some();
            let entry = json!({
                "code": status,
                "severity": if is_advisory { "warning" } else { "error" },
                "message": message,
                "row_index": 0,
                "role": r.role,
                "table": r.table,
                "id": r.id,
                "version": r.version,
                "latest_version": latest_ver,
                "path": r.path,
            });
            if is_advisory {
                warnings.push(entry);
            } else {
                blockers.push(entry);
            }
        }
        checks.push(check_val);
    }

    let report_status = if blockers.is_empty() {
        "passed_remote_verification"
    } else {
        "blocked_remote_verification"
    };
    Ok(json!({
        "status": report_status,
        "rootPolicy": "candidate",
        "observedAt": format_utc_iso8601(SystemTime::now()),
        "counts": {
            "rows": 1,
            "references": refs.len(),
            "checked": checks.len(),
            "blockers": blockers.len(),
            "by_status": Value::Object(by_status),
            "by_table": Value::Object(by_table),
        },
        "blockers": blockers,
        "warnings": warnings,
        "checks": checks,
    }))
}

#[derive(Debug)]
pub struct RemoteFlowEvidence {
    pub uuid: String,
    pub version: String,
    pub document: Value,
}

#[derive(Debug)]
pub struct FlowLookupFailure {
    pub uuid: String,
    pub version: String,
    pub attempts: usize,
    pub occurrences: Vec<Value>,
    pub http_status: Option<u16>,
    pub service_code: Option<String>,
}

pub fn read_exact_flow_name_evidence_remote(
    unresolved_entries: &[(String, String, String)],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
    max_retries: usize,
    base_delay_ms: u64,
) -> Result<(Vec<RemoteFlowEvidence>, Vec<FlowLookupFailure>), AppError> {
    if unresolved_entries.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;

    let mut grouped: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    let mut order: Vec<(String, String)> = Vec::new();
    for (uuid, version, path) in unresolved_entries {
        let key = (uuid.clone(), version.clone());
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped
            .entry(key)
            .or_default()
            .push(json!({ "candidateIndex": 0, "path": path }));
    }

    let mut evidence = Vec::new();
    let mut failures = Vec::new();
    for (uuid, version) in order {
        let occurrences = grouped.remove(&(uuid.clone(), version.clone())).unwrap();
        let mut url = Url::parse(&format!("{}/flows", runtime.rest_base_url)).unwrap();
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("select", "id,version,json_ordered");
            pairs.append_pair("id", &format!("eq.{uuid}"));
            pairs.append_pair("version", &format!("eq.{version}"));
            pairs.append_pair("limit", "2");
        }
        let url_str = url.to_string();
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            let resp_res = postgrest_get_with_auth_retry(
                &runtime, transport, &mut token, true, &url_str, None, false, true,
                false, // Refresh ONLY on 401, fail closed on 403.
            );
            match resp_res {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    let parsed = serde_json::from_str::<Value>(&resp.body).ok();
                    if let Some(rows) = parsed.as_ref().and_then(Value::as_array) {
                        if let Some(first) = rows.first() {
                            let doc = if rows.len() == 1
                                && first.get("id").and_then(Value::as_str) == Some(uuid.as_str())
                                && first.get("version").and_then(Value::as_str)
                                    == Some(version.as_str())
                            {
                                first.get("json_ordered").cloned().unwrap_or(Value::Null)
                            } else {
                                Value::Null
                            };
                            evidence.push(RemoteFlowEvidence {
                                uuid,
                                version,
                                document: doc,
                            });
                        }
                        break;
                    }
                    failures.push(FlowLookupFailure {
                        uuid,
                        version,
                        attempts: attempt,
                        occurrences,
                        http_status: Some(resp.status),
                        service_code: None,
                    });
                    break;
                }
                Ok(resp) => {
                    let parsed: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
                    let service_code = parsed
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|c| is_safe_service_code(c))
                        .map(ToString::to_string);
                    let retryable = resp.status == 408
                        || resp.status == 429
                        || resp.status >= 500
                        || (resp.status == 400 && service_code.as_deref() == Some("57014"));
                    if !retryable || attempt > max_retries {
                        failures.push(FlowLookupFailure {
                            uuid,
                            version,
                            attempts: attempt,
                            occurrences,
                            http_status: Some(resp.status),
                            service_code,
                        });
                        break;
                    }
                }
                Err(err) => {
                    if err.code == "CLI_OFFLINE_NETWORK_BLOCKED"
                        || err.code.starts_with("SUPABASE_")
                        || err.code.starts_with("OAUTH_")
                    {
                        return Err(err);
                    }
                    let transient = err
                        .details
                        .as_deref()
                        .and_then(|d| d.get("transient"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !transient || attempt > max_retries {
                        failures.push(FlowLookupFailure {
                            uuid,
                            version,
                            attempts: attempt,
                            occurrences,
                            http_status: None,
                            service_code: None,
                        });
                        break;
                    }
                }
            }
            if base_delay_ms > 0 {
                let delay = (base_delay_ms * (1u64 << (attempt - 1))).min(30_000);
                thread::sleep(Duration::from_millis(delay));
            }
        }
    }
    Ok((evidence, failures))
}

pub type AnnualReferenceStep<'a> = dyn FnMut(&[Value]) -> Option<(String, String, String)> + 'a;

pub fn fetch_process_annual_evidence_remote(
    supplied: &[Value],
    verified_flow_docs: &[Value],
    needed_steps: &mut AnnualReferenceStep<'_>,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<Vec<Value>, AppError> {
    assert_online(offline)?;
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let mut token = resolve_access_token(&runtime, transport, false)?;
    let mut documents = Vec::new();
    for _ in 0..3 {
        let Some((dtype, id, version)) = needed_steps(&documents) else {
            break;
        };
        let page = dataset_read_page(
            &dtype,
            &DatasetQueryParams {
                id: Some(&id),
                version: Some(&version),
                owner: None,
                state: None,
                limit: 2,
                offset: 0,
                include_content: true,
                omit_exact_count: false,
            },
            &runtime,
            transport,
            &mut token,
            true,
            true,
        )?;
        if page.records.len() != 1 || page.total != Some(1) {
            return Err(AppError::input(
                "ANNUAL_REFERENCE_UNAVAILABLE",
                format!("Annual evidence needs one readable exact {dtype} {id}@{version}."),
            ));
        }
        documents.push(page.records.into_iter().next().unwrap().content.unwrap());
    }
    let mut verified: BTreeSet<String> = documents.iter().map(sha256_json).collect();
    for doc in verified_flow_docs {
        verified.insert(sha256_json(doc));
    }
    if supplied
        .iter()
        .any(|doc| !verified.contains(&sha256_json(doc)))
    {
        return Err(AppError::input(
            "ANNUAL_REFERENCE_STALE",
            "Local annual evidence differs from current exact reference content. Refresh the reference documents.",
        ));
    }
    Ok(documents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::parse_strict_options;
    use crate::supabase_http::RawHttpResponse;
    use std::cell::RefCell;
    use std::path::PathBuf;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-dsrem-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    struct MockHttp(RefCell<Vec<Result<RawHttpResponse, AppError>>>);
    impl HttpTransport for MockHttp {
        fn request_raw(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            self.0.borrow_mut().remove(0)
        }
    }

    fn ok_json(body: Value, extra: &[(&str, &str)]) -> Result<RawHttpResponse, AppError> {
        let mut headers =
            BTreeMap::from([("content-type".to_string(), "application/json".to_string())]);
        for (k, v) in extra {
            headers.insert((*k).to_string(), (*v).to_string());
        }
        Ok(RawHttpResponse {
            status: 200,
            headers,
            body: body.to_string().into_bytes(),
        })
    }

    fn tok_env() -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok".to_string()),
        ])
    }

    fn auth_ok(uid: &str) -> Result<RawHttpResponse, AppError> {
        ok_json(
            json!({"id": uid, "role": "authenticated", "email": "u@example.com"}),
            &[],
        )
    }

    fn sample_process(id: &str, ver: &str) -> Value {
        json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": {
                            "baseName": [{"@xml:lang": "en", "#text": "Steel"}],
                            "treatmentStandardsRoutes": [{"@xml:lang": "zh", "#text": "电弧炉"}]
                        },
                        "classificationInformation": {
                            "common:classification": {
                                "common:class": [
                                    {"@level": "0", "@classId": "C", "#text": "Manufacturing"},
                                    {"@level": "1", "@classId": "C24", "#text": "Metals"}
                                ]
                            }
                        }
                    },
                    "quantitativeReference": { "referenceToReferenceFlow": "0" },
                    "technology": { "technologyDescriptionAndIncludedProcesses": "EAF route. Second." }
                },
                "modellingAndValidation": {
                    "LCIMethodAndAllocation": { "typeOfDataSet": "Unit process, single operation" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": ver }
                },
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "referenceToFlowDataSet": {
                            "@type": "flow data set",
                            "@refObjectId": "11111111-1111-4111-8111-111111111111",
                            "@version": "01.00.000",
                            "common:shortDescription": [{"@xml:lang": "en", "#text": "Steel flow"}]
                        }
                    }]
                }
            }
        })
    }

    #[test]
    fn dataset_remote_helpers_discover_search_results_stats_attachments_and_refs() {
        let dir = temp_dir("all");
        let env = tok_env();
        let uid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let pid = "11111111-1111-4111-8111-111111111111";
        let rid = "22222222-2222-4222-8222-222222222222";
        let pub_id = "33333333-3333-4333-8333-333333333333";
        let rev_id = "44444444-4444-4444-8444-444444444444";

        for dt in [
            "flow",
            "process",
            "model",
            "source",
            "contact",
            "flowproperty",
            "unitgroup",
            "lciamethod",
        ] {
            assert!(!dataset_table(dt).is_empty());
            assert!(!dataset_kind(dt).is_empty());
            assert!(!dataset_wrapper(dt).is_empty());
            assert!(!information_key(dt).is_empty());
        }
        assert!(is_exact_version("01.00.000"));
        assert!(!is_exact_version("1.0.0"));
        assert!(is_uuid_any_version(pid));
        assert!(!is_uuid_any_version("short"));
        assert!(!is_uuid_any_version("11111111x1111-4111-8111-111111111111"));
        assert!(!is_uuid_any_version("11111111-1111-4111-8111-11111111111Z"));
        assert_eq!(parse_content_range_total(Some("0-0/5")), Some(5));
        assert_eq!(parse_content_range_total(Some("0-0/*")), None);
        assert_eq!(parse_content_range_total(None), None);
        assert!(positive_limit(Some(&"0".to_string())).is_err());

        // Discover: get (found with fields=exchanges, not found), list (omit_exact_count >limit, empty, total, probe), versions.
        let pdoc = sample_process(pid, "01.00.000");
        let http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!([{
                    "id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100,
                    "modified_at": "2026-01-01T00:00:00Z", "json": pdoc, "model_id": rid, "model_version": "01.00.000"
                }]),
                &[("content-range", "0-0/1")],
            ),
            // get not found
            auth_ok(uid),
            ok_json(json!([]), &[("content-range", "*/0")]),
            // list with 2 rows when limit=1 -> hasMore=true
            auth_ok(uid),
            ok_json(
                json!([
                    {"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null, "json": pdoc},
                    {"id": rid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null, "json": pdoc}
                ]),
                &[],
            ),
            // list with 1 row and no content-range -> triggers probe returning 1 row
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null}]),
                &[],
            ),
            ok_json(json!([{"id": rid}]), &[]),
            // list with 0 rows
            auth_ok(uid),
            ok_json(json!([]), &[]),
            // list with content-range total
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null}]),
                &[("content-range", "0-0/2")],
            ),
            // versions
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null}]),
                &[("content-range", "0-0/1")],
            ),
        ]));
        let mut parsed_owner = None;
        let opts_get = parse_strict_options(
            &s(&[
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--fields",
                "exchanges,content",
            ]),
            &["id", "version", "fields"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut res_get = CommandResult::new("dataset process get");
        let _ = apply_dataset_discover_action(
            "process",
            "get",
            &opts_get,
            &dir,
            &env,
            false,
            false,
            &http,
            &mut res_get,
            &mut parsed_owner,
        )
        .unwrap();
        assert_eq!(res_get.status, "completed");
        assert!(res_get.data["exchanges"].is_object());

        let opts_get_nf = parse_strict_options(
            &s(&["--id", pid, "--version", "latest"]),
            &["id", "version", "fields"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut res_nf = CommandResult::new("dataset process get");
        let _ = apply_dataset_discover_action(
            "process",
            "get",
            &opts_get_nf,
            &dir,
            &env,
            false,
            false,
            &http,
            &mut res_nf,
            &mut parsed_owner,
        )
        .unwrap();
        assert_eq!(res_nf.status, "failed");

        let opts_list = parse_strict_options(
            &s(&[
                "--owner", uid, "--state", "100", "--limit", "1", "--fields", "content",
            ]),
            &["owner", "state", "limit", "cursor", "fields"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut res_list = CommandResult::new("dataset process list");
        let _ = apply_dataset_discover_action(
            "process",
            "list",
            &opts_list,
            &dir,
            &env,
            false,
            false,
            &http,
            &mut res_list,
            &mut parsed_owner,
        )
        .unwrap();
        assert_eq!(res_list.completeness["hasMore"], json!(true));
        assert!(!res_list.next_actions.is_empty());

        for _ in 0..3 {
            let opts_l = parse_strict_options(
                &s(&["--limit", "1"]),
                &["owner", "state", "limit", "cursor", "fields"],
                &[],
                &[],
                "bad",
            )
            .unwrap();
            let mut rl = CommandResult::new("dataset process list");
            let _ = apply_dataset_discover_action(
                "process",
                "list",
                &opts_l,
                &dir,
                &env,
                false,
                false,
                &http,
                &mut rl,
                &mut parsed_owner,
            )
            .unwrap();
        }
        let opts_ver = parse_strict_options(
            &s(&["--id", pid]),
            &["id", "limit", "cursor", "fields"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut res_ver = CommandResult::new("dataset process versions");
        let _ = apply_dataset_discover_action(
            "process",
            "versions",
            &opts_ver,
            &dir,
            &env,
            false,
            false,
            &http,
            &mut res_ver,
            &mut parsed_owner,
        )
        .unwrap();
        assert_eq!(res_ver.outcome, "datasets_listed");

        // Remote list-references (found with next cursor, not found, latest rejected).
        let lr_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "json": pdoc}]),
                &[("content-range", "0-0/1")],
            ),
            auth_ok(uid),
            ok_json(json!([]), &[("content-range", "*/0")]),
        ]));
        let opts_lr = parse_strict_options(
            &s(&["--id", pid, "--version", "01.00.000", "--limit", "1"]),
            &["id", "version", "limit", "cursor"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut r_lr = CommandResult::new("dataset process list-references");
        let _ = apply_dataset_list_references_remote_action(
            "process", &opts_lr, &dir, &env, false, false, &lr_http, &mut r_lr,
        )
        .unwrap();
        assert_eq!(r_lr.outcome, "references_listed");
        let mut r_lr_nf = CommandResult::new("dataset process list-references");
        let _ = apply_dataset_list_references_remote_action(
            "process",
            &opts_lr,
            &dir,
            &env,
            false,
            false,
            &lr_http,
            &mut r_lr_nf,
        )
        .unwrap();
        assert_eq!(r_lr_nf.status, "failed");
        let opts_lr_latest = parse_strict_options(
            &s(&["--id", pid, "--version", "latest"]),
            &["id", "version", "limit", "cursor"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        assert_eq!(
            apply_dataset_list_references_remote_action(
                "process",
                &opts_lr_latest,
                &dir,
                &env,
                false,
                false,
                &lr_http,
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "EXACT_VERSION_REQUIRED"
        );

        // Search: process public + source current-user + errors.
        let search_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!({"data": [{"id": pid, "version": "01.00.000", "json": pdoc, "combined_score": 0.9, "state_code": 100}]}),
                &[],
            ),
            auth_ok(uid),
            ok_json(json!([]), &[]),
            auth_ok(uid),
            Ok(RawHttpResponse {
                status: 500,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            }),
            auth_ok(uid),
            ok_json(json!({"bad": true}), &[]),
        ]));
        let opts_sp = parse_strict_options(
            &s(&["--query", "steel", "--scope", "public", "--state", "100"]),
            &["query", "scope", "state", "limit"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut rs = CommandResult::new("dataset process search");
        let _ = apply_dataset_search_action(
            "process",
            &opts_sp,
            &dir,
            &env,
            false,
            &search_http,
            &mut rs,
        )
        .unwrap();
        assert_eq!(rs.outcome, "candidates_returned");
        let opts_ss = parse_strict_options(
            &s(&["--query", "ref", "--limit", "5"]),
            &["query", "scope", "state", "limit"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut rs2 = CommandResult::new("dataset source search");
        let _ = apply_dataset_search_action(
            "source",
            &opts_ss,
            &dir,
            &env,
            false,
            &search_http,
            &mut rs2,
        )
        .unwrap();
        assert!(
            apply_dataset_search_action(
                "source",
                &opts_ss,
                &dir,
                &env,
                false,
                &search_http,
                &mut rs2
            )
            .is_err()
        );
        assert!(
            apply_dataset_search_action(
                "source",
                &opts_ss,
                &dir,
                &env,
                false,
                &search_http,
                &mut rs2
            )
            .is_err()
        );
        let opts_bad_sc = parse_strict_options(
            &s(&["--query", "q", "--scope", "bad"]),
            &["query", "scope", "state", "limit"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        assert_eq!(
            apply_dataset_search_action(
                "process",
                &opts_bad_sc,
                &dir,
                &env,
                false,
                &search_http,
                &mut rs
            )
            .unwrap_err()
            .code,
            "SEARCH_SCOPE_INVALID"
        );
        let opts_bad_st = parse_strict_options(
            &s(&["--query", "q", "--scope", "public", "--state", "20"]),
            &["query", "scope", "state", "limit"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        assert_eq!(
            apply_dataset_search_action(
                "process",
                &opts_bad_st,
                &dir,
                &env,
                false,
                &search_http,
                &mut rs
            )
            .unwrap_err()
            .code,
            "SEARCH_STATE_INVALID"
        );

        // Process results & get-result (results list, overview, lcia, lci multi-page, 409 retry).
        let qref = json!({
            "value": 1.0,
            "amountField": "resultingAmount",
            "flowId": pid,
            "flowVersion": "01.00.000",
            "direction": "Output",
            "unit": {
                "flowPropertyId": pid,
                "flowPropertyVersion": "01.00.000",
                "unitGroupId": pid,
                "unitGroupVersion": "01.00.000",
                "internalId": "0",
                "name": "kg"
            }
        });
        let direct_row = json!({
            "uuid": rid, "version": "01.00.000", "relationKind": "direct",
            "lciAvailable": true, "lciaAvailable": true,
            "quantitativeReference": qref
        });
        let pub_obj = json!({ "publicationId": pub_id });
        let env_wrap = |d: Value| {
            ok_json(
                json!({
                    "ok": true,
                    "data": {
                        "schemaVersion": "result.query.response.v2",
                        "publicationId": pub_id,
                        "runtimeRevision": rev_id,
                        "result": { "uuid": rid, "version": "01.00.000" },
                        "data": d
                    }
                }),
                &[],
            )
        };
        let res_http = MockHttp(RefCell::new(vec![
            // results list (with 409 retry first)
            auth_ok(uid),
            Ok(RawHttpResponse {
                status: 409,
                headers: BTreeMap::new(),
                body: json!({"error": {"code": "PUBLICATION_CHANGED"}})
                    .to_string()
                    .into_bytes(),
            }),
            ok_json(
                json!({"ok": true, "data": {"publication": pub_obj, "results": [direct_row], "nextResultKey": null}}),
                &[],
            ),
            // get-result overview
            auth_ok(uid),
            ok_json(
                json!({"ok": true, "data": {"publication": pub_obj, "results": [direct_row], "nextResultKey": null}}),
                &[],
            ),
            env_wrap(json!({"result": direct_row, "lciAvailable": true, "lciaAvailable": true})),
            // get-result lcia
            auth_ok(uid),
            ok_json(
                json!({"ok": true, "data": {"publication": pub_obj, "results": [direct_row], "nextResultKey": null}}),
                &[],
            ),
            env_wrap(
                json!({"result": direct_row, "impacts": [{"amount": 2.5, "method": {"id": pid, "version": "01.00.000", "unit": "kg CO2 eq"}}]}),
            ),
            // get-result lci (2 pages)
            auth_ok(uid),
            ok_json(
                json!({"ok": true, "data": {"publication": pub_obj, "results": [direct_row], "nextResultKey": null}}),
                &[],
            ),
            env_wrap(
                json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": qref, "amount": 1.0}], "nextCursor": "c1"}),
            ),
            env_wrap(
                json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": {"flowId": rid, "flowVersion": "01.00.000", "direction": "Input", "unit": qref["unit"]}, "amount": 0.5}], "nextCursor": null}),
            ),
            // 404
            auth_ok(uid),
            Ok(RawHttpResponse {
                status: 404,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            }),
        ]));
        let opts_rlist = parse_strict_options(
            &s(&["--id", pid, "--version", "01.00.000"]),
            &["id", "version"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut r_out = CommandResult::new("dataset process results");
        let _ = apply_dataset_process_results_action(
            "results",
            &opts_rlist,
            &dir,
            &env,
            false,
            &res_http,
            &mut r_out,
        )
        .unwrap();
        assert_eq!(r_out.outcome, "result_candidates_returned");
        for args in [
            vec![
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--result-id",
                rid,
                "--kind",
                "overview",
            ],
            vec!["--id", pid, "--version", "01.00.000", "--kind", "lcia"],
            vec![
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--kind",
                "lci",
                "--output",
                "out.json",
                "--max-items",
                "10",
            ],
        ] {
            let o = parse_strict_options(
                &s(&args),
                &["id", "version", "result-id", "kind", "max-items", "output"],
                &[],
                &[],
                "bad",
            )
            .unwrap();
            let mut ro = CommandResult::new("dataset process get-result");
            let _ = apply_dataset_process_results_action(
                "get-result",
                &o,
                &dir,
                &env,
                false,
                &res_http,
                &mut ro,
            )
            .unwrap();
            assert_eq!(ro.outcome, "published_result_read");
        }
        assert_eq!(
            apply_dataset_process_results_action(
                "results",
                &opts_rlist,
                &dir,
                &env,
                false,
                &res_http,
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "PROCESS_RESULT_UNAVAILABLE"
        );
        // Input validation errors on get-result.
        for (bad_args, code) in [
            (
                vec!["--id", "bad", "--version", "01.00.000"],
                "PROCESS_RESULT_SOURCE_INVALID",
            ),
            (
                vec!["--id", pid, "--version", "01.00.000", "--result-id", "bad"],
                "PROCESS_RESULT_SELECTION_INVALID",
            ),
            (
                vec!["--id", pid, "--version", "01.00.000", "--kind", "bad"],
                "PROCESS_RESULT_KIND_INVALID",
            ),
            (
                vec!["--id", pid, "--version", "01.00.000", "--max-items", "0"],
                "PROCESS_RESULT_BUDGET_INVALID",
            ),
            (
                vec!["--id", pid, "--version", "01.00.000", "--kind", "lci"],
                "OUTPUT_REQUIRED",
            ),
        ] {
            let o = parse_strict_options(
                &s(&bad_args),
                &["id", "version", "result-id", "kind", "max-items", "output"],
                &[],
                &[],
                "bad",
            )
            .unwrap();
            assert_eq!(
                apply_dataset_process_results_action(
                    "get-result",
                    &o,
                    &dir,
                    &env,
                    false,
                    &res_http,
                    &mut CommandResult::new("x"),
                )
                .unwrap_err()
                .code,
                code
            );
        }

        // Statistics (current-user scope with classification + state grouping).
        let stat_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "modified_at": null, "json": pdoc}]),
                &[("content-range", "0-0/1")],
            ),
        ]));
        let opts_st = parse_strict_options(
            &s(&[
                "--scope",
                "current-user",
                "--state",
                "100",
                "--group-by",
                "state,classification",
                "--max-rows",
                "10",
            ]),
            &["input", "scope", "owner", "state", "group-by", "max-rows"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut r_st = CommandResult::new("dataset process statistics");
        let mut empty_stdin = std::io::Cursor::new(Vec::<u8>::new());
        let (st_data, _) = apply_dataset_process_statistics_action(
            &opts_st,
            &dir,
            &env,
            false,
            &mut empty_stdin,
            &stat_http,
            &mut r_st,
        )
        .unwrap();
        assert_eq!(st_data["total_process_rows"], json!(1));
        assert_eq!(st_data["unit_process_rows"], json!(1));
        assert_eq!(st_data["domain_count_primary"], json!(1));
        assert_eq!(st_data["craft_count"], json!(1));
        assert_eq!(st_data["product_count"], json!(1));

        // Source attachment download.
        let src_doc = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": pid,
                        "referenceToDigitalFile": [
                            {"@uri": "../external_docs/folder/spec file.pdf"},
                            {"@uri": "../external_docs/raw.weird"}
                        ]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let dl_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "json": src_doc}]),
                &[("content-range", "0-0/1")],
            ),
            Ok(RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([
                    (
                        "content-type".to_string(),
                        "application/pdf; charset=utf-8".to_string(),
                    ),
                    ("content-length".to_string(), "5".to_string()),
                ]),
                body: b"%PDF-".to_vec(),
            }),
            Ok(RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/octet-stream".to_string(),
                )]),
                body: b"abc".to_vec(),
            }),
        ]));
        let dl_out = dir.join("attachments");
        let opts_dl = parse_strict_options(
            &s(&[
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--output",
                dl_out.to_str().unwrap(),
            ]),
            &["id", "version", "output"],
            &[],
            &[],
            "bad",
        )
        .unwrap();
        let mut r_dl = CommandResult::new("dataset source download-attachments");
        apply_dataset_source_download_attachments_action(
            &opts_dl, &dir, &env, false, &dl_http, &mut r_dl,
        )
        .unwrap();
        assert_eq!(r_dl.outcome, "attachments_downloaded");
        assert!(dl_out.join("0001.pdf").is_file());
        assert!(dl_out.join("0002.bin").is_file());
        // Existing destination fails closed.
        assert_eq!(
            apply_dataset_source_download_attachments_action(
                &opts_dl, &dir, &env, false, &dl_http, &mut r_dl,
            )
            .unwrap_err()
            .code,
            "OUTPUT_EXISTS"
        );

        // Remote reference check + remote exact flow evidence + annual evidence.
        let ref_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            // root exact & latest
            ok_json(json!([]), &[]),
            ok_json(json!([]), &[]),
            // flow exact & latest (outdated -> advisory warning)
            ok_json(json!([{"id": pid, "version": "01.00.000"}]), &[]),
            ok_json(json!([{"id": pid, "version": "02.00.000"}]), &[]),
        ]));
        let ref_rep = check_dataset_references(&pdoc, &dir, &env, false, &ref_http).unwrap();
        assert_eq!(ref_rep["status"], json!("passed_remote_verification"));
        assert_eq!(ref_rep["warnings"].as_array().unwrap().len(), 1);

        let flow_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            Ok(RawHttpResponse {
                status: 503,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            }),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "json_ordered": {"flowDataSet": {}}}]),
                &[],
            ),
        ]));
        let (evs, fails) = read_exact_flow_name_evidence_remote(
            &[(
                pid.to_string(),
                "01.00.000".to_string(),
                "exchanges.0".to_string(),
            )],
            &dir,
            &env,
            false,
            &flow_http,
            2,
            0,
        )
        .unwrap();
        assert_eq!(evs.len(), 1);
        assert!(fails.is_empty());

        let ann_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!([{"id": pid, "version": "01.00.000", "json": {"flowDataSet": {}}}]),
                &[("content-range", "0-0/1")],
            ),
        ]));
        let mut step_called = false;
        let ann_docs = fetch_process_annual_evidence_remote(
            &[],
            &[],
            &mut |_| {
                if !step_called {
                    step_called = true;
                    Some(("flow".to_string(), pid.to_string(), "01.00.000".to_string()))
                } else {
                    None
                }
            },
            &dir,
            &env,
            false,
            &ann_http,
        )
        .unwrap();
        assert_eq!(ann_docs.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dataset_remote_exhaustive_edge_and_error_coverage() {
        let dir = temp_dir("edges");
        let uid = "11111111-1111-4111-8111-111111111111";
        let pid = "22222222-2222-4222-8222-222222222222";
        let fid = "33333333-3333-4333-8333-333333333333";
        let rid = "44444444-4444-4444-8444-444444444444";
        let rid2 = "55555555-5555-4555-8555-555555555555";
        let pub_id = "66666666-6666-4666-8666-666666666666";
        let pub_id2 = "77777777-7777-4777-8777-777777777777";
        let rev_id = "88888888-8888-4888-8888-888888888888";
        let rev_id2 = "99999999-9999-4999-8999-999999999999";

        let env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:54321/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
            (
                "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig123456".to_string(),
            ),
        ]);
        let bad_env = BTreeMap::from([("TIANGONG_LCA_AUTH_MODE".to_string(), "bogus".to_string())]);
        let no_sess_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:54321/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
            ("TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(), uid.to_string()),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                dir.join("missing-sess.json").to_string_lossy().into_owned(),
            ),
        ]);
        let rt_tok = require_supabase_rest_runtime(&env, &dir).unwrap();
        let net_err = || AppError::cli("NET", "net", 1);
        let raw_http = |status: u16, body: &str| {
            Ok(RawHttpResponse {
                status,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: body.as_bytes().to_vec(),
            })
        };
        let empty_http = MockHttp(RefCell::new(vec![]));

        // 1. Low-level helpers + OAuth 401 refresh inside postgrest_get_with_auth_retry.
        assert_eq!(parse_content_range_total(Some("0-1")), None);
        assert_eq!(parse_safe_i64("abc"), None);
        assert_eq!(project_row(&json!(1), &["id".to_string()]), json!({}));

        let sess_path = dir.join("oauth-sess.json");
        let oauth_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:54321/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
            ("TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(), uid.to_string()),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                sess_path.to_string_lossy().into_owned(),
            ),
        ]);
        let rt_oauth = require_supabase_rest_runtime(&oauth_env, &dir).unwrap();
        let (pub_fp, bind_fp) = crate::supabase_http::runtime_fingerprints(&rt_oauth);
        let future_exp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 3600;
        let cached = crate::supabase_http::CachedSession {
            supabase_url: rt_oauth.project_base_url.clone(),
            publishable_key_fingerprint: pub_fp,
            auth_binding_fingerprint: bind_fp,
            user_email: "u@example.com".to_string(),
            access_token: "acc-1".to_string(),
            refresh_token: "ref-1".to_string(),
            expires_at: Some(future_exp),
            granted_scopes: vec!["openid".to_string()],
            updated_at_utc: format_utc_iso8601(SystemTime::now()),
        };
        crate::supabase_http::write_cached_session(&sess_path, &cached).unwrap();
        let mut tok = "acc-1".to_string();
        assert!(
            postgrest_get_with_auth_retry(
                &rt_oauth,
                &MockHttp(RefCell::new(vec![Err(net_err())])),
                &mut tok,
                true,
                "http://127.0.0.1:54321/rest/v1/flows",
                None,
                false,
                true,
                true,
            )
            .is_err()
        );
        // 401 -> refresh fails
        assert!(
            postgrest_get_with_auth_retry(
                &rt_oauth,
                &MockHttp(RefCell::new(vec![raw_http(401, "{}"), Err(net_err())])),
                &mut tok,
                true,
                "http://127.0.0.1:54321/rest/v1/flows",
                None,
                false,
                true,
                true,
            )
            .is_err()
        );
        // 401 -> refresh succeeds -> retry GET fails + retry GET succeeds
        crate::supabase_http::write_cached_session(&sess_path, &cached).unwrap();
        let pg_oauth_http = MockHttp(RefCell::new(vec![
            raw_http(401, "{}"),
            ok_json(
                json!({"access_token":"acc-2","refresh_token":"ref-2","token_type":"bearer","expires_in":3600}),
                &[],
            ),
            ok_json(json!({"sub": uid, "email": "u@example.com"}), &[]),
            Err(net_err()),
            raw_http(401, "{}"),
            ok_json(
                json!({"access_token":"acc-3","refresh_token":"ref-3","token_type":"bearer","expires_in":3600}),
                &[],
            ),
            ok_json(json!({"sub": uid, "email": "u@example.com"}), &[]),
            ok_json(json!([]), &[]),
        ]));
        assert!(
            postgrest_get_with_auth_retry(
                &rt_oauth,
                &pg_oauth_http,
                &mut tok,
                true,
                "http://127.0.0.1:54321/rest/v1/flows",
                None,
                false,
                true,
                true,
            )
            .is_err()
        );
        assert_eq!(
            postgrest_get_with_auth_retry(
                &rt_oauth,
                &pg_oauth_http,
                &mut tok,
                true,
                "http://127.0.0.1:54321/rest/v1/flows",
                None,
                false,
                true,
                true,
            )
            .unwrap()
            .status,
            200
        );

        // 2. dataset_read_page error/probe/row-validation cases.
        let base_q = DatasetQueryParams {
            id: Some(fid),
            version: Some("01.00.000"),
            owner: None,
            state: None,
            limit: 1,
            offset: 0,
            include_content: true,
            omit_exact_count: false,
        };
        let list_q = DatasetQueryParams {
            id: None,
            version: None,
            owner: None,
            state: None,
            limit: 1,
            offset: 0,
            include_content: false,
            omit_exact_count: true,
        };
        for resp in [
            Err(net_err()),
            raw_http(200, "{"),
            raw_http(200, "{}"),
            raw_http(200, "[{},{}]"),
            raw_http(200, "[1]"),
            raw_http(200, "[{}]"),
            raw_http(200, r#"[{"id":"x"}]"#),
            raw_http(200, r#"[{"id":"other","version":"01.00.000"}]"#),
            raw_http(
                200,
                &json!([{"id":fid,"version":"01.00.000","json":null}]).to_string(),
            ),
            raw_http(
                200,
                &json!([{"id":fid,"version":"01.00.000","json":{"wrong":{}}}]).to_string(),
            ),
        ] {
            assert!(
                dataset_read_page(
                    "flow",
                    &base_q,
                    &rt_tok,
                    &MockHttp(RefCell::new(vec![resp])),
                    &mut tok,
                    false,
                    true,
                )
                .is_err()
            );
        }
        // Server-cap 1-row probe error branches when omit_exact_count = true and no Content-Range.
        for probe_resp in [
            Err(net_err()),
            raw_http(500, "{}"),
            raw_http(200, "{"),
            raw_http(200, "{}"),
            raw_http(200, "[{},{}]"),
        ] {
            let one_row = ok_json(json!([{"id":fid,"version":"01.00.000"}]), &[]);
            assert!(
                dataset_read_page(
                    "flow",
                    &list_q,
                    &rt_tok,
                    &MockHttp(RefCell::new(vec![one_row, probe_resp])),
                    &mut tok,
                    false,
                    true,
                )
                .is_err()
            );
        }

        // 3. apply_dataset_discover_action errors + non-process get + projected fields without content/exchanges.
        let p_disc = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &[
                    "id", "version", "owner", "state", "limit", "fields", "cursor",
                ],
                &[],
                &[],
                "bad",
            )
            .unwrap()
        };
        let mut ow_tmp = None;
        for (dt, act, args) in [
            ("flow", "get", vec![]),
            ("flow", "get", vec!["--id", fid]),
            ("flow", "list", vec!["--state", "abc"]),
            ("flow", "list", vec!["--limit", "0"]),
            (
                "flow",
                "get",
                vec!["--id", fid, "--version", "01.00.000", "--fields", "bad"],
            ),
            ("flow", "list", vec!["--owner", " "]),
            ("flow", "list", vec!["--cursor", " "]),
            ("flow", "list", vec!["--cursor", "not-b64"]),
        ] {
            assert!(
                apply_dataset_discover_action(
                    dt,
                    act,
                    &p_disc(&args),
                    &dir,
                    &env,
                    false,
                    false,
                    &empty_http,
                    &mut CommandResult::new("x"),
                    &mut ow_tmp,
                )
                .is_err()
            );
        }
        assert!(
            apply_dataset_discover_action(
                "flow",
                "list",
                &p_disc(&[]),
                &dir,
                &env,
                true,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
                &mut ow_tmp,
            )
            .is_err()
        );
        assert!(
            apply_dataset_discover_action(
                "flow",
                "list",
                &p_disc(&[]),
                &dir,
                &bad_env,
                false,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
                &mut ow_tmp,
            )
            .is_err()
        );
        assert!(
            apply_dataset_discover_action(
                "flow",
                "list",
                &p_disc(&[]),
                &dir,
                &no_sess_env,
                false,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
                &mut ow_tmp,
            )
            .is_err()
        );
        // Non-process get (flow) with --fields id (hits flow subject json, no exchanges, no content, fallback artifact).
        let flow_doc = json!({"flowDataSet": {"flowInformation": {"dataSetInformation": {"common:UUID": fid}}}});
        let disc_ok_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            ok_json(
                json!([{"id": fid, "version": "01.00.000", "json": flow_doc}]),
                &[],
            ),
        ]));
        let mut flow_get_res = CommandResult::new("dataset flow get");
        let flow_art = apply_dataset_discover_action(
            "flow",
            "get",
            &p_disc(&["--id", fid, "--version", "01.00.000", "--fields", "id"]),
            &dir,
            &env,
            false,
            false,
            &disc_ok_http,
            &mut flow_get_res,
            &mut ow_tmp,
        )
        .unwrap();
        assert!(flow_art.get("content").is_none());

        // 4. apply_dataset_list_references_remote_action errors + paginated continuation.
        let p_lr = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &["id", "version", "limit", "cursor"],
                &[],
                &[],
                "bad",
            )
            .unwrap()
        };
        for args in [vec![], vec!["--id", pid]] {
            assert!(
                apply_dataset_list_references_remote_action(
                    "process",
                    &p_lr(&args),
                    &dir,
                    &env,
                    false,
                    false,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        assert!(
            apply_dataset_list_references_remote_action(
                "process",
                &p_lr(&["--id", pid, "--version", "01.00.000"]),
                &dir,
                &env,
                true,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_list_references_remote_action(
                "process",
                &p_lr(&["--id", pid, "--version", "01.00.000"]),
                &dir,
                &bad_env,
                false,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_list_references_remote_action(
                "process",
                &p_lr(&["--id", pid, "--version", "01.00.000"]),
                &dir,
                &env,
                false,
                false,
                &MockHttp(RefCell::new(vec![auth_ok(uid), raw_http(500, "{}")])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        let two_ref_proc = json!({
            "processDataSet": {
                "exchanges": {
                    "exchange": [
                        {"referenceToFlowDataSet": {"@type":"flow data set","@refObjectId":fid,"@version":"01.00.000"}},
                        {"referenceToFlowDataSet": {"@type":"flow data set","@refObjectId":pid,"@version":"01.00.000"}}
                    ]
                }
            }
        });
        for bad_lr in [
            vec!["--id", pid, "--version", "01.00.000", "--limit", "0"],
            vec!["--id", pid, "--version", "01.00.000", "--cursor", " "],
            vec!["--id", pid, "--version", "01.00.000", "--cursor", "bad"],
        ] {
            let h = MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": two_ref_proc}]),
                    &[],
                ),
            ]));
            assert!(
                apply_dataset_list_references_remote_action(
                    "process",
                    &p_lr(&bad_lr),
                    &dir,
                    &env,
                    false,
                    false,
                    &h,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        let mut lr_pg_res = CommandResult::new("dataset process list-references");
        let _ = apply_dataset_list_references_remote_action(
            "process",
            &p_lr(&["--id", pid, "--version", "01.00.000", "--limit", "1"]),
            &dir,
            &env,
            false,
            false,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": two_ref_proc}]),
                    &[],
                ),
            ])),
            &mut lr_pg_res,
        )
        .unwrap();
        assert!(!lr_pg_res.next_actions.is_empty());

        // 5. apply_dataset_search_action errors + common:shortName fallback.
        let p_srch = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &["query", "limit", "state", "scope", "lang"],
                &[],
                &[],
                "bad",
            )
            .unwrap()
        };
        for args in [
            vec![],
            vec!["--query", "x", "--limit", "0"],
            vec!["--query", "x", "--state", "abc"],
            vec!["--query", "x", "--scope", " "],
        ] {
            assert!(
                apply_dataset_search_action(
                    "process",
                    &p_srch(&args),
                    &dir,
                    &env,
                    false,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        assert!(
            apply_dataset_search_action(
                "process",
                &p_srch(&["--query", "x"]),
                &dir,
                &env,
                true,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_search_action(
                "process",
                &p_srch(&["--query", "x"]),
                &dir,
                &bad_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_search_action(
                "process",
                &p_srch(&["--query", "x"]),
                &dir,
                &no_sess_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        for resp in [
            Err(net_err()),
            raw_http(200, "{"),
            ok_json(json!({"data": [1]}), &[]),
            ok_json(json!({"data": [{}]}), &[]),
        ] {
            assert!(
                apply_dataset_search_action(
                    "process",
                    &p_srch(&["--query", "x"]),
                    &dir,
                    &env,
                    false,
                    &MockHttp(RefCell::new(vec![auth_ok(uid), resp])),
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        let mut srch_sn = CommandResult::new("dataset contact search");
        let _ = apply_dataset_search_action(
            "contact",
            &p_srch(&["--query", "alice"]),
            &dir,
            &env,
            false,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!({"data": [{
                        "id": pid,
                        "version": "01.00.000",
                        "json": { "contactDataSet": { "contactInformation": { "dataSetInformation": {
                            "common:shortName": [{ "@xml:lang": "en", "#text": "Alice" }]
                        } } } }
                    }]}),
                    &[],
                ),
            ])),
            &mut srch_sn,
        )
        .unwrap();
        assert!(srch_sn.data["candidates"][0]["name"].is_array());

        // 6. Process published results exhaustive validation & pagination & retry edge cases.
        assert!(validate_exact_result_row(&json!(1)).is_err());
        assert!(
            validate_exact_result_row(&json!({"uuid": "bad", "version": "01.00.000"})).is_err()
        );
        let good_unit = json!({
            "flowPropertyId": pid, "flowPropertyVersion": "01.00.000",
            "unitGroupId": pid, "unitGroupVersion": "01.00.000",
            "internalId": "0", "name": "kg"
        });
        let good_qref = json!({
            "flowId": fid, "flowVersion": "01.00.000", "direction": "Output",
            "value": 1.0, "amountField": "resultingAmount", "unit": good_unit
        });
        let direct_row = json!({
            "uuid": rid, "version": "01.00.000", "relationKind": "direct",
            "lciAvailable": true, "lciaAvailable": true, "quantitativeReference": good_qref
        });
        let direct_row2 = json!({
            "uuid": rid2, "version": "01.00.000", "relationKind": "direct",
            "lciAvailable": false, "lciaAvailable": false, "quantitativeReference": good_qref
        });
        assert!(validate_inventory_key(json!({"flowId": fid}).as_object().unwrap()).is_err());
        assert!(
            validate_inventory_key(
                json!({"flowId": "bad", "flowVersion": "01.00.000", "direction": "Output", "unit": good_unit})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        let sel_map = direct_row.as_object().unwrap();
        assert!(validate_result_reference(&json!(1), sel_map).is_err());
        assert!(
            validate_result_reference(
                &json!({"uuid": rid2, "version": "01.00.000", "relationKind": "direct"}),
                sel_map
            )
            .is_err()
        );
        assert!(
            validate_result_reference(
                &json!({"uuid": rid, "version": "01.00.000", "relationKind": "direct"}),
                sel_map
            )
            .is_err()
        );
        assert!(
            validate_result_reference(
                &json!({"uuid": rid, "version": "01.00.000", "relationKind": "direct",
                        "quantitativeReference": {"value": 0.0, "amountField": "resultingAmount"}}),
                sel_map
            )
            .is_err()
        );
        assert!(
            validate_result_reference(
                &json!({"uuid": rid, "version": "01.00.000", "relationKind": "direct",
                        "quantitativeReference": {"value": 1.0, "amountField": "resultingAmount", "unit": good_unit}}),
                sel_map
            )
            .is_err()
        );
        // call_release_results error cases.
        for resp in [
            Err(net_err()),
            raw_http(409, r#"{"error":{"code":"OTHER"}}"#),
            raw_http(500, "{}"),
            raw_http(200, "{"),
            ok_json(json!({"ok": false}), &[]),
        ] {
            assert!(
                call_release_results(
                    "http://127.0.0.1:54321/functions/v1/lca_release_results",
                    &[],
                    &json!({}),
                    &MockHttp(RefCell::new(vec![resp])),
                )
                .is_err()
            );
        }
        let mk_params =
            |kind: &str, result_id: Option<&str>, max_items: usize| ProcessResultParams {
                id: pid.to_string(),
                version: "01.00.000".to_string(),
                result_id: result_id.map(ToString::to_string),
                kind: kind.to_string(),
                max_items,
            };
        let pub_obj = json!({"publicationId": pub_id});
        let pub_obj2 = json!({"publicationId": pub_id2});
        let list_ok = |p: Value, rows: Value, nk: Value| {
            ok_json(
                json!({"ok": true, "data": {"publication": p, "results": rows, "nextResultKey": nk}}),
                &[],
            )
        };
        let query_ok = |p: &str, rv: &str, r: Value, d: Value| {
            ok_json(
                json!({
                    "ok": true,
                    "data": {
                        "schemaVersion": "result.query.response.v2",
                        "publicationId": p,
                        "runtimeRevision": rv,
                        "result": r,
                        "data": d
                    }
                }),
                &[],
            )
        };
        let changed_409 = || raw_http(409, r#"{"error":{"code":"RESULT_RUNTIME_CHANGED"}}"#);
        let url_rr = "http://127.0.0.1:54321/functions/v1/lca_release_results";
        // source_results pagination (2 pages) + 20-page limit + null publication + invalid responses.
        assert!(matches!(
            read_process_results_once(
                &mk_params("overview", None, 100),
                true,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![
                    list_ok(pub_obj.clone(), json!([direct_row]), json!("k1")),
                    list_ok(pub_obj.clone(), json!([direct_row2]), Value::Null),
                ])),
            ),
            Ok(ResultQueryOutcome::Data(_))
        ));
        let twenty_pages: Vec<_> = (0..20)
            .map(|i| {
                let row = json!({
                    "uuid": format!("00000000-0000-4000-8000-{i:012}"),
                    "version": "01.00.000", "relationKind": "direct",
                    "lciAvailable": true, "lciaAvailable": true, "quantitativeReference": good_qref
                });
                list_ok(pub_obj.clone(), json!([row]), json!(format!("k{i}")))
            })
            .collect();
        assert_eq!(
            read_process_results_once(
                &mk_params("overview", None, 100),
                true,
                url_rr,
                &[],
                &MockHttp(RefCell::new(twenty_pages)),
            )
            .err()
            .unwrap()
            .code,
            "RESULT_SELECTION_LIMIT"
        );
        // Null publication -> empty (PROCESS_RESULT_UNAVAILABLE on get-result), and invalid null-pub with rows.
        assert_eq!(
            read_process_results_once(
                &mk_params("overview", None, 100),
                false,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![list_ok(
                    Value::Null,
                    json!([]),
                    Value::Null
                )])),
            )
            .err()
            .unwrap()
            .code,
            "PROCESS_RESULT_UNAVAILABLE"
        );
        for bad_sr in [
            vec![ok_json(json!({"ok": true, "data": {"results": 1}}), &[])],
            vec![list_ok(Value::Null, json!([direct_row]), Value::Null)],
            vec![list_ok(json!(1), json!([]), Value::Null)],
            vec![list_ok(
                json!({"publicationId": "bad"}),
                json!([]),
                Value::Null,
            )],
            vec![
                list_ok(pub_obj.clone(), json!([direct_row]), json!("k1")),
                list_ok(pub_obj2.clone(), json!([direct_row2]), Value::Null),
            ],
            vec![list_ok(pub_obj.clone(), json!([1]), Value::Null)],
            vec![list_ok(
                pub_obj.clone(),
                json!([direct_row, direct_row]),
                Value::Null,
            )],
            vec![list_ok(pub_obj.clone(), json!([direct_row]), json!(123))],
        ] {
            assert!(
                read_process_results_once(
                    &mk_params("overview", None, 100),
                    true,
                    url_rr,
                    &[],
                    &MockHttp(RefCell::new(bad_sr)),
                )
                .is_err()
            );
        }
        // Ambiguous candidates + layer unavailable.
        assert_eq!(
            read_process_results_once(
                &mk_params("overview", None, 100),
                false,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![list_ok(
                    pub_obj.clone(),
                    json!([direct_row, direct_row2]),
                    Value::Null
                )])),
            )
            .err()
            .unwrap()
            .code,
            "PROCESS_RESULT_AMBIGUOUS"
        );
        assert_eq!(
            read_process_results_once(
                &mk_params("lci", Some(rid2), 100),
                false,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![list_ok(
                    pub_obj.clone(),
                    json!([direct_row2]),
                    Value::Null
                )])),
            )
            .err()
            .unwrap()
            .code,
            "PROCESS_RESULT_LAYER_UNAVAILABLE"
        );
        // read_query errors, 409 Changed on overview & lci, preparing, invalid envelope/overview/lcia/lci.
        let r_ident = json!({"uuid": rid, "version": "01.00.000"});
        let r_ident2 = json!({"uuid": rid2, "version": "01.00.000"});
        assert!(matches!(
            read_process_results_once(
                &mk_params("overview", None, 100),
                false,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![
                    list_ok(pub_obj.clone(), json!([direct_row]), Value::Null),
                    changed_409(),
                ])),
            ),
            Ok(ResultQueryOutcome::Changed)
        ));
        assert!(matches!(
            read_process_results_once(
                &mk_params("lci", None, 100),
                false,
                url_rr,
                &[],
                &MockHttp(RefCell::new(vec![
                    list_ok(pub_obj.clone(), json!([direct_row]), Value::Null),
                    changed_409(),
                ])),
            ),
            Ok(ResultQueryOutcome::Changed)
        ));
        for (kind, max_i, seq) in [
            ("overview", 100, vec![Err(net_err())]),
            (
                "overview",
                100,
                vec![query_ok(pub_id2, rev_id, r_ident.clone(), json!({}))],
            ),
            (
                "overview",
                100,
                vec![query_ok(pub_id, rev_id, json!(1), json!({}))],
            ),
            (
                "overview",
                100,
                vec![query_ok(pub_id, rev_id, r_ident2.clone(), json!({}))],
            ),
            (
                "overview",
                100,
                vec![query_ok(pub_id, "bad", r_ident.clone(), json!({}))],
            ),
            (
                "overview",
                100,
                vec![query_ok(pub_id, rev_id, r_ident.clone(), json!(1))],
            ),
            (
                "overview",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"status":"preparing"}),
                )],
            ),
            (
                "overview",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": 1}),
                )],
            ),
            (
                "overview",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row}),
                )],
            ),
            (
                "lcia",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row}),
                )],
            ),
            (
                "lcia",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "impacts": [1]}),
                )],
            ),
            (
                "lcia",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "impacts": [{}]}),
                )],
            ),
            (
                "lcia",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "impacts": [{"amount": "bad", "method": {}}]}),
                )],
            ),
            ("lci", 100, vec![Err(net_err())]),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1}),
                )],
            ),
            (
                "lci",
                1,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 5, "items": []}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1, "items": [1]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1, "items": [{}]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1, "items": [{"key": {}, "amount": 1.0}]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1, "items": [{"key": good_qref, "amount": "bad"}]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": good_qref, "amount": 1.0}, {"key": good_qref, "amount": 1.0}]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 0, "items": [{"key": good_qref, "amount": 1.0}]}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 1, "items": [], "nextCursor": Value::Null}),
                )],
            ),
            (
                "lci",
                100,
                vec![query_ok(
                    pub_id,
                    rev_id,
                    r_ident.clone(),
                    json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": good_qref, "amount": 1.0}], "nextCursor": ""}),
                )],
            ),
            // 2-page mismatches: changing runtimeRevision, changing ref_result, changing nonzeroCount.
            (
                "lci",
                100,
                vec![
                    query_ok(
                        pub_id,
                        rev_id,
                        r_ident.clone(),
                        json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": good_qref, "amount": 1.0}], "nextCursor": "c1"}),
                    ),
                    query_ok(
                        pub_id,
                        rev_id2,
                        r_ident.clone(),
                        json!({"result": direct_row, "nonzeroCount": 2, "items": [], "nextCursor": Value::Null}),
                    ),
                ],
            ),
            (
                "lci",
                100,
                vec![
                    query_ok(
                        pub_id,
                        rev_id,
                        r_ident.clone(),
                        json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": good_qref, "amount": 1.0}], "nextCursor": "c1"}),
                    ),
                    query_ok(
                        pub_id,
                        rev_id,
                        r_ident.clone(),
                        json!({"result": {"uuid": rid, "version": "01.00.000", "relationKind": "direct", "lciAvailable": true, "lciaAvailable": true, "quantitativeReference": {"flowId": fid, "flowVersion": "01.00.000", "direction": "Output", "value": 2.0, "amountField": "resultingAmount", "unit": good_unit}}, "nonzeroCount": 2, "items": [], "nextCursor": Value::Null}),
                    ),
                ],
            ),
            (
                "lci",
                100,
                vec![
                    query_ok(
                        pub_id,
                        rev_id,
                        r_ident.clone(),
                        json!({"result": direct_row, "nonzeroCount": 2, "items": [{"key": good_qref, "amount": 1.0}], "nextCursor": "c1"}),
                    ),
                    query_ok(
                        pub_id,
                        rev_id,
                        r_ident.clone(),
                        json!({"result": direct_row, "nonzeroCount": 3, "items": [], "nextCursor": Value::Null}),
                    ),
                ],
            ),
        ] {
            let mut full = vec![list_ok(pub_obj.clone(), json!([direct_row]), Value::Null)];
            full.extend(seq);
            assert!(
                read_process_results_once(
                    &mk_params(kind, None, max_i),
                    false,
                    url_rr,
                    &[],
                    &MockHttp(RefCell::new(full)),
                )
                .is_err()
            );
        }
        // LCI 2000-page budget limit (fast generator mock).
        struct InfiniteLciHttp {
            calls: RefCell<usize>,
            first: RawHttpResponse,
            pub_id: String,
            rev_id: String,
            rid: String,
            direct_row: Value,
        }
        impl HttpTransport for InfiniteLciHttp {
            fn request_raw(
                &self,
                _m: &str,
                _u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError> {
                let mut c = self.calls.borrow_mut();
                let idx = *c;
                *c += 1;
                if idx == 0 {
                    return Ok(self.first.clone());
                }
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/json".to_string(),
                    )]),
                    body: json!({
                        "ok": true,
                        "data": {
                            "schemaVersion": "result.query.response.v2",
                            "publicationId": self.pub_id,
                            "runtimeRevision": self.rev_id,
                            "result": { "uuid": self.rid, "version": "01.00.000" },
                            "data": {
                                "result": self.direct_row,
                                "nonzeroCount": 5000,
                                "items": [],
                                "nextCursor": format!("cur-{idx}")
                            }
                        }
                    })
                    .to_string()
                    .into_bytes(),
                })
            }
        }
        let inf_http = InfiniteLciHttp {
            calls: RefCell::new(0),
            first: list_ok(pub_obj.clone(), json!([direct_row]), Value::Null).unwrap(),
            pub_id: pub_id.to_string(),
            rev_id: rev_id.to_string(),
            rid: rid.to_string(),
            direct_row: direct_row.clone(),
        };
        assert_eq!(
            read_process_results_once(
                &mk_params("lci", None, 10_000),
                false,
                url_rr,
                &[],
                &inf_http
            )
            .err()
            .unwrap()
            .code,
            "RESULT_PAGE_LIMIT"
        );
        // apply_dataset_process_results_action input/offline/env/session/repeated-409/retry-error.
        let p_res = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &["id", "version", "result-id", "kind", "max-items", "output"],
                &[],
                &[],
                "bad",
            )
            .unwrap()
        };
        for args in [
            vec!["--id", " ", "--version", "01.00.000"],
            vec!["--id", pid, "--version", " "],
            vec!["--id", pid, "--version", "01.00.000", "--result-id", " "],
            vec!["--id", pid, "--version", "01.00.000", "--kind", " "],
        ] {
            assert!(
                apply_dataset_process_results_action(
                    "get-result",
                    &p_res(&args),
                    &dir,
                    &env,
                    false,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        let valid_res_opts = p_res(&["--id", pid, "--version", "01.00.000"]);
        assert!(
            apply_dataset_process_results_action(
                "results",
                &valid_res_opts,
                &dir,
                &env,
                true,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_results_action(
                "results",
                &valid_res_opts,
                &dir,
                &bad_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_results_action(
                "results",
                &valid_res_opts,
                &dir,
                &no_sess_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert_eq!(
            apply_dataset_process_results_action(
                "results",
                &valid_res_opts,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    changed_409(),
                    changed_409()
                ])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "RESULT_CHANGED_DURING_READ"
        );
        assert!(
            apply_dataset_process_results_action(
                "results",
                &valid_res_opts,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    changed_409(),
                    Err(net_err())
                ])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );

        // 7. Process statistics helpers + all validation & partial-scan branches.
        assert!(get_lang_list(Some(&json!(""))).is_empty());
        assert!(get_lang_list(Some(&json!({"common:langString": 123}))).is_empty());
        assert_eq!(
            get_lang_list(Some(
                &json!({"common:langString": [{"@xml:lang":"en","#text":"a"}]})
            ))
            .len(),
            1
        );
        assert_eq!(
            get_lang_list(Some(
                &json!({"common:langString": {"@xml:lang":"en","#text":"a"}})
            ))
            .len(),
            1
        );
        assert_eq!(get_lang_list(Some(&json!({"#text": "x"}))).len(), 1);
        assert!(get_lang_list(Some(&json!({"other": 1}))).is_empty());
        assert!(get_lang_list(Some(&json!(42))).is_empty());
        assert_eq!(get_lang_text(Some(&json!("  hi  ")), None), "hi");
        assert_eq!(get_lang_text(Some(&json!("   ")), None), "");
        assert_eq!(
            preferred_lang_text(Some(&json!([{"@xml:lang":"zh","#text":"中文"}]))),
            "中文"
        );
        assert_eq!(
            preferred_lang_text(Some(&json!([{"@xml:lang":"fr","#text":"Bonjour"}]))),
            "Bonjour"
        );
        assert_eq!(normalize_signature("a, ; | b"), "a b");
        assert_eq!(first_clause("   "), "");
        assert_eq!(first_clause("Part A; Part B"), "Part A");

        let empty_sum = summarize_process_rows(
            &[],
            "visible",
            None,
            None,
            Some(0),
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(empty_sum["unit_process_share"], json!(0));
        let edge_rows = vec![
            DatasetRecordRow {
                dataset_type: "process".to_string(),
                id: pid.to_string(),
                version: "01.00.000".to_string(),
                modified_at: None,
                state_code: None,
                owner: None,
                content: Some(json!({
                    "processDataSet": {
                        "processInformation": {
                            "dataSetInformation": {
                                "classificationInformation": {
                                    "common:classification": {
                                        "common:class": { "@level": "0", "@classId": "C0", "#text": "Top" }
                                    }
                                }
                            },
                            "technology": {
                                "technologyDescriptionAndIncludedProcesses": [{ "@xml:lang": "en", "#text": "Blast furnace; step 2" }]
                            },
                            "quantitativeReference": { "referenceToReferenceFlow": "0" }
                        },
                        "exchanges": {
                            "exchange": {
                                "@dataSetInternalID": "0",
                                "referenceToFlowDataSet": {
                                    "common:shortDescription": [{ "@xml:lang": "en", "#text": "Hot metal" }]
                                }
                            }
                        }
                    }
                })),
                model_graph: None,
                model_id: None,
                model_version: None,
            },
            DatasetRecordRow {
                dataset_type: "process".to_string(),
                id: rid.to_string(),
                version: "01.00.000".to_string(),
                modified_at: None,
                state_code: Some(100),
                owner: Some(uid.to_string()),
                content: Some(json!({
                    "processDataSet": {
                        "processInformation": {
                            "dataSetInformation": {
                                "classificationInformation": {
                                    "common:classification": { "common:class": [1] }
                                }
                            },
                            "quantitativeReference": { "referenceToReferenceFlow": "0" }
                        },
                        "exchanges": { "exchange": [1] }
                    }
                })),
                model_graph: None,
                model_id: None,
                model_version: None,
            },
            DatasetRecordRow {
                dataset_type: "process".to_string(),
                id: rid2.to_string(),
                version: "01.00.000".to_string(),
                modified_at: None,
                state_code: Some(100),
                owner: Some(uid.to_string()),
                content: Some(json!({ "processDataSet": {} })),
                model_graph: None,
                model_id: None,
                model_version: None,
            },
        ];
        let edge_sum = summarize_process_rows(
            &edge_rows,
            "visible",
            None,
            None,
            Some(3),
            "2026-01-01T00:00:00.000Z",
        );
        assert!(edge_sum["rows_missing_classification"].as_u64().unwrap() >= 1);
        let edge_grps = group_process_rows(&edge_rows, &["classification".to_string()]);
        assert!(!edge_grps.is_empty());

        let p_stat = |args: &[&str]| {
            parse_strict_options(
                &s(args),
                &["input", "scope", "owner", "state", "group-by", "max-rows"],
                &[],
                &[],
                "bad",
            )
            .unwrap()
        };
        let mut empty_in = std::io::Cursor::new(Vec::<u8>::new());
        for args in [
            vec!["--input", "-", "--scope", "visible"],
            vec!["--input", " "],
            vec!["--state", "abc"],
            vec!["--max-rows", "abc"],
            vec!["--owner", uid, "--scope", "bad"],
        ] {
            assert!(
                apply_dataset_process_statistics_action(
                    &p_stat(&args),
                    &dir,
                    &env,
                    false,
                    &mut empty_in,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        for bad_json in [
            "1",
            r#"{"unknown":1}"#,
            r#"{"scope":"bad"}"#,
            r#"{"owner":""}"#,
            r#"{"stateCodes":["bad"]}"#,
            r#"{"stateCodes":[100,100]}"#,
            r#"{"stateCodes":"bad"}"#,
            r#"{"groupBy":["bad"]}"#,
            r#"{"groupBy":["state","state"]}"#,
            r#"{"groupBy":"bad"}"#,
            r#"{"maxRows":0}"#,
        ] {
            let mut cur = std::io::Cursor::new(bad_json.as_bytes());
            assert!(
                apply_dataset_process_statistics_action(
                    &p_stat(&["--input", "-"]),
                    &dir,
                    &env,
                    false,
                    &mut cur,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        assert!(
            apply_dataset_process_statistics_action(
                &p_stat(&[]),
                &dir,
                &env,
                true,
                &mut empty_in,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_statistics_action(
                &p_stat(&[]),
                &dir,
                &bad_env,
                false,
                &mut empty_in,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_process_statistics_action(
                &p_stat(&[]),
                &dir,
                &no_sess_env,
                false,
                &mut empty_in,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        // current-user fetch_current_user failure + OWNER_CONFLICT.
        assert!(
            apply_dataset_process_statistics_action(
                &p_stat(&["--scope", "current-user"]),
                &dir,
                &env,
                false,
                &mut empty_in,
                &MockHttp(RefCell::new(vec![auth_ok(uid), raw_http(500, "{}")])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert_eq!(
            apply_dataset_process_statistics_action(
                &p_stat(&["--scope", "current-user", "--owner", pid]),
                &dir,
                &env,
                false,
                &mut empty_in,
                &MockHttp(RefCell::new(vec![auth_ok(uid), auth_ok(uid)])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "OWNER_CONFLICT"
        );
        // dataset_read_page failure + scope mismatch row.
        assert!(
            apply_dataset_process_statistics_action(
                &p_stat(&[]),
                &dir,
                &env,
                false,
                &mut empty_in,
                &MockHttp(RefCell::new(vec![auth_ok(uid), raw_http(500, "{}")])),
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        let p_min = json!({"processDataSet": {}});
        assert_eq!(
            apply_dataset_process_statistics_action(
                &p_stat(&["--owner", uid]),
                &dir,
                &env,
                false,
                &mut empty_in,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    ok_json(
                        json!([{"id": pid, "version": "01.00.000", "user_id": pid, "state_code": 100, "json": p_min}]),
                        &[("content-range", "0-0/1")],
                    ),
                ])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "STATISTICS_RESPONSE_INVALID"
        );
        // Partial scans: remote_count_changed (twice -> dedup) + repeated_identity_during_scan + reported_count_mismatch
        // + scan_limit_reached (single state and multi-state) + missing total (None).
        let mut st_partial = CommandResult::new("x");
        let _ = apply_dataset_process_statistics_action(
            &p_stat(&[]),
            &dir,
            &env,
            false,
            &mut empty_in,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[("content-range", "0-0/3")],
                ),
                ok_json(
                    json!([{"id": rid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[("content-range", "1-1/4")],
                ),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[("content-range", "2-2/5")],
                ),
            ])),
            &mut st_partial,
        )
        .unwrap();
        assert_eq!(st_partial.status, "partial");
        // reported_count_mismatch (empty 2nd page when total was 2) + missing content-range total.
        let mut st_mis = CommandResult::new("x");
        let _ = apply_dataset_process_statistics_action(
            &p_stat(&["--owner", uid]),
            &dir,
            &env,
            false,
            &mut empty_in,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[("content-range", "0-0/2")],
                ),
                ok_json(json!([]), &[("content-range", "*/2")]),
            ])),
            &mut st_mis,
        )
        .unwrap();
        assert_eq!(st_mis.status, "partial");
        // scan_limit_reached within single state + across multiple states + no Content-Range total.
        let mut cur_multi = std::io::Cursor::new(
            json!({"stateCodes": [100, 200], "maxRows": 1})
                .to_string()
                .into_bytes(),
        );
        let mut st_lim1 = CommandResult::new("x");
        let _ = apply_dataset_process_statistics_action(
            &p_stat(&["--input", "-"]),
            &dir,
            &env,
            false,
            &mut cur_multi,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[],
                ),
            ])),
            &mut st_lim1,
        )
        .unwrap();
        assert_eq!(st_lim1.status, "partial");
        // scan_limit_reached when page ends with total=1 and there's a 2nd state in stateCodes.
        let mut cur_multi2 = std::io::Cursor::new(
            json!({"stateCodes": [100, 200], "maxRows": 1})
                .to_string()
                .into_bytes(),
        );
        let mut st_lim2 = CommandResult::new("x");
        let _ = apply_dataset_process_statistics_action(
            &p_stat(&["--input", "-"]),
            &dir,
            &env,
            false,
            &mut cur_multi2,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "user_id": uid, "state_code": 100, "json": p_min}]),
                    &[("content-range", "0-0/1")],
                ),
            ])),
            &mut st_lim2,
        )
        .unwrap();
        assert_eq!(st_lim2.status, "partial");

        // 8. Source download-attachments helper & error branches.
        assert_eq!(
            source_attachment_keys(&json!({})).unwrap_err().code,
            "OBJECT_REQUIRED"
        );
        assert_eq!(
            source_attachment_keys(
                &json!({"sourceDataSet":{"sourceInformation":{"dataSetInformation":{}}}})
            )
            .unwrap_err()
            .code,
            "SOURCE_ATTACHMENTS_MISSING"
        );
        assert_eq!(
            source_attachment_keys(
                &json!({"sourceDataSet":{"sourceInformation":{"dataSetInformation":{
                    "referenceToDigitalFile": {"@uri": 1}
                }}}})
            )
            .unwrap_err()
            .code,
            "SOURCE_ATTACHMENT_URI_INVALID"
        );
        assert_eq!(
            source_attachment_keys(
                &json!({"sourceDataSet":{"sourceInformation":{"dataSetInformation":{
                    "referenceToDigitalFile": {"@uri": "../evil/a.pdf"}
                }}}})
            )
            .unwrap_err()
            .code,
            "SOURCE_ATTACHMENT_URI_INVALID"
        );
        let dedup_keys = source_attachment_keys(
            &json!({"sourceDataSet":{"sourceInformation":{"dataSetInformation":{
                "referenceToDigitalFile": [
                    {"@uri": "../external_docs/a.pdf"},
                    {"@uri": "../external_docs/a.pdf"}
                ]
            }}}}),
        )
        .unwrap();
        assert_eq!(dedup_keys.len(), 1);
        assert!(!is_valid_mime_type("noslash"));
        assert_eq!(
            write_staged_attachment_file(&dir, b"x").unwrap_err().code,
            "SOURCE_ATTACHMENT_UNAVAILABLE"
        );
        assert_eq!(
            finalize_staged_dir(&dir.join("missing-stage"), &dir.join("fresh-dest"))
                .unwrap_err()
                .code,
            "OUTPUT_EXISTS"
        );

        let p_dl = |args: &[&str]| {
            parse_strict_options(&s(args), &["id", "version", "output"], &[], &[], "bad").unwrap()
        };
        for args in [
            vec![],
            vec!["--id", pid],
            vec!["--id", "bad", "--version", "01.00.000", "--output", "x"],
            vec!["--id", pid, "--version", "01.00.000"],
        ] {
            assert!(
                apply_dataset_source_download_attachments_action(
                    &p_dl(&args),
                    &dir,
                    &env,
                    false,
                    &empty_http,
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        let dl_dest = dir.join("dl-fail-dest");
        let dl_opts = p_dl(&[
            "--id",
            pid,
            "--version",
            "01.00.000",
            "--output",
            dl_dest.to_str().unwrap(),
        ]);
        assert!(
            apply_dataset_source_download_attachments_action(
                &dl_opts,
                &dir,
                &env,
                true,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_source_download_attachments_action(
                &dl_opts,
                &dir,
                &bad_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        assert!(
            apply_dataset_source_download_attachments_action(
                &dl_opts,
                &dir,
                &no_sess_env,
                false,
                &empty_http,
                &mut CommandResult::new("x"),
            )
            .is_err()
        );
        let src_ok = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": pid,
                        "referenceToDigitalFile": {"@uri": "../external_docs/a.pdf"}
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let src_wrong_id = json!({
            "sourceDataSet": {
                "sourceInformation": { "dataSetInformation": { "common:UUID": fid } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let src_no_att = json!({
            "sourceDataSet": {
                "sourceInformation": { "dataSetInformation": { "common:UUID": pid } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        for seq in [
            vec![auth_ok(uid), raw_http(500, "{}")],
            vec![auth_ok(uid), ok_json(json!([]), &[])],
            vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_wrong_id}]),
                    &[],
                ),
            ],
            vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_no_att}]),
                    &[],
                ),
            ],
            vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                    &[],
                ),
                Err(net_err()),
            ],
            vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                    &[],
                ),
                raw_http(404, ""),
            ],
            vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                    &[],
                ),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/pdf".to_string(),
                    )]),
                    body: Vec::new(),
                }),
            ],
        ] {
            assert!(
                apply_dataset_source_download_attachments_action(
                    &dl_opts,
                    &dir,
                    &env,
                    false,
                    &MockHttp(RefCell::new(seq)),
                    &mut CommandResult::new("x"),
                )
                .is_err()
            );
        }
        // Staging dir creation failure (blocker file as parent dir).
        let dl_blocker = dir.join("dl-blocker");
        fs::write(&dl_blocker, "x").unwrap();
        let bad_parent_opts = p_dl(&[
            "--id",
            pid,
            "--version",
            "01.00.000",
            "--output",
            dl_blocker.join("sub").to_str().unwrap(),
        ]);
        assert_eq!(
            apply_dataset_source_download_attachments_action(
                &bad_parent_opts,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    ok_json(
                        json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                        &[]
                    ),
                ])),
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "OUTPUT_UNAVAILABLE"
        );
        // Existing dest created during download + pre-created staged file collision.
        struct CreateDestOnDownload {
            dest: PathBuf,
            collide_staged: bool,
            resps: RefCell<Vec<Result<RawHttpResponse, AppError>>>,
        }
        impl HttpTransport for CreateDestOnDownload {
            fn request_raw(
                &self,
                _m: &str,
                u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError> {
                if u.contains("/storage/v1/") {
                    if self.collide_staged {
                        for entry in fs::read_dir(self.dest.parent().unwrap()).unwrap().flatten() {
                            let name = entry.file_name();
                            if name.to_string_lossy().starts_with(".source-download-") {
                                let _ = fs::write(entry.path().join("0001.pdf"), b"dup");
                            }
                        }
                    } else {
                        let _ = fs::create_dir_all(&self.dest);
                    }
                }
                self.resps.borrow_mut().remove(0)
            }
        }
        let race_dest = dir.join("race-dest");
        let race_http = CreateDestOnDownload {
            dest: race_dest.clone(),
            collide_staged: false,
            resps: RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                    &[],
                ),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/pdf".to_string(),
                    )]),
                    body: b"%PDF".to_vec(),
                }),
            ]),
        };
        assert_eq!(
            apply_dataset_source_download_attachments_action(
                &p_dl(&[
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--output",
                    race_dest.to_str().unwrap()
                ]),
                &dir,
                &env,
                false,
                &race_http,
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "OUTPUT_EXISTS"
        );
        let stage_col_dest = dir.join("stage-col-dest");
        let stage_col_http = CreateDestOnDownload {
            dest: stage_col_dest.clone(),
            collide_staged: true,
            resps: RefCell::new(vec![
                auth_ok(uid),
                ok_json(
                    json!([{"id": pid, "version": "01.00.000", "json": src_ok}]),
                    &[],
                ),
                Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "application/pdf".to_string(),
                    )]),
                    body: b"%PDF".to_vec(),
                }),
            ]),
        };
        assert_eq!(
            apply_dataset_source_download_attachments_action(
                &p_dl(&[
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--output",
                    stage_col_dest.to_str().unwrap()
                ]),
                &dir,
                &env,
                false,
                &stage_col_http,
                &mut CommandResult::new("x"),
            )
            .unwrap_err()
            .code,
            "SOURCE_ATTACHMENT_UNAVAILABLE"
        );

        // 9. load_remote_dataset_exact + reference checking + flow evidence + annual evidence edges.
        assert!(
            load_remote_dataset_exact("flow", fid, "01.00.000", &dir, &bad_env, false, &empty_http)
                .is_err()
        );
        assert!(
            load_remote_dataset_exact(
                "flow",
                fid,
                "01.00.000",
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![auth_ok(uid), raw_http(500, "{}")])),
            )
            .is_err()
        );
        assert_eq!(table_from_type_str(None), None);
        assert_eq!(table_from_type_str(Some("contact")), Some("contacts"));
        assert_eq!(table_from_type_str(Some("lciamethod")), Some("lciamethods"));
        assert_eq!(
            table_from_type_str(Some("lifecyclemodel")),
            Some("lifecyclemodels")
        );
        assert_eq!(table_from_type_str(Some("process")), Some("processes"));
        assert_eq!(table_from_type_str(Some("source")), Some("sources"));
        assert_eq!(table_from_type_str(Some("unitgroup")), Some("unitgroups"));
        assert_eq!(table_from_type_str(Some("unknown")), None);
        assert_eq!(table_from_path("/a/referenceToFlowDataSet"), Some("flows"));
        assert_eq!(table_from_path("/a/referenceToProcess"), Some("processes"));
        assert_eq!(
            table_from_path("/a/referenceToFlowPropertyDataSet"),
            Some("flowproperties")
        );
        assert_eq!(
            table_from_path("/a/referenceToReferenceUnitGroup"),
            Some("unitgroups")
        );
        assert_eq!(
            table_from_path("/a/referenceToLCIAMethodDataSet"),
            Some("lciamethods")
        );
        assert_eq!(table_from_path("/a/referenceToDataSource"), Some("sources"));
        assert_eq!(table_from_path("/a/referenceToContact"), Some("contacts"));
        assert_eq!(table_from_path("/a/other"), None);
        assert!(is_foundry_trace_path(
            "/common:other/tiangongfoundry:traceInfo/y"
        ));
        assert_eq!(
            short_desc_text(Some(&json!("plain"))),
            Some("plain".to_string())
        );
        assert_eq!(short_desc_text(Some(&json!([1]))), None);
        assert_eq!(short_desc_text(Some(&json!({"#text": 42}))), None);
        assert_eq!(short_desc_text(Some(&json!(42))), None);
        assert_eq!(
            first_non_empty_str(&[Some(&json!(" ")), Some(&json!(12)), Some(&json!(true))]),
            Some("12".to_string())
        );
        assert_eq!(first_non_empty_str(&[Some(&json!(true))]), None);
        assert_eq!(compare_versions(None, None), std::cmp::Ordering::Equal);
        assert_eq!(compare_versions(None, Some("1")), std::cmp::Ordering::Less);
        assert_eq!(
            compare_versions(Some("1"), None),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_versions(Some("a"), Some("b")),
            std::cmp::Ordering::Less
        );
        assert!(!is_preceding_version_path(""));
        assert!(is_preceding_version_path(
            "/a/referenceToPrecedingDataSetVersion/0"
        ));

        // lookup_remote_ref edge cases.
        for resp in [
            Err(net_err()),
            raw_http(500, "{}"),
            raw_http(200, "{"),
            raw_http(200, "{}"),
            ok_json(json!([1]), &[]),
            ok_json(json!([{}]), &[]),
        ] {
            let r = lookup_remote_ref(
                &rt_tok,
                &MockHttp(RefCell::new(vec![resp, ok_json(json!([]), &[])])),
                &mut tok,
                "flows",
                fid,
                Some("01.00.000"),
            );
            let _ = r;
        }
        assert!(
            lookup_remote_ref(
                &rt_tok,
                &MockHttp(RefCell::new(vec![ok_json(json!([]), &[]), Err(net_err())])),
                &mut tok,
                "flows",
                fid,
                Some("01.00.000"),
            )
            .is_err()
        );
        assert!(
            lookup_remote_ref(
                &rt_tok,
                &MockHttp(RefCell::new(vec![ok_json(json!([]), &[])])),
                &mut tok,
                "flows",
                fid,
                None,
            )
            .is_ok()
        );

        // check_dataset_references: env/session errors + every status arm!
        assert!(check_dataset_references(&json!({}), &dir, &bad_env, false, &empty_http).is_err());
        assert!(
            check_dataset_references(&json!({}), &dir, &no_sess_env, false, &empty_http).is_err()
        );
        let rich_doc = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": {
                        "common:UUID": pid,
                        "shortName": [{ "@xml:lang": "en", "#text": "C" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": {
                        "common:dataSetVersion": "02.00.000",
                        "common:referenceToPrecedingDataSetVersion": [{
                            "@type": "contact data set",
                            "@refObjectId": pid,
                            "@version": "01.00.000"
                        }]
                    }
                },
                "extra": {
                    "common:other": { "tiangongfoundry:trace": { "@refObjectId": "ignored" } },
                    "referenceToFlowDataSet": { "@refObjectId": fid, "@version": "01.00.000" },
                    "byFlowUuid": { "@flowUUID": rid },
                    "unknownRef": { "@type": "bogus", "@refObjectId": "x", "@version": "01.00.000" },
                    "missingVerRef": { "@type": "source data set", "@refObjectId": rid2, "@version": "01.00.000" },
                    "failRef": { "@type": "unit group data set", "@refObjectId": uid, "@version": "01.00.000" }
                }
            }
        });
        let rich_http = MockHttp(RefCell::new(vec![
            auth_ok(uid),
            // 1) root pid@02.00.000: exact None, latest 01.00.000 -> Greater -> ok
            ok_json(json!([]), &[]),
            ok_json(json!([{"id": pid, "version": "01.00.000"}]), &[]),
            // 2) preceding pid@01.00.000: exact 01.00.000, latest 02.00.000 -> preceding ok
            ok_json(json!([{"id": pid, "version": "01.00.000"}]), &[]),
            ok_json(json!([{"id": pid, "version": "02.00.000"}]), &[]),
            // 3) referenceToFlowDataSet (path fallback!) fid@01.00.000: exact 01.00.000, latest 01.00.000 -> ok
            ok_json(json!([{"id": fid, "version": "01.00.000"}]), &[]),
            ok_json(json!([{"id": fid, "version": "01.00.000"}]), &[]),
            // 4) byFlowUuid rid (no version!) -> latest only -> version_missing
            ok_json(json!([{"id": rid, "version": "01.00.000"}]), &[]),
            // 5) missingVerRef rid2@01.00.000: exact None, latest 02.00.000 -> missing_version
            ok_json(json!([]), &[]),
            ok_json(json!([{"id": rid2, "version": "02.00.000"}]), &[]),
            // 6) failRef uid@01.00.000 -> 500 -> lookup_failed
            raw_http(500, "{}"),
        ]));
        let rich_rep = check_dataset_references(&rich_doc, &dir, &env, false, &rich_http).unwrap();
        assert_eq!(rich_rep["status"], json!("blocked_remote_verification"));
        // Root Less (version_outdated), Root Equal (missing_version), Root exact < latest (version_outdated).
        for (root_ver, exact_resp, latest_resp) in [
            (
                "01.00.000",
                ok_json(json!([]), &[]),
                ok_json(json!([{"id": pid, "version": "02.00.000"}]), &[]),
            ),
            (
                "01.00.000",
                ok_json(json!([]), &[]),
                ok_json(json!([{"id": pid, "version": "01.00.000"}]), &[]),
            ),
            (
                "01.00.000",
                ok_json(json!([{"id": pid, "version": "01.00.000"}]), &[]),
                ok_json(json!([{"id": pid, "version": "02.00.000"}]), &[]),
            ),
        ] {
            let doc = json!({
                "contactDataSet": {
                    "contactInformation": { "dataSetInformation": { "common:UUID": pid } },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": root_ver } }
                }
            });
            let _ = check_dataset_references(
                &doc,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![auth_ok(uid), exact_resp, latest_resp])),
            )
            .unwrap();
        }

        // read_exact_flow_name_evidence_remote edges.
        assert_eq!(
            read_exact_flow_name_evidence_remote(&[], &dir, &env, false, &empty_http, 1, 0)
                .unwrap()
                .0
                .len(),
            0
        );
        let one_ent = vec![
            (fid.to_string(), "01.00.000".to_string(), "p0".to_string()),
            (fid.to_string(), "01.00.000".to_string(), "p1".to_string()),
        ];
        assert!(
            read_exact_flow_name_evidence_remote(&one_ent, &dir, &env, true, &empty_http, 0, 0)
                .is_err()
        );
        assert!(
            read_exact_flow_name_evidence_remote(
                &one_ent,
                &dir,
                &bad_env,
                false,
                &empty_http,
                0,
                0
            )
            .is_err()
        );
        assert!(
            read_exact_flow_name_evidence_remote(
                &one_ent,
                &dir,
                &no_sess_env,
                false,
                &empty_http,
                0,
                0
            )
            .is_err()
        );
        // Duplicate key + 2-row response -> Null doc.
        let (evs2, fails2) = read_exact_flow_name_evidence_remote(
            &one_ent,
            &dir,
            &env,
            false,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                ok_json(json!([{"id": fid, "version": "01.00.000"}, {"id": fid, "version": "01.00.000"}]), &[]),
            ])),
            0,
            0,
        )
        .unwrap();
        assert_eq!(evs2[0].document, Value::Null);
        assert!(fails2.is_empty());
        // Non-array 200 JSON -> failure.
        let (_, fails_bad) = read_exact_flow_name_evidence_remote(
            &one_ent[..1],
            &dir,
            &env,
            false,
            &MockHttp(RefCell::new(vec![auth_ok(uid), ok_json(json!({}), &[])])),
            0,
            0,
        )
        .unwrap();
        assert_eq!(fails_bad.len(), 1);
        // 400 with 57014 retry + non-retryable 400 + SUPABASE_ err propagation + transient retry exhaustion.
        let (_, fails_400) = read_exact_flow_name_evidence_remote(
            &one_ent[..1],
            &dir,
            &env,
            false,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                raw_http(400, r#"{"code":"57014"}"#),
                raw_http(400, r#"{"code":"PGRST116"}"#),
            ])),
            1,
            0,
        )
        .unwrap();
        assert_eq!(fails_400.len(), 1);
        assert_eq!(
            read_exact_flow_name_evidence_remote(
                &one_ent[..1],
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    Err(AppError::cli("SUPABASE_OAUTH_LOGIN_REQUIRED", "login", 1)),
                ])),
                1,
                0,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        let (_, fails_tr) = read_exact_flow_name_evidence_remote(
            &one_ent[..1],
            &dir,
            &env,
            false,
            &MockHttp(RefCell::new(vec![
                auth_ok(uid),
                Err(AppError::cli_with_details(
                    "DATASET_READ_FAILED",
                    "t",
                    1,
                    json!({"transient": true}),
                )),
                Err(AppError::cli_with_details(
                    "DATASET_READ_FAILED",
                    "t",
                    1,
                    json!({"transient": true}),
                )),
            ])),
            1,
            0,
        )
        .unwrap();
        assert_eq!(fails_tr.len(), 1);

        // fetch_process_annual_evidence_remote edges.
        let mut no_step = |_: &[Value]| -> Option<(String, String, String)> { None };
        let _ = no_step(&[]);
        assert!(
            fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut no_step,
                &dir,
                &env,
                true,
                &empty_http
            )
            .is_err()
        );
        assert!(
            fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut no_step,
                &dir,
                &bad_env,
                false,
                &empty_http
            )
            .is_err()
        );
        assert!(
            fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut no_step,
                &dir,
                &no_sess_env,
                false,
                &empty_http
            )
            .is_err()
        );
        let mut one_step =
            |_: &[Value]| Some(("flow".to_string(), fid.to_string(), "01.00.000".to_string()));
        assert!(
            fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut one_step,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![auth_ok(uid), raw_http(500, "{}")])),
            )
            .is_err()
        );
        assert_eq!(
            fetch_process_annual_evidence_remote(
                &[],
                &[],
                &mut one_step,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![
                    auth_ok(uid),
                    ok_json(json!([]), &[("content-range", "*/0")])
                ])),
            )
            .unwrap_err()
            .code,
            "ANNUAL_REFERENCE_UNAVAILABLE"
        );
        assert_eq!(
            fetch_process_annual_evidence_remote(
                &[json!({"stale": true})],
                &[],
                &mut no_step,
                &dir,
                &env,
                false,
                &MockHttp(RefCell::new(vec![auth_ok(uid)])),
            )
            .unwrap_err()
            .code,
            "ANNUAL_REFERENCE_STALE"
        );

        // Model row with json_tg object and non-object coverage.
        let rt = require_supabase_rest_runtime(&env, &dir).unwrap();
        let mut model_tok = tok.clone();
        let model_page = dataset_read_page(
            "model",
            &DatasetQueryParams {
                id: Some(fid),
                version: Some("01.00.000"),
                owner: None,
                state: None,
                include_content: true,
                omit_exact_count: false,
                limit: 2,
                offset: 0,
            },
            &rt,
            &MockHttp(RefCell::new(vec![ok_json(
                json!([
                    {
                        "id": fid,
                        "version": "01.00.000",
                        "json": { "lifeCycleModelDataSet": {} },
                        "json_tg": { "submodels": [] }
                    },
                    {
                        "id": fid,
                        "version": "01.00.000",
                        "json": { "lifeCycleModelDataSet": {} },
                        "json_tg": null
                    }
                ]),
                &[("content-range", "0-1/2")],
            )])),
            &mut model_tok,
            false,
            false,
        )
        .unwrap();
        assert!(model_page.records[0].model_graph.is_some());
        assert!(model_page.records[1].model_graph.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
