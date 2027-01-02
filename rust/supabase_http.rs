use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::envelope::{AppError, format_utc_iso8601, resolve_path, write_private_file_atomic};

pub const PRODUCTION_PROJECT_URL: &str = "https://qgzvkongdjqiiamzbbts.supabase.co";
pub const PRODUCTION_API_BASE_URL: &str = "https://qgzvkongdjqiiamzbbts.supabase.co/functions/v1";
pub const PRODUCTION_PUBLISHABLE_KEY: &str = "sb_publishable_EFWH4E61tpAtf82WQ37xTA_Fxa5OPyg";
pub const PRODUCTION_OAUTH_CLIENT_ID: &str = "1837c6d3-3c9d-48e0-bbf7-b532b78f9f76";
pub const DEFAULT_OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:49191/oauth/callback";
pub const OAUTH_CALLBACK_PATH: &str = "/oauth/callback";
pub const OAUTH_LOGIN_TIMEOUT_MAX_MS: u64 = 5 * 60 * 1000;
pub const AUTH_IDENTITY_MAX_TIMEOUT_MS: u64 = 2_147_483_647;
pub const DEFAULT_OAUTH_SCOPES: &[&str] = &["openid", "email", "profile"];
pub const SESSION_REFRESH_WINDOW_SECONDS: i64 = 300;
pub const OAUTH_RESPONSE_MAX_BYTES: usize = 64 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupabaseAuthMode {
    OAuth,
    AccessToken,
}

impl SupabaseAuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::AccessToken => "access_token",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSource {
    Cache,
    Refresh,
    AccessToken,
}

impl SessionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Refresh => "refresh",
            Self::AccessToken => "access_token",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SupabaseRestRuntime {
    pub project_base_url: String,
    pub rest_base_url: String,
    pub functions_base_url: String,
    pub auth_mode: SupabaseAuthMode,
    pub oauth_client_id: Option<String>,
    pub oauth_redirect_uri: Option<String>,
    pub access_token: Option<String>,
    pub publishable_key: String,
    pub session_file: Option<PathBuf>,
    pub session_file_configured: bool,
    pub disable_session_cache: bool,
    pub force_reauth: bool,
}

#[derive(Debug, Clone)]
pub struct OAuthLoopbackBinding {
    pub redirect_uri: String,
    pub port: u16,
}

#[derive(Debug, Clone)]
pub struct RawHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

#[derive(Debug, Clone, Copy)]
pub struct HttpRequestOptions {
    pub timeout_ms: u64,
    pub max_bytes: Option<usize>,
    pub allow_redirects: bool,
}

impl Default for HttpRequestOptions {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_bytes: None,
            allow_redirects: false,
        }
    }
}

pub trait HttpTransport {
    fn request_raw(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        options: HttpRequestOptions,
    ) -> Result<RawHttpResponse, AppError>;
}

pub fn http_request_text(
    transport: &dyn HttpTransport,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    options: HttpRequestOptions,
) -> Result<HttpResponse, AppError> {
    let raw = transport.request_raw(method, url, headers, body.map(str::as_bytes), options)?;
    let text = String::from_utf8(raw.body).map_err(|_| {
        AppError::cli(
            "REMOTE_INVALID_JSON",
            "HTTP response was not valid UTF-8.",
            1,
        )
    })?;
    Ok(HttpResponse {
        status: raw.status,
        headers: raw.headers,
        body: text,
    })
}

pub struct UreqTransport;

impl HttpTransport for UreqTransport {
    fn request_raw(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        options: HttpRequestOptions,
    ) -> Result<RawHttpResponse, AppError> {
        let has_auth_header = headers.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("apikey")
        });
        let effective_allow_redirects = options.allow_redirects && !has_auth_header;
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(if effective_allow_redirects { 10 } else { 0 })
            .timeout_global(Some(Duration::from_millis(options.timeout_ms)))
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
                req.send(body.unwrap_or(&[]))
            }
            _ => {
                return Err(AppError::cli(
                    "REMOTE_REQUEST_FAILED",
                    format!("Unsupported HTTP method: {method}"),
                    1,
                ));
            }
        }
        .map_err(|err| match err {
            ureq::Error::Timeout(_) => AppError::cli_with_details(
                "DATASET_READ_FAILED",
                "Dataset read timed out.",
                1,
                json!({ "timedOut": true, "transient": true }),
            ),
            ureq::Error::TooManyRedirects => AppError::cli(
                "REMOTE_REDIRECT_BLOCKED",
                "HTTP redirects are not allowed.",
                1,
            ),
            other => {
                let transient = !matches!(other, ureq::Error::Tls(_));
                AppError::cli_with_details(
                    "DATASET_READ_FAILED",
                    "Dataset read failed.",
                    1,
                    json!({ "timedOut": false, "transient": transient }),
                )
            }
        })?;

        let status = response.status().as_u16();
        if !effective_allow_redirects && matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(AppError::cli(
                "REMOTE_REDIRECT_BLOCKED",
                "HTTP redirects are not allowed.",
                1,
            ));
        }

        let mut resp_headers = BTreeMap::new();
        for (name, val) in response.headers() {
            resp_headers.insert(
                name.as_str().to_ascii_lowercase(),
                String::from_utf8_lossy(val.as_bytes()).into_owned(),
            );
        }
        if let Some(limit) = options.max_bytes
            && let Some(parsed) = resp_headers
                .get("content-length")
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
        if let Some(limit) = options.max_bytes {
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
        Ok(RawHttpResponse {
            status,
            headers: resp_headers,
            body: buf,
        })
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

pub fn trim_env(env: &BTreeMap<String, String>, key: &str) -> String {
    env.get(key)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

pub fn strip_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}

pub fn parse_bool_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn is_production_base(value: &str) -> bool {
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

pub fn production_defaults(env: &BTreeMap<String, String>) -> BTreeMap<&'static str, &'static str> {
    let mode = trim_env(env, "TIANGONG_LCA_AUTH_MODE").to_ascii_lowercase();
    if (!mode.is_empty() && mode != "oauth")
        || !trim_env(env, "TIANGONG_LCA_ACCESS_TOKEN").is_empty()
    {
        return BTreeMap::new();
    }
    let base = trim_env(env, "TIANGONG_LCA_API_BASE_URL");
    if !base.is_empty() && !is_production_base(&base) {
        return BTreeMap::new();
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
                return BTreeMap::new();
            }
        }
    }
    defaults.into_iter().collect()
}

pub fn resolve_production_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut resolved = env.clone();
    for (key, default_val) in production_defaults(env) {
        if trim_env(env, key).is_empty() {
            resolved.insert(key.to_string(), default_val.to_string());
        }
    }
    resolved
}

pub fn is_canonical_uuid_v1_8(value: &str) -> bool {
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

pub fn is_canonical_lowercase_uuid(value: &str) -> bool {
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
            _ => {
                if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
                    return false;
                }
            }
        }
    }
    true
}

pub fn is_valid_email(value: &str) -> bool {
    if value.is_empty() || value.len() > 254 {
        return false;
    }
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain
            .split_once('.')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
}

pub fn redact_email(email: &str) -> String {
    let normalized = email.trim();
    let mut parts = normalized.split('@');
    let local = parts.next().unwrap_or("");
    let domain = parts.next().unwrap_or("");
    if local.is_empty() || domain.is_empty() {
        return "****".to_string();
    }
    if local.chars().count() <= 2 {
        return format!("****@{domain}");
    }
    let prefix: String = local.chars().take(2).collect();
    format!("{prefix}****@{domain}")
}

