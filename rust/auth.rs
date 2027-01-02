use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::doctor::read_effective_api_base_url;
use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, WarningRecord,
    attach_reply_template, base64url_decode, base64url_encode, command_error_category,
    command_failure, format_utc_iso8601, parse_strict_options, render_result, sha256_json,
    write_command_output,
};
use crate::supabase_http::{
    AUTH_IDENTITY_MAX_TIMEOUT_MS, CachedSession, DEFAULT_OAUTH_SCOPES, DEFAULT_TIMEOUT_MS,
    HttpRequestOptions, HttpTransport, OAUTH_CALLBACK_PATH, OAUTH_LOGIN_TIMEOUT_MAX_MS,
    OAUTH_RESPONSE_MAX_BYTES, SupabaseAuthMode, SupabaseRestRuntime, assert_online,
    fetch_current_user, fetch_oauth_userinfo, http_request_text, is_canonical_lowercase_uuid,
    is_canonical_uuid_v1_8, is_session_fresh, is_valid_email, parse_oauth_token_set,
    read_bounded_oauth_json, read_cached_session, redact_email,
    require_oauth_loopback_redirect_uri, require_supabase_rest_runtime,
    require_supabase_rest_runtime_opts, resolve_user_session, runtime_fingerprints,
    session_matches_runtime, with_state_file_lock, write_cached_session,
};
use crate::{CLI_VERSION, CliResult, NextAction, suggest_commands};

const AUTH_ACTIONS: &[&str] = &[
    "login",
    "status",
    "whoami",
    "identity-receipt",
    "doctor-auth",
    "logout",
];
const AUTH_IDENTITY_RECEIPT_SCHEMA: &str = "tiangong-lca.auth-identity-receipt.v1";
const CLI_PACKAGE_NAME: &str = "@tiangong-lca/cli";
const CURRENT_USER_PATH: &str = "/auth/v1/user";

pub trait BrowserOpener {
    fn open(&self, authorization_url: &str, env: &BTreeMap<String, String>)
    -> Result<(), AppError>;
}

pub struct SystemBrowserOpener;

fn browser_open_command<'a>(
    os: &str,
    authorization_url: &'a str,
) -> Result<(&'static str, Vec<&'a str>), AppError> {
    match os {
        "macos" => Ok(("open", vec![authorization_url])),
        "windows" => Ok((
            "rundll32.exe",
            vec!["url.dll,FileProtocolHandler", authorization_url],
        )),
        "linux" => Ok(("xdg-open", vec![authorization_url])),
        other => Err(AppError::cli(
            "OAUTH_BROWSER_UNSUPPORTED",
            format!("Cannot open a browser automatically on {other}."),
            1,
        )),
    }
}

fn spawn_browser_command(
    cmd: &str,
    args: &[&str],
    env: &BTreeMap<String, String>,
) -> Result<(), AppError> {
    Command::new(cmd)
        .args(args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            AppError::cli(
                "OAUTH_BROWSER_OPEN_FAILED",
                "Failed to start the system browser.",
                1,
            )
        })?;
    Ok(())
}

fn open_browser_for_os(
    os: &str,
    authorization_url: &str,
    env: &BTreeMap<String, String>,
) -> Result<(), AppError> {
    let (cmd, args) = browser_open_command(os, authorization_url)?;
    spawn_browser_command(cmd, &args, env)
}

impl BrowserOpener for SystemBrowserOpener {
    fn open(
        &self,
        authorization_url: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<(), AppError> {
        open_browser_for_os(std::env::consts::OS, authorization_url, env)
    }
}

pub struct AuthCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub package_root: Option<&'a Path>,
    pub http_transport: &'a dyn HttpTransport,
    pub browser_opener: &'a dyn BrowserOpener,
    pub stderr_sink: &'a mut dyn Write,
}

fn render_auth_help(action: Option<&str>) -> String {
    match action {
        None => "Usage:\n  tiangong-lca auth <login|status|whoami|doctor-auth|logout|identity-receipt> [options]\n\nImplemented Subcommands:\n  login             Authorize the registered public CLI through browser PKCE and store a private rotating session\n  status            Inspect only local auth readiness without reading or printing credentials\n  whoami             Run the live, redacted identity receipt for the current user\n  doctor-auth        Combine local readiness with a live, redacted identity check\n  logout            Remove only this local CLI session; revoke the connected-app grant from the account page\n  identity-receipt  Live, read-only proof of the authenticated account and Supabase project\n\nUse \"tiangong-lca auth <subcommand> --help\" for details.".to_string(),
        Some("status") => "Usage:\n  tiangong-lca auth status [--json]\n\nInspects only the matching local session metadata. It performs no network request, never refreshes\na token, and never emits email, token, session path, or credential fingerprint. A ready result can\nstill be remotely revoked; use \"auth doctor-auth\" when live verification is required. If OAuth login\nis required, hand the terminal to the human user and run \"tiangong-lca auth login\". Never ask an AI\nagent to collect a username, password, authorization code, access token, or refresh token.".to_string(),
        Some("whoami") => "Usage:\n  tiangong-lca auth whoami [--timeout-ms <n>] [--json]\n\nRuns the same live, read-only and redacted proof as \"auth identity-receipt\" without requiring an\nexpected identity assertion. It may refresh an OAuth session under the private session lock. Output\ncontains no token, full email address, session path, or credential fingerprint.".to_string(),
        Some("doctor-auth") => "Usage:\n  tiangong-lca auth doctor-auth [--timeout-ms <n>] [--json]\n\nFirst checks local readiness without network access. If ready, it performs the live redacted identity\nreceipt. Missing OAuth authorization returns login-required without attempting password bootstrap.\nAn explicit complete loopback configuration uses the distinct local-only diagnostic schema; it\nvalidates the current origin/client/callback and live actor without claiming a canonical project\nreceipt or proving the historical login callback. Production/default behavior is unchanged.\nRun \"tiangong-lca auth login\" only in a trusted human-controlled terminal.".to_string(),
        Some("login") => format!(
            "Usage:\n  tiangong-lca auth login [options]\n\nOptions:\n  --expect-email <email>  Require the authenticated account email (case-insensitive) and pass login_hint + prompt=login\n  --expect-user-id <uuid> Require the authenticated account user ID (canonical UUID) and pass prompt=login\n  --prompt-login          Include prompt=login so the provider asks for explicit account confirmation\n  --force                 Force prompt=login (and permit replacing --output when paired with --output)\n  --timeout-ms <n>        Browser callback timeout 1..{OAUTH_LOGIN_TIMEOUT_MAX_MS} ms (default: 180000)\n  --json                  Print compact JSON; default output is pretty JSON\n  -h, --help\n\nOfficial Production requires no environment configuration. Run auth login directly.\nFor a custom environment, configure its complete public tuple (never mix projects):\n  TIANGONG_LCA_API_BASE_URL\n  TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY\n  TIANGONG_LCA_OAUTH_CLIENT_ID\n\nOptional env:\n  TIANGONG_LCA_AUTH_MODE=oauth\n  TIANGONG_LCA_OAUTH_REDIRECT_URI (default: exact registered 127.0.0.1 callback)\n  TIANGONG_LCA_SESSION_FILE\n\nThe CLI binds only 127.0.0.1, prints the authorization URL to stderr before opening the system browser\nwithout a shell, verifies state and S256 PKCE, enforces any --expect-email / --expect-user-id match\nbefore persisting, and atomically writes access/rotating refresh tokens to a private session file. It\nnever accepts a username, password, authorization code, access token, or refresh token as an argv value."
        ),
        Some("logout") => "Usage:\n  tiangong-lca auth logout [--json]\n\nRemoves only the locally cached session bound to the current project/client. To revoke the OAuth\ngrant and every refresh token, disconnect TianGong CLI from Connected applications in the account\npage. An explicit TIANGONG_LCA_ACCESS_TOKEN is never persisted and therefore has nothing to delete.".to_string(),
        _ => format!(
            "Usage:\n  tiangong-lca auth identity-receipt [options]\n\nOptions:\n  --expected-project-ref <ref>  Assert the exact Supabase project before session/network access\n  --expected-user-id <id>       Assert the exact server-verified authenticated user\n  --timeout-ms <n>              Request timeout 1..{AUTH_IDENTITY_MAX_TIMEOUT_MS} ms (default: 10000)\n  --json                        Print compact JSON; default output is pretty JSON\n  -h, --help\n\nReceipt schema:\n  {AUTH_IDENTITY_RECEIPT_SCHEMA}\n\nSafety:\n  This is a read-only command that performs one live read of /auth/v1/user, with at most one\n  force-refresh retry after a 401 or 403. It never emits API keys, bearer/session\n  tokens, full email addresses, session paths, or credential-derived fingerprints. Production guards\n  must pass both expected assertions and require assertions.mode=\"intent-bound\".\n\nOfficial Production uses the bundled public profile and a prior \"tiangong-lca auth login\".\nFor a custom environment, configure:\n  TIANGONG_LCA_API_BASE_URL\n  TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY\n  TIANGONG_LCA_OAUTH_CLIENT_ID and a prior \"tiangong-lca auth login\"\n\nHeadless alternative:\n  TIANGONG_LCA_ACCESS_TOKEN (short-lived actor token; never cached or refreshed)\n\nOptional session env:\n  TIANGONG_LCA_SESSION_FILE\n  TIANGONG_LCA_DISABLE_SESSION_CACHE\n  TIANGONG_LCA_FORCE_REAUTH"
        ),
    }
}

