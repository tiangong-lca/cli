use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::envelope::{AppError, format_utc_iso8601, resolve_path, write_private_file_atomic};

pub const PRODUCTION_PROJECT_URL: &str = "https://qgzvkongdjqiiamzbbts.supabase.co";
pub const PRODUCTION_API_BASE_URL: &str = "https://qgzvkongdjqiiamzbbts.supabase.co/functions/v1";
pub const PRODUCTION_PUBLISHABLE_KEY: &str = "sb_publishable_EFWH4E61tpAtf82WQ37xTA_Fxa5OPyg";
pub const PRODUCTION_OAUTH_CLIENT_ID: &str = "1837c6d3-3c9d-48e0-bbf7-b532b78f9f76";
pub const DEFAULT_OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:53682/callback";
const SESSION_REFRESH_WINDOW_SECONDS: i64 = 300;
const OAUTH_RESPONSE_MAX_BYTES: usize = 64 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupabaseAuthMode {
    OAuth,
    AccessToken,
}

#[derive(Debug, Clone)]
pub struct SupabaseRestRuntime {
    pub project_base_url: String,
    pub rest_base_url: String,
    pub auth_mode: SupabaseAuthMode,
    pub oauth_client_id: Option<String>,
    pub access_token: Option<String>,
    pub publishable_key: String,
    pub session_file: Option<PathBuf>,
    pub force_reauth: bool,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait HttpTransport {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&str>,
        timeout_ms: u64,
        max_bytes: Option<usize>,
    ) -> Result<HttpResponse, AppError>;
}

pub struct UreqTransport;

impl HttpTransport for UreqTransport {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&str>,
        timeout_ms: u64,
        max_bytes: Option<usize>,
    ) -> Result<HttpResponse, AppError> {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_millis(timeout_ms)))
            .build();
        let agent: ureq::Agent = config.into();
        let response = match method {
            "GET" => {
                let mut req = agent.get(url);
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.call()
            }
            "POST" => {
                let mut req = agent.post(url);
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.send(body.unwrap_or(""))
            }
            _ => {
                return Err(AppError::cli(
                    "REMOTE_REQUEST_FAILED",
                    format!("Unsupported HTTP method: {method}"),
                    1,
                ));
            }
        }
        .map_err(|err| {
            let timed_out = matches!(err, ureq::Error::Timeout(_));
            AppError::cli(
                "DATASET_READ_FAILED",
                if timed_out {
                    "Dataset read timed out."
                } else {
                    "Dataset read failed."
                },
                1,
            )
        })?;

        let status = response.status().as_u16();
        let content_length_header = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        if let Some(limit) = max_bytes
            && let Some(parsed) = content_length_header
                .as_deref()
                .and_then(|s| s.trim().parse::<usize>().ok())
            && parsed > limit
        {
            return Err(AppError::cli(
                "OAUTH_RESPONSE_TOO_LARGE",
                "OAuth response exceeded the byte limit.",
                1,
            ));
        }

        let read_err =
            |_| AppError::cli("REMOTE_REQUEST_FAILED", "Failed reading HTTP response.", 1);
        let mut reader = response.into_body().into_reader();
        let mut buf = Vec::new();
        if let Some(limit) = max_bytes {
            let mut limited = reader.take((limit + 1) as u64);
            limited.read_to_end(&mut buf).map_err(read_err)?;
            if buf.len() > limit {
                return Err(AppError::cli(
                    "OAUTH_RESPONSE_TOO_LARGE",
                    "OAuth response exceeded the byte limit.",
                    1,
                ));
            }
        } else {
            reader.read_to_end(&mut buf).map_err(read_err)?;
        }
        let text = String::from_utf8(buf).map_err(|_| {
            AppError::cli(
                "REMOTE_INVALID_JSON",
                "HTTP response was not valid UTF-8.",
                1,
            )
        })?;
        Ok(HttpResponse { status, body: text })
    }
}

pub fn assert_online(offline: bool) -> Result<(), AppError> {
    if offline {
        return Err(AppError::cli(
            "CLI_OFFLINE_NETWORK_BLOCKED",
            "Network access is blocked in --offline mode.",
            69,
        ));
    }
    Ok(())
}

fn trim_env(env: &BTreeMap<String, String>, key: &str) -> String {
    env.get(key)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

fn strip_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}

fn parse_bool_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn is_production_base(value: &str) -> bool {
    let stripped = strip_trailing_slashes(value);
    stripped == PRODUCTION_PROJECT_URL
        || stripped == PRODUCTION_API_BASE_URL
        || stripped == format!("{PRODUCTION_PROJECT_URL}/rest/v1")
}

pub fn has_production_profile_mismatch(env: &BTreeMap<String, String>) -> bool {
    let base = trim_env(env, "TIANGONG_LCA_API_BASE_URL");
    !base.is_empty()
        && !is_production_base(&base)
        && (trim_env(env, "TIANGONG_LCA_OAUTH_CLIENT_ID")
            .eq_ignore_ascii_case(PRODUCTION_OAUTH_CLIENT_ID)
            || trim_env(env, "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY") == PRODUCTION_PUBLISHABLE_KEY)
}

fn resolve_production_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut resolved = env.clone();
    let mode = trim_env(env, "TIANGONG_LCA_AUTH_MODE").to_ascii_lowercase();
    if (!mode.is_empty() && mode != "oauth")
        || !trim_env(env, "TIANGONG_LCA_ACCESS_TOKEN").is_empty()
    {
        return resolved;
    }
    let base = trim_env(env, "TIANGONG_LCA_API_BASE_URL");
    if !base.is_empty() && !is_production_base(&base) {
        return resolved;
    }
    let defaults = [
        ("TIANGONG_LCA_API_BASE_URL", PRODUCTION_API_BASE_URL),
        (
            "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY",
            PRODUCTION_PUBLISHABLE_KEY,
        ),
        ("TIANGONG_LCA_OAUTH_CLIENT_ID", PRODUCTION_OAUTH_CLIENT_ID),
        (
            "TIANGONG_LCA_OAUTH_REDIRECT_URI",
            DEFAULT_OAUTH_REDIRECT_URI,
        ),
    ];
    for (key, default_val) in &defaults[1..] {
        let configured = trim_env(env, key);
        if !configured.is_empty() {
            let matches = if *key == "TIANGONG_LCA_OAUTH_CLIENT_ID" {
                configured.eq_ignore_ascii_case(default_val)
            } else {
                configured == *default_val
            };
            if !matches {
                return resolved;
            }
        }
    }
    for (key, default_val) in defaults {
        if trim_env(env, key).is_empty() {
            resolved.insert(key.to_string(), default_val.to_string());
        }
    }
    resolved
}