pub fn require_oauth_loopback_redirect_uri(value: &str) -> Result<OAuthLoopbackBinding, AppError> {
    let parsed = Url::parse(value).map_err(|_| {
        AppError::cli(
            "OAUTH_REDIRECT_URI_INVALID",
            "OAuth redirect URI is invalid.",
            2,
        )
    })?;
    let port = parsed.port();
    let valid_port = port.is_some_and(|p| p >= 1024);
    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != OAUTH_CALLBACK_PATH
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !valid_port
    {
        return Err(AppError::cli(
            "OAUTH_REDIRECT_URI_INVALID",
            "OAuth redirect URI must be an exact http://127.0.0.1:<port>/oauth/callback URL.",
            2,
        ));
    }
    Ok(OAuthLoopbackBinding {
        redirect_uri: parsed.to_string(),
        port: port.unwrap(),
    })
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

pub fn build_supabase_auth_headers(
    publishable_key: &str,
    access_token: &str,
) -> Vec<(String, String)> {
    vec![
        ("Accept".to_string(), "application/json".to_string()),
        (
            "Authorization".to_string(),
            format!("Bearer {access_token}"),
        ),
        ("apikey".to_string(), publishable_key.to_string()),
    ]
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
    require_supabase_rest_runtime_opts(configured_env, cwd, true)
}

pub fn require_supabase_rest_runtime_opts(
    configured_env: &BTreeMap<String, String>,
    cwd: &Path,
    allow_production_defaults: bool,
) -> Result<SupabaseRestRuntime, AppError> {
    if has_production_profile_mismatch(configured_env) {
        return Err(AppError::cli(
            "SUPABASE_RUNTIME_PROFILE_MISMATCH",
            "Official Production OAuth configuration cannot be used with another API project.",
            2,
        ));
    }
    let env = if allow_production_defaults {
        resolve_production_env(configured_env)
    } else {
        configured_env.clone()
    };
    let api_base_url = trim_env(&env, "TIANGONG_LCA_API_BASE_URL");
    let oauth_client_id = trim_env(&env, "TIANGONG_LCA_OAUTH_CLIENT_ID");
    let oauth_redirect_raw = trim_env(&env, "TIANGONG_LCA_OAUTH_REDIRECT_URI");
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
    let (normalized_client_id, normalized_redirect_uri) = if auth_mode == SupabaseAuthMode::OAuth {
        let lower = oauth_client_id.to_ascii_lowercase();
        if !is_canonical_uuid_v1_8(&lower) {
            return Err(AppError::cli(
                "OAUTH_CLIENT_ID_INVALID",
                "TIANGONG_LCA_OAUTH_CLIENT_ID must be a canonical UUID.",
                2,
            ));
        }
        let raw_uri = if oauth_redirect_raw.is_empty() {
            DEFAULT_OAUTH_REDIRECT_URI
        } else {
            oauth_redirect_raw.as_str()
        };
        let binding = require_oauth_loopback_redirect_uri(raw_uri)?;
        (Some(lower), Some(binding.redirect_uri))
    } else {
        (None, None)
    };

    let project_base_url = derive_supabase_project_base_url(&api_base_url)?;
    let rest_base_url = format!("{project_base_url}/rest/v1");
    let functions_base_url = format!("{project_base_url}/functions/v1");
    let session_file_configured = !session_file_raw.is_empty();
    let session_file = if auth_mode == SupabaseAuthMode::AccessToken || disable_session_cache {
        None
    } else if session_file_configured {
        Some(resolve_path(cwd, &session_file_raw))
    } else {
        Some(resolve_default_session_file(&env, cwd))
    };

    Ok(SupabaseRestRuntime {
        project_base_url,
        rest_base_url,
        functions_base_url,
        auth_mode,
        oauth_client_id: normalized_client_id,
        oauth_redirect_uri: normalized_redirect_uri,
        access_token: (auth_mode == SupabaseAuthMode::AccessToken).then_some(access_token),
        publishable_key,
        session_file,
        session_file_configured,
        disable_session_cache,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedSession {
    pub supabase_url: String,
    pub publishable_key_fingerprint: String,
    pub auth_binding_fingerprint: String,
    pub user_email: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Option<i64>,
    pub granted_scopes: Vec<String>,
    pub updated_at_utc: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedUserSession {
    pub access_token: String,
    pub expires_at: Option<i64>,
    pub user_email: String,
    pub project_base_url: String,
    pub source: SessionSource,
}

pub fn runtime_fingerprints(runtime: &SupabaseRestRuntime) -> (String, String) {
    let pub_fp = fingerprint_secret(&runtime.publishable_key);
    let bind_fp = if runtime.auth_mode == SupabaseAuthMode::OAuth {
        fingerprint_secret(&format!(
            "oauth-client:{}",
            runtime.oauth_client_id.as_deref().unwrap()
        ))
    } else {
        fingerprint_secret(runtime.access_token.as_deref().unwrap())
    };
    (pub_fp, bind_fp)
}

pub fn session_matches_runtime(rec: &CachedSession, runtime: &SupabaseRestRuntime) -> bool {
    let (pub_fp, bind_fp) = runtime_fingerprints(runtime);
    rec.supabase_url == runtime.project_base_url
        && rec.publishable_key_fingerprint == pub_fp
        && rec.auth_binding_fingerprint == bind_fp
}

pub fn same_session_record(a: &CachedSession, b: &CachedSession) -> bool {
    a.supabase_url == b.supabase_url
        && a.publishable_key_fingerprint == b.publishable_key_fingerprint
        && a.auth_binding_fingerprint == b.auth_binding_fingerprint
        && a.access_token == b.access_token
        && a.refresh_token == b.refresh_token
        && a.updated_at_utc == b.updated_at_utc
}

pub fn is_session_fresh(rec: &CachedSession, now_secs: i64) -> bool {
    rec.expires_at
        .is_some_and(|exp| exp > now_secs + SESSION_REFRESH_WINDOW_SECONDS)
}

pub fn read_cached_session(path: &Path) -> Option<CachedSession> {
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
    scopes.sort();
    scopes.dedup();
    Some(CachedSession {
        updated_at_utc: str_field("updated_at_utc")?,
        supabase_url: str_field("supabase_url")?,
        publishable_key_fingerprint: str_field("publishable_key_fingerprint")?,
        auth_binding_fingerprint: str_field("auth_binding_fingerprint")?,
        user_email: str_field("user_email")?,
        access_token: str_field("access_token")?,
        refresh_token: str_field("refresh_token")?,
        expires_at,
        granted_scopes: scopes,
    })
}

pub fn write_cached_session(path: &Path, session: &CachedSession) -> Result<(), AppError> {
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
        "updated_at_utc": session.updated_at_utc,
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

fn is_pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .map_or(true, |out| {
                out.status.success()
                    || String::from_utf8_lossy(&out.stderr).contains("Operation not permitted")
            })
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
            fn GetExitCodeProcess(handle: *mut core::ffi::c_void, code: *mut u32) -> i32;
            fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
            fn GetLastError() -> u32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_INVALID_PARAMETER: u32 = 87;
        // SAFETY: Win32 process-query calls operate on a numeric PID and close any non-null handle before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            let _ = CloseHandle(handle);
            ok == 0 || exit_code == STILL_ACTIVE
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

fn lock_host_from_vars(hostname: Option<&str>, computername: Option<&str>) -> String {
    for cand in [hostname, computername].into_iter().flatten() {
        let trimmed = cand.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "local".to_string()
}

fn current_lock_host() -> String {
    lock_host_from_vars(
        std::env::var("HOSTNAME").ok().as_deref(),
        std::env::var("COMPUTERNAME").ok().as_deref(),
    )
}

fn next_lock_token() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{nanos}-{seq}", std::process::id())
}

fn lock_meta_owner_token(raw: &str) -> Option<String> {
    serde_json::from_str::<Value>(raw.trim())
        .ok()?
        .get("ownerToken")
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn is_stale_lock_meta(raw: &str, current_host: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(raw.trim()) else {
        return false;
    };
    let Some(pid) = val.get("ownerPid").and_then(Value::as_u64) else {
        return false;
    };
    let Ok(pid32) = u32::try_from(pid) else {
        return false;
    };
    if pid32 == 0 || is_pid_alive(pid32) {
        return false;
    }
    if let Some(host) = val
        .get("ownerHost")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && host != current_host
    {
        return false;
    }
    true
}

fn remove_owned_lock_file(path: &Path, own_token: &str) {
    if let Ok(raw) = fs::read_to_string(path)
        && lock_meta_owner_token(&raw).as_deref() == Some(own_token)
    {
        let _ = fs::remove_file(path);
    }
}

fn remove_lock_if_unchanged(lock_path: &Path, before_raw: &str) -> bool {
    match fs::read_to_string(lock_path) {
        Ok(after_raw) if after_raw == before_raw => {
            let _ = fs::remove_file(lock_path);
            true
        }
        Ok(_) => false,
        Err(_) => true,
    }
}

fn try_remove_stale_lock(lock_path: &Path, current_host: &str) -> bool {
    let Ok(before_raw) = fs::read_to_string(lock_path) else {
        return !lock_path.exists();
    };
    if !is_stale_lock_meta(&before_raw, current_host) {
        return false;
    }
    let reclaim_path = PathBuf::from(format!("{}.reclaim", lock_path.display()));
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&reclaim_path)
    {
        Ok(mut rec_file) => {
            let rec_token = next_lock_token();
            let meta = json!({
                "ownerPid": std::process::id(),
                "ownerHost": current_host,
                "ownerToken": rec_token,
                "reason": "stale-lock-reclaim",
                "updatedAt": format_utc_iso8601(SystemTime::now()),
            });
            let _ = rec_file.write_all(
                format!("{}\n", serde_json::to_string_pretty(&meta).unwrap()).as_bytes(),
            );
            drop(rec_file);
            let removed = remove_lock_if_unchanged(lock_path, &before_raw);
            remove_owned_lock_file(&reclaim_path, &rec_token);
            removed
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Ok(rec_raw) = fs::read_to_string(&reclaim_path)
                && is_stale_lock_meta(&rec_raw, current_host)
            {
                let _ = remove_lock_if_unchanged(&reclaim_path, &rec_raw);
            }
            false
        }
        Err(_) => false,
    }
}

pub fn with_state_file_lock<T>(
    state_path: &Path,
    reason: &str,
    timeout_ms: u64,
    task: &mut dyn FnMut() -> Result<T, AppError>,
) -> Result<T, AppError> {
    let lock_path = PathBuf::from(format!("{}.lock", state_path.display()));
    if let Some(parent) = lock_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|_| {
            AppError::cli(
                "STATE_LOCK_FAILED",
                format!(
                    "Could not prepare lock directory for {}",
                    lock_path.display()
                ),
                1,
            )
        })?;
    }
    let owner_host = current_lock_host();
    let started = Instant::now();
    loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let own_token = next_lock_token();
                let meta = json!({
                    "ownerPid": std::process::id(),
                    "ownerHost": owner_host,
                    "ownerToken": own_token,
                    "reason": reason,
                    "updatedAt": format_utc_iso8601(SystemTime::now()),
                });
                let _ = file.write_all(
                    format!("{}\n", serde_json::to_string_pretty(&meta).unwrap()).as_bytes(),
                );
                drop(file);
                let result = task();
                remove_owned_lock_file(&lock_path, &own_token);
                return result;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if try_remove_stale_lock(&lock_path, &owner_host) {
                    continue;
                }
                if started.elapsed().as_millis() as u64 >= timeout_ms {
                    return Err(AppError::cli(
                        "STATE_LOCK_TIMEOUT",
                        format!("Timed out acquiring state lock: {}", lock_path.display()),
                        1,
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                return Err(AppError::cli(
                    "STATE_LOCK_FAILED",
                    format!("Could not create state lock: {}", lock_path.display()),
                    1,
                ));
            }
        }
    }
}

pub fn parse_oauth_failure_code(value: &Value, status: u16) -> String {
    let fallback = "oauth_request_failed".to_string();
    let Some(obj) = value.as_object() else {
        return fallback;
    };
    if obj.contains_key("error") {
        if obj.contains_key("error_code") || obj.contains_key("code") {
            return fallback;
        }
        if let Some(err) = obj.get("error").and_then(Value::as_str).map(str::trim)
            && !err.is_empty()
            && err.len() <= 64
            && err.as_bytes()[0].is_ascii_lowercase()
            && err
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return err.to_string();
        }
        return fallback;
    }
    if obj.contains_key("error_code") {
        return if obj.get("code").and_then(Value::as_u64) == Some(u64::from(status))
            && obj.get("error_code").and_then(Value::as_str) == Some("refresh_token_not_found")
        {
            "refresh_token_not_found".to_string()
        } else {
            fallback
        };
    }
    if obj.get("code").and_then(Value::as_str) == Some("refresh_token_not_found") {
        "refresh_token_not_found".to_string()
    } else {
        fallback
    }
}

#[derive(Debug, Clone)]
pub struct OAuthTokenSet {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub scope: Vec<String>,
}

pub fn parse_oauth_token_set(
    value: &Value,
    previous_refresh_token: Option<&str>,
) -> Result<OAuthTokenSet, AppError> {
    let obj = value.as_object().ok_or_else(|| {
        AppError::cli(
            "OAUTH_TOKEN_RESPONSE_INVALID",
            "OAuth token response was not an object.",
            1,
        )
    })?;
    let access_token = obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let refresh_token = obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            previous_refresh_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
    let token_type_ok = obj
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("bearer"));
    let expires_in = obj
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0);
    let (Some(access_token), Some(refresh_token), Some(expires_in)) =
        (access_token, refresh_token, expires_in)
    else {
        return Err(AppError::cli(
            "OAUTH_TOKEN_RESPONSE_INVALID",
            "OAuth token response did not contain a usable bearer session.",
            1,
        ));
    };
    if !token_type_ok {
        return Err(AppError::cli(
            "OAUTH_TOKEN_RESPONSE_INVALID",
            "OAuth token response did not contain a usable bearer session.",
            1,
        ));
    }
    let mut scope: Vec<String> = obj
        .get("scope")
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().map(ToString::to_string).collect())
        .unwrap_or_default();
    scope.sort();
    scope.dedup();
    Ok(OAuthTokenSet {
        access_token,
        refresh_token,
        expires_in,
        scope,
    })
}