fn is_valid_state_token(value: &str) -> bool {
    (32..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_safe_oauth_error_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn safe_state_equal(actual: &str, expected: &str) -> bool {
    let a = actual.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn create_pkce_values_with(
    fill: &mut dyn FnMut(&mut [u8]) -> Result<(), ()>,
) -> Result<(String, String, String), AppError> {
    let mut bytes = [0u8; 96];
    fill(&mut bytes).map_err(|()| {
        AppError::cli(
            "OAUTH_RANDOMNESS_INVALID",
            "Secure OAuth randomness source failed.",
            1,
        )
    })?;
    let code_verifier = base64url_encode(&bytes[..64]);
    let state = base64url_encode(&bytes[64..]);
    let mut hasher = Sha256::new();
    hasher.update(code_verifier.as_bytes());
    let code_challenge = base64url_encode(&hasher.finalize());
    Ok((code_verifier, code_challenge, state))
}

fn require_oauth_project_origin(value: &str) -> Result<String, AppError> {
    let parsed = Url::parse(value).map_err(|_| {
        AppError::cli(
            "OAUTH_PROJECT_URL_INVALID",
            "OAuth project URL is invalid.",
            2,
        )
    })?;
    let host = parsed.host_str().unwrap_or("");
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    let path_empty = parsed.path().trim_end_matches('/').is_empty();
    let scheme_ok = parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback);
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !path_empty
        || !scheme_ok
    {
        return Err(AppError::cli(
            "OAUTH_PROJECT_URL_INVALID",
            "OAuth project URL must be an HTTPS origin or a loopback HTTP origin.",
            2,
        ));
    }
    Ok(parsed.origin().ascii_serialization())
}

fn build_oauth_authorization_url(
    project_base_url: &str,
    client_id: &str,
    redirect_uri: &str,
    code_challenge: &str,
    state: &str,
    prompt_login: bool,
    login_hint: Option<&str>,
) -> Result<String, AppError> {
    let origin = require_oauth_project_origin(project_base_url)?;
    let mut url = Url::parse(&format!("{origin}/auth/v1/oauth/authorize")).unwrap();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", client_id);
        pairs.append_pair("redirect_uri", redirect_uri);
        pairs.append_pair("scope", &DEFAULT_OAUTH_SCOPES.join(" "));
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("state", state);
        if prompt_login {
            pairs.append_pair("prompt", "login");
        }
        if let Some(hint) = login_hint.map(str::trim).filter(|s| !s.is_empty()) {
            pairs.append_pair("login_hint", hint);
        }
    }
    Ok(url.to_string())
}

fn resolve_callback_locale(accept_language: Option<&str>) -> &'static str {
    let Some(raw) = accept_language else {
        return "en-US";
    };
    let slice: String = raw.chars().take(512).collect();
    let mut best_locale = "en-US";
    let mut best_weight = 0.0f64;
    for entry in slice.split(',') {
        let mut parts = entry.split(';');
        let tag = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let primary = tag.split('-').next().unwrap_or("");
        let locale = match primary {
            "zh" => "zh-CN",
            "en" => "en-US",
            "de" => "de-DE",
            "fr" => "fr-FR",
            _ => continue,
        };
        let mut weight = 1.0f64;
        for param in parts {
            let trimmed = param.trim();
            if let Some(rest) = trimmed
                .strip_prefix("q=")
                .or_else(|| trimmed.strip_prefix("Q="))
            {
                weight = rest
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|w| (0.0..=1.0).contains(w))
                    .unwrap_or(0.0);
                break;
            }
        }
        if weight > best_weight {
            best_weight = weight;
            best_locale = locale;
        }
    }
    best_locale
}

fn render_callback_html(kind: &str, locale: &str) -> String {
    let (title, heading, body) = match (locale, kind) {
        ("zh-CN", "complete") => (
            "授权已完成 - 天工 LCA CLI",
            "授权已完成",
            "您现在可以关闭此窗口并返回 CLI。",
        ),
        ("zh-CN", "denied") => (
            "授权未完成 - 天工 LCA CLI",
            "授权未完成",
            "本次授权请求未获批准，未创建本地 CLI 会话。",
        ),
        ("zh-CN", "state_mismatch") => (
            "OAuth 状态校验不匹配 - 天工 LCA CLI",
            "OAuth 状态校验不匹配",
            "此回调与当前活跃的 CLI 登录请求不匹配，未保存任何会话信息。",
        ),
        ("zh-CN", "code_missing") => (
            "缺少授权码 - 天工 LCA CLI",
            "缺少授权码",
            "回调未包含有效的授权码，登录流程无法继续。",
        ),
        ("zh-CN", _) => (
            "页面未找到 - 天工 LCA CLI",
            "页面未找到",
            "此临时本地服务仅接受当前 CLI 的 OAuth 回调请求。",
        ),
        (_, "complete") => (
            "Authorization complete - TianGong LCA CLI",
            "Authorization complete",
            "You can close this window and return to the CLI.",
        ),
        (_, "denied") => (
            "Authorization was not completed - TianGong LCA CLI",
            "Authorization was not completed",
            "The authorization request was not approved, so no local CLI session was created.",
        ),
        (_, "state_mismatch") => (
            "OAuth state mismatch - TianGong LCA CLI",
            "OAuth state mismatch",
            "This callback did not match the active CLI login request. Nothing was saved.",
        ),
        (_, "code_missing") => (
            "Authorization code missing - TianGong LCA CLI",
            "Authorization code missing",
            "The callback did not include a valid authorization code, so sign-in could not continue.",
        ),
        _ => (
            "Not found - TianGong LCA CLI",
            "Not found",
            "This temporary local server only accepts the active CLI OAuth callback request.",
        ),
    };
    format!(
        "<!doctype html><html lang=\"{locale}\"><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><h1>{heading}</h1><p>{body}</p></main></body></html>"
    )
}

fn write_http_callback_response(
    stream: &mut std::net::TcpStream,
    status: u16,
    reason: &str,
    locale: &str,
    kind: &str,
) {
    let body = render_callback_html(kind, locale);
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\
         Content-Language: {locale}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\r\n\
         Referrer-Policy: no-referrer\r\n\
         Vary: Accept-Language\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn receive_oauth_loopback_callback(
    redirect_uri: &str,
    expected_state: &str,
    timeout_ms: u64,
    on_listening: &mut dyn FnMut() -> Result<(), AppError>,
) -> Result<String, AppError> {
    let binding = require_oauth_loopback_redirect_uri(redirect_uri)?;
    let listener = TcpListener::bind(("127.0.0.1", binding.port)).map_err(|_| {
        AppError::cli(
            "OAUTH_LOOPBACK_BIND_FAILED",
            "Could not bind the OAuth loopback callback.",
            1,
        )
    })?;
    let _ = listener.set_nonblocking(true);
    on_listening()?;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut accept_language: Option<String> = None;
            loop {
                let mut header_line = String::new();
                if reader.read_line(&mut header_line).unwrap_or(0) == 0
                    || header_line == "\r\n"
                    || header_line == "\n"
                {
                    break;
                }
                if let Some((k, v)) = header_line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("accept-language")
                {
                    accept_language = Some(v.trim().to_string());
                }
            }
            let locale = resolve_callback_locale(accept_language.as_deref());
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let target = parts.next().unwrap_or("/");
            let parsed = Url::parse(&format!("http://127.0.0.1:{}{target}", binding.port));
            let Ok(callback_url) = parsed else {
                write_http_callback_response(&mut stream, 404, "Not Found", locale, "not_found");
                continue;
            };
            if method != "GET" || callback_url.path() != OAUTH_CALLBACK_PATH {
                write_http_callback_response(&mut stream, 404, "Not Found", locale, "not_found");
                continue;
            }
            let mut state_values = Vec::new();
            let mut code_values = Vec::new();
            let mut error_value = String::new();
            for (k, v) in callback_url.query_pairs() {
                if k == "state" {
                    state_values.push(v.into_owned());
                } else if k == "code" {
                    code_values.push(v.into_owned());
                } else if k == "error" && error_value.is_empty() {
                    error_value = v.trim().to_string();
                }
            }
            if state_values.len() != 1
                || !is_valid_state_token(&state_values[0])
                || !safe_state_equal(&state_values[0], expected_state)
            {
                write_http_callback_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    locale,
                    "state_mismatch",
                );
                return Err(AppError::cli(
                    "OAUTH_STATE_MISMATCH",
                    "OAuth callback state did not match.",
                    1,
                ));
            }
            if !error_value.is_empty() {
                let safe_err = if is_safe_oauth_error_token(&error_value) {
                    error_value
                } else {
                    "authorization_failed".to_string()
                };
                write_http_callback_response(&mut stream, 400, "Bad Request", locale, "denied");
                return Err(AppError::cli_with_details(
                    "OAUTH_AUTHORIZATION_DENIED",
                    "OAuth authorization was not completed.",
                    1,
                    json!({ "error": safe_err }),
                ));
            }
            let code = if code_values.len() == 1 {
                code_values[0].trim().to_string()
            } else {
                String::new()
            };
            if code.is_empty() || code.len() > 4096 {
                write_http_callback_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    locale,
                    "code_missing",
                );
                return Err(AppError::cli(
                    "OAUTH_AUTHORIZATION_CODE_INVALID",
                    "OAuth callback did not contain one authorization code.",
                    1,
                ));
            }
            write_http_callback_response(&mut stream, 200, "OK", locale, "complete");
            return Ok(code);
        }
        if Instant::now() >= deadline {
            return Err(AppError::cli(
                "OAUTH_LOGIN_TIMEOUT",
                "OAuth login timed out.",
                1,
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn canonical_project_identity(project_base_url: &str) -> Option<(String, String)> {
    let trimmed = project_base_url.trim();
    if trimmed.is_empty() || trimmed != project_base_url {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let project_ref = host.strip_suffix(".supabase.co")?;
    if parsed.scheme() != "https"
        || parsed.origin().ascii_serialization() != trimmed
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || project_ref.is_empty()
        || project_ref.contains('.')
        || !project_ref
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    Some((
        parsed.origin().ascii_serialization(),
        project_ref.to_string(),
    ))
}

fn cache_mode(runtime: &SupabaseRestRuntime) -> &'static str {
    if runtime.auth_mode == SupabaseAuthMode::AccessToken || runtime.disable_session_cache {
        "disabled"
    } else if runtime.session_file_configured {
        "custom-file"
    } else {
        "platform-default"
    }
}

fn inspect_auth_status(runtime: &SupabaseRestRuntime, now: SystemTime) -> Value {
    if runtime.auth_mode == SupabaseAuthMode::AccessToken {
        return json!({
            "schemaVersion": "tiangong.cli-auth-status.v1",
            "status": "ready",
            "authMethod": "access_token",
            "sessionState": "memory-only",
            "sessionCache": "memory-only",
            "expiresAt": Value::Null,
            "grantedScopes": [],
            "onlineVerified": false,
        });
    }
    let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let matching = runtime
        .session_file
        .as_deref()
        .and_then(read_cached_session)
        .filter(|rec| {
            session_matches_runtime(rec, runtime) && !rec.refresh_token.trim().is_empty()
        });
    let Some(rec) = matching else {
        return json!({
            "schemaVersion": "tiangong.cli-auth-status.v1",
            "status": "login-required",
            "authMethod": "oauth",
            "sessionState": "missing",
            "sessionCache": if runtime.session_file.is_some() { "private-file" } else { "disabled" },
            "expiresAt": Value::Null,
            "grantedScopes": [],
            "onlineVerified": false,
        });
    };
    json!({
        "schemaVersion": "tiangong.cli-auth-status.v1",
        "status": "ready",
        "authMethod": "oauth",
        "sessionState": if is_session_fresh(&rec, now_secs) { "fresh" } else { "refresh-required" },
        "sessionCache": "private-file",
        "expiresAt": rec.expires_at,
        "grantedScopes": rec.granted_scopes,
        "onlineVerified": false,
    })
}

fn run_auth_identity_receipt(
    ctx: &AuthCommandContext<'_>,
    expected_project_ref: Option<&str>,
    expected_user_id: Option<&str>,
    timeout_ms: u64,
    now: SystemTime,
) -> Result<Value, AppError> {
    let env = ctx.env;
    let cwd = ctx.cwd;
    let offline = ctx.offline;
    let transport = ctx.http_transport;
    let norm_proj = match expected_project_ref {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(AppError::cli(
                    "AUTH_IDENTITY_EXPECTATION_INVALID",
                    "--expected-project-ref must be a non-empty string when provided.",
                    2,
                ));
            }
            Some(trimmed.to_string())
        }
    };
    let norm_user = match expected_user_id {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || !is_canonical_lowercase_uuid(trimmed) {
                return Err(AppError::cli(
                    "AUTH_IDENTITY_EXPECTATION_INVALID",
                    "--expected-user-id must be a canonical lowercase UUID.",
                    2,
                ));
            }
            Some(trimmed.to_string())
        }
    };

    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let (project_base_url, project_ref) = canonical_project_identity(&runtime.project_base_url)
        .ok_or_else(|| {
            AppError::cli(
                "AUTH_IDENTITY_PROJECT_INVALID",
                "The Supabase project URL did not contain a project identity.",
                2,
            )
        })?;
    if let Some(ref exp_proj) = norm_proj
        && exp_proj != &project_ref
    {
        return Err(AppError::cli(
            "AUTH_IDENTITY_PROJECT_MISMATCH",
            "Authenticated project does not match --expected-project-ref.",
            1,
        ));
    }

    assert_online(offline)?;

    let mut session =
        resolve_user_session(&runtime, transport, timeout_ms, false, now).map_err(|_| {
            AppError::cli(
                "AUTH_IDENTITY_SESSION_FAILED",
                "Failed to resolve the authenticated user session.",
                1,
            )
        })?;

    let current_user = match fetch_current_user(
        &project_base_url,
        &runtime.publishable_key,
        &session.access_token,
        timeout_ms,
        transport,
    ) {
        Ok(u) => u,
        Err(err) => {
            let status = err
                .details
                .as_deref()
                .and_then(|d| d.get("status"))
                .and_then(Value::as_u64);
            if matches!(status, Some(401 | 403)) {
                session = resolve_user_session(&runtime, transport, timeout_ms, true, now)
                    .map_err(|_| {
                        AppError::cli(
                            "AUTH_IDENTITY_SESSION_FAILED",
                            "Failed to resolve the authenticated user session.",
                            1,
                        )
                    })?;
                fetch_current_user(
                    &project_base_url,
                    &runtime.publishable_key,
                    &session.access_token,
                    timeout_ms,
                    transport,
                )?
            } else {
                return Err(err);
            }
        }
    };

    let session_email = session.user_email.trim().to_ascii_lowercase();
    if !is_valid_email(&session_email) || current_user.1 != session_email {
        return Err(AppError::cli(
            "AUTH_IDENTITY_SESSION_MISMATCH",
            "Server-verified current user does not match the resolved session identity.",
            1,
        ));
    }
    if let Some(ref exp_uid) = norm_user
        && exp_uid != &current_user.0
    {
        return Err(AppError::cli(
            "AUTH_IDENTITY_USER_MISMATCH",
            "Authenticated user does not match --expected-user-id.",
            1,
        ));
    }

    let display_email = redact_email(&current_user.1);
    let requested_count = usize::from(norm_proj.is_some()) + usize::from(norm_user.is_some());
    let mode = match requested_count {
        0 => "observed",
        2 => "intent-bound",
        _ => "partial",
    };
    let request_sha = sha256_json(&json!({
        "method": "GET",
        "path": CURRENT_USER_PATH,
        "project_ref": project_ref,
        "redirect": "error",
        "header_names": ["accept", "apikey", "authorization"],
    }));
    let response_sha = sha256_json(&json!({
        "project_ref": project_ref,
        "user_id": current_user.0,
        "display_email": display_email,
    }));
    let expires_at_utc = session
        .expires_at
        .map(|secs| format_utc_iso8601(UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64)));

    let scope = json!({
        "schema": AUTH_IDENTITY_RECEIPT_SCHEMA,
        "status": "passed",
        "operation": "current-user-read",
        "remote_write_mode": "read-only",
        "captured_at_utc": format_utc_iso8601(now),
        "cli": {
            "package_name": CLI_PACKAGE_NAME,
            "package_version": CLI_VERSION,
        },
        "project": {
            "project_ref": project_ref,
            "project_base_url": project_base_url,
        },
        "identity": {
            "user_id": current_user.0,
            "display_email": display_email,
        },
        "session": {
            "source": session.source.as_str(),
            "cache_mode": cache_mode(&runtime),
            "force_reauth": runtime.force_reauth,
            "expires_at_utc": expires_at_utc,
        },
        "bindings": {
            "request_sha256": request_sha,
            "response_sha256": response_sha,
        },
        "assertions": {
            "mode": mode,
            "requested_count": requested_count,
            "expected_project_ref": norm_proj,
            "expected_user_id": norm_user,
            "project_ref_passed": norm_proj.as_ref().map(|_| true),
            "user_id_passed": norm_user.as_ref().map(|_| true),
            "passed": true,
        },
    });
    let scope_sha = sha256_json(&scope);
    let mut receipt = scope.as_object().unwrap().clone();
    receipt.insert("receipt_scope_sha256".to_string(), json!(scope_sha));
    Ok(Value::Object(receipt))
}