fn is_canonical_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, b) in bytes.iter().enumerate() {
        match idx {
            8 | 13 | 18 | 23 => {
                if *b != b'-' {
                    return false;
                }
            }
            14 => {
                if !(b'1'..=b'8').contains(b) {
                    return false;
                }
            }
            19 => {
                if !matches!(b.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b') {
                    return false;
                }
            }
            _ => {
                if !b.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

pub fn derive_supabase_project_base_url(api_base_url: &str) -> Result<String, AppError> {
    let normalized = strip_trailing_slashes(api_base_url.trim());
    if normalized.is_empty() {
        return Err(AppError::cli(
            "SUPABASE_REST_BASE_URL_INVALID",
            "Cannot derive Supabase URLs from an empty API base URL.",
            2,
        ));
    }
    if let Some(prefix) = normalized.strip_suffix("/functions/v1") {
        return Ok(prefix.to_string());
    }
    if let Some(prefix) = normalized.strip_suffix("/rest/v1") {
        return Ok(prefix.to_string());
    }
    if let Ok(parsed) = Url::parse(normalized)
        && matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some()
        && parsed.path() == "/"
        && parsed.query().is_none()
        && parsed.fragment().is_none()
    {
        return Ok(normalized.to_string());
    }
    Err(AppError::cli(
        "SUPABASE_REST_BASE_URL_INVALID",
        "Cannot derive a Supabase project base URL from TIANGONG_LCA_API_BASE_URL. Use a Supabase project base URL, a /functions/v1 base URL, or a /rest/v1 base URL.",
        2,
    ))
}

fn resolve_default_session_file(env: &BTreeMap<String, String>, cwd: &Path) -> PathBuf {
    let xdg = trim_env(env, "XDG_STATE_HOME");
    if !xdg.is_empty() {
        return PathBuf::from(xdg)
            .join("tiangong-lca-cli")
            .join("session.json");
    }
    let home = trim_env(env, "HOME");
    let home = if home.is_empty() {
        trim_env(env, "USERPROFILE")
    } else {
        home
    };
    if !home.is_empty() {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("tiangong-lca-cli")
            .join("session.json");
    }
    resolve_path(cwd, ".tiangong-lca-session.json")
}

pub fn require_supabase_rest_runtime(
    configured_env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<SupabaseRestRuntime, AppError> {
    if has_production_profile_mismatch(configured_env) {
        return Err(AppError::cli(
            "SUPABASE_RUNTIME_PROFILE_MISMATCH",
            "Official Production OAuth configuration cannot be used with another API project.",
            2,
        ));
    }
    let env = resolve_production_env(configured_env);
    let api_base_url = trim_env(&env, "TIANGONG_LCA_API_BASE_URL");
    let oauth_client_id = trim_env(&env, "TIANGONG_LCA_OAUTH_CLIENT_ID");
    let access_token = trim_env(&env, "TIANGONG_LCA_ACCESS_TOKEN");
    let configured_mode = trim_env(&env, "TIANGONG_LCA_AUTH_MODE").to_ascii_lowercase();
    let publishable_key = trim_env(&env, "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY");
    let session_file_raw = trim_env(&env, "TIANGONG_LCA_SESSION_FILE");
    let disable_session_cache =
        parse_bool_env(&trim_env(&env, "TIANGONG_LCA_DISABLE_SESSION_CACHE"));
    let force_reauth = parse_bool_env(&trim_env(&env, "TIANGONG_LCA_FORCE_REAUTH"));

    let auth_mode = if !configured_mode.is_empty() {
        match configured_mode.as_str() {
            "oauth" => Some(SupabaseAuthMode::OAuth),
            "access-token" => Some(SupabaseAuthMode::AccessToken),
            _ => {
                return Err(AppError::cli(
                    "SUPABASE_AUTH_MODE_INVALID",
                    "TIANGONG_LCA_AUTH_MODE must be oauth or access-token.",
                    2,
                ));
            }
        }
    } else if !access_token.is_empty() {
        Some(SupabaseAuthMode::AccessToken)
    } else if !oauth_client_id.is_empty() {
        Some(SupabaseAuthMode::OAuth)
    } else {
        None
    };

    let mut missing = Vec::new();
    if api_base_url.is_empty() {
        missing.push("TIANGONG_LCA_API_BASE_URL");
    }
    if auth_mode.is_none() {
        missing.push("TIANGONG_LCA_OAUTH_CLIENT_ID or TIANGONG_LCA_ACCESS_TOKEN");
    }
    if publishable_key.is_empty() {
        missing.push("TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY");
    }
    if !missing.is_empty() {
        return Err(AppError::cli(
            "SUPABASE_REST_ENV_REQUIRED",
            format!("Missing Supabase REST runtime env: {}", missing.join(", ")),
            2,
        ));
    }
    let auth_mode = auth_mode.unwrap();
    if auth_mode == SupabaseAuthMode::OAuth && oauth_client_id.is_empty() {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_CLIENT_ID_REQUIRED",
            "OAuth auth mode requires TIANGONG_LCA_OAUTH_CLIENT_ID.",
            2,
        ));
    }
    if auth_mode == SupabaseAuthMode::AccessToken && access_token.is_empty() {
        return Err(AppError::cli(
            "SUPABASE_ACCESS_TOKEN_REQUIRED",
            "Access-token auth mode requires TIANGONG_LCA_ACCESS_TOKEN.",
            2,
        ));
    }
    let normalized_client_id = if auth_mode == SupabaseAuthMode::OAuth {
        let lower = oauth_client_id.to_ascii_lowercase();
        if !is_canonical_uuid(&lower) {
            return Err(AppError::cli(
                "OAUTH_CLIENT_ID_INVALID",
                "TIANGONG_LCA_OAUTH_CLIENT_ID must be a canonical UUID.",
                2,
            ));
        }
        Some(lower)
    } else {
        None
    };

    let project_base_url = derive_supabase_project_base_url(&api_base_url)?;
    let rest_base_url = format!("{project_base_url}/rest/v1");
    let session_file = if auth_mode == SupabaseAuthMode::AccessToken || disable_session_cache {
        None
    } else if !session_file_raw.is_empty() {
        Some(resolve_path(cwd, &session_file_raw))
    } else {
        Some(resolve_default_session_file(&env, cwd))
    };

    Ok(SupabaseRestRuntime {
        project_base_url,
        rest_base_url,
        auth_mode,
        oauth_client_id: normalized_client_id,
        access_token: (auth_mode == SupabaseAuthMode::AccessToken).then_some(access_token),
        publishable_key,
        session_file,
        force_reauth,
    })
}

pub fn fingerprint_secret(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.trim().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256:{hex}")
}

#[derive(Debug, Clone)]
struct CachedSession {
    supabase_url: String,
    publishable_key_fingerprint: String,
    auth_binding_fingerprint: String,
    user_email: String,
    access_token: String,
    refresh_token: String,
    expires_at: Option<i64>,
    granted_scopes: Vec<String>,
}

fn read_cached_session(path: &Path) -> Option<CachedSession> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o077) != 0 {
            return None;
        }
    }
    let raw = fs::read_to_string(path).ok().unwrap_or_default();
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    if obj.get("schema_version").and_then(Value::as_i64) != Some(2)
        || obj.get("auth_method").and_then(Value::as_str) != Some("oauth")
    {
        return None;
    }
    let str_field = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let expires_at = match obj.get("expires_at") {
        Some(Value::Null) => None,
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f.floor() as i64)),
        _ => return None,
    };
    let scopes_arr = obj.get("granted_scopes").and_then(Value::as_array)?;
    let mut scopes = Vec::with_capacity(scopes_arr.len());
    for s in scopes_arr {
        let text = s.as_str().map(str::trim).filter(|t| !t.is_empty())?;
        scopes.push(text.to_string());
    }
    let fields = [
        "updated_at_utc",
        "supabase_url",
        "publishable_key_fingerprint",
        "auth_binding_fingerprint",
        "user_email",
        "access_token",
        "refresh_token",
    ];
    let mut vals = Vec::with_capacity(fields.len());
    for key in fields {
        vals.push(str_field(key)?);
    }
    Some(CachedSession {
        supabase_url: vals.remove(1),
        publishable_key_fingerprint: vals.remove(1),
        auth_binding_fingerprint: vals.remove(1),
        user_email: vals.remove(1),
        access_token: vals.remove(1),
        refresh_token: vals.remove(1),
        expires_at,
        granted_scopes: scopes,
    })
}