pub fn read_bounded_oauth_json(resp: &HttpResponse, url: &str) -> Result<Value, AppError> {
    if let Some(cl) = resp.headers.get("content-length") {
        let trimmed = cl.trim();
        let parsed = trimmed.parse::<usize>().map_err(|_| {
            AppError::cli(
                "OAUTH_RESPONSE_INVALID",
                "OAuth response Content-Length is invalid.",
                1,
            )
        })?;
        if parsed > OAUTH_RESPONSE_MAX_BYTES {
            return Err(AppError::cli(
                "OAUTH_RESPONSE_TOO_LARGE",
                "OAuth response exceeded the byte limit.",
                1,
            ));
        }
    }
    if resp.body.len() > OAUTH_RESPONSE_MAX_BYTES {
        return Err(AppError::cli(
            "OAUTH_RESPONSE_TOO_LARGE",
            "OAuth response exceeded the byte limit.",
            1,
        ));
    }
    let parsed: Value = serde_json::from_str(&resp.body).map_err(|_| {
        AppError::cli(
            "OAUTH_RESPONSE_INVALID",
            format!("OAuth response was not valid JSON for {url}."),
            1,
        )
    })?;
    if !(200..300).contains(&resp.status) {
        let oauth_error = parse_oauth_failure_code(&parsed, resp.status);
        return Err(AppError::cli_with_details(
            "OAUTH_REQUEST_FAILED",
            format!("OAuth endpoint returned HTTP {}.", resp.status),
            1,
            json!({ "status": resp.status, "error": oauth_error }),
        ));
    }
    Ok(parsed)
}

pub fn fetch_oauth_userinfo(
    project_base_url: &str,
    access_token: &str,
    timeout_ms: u64,
    transport: &dyn HttpTransport,
) -> Result<(String, String), AppError> {
    let url = format!("{project_base_url}/auth/v1/oauth/userinfo");
    let resp = http_request_text(
        transport,
        "GET",
        &url,
        &[
            ("Accept".to_string(), "application/json".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {access_token}"),
            ),
        ],
        None,
        HttpRequestOptions {
            timeout_ms,
            max_bytes: Some(OAUTH_RESPONSE_MAX_BYTES),
            allow_redirects: false,
        },
    )?;
    let val = read_bounded_oauth_json(&resp, &url)?;
    let user_id = val
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_canonical_uuid_v1_8(&user_id) || email.is_empty() || email.len() > 320 {
        return Err(AppError::cli(
            "OAUTH_USERINFO_INVALID",
            "OAuth UserInfo response did not contain a usable user identity.",
            1,
        ));
    }
    Ok((user_id, email.to_string()))
}

pub fn fetch_current_user(
    project_base_url: &str,
    publishable_key: &str,
    access_token: &str,
    timeout_ms: u64,
    transport: &dyn HttpTransport,
) -> Result<(String, String), AppError> {
    let url = format!("{project_base_url}/auth/v1/user");
    let headers = build_supabase_auth_headers(publishable_key, access_token);
    let resp = http_request_text(
        transport,
        "GET",
        &url,
        &headers,
        None,
        HttpRequestOptions {
            timeout_ms,
            max_bytes: Some(OAUTH_RESPONSE_MAX_BYTES),
            allow_redirects: false,
        },
    )
    .map_err(|err| {
        if err.code == "OAUTH_RESPONSE_TOO_LARGE" {
            AppError::cli(
                "AUTH_IDENTITY_RESPONSE_TOO_LARGE",
                "Authenticated current-user response exceeded the bounded receipt limit.",
                1,
            )
        } else {
            AppError::cli(
                "AUTH_IDENTITY_REMOTE_REQUEST_FAILED",
                "Authenticated current-user lookup failed before a response was received.",
                1,
            )
        }
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(AppError::cli_with_details(
            "AUTH_IDENTITY_REMOTE_REQUEST_FAILED",
            format!(
                "Authenticated current-user lookup returned HTTP {}.",
                resp.status
            ),
            1,
            json!({ "endpoint": "/auth/v1/user", "status": resp.status }),
        ));
    }
    let ct = resp
        .headers
        .get("content-type")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !ct.contains("application/json") {
        return Err(AppError::cli(
            "AUTH_IDENTITY_REMOTE_INVALID_JSON",
            "Authenticated current-user response did not declare JSON content.",
            1,
        ));
    }
    let payload: Value = serde_json::from_str(&resp.body).map_err(|_| {
        AppError::cli(
            "AUTH_IDENTITY_REMOTE_INVALID_JSON",
            "Authenticated current-user response was not valid JSON.",
            1,
        )
    })?;
    let Some(obj) = payload.as_object() else {
        return Err(AppError::cli(
            "AUTH_IDENTITY_RESPONSE_INVALID",
            "Authenticated current-user response did not contain a valid id and email.",
            1,
        ));
    };
    if obj.get("ok") == Some(&Value::Bool(false)) {
        return Err(AppError::cli(
            "AUTH_IDENTITY_REMOTE_REJECTED",
            "Authenticated current-user response explicitly reported ok:false.",
            1,
        ));
    }
    let user_id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_canonical_lowercase_uuid(s));
    let email = obj
        .get("email")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| is_valid_email(s));
    let (Some(uid), Some(em)) = (user_id, email) else {
        return Err(AppError::cli(
            "AUTH_IDENTITY_RESPONSE_INVALID",
            "Authenticated current-user response did not contain a valid id and email.",
            1,
        ));
    };
    Ok((uid.to_string(), em))
}