#[derive(Debug)]
struct LoopbackAuthSelection {
    runtime: SupabaseRestRuntime,
    origin: String,
}

fn select_loopback_auth_diagnostic(
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<Option<LoopbackAuthSelection>, AppError> {
    let configured = env
        .get("TIANGONG_LCA_API_BASE_URL")
        .map(|v| v.trim())
        .unwrap_or("");
    if configured.is_empty() {
        return Ok(None);
    }
    let Ok(parsed) = Url::parse(configured) else {
        return Ok(None);
    };
    let host = parsed.host_str().unwrap_or("");
    if !matches!(parsed.scheme(), "http" | "https")
        || !matches!(host, "127.0.0.1" | "localhost" | "[::1]")
    {
        return Ok(None);
    }
    let runtime = require_supabase_rest_runtime_opts(env, cwd, false).map_err(|err| {
        if err.code == "SUPABASE_REST_BASE_URL_INVALID" {
            AppError::cli(
                "STUDY_DESTINATION_INVALID",
                "Loopback API base URL is invalid.",
                2,
            )
        } else {
            err
        }
    })?;
    let origin = Url::parse(&runtime.project_base_url)
        .unwrap()
        .origin()
        .ascii_serialization();
    if runtime.auth_mode == SupabaseAuthMode::OAuth
        && env
            .get("TIANGONG_LCA_OAUTH_REDIRECT_URI")
            .map(|v| v.trim())
            .unwrap_or("")
            .is_empty()
    {
        return Err(AppError::cli(
            "AUTH_LOOPBACK_CALLBACK_REQUIRED",
            "Explicit loopback OAuth diagnostic requires TIANGONG_LCA_OAUTH_REDIRECT_URI.",
            1,
        ));
    }
    Ok(Some(LoopbackAuthSelection { runtime, origin }))
}

fn validate_jwt_client_binding(
    token: &str,
    actor_id: &str,
    expected_client_id: Option<&str>,
) -> Result<Option<String>, AppError> {
    let payload_b64 = token.split('.').nth(1).unwrap_or("");
    let bytes = base64url_decode(payload_b64).map_err(|()| {
        AppError::cli(
            "STUDY_SESSION_BINDING_INVALID",
            "Access token claims could not be decoded.",
            1,
        )
    })?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| {
        AppError::cli(
            "STUDY_SESSION_BINDING_INVALID",
            "Access token claims are not valid JSON.",
            1,
        )
    })?;
    let obj = claims.as_object().ok_or_else(|| {
        AppError::cli(
            "STUDY_SESSION_BINDING_INVALID",
            "Access token claims must be an object.",
            1,
        )
    })?;
    if obj.get("sub").and_then(Value::as_str) != Some(actor_id) {
        return Err(AppError::cli(
            "STUDY_SESSION_BINDING_INVALID",
            "Token subject does not match authenticated actor.",
            1,
        ));
    }
    let client_id = match obj.get("client_id") {
        None => None,
        Some(Value::String(cid))
            if !cid.is_empty()
                && cid.len() <= 128
                && cid.as_bytes()[0].is_ascii_alphanumeric()
                && cid.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')
                }) =>
        {
            Some(cid.clone())
        }
        _ => {
            return Err(AppError::cli(
                "STUDY_SESSION_BINDING_INVALID",
                "Token client_id claim is invalid.",
                1,
            ));
        }
    };
    if let Some(exp) = expected_client_id
        && client_id.as_deref() != Some(exp)
    {
        return Err(AppError::cli(
            "STUDY_SESSION_BINDING_INVALID",
            "Token client_id does not match configured OAuth client.",
            1,
        ));
    }
    Ok(client_id)
}