fn write_cached_session(
    path: &Path,
    session: &CachedSession,
    now: SystemTime,
) -> Result<(), AppError> {
    let record = json!({
        "schema_version": 2,
        "auth_method": "oauth",
        "supabase_url": session.supabase_url,
        "publishable_key_fingerprint": session.publishable_key_fingerprint,
        "auth_binding_fingerprint": session.auth_binding_fingerprint,
        "user_email": session.user_email,
        "access_token": session.access_token,
        "refresh_token": session.refresh_token,
        "expires_at": session.expires_at,
        "granted_scopes": session.granted_scopes,
        "updated_at_utc": format_utc_iso8601(now),
    });
    let text = format!("{}\n", serde_json::to_string_pretty(&record).unwrap());
    write_private_file_atomic(path, &text, true).map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })
}

fn refresh_oauth_session(
    runtime: &SupabaseRestRuntime,
    session_path: &Path,
    current: &CachedSession,
    transport: &dyn HttpTransport,
    now: SystemTime,
) -> Result<CachedSession, AppError> {
    let client_id = runtime.oauth_client_id.as_deref().unwrap();
    let token_url = format!("{}/auth/v1/oauth/token", runtime.project_base_url);
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", &current.refresh_token)
        .append_pair("client_id", client_id);
    let body = form.finish();
    let token_resp = transport.request(
        "POST",
        &token_url,
        &[
            ("Accept".to_string(), "application/json".to_string()),
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        Some(&body),
        DEFAULT_TIMEOUT_MS,
        Some(OAUTH_RESPONSE_MAX_BYTES),
    )?;
    let parsed: Value = serde_json::from_str(&token_resp.body).map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })?;
    if token_resp.status == 400 {
        let is_terminal = parsed.get("error").and_then(Value::as_str) == Some("invalid_grant")
            || parsed.get("error").and_then(Value::as_str) == Some("refresh_token_not_found")
            || parsed.get("error_code").and_then(Value::as_str) == Some("refresh_token_not_found")
            || parsed.get("code").and_then(Value::as_str) == Some("refresh_token_not_found");
        if is_terminal {
            let _ = fs::remove_file(session_path);
            return Err(AppError::cli(
                "SUPABASE_OAUTH_LOGIN_REQUIRED",
                "No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.",
                1,
            ));
        }
    }
    if !(200..300).contains(&token_resp.status) {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        ));
    }
    let access_token = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::cli(
                "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
                "OAuth refresh could not complete. Retry the command later.",
                1,
            )
        })?
        .to_string();
    let refresh_token = parsed
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| current.refresh_token.clone());
    let token_type_ok = parsed
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("bearer"));
    let expires_in = parsed
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0);
    if !token_type_ok || expires_in.is_none() {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        ));
    }
    let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let userinfo_url = format!("{}/auth/v1/oauth/userinfo", runtime.project_base_url);
    let user_resp = transport.request(
        "GET",
        &userinfo_url,
        &[
            ("Accept".to_string(), "application/json".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {access_token}"),
            ),
        ],
        None,
        DEFAULT_TIMEOUT_MS,
        Some(OAUTH_RESPONSE_MAX_BYTES),
    )?;
    if !(200..300).contains(&user_resp.status) {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        ));
    }
    let user_val: Value = serde_json::from_str(&user_resp.body).map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })?;
    let email = user_val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 320)
        .ok_or_else(|| {
            AppError::cli(
                "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
                "OAuth refresh could not complete. Retry the command later.",
                1,
            )
        })?
        .to_string();
    let mut scopes: Vec<String> = parsed
        .get("scope")
        .and_then(Value::as_str)
        .map(|s| {
            let mut items: Vec<String> = s.split_whitespace().map(ToString::to_string).collect();
            items.sort();
            items.dedup();
            items
        })
        .unwrap_or_default();
    if scopes.is_empty() {
        scopes = current.granted_scopes.clone();
    }
    let updated = CachedSession {
        supabase_url: current.supabase_url.clone(),
        publishable_key_fingerprint: current.publishable_key_fingerprint.clone(),
        auth_binding_fingerprint: current.auth_binding_fingerprint.clone(),
        user_email: email,
        access_token,
        refresh_token,
        expires_at: Some(now_secs + expires_in.unwrap()),
        granted_scopes: scopes,
    };
    write_cached_session(session_path, &updated, now)?;
    Ok(updated)
}