fn replace_refresh_record(
    session_path: &Path,
    expected: &CachedSession,
    replacement: &CachedSession,
) -> Result<(), AppError> {
    let current = read_cached_session(session_path);
    if !current
        .as_ref()
        .is_some_and(|c| same_session_record(c, expected))
    {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_SESSION_CHANGED",
            "The local OAuth session changed during refresh. Retry the command.",
            1,
        ));
    }
    write_cached_session(session_path, replacement)
}

fn refresh_oauth_session(
    runtime: &SupabaseRestRuntime,
    session_path: &Path,
    current: &CachedSession,
    transport: &dyn HttpTransport,
    timeout_ms: u64,
    now: SystemTime,
) -> Result<CachedSession, AppError> {
    let client_id = runtime.oauth_client_id.as_deref().unwrap();
    let token_url = format!("{}/auth/v1/oauth/token", runtime.project_base_url);
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", &current.refresh_token)
        .append_pair("client_id", client_id);
    let body = form.finish();
    let token_resp = http_request_text(
        transport,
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
        HttpRequestOptions {
            timeout_ms,
            max_bytes: Some(OAUTH_RESPONSE_MAX_BYTES),
            allow_redirects: false,
        },
    )
    .map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })?;
    let parsed = match read_bounded_oauth_json(&token_resp, &token_url) {
        Ok(v) => v,
        Err(err) => {
            if err.code == "OAUTH_REQUEST_FAILED"
                && let Some(d) = err.details.as_deref()
                && d.get("status").and_then(Value::as_u64) == Some(400)
                && matches!(
                    d.get("error").and_then(Value::as_str),
                    Some("invalid_grant" | "refresh_token_not_found")
                )
            {
                if read_cached_session(session_path)
                    .as_ref()
                    .is_some_and(|c| same_session_record(c, current))
                {
                    let _ = fs::remove_file(session_path);
                }
                return Err(AppError::cli(
                    "SUPABASE_OAUTH_LOGIN_REQUIRED",
                    "No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.",
                    1,
                ));
            }
            return Err(AppError::cli(
                "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
                "OAuth refresh could not complete. Retry the command later.",
                1,
            ));
        }
    };
    let tokens = parse_oauth_token_set(&parsed, Some(&current.refresh_token)).map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })?;
    let now_iso = format_utc_iso8601(now);
    let checkpoint = CachedSession {
        refresh_token: tokens.refresh_token.clone(),
        expires_at: Some(0),
        updated_at_utc: now_iso.clone(),
        ..current.clone()
    };
    replace_refresh_record(session_path, current, &checkpoint)?;
    let (_, email) = fetch_oauth_userinfo(
        &runtime.project_base_url,
        &tokens.access_token,
        timeout_ms,
        transport,
    )
    .map_err(|_| {
        AppError::cli(
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE",
            "OAuth refresh could not complete. Retry the command later.",
            1,
        )
    })?;
    let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let scopes = if tokens.scope.is_empty() {
        current.granted_scopes.clone()
    } else {
        tokens.scope
    };
    let updated = CachedSession {
        supabase_url: current.supabase_url.clone(),
        publishable_key_fingerprint: current.publishable_key_fingerprint.clone(),
        auth_binding_fingerprint: current.auth_binding_fingerprint.clone(),
        user_email: email,
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at: Some(now_secs + tokens.expires_in),
        granted_scopes: scopes,
        updated_at_utc: now_iso,
    };
    replace_refresh_record(session_path, &checkpoint, &updated)?;
    Ok(updated)
}

pub fn resolve_user_session(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    timeout_ms: u64,
    force_refresh: bool,
    now: SystemTime,
) -> Result<ResolvedUserSession, AppError> {
    if runtime.auth_mode == SupabaseAuthMode::AccessToken {
        let token = runtime.access_token.as_deref().unwrap().trim();
        let url = format!("{}/auth/v1/user", runtime.project_base_url);
        let resp = http_request_text(
            transport,
            "GET",
            &url,
            &build_supabase_auth_headers(&runtime.publishable_key, token),
            None,
            HttpRequestOptions {
                timeout_ms,
                max_bytes: None,
                allow_redirects: false,
            },
        )
        .map_err(|_| {
            AppError::cli(
                "SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE",
                "Access-token verification could not complete. Retry the command later.",
                1,
            )
        })?;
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
        let email = val
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if !id_ok || !role_ok || email.is_none() {
            return Err(AppError::cli(
                "SUPABASE_ACCESS_TOKEN_INVALID",
                "TIANGONG_LCA_ACCESS_TOKEN did not resolve to an authenticated user.",
                1,
            ));
        }
        return Ok(ResolvedUserSession {
            access_token: token.to_string(),
            expires_at: None,
            user_email: email.unwrap().to_string(),
            project_base_url: runtime.project_base_url.clone(),
            source: SessionSource::AccessToken,
        });
    }

    let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    if let Some(session_path) = runtime.session_file.as_deref() {
        if !force_refresh
            && !runtime.force_reauth
            && let Some(rec) = read_cached_session(session_path)
                .filter(|r| session_matches_runtime(r, runtime) && is_session_fresh(r, now_secs))
        {
            return Ok(ResolvedUserSession {
                access_token: rec.access_token,
                expires_at: rec.expires_at,
                user_email: rec.user_email,
                project_base_url: runtime.project_base_url.clone(),
                source: SessionSource::Cache,
            });
        }
        if !runtime.force_reauth {
            let reason = if force_refresh {
                "refresh_supabase_user_session"
            } else {
                "resolve_supabase_user_session"
            };
            return with_state_file_lock(session_path, reason, 30_000, &mut || {
                let Some(rec) = read_cached_session(session_path)
                    .filter(|r| session_matches_runtime(r, runtime))
                else {
                    return Err(AppError::cli(
                        "SUPABASE_OAUTH_LOGIN_REQUIRED",
                        "No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.",
                        1,
                    ));
                };
                if !force_refresh && is_session_fresh(&rec, now_secs) {
                    return Ok(ResolvedUserSession {
                        access_token: rec.access_token,
                        expires_at: rec.expires_at,
                        user_email: rec.user_email,
                        project_base_url: runtime.project_base_url.clone(),
                        source: SessionSource::Cache,
                    });
                }
                let refreshed =
                    refresh_oauth_session(runtime, session_path, &rec, transport, timeout_ms, now)?;
                Ok(ResolvedUserSession {
                    access_token: refreshed.access_token,
                    expires_at: refreshed.expires_at,
                    user_email: refreshed.user_email,
                    project_base_url: runtime.project_base_url.clone(),
                    source: SessionSource::Refresh,
                })
            });
        }
    }
    Err(AppError::cli(
        "SUPABASE_OAUTH_LOGIN_REQUIRED",
        "No usable OAuth session is available. Run `tiangong-lca auth login` in a trusted terminal.",
        1,
    ))
}