fn run_loopback_auth_diagnostic(
    selection: &LoopbackAuthSelection,
    offline: bool,
    transport: &dyn HttpTransport,
    timeout_ms: u64,
    now: SystemTime,
) -> Result<Value, AppError> {
    let run = (|| -> Result<Value, AppError> {
        assert_online(offline)?;
        let session = resolve_user_session(&selection.runtime, transport, timeout_ms, false, now)?;
        let (actor_id, _) = fetch_current_user(
            &selection.origin,
            &selection.runtime.publishable_key,
            &session.access_token,
            timeout_ms,
            transport,
        )?;
        let client_id = validate_jwt_client_binding(
            &session.access_token,
            &actor_id,
            selection.runtime.oauth_client_id.as_deref(),
        )?;
        Ok(json!({
            "schemaVersion": "tiangong.cli-loopback-identity.v1",
            "origin": selection.origin,
            "actorId": actor_id,
            "clientId": client_id,
            "callbackUri": selection.runtime.oauth_redirect_uri,
            "authMethod": selection.runtime.auth_mode.as_str(),
            "onlineVerified": true,
        }))
    })();
    run.map_err(|_| {
        AppError::cli(
            "AUTH_LOOPBACK_DIAGNOSTIC_FAILED",
            "Loopback authentication diagnostic failed.",
            1,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn run_auth_login(
    runtime: &SupabaseRestRuntime,
    ctx: &mut AuthCommandContext<'_>,
    expect_email: Option<&str>,
    expect_user_id: Option<&str>,
    prompt_login: bool,
    login_timeout_ms: u64,
    now: SystemTime,
) -> Result<Value, AppError> {
    run_auth_login_with(
        runtime,
        ctx,
        expect_email,
        expect_user_id,
        prompt_login,
        login_timeout_ms,
        now,
        &mut |buf| getrandom::fill(buf).map_err(|_| ()),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_auth_login_with(
    runtime: &SupabaseRestRuntime,
    ctx: &mut AuthCommandContext<'_>,
    expect_email: Option<&str>,
    expect_user_id: Option<&str>,
    prompt_login: bool,
    login_timeout_ms: u64,
    now: SystemTime,
    rng_fill: &mut dyn FnMut(&mut [u8]) -> Result<(), ()>,
) -> Result<Value, AppError> {
    if runtime.auth_mode != SupabaseAuthMode::OAuth
        || runtime.oauth_client_id.is_none()
        || runtime.oauth_redirect_uri.is_none()
    {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_RUNTIME_REQUIRED",
            "OAuth login requires TIANGONG_LCA_AUTH_MODE=oauth and a client ID.",
            2,
        ));
    }
    let Some(session_path) = runtime.session_file.as_deref() else {
        return Err(AppError::cli(
            "SUPABASE_OAUTH_SESSION_CACHE_REQUIRED",
            "OAuth login requires the private session cache to be enabled.",
            2,
        ));
    };
    let expected_email = match expect_email {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if !is_valid_email(trimmed) {
                return Err(AppError::cli(
                    "AUTH_EXPECTATION_INVALID",
                    "Expected email must be a valid email address.",
                    2,
                ));
            }
            Some(trimmed.to_string())
        }
    };
    let expected_user_id = match expect_user_id {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim().to_ascii_lowercase();
            if !is_canonical_uuid_v1_8(&trimmed) {
                return Err(AppError::cli(
                    "AUTH_EXPECTATION_INVALID",
                    "Expected user ID must be a canonical UUID.",
                    2,
                ));
            }
            Some(trimmed)
        }
    };
    assert_online(ctx.offline)?;

    let client_id = runtime.oauth_client_id.as_deref().unwrap();
    let redirect_uri = runtime.oauth_redirect_uri.as_deref().unwrap();
    let effective_prompt = prompt_login || expected_email.is_some() || expected_user_id.is_some();

    with_state_file_lock(
        session_path,
        "supabase_oauth_pkce_login",
        30_000,
        &mut || {
            let (code_verifier, code_challenge, state) = create_pkce_values_with(rng_fill)?;
            let auth_url = build_oauth_authorization_url(
                &runtime.project_base_url,
                client_id,
                redirect_uri,
                &code_challenge,
                &state,
                effective_prompt,
                expected_email.as_deref(),
            )?;
            let code = receive_oauth_loopback_callback(
                redirect_uri,
                &state,
                login_timeout_ms,
                &mut || {
                    let _ = writeln!(
                        ctx.stderr_sink,
                        "Open this URL to authorize TianGong LCA CLI:\n{auth_url}"
                    );
                    ctx.browser_opener.open(&auth_url, ctx.env)
                },
            )?;
            let token_url = format!("{}/auth/v1/oauth/token", runtime.project_base_url);
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("grant_type", "authorization_code")
                .append_pair("code", &code)
                .append_pair("client_id", client_id)
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("code_verifier", &code_verifier);
            let body = form.finish();
            let token_resp = http_request_text(
                ctx.http_transport,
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
                    timeout_ms: DEFAULT_TIMEOUT_MS,
                    max_bytes: Some(OAUTH_RESPONSE_MAX_BYTES),
                    allow_redirects: false,
                },
            )?;
            let token_json = read_bounded_oauth_json(&token_resp, &token_url)?;
            let tokens = parse_oauth_token_set(&token_json, None)?;
            let (user_id, email) = fetch_oauth_userinfo(
                &runtime.project_base_url,
                &tokens.access_token,
                DEFAULT_TIMEOUT_MS,
                ctx.http_transport,
            )?;
            let email_ok = expected_email
                .as_deref()
                .is_none_or(|exp| email.eq_ignore_ascii_case(exp));
            let uid_ok = expected_user_id
                .as_deref()
                .is_none_or(|exp| user_id.eq_ignore_ascii_case(exp));
            if !email_ok || !uid_ok {
                return Err(AppError::cli(
                    "AUTH_ACCOUNT_MISMATCH",
                    "Authenticated OAuth account did not match the expected account. Local session was not modified.",
                    1,
                ));
            }
            let granted_scopes = if tokens.scope.is_empty() {
                DEFAULT_OAUTH_SCOPES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect()
            } else {
                tokens.scope
            };
            let now_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
            let expires_at = now_secs + tokens.expires_in;
            let (pub_fp, bind_fp) = runtime_fingerprints(runtime);
            let record = CachedSession {
                supabase_url: runtime.project_base_url.clone(),
                publishable_key_fingerprint: pub_fp,
                auth_binding_fingerprint: bind_fp,
                user_email: email.clone(),
                access_token: tokens.access_token,
                refresh_token: tokens.refresh_token,
                expires_at: Some(expires_at),
                granted_scopes: granted_scopes.clone(),
                updated_at_utc: format_utc_iso8601(now),
            };
            write_cached_session(session_path, &record)?;
            Ok(json!({
                "schemaVersion": "tiangong.cli-oauth-login.v1",
                "status": "authenticated",
                "authMethod": "oauth",
                "expiresAt": expires_at,
                "grantedScopes": granted_scopes,
                "sessionCache": "private-file",
                "identity": {
                    "userId": user_id,
                    "emailRedacted": redact_email(&email),
                },
            }))
        },
    )
}

fn run_auth_logout(runtime: &SupabaseRestRuntime) -> Result<Value, AppError> {
    let mut removed = false;
    if let Some(session_path) = runtime.session_file.as_deref() {
        with_state_file_lock(
            session_path,
            "supabase_oauth_local_logout",
            30_000,
            &mut || {
                if let Some(cached) = read_cached_session(session_path)
                    && session_matches_runtime(&cached, runtime)
                {
                    let _ = fs::remove_file(session_path);
                    removed = true;
                }
                Ok(())
            },
        )?;
    }
    Ok(json!({
        "schemaVersion": "tiangong.cli-oauth-logout.v1",
        "status": "logged-out",
        "removed": removed,
    }))
}

fn parse_timeout_arg(raw: Option<&String>, default_ms: u64, max_ms: u64) -> Result<u64, AppError> {
    match raw {
        None => Ok(default_ms),
        Some(val) => val
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&n| n >= 1 && n <= max_ms)
            .ok_or_else(|| {
                AppError::cli(
                    "INVALID_TIMEOUT",
                    format!("Expected --timeout-ms to be an integer between 1 and {max_ms}."),
                    2,
                )
            }),
    }
}

fn is_valid_error_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    (2..=101).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn format_login_summary(email_redacted: Option<&str>) -> String {
    if let Some(em) = email_redacted {
        format!("Selected session established through the existing OAuth flow ({em}).")
    } else {
        "Selected session established through the existing OAuth flow.".to_string()
    }
}