pub fn resolve_access_token(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    force_refresh: bool,
) -> Result<String, AppError> {
    if runtime.auth_mode == SupabaseAuthMode::AccessToken {
        let token = runtime.access_token.as_deref().unwrap().trim();
        let url = format!("{}/auth/v1/user", runtime.project_base_url);
        let resp = transport.request(
            "GET",
            &url,
            &[
                ("Accept".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), format!("Bearer {token}")),
                ("apikey".to_string(), runtime.publishable_key.clone()),
            ],
            None,
            DEFAULT_TIMEOUT_MS,
            None,
        )?;
        if resp.status == 429 || resp.status >= 500 {
            return Err(AppError::cli(
                "SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE",
                "Access-token verification could not complete. Retry the command later.",
                1,
            ));
        }
        if !(200..300).contains(&resp.status) {
            return Err(AppError::cli(
                "SUPABASE_ACCESS_TOKEN_INVALID",
                "TIANGONG_LCA_ACCESS_TOKEN did not resolve to an authenticated user.",
                1,
            ));
        }
        let val: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        let id_ok = val
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let role_ok = val.get("role").and_then(Value::as_str) == Some("authenticated");
        let email_ok = val
            .get("email")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !id_ok || !role_ok || !email_ok {
            return Err(AppError::cli(
                "SUPABASE_ACCESS_TOKEN_INVALID",
                "TIANGONG_LCA_ACCESS_TOKEN did not resolve to an authenticated user.",
                1,
            ));
        }
        return Ok(token.to_string());
    }

    let pub_fp = fingerprint_secret(&runtime.publishable_key);
    let bind_fp = fingerprint_secret(&format!(
        "oauth-client:{}",
        runtime.oauth_client_id.as_deref().unwrap()
    ));
    let now = SystemTime::now();
    let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    if let Some(session_path) = runtime.session_file.as_deref()
        && let Some(rec) = read_cached_session(session_path).filter(|rec| {
            rec.supabase_url == runtime.project_base_url
                && rec.publishable_key_fingerprint == pub_fp
                && rec.auth_binding_fingerprint == bind_fp
        })
    {
        if !force_refresh
            && !runtime.force_reauth
            && rec
                .expires_at
                .is_some_and(|exp| exp > now_secs + SESSION_REFRESH_WINDOW_SECONDS)
        {
            return Ok(rec.access_token);
        }
        if !runtime.force_reauth {
            let refreshed = refresh_oauth_session(runtime, session_path, &rec, transport, now)?;
            return Ok(refreshed.access_token);
        }
    }
    Err(AppError::cli(
        "SUPABASE_OAUTH_LOGIN_REQUIRED",
        "No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.",
        1,
    ))
}

#[derive(Debug, Clone)]
pub struct PublicDatasetRecord {
    pub id: String,
    pub version: String,
    pub content: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub struct PublicDatasetPage {
    pub records: Vec<PublicDatasetRecord>,
    pub environment: String,
}

fn is_safe_service_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.len() == 5 {
        return bytes[0..2]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && bytes[2..5].iter().all(|b| b.is_ascii_digit());
    }
    if bytes.len() == 8 && &bytes[0..5] == b"PGRST" {
        return bytes[5..8].iter().all(|b| b.is_ascii_digit());
    }
    false
}

fn build_dataset_read_error(status: u16, body: &str) -> AppError {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let raw_code = parsed
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let service_code = is_safe_service_code(raw_code).then(|| raw_code.to_string());
    let timed_out = service_code.as_deref() == Some("57014") || matches!(status, 408 | 504);
    AppError::cli(
        "DATASET_READ_FAILED",
        if timed_out {
            "Dataset read timed out."
        } else {
            "Dataset read failed."
        },
        1,
    )
}

fn normalize_payload(payload: &Value, lookup_key: &str) -> Result<Map<String, Value>, AppError> {
    if let Some(raw_str) = payload.as_str() {
        let parsed: Value = serde_json::from_str(raw_str).map_err(|_| {
            AppError::cli(
                "SUPABASE_REST_PAYLOAD_INVALID_JSON",
                format!("Supabase REST payload was not valid JSON for {lookup_key}."),
                1,
            )
        })?;
        return parsed.as_object().cloned().ok_or_else(|| {
            AppError::cli(
                "SUPABASE_REST_PAYLOAD_INVALID",
                format!("Supabase REST payload was not a JSON object for {lookup_key}."),
                1,
            )
        });
    }
    payload.as_object().cloned().ok_or_else(|| {
        AppError::cli(
            "SUPABASE_REST_PAYLOAD_MISSING",
            format!("Supabase REST payload was missing json for {lookup_key}."),
            1,
        )
    })
}

pub struct PublicDatasetLookup<'a> {
    pub table: &'a str,
    pub wrapper: &'a str,
    pub id: &'a str,
    pub version: &'a str,
    pub include_model_links: bool,
}