pub fn resolve_access_token(
    runtime: &SupabaseRestRuntime,
    transport: &dyn HttpTransport,
    force_refresh: bool,
) -> Result<String, AppError> {
    resolve_user_session(
        runtime,
        transport,
        DEFAULT_TIMEOUT_MS,
        force_refresh,
        SystemTime::now(),
    )
    .map(|s| s.access_token)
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

pub fn is_safe_service_code(code: &str) -> bool {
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

pub fn build_dataset_read_error(status: u16, body: &str) -> AppError {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let raw_code = parsed
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let service_code = is_safe_service_code(raw_code).then(|| raw_code.to_string());
    let timed_out = service_code.as_deref() == Some("57014") || matches!(status, 408 | 504);
    let mut details = Map::new();
    if status > 0 {
        details.insert("httpStatus".to_string(), json!(status));
    }
    if let Some(code) = service_code {
        details.insert("serviceCode".to_string(), json!(code));
    }
    details.insert("timedOut".to_string(), json!(timed_out));
    AppError::cli_with_details(
        "DATASET_READ_FAILED",
        if timed_out {
            "Dataset read timed out."
        } else {
            "Dataset read failed."
        },
        1,
        Value::Object(details),
    )
}

pub fn normalize_payload(
    payload: &Value,
    lookup_key: &str,
) -> Result<Map<String, Value>, AppError> {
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

    let mut resp = http_request_text(
        transport,
        "GET",
        &req_url,
        &make_headers(access_token),
        None,
        HttpRequestOptions::default(),
    )?;
    if matches!(resp.status, 401 | 403) && runtime.auth_mode == SupabaseAuthMode::OAuth {
        *access_token = resolve_access_token(runtime, transport, true)?;
        resp = http_request_text(
            transport,
            "GET",
            &req_url,
            &make_headers(access_token),
            None,
            HttpRequestOptions::default(),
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

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-supa-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockHttp {
        responses: RefCell<Vec<Result<RawHttpResponse, AppError>>>,
    }

    impl MockHttp {
        fn new(responses: Vec<Result<RawHttpResponse, AppError>>) -> Self {
            Self {
                responses: RefCell::new(responses),
            }
        }
    }

    impl HttpTransport for MockHttp {
        fn request_raw(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            self.responses.borrow_mut().remove(0)
        }
    }

    fn json_resp(status: u16, body: impl Into<String>) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: body.into().into_bytes(),
        })
    }

    fn spawn_once_http(raw_response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            if content_length > 0 {
                let mut body_buf = vec![0u8; content_length];
                let _ = reader.read_exact(&mut body_buf);
            }
            let _ = stream.write_all(&raw_response);
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        });
        format!("http://{addr}")
    }

    #[test]
    fn ureq_transport_handles_get_post_redirects_limits_utf8_and_errors() {
        let transport = UreqTransport;
        let opts = |timeout_ms, max_bytes, allow_redirects| HttpRequestOptions {
            timeout_ms,
            max_bytes,
            allow_redirects,
        };
        let url_get = spawn_once_http(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]"
                .to_vec(),
        );
        let res = http_request_text(
            &transport,
            "GET",
            &url_get,
            &[("X-Test".to_string(), "1".to_string())],
            None,
            opts(5_000, Some(64), true),
        )
        .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.body, "[]");
        assert_eq!(
            res.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );

        let url_post = spawn_once_http(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok".to_vec(),
        );
        let res2 = http_request_text(
            &transport,
            "POST",
            &url_post,
            &[("X-Test".to_string(), "1".to_string())],
            Some("a=b"),
            opts(5_000, None, true),
        )
        .unwrap();
        assert_eq!(res2.body, "ok");

        // Redirect blocked when allow_redirects = false, and also when Authorization/apikey is present even if allow_redirects = true.
        let url_redir = spawn_once_http(
            b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n"
                .to_vec(),
        );
        assert_eq!(
            transport
                .request_raw("GET", &url_redir, &[], None, opts(5_000, None, false))
                .unwrap_err()
                .code,
            "REMOTE_REDIRECT_BLOCKED"
        );
        let url_auth_redir = spawn_once_http(
            b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n"
                .to_vec(),
        );
        assert_eq!(
            transport
                .request_raw(
                    "GET",
                    &url_auth_redir,
                    &[("apikey".to_string(), "sb_pub".to_string())],
                    None,
                    opts(5_000, None, true),
                )
                .unwrap_err()
                .code,
            "REMOTE_REDIRECT_BLOCKED"
        );
        let url_bearer_redir = spawn_once_http(
            b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n"
                .to_vec(),
        );
        assert_eq!(
            transport
                .request_raw(
                    "GET",
                    &url_bearer_redir,
                    &[("Authorization".to_string(), "Bearer tok".to_string())],
                    None,
                    opts(5_000, None, true),
                )
                .unwrap_err()
                .code,
            "REMOTE_REDIRECT_BLOCKED"
        );
        // Self-redirect loop with allow_redirects: true triggers ureq TooManyRedirects.
        let loop_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let loop_addr = loop_listener.local_addr().unwrap();
        loop_listener.set_nonblocking(true).unwrap();
        let loop_url = format!("http://{loop_addr}/loop");
        let loop_url_clone = loop_url.clone();
        let loop_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let loop_stop_bg = loop_stop.clone();
        let loop_handle = thread::spawn(move || {
            while !loop_stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok((mut s, _)) = loop_listener.accept() {
                    let _ = s.set_nonblocking(false);
                    let mut reader = BufReader::new(s.try_clone().unwrap());
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: {loop_url_clone}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                    let _ = s.shutdown(std::net::Shutdown::Write);
                } else {
                    thread::sleep(Duration::from_millis(2));
                }
            }
        });
        assert_eq!(
            transport
                .request_raw("GET", &loop_url, &[], None, opts(5_000, None, true))
                .unwrap_err()
                .code,
            "REMOTE_REDIRECT_BLOCKED"
        );
        loop_stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = loop_handle.join();

        assert_eq!(
            transport
                .request_raw("DELETE", &url_get, &[], None, opts(5_000, None, true))
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );

        let url_bad_cl =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: nope\r\n\r\n".to_vec());
        let _ = transport.request_raw("GET", &url_bad_cl, &[], None, opts(5_000, Some(10), true));

        let url_big_cl =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request_raw("GET", &url_big_cl, &[], None, opts(5_000, Some(10), true))
                .unwrap_err()
                .code,
            "OAUTH_RESPONSE_TOO_LARGE"
        );

        let url_big_body = spawn_once_http(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789abcdef".to_vec(),
        );
        assert_eq!(
            transport
                .request_raw("GET", &url_big_body, &[], None, opts(5_000, Some(5), true))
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
            http_request_text(
                &transport,
                "GET",
                &url_bad_utf8,
                &[],
                None,
                opts(5_000, None, true)
            )
            .unwrap_err()
            .code,
            "REMOTE_INVALID_JSON"
        );

        assert_eq!(
            transport
                .request_raw(
                    "GET",
                    "http://127.0.0.1:1",
                    &[],
                    None,
                    opts(500, None, true)
                )
                .unwrap_err()
                .code,
            "DATASET_READ_FAILED"
        );

        let slow_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_handle = thread::spawn(move || {
            let (_stream, _) = slow_listener.accept().unwrap();
            thread::sleep(Duration::from_millis(120));
        });
        let timeout_err = transport
            .request_raw(
                "GET",
                &format!("http://{slow_addr}"),
                &[],
                None,
                opts(40, None, true),
            )
            .unwrap_err();
        assert_eq!(timeout_err.code, "DATASET_READ_FAILED");
        assert!(timeout_err.message.contains("timed out"));
        let _ = slow_handle.join();

        let eof_url = spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request_raw("GET", &eof_url, &[], None, opts(5_000, None, true))
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );
        let eof_url2 =
            spawn_once_http(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi".to_vec());
        assert_eq!(
            transport
                .request_raw("GET", &eof_url2, &[], None, opts(5_000, Some(200), true))
                .unwrap_err()
                .code,
            "REMOTE_REQUEST_FAILED"
        );
    }

    #[test]
    fn runtime_env_urls_lock_and_helpers_match_contract() {
        let dir = temp_dir("env");
        assert!(assert_online(false).is_ok());
        assert_eq!(
            assert_online(true).unwrap_err().code,
            "CLI_OFFLINE_NETWORK_BLOCKED"
        );
        assert_eq!(SupabaseAuthMode::OAuth.as_str(), "oauth");
        assert_eq!(SupabaseAuthMode::AccessToken.as_str(), "access_token");
        assert_eq!(SessionSource::Cache.as_str(), "cache");
        assert_eq!(SessionSource::Refresh.as_str(), "refresh");
        assert_eq!(SessionSource::AccessToken.as_str(), "access_token");

        assert_eq!(redact_email("alice@example.com"), "al****@example.com");
        assert_eq!(redact_email("ab@example.com"), "****@example.com");
        assert_eq!(redact_email("no-at"), "****");
        assert!(is_valid_email("a@b.c"));
        assert!(!is_valid_email(""));
        assert!(!is_valid_email("a b@c.d"));
        assert!(!is_valid_email("ab"));
        assert!(!is_valid_email("a@b"));
        assert!(is_canonical_lowercase_uuid(
            "11111111-1111-4111-8111-111111111111"
        ));
        assert!(!is_canonical_lowercase_uuid("short"));
        assert!(!is_canonical_lowercase_uuid(
            "11111111x1111-4111-8111-111111111111"
        ));
        assert!(!is_canonical_lowercase_uuid(
            "11111111-1111-4111-8111-11111111111Z"
        ));

        assert_eq!(
            require_oauth_loopback_redirect_uri(DEFAULT_OAUTH_REDIRECT_URI)
                .unwrap()
                .port,
            49191
        );
        assert_eq!(
            require_oauth_loopback_redirect_uri("not a url")
                .unwrap_err()
                .code,
            "OAUTH_REDIRECT_URI_INVALID"
        );
        assert_eq!(
            require_oauth_loopback_redirect_uri("http://localhost:49191/oauth/callback")
                .unwrap_err()
                .code,
            "OAUTH_REDIRECT_URI_INVALID"
        );
        assert_eq!(
            require_oauth_loopback_redirect_uri("http://127.0.0.1:80/oauth/callback")
                .unwrap_err()
                .code,
            "OAUTH_REDIRECT_URI_INVALID"
        );

        let prod = require_supabase_rest_runtime(&BTreeMap::new(), &dir).unwrap();
        assert_eq!(prod.project_base_url, PRODUCTION_PROJECT_URL);
        assert_eq!(prod.auth_mode, SupabaseAuthMode::OAuth);
        assert_eq!(
            prod.oauth_redirect_uri.as_deref(),
            Some(DEFAULT_OAUTH_REDIRECT_URI)
        );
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
        assert_eq!(
            require_supabase_rest_runtime_opts(&BTreeMap::new(), &dir, false)
                .unwrap_err()
                .code,
            "SUPABASE_REST_ENV_REQUIRED"
        );

        let bad_redir_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                "11111111-2222-4333-8444-555555555555".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_REDIRECT_URI".to_string(),
                "http://example.com/oauth/callback".to_string(),
            ),
        ]);
        assert_eq!(
            require_supabase_rest_runtime(&bad_redir_env, &dir)
                .unwrap_err()
                .code,
            "OAUTH_REDIRECT_URI_INVALID"
        );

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
        assert!(!is_canonical_uuid_v1_8(
            "1837c6d3x3c9d-48e0-bbf7-b532b78f9f76"
        ));
        assert!(!is_canonical_uuid_v1_8(
            "1837c6d3-3c9d-98e0-bbf7-b532b78f9f76"
        ));
        assert!(!is_canonical_uuid_v1_8(
            "1837c6d3-3c9d-48e0-0bf7-b532b78f9f76"
        ));
        assert!(!is_canonical_uuid_v1_8(
            "1837c6d3-3c9d-48e0-bbf7-b532b78f9f7z"
        ));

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

        // State lock: stale reclaim, live timeout, empty parent / invalid filename, and invalid parent directory.
        fn ok_one() -> Result<i32, AppError> {
            Ok(1)
        }
        assert_eq!(ok_one().unwrap(), 1);
        let state_file = dir.join("nested").join("state.json");
        let lock_file = PathBuf::from(format!("{}.lock", state_file.display()));
        fs::create_dir_all(state_file.parent().unwrap()).unwrap();
        fs::write(&lock_file, r#"{"ownerPid": 999999999}"#).unwrap();
        let val = with_state_file_lock(&state_file, "test", 500, &mut || Ok(42)).unwrap();
        assert_eq!(val, 42);
        assert!(!lock_file.exists());

        fs::write(
            &lock_file,
            format!(r#"{{"ownerPid": {}}}"#, std::process::id()),
        )
        .unwrap();
        assert_eq!(
            with_state_file_lock(&state_file, "test", 30, &mut ok_one)
                .unwrap_err()
                .code,
            "STATE_LOCK_TIMEOUT"
        );
        let _ = fs::remove_file(&lock_file);

        let blocker = dir.join("file-blocker");
        fs::write(&blocker, "x").unwrap();
        assert_eq!(
            with_state_file_lock(&blocker.join("state.json"), "test", 30, &mut ok_one)
                .unwrap_err()
                .code,
            "STATE_LOCK_FAILED"
        );
        assert_eq!(
            with_state_file_lock(Path::new("bad\0lock"), "test", 30, &mut ok_one)
                .unwrap_err()
                .code,
            "STATE_LOCK_FAILED"
        );
        #[cfg(unix)]
        fs::create_dir_all(dir.join("dirlock.json.lock")).unwrap();
        #[cfg(not(unix))]
        fs::write(dir.join("dirlock.json.lock"), "not-json").unwrap();
        assert_eq!(
            with_state_file_lock(&dir.join("dirlock.json"), "test", 0, &mut ok_one)
                .unwrap_err()
                .code,
            "STATE_LOCK_TIMEOUT"
        );
        // Lock host resolution, ownership verification, and serialized stale-lock reclamation.
        assert_eq!(
            lock_host_from_vars(Some(" host-a "), Some("host-b")),
            "host-a"
        );
        assert_eq!(lock_host_from_vars(Some("  "), Some("host-b")), "host-b");
        assert_eq!(lock_host_from_vars(None, None), "local");
        assert!(!is_stale_lock_meta("not-json", "h"));
        assert!(!is_stale_lock_meta(r#"{"reason":"x"}"#, "h"));
        assert!(!is_stale_lock_meta(r#"{"ownerPid":999999999999}"#, "h"));
        assert!(!is_stale_lock_meta(r#"{"ownerPid":0}"#, "h"));
        assert!(!is_stale_lock_meta(
            r#"{"ownerPid":999999999,"ownerHost":"other-host"}"#,
            "local-host"
        ));
        assert!(is_stale_lock_meta(
            r#"{"ownerPid":999999999,"ownerHost":"local-host"}"#,
            "local-host"
        ));
        let owned_lock = dir.join("owned.lock");
        assert_eq!(lock_meta_owner_token("not-json"), None);
        fs::write(&owned_lock, r#"{"ownerToken":"tok-other"}"#).unwrap();
        remove_owned_lock_file(&owned_lock, "tok-mine");
        assert!(owned_lock.exists());
        assert!(!remove_lock_if_unchanged(&owned_lock, "different"));
        assert!(remove_lock_if_unchanged(&dir.join("missing.lock"), "x"));
        assert!(try_remove_stale_lock(
            &dir.join("missing.lock"),
            "local-host"
        ));
        // Stale reclaim with existing live .reclaim lock and stale .reclaim lock
        let stale_rec_lock = dir.join("rec-contend.lock");
        let stale_rec_file = PathBuf::from(format!("{}.reclaim", stale_rec_lock.display()));
        fs::write(&stale_rec_lock, r#"{"ownerPid":999999999}"#).unwrap();
        fs::write(
            &stale_rec_file,
            format!(r#"{{"ownerPid":{}}}"#, std::process::id()),
        )
        .unwrap();
        assert!(!try_remove_stale_lock(&stale_rec_lock, "local-host"));
        fs::write(&stale_rec_file, r#"{"ownerPid":999999999}"#).unwrap();
        assert!(!try_remove_stale_lock(&stale_rec_lock, "local-host"));
        assert!(!stale_rec_file.exists());
        assert!(try_remove_stale_lock(&stale_rec_lock, "local-host"));
        assert!(!stale_rec_lock.exists());
        // Non-AlreadyExists error opening .reclaim (reclaim path in invalid dir / existing dir as reclaim? On Unix dir gives AlreadyExists; test invalid path via null byte in lock_path? No: create stale lock, then lock_path with missing parent won't read; test directory cannot open for write -> IsADirectory != AlreadyExists? On Unix create_new(true) on dir returns AlreadyExists. Instead test read-only dir on Unix or non-existent reclaim parent; wait: on Unix/Windows, a lock_path inside a read-only dir? Easier: remove_file after read isn't needed — wait let's check if Err(_) in try_remove_stale_lock is needed or if Err(_) => false is covered by #[cfg(unix)] chmod 0o500!)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dir.join("ro-lock-dir");
            fs::create_dir_all(&ro_dir).unwrap();
            let ro_lock = ro_dir.join("s.lock");
            fs::write(&ro_lock, r#"{"ownerPid":999999999}"#).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(!try_remove_stale_lock(&ro_lock, "local-host"));
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let _ = fs::remove_file(&owned_lock);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oauth_helpers_current_user_session_refresh_and_postgrest_cover_edge_cases() {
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
                "TIANGONG_LCA_OAUTH_REDIRECT_URI".to_string(),
                DEFAULT_OAUTH_REDIRECT_URI.to_string(),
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

        // parse_oauth_failure_code edge cases.
        assert_eq!(
            parse_oauth_failure_code(&json!(null), 400),
            "oauth_request_failed"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"error": "invalid_grant"}), 400),
            "invalid_grant"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"error": "invalid_grant", "code": 400}), 400),
            "oauth_request_failed"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"error": "BAD!"}), 400),
            "oauth_request_failed"
        );
        assert_eq!(
            parse_oauth_failure_code(
                &json!({"code": 400, "error_code": "refresh_token_not_found"}),
                400
            ),
            "refresh_token_not_found"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"code": 400, "error_code": "other"}), 400),
            "oauth_request_failed"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"code": "refresh_token_not_found"}), 400),
            "refresh_token_not_found"
        );
        assert_eq!(
            parse_oauth_failure_code(&json!({"code": "other"}), 400),
            "oauth_request_failed"
        );

        // parse_oauth_token_set & read_bounded_oauth_json edge cases.
        assert_eq!(
            parse_oauth_token_set(&json!([]), None).unwrap_err().code,
            "OAUTH_TOKEN_RESPONSE_INVALID"
        );
        assert_eq!(
            parse_oauth_token_set(
                &json!({"access_token": "a", "refresh_token": "r", "token_type": "mac", "expires_in": 10}),
                None
            )
            .unwrap_err()
            .code,
            "OAUTH_TOKEN_RESPONSE_INVALID"
        );
        assert_eq!(
            read_bounded_oauth_json(
                &HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-length".to_string(), "bad".to_string())]),
                    body: "{}".to_string(),
                },
                "u",
            )
            .unwrap_err()
            .code,
            "OAUTH_RESPONSE_INVALID"
        );
        assert_eq!(
            read_bounded_oauth_json(
                &HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-length".to_string(),
                        (OAUTH_RESPONSE_MAX_BYTES + 1).to_string(),
                    )]),
                    body: "{}".to_string(),
                },
                "u",
            )
            .unwrap_err()
            .code,
            "OAUTH_RESPONSE_TOO_LARGE"
        );
        assert_eq!(
            read_bounded_oauth_json(
                &HttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: "x".repeat(OAUTH_RESPONSE_MAX_BYTES + 1),
                },
                "u",
            )
            .unwrap_err()
            .code,
            "OAUTH_RESPONSE_TOO_LARGE"
        );

        // fetch_current_user edge cases.
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![Err(AppError::cli(
                    "OAUTH_RESPONSE_TOO_LARGE",
                    "big",
                    1
                ))])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_RESPONSE_TOO_LARGE"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![Err(AppError::cli("DATASET_READ_FAILED", "net", 1))])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_REQUEST_FAILED"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![json_resp(401, "{}")])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_REQUEST_FAILED"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-type".to_string(),
                        "text/plain".to_string()
                    )]),
                    body: b"{}".to_vec(),
                })])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_INVALID_JSON"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![json_resp(200, "{")])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_INVALID_JSON"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![json_resp(200, "[]")])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_RESPONSE_INVALID"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![json_resp(200, r#"{"ok":false}"#)])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_REMOTE_REJECTED"
        );
        assert_eq!(
            fetch_current_user(
                "http://127.0.0.1:9999",
                "pk",
                "tok",
                1000,
                &MockHttp::new(vec![json_resp(200, r#"{"id":"bad","email":"a@b.c"}"#)])
            )
            .unwrap_err()
            .code,
            "AUTH_IDENTITY_RESPONSE_INVALID"
        );
        let (uid, em) = fetch_current_user(
            "http://127.0.0.1:9999",
            "pk",
            "tok",
            1000,
            &MockHttp::new(vec![json_resp(
                200,
                json!({"id": client_id, "email": "User@Example.COM"}).to_string(),
            )]),
        )
        .unwrap();
        assert_eq!(uid, client_id);
        assert_eq!(em, "user@example.com");

        // Missing session -> login required.
        assert_eq!(
            resolve_access_token(&rt_oauth, &MockHttp::new(vec![]), false)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );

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
            updated_at_utc: format_utc_iso8601(SystemTime::now()),
        };
        write_cached_session(&sess_path, &fresh_sess).unwrap();
        assert_eq!(
            resolve_access_token(&rt_oauth, &MockHttp::new(vec![]), false).unwrap(),
            "acc-fresh"
        );
        // Locked fresh path when expired check passes inside lock (now < future_exp - 300).
        let stale_sess = CachedSession {
            expires_at: Some(0),
            ..fresh_sess.clone()
        };
        write_cached_session(&sess_path, &stale_sess).unwrap();
        assert_eq!(
            resolve_user_session(
                &rt_oauth,
                &MockHttp::new(vec![
                    json_resp(
                        200,
                        json!({
                            "access_token": "acc-refreshed",
                            "refresh_token": "ref-2",
                            "token_type": "bearer",
                            "expires_in": 3600,
                            "scope": "email openid"
                        })
                        .to_string(),
                    ),
                    json_resp(
                        200,
                        json!({"sub": client_id, "email": "u@example.com"}).to_string()
                    ),
                ]),
                5_000,
                false,
                SystemTime::now(),
            )
            .unwrap()
            .access_token,
            "acc-refreshed"
        );
        // Refresh keeping previous scopes when scope is omitted.
        assert_eq!(
            resolve_user_session(
                &rt_oauth,
                &MockHttp::new(vec![
                    json_resp(
                        200,
                        json!({
                            "access_token": "acc-refreshed-2",
                            "token_type": "bearer",
                            "expires_in": 3600
                        })
                        .to_string(),
                    ),
                    json_resp(
                        200,
                        json!({"sub": client_id, "email": "u@example.com"}).to_string()
                    ),
                ]),
                5_000,
                true,
                SystemTime::now(),
            )
            .unwrap()
            .access_token,
            "acc-refreshed-2"
        );
        // Locked fresh branch via resolve_user_session with past `now` and expired `expires_at`? No, force_refresh=false with session mutated between check: test via `replace_refresh_record` mismatch.
        assert_eq!(
            replace_refresh_record(&sess_path, &fresh_sess, &fresh_sess)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_SESSION_CHANGED"
        );

        // Terminal refresh failure deletes session and requires login.
        write_cached_session(&sess_path, &fresh_sess).unwrap();
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![json_resp(
                    400,
                    json!({"error": "invalid_grant"}).to_string()
                )]),
                true,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        assert!(!sess_path.exists());

        let blocker = dir.join("not-a-dir");
        fs::write(&blocker, "x").unwrap();
        assert_eq!(
            write_cached_session(&blocker.join("sess.json"), &fresh_sess)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );

        write_cached_session(&sess_path, &fresh_sess).unwrap();
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![json_resp(
                    400,
                    json!({"code": "refresh_token_not_found"}).to_string()
                )]),
                true,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        write_cached_session(&sess_path, &fresh_sess).unwrap();
        assert_eq!(
            resolve_access_token(
                &rt_oauth,
                &MockHttp::new(vec![json_resp(
                    400,
                    json!({"error": "temporarily_unavailable"}).to_string()
                )]),
                true,
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );

        write_cached_session(&sess_path, &fresh_sess).unwrap();
        let net_err = || Err(AppError::cli("DATASET_READ_FAILED", "net", 1));
        for resp_seq in [
            vec![net_err()],
            vec![json_resp(200, "{")],
            vec![json_resp(500, "{}")],
            vec![json_resp(200, json!({"token_type": "bearer"}).to_string())],
            vec![
                json_resp(
                    200,
                    json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                        .to_string(),
                ),
                json_resp(500, "{}"),
            ],
            vec![
                json_resp(
                    200,
                    json!({"access_token": "a", "token_type": "bearer", "expires_in": 10})
                        .to_string(),
                ),
                json_resp(200, "{}"),
            ],
        ] {
            write_cached_session(&sess_path, &fresh_sess).unwrap();
            assert_eq!(
                resolve_access_token(&rt_oauth, &MockHttp::new(resp_seq), true)
                    .unwrap_err()
                    .code,
                "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
            );
        }

        // read_cached_session edge cases.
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

        write_cached_session(&sess_path, &fresh_sess).unwrap();
        let mut rt_reauth = rt_oauth.clone();
        rt_reauth.force_reauth = true;
        assert_eq!(
            resolve_access_token(&rt_reauth, &MockHttp::new(vec![]), false)
                .unwrap_err()
                .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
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
        let _ = runtime_fingerprints(&rt_tok);
        assert_eq!(
            resolve_access_token(&rt_tok, &MockHttp::new(vec![net_err()]), false)
                .unwrap_err()
                .code,
            "SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE"
        );
        assert_eq!(
            resolve_access_token(&rt_tok, &MockHttp::new(vec![json_resp(500, "{}")]), false)
                .unwrap_err()
                .code,
            "SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE"
        );
        assert_eq!(
            resolve_access_token(&rt_tok, &MockHttp::new(vec![json_resp(401, "{}")]), false)
                .unwrap_err()
                .code,
            "SUPABASE_ACCESS_TOKEN_INVALID"
        );
        assert_eq!(
            resolve_access_token(
                &rt_tok,
                &MockHttp::new(vec![json_resp(
                    200,
                    json!({"id": "u", "role": "anon"}).to_string()
                )]),
                false,
            )
            .unwrap_err()
            .code,
            "SUPABASE_ACCESS_TOKEN_INVALID"
        );

        // PostgREST reads.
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

        write_cached_session(&sess_path, &fresh_sess).unwrap();
        let mut tok = "old-tok".to_string();
        let retry_http =
            MockHttp::new(vec![
            json_resp(401, "{}"),
            json_resp(
                200,
                json!({"access_token": "new-tok", "token_type": "bearer", "expires_in": 3600})
                    .to_string(),
            ),
            json_resp(200, json!({"sub": client_id, "email": "u@example.com"}).to_string()),
            json_resp(
                200,
                json!([{"id": "p1", "version": "01.00.000", "json": "{\"processDataSet\":{}}"}])
                    .to_string(),
            ),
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
                &MockHttp::new(vec![json_resp(401, "{}"), net_err()]),
                &mut tok,
                &p_lookup,
            )
            .err()
            .unwrap()
            .code,
            "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        );
        write_cached_session(&sess_path, &fresh_sess).unwrap();
        assert_eq!(
            read_public_dataset_exact_or_latest(
                &rt_oauth,
                &MockHttp::new(vec![
                    json_resp(401, "{}"),
                    json_resp(
                        200,
                        json!({"access_token": "t2", "token_type": "bearer", "expires_in": 3600})
                            .to_string(),
                    ),
                    json_resp(
                        200,
                        json!({"sub": client_id, "email": "u@example.com"}).to_string()
                    ),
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
                &MockHttp::new(vec![json_resp(
                    200,
                    r#"[{"id":"p1","version":"01.00.000","json":null}]"#,
                )]),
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
                &MockHttp::new(vec![json_resp(status, body)]),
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

        // Additional edge coverage: read_cached_session missing fields, valid Content-Length,
        // userinfo transport err, concurrent invalid_grant & replace_refresh_record CAS mismatch,
        // in-lock fresh cache hit, force_reauth fallback, and status=0 read error.
        for missing_key in [
            "supabase_url",
            "publishable_key_fingerprint",
            "auth_binding_fingerprint",
            "user_email",
            "access_token",
            "refresh_token",
        ] {
            let mut obj =
                serde_json::from_str::<Value>(&fs::read_to_string(&sess_path).unwrap()).unwrap();
            obj.as_object_mut().unwrap().remove(missing_key);
            let p = dir.join(format!("missing-{missing_key}.json"));
            crate::envelope::write_private_file_atomic(&p, &obj.to_string(), true).unwrap();
            assert!(read_cached_session(&p).is_none());
        }
        let cl_ok = read_bounded_oauth_json(
            &HttpResponse {
                status: 200,
                headers: BTreeMap::from([
                    ("content-type".to_string(), "application/json".to_string()),
                    ("content-length".to_string(), "2".to_string()),
                ]),
                body: "{}".to_string(),
            },
            "https://x",
        )
        .unwrap();
        assert_eq!(cl_ok, json!({}));
        assert_eq!(
            fetch_oauth_userinfo(
                "http://127.0.0.1:9999",
                "tok",
                1000,
                &MockHttp::new(vec![net_err()])
            )
            .unwrap_err()
            .code,
            "DATASET_READ_FAILED"
        );
        // Concurrent invalid_grant where file was modified before error handling -> file preserved.
        let conc_sess = CachedSession {
            access_token: "acc-conc".to_string(),
            ..fresh_sess.clone()
        };
        write_cached_session(&sess_path, &conc_sess).unwrap();
        struct MutateOnReq {
            sess_path: PathBuf,
            replacement: CachedSession,
            resp: RawHttpResponse,
        }
        impl HttpTransport for MutateOnReq {
            fn request_raw(
                &self,
                _m: &str,
                _u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError> {
                write_cached_session(&self.sess_path, &self.replacement).unwrap();
                Ok(self.resp.clone())
            }
        }
        let other_sess = CachedSession {
            access_token: "acc-other".to_string(),
            ..fresh_sess.clone()
        };
        let mut_invalid_grant = MutateOnReq {
            sess_path: sess_path.clone(),
            replacement: other_sess.clone(),
            resp: json_resp(400, r#"{"error":"invalid_grant"}"#).unwrap(),
        };
        assert_eq!(
            refresh_oauth_session(
                &rt_oauth,
                &sess_path,
                &conc_sess,
                &mut_invalid_grant,
                1000,
                SystemTime::now(),
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        assert!(sess_path.is_file());
        // replace_refresh_record CAS mismatch at checkpoint & final update.
        write_cached_session(&sess_path, &conc_sess).unwrap();
        let mut_checkpoint_conflict = MutateOnReq {
            sess_path: sess_path.clone(),
            replacement: other_sess.clone(),
            resp: json_resp(
                200,
                json!({"access_token":"t3","refresh_token":"r3","token_type":"bearer","expires_in":3600}).to_string(),
            )
            .unwrap(),
        };
        assert_eq!(
            refresh_oauth_session(
                &rt_oauth,
                &sess_path,
                &conc_sess,
                &mut_checkpoint_conflict,
                1000,
                SystemTime::now(),
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_SESSION_CHANGED"
        );
        write_cached_session(&sess_path, &conc_sess).unwrap();
        struct MutateSecondReq {
            sess_path: PathBuf,
            replacement: CachedSession,
            calls: RefCell<usize>,
            resps: RefCell<Vec<Result<RawHttpResponse, AppError>>>,
        }
        impl HttpTransport for MutateSecondReq {
            fn request_raw(
                &self,
                _m: &str,
                _u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError> {
                let mut c = self.calls.borrow_mut();
                *c += 1;
                if *c == 2 {
                    write_cached_session(&self.sess_path, &self.replacement).unwrap();
                }
                self.resps.borrow_mut().remove(0)
            }
        }
        let mut_final_conflict = MutateSecondReq {
            sess_path: sess_path.clone(),
            replacement: other_sess.clone(),
            calls: RefCell::new(0),
            resps: RefCell::new(vec![
                json_resp(
                    200,
                    json!({"access_token":"t3","refresh_token":"r3","token_type":"bearer","expires_in":3600}).to_string(),
                ),
                json_resp(200, json!({"sub": client_id, "email": "u@example.com"}).to_string()),
            ]),
        };
        assert_eq!(
            refresh_oauth_session(
                &rt_oauth,
                &sess_path,
                &conc_sess,
                &mut_final_conflict,
                1000,
                SystemTime::now(),
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_SESSION_CHANGED"
        );
        // In-lock fresh cache hit when expired session becomes fresh while waiting for lock.
        let expired_sess = CachedSession {
            expires_at: Some(1),
            ..fresh_sess.clone()
        };
        write_cached_session(&sess_path, &expired_sess).unwrap();
        let lock_file = PathBuf::from(format!("{}.lock", sess_path.display()));
        fs::write(
            &lock_file,
            format!(r#"{{"ownerPid": {}}}"#, std::process::id()),
        )
        .unwrap();
        let sess_bg = sess_path.clone();
        let lock_bg = lock_file.clone();
        let fresh_bg = fresh_sess.clone();
        let bg = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            write_cached_session(&sess_bg, &fresh_bg).unwrap();
            let _ = fs::remove_file(&lock_bg);
        });
        let resolved_in_lock = resolve_user_session(
            &rt_oauth,
            &MockHttp::new(vec![]),
            1000,
            false,
            SystemTime::now(),
        )
        .unwrap();
        let _ = bg.join();
        assert_eq!(resolved_in_lock.source, SessionSource::Cache);
        // force_reauth and disabled session cache skip cache and require login.
        let mut rt_force = rt_oauth.clone();
        rt_force.force_reauth = true;
        assert_eq!(
            resolve_user_session(
                &rt_force,
                &MockHttp::new(vec![]),
                1000,
                false,
                SystemTime::now()
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        let mut rt_no_file = rt_oauth.clone();
        rt_no_file.session_file = None;
        assert_eq!(
            resolve_user_session(
                &rt_no_file,
                &MockHttp::new(vec![]),
                1000,
                false,
                SystemTime::now()
            )
            .unwrap_err()
            .code,
            "SUPABASE_OAUTH_LOGIN_REQUIRED"
        );
        // build_dataset_read_error with status=0.
        let zero_err = build_dataset_read_error(0, "{}");
        assert!(
            zero_err
                .details
                .as_deref()
                .unwrap()
                .get("httpStatus")
                .is_none()
        );

        // Lock host resolution, ownership verification, and serialized stale-lock reclamation.
        assert_eq!(
            lock_host_from_vars(Some(" host-a "), Some("host-b")),
            "host-a"
        );
        assert_eq!(lock_host_from_vars(Some("  "), Some("host-b")), "host-b");
        assert_eq!(lock_host_from_vars(None, None), "local");
        assert!(!is_stale_lock_meta("not-json", "h"));
        assert!(!is_stale_lock_meta(r#"{"reason":"x"}"#, "h"));
        assert!(!is_stale_lock_meta(r#"{"ownerPid":999999999999}"#, "h"));
        assert!(!is_stale_lock_meta(r#"{"ownerPid":0}"#, "h"));
        assert!(!is_stale_lock_meta(
            r#"{"ownerPid":999999999,"ownerHost":"other-host"}"#,
            "local-host"
        ));
        assert!(is_stale_lock_meta(
            r#"{"ownerPid":999999999,"ownerHost":"local-host"}"#,
            "local-host"
        ));
        let owned_lock = dir.join("owned.lock");
        assert_eq!(lock_meta_owner_token("not-json"), None);
        fs::write(&owned_lock, r#"{"ownerToken":"tok-other"}"#).unwrap();
        remove_owned_lock_file(&owned_lock, "tok-mine");
        assert!(owned_lock.exists());
        assert!(!remove_lock_if_unchanged(&owned_lock, "different"));
        assert!(remove_lock_if_unchanged(&dir.join("missing.lock"), "x"));
        assert!(try_remove_stale_lock(
            &dir.join("missing.lock"),
            "local-host"
        ));
        // Stale reclaim with existing live .reclaim lock and stale .reclaim lock
        let stale_rec_lock = dir.join("rec-contend.lock");
        let stale_rec_file = PathBuf::from(format!("{}.reclaim", stale_rec_lock.display()));
        fs::write(&stale_rec_lock, r#"{"ownerPid":999999999}"#).unwrap();
        fs::write(
            &stale_rec_file,
            format!(r#"{{"ownerPid":{}}}"#, std::process::id()),
        )
        .unwrap();
        assert!(!try_remove_stale_lock(&stale_rec_lock, "local-host"));
        fs::write(&stale_rec_file, r#"{"ownerPid":999999999}"#).unwrap();
        assert!(!try_remove_stale_lock(&stale_rec_lock, "local-host"));
        assert!(!stale_rec_file.exists());
        assert!(try_remove_stale_lock(&stale_rec_lock, "local-host"));
        assert!(!stale_rec_lock.exists());
        // Non-AlreadyExists error opening .reclaim (reclaim path in invalid dir / existing dir as reclaim? On Unix dir gives AlreadyExists; test invalid path via null byte in lock_path? No: create stale lock, then lock_path with missing parent won't read; test directory cannot open for write -> IsADirectory != AlreadyExists? On Unix create_new(true) on dir returns AlreadyExists. Instead test read-only dir on Unix or non-existent reclaim parent; wait: on Unix/Windows, a lock_path inside a read-only dir? Easier: remove_file after read isn't needed — wait let's check if Err(_) in try_remove_stale_lock is needed or if Err(_) => false is covered by #[cfg(unix)] chmod 0o500!)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dir.join("ro-lock-dir");
            fs::create_dir_all(&ro_dir).unwrap();
            let ro_lock = ro_dir.join("s.lock");
            fs::write(&ro_lock, r#"{"ownerPid":999999999}"#).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(!try_remove_stale_lock(&ro_lock, "local-host"));
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let _ = fs::remove_file(&owned_lock);

        let _ = fs::remove_dir_all(&dir);
    }
}