pub fn run_auth_command(args: &[String], ctx: &mut AuthCommandContext<'_>) -> CliResult {
    let action = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let json_flag = args.iter().any(|a| a == "--json");
    let operation = match action {
        Some(act) => format!("auth {act}"),
        None => "auth".to_string(),
    };
    let mut value = CommandResult::new(&operation);

    let run = (|| -> Result<CliResult, AppError> {
        if let Some(act) = action
            && !AUTH_ACTIONS.contains(&act)
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Select a supported auth action.",
            ));
        }
        let mut allowed = vec!["help", "json"];
        if let Some(act) = action {
            allowed.extend(["output", "force"]);
            if matches!(act, "login" | "whoami" | "doctor-auth" | "identity-receipt") {
                allowed.push("timeout-ms");
            }
            if act == "login" {
                allowed.extend(["expect-email", "expect-user-id", "prompt-login"]);
            }
            if act == "identity-receipt" {
                allowed.extend(["expected-project-ref", "expected-user-id"]);
            }
        }
        let parsed = parse_strict_options(
            if action.is_some() { &args[1..] } else { args },
            &allowed,
            &["help", "json", "force", "prompt-login"],
            &[],
            "Unknown, duplicated or malformed auth option. Inspect --help.",
        )?;
        if action.is_none() || parsed.flags.contains("help") {
            let usage = render_auth_help(action);
            let help_manifest = json!({
                "schemaVersion": 1,
                "command": operation,
                "actions": AUTH_ACTIONS,
                "options": allowed,
                "usage": usage,
                "result": "Shared command result; original identity/session receipt is data.receipt. --output writes the original receipt without an envelope.",
                "effects": "login establishes the selected local session; logout removes it locally. Read actions do not grant business permissions.",
                "context": "status is a local observation; whoami and identity-receipt verify online. Credentials never enter results, templates or next actions.",
                "recovery": "Inspect current status after an interrupted login/logout; never replay a failed business write automatically.",
            });
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&help_manifest).unwrap())
                } else {
                    format!(
                        "{usage}\n\nResults include context, nextActions and a Markdown reply template. --output <file> writes the original receipt; --force replaces only a separate local artifact.\n"
                    )
                },
                stderr: String::new(),
            });
        }
        let act = action.unwrap();
        if parsed.flags.contains("force")
            && !parsed.singles.contains_key("output")
            && act != "login"
        {
            return Err(AppError::input(
                "OUTPUT_REQUIRED",
                "--force requires --output.",
            ));
        }

        let now = SystemTime::now();
        let service_outcome: Result<(u8, Value), AppError> =
            (|| -> Result<(u8, Value), AppError> {
                match act {
                    "status" => {
                        let runtime = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
                        let receipt = inspect_auth_status(&runtime, now);
                        let code = if receipt["status"].as_str() == Some("ready") {
                            0
                        } else {
                            1
                        };
                        Ok((code, receipt))
                    }
                    "logout" => {
                        let runtime = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
                        Ok((0, run_auth_logout(&runtime)?))
                    }
                    "whoami" => {
                        let timeout_ms = parse_timeout_arg(
                            parsed.singles.get("timeout-ms"),
                            DEFAULT_TIMEOUT_MS,
                            AUTH_IDENTITY_MAX_TIMEOUT_MS,
                        )?;
                        Ok((
                            0,
                            run_auth_identity_receipt(ctx, None, None, timeout_ms, now)?,
                        ))
                    }
                    "identity-receipt" => {
                        let timeout_ms = parse_timeout_arg(
                            parsed.singles.get("timeout-ms"),
                            DEFAULT_TIMEOUT_MS,
                            AUTH_IDENTITY_MAX_TIMEOUT_MS,
                        )?;
                        Ok((
                            0,
                            run_auth_identity_receipt(
                                ctx,
                                parsed
                                    .singles
                                    .get("expected-project-ref")
                                    .map(String::as_str),
                                parsed.singles.get("expected-user-id").map(String::as_str),
                                timeout_ms,
                                now,
                            )?,
                        ))
                    }
                    "doctor-auth" => {
                        let timeout_ms = parse_timeout_arg(
                            parsed.singles.get("timeout-ms"),
                            DEFAULT_TIMEOUT_MS,
                            AUTH_IDENTITY_MAX_TIMEOUT_MS,
                        )?;
                        let loopback = select_loopback_auth_diagnostic(ctx.env, ctx.cwd)?;
                        let local = if let Some(ref lb) = loopback {
                            inspect_auth_status(&lb.runtime, now)
                        } else {
                            let rt = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
                            inspect_auth_status(&rt, now)
                        };
                        if local["status"].as_str() != Some("ready") {
                            let receipt = if loopback.is_some() {
                                json!({
                                    "schemaVersion": "tiangong.cli-loopback-auth-doctor.v1",
                                    "scope": "explicit-loopback",
                                    "status": "login-required",
                                    "local": local,
                                    "live": Value::Null,
                                })
                            } else {
                                json!({
                                    "schemaVersion": "tiangong.cli-auth-doctor.v1",
                                    "status": "login-required",
                                    "local": local,
                                    "live": Value::Null,
                                })
                            };
                            Ok((1, receipt))
                        } else if let Some(ref lb) = loopback {
                            let live = run_loopback_auth_diagnostic(
                                lb,
                                ctx.offline,
                                ctx.http_transport,
                                timeout_ms,
                                now,
                            )?;
                            Ok((
                                0,
                                json!({
                                    "schemaVersion": "tiangong.cli-loopback-auth-doctor.v1",
                                    "scope": "explicit-loopback",
                                    "status": "passed",
                                    "local": local,
                                    "live": live,
                                }),
                            ))
                        } else {
                            let live = run_auth_identity_receipt(ctx, None, None, timeout_ms, now)?;
                            Ok((
                                0,
                                json!({
                                    "schemaVersion": "tiangong.cli-auth-doctor.v1",
                                    "status": "passed",
                                    "local": local,
                                    "live": live,
                                }),
                            ))
                        }
                    }
                    _ => {
                        let timeout_ms = parse_timeout_arg(
                            parsed.singles.get("timeout-ms"),
                            180_000,
                            OAUTH_LOGIN_TIMEOUT_MAX_MS,
                        )?;
                        let runtime = require_supabase_rest_runtime(ctx.env, ctx.cwd)?;
                        let prompt =
                            parsed.flags.contains("prompt-login") || parsed.flags.contains("force");
                        Ok((
                            0,
                            run_auth_login(
                                &runtime,
                                ctx,
                                parsed.singles.get("expect-email").map(String::as_str),
                                parsed.singles.get("expect-user-id").map(String::as_str),
                                prompt,
                                timeout_ms,
                                now,
                            )?,
                        ))
                    }
                }
            })();

        let (service_exit, payload) = match service_outcome {
            Ok((code, val)) => (code, val),
            Err(err) => (
                err.exit_code.unwrap_or(1),
                json!({ "error": { "code": err.code, "message": err.message } }),
            ),
        };

        value.data = json!({ "receipt": payload.clone() });
        let live = payload
            .get("live")
            .filter(|v| v.is_object())
            .unwrap_or(&payload);
        let project = live.get("project").and_then(Value::as_object);
        let identity = live.get("identity").and_then(Value::as_object);
        let configured_origin = read_effective_api_base_url(ctx.env)
            .and_then(|raw| Url::parse(&raw).ok())
            .map(|u| u.origin().ascii_serialization());
        let local_only =
            act == "status" || (act == "doctor-auth" && payload.get("live") == Some(&Value::Null));
        let actor_id = if local_only {
            None
        } else {
            identity
                .and_then(|i| i.get("user_id").and_then(Value::as_str))
                .or_else(|| identity.and_then(|i| i.get("userId").and_then(Value::as_str)))
                .or_else(|| {
                    (live.get("onlineVerified") == Some(&Value::Bool(true)))
                        .then(|| live.get("actorId").and_then(Value::as_str))
                        .flatten()
                })
                .map(ToString::to_string)
        };
        let email_redacted = identity
            .and_then(|i| i.get("emailRedacted").and_then(Value::as_str))
            .filter(|s| !s.is_empty());

        let env_val = project
            .and_then(|p| p.get("project_base_url"))
            .or_else(|| payload.get("projectBaseUrl"))
            .or_else(|| live.get("origin"))
            .cloned()
            .unwrap_or_else(|| configured_origin.map(Value::String).unwrap_or(Value::Null));
        let mut eff = Map::new();
        eff.insert("action".to_string(), json!(act));
        if let Some(v) = parsed.singles.get("expected-project-ref") {
            eff.insert("expectedProjectRef".to_string(), json!(v));
        }
        if let Some(v) = parsed.singles.get("expected-user-id") {
            eff.insert("expectedUserId".to_string(), json!(v));
        }
        if let Some(v) = parsed.singles.get("expect-email") {
            eff.insert("expectEmailRedacted".to_string(), json!(redact_email(v)));
        }
        if let Some(v) = parsed.singles.get("expect-user-id") {
            eff.insert("expectUserId".to_string(), json!(v));
        }
        if parsed.flags.contains("prompt-login")
            || (act == "login" && parsed.flags.contains("force"))
        {
            eff.insert("promptLogin".to_string(), json!(true));
        }
        let obs_source = if local_only {
            "local_session"
        } else if act == "logout" {
            "local_session_change"
        } else if act == "login" {
            "oauth"
        } else {
            "online_auth"
        };
        let obs_time = live
            .get("captured_at_utc")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format_utc_iso8601(now));

        value.context = json!({
            "environment": env_val,
            "actor": if let Some(ref aid) = actor_id {
                json!({ "id": aid, "source": "online" })
            } else {
                json!({ "status": "not_independently_verified" })
            },
            "effectiveInput": Value::Object(eff),
            "observation": {
                "source": obs_source,
                "time": obs_time,
            },
        });
        let mut not_checked = vec!["business_authorization"];
        if local_only {
            not_checked.push("online_identity");
        }
        value.completeness = json!({
            "scope": if local_only { "local_session" } else { "selected_identity_operation" },
            "notChecked": not_checked,
        });
        value.outcome = if service_exit != 0 {
            "identity_check_failed"
        } else if act == "logout" {
            if payload.get("removed") == Some(&Value::Bool(false)) {
                "local_session_absent"
            } else {
                "local_session_removed"
            }
        } else if act == "login" {
            "session_established"
        } else if act == "status" {
            "local_session_inspected"
        } else {
            "identity_verified"
        }
        .to_string();
        value.summary = if service_exit != 0 {
            "Identity operation did not succeed. Inspect the selected environment and authentication state.".to_string()
        } else if act == "status" {
            "Local session inspected; this is not online identity verification.".to_string()
        } else if act == "logout" {
            if payload.get("removed") == Some(&Value::Bool(false)) {
                "Selected local session was already absent; remote authorization was not revoked."
                    .to_string()
            } else {
                "Selected local session removed; remote authorization was not revoked.".to_string()
            }
        } else if act == "login" {
            format_login_summary(email_redacted)
        } else {
            "Selected identity operation completed; business authorization remains service-owned."
                .to_string()
        };

        if service_exit != 0 {
            value.status = "failed".to_string();
            let raw_code = payload
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .filter(|c| is_valid_error_code(c))
                .unwrap_or("AUTH_CHECK_FAILED");
            if payload.get("error").is_some() {
                value.data = json!({ "receipt": { "error": { "code": raw_code } } });
            }
            let category = command_error_category(raw_code).unwrap_or(if service_exit == 2 {
                CommandErrorCategory::Input
            } else {
                CommandErrorCategory::Authentication
            });
            value.error = Some(CommandErrorBody {
                category,
                code: raw_code.to_string(),
                message: value.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            value.summary = format!("{} ({raw_code})", value.summary);
        }

        value.next_actions = vec![if service_exit != 0 {
            NextAction {
                description: "Inspect authentication in the selected environment.".to_string(),
                command: "tiangong-lca auth doctor-auth --json".to_string(),
            }
        } else if act == "logout" {
            NextAction {
                description: "Inspect the selected local session state.".to_string(),
                command: "tiangong-lca auth status --json".to_string(),
            }
        } else if matches!(act, "login" | "status") {
            NextAction {
                description: "Verify the current identity online before a business operation."
                    .to_string(),
                command: "tiangong-lca auth whoami --json".to_string(),
            }
        } else {
            NextAction {
                description:
                    "Use the observed identity with an explicitly selected business operation."
                        .to_string(),
                command: String::new(),
            }
        }];

        if let Some(out_file) = parsed.singles.get("output") {
            match write_command_output(
                ctx.cwd,
                out_file,
                &value.data["receipt"],
                parsed.flags.contains("force"),
            ) {
                Ok(art) => value.artifacts.push(art),
                Err(_) => {
                    if value.status == "completed" {
                        value.status = "partial".to_string();
                    }
                    value.warnings.push(WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message: "Identity result preserved; artifact could not be written. Do not repeat login/logout to repair a file.".to_string(),
                    });
                }
            }
        }

        let tpl = if value.status == "failed" {
            "command-failed"
        } else if value.status == "partial" {
            "partial-result"
        } else if matches!(act, "login" | "logout") {
            "operation-completed"
        } else {
            "query-result"
        };
        attach_reply_template(&mut value, tpl, ctx.package_root);
        let exit_code = if value.status == "completed" {
            0
        } else if service_exit != 0 {
            service_exit
        } else {
            1
        };
        Ok(render_result(&value, json_flag, exit_code))
    })();

    match run {
        Ok(res) => res,
        Err(err) => {
            let failure = command_failure(&err);
            value.status = "failed".to_string();
            value.outcome = "operation_failed".to_string();
            value.summary = failure.message.clone();
            value.error = Some(CommandErrorBody {
                category: failure.category,
                code: failure.code,
                message: failure.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            if let Some(act) = action
                && !AUTH_ACTIONS.contains(&act)
            {
                for cand in suggest_commands(act, AUTH_ACTIONS, 3) {
                    value.next_actions.push(NextAction {
                        description: format!("Did you mean '{cand}'?"),
                        command: format!("tiangong-lca auth {cand} --help --json"),
                    });
                }
            }
            value.next_actions.push(NextAction {
                description: "Inspect the authentication contract.".to_string(),
                command: "tiangong-lca auth --help --json".to_string(),
            });
            attach_reply_template(&mut value, "command-failed", ctx.package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::{RawHttpResponse, fingerprint_secret};
    use std::cell::RefCell;
    use std::net::TcpStream;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-auth-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(dir.join("assets/reply-templates")).unwrap();
        for tpl in [
            "query-result",
            "operation-completed",
            "command-failed",
            "partial-result",
            "conflict-result",
        ] {
            fs::write(dir.join(format!("assets/reply-templates/{tpl}.md")), "tpl").unwrap();
        }
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn jwt(sub: &str, client_id: Option<&str>) -> String {
        let mut payload = Map::new();
        payload.insert("sub".to_string(), json!(sub));
        if let Some(cid) = client_id {
            payload.insert("client_id".to_string(), json!(cid));
        }
        let body = base64url_encode(serde_json::to_string(&payload).unwrap().as_bytes());
        format!("hdr.{body}.sig")
    }

    struct StubHttp(RefCell<Vec<Result<RawHttpResponse, AppError>>>);
    impl HttpTransport for StubHttp {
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

    struct CallbackBrowser {
        mode: &'static str,
    }
    impl BrowserOpener for CallbackBrowser {
        fn open(
            &self,
            authorization_url: &str,
            _env: &BTreeMap<String, String>,
        ) -> Result<(), AppError> {
            if self.mode == "fail" {
                return Err(AppError::cli("OAUTH_BROWSER_OPEN_FAILED", "nope", 1));
            }
            if self.mode == "noop" {
                return Ok(());
            }
            let parsed = Url::parse(authorization_url).unwrap();
            let mut redirect_uri = String::new();
            let mut state = String::new();
            for (k, v) in parsed.query_pairs() {
                if k == "redirect_uri" {
                    redirect_uri = v.into_owned();
                } else if k == "state" {
                    state = v.into_owned();
                }
            }
            let redir = Url::parse(&redirect_uri).unwrap();
            let port = redir.port().unwrap();
            let mode = self.mode;
            thread::spawn(move || {
                // First hit empty connect + malformed target + 404 path so server exercises all continue branches.
                let _ = TcpStream::connect(("127.0.0.1", port));
                let mut s0 = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let _ = s0.write_all(b"GET ://bad HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
                let mut s1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let _ = s1.write_all(
                    b"GET /wrong HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Language: zh-CN,en;q=0.8\r\n\r\n",
                );
                let query = match mode {
                    "bad_state" => format!("code=auth-code-123&state={}", "x".repeat(40)),
                    "denied" => format!("error=access_denied&error=ignored&state={state}"),
                    "denied_unsafe" => format!("error=BAD!ERR&state={state}"),
                    "no_code" => format!("state={state}"),
                    _ => format!("code=auth-code-123&state={state}"),
                };
                let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let req = format!(
                    "GET /oauth/callback?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Language: en-US;q=0.9,de-DE;q=0.5\r\n\r\n"
                );
                let _ = s2.write_all(req.as_bytes());
            });
            Ok(())
        }
    }

    fn json_ok(body: Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status: 200,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: body.to_string().into_bytes(),
        })
    }

    fn pick_free_port() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }

    #[test]
    fn auth_help_status_logout_receipt_loopback_and_login_cover_contract() {
        let dir = temp_dir("all");
        let sess_path = dir.join("session.json");
        let client_id = "11111111-2222-4333-8444-555555555555";
        let actor_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

        // Helper functions edge cases.
        assert_eq!(resolve_callback_locale(None), "en-US");
        assert_eq!(
            resolve_callback_locale(Some("fr-FR;q=0.8,de-DE;q=0.9")),
            "de-DE"
        );
        assert_eq!(
            resolve_callback_locale(Some("zh-CN;q=bad,fr;q=0.5")),
            "fr-FR"
        );
        assert_eq!(resolve_callback_locale(Some("es-ES")), "en-US");
        for loc in ["zh-CN", "en-US"] {
            for kind in [
                "complete",
                "denied",
                "state_mismatch",
                "code_missing",
                "not_found",
            ] {
                assert!(render_callback_html(kind, loc).contains("<!doctype html>"));
            }
        }
        assert!(!safe_state_equal("abc", "abcd"));
        assert!(!safe_state_equal("abcd", "abce"));
        assert!(safe_state_equal("abcd", "abcd"));
        assert!(canonical_project_identity("https://demo123.supabase.co").is_some());
        assert!(canonical_project_identity(" https://demo123.supabase.co").is_none());
        assert!(canonical_project_identity("http://127.0.0.1:54321").is_none());
        assert!(canonical_project_identity("https://a.b.supabase.co").is_none());
        assert!(require_oauth_project_origin("not-a-url").is_err());
        assert!(require_oauth_project_origin("http://example.com").is_err());
        assert!(require_oauth_project_origin("https://example.com/extra").is_err());
        assert!(validate_jwt_client_binding("bad", actor_id, None).is_err());
        assert!(
            validate_jwt_client_binding(&format!("a.{}.c", base64url_encode(b"{")), actor_id, None)
                .is_err()
        );
        assert!(
            validate_jwt_client_binding(
                &format!("a.{}.c", base64url_encode(b"[]")),
                actor_id,
                None
            )
            .is_err()
        );
        assert!(validate_jwt_client_binding(&jwt("other", None), actor_id, None).is_err());
        assert!(
            validate_jwt_client_binding(&jwt(actor_id, Some("bad!id")), actor_id, None).is_err()
        );
        assert!(
            validate_jwt_client_binding(&jwt(actor_id, Some("other")), actor_id, Some(client_id))
                .is_err()
        );

        let run_auth = |args: &[&str],
                        env: &BTreeMap<String, String>,
                        offline: bool,
                        http: &dyn HttpTransport,
                        browser: &dyn BrowserOpener| {
            let mut sink = Vec::new();
            let mut ctx = AuthCommandContext {
                cwd: &dir,
                env,
                offline,
                package_root: Some(&dir),
                http_transport: http,
                browser_opener: browser,
                stderr_sink: &mut sink,
            };
            run_auth_command(&s(args), &mut ctx)
        };

        let empty_http = StubHttp(RefCell::new(vec![]));
        let noop_browser = CallbackBrowser { mode: "noop" };
        let prod_env = BTreeMap::from([(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            sess_path.to_string_lossy().into_owned(),
        )]);

        // Help & invalid args / unsupported action.
        assert_eq!(
            run_auth(&[], &prod_env, false, &empty_http, &noop_browser).exit_code,
            0
        );
        assert_eq!(
            run_auth(
                &["--help", "--json"],
                &prod_env,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        for act in AUTH_ACTIONS {
            assert_eq!(
                run_auth(
                    &[act, "--help"],
                    &prod_env,
                    false,
                    &empty_http,
                    &noop_browser
                )
                .exit_code,
                0
            );
        }
        assert_eq!(
            run_auth(
                &["logn", "--json"],
                &prod_env,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["status", "--bad", "--json"],
                &prod_env,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["status", "--force", "--json"],
                &prod_env,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );

        // Status missing, logout absent, doctor-auth login-required.
        let st_miss = run_auth(
            &["status", "--json"],
            &prod_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(st_miss.exit_code, 1);
        assert_eq!(
            serde_json::from_str::<Value>(&st_miss.stdout).unwrap()["data"]["receipt"]["status"],
            json!("login-required")
        );
        let lo_abs = run_auth(
            &["logout", "--json"],
            &prod_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(lo_abs.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&lo_abs.stdout).unwrap()["outcome"],
            json!("local_session_absent")
        );
        let doc_miss = run_auth(
            &["doctor-auth", "--json"],
            &prod_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(doc_miss.exit_code, 1);
        assert_eq!(
            serde_json::from_str::<Value>(&doc_miss.stdout).unwrap()["data"]["receipt"]["status"],
            json!("login-required")
        );

        // Write a fresh session for https://demo.supabase.co and test status, whoami, identity-receipt, doctor-auth, output, logout.
        let supa_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://demo.supabase.co/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_demo".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                client_id.to_string(),
            ),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                sess_path.to_string_lossy().into_owned(),
            ),
        ]);
        let future = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 3600;
        let rec = CachedSession {
            supabase_url: "https://demo.supabase.co".to_string(),
            publishable_key_fingerprint: fingerprint_secret("pk_demo"),
            auth_binding_fingerprint: fingerprint_secret(&format!("oauth-client:{client_id}")),
            user_email: "alice@example.com".to_string(),
            access_token: "tok-1".to_string(),
            refresh_token: "ref-1".to_string(),
            expires_at: Some(future),
            granted_scopes: vec!["email".to_string(), "openid".to_string()],
            updated_at_utc: format_utc_iso8601(SystemTime::now()),
        };
        write_cached_session(&sess_path, &rec).unwrap();

        let st_ok = run_auth(
            &["status", "--json"],
            &supa_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(st_ok.exit_code, 0);
        // Output file + conflict without --force.
        let out_receipt = dir.join("receipt.json");
        assert_eq!(
            run_auth(
                &[
                    "status",
                    "--output",
                    out_receipt.to_str().unwrap(),
                    "--json"
                ],
                &supa_env,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            0
        );
        let partial_out = run_auth(
            &[
                "status",
                "--output",
                out_receipt.to_str().unwrap(),
                "--json",
            ],
            &supa_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(partial_out.exit_code, 1);

        // whoami + identity-receipt (intent-bound & partial & 401 refresh retry & mismatches & invalid expectations & offline).
        let live_http = StubHttp(RefCell::new(vec![
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            // 401 retry -> refresh token + userinfo + retry /auth/v1/user
            Ok(RawHttpResponse {
                status: 401,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
            json_ok(json!({"access_token": "tok-2", "token_type": "bearer", "expires_in": 3600})),
            json_ok(json!({"sub": actor_id, "email": "alice@example.com"})),
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            // doctor-auth live
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            // email mismatch
            json_ok(json!({"id": actor_id, "email": "other@example.com"})),
            // user_id mismatch
            json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
            // 500 non-401/403
            Ok(RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
        ]));
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_env,
                false,
                &live_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        let ir_full = run_auth(
            &[
                "identity-receipt",
                "--expected-project-ref",
                "demo",
                "--expected-user-id",
                actor_id,
                "--json",
            ],
            &supa_env,
            false,
            &live_http,
            &noop_browser,
        );
        assert_eq!(ir_full.exit_code, 0, "{}", ir_full.stdout);
        assert_eq!(
            serde_json::from_str::<Value>(&ir_full.stdout).unwrap()["data"]["receipt"]["assertions"]
                ["mode"],
            json!("intent-bound")
        );
        assert_eq!(
            run_auth(
                &[
                    "identity-receipt",
                    "--expected-project-ref",
                    "demo",
                    "--json"
                ],
                &supa_env,
                false,
                &live_http,
                &noop_browser,
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_env,
                false,
                &live_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_auth(
                &["doctor-auth", "--json"],
                &supa_env,
                false,
                &live_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_env,
                false,
                &live_http,
                &noop_browser
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &[
                    "identity-receipt",
                    "--expected-user-id",
                    "00000000-0000-4000-8000-000000000000",
                    "--json"
                ],
                &supa_env,
                false,
                &live_http,
                &noop_browser,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_env,
                false,
                &live_http,
                &noop_browser
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_env,
                true,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            69
        );
        // Invalid expectations & timeout & project mismatch.
        assert_eq!(
            run_auth(
                &["identity-receipt", "--expected-project-ref", " ", "--json"],
                &supa_env,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["identity-receipt", "--expected-user-id", "bad", "--json"],
                &supa_env,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &[
                    "identity-receipt",
                    "--expected-project-ref",
                    "other",
                    "--json"
                ],
                &supa_env,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["whoami", "--timeout-ms", "0", "--json"],
                &supa_env,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            2
        );

        // Logout removes session.
        let lo_ok = run_auth(
            &["logout", "--json"],
            &supa_env,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(lo_ok.exit_code, 0);
        assert!(!sess_path.exists());

        // Loopback doctor-auth (oauth login-required, access-token live pass, oauth live pass, error branches).
        let lb_port = pick_free_port();
        let lb_cb = format!("http://127.0.0.1:{lb_port}/oauth/callback");
        let lb_env_oauth = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:56431".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_lb".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                client_id.to_string(),
            ),
            ("TIANGONG_LCA_OAUTH_REDIRECT_URI".to_string(), lb_cb.clone()),
            (
                "TIANGONG_LCA_SESSION_FILE".to_string(),
                sess_path.to_string_lossy().into_owned(),
            ),
        ]);
        let lb_missing = run_auth(
            &["doctor-auth", "--json"],
            &lb_env_oauth,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(lb_missing.exit_code, 1);
        assert_eq!(
            serde_json::from_str::<Value>(&lb_missing.stdout).unwrap()["data"]["receipt"]["schemaVersion"],
            json!("tiangong.cli-loopback-auth-doctor.v1")
        );
        let mut lb_no_cb = lb_env_oauth.clone();
        lb_no_cb.remove("TIANGONG_LCA_OAUTH_REDIRECT_URI");
        assert_eq!(
            run_auth(
                &["doctor-auth", "--json"],
                &lb_no_cb,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            1
        );
        let mut lb_bad_url = lb_env_oauth.clone();
        lb_bad_url.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://127.0.0.1:56431/foreign".to_string(),
        );
        assert_eq!(
            run_auth(
                &["doctor-auth", "--json"],
                &lb_bad_url,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &lb_env_oauth,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );

        let lb_env_tok = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:56431".to_string(),
            ),
            (
                "TIANGONG_LCA_AUTH_MODE".to_string(),
                "access-token".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk_lb".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), jwt(actor_id, None)),
        ]);
        let lb_tok_http = StubHttp(RefCell::new(vec![
            json_ok(json!({"id": actor_id, "role": "authenticated", "email": "u@example.com"})),
            json_ok(json!({"id": actor_id, "role": "authenticated", "email": "u@example.com"})),
            Ok(RawHttpResponse {
                status: 401,
                headers: BTreeMap::new(),
                body: b"nope".to_vec(),
            }),
        ]));
        let lb_tok_ok = run_auth(
            &["doctor-auth", "--json"],
            &lb_env_tok,
            false,
            &lb_tok_http,
            &noop_browser,
        );
        assert_eq!(lb_tok_ok.exit_code, 0, "{}", lb_tok_ok.stdout);
        assert_eq!(
            run_auth(
                &["status", "--json"],
                &lb_env_tok,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_auth(
                &["logout", "--json"],
                &lb_env_tok,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            0
        );
        let lb_tok_fail = run_auth(
            &["doctor-auth", "--json"],
            &lb_env_tok,
            false,
            &lb_tok_http,
            &noop_browser,
        );
        assert_eq!(lb_tok_fail.exit_code, 1);

        // Full OAuth PKCE loopback login flow (success, mismatch, bad_state, denied, denied_unsafe, no_code, browser fail, timeout, disabled cache, access-token mode).
        let login_http = StubHttp(RefCell::new(vec![
            json_ok(json!({
                "access_token": jwt(actor_id, Some(client_id)),
                "refresh_token": "ref-new",
                "token_type": "bearer",
                "expires_in": 3600
            })),
            json_ok(json!({"sub": actor_id, "email": "alice@example.com"})),
            // mismatch test
            json_ok(json!({
                "access_token": jwt(actor_id, Some(client_id)),
                "refresh_token": "ref-new",
                "token_type": "bearer",
                "expires_in": 3600,
                "scope": "openid email"
            })),
            json_ok(json!({"sub": actor_id, "email": "bob@example.com"})),
        ]));
        let login_ok = run_auth(
            &[
                "login",
                "--expect-email",
                "alice@example.com",
                "--expect-user-id",
                actor_id,
                "--prompt-login",
                "--force",
                "--timeout-ms",
                "5000",
                "--json",
            ],
            &lb_env_oauth,
            false,
            &login_http,
            &CallbackBrowser { mode: "ok" },
        );
        assert_eq!(login_ok.exit_code, 0, "{}", login_ok.stdout);
        assert!(sess_path.is_file());

        let login_mismatch = run_auth(
            &[
                "login",
                "--expect-email",
                "alice@example.com",
                "--timeout-ms",
                "5000",
                "--json",
            ],
            &lb_env_oauth,
            false,
            &login_http,
            &CallbackBrowser { mode: "ok" },
        );
        assert_eq!(login_mismatch.exit_code, 1);

        for mode in ["bad_state", "denied", "denied_unsafe", "no_code", "fail"] {
            assert_eq!(
                run_auth(
                    &["login", "--timeout-ms", "5000", "--json"],
                    &lb_env_oauth,
                    false,
                    &empty_http,
                    &CallbackBrowser { mode },
                )
                .exit_code,
                1,
                "mode={mode}"
            );
        }
        assert_eq!(
            run_auth(
                &["login", "--timeout-ms", "30", "--json"],
                &lb_env_oauth,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["login", "--expect-email", "bad", "--json"],
                &lb_env_oauth,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["login", "--expect-user-id", "bad", "--json"],
                &lb_env_oauth,
                false,
                &empty_http,
                &noop_browser,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_auth(
                &["login", "--json"],
                &lb_env_tok,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );
        let mut lb_no_cache = lb_env_oauth.clone();
        lb_no_cache.insert(
            "TIANGONG_LCA_DISABLE_SESSION_CACHE".to_string(),
            "true".to_string(),
        );
        assert_eq!(
            run_auth(
                &["login", "--json"],
                &lb_no_cache,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );

        // Additional branch coverage for browser helpers, PKCE randomness, callback bind errors,
        // accept-language Q=/extra params, canonical_project_identity, status modes, receipt errors,
        // loopback errors, login token/userinfo/write/scope/email edge cases, and output failures.
        assert_eq!(
            format_login_summary(None),
            "Selected session established through the existing OAuth flow."
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let empty_bin = dir.join("empty-bin");
            fs::create_dir_all(&empty_bin).unwrap();
            let empty_path_env =
                BTreeMap::from([("PATH".to_string(), empty_bin.to_string_lossy().into_owned())]);
            assert_eq!(
                SystemBrowserOpener
                    .open("https://example.com", &empty_path_env)
                    .unwrap_err()
                    .code,
                "OAUTH_BROWSER_OPEN_FAILED"
            );
            let fake_bin = dir.join("fake-bin");
            fs::create_dir_all(&fake_bin).unwrap();
            for bin_name in ["open", "xdg-open"] {
                let p = fake_bin.join(bin_name);
                fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let fake_path_env =
                BTreeMap::from([("PATH".to_string(), fake_bin.to_string_lossy().into_owned())]);
            assert!(
                SystemBrowserOpener
                    .open("https://example.com", &fake_path_env)
                    .is_ok()
            );
        }
        assert_eq!(
            open_browser_for_os("freebsd", "https://a", &BTreeMap::new())
                .unwrap_err()
                .code,
            "OAUTH_BROWSER_UNSUPPORTED"
        );
        assert_eq!(
            browser_open_command("macos", "https://a").unwrap().0,
            "open"
        );
        assert_eq!(
            browser_open_command("windows", "https://a").unwrap().0,
            "rundll32.exe"
        );
        assert_eq!(
            browser_open_command("linux", "https://a").unwrap().0,
            "xdg-open"
        );
        assert_eq!(
            browser_open_command("freebsd", "https://a")
                .unwrap_err()
                .code,
            "OAUTH_BROWSER_UNSUPPORTED"
        );
        let cur_env: BTreeMap<String, String> = std::env::vars().collect();
        assert_eq!(
            spawn_browser_command("__definitely_missing_browser_bin__", &[], &cur_env)
                .unwrap_err()
                .code,
            "OAUTH_BROWSER_OPEN_FAILED"
        );
        #[cfg(unix)]
        assert!(spawn_browser_command("true", &[], &cur_env).is_ok());
        assert_eq!(
            create_pkce_values_with(&mut |_| Err(())).unwrap_err().code,
            "OAUTH_RANDOMNESS_INVALID"
        );
        let mut sink_rng = Vec::new();
        let mut rng_ctx = AuthCommandContext {
            cwd: &dir,
            env: &lb_env_oauth,
            offline: false,
            package_root: None,
            http_transport: &empty_http,
            browser_opener: &noop_browser,
            stderr_sink: &mut sink_rng,
        };
        let lb_rt_for_rng = require_supabase_rest_runtime(&lb_env_oauth, &dir).unwrap();
        assert_eq!(
            run_auth_login_with(
                &lb_rt_for_rng,
                &mut rng_ctx,
                None,
                None,
                false,
                1000,
                SystemTime::now(),
                &mut |_| Err(()),
            )
            .unwrap_err()
            .code,
            "OAUTH_RANDOMNESS_INVALID"
        );
        let mut bad_origin_env = lb_env_oauth.clone();
        bad_origin_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://example.com/functions/v1".to_string(),
        );
        assert_eq!(
            run_auth(
                &["login", "--json"],
                &bad_origin_env,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            2
        );
        assert_eq!(
            build_oauth_authorization_url(
                "http://example.com",
                client_id,
                crate::supabase_http::DEFAULT_OAUTH_REDIRECT_URI,
                "chal",
                "state123456789012345678901234567890",
                false,
                None
            )
            .unwrap_err()
            .code,
            "OAUTH_PROJECT_URL_INVALID"
        );
        assert_eq!(
            resolve_callback_locale(Some("en-US;Q=0.5,fr-FR;foo=bar")),
            "fr-FR"
        );
        fn noop_cb() -> Result<(), AppError> {
            Ok(())
        }
        assert!(noop_cb().is_ok());
        assert_eq!(
            receive_oauth_loopback_callback("http://example.com/cb", "s", 10, &mut noop_cb)
                .unwrap_err()
                .code,
            "OAUTH_REDIRECT_URI_INVALID"
        );
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let occ_port = occupied.local_addr().unwrap().port();
        assert_eq!(
            receive_oauth_loopback_callback(
                &format!("http://127.0.0.1:{occ_port}/oauth/callback"),
                "s",
                10,
                &mut noop_cb
            )
            .unwrap_err()
            .code,
            "OAUTH_LOOPBACK_BIND_FAILED"
        );
        drop(occupied);

        assert!(canonical_project_identity("not a url").is_none());
        assert!(canonical_project_identity("data:text/plain,hi").is_none());
        assert_eq!(
            canonical_project_identity("https://ab-cd12.supabase.co")
                .unwrap()
                .1,
            "ab-cd12"
        );

        // inspect_auth_status: access_token, disabled cache, default session path, expired session.
        let tok_rt = require_supabase_rest_runtime(&lb_env_tok, &dir).unwrap();
        assert_eq!(cache_mode(&tok_rt), "disabled");
        assert_eq!(
            inspect_auth_status(&tok_rt, SystemTime::now())["sessionCache"],
            json!("memory-only")
        );
        let default_rt = require_supabase_rest_runtime(&BTreeMap::new(), &dir).unwrap();
        assert_eq!(cache_mode(&default_rt), "platform-default");
        let no_cache_rt = require_supabase_rest_runtime(&lb_no_cache, &dir).unwrap();
        assert_eq!(
            inspect_auth_status(&no_cache_rt, SystemTime::now())["sessionCache"],
            json!("disabled")
        );
        let expired_sess_path = dir.join("expired-sess.json");
        let mut exp_env = supa_env.clone();
        exp_env.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            expired_sess_path.to_string_lossy().into_owned(),
        );
        let exp_rt = require_supabase_rest_runtime(&exp_env, &dir).unwrap();
        let (pub_fp, bind_fp) = runtime_fingerprints(&exp_rt);
        write_cached_session(
            &expired_sess_path,
            &CachedSession {
                supabase_url: exp_rt.project_base_url.clone(),
                publishable_key_fingerprint: pub_fp,
                auth_binding_fingerprint: bind_fp,
                user_email: "alice@example.com".to_string(),
                access_token: "acc-old".to_string(),
                refresh_token: "ref-old".to_string(),
                expires_at: Some(1),
                granted_scopes: vec!["openid".to_string()],
                updated_at_utc: format_utc_iso8601(SystemTime::now()),
            },
        )
        .unwrap();
        assert_eq!(
            inspect_auth_status(&exp_rt, SystemTime::now())["sessionState"],
            json!("refresh-required")
        );

        // select_loopback_auth_diagnostic invalid URL / non-URL / missing env errors.
        let mut bad_url_env = lb_env_oauth.clone();
        bad_url_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "http://[bad".to_string(),
        );
        assert!(
            select_loopback_auth_diagnostic(&bad_url_env, &dir)
                .unwrap()
                .is_none()
        );
        let bad_mode_lb = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:54321/functions/v1".to_string(),
            ),
            ("TIANGONG_LCA_AUTH_MODE".to_string(), "invalid".to_string()),
        ]);
        assert_eq!(
            select_loopback_auth_diagnostic(&bad_mode_lb, &dir)
                .unwrap_err()
                .code,
            "SUPABASE_AUTH_MODE_INVALID"
        );
        assert_eq!(
            validate_jwt_client_binding("a.!!!.c", actor_id, None)
                .unwrap_err()
                .code,
            "STUDY_SESSION_BINDING_INVALID"
        );

        // Loopback doctor-auth offline + resolve session failure + invalid JWT client binding.
        let lb_ready = select_loopback_auth_diagnostic(&lb_env_oauth, &dir)
            .unwrap()
            .unwrap();
        assert_eq!(
            run_loopback_auth_diagnostic(&lb_ready, true, &empty_http, 1000, SystemTime::now())
                .unwrap_err()
                .code,
            "AUTH_LOOPBACK_DIAGNOSTIC_FAILED"
        );
        let mut lb_bad_tok_env = lb_env_tok.clone();
        lb_bad_tok_env.insert(
            "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
            jwt("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", Some("wrong-client")),
        );
        let lb_bad_tok = select_loopback_auth_diagnostic(&lb_bad_tok_env, &dir)
            .unwrap()
            .unwrap();
        assert_eq!(
            run_loopback_auth_diagnostic(
                &lb_bad_tok,
                false,
                &StubHttp(RefCell::new(vec![
                    json_ok(json!({"id": actor_id, "role": "authenticated", "email": "alice@example.com"})),
                    Err(AppError::cli("NET", "user-err", 1)),
                ])),
                1000,
                SystemTime::now(),
            )
            .unwrap_err()
            .code,
            "AUTH_LOOPBACK_DIAGNOSTIC_FAILED"
        );
        assert_eq!(
            run_loopback_auth_diagnostic(
                &lb_bad_tok,
                false,
                &StubHttp(RefCell::new(vec![
                    json_ok(json!({"id": actor_id, "role": "authenticated", "email": "alice@example.com"})),
                    json_ok(json!({"id": actor_id, "email": "alice@example.com"})),
                ])),
                1000,
                SystemTime::now(),
            )
            .unwrap_err()
            .code,
            "AUTH_LOOPBACK_DIAGNOSTIC_FAILED"
        );
        let mut lb_missing_sess = lb_env_oauth.clone();
        lb_missing_sess.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            dir.join("none.json").to_string_lossy().into_owned(),
        );
        let lb_no_sess = select_loopback_auth_diagnostic(&lb_missing_sess, &dir)
            .unwrap()
            .unwrap();
        assert_eq!(
            run_loopback_auth_diagnostic(&lb_no_sess, false, &empty_http, 1000, SystemTime::now())
                .unwrap_err()
                .code,
            "AUTH_LOOPBACK_DIAGNOSTIC_FAILED"
        );

        // Identity receipt: missing runtime, missing session, 401 + failed refresh, 401 + refresh + 500 user.
        let bad_auth_env =
            BTreeMap::from([("TIANGONG_LCA_AUTH_MODE".to_string(), "bogus".to_string())]);
        for cmd in [
            vec!["status", "--json"],
            vec!["logout", "--json"],
            vec!["whoami", "--json"],
            vec!["identity-receipt", "--timeout-ms", "0", "--json"],
            vec!["doctor-auth", "--timeout-ms", "0", "--json"],
            vec!["doctor-auth", "--json"],
            vec!["login", "--timeout-ms", "0", "--json"],
            vec!["login", "--json"],
        ] {
            assert!(
                run_auth(&cmd, &bad_auth_env, false, &empty_http, &noop_browser).exit_code >= 1,
                "cmd={cmd:?}"
            );
        }
        // Failed status + existing output file keeps status="failed" and adds OUTPUT_UNAVAILABLE warning.
        let failed_out = run_auth(
            &[
                "status",
                "--output",
                out_receipt.to_str().unwrap(),
                "--json",
            ],
            &lb_missing_sess,
            false,
            &empty_http,
            &noop_browser,
        );
        assert_eq!(failed_out.exit_code, 1);
        let mut supa_no_sess = supa_env.clone();
        supa_no_sess.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            dir.join("missing-supa.json").to_string_lossy().into_owned(),
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_no_sess,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["doctor-auth", "--json"],
                &exp_env,
                false,
                &StubHttp(RefCell::new(vec![Err(AppError::cli("NET", "net", 1))])),
                &noop_browser,
            )
            .exit_code,
            1
        );
        // 401 -> failed refresh, and 401 -> ok refresh -> failed 2nd /auth/v1/user.
        let mut supa_fresh_env = supa_env.clone();
        let supa_fresh_path = dir.join("supa-fresh.json");
        supa_fresh_env.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            supa_fresh_path.to_string_lossy().into_owned(),
        );
        let sf_rt = require_supabase_rest_runtime(&supa_fresh_env, &dir).unwrap();
        let (sf_pub, sf_bind) = runtime_fingerprints(&sf_rt);
        let sf_exp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 3600;
        write_cached_session(
            &supa_fresh_path,
            &CachedSession {
                supabase_url: sf_rt.project_base_url.clone(),
                publishable_key_fingerprint: sf_pub,
                auth_binding_fingerprint: sf_bind,
                user_email: "alice@example.com".to_string(),
                access_token: "acc-sf".to_string(),
                refresh_token: "ref-sf".to_string(),
                expires_at: Some(sf_exp),
                granted_scopes: vec!["openid".to_string()],
                updated_at_utc: format_utc_iso8601(SystemTime::now()),
            },
        )
        .unwrap();
        let retry_fail_http = StubHttp(RefCell::new(vec![
            Ok(RawHttpResponse {
                status: 401,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
            Err(AppError::cli("NET", "net", 1)),
            Ok(RawHttpResponse {
                status: 401,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
            json_ok(json!({"access_token": "tok-sf2", "token_type": "bearer", "expires_in": 3600})),
            json_ok(json!({"sub": actor_id, "email": "alice@example.com"})),
            Ok(RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
        ]));
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_fresh_env,
                false,
                &retry_fail_http,
                &noop_browser
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_auth(
                &["whoami", "--json"],
                &supa_fresh_env,
                false,
                &retry_fail_http,
                &noop_browser
            )
            .exit_code,
            1
        );

        // Login edge cases: offline, token net err, bad token json, bad token set, userinfo fail,
        // non-empty scope + write_cached_session error, logout lock error.
        assert_eq!(
            run_auth(
                &["login", "--json"],
                &lb_env_oauth,
                true,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            69
        );
        let login_err_http = StubHttp(RefCell::new(vec![
            Err(AppError::cli("NET", "net", 1)),
            Ok(RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: b"{}".to_vec(),
            }),
            json_ok(json!("not-obj")),
            json_ok(json!({"access_token": "only"})),
            json_ok(json!({
                "access_token": jwt(actor_id, Some(client_id)),
                "refresh_token": "ref-new",
                "token_type": "bearer",
                "expires_in": 3600,
                "scope": "openid email"
            })),
            Err(AppError::cli("NET", "userinfo failed", 1)),
            // Valid login with explicit scope and write success
            json_ok(json!({
                "access_token": jwt(actor_id, Some(client_id)),
                "refresh_token": "ref-scoped",
                "token_type": "bearer",
                "expires_in": 3600,
                "scope": "openid email"
            })),
            json_ok(json!({"sub": actor_id, "email": "alice@example.com"})),
        ]));
        for _ in 0..5 {
            assert_eq!(
                run_auth(
                    &["login", "--timeout-ms", "5000", "--json"],
                    &lb_env_oauth,
                    false,
                    &login_err_http,
                    &CallbackBrowser { mode: "ok" },
                )
                .exit_code,
                1
            );
        }
        assert_eq!(
            run_auth(
                &["login", "--timeout-ms", "5000", "--json"],
                &lb_env_oauth,
                false,
                &login_err_http,
                &CallbackBrowser { mode: "ok" },
            )
            .exit_code,
            0
        );
        // Login write_cached_session failure (session file path is a directory).
        let dir_as_sess = dir.join("dir-as-session");
        fs::create_dir_all(&dir_as_sess).unwrap();
        let mut lb_dir_sess = lb_env_oauth.clone();
        lb_dir_sess.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            dir_as_sess.to_string_lossy().into_owned(),
        );
        let write_fail_http = StubHttp(RefCell::new(vec![
            json_ok(json!({
                "access_token": jwt(actor_id, Some(client_id)),
                "refresh_token": "ref-w",
                "token_type": "bearer",
                "expires_in": 3600
            })),
            json_ok(json!({"sub": actor_id, "email": "alice@example.com"})),
        ]));
        assert_eq!(
            run_auth(
                &["login", "--timeout-ms", "5000", "--json"],
                &lb_dir_sess,
                false,
                &write_fail_http,
                &CallbackBrowser { mode: "ok" },
            )
            .exit_code,
            1
        );
        // Logout lock error (blocker file as parent dir).
        let blocker = dir.join("logout-blocker");
        fs::write(&blocker, "x").unwrap();
        let mut lb_bad_logout = lb_env_oauth.clone();
        lb_bad_logout.insert(
            "TIANGONG_LCA_SESSION_FILE".to_string(),
            blocker.join("sess.json").to_string_lossy().into_owned(),
        );
        assert_eq!(
            run_auth(
                &["logout", "--json"],
                &lb_bad_logout,
                false,
                &empty_http,
                &noop_browser
            )
            .exit_code,
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