pub fn read_public_dataset_exact_or_latest(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    access_token: &mut String,
    lookup: &PublicDatasetLookup<'_>,
) -> Result<PublicDatasetPage, AppError> {
    let table = lookup.table;
    let wrapper = lookup.wrapper;
    let id = lookup.id;
    let version = lookup.version;
    let include_model_links = lookup.include_model_links;
    let mut url = Url::parse(&format!("{}/{table}", runtime.rest_base_url)).unwrap();
    let select = if include_model_links {
        "id,version,user_id,state_code,modified_at,json,model_id,model_version"
    } else {
        "id,version,user_id,state_code,modified_at,json"
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("select", select);
        pairs.append_pair("id", &format!("eq.{id}"));
        if version != "latest" {
            pairs.append_pair("version", &format!("eq.{version}"));
        }
        pairs.append_pair("state_code", "eq.100");
        if version == "latest" {
            pairs.append_pair("order", "version.desc");
        } else {
            pairs.append_pair("order", "id.asc,version.asc");
        }
    }
    let req_url = url.to_string();
    let make_headers = |tok: &str| {
        vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("Accept-Profile".to_string(), "public".to_string()),
            ("Authorization".to_string(), format!("Bearer {tok}")),
            ("apikey".to_string(), runtime.publishable_key.clone()),
            ("Range".to_string(), "0-0".to_string()),
            ("Range-Unit".to_string(), "items".to_string()),
            ("Prefer".to_string(), "count=exact".to_string()),
        ]
    };

    let mut resp = transport.request(
        "GET",
        &req_url,
        &make_headers(access_token),
        None,
        DEFAULT_TIMEOUT_MS,
        None,
    )?;
    if matches!(resp.status, 401 | 403) && runtime.auth_mode == SupabaseAuthMode::OAuth {
        *access_token = resolve_access_token(runtime, transport, true)?;
        resp = transport.request(
            "GET",
            &req_url,
            &make_headers(access_token),
            None,
            DEFAULT_TIMEOUT_MS,
            None,
        )?;
    }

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
    if rows.len() > 1 {
        return Err(AppError::cli(
            "DATASET_RESPONSE_INVALID",
            "Dataset response was not an array.",
            1,
        ));
    }

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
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
        if row_id != id || (version != "latest" && row_version != version) {
            return Err(AppError::cli(
                "DATASET_RESPONSE_INVALID",
                "Dataset response has invalid identity.",
                1,
            ));
        }
        let lookup_key = format!("{row_id}@{row_version}");
        let content = normalize_payload(obj.get("json").unwrap_or(&Value::Null), &lookup_key)?;
        if !content.get(wrapper).is_some_and(Value::is_object) {
            return Err(AppError::cli(
                "DATASET_RESPONSE_INVALID",
                "Dataset response has an unexpected content type.",
                1,
            ));
        }
        records.push(PublicDatasetRecord {
            id: row_id.to_string(),
            version: row_version.to_string(),
            content,
        });
    }

    let environment = Url::parse(&runtime.rest_base_url)
        .unwrap()
        .origin()
        .ascii_serialization();

    Ok(PublicDatasetPage {
        records,
        environment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{BufRead, BufReader, Write as IoWrite};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-supa-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockHttp {
        responses: RefCell<Vec<Result<HttpResponse, AppError>>>,
    }

    impl MockHttp {
        fn new(responses: Vec<Result<HttpResponse, AppError>>) -> Self {
            Self {
                responses: RefCell::new(responses),
            }
        }
    }

    impl HttpTransport for MockHttp {
        fn request(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(String, String)],
            _body: Option<&str>,
            _timeout_ms: u64,
            _max_bytes: Option<usize>,
        ) -> Result<HttpResponse, AppError> {
            self.responses.borrow_mut().remove(0)
        }
    }

    fn spawn_once_http(raw_response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(&raw_response);
            let _ = stream.flush();
        });
        format!("http://{addr}")
    }

    #[test]
    fn ureq_transport_handles_get_post_limits_utf8_and_errors() {
        let transport = UreqTransport;
        let url_get = spawn_once_http(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]"
                .to_vec(),
        );
        let res = transport
            .request(
                "GET",
                &url_get,
                &[("X-Test".to_string(), "1".to_string())],
                None,
                5_000,
                Some(64),
            )
            .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.body, "[]");

        let url_post = spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec());
        let res2 = transport
            .request(
                "POST",
                &url_post,
                &[("X-Test".to_string(), "1".to_string())],
                Some("a=b"),
                5_000,
                None,
            )
            .unwrap();
        assert_eq!(res2.body, "ok");

        assert_eq!(
            transport
                .request("DELETE", &url_get, &[], None, 5_000, None)
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );

        let url_bad_cl =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: nope\r\n\r\n".to_vec());
        let _ = transport.request("GET", &url_bad_cl, &[], None, 5_000, Some(10));

        let url_big_cl =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request("GET", &url_big_cl, &[], None, 5_000, Some(10))
                .unwrap_err()
                .code,
            "OAUTH_RESPONSE_TOO_LARGE"
        );

        let url_big_body = spawn_once_http(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789abcdef".to_vec(),
        );
        assert_eq!(
            transport
                .request("GET", &url_big_body, &[], None, 5_000, Some(5))
                .unwrap_err()
                .code,
            "OAUTH_RESPONSE_TOO_LARGE"
        );

        let url_bad_utf8 = spawn_once_http(vec![
            b'H', b'T', b'T', b'P', b'/', b'1', b'.', b'1', b' ', b'2', b'0', b'0', b' ', b'O',
            b'K', b'\r', b'\n', b'C', b'o', b'n', b't', b'e', b'n', b't', b'-', b'L', b'e', b'n',
            b'g', b't', b'h', b':', b' ', b'2', b'\r', b'\n', b'\r', b'\n', 0xff, 0xfe,
        ]);
        assert_eq!(
            transport
                .request("GET", &url_bad_utf8, &[], None, 5_000, None)
                .unwrap_err()
                .code,
            "REMOTE_INVALID_JSON"
        );

        // Connection refused and timeout trigger DATASET_READ_FAILED.
        assert_eq!(
            transport
                .request("GET", "http://127.0.0.1:1", &[], None, 500, None)
                .unwrap_err()
                .code,
            "DATASET_READ_FAILED"
        );

        // Slow server triggers Timeout branch.
        let slow_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_handle = thread::spawn(move || {
            let (_stream, _) = slow_listener.accept().unwrap();
            thread::sleep(Duration::from_millis(120));
        });
        let timeout_err = transport
            .request("GET", &format!("http://{slow_addr}"), &[], None, 40, None)
            .unwrap_err();
        assert_eq!(timeout_err.code, "DATASET_READ_FAILED");
        assert!(timeout_err.message.contains("timed out"));
        let _ = slow_handle.join();

        // Premature EOF triggers read_to_end error in both bounded and unbounded paths.
        let eof_url = spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request("GET", &eof_url, &[], None, 5_000, None)
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );
        let eof_url2 =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request("GET", &eof_url2, &[], None, 5_000, Some(200))
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );
    }

    #[test]
    fn runtime_env_and_url_resolution_match_contract() {
        let dir = temp_dir("env");
        assert!(assert_online(false).is_ok());
        assert_eq!(
            assert_online(true).unwrap_err().code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );

        // Default production profile (including case-insensitive production OAuth client ID).
        let prod = require_supabase_rest_runtime(&BTreeMap::new(), &dir).unwrap();
        assert_eq!(prod.project_base_url, PRODUCTION_PROJECT_URL);
        assert_eq!(prod.auth_mode, SupabaseAuthMode::OAuth);
        let prod_upper = BTreeMap::from([(
            "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
            PRODUCTION_OAUTH_CLIENT_ID.to_ascii_uppercase(),
        )]);
        assert_eq!(
            require_supabase_rest_runtime(&prod_upper, &dir)
                .unwrap()
                .project_base_url,
            PRODUCTION_PROJECT_URL
        );

        // Profile mismatch fails closed.
        let mismatch_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://other.example/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                PRODUCTION_OAUTH_CLIENT_ID.to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&mismatch_env, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_RUNTIME_PROFILE_MISMATCH"
        );

        // Invalid auth mode, missing env, missing client id, missing token, invalid uuid.
        let bad_mode =
            BTreeMap::from([("TIANGONG_LCA_AUTH_MODE".to_string(), "bogus".to_string())]);
        assert_eq!(
            require_supabase_rest_runtime(&bad_mode, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_AUTH_MODE_INVALID"
        );
        let custom_no_auth = BTreeMap::from([(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "https://custom.example".to_string(),
        )]);
        assert_eq!(
            require_supabase_rest_runtime(&custom_no_auth, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_REST_ENV_REQUIRED"
        );
        let oauth_missing_id = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example/rest/v1".to_string(),
            ),
            ("TIANGONG_LCA_AUTH_MODE".to_string(), "oauth".to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&oauth_missing_id, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_CLIENT_ID_REQUIRED"
        );
        let tok_missing = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example".to_string(),
            ),
            (
                "TIANGONG_LCA_AUTH_MODE".to_string(),
                "access-token".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&tok_missing, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_ACCESS_TOKEN_REQUIRED"
        );
        let bad_uuid = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                "not-a-uuid".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&bad_uuid, &dir)
                .unwrap_err()
                .code,
            "OAUTH_CLIENT_ID_INVALID"
        );
        // Custom override disables production defaults.
        let custom_pk = BTreeMap::from([(
            "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
            "other-pk".to_string(),
        )]);
        assert_eq!(
            require_supabase_rest_runtime(&custom_pk, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_REST_ENV_REQUIRED"
        );

        let bad_url_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example/bad/path".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok".to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&bad_url_env, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_REST_BASE_URL_INVALID"
        );

        assert_eq!(
            derive_supabase_project_base_url(" ").unwrap_err().code,
            "SUPABASE_REST_BASE_URL_INVALID"
        );
        assert_eq!(
            derive_supabase_project_base_url("https://a.example/rest/v1/").unwrap(),
            "https://a.example"
        );
        assert_eq!(
            derive_supabase_project_base_url("https://a.example/custom/path")
                .unwrap_err()
                .code,
            "SUPABASE_REST_BASE_URL_INVALID"
        );
        assert!(!is_canonical_uuid("1837c6d3x3c9d-48e0-bbf7-b532b78f9f76"));
        assert!(!is_canonical_uuid("1837c6d3-3c9d-98e0-bbf7-b532b78f9f76"));
        assert!(!is_canonical_uuid("1837c6d3-3c9d-48e0-0bf7-b532b78f9f76"));
        assert!(!is_canonical_uuid("1837c6d3-3c9d-48e0-bbf7-b532b78f9f7z"));

        let xdg_env = BTreeMap::from([("XDG_STATE_HOME".to_string(), "/tmp/xdg".to_string())]);
        assert!(resolve_default_session_file(&xdg_env, &dir).starts_with("/tmp/xdg"));
        let home_env = BTreeMap::from([("HOME".to_string(), "/tmp/home".to_string())]);
        assert!(resolve_default_session_file(&home_env, &dir).starts_with("/tmp/home"));
        assert!(
            resolve_default_session_file(&BTreeMap::new(), &dir)
                .ends_with(".tiangong-lca-session.json")
        );
        assert!(parse_bool_env("true"));
        assert!(!parse_bool_env("false"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auth_session_refresh_and_postgrest_reads_cover_edge_cases() {
        let dir = temp_dir("auth");
        let sess_path = dir.join("session.json");
        let client_id = "11111111-2222-4333-8444-555555555555";
        let env_oauth = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                client_id.to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                sess_path.to_string_lossy().into_owned(),
            ),
        ]);
        let rt_oauth = require_supabase_rest_runtime(&env_oauth, &dir).unwrap();

        // Missing session -> login required.
        assert_eq!(
            resolve_access_token(&rt_oauth, &MockHttp::new(vec![]), false)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );

        // Fresh cached session.
        let future_exp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 3600;
        let fresh_sess = CachedSession {
            supabase_url: rt_oauth.project_base_url.clone(),
            publishable_key_fingerprint: fingerprint_secret("pk_test"),
            auth_binding_fingerprint: fingerprint_secret(&format!("oauth-client:{client_id}")),
            user_email: "u@example.com".to_string(),
            access_token: "acc-fresh".to_string(),
            refresh_token: "ref-1".to_string(),
            expires_at: Some(future_exp),
            granted_scopes: vec!["openid".to_string()],
        };
        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        assert_eq!(
            resolve_access_token(&rt_oauth, &MockHttp::new(vec![]), false).unwrap(),
            "acc-fresh"
        );

        // Forced refresh succeeds and updates cache.
        let refresh_http = MockHttp::new(vec![
            Ok(HttpResponse {
                status: 200,
                body: json!({
                    "access_token": "acc-refreshed",
                    "refresh_token": "ref-2",
                    "token_type": "bearer",
                    "expires_in": 3600,
                    "scope": "email openid"
                })
                .to_string(),
            }),
            Ok(HttpResponse {
                status: 200,
                body: json!({ "sub": client_id, "email": "u@example.com" }).to_string(),
            }),
        ]);
        assert_eq!(
            resolve_access_token(&rt_oauth, &refresh_http, true).unwrap(),
            "acc-refreshed"
        );

        // Terminal refresh failure deletes session and requires login.
        let bad_grant = MockHttp::new(vec![Ok(HttpResponse {
            status: 400,
            body: json!({ "error": "invalid_grant" }).to_string(),
        })]);
        assert_eq!(
            resolve_access_token(&rt_oauth, &bad_grant, true)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        assert!(!sess_path.exists());

        // Write failure on unwritable session path (regular file as parent dir).
        let blocker = dir.join("not-a-dir");
        fs::write(&blocker, "x").unwrap();
        assert_eq!(
            write_cached_session(&blocker.join("sess.json"), &fresh_sess, SystemTime::now())
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );

        // Terminal refresh failure via code/error_code + non-terminal 400.
        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 400,
                    body: json!({ "code": "refresh_token_not_found" }).to_string(),
                })]),
                true,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 400,
                    body: json!({ "error": "temporarily_unavailable" }).to_string(),
                })]),
                true,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );

        // Refresh error branches: invalid json, 500, missing token/bearer/expires_in, userinfo 500/bad json/no email.
        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        for resp_seq in [
            vec![Ok(HttpResponse {
                status: 200,
                body: "{".to_string(),
            })],
            vec![Ok(HttpResponse {
                status: 500,
                body: "{}".to_string(),
            })],
            vec![Ok(HttpResponse {
                status: 200,
                body: json!({"token_type": "bearer"}).to_string(),
            })],
            vec![Ok(HttpResponse {
                status: 200,
                body: json!({"access_token": "a", "token_type": "mac", "expires_in": 10})
                    .to_string(),
            })],
            vec![
                Ok(HttpResponse {
                    status: 200,
                    body: json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                        .to_string(),
                }),
                Ok(HttpResponse {
                    status: 500,
                    body: "{}".to_string(),
                }),
            ],
            vec![
                Ok(HttpResponse {
                    status: 200,
                    body: json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                        .to_string(),
                }),
                Ok(HttpResponse {
                    status: 200,
                    body: "{".to_string(),
                }),
            ],
            vec![
                Ok(HttpResponse {
                    status: 200,
                    body: json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                        .to_string(),
                }),
                Ok(HttpResponse {
                    status: 200,
                    body: "{}".to_string(),
                }),
            ],
        ] {
            assert_eq!(
                resolve_access_token(&rt_oauth, &MockHttp::new(resp_seq), true)
                    .unwrap_err()
                    .code,
                "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
            );
        }

        // Unreadable / non-file / bad-schema / float-expires / missing-fields / permissive session file.
        assert!(read_cached_session(&dir).is_none());
        fs::write(&sess_path, "{").unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(&sess_path, "[]").unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(&sess_path, json!({"schema_version": 1}).to_string()).unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(
            &sess_path,
            json!({"schema_version": 2, "auth_method": "oauth", "expires_at": "bad"}).to_string(),
        )
        .unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(
            &sess_path,
            json!({"schema_version": 2, "auth_method": "oauth", "expires_at": 1800000000.5, "granted_scopes": "nope"}).to_string(),
        )
        .unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(
            &sess_path,
            json!({"schema_version": 2, "auth_method": "oauth", "expires_at": null, "granted_scopes": [" "]}).to_string(),
        )
        .unwrap();
        assert!(read_cached_session(&sess_path).is_none());
        fs::write(
            &sess_path,
            json!({"schema_version": 2, "auth_method": "oauth", "expires_at": null, "granted_scopes": ["openid"]}).to_string(),
        )
        .unwrap();
        assert!(read_cached_session(&sess_path).is_none());

        // force_reauth skips cached session and requires login; transport error propagates in refresh & access-token & read.
        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        let mut rt_reauth = rt_oauth.clone();
        rt_reauth.force_reauth = true;
        assert_eq!(
            resolve_access_token(&rt_reauth, &MockHttp::new(vec![]), false)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        let net_err = || Err(AppError::cli("DATASET_READ_FAILED", "net", 1));
        assert_eq!(
            resolve_access_token(&rt_oauth, &MockHttp::new(vec![net_err()]), true)
                .unwrap_err()
                .code,
            "DATASET_READ_FAILED"
        );
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![
                    Ok(HttpResponse {
                        status: 200,
                        body:
                            json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                                .to_string(),
                    }),
                    net_err(),
                ]),
                true,
            )
            .unwrap_err()
            .code,
            "DATASET_READ_FAILED"
        );
        let mut rt_unwritable = rt_oauth.clone();
        rt_unwritable.session_file = Some(blocker.join("nested.json"));
        assert_eq!(
            refresh_oauth_session(
                &rt_unwritable,
                &blocker.join("nested.json"),
                &fresh_sess,
                &MockHttp::new(vec![
                    Ok(HttpResponse {
                        status: 200,
                        body:
                            json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                                .to_string(),
                    }),
                    Ok(HttpResponse {
                        status: 200,
                        body: json!({"sub": client_id, "email": "u@example.com"}).to_string(),
                    }),
                ]),
                SystemTime::now(),
            )
            .err()
            .unwrap()
            .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&sess_path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_cached_session(&sess_path).is_none());
        }

        // Access-token mode verification branches.
        let env_tok = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok-1".to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_test".to_string(),
            ),
        ]);
        let rt_tok = require_supabase_rest_runtime(&env_tok, &dir).unwrap();
        assert_eq!(
            resolve_access_token(&rt_tok, &MockHttp::new(vec![net_err()]), false)
                .unwrap_err()
                .code,
            "DATASET_READ_FAILED"
        );
        assert_eq!(
            resolve_access_token(
                &rt_tok,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 500,
                    body: "{}".to_string()
                })]),
                false
            )
            .unwrap_err()
            .code,
            "SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE"
        );
        assert_eq!(
            resolve_access_token(
                &rt_tok,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 401,
                    body: "{}".to_string()
                })]),
                false
            )
            .unwrap_err()
            .code,
            "SUPABASE_ACCESS_TOKEN_INVALID"
        );
        assert_eq!(
            resolve_access_token(
                &rt_tok,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 200,
                    body: json!({"id": "u", "role": "anon"}).to_string()
                })]),
                false
            )
            .unwrap_err()
            .code,
            "SUPABASE_ACCESS_TOKEN_INVALID"
        );

        // PostgREST reads: 401 retry with refresh, 404 fail-closed, timeout service code, bad payloads, string json payload.
        assert!(is_safe_service_code("57014"));
        assert!(is_safe_service_code("PGRST116"));
        assert!(!is_safe_service_code("bad"));
        assert_eq!(
            build_dataset_read_error(408, r#"{"code":"57014"}"#).message,
            "Dataset read timed out."
        );
        assert_eq!(
            normalize_payload(&json!("{"), "k").unwrap_err().code,
            "SUPABASE_REST_PAYLOAD_INVALID_JSON"
        );
        assert_eq!(
            normalize_payload(&json!("[]"), "k").unwrap_err().code,
            "SUPABASE_REST_PAYLOAD_INVALID"
        );
        assert_eq!(
            normalize_payload(&Value::Null, "k").unwrap_err().code,
            "SUPABASE_REST_PAYLOAD_MISSING"
        );

        write_cached_session(&sess_path, &fresh_sess, SystemTime::now()).unwrap();
        let mut tok = "old-tok".to_string();
        let retry_http = MockHttp::new(vec![
            Ok(HttpResponse {
                status: 401,
                body: "{}".to_string(),
            }),
            Ok(HttpResponse {
                status: 200,
                body:
                    json!({"access_token": "new-tok", "token_type": "bearer", "expires_in": 3600})
                        .to_string(),
            }),
            Ok(HttpResponse {
                status: 200,
                body: json!({"sub": client_id, "email": "u@example.com"}).to_string(),
            }),
            Ok(HttpResponse {
                status: 200,
                body:
                    json!([{"id": "p1", "version": "01.00.000", "json": "{\"processDataSet\":{}}"}])
                        .to_string(),
            }),
        ]);
        let page = read_public_dataset_exact_or_latest(
            &rt_oauth,
            &retry_http,
            &mut tok,
            &PublicDatasetLookup {
                table: "processes",
                wrapper: "processDataSet",
                id: "p1",
                version: "01.00.000",
                include_model_links: true,
            },
        )
        .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(tok, "new-tok");

        // PostgREST transport errors on initial GET, on 401 refresh failure, on retry GET, and on normalize_payload error.
        let p_lookup = PublicDatasetLookup {
            table: "processes",
            wrapper: "processDataSet",
            id: "p1",
            version: "01.00.000",
            include_model_links: false,
        };
        assert_eq!(
            read_public_dataset_exact_or_latest(
                &rt_tok,
                &MockHttp::new(vec![net_err()]),
                &mut tok,
                &p_lookup
            )
            .err()
            .unwrap()
            .code,
            "DATASET_READ_FAILED"
        );
        assert_eq!(
            read_public_dataset_exact_or_latest(
                &rt_oauth,
                &MockHttp::new(vec![
                    Ok(HttpResponse {
                        status: 401,
                        body: "{}".to_string()
                    }),
                    net_err()
                ]),
                &mut tok,
                &p_lookup,
            )
            .err()
            .unwrap()
            .code,
            "DATASET_READ_FAILED"
        );
        assert_eq!(
            read_public_dataset_exact_or_latest(
                &rt_oauth,
                &MockHttp::new(vec![
                    Ok(HttpResponse { status: 401, body: "{}".to_string() }),
                    Ok(HttpResponse { status: 200, body: json!({"access_token": "t2", "token_type": "bearer", "expires_in": 3600}).to_string() }),
                    Ok(HttpResponse { status: 200, body: json!({"sub": client_id, "email": "u@example.com"}).to_string() }),
                    net_err(),
                ]),
                &mut tok,
                &p_lookup,
            )
            .err()
            .unwrap()
            .code,
            "DATASET_READ_FAILED"
        );
        assert_eq!(
            read_public_dataset_exact_or_latest(
                &rt_tok,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status: 200,
                    body: r#"[{"id":"p1","version":"01.00.000","json":null}]"#.to_string()
                })]),
                &mut tok,
                &p_lookup,
            )
            .err()
            .unwrap()
            .code,
            "SUPABASE_REST_PAYLOAD_MISSING"
        );

        for (status, body, expected_code) in [
            (404, "[]", "DATASET_READ_FAILED"),
            (200, "{", "DATASET_RESPONSE_INVALID"),
            (200, "{}", "DATASET_RESPONSE_INVALID"),
            (200, "[{},{}]", "DATASET_RESPONSE_INVALID"),
            (200, "[1]", "DATASET_RESPONSE_INVALID"),
            (200, "[{}]", "DATASET_RESPONSE_INVALID"),
            (200, r#"[{"id":"p1"}]"#, "DATASET_RESPONSE_INVALID"),
            (
                200,
                r#"[{"id":"other","version":"01.00.000"}]"#,
                "DATASET_RESPONSE_INVALID",
            ),
            (
                200,
                r#"[{"id":"p1","version":"01.00.000","json":{}}]"#,
                "DATASET_RESPONSE_INVALID",
            ),
        ] {
            let err = read_public_dataset_exact_or_latest(
                &rt_tok,
                &MockHttp::new(vec![Ok(HttpResponse {
                    status,
                    body: body.to_string(),
                })]),
                &mut tok,
                &PublicDatasetLookup {
                    table: "processes",
                    wrapper: "processDataSet",
                    id: "p1",
                    version: "01.00.000",
                    include_model_links: false,
                },
            )
            .unwrap_err();
            assert_eq!(err.code, expected_code, "case status={status} body={body}");
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
