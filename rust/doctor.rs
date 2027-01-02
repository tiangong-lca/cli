use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use url::Url;

use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, WarningRecord,
    attach_reply_template, command_failure, format_utc_iso8601, parse_strict_options,
    render_result, write_command_output,
};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, assert_online, has_production_profile_mismatch,
    production_defaults, require_supabase_rest_runtime,
};
use crate::{CliResult, DotEnvStatus, NextAction};

pub struct DoctorCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub dotenv: &'a DotEnvStatus,
    pub offline: bool,
    pub package_root: Option<&'a Path>,
    pub os: &'a str,
    pub arch: &'a str,
    pub http_transport: &'a dyn HttpTransport,
}

struct EnvSpec {
    key: &'static str,
    required: bool,
    description: &'static str,
    default_value: Option<&'static str>,
}

const ENV_SPECS: &[EnvSpec] = &[
    EnvSpec {
        key: "TIANGONG_LCA_API_BASE_URL",
        required: true,
        description: "Main TianGong LCA API / Edge Functions base URL",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_REGION",
        required: false,
        description: "Target TianGong LCA API region",
        default_value: Some("us-east-1"),
    },
    EnvSpec {
        key: "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY",
        required: true,
        description: "Supabase publishable key used to bootstrap and refresh user sessions",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_SESSION_FILE",
        required: false,
        description: "Optional local path for the CLI session cache file",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_DISABLE_SESSION_CACHE",
        required: false,
        description: "Disable the persistent CLI session cache when set to true",
        default_value: Some("false"),
    },
    EnvSpec {
        key: "TIANGONG_LCA_FORCE_REAUTH",
        required: false,
        description: "Ignore cached sessions and force a fresh login when set to true",
        default_value: Some("false"),
    },
    EnvSpec {
        key: "TIANGONG_LCA_AUTH_MODE",
        required: false,
        description: "Optional explicit auth mode: oauth or access-token",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_OAUTH_CLIENT_ID",
        required: false,
        description: "Registered public Supabase OAuth client ID",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_OAUTH_REDIRECT_URI",
        required: false,
        description: "Exact registered CLI loopback OAuth redirect URI",
        default_value: None,
    },
    EnvSpec {
        key: "TIANGONG_LCA_ACCESS_TOKEN",
        required: false,
        description: "Explicit short-lived actor access token for headless execution",
        default_value: None,
    },
];

const PRODUCTION_DEFAULT_KEYS: &[&str] = &[
    "TIANGONG_LCA_API_BASE_URL",
    "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY",
    "TIANGONG_LCA_OAUTH_CLIENT_ID",
    "TIANGONG_LCA_OAUTH_REDIRECT_URI",
];

pub fn mask_secret(value: Option<&str>) -> Option<String> {
    let val = value?;
    if val.is_empty() {
        return Some(String::new());
    }
    let chars: Vec<char> = val.chars().collect();
    if chars.len() <= 8 {
        return Some(val.to_string());
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{head}...{tail}"))
}

fn resolve_env_spec(
    spec: &EnvSpec,
    env: &BTreeMap<String, String>,
    prod_defaults: &BTreeMap<&'static str, &'static str>,
) -> (&'static str, Option<String>) {
    if let Some(env_value) = env.get(spec.key)
        && !env_value.is_empty()
        && (!PRODUCTION_DEFAULT_KEYS.contains(&spec.key) || !env_value.trim().is_empty())
    {
        return ("env", Some(env_value.clone()));
    }
    if let Some(default_val) = spec
        .default_value
        .or_else(|| prod_defaults.get(spec.key).copied())
    {
        return ("default", Some(default_val.to_string()));
    }
    ("missing", None)
}

pub fn read_effective_api_base_url(env: &BTreeMap<String, String>) -> Option<String> {
    let prod = production_defaults(env);
    resolve_env_spec(&ENV_SPECS[0], env, &prod).1
}

pub struct DoctorReport {
    pub ok: bool,
    pub loaded_dot_env: bool,
    pub dot_env_path: String,
    pub dot_env_keys_loaded: usize,
    pub checks: Vec<DoctorCheck>,
}

pub struct DoctorCheck {
    pub key: &'static str,
    pub description: &'static str,
    pub required: bool,
    pub source: &'static str,
    pub present: bool,
    pub value_preview: Option<String>,
}

impl DoctorReport {
    pub fn to_json(&self) -> Value {
        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|c| {
                json!({
                    "key": c.key,
                    "description": c.description,
                    "required": c.required,
                    "source": c.source,
                    "present": c.present,
                    "valuePreview": c.value_preview,
                })
            })
            .collect();
        json!({
            "ok": self.ok,
            "loadedDotEnv": self.loaded_dot_env,
            "dotEnvPath": self.dot_env_path,
            "dotEnvKeysLoaded": self.dot_env_keys_loaded,
            "checks": checks,
        })
    }
}

pub fn build_doctor_report(env: &BTreeMap<String, String>, dotenv: &DotEnvStatus) -> DoctorReport {
    let prod = production_defaults(env);
    let mut checks = Vec::with_capacity(ENV_SPECS.len());
    for spec in ENV_SPECS {
        let (source, value) = resolve_env_spec(spec, env, &prod);
        let present = value.is_some();
        let value_preview = if spec.key == "TIANGONG_LCA_ACCESS_TOKEN" && present {
            Some("[redacted]".to_string())
        } else {
            mask_secret(value.as_deref())
        };
        checks.push(DoctorCheck {
            key: spec.key,
            description: spec.description,
            required: spec.required,
            source,
            present,
            value_preview,
        });
    }
    let has_auth_entry = checks.iter().any(|c| {
        matches!(
            c.key,
            "TIANGONG_LCA_OAUTH_CLIENT_ID" | "TIANGONG_LCA_ACCESS_TOKEN"
        ) && c.present
    });
    let ok = !has_production_profile_mismatch(env)
        && checks.iter().all(|c| !c.required || c.present)
        && has_auth_entry;
    DoctorReport {
        ok,
        loaded_dot_env: dotenv.loaded,
        dot_env_path: dotenv.path.to_string_lossy().into_owned(),
        dot_env_keys_loaded: dotenv.count,
        checks,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hash_regular_file_bytes(path: &Path, label: &str) -> Result<(Value, Vec<u8>), AppError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| AppError::cli("RUNTIME_FILE_INVALID", "Runtime file unavailable.", 69))?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 512 * 1024 * 1024 {
        return Err(AppError::cli(
            "RUNTIME_FILE_INVALID",
            "Runtime files must be bounded regular files.",
            69,
        ));
    }
    let bytes = fs::read(path)
        .map_err(|_| AppError::cli("RUNTIME_FILE_INVALID", "Runtime file unreadable.", 69))?;
    let fact = json!({
        "path": label,
        "bytes": bytes.len(),
        "sha256": sha256_hex(&bytes),
    });
    Ok((fact, bytes))
}

fn hash_regular_file(path: &Path, label: &str) -> Result<Value, AppError> {
    hash_regular_file_bytes(path, label).map(|(fact, _)| fact)
}

fn resolve_exe_display(exe: Option<PathBuf>, canonical_root: &Path) -> String {
    exe.and_then(|p| fs::canonicalize(p).ok())
        .map(crate::envelope::strip_windows_verbatim_prefix)
        .unwrap_or_else(|| canonical_root.join("tiangong-lca"))
        .to_string_lossy()
        .into_owned()
}

fn walk_runtime_dir(root: &Path, relative: &str, out: &mut Vec<Value>) -> Result<(), AppError> {
    let dir = root.join(relative);
    let meta = fs::symlink_metadata(&dir).map_err(|_| {
        AppError::cli(
            "RUNTIME_DIRECTORY_INVALID",
            "Runtime directory unavailable.",
            69,
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(AppError::cli(
            "RUNTIME_DIRECTORY_INVALID",
            "Runtime directories cannot be symlinks.",
            69,
        ));
    }
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|_| {
            AppError::cli(
                "RUNTIME_DIRECTORY_INVALID",
                "Runtime directory unreadable.",
                69,
            )
        })?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let item = format!("{relative}/{name}");
        let full = root.join(&item);
        if let Ok(child) = fs::symlink_metadata(&full)
            && child.is_dir()
            && !child.file_type().is_symlink()
        {
            walk_runtime_dir(root, &item, out)?;
        } else {
            out.push(hash_regular_file(&full, &item)?);
        }
    }
    Ok(())
}

pub fn runtime_platform_label(os: &str, arch: &str) -> Result<&'static str, AppError> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("darwin-arm64"),
        ("linux", "x86_64") => Ok("linux-x64"),
        ("linux", "aarch64") => Ok("linux-arm64"),
        ("windows", "x86_64") => Ok("win32-x64"),
        _ => Err(AppError::cli(
            "RUNTIME_PLATFORM_UNSUPPORTED",
            "Supported platforms are macOS arm64, Linux x64/arm64 and Windows x64.",
            69,
        )),
    }
}

pub fn inspect_cli_runtime(root: &Path, os: &str, arch: &str) -> Result<Value, AppError> {
    let platform = runtime_platform_label(os, arch)?;
    let canonical_root = fs::canonicalize(root)
        .map(crate::envelope::strip_windows_verbatim_prefix)
        .map_err(|_| AppError::cli("RUNTIME_LAYOUT_INVALID", "Invalid package root.", 69))?;
    let manifest_path = canonical_root.join("package.json");
    let standalone_bin_rel = if os == "windows" {
        "bin/tiangong-lca.exe"
    } else {
        "bin/tiangong-lca"
    };
    let standalone_bin_path = canonical_root.join(standalone_bin_rel);
    let (scope, version, manifest_sha256, mut files, walk_dirs): (
        &'static str,
        String,
        String,
        Vec<Value>,
        &[&str],
    ) = if manifest_path.exists() {
        let (manifest_fact, manifest_bytes) =
            hash_regular_file_bytes(&manifest_path, "package.json")?;
        let manifest_raw = String::from_utf8(manifest_bytes).map_err(|_| {
            AppError::cli(
                "RUNTIME_PACKAGE_INVALID",
                "Runtime package manifest is not valid JSON.",
                69,
            )
        })?;
        let manifest: Value = serde_json::from_str(&manifest_raw).map_err(|_| {
            AppError::cli(
                "RUNTIME_PACKAGE_INVALID",
                "Runtime package manifest is not valid JSON.",
                69,
            )
        })?;
        let version = manifest
            .get("version")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                AppError::cli(
                    "RUNTIME_PACKAGE_INVALID",
                    "Runtime package version is invalid.",
                    69,
                )
            })?
            .to_string();
        if manifest.get("name").and_then(Value::as_str) != Some("@tiangong-lca/cli") {
            return Err(AppError::cli(
                "RUNTIME_PACKAGE_INVALID",
                "Runtime package name is invalid.",
                69,
            ));
        }
        let sha = manifest_fact["sha256"].as_str().unwrap().to_string();
        (
            "cli-package",
            version,
            sha,
            vec![manifest_fact],
            &["bin", "dist/src", "assets"],
        )
    } else if fs::symlink_metadata(&standalone_bin_path).is_ok() {
        let bin_fact = hash_regular_file(&standalone_bin_path, standalone_bin_rel)?;
        let sha = bin_fact["sha256"].as_str().unwrap().to_string();
        (
            "cli-binary",
            env!("CARGO_PKG_VERSION").to_string(),
            sha,
            Vec::new(),
            &["bin", "assets"],
        )
    } else {
        return Err(AppError::cli(
            "RUNTIME_FILE_INVALID",
            "Runtime files must be bounded regular files.",
            69,
        ));
    };

    for &rel in walk_dirs {
        if rel == "dist/src"
            && let Ok(dist_meta) = fs::symlink_metadata(canonical_root.join("dist"))
            && (dist_meta.file_type().is_symlink() || !dist_meta.is_dir())
        {
            return Err(AppError::cli(
                "RUNTIME_DIRECTORY_INVALID",
                "Runtime directories cannot be symlinks.",
                69,
            ));
        }
        if canonical_root.join(rel).exists() {
            walk_runtime_dir(&canonical_root, rel, &mut files)?;
        }
    }
    files.sort_by(|a, b| {
        a["path"]
            .as_str()
            .unwrap_or("")
            .cmp(b["path"].as_str().unwrap_or(""))
    });
    let assets: Vec<Value> = files
        .iter()
        .filter(|f| {
            f["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("assets/tidas-schemas/"))
        })
        .cloned()
        .collect();
    if assets.is_empty() {
        return Err(AppError::cli(
            "RUNTIME_ASSETS_MISSING",
            "Installed runtime contains no TIDAS schema assets.",
            69,
        ));
    }
    let content_sha256 = sha256_hex(serde_json::to_string(&files).unwrap().as_bytes());
    let assets_sha256 = sha256_hex(serde_json::to_string(&assets).unwrap().as_bytes());
    let exe_display = resolve_exe_display(std::env::current_exe().ok(), &canonical_root);

    Ok(json!({
        "schema": "tiangong-lca.cli-runtime-descriptor.v1",
        "scope": scope,
        "package": {
            "name": "@tiangong-lca/cli",
            "version": version,
            "root": canonical_root.to_string_lossy(),
            "manifest_sha256": manifest_sha256,
        },
        "platform": platform,
        "node": {
            "version": "native-rust",
            "executable": exe_display,
            "bytes": 0,
            "sha256": "",
        },
        "command": {
            "executable": exe_display,
            "argv": [],
        },
        "assets": {
            "tidas_schema_root": canonical_root.join("assets").join("tidas-schemas").to_string_lossy(),
            "sha256": assets_sha256,
        },
        "files": files,
        "content_sha256": content_sha256,
    }))
}

fn render_doctor_text(report: &DoctorReport) -> String {
    let mut lines = vec![
        "TianGong CLI doctor".to_string(),
        format!(
            "  .env loaded: {}",
            if report.loaded_dot_env {
                format!("yes ({} keys)", report.dot_env_keys_loaded)
            } else {
                "no".to_string()
            }
        ),
        format!("  .env path:   {}", report.dot_env_path),
        String::new(),
    ];
    for check in &report.checks {
        let status = if check.present { "OK " } else { "MISS" };
        let req = if check.required { " [required]" } else { "" };
        lines.push(format!(
            "  [{status}] {} ({}){req}",
            check.key, check.source
        ));
    }
    if !report.ok {
        lines.push(String::new());
        lines.push("Missing required environment keys:".to_string());
        for check in &report.checks {
            if check.required && !check.present {
                lines.push(format!("  - {}", check.key));
            }
        }
    }
    format!("{}\n", lines.join("\n"))
}

pub fn run_doctor_command(args: &[String], ctx: &DoctorCommandContext<'_>) -> CliResult {
    let json_flag = args.iter().any(|a| a == "--json");
    let mut value = CommandResult::new("doctor");

    let run = (|| -> Result<CliResult, AppError> {
        let parsed = parse_strict_options(
            args,
            &["help", "json", "online", "timeout-ms", "output", "force"],
            &["help", "json", "online", "force"],
            &[],
            "Unknown, duplicated or malformed doctor option. Inspect --help.",
        )?;
        let help_manifest = json!({
            "schemaVersion": 1,
            "command": "doctor",
            "options": ["--online", "--timeout-ms 1..30000", "--output", "--force", "--json"],
            "defaults": { "online": false, "timeoutMs": 5000 },
            "effects": "Local inspection only by default. --online performs one bounded GET to the selected Supabase Auth health endpoint; no identity check, session refresh or business mutation.",
            "result": "Configuration, conflicts, installed runtime summary, explicit unperformed checks, nextActions and replyTemplate. --output writes complete diagnostic observations.",
            "next": "auth doctor-auth for account diagnosis; runtime describe for full installed file identity.",
        });
        if parsed.flags.contains("help") {
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&help_manifest).unwrap())
                } else {
                    "Usage:\n  tiangong-lca doctor [--json] [--online] [--timeout-ms <1..30000>] [--output <file>] [--force]\n\nInspect local configuration and installed runtime without network access.\n--online adds one selected Auth health GET; this does not verify identity or business permissions.\n--output saves complete observations. Use --json for context, nextActions and replyTemplate.\n".to_string()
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
        let online = parsed.flags.contains("online");
        let timeout_ms: u64 = match parsed.singles.get("timeout-ms") {
            None => 5_000,
            Some(raw) => {
                if !online {
                    return Err(AppError::input(
                        "TIMEOUT_INVALID",
                        "--timeout-ms requires --online and an integer from 1 to 30000.",
                    ));
                }
                let parsed_val = raw
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|&v| (1..=30_000).contains(&v));
                match parsed_val {
                    Some(v) => v,
                    None => {
                        return Err(AppError::input(
                            "TIMEOUT_INVALID",
                            "--timeout-ms requires --online and an integer from 1 to 30000.",
                        ));
                    }
                }
            }
        };

        let report = build_doctor_report(ctx.env, ctx.dotenv);
        let conflicts: Vec<&'static str> = if has_production_profile_mismatch(ctx.env) {
            vec!["production_profile_mismatch"]
        } else {
            Vec::new()
        };
        let target = read_effective_api_base_url(ctx.env);
        let env_origin = target
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
            .map(|u| u.origin().ascii_serialization());

        let mut data_map = Map::new();
        data_map.insert("configuration".to_string(), report.to_json());
        data_map.insert("conflicts".to_string(), json!(conflicts));

        let mut not_checked = vec![
            "online_identity",
            "business_permissions",
            "data_api",
            "edge_business_functions",
            "worker",
        ];
        if !online {
            not_checked.push("service_connections");
        }

        value.context = json!({
            "actor": { "status": "not_checked" },
            "effectiveInput": {
                "online": online,
                "timeoutMs": if online { json!(timeout_ms) } else { Value::Null },
            },
            "defaultedInputs": if online && !parsed.singles.contains_key("timeout-ms") {
                json!({ "timeoutMs": 5000 })
            } else {
                json!({})
            },
            "observation": {
                "source": "local_only",
                "time": format_utc_iso8601(SystemTime::now()),
            },
            "environment": env_origin,
        });

        let runtime_full = match ctx
            .package_root
            .map(|root| inspect_cli_runtime(root, ctx.os, ctx.arch))
        {
            Some(Ok(desc)) => {
                data_map.insert(
                    "runtime".to_string(),
                    json!({
                        "package": desc["package"],
                        "platform": desc["platform"],
                        "nodeVersion": desc["node"]["version"],
                        "contentDigest": desc["content_sha256"],
                        "assets": desc["assets"],
                    }),
                );
                Some(desc)
            }
            _ => {
                value.warnings.push(WarningRecord {
                    code: "RUNTIME_CHECK_FAILED".to_string(),
                    message: "Installed runtime inspection failed; use runtime describe for the original diagnostic.".to_string(),
                });
                value.status = "failed".to_string();
                None
            }
        };

        if !report.ok || !conflicts.is_empty() {
            value.status = "failed".to_string();
        }
        if online {
            if !report.ok || !conflicts.is_empty() {
                not_checked.push("service_connections");
            } else {
                value.data = Value::Object(data_map.clone());
                value.completeness = json!({
                    "scope": "local_configuration_runtime_and_auth_health",
                    "notChecked": not_checked,
                });
                value.context["observation"] = json!({
                    "source": "local_and_selected_health",
                    "time": format_utc_iso8601(SystemTime::now()),
                });
                assert_online(ctx.offline)?;
                let runtime_cfg = require_supabase_rest_runtime(ctx.env, ctx.cwd);
                let probe = match runtime_cfg {
                    Ok(rt) => {
                        let endpoint = format!("{}/auth/v1/health", rt.project_base_url);
                        match ctx.http_transport.request_raw(
                            "GET",
                            &endpoint,
                            &[("apikey".to_string(), rt.publishable_key)],
                            None,
                            HttpRequestOptions {
                                timeout_ms,
                                max_bytes: None,
                                allow_redirects: false,
                            },
                        ) {
                            Ok(resp) => Ok(json!({
                                "environment": rt.project_base_url,
                                "endpoint": endpoint,
                                "httpStatus": resp.status,
                                "passed": resp.status == 200,
                                "scope": "supabase_auth_health",
                            })),
                            Err(err) => Err(err),
                        }
                    }
                    Err(err) => Err(err),
                };
                match probe {
                    Ok(conn) => {
                        value.context["environment"] = conn["environment"].clone();
                        if conn["passed"].as_bool() != Some(true) {
                            value.status = "failed".to_string();
                        }
                        data_map.insert("connection".to_string(), conn);
                    }
                    Err(_) => {
                        value.status = "failed".to_string();
                        data_map.insert(
                            "connection".to_string(),
                            json!({
                                "passed": false,
                                "scope": "supabase_auth_health",
                                "reason": "connection_failed_or_timed_out",
                            }),
                        );
                    }
                }
            }
        }

        value.data = Value::Object(data_map);
        value.completeness = json!({
            "notChecked": not_checked,
            "scope": if online {
                "local_configuration_runtime_and_auth_health"
            } else {
                "local_configuration_and_cli_runtime"
            },
        });
        value.outcome = if value.status == "failed" {
            "diagnostics_failed"
        } else {
            "diagnostics_completed"
        }
        .to_string();
        value.summary = if value.status == "failed" {
            "Environment diagnostics found failed or unavailable checks."
        } else {
            "Environment diagnostics completed within the reported scope."
        }
        .to_string();
        if value.status == "failed" {
            value.error = Some(CommandErrorBody {
                category: CommandErrorCategory::Environment,
                code: "DOCTOR_CHECK_FAILED".to_string(),
                message: value.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
        }
        value.next_actions = vec![
            NextAction {
                description: "Inspect account authentication separately from service health."
                    .to_string(),
                command: "tiangong-lca auth doctor-auth --json".to_string(),
            },
            NextAction {
                description: "Read complete installed runtime identity.".to_string(),
                command: "tiangong-lca runtime describe --json".to_string(),
            },
        ];

        if let Some(out_file) = parsed.singles.get("output") {
            let mut full_out = value.data.as_object().cloned().unwrap_or_default();
            full_out.insert("runtime".to_string(), runtime_full.unwrap_or(Value::Null));
            match write_command_output(
                ctx.cwd,
                out_file,
                &Value::Object(full_out),
                parsed.flags.contains("force"),
            ) {
                Ok(art) => value.artifacts.push(art),
                Err(_) => {
                    if value.status == "completed" {
                        value.status = "partial".to_string();
                    }
                    value.warnings.push(WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message: "Diagnostic observations preserved; output artifact could not be written.".to_string(),
                    });
                }
            }
        }

        let tpl = if value.status == "failed" {
            "command-failed"
        } else if value.status == "partial" {
            "partial-result"
        } else {
            "query-result"
        };
        attach_reply_template(&mut value, tpl, ctx.package_root);
        let exit_code = if value.status == "completed" { 0 } else { 1 };
        let mut rendered = render_result(&value, json_flag, exit_code);
        if !json_flag {
            let conflicts_line = if conflicts.is_empty() {
                String::new()
            } else {
                format!("Conflicts: {}\n", conflicts.join(", "))
            };
            rendered.stdout = format!(
                "{}{}{}",
                render_doctor_text(&report),
                conflicts_line,
                rendered.stdout
            );
        }
        Ok(rendered)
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
            value.next_actions = vec![NextAction {
                description: "Inspect the diagnostic contract.".to_string(),
                command: "tiangong-lca doctor --help --json".to_string(),
            }];
            attach_reply_template(&mut value, "command-failed", ctx.package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::{PRODUCTION_OAUTH_CLIENT_ID, RawHttpResponse};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_pkg(label: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-doc-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(dir.join("assets/reply-templates")).unwrap();
        fs::create_dir_all(dir.join("assets/tidas-schemas")).unwrap();
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("dist/src")).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"name":"@tiangong-lca/cli","version":"0.5.0","bin":{"tiangong-lca":"./bin/tiangong-lca.js"}}"#,
        )
        .unwrap();
        fs::write(dir.join("bin/tiangong-lca.js"), "// bin").unwrap();
        fs::write(dir.join("dist/src/main.js"), "// main").unwrap();
        fs::write(dir.join("assets/tidas-schemas/a.json"), "{}").unwrap();
        for tpl in ["query-result", "command-failed", "partial-result"] {
            fs::write(dir.join(format!("assets/reply-templates/{tpl}.md")), "tpl").unwrap();
        }
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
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

    #[test]
    fn doctor_covers_help_local_online_offline_output_and_errors() {
        let dir = temp_pkg("full");
        let dotenv = DotEnvStatus {
            loaded: true,
            path: dir.join(".env"),
            count: 2,
        };
        let env = BTreeMap::new();
        let http = StubHttp(RefCell::new(vec![
            Ok(RawHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            }),
            Ok(RawHttpResponse {
                status: 503,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            }),
            Err(AppError::cli("DATASET_READ_FAILED", "down", 1)),
        ]));
        let run_doc = |args: &[&str],
                       env_ref: &BTreeMap<String, String>,
                       offline: bool,
                       pkg: Option<&Path>| {
            let ctx = DoctorCommandContext {
                cwd: &dir,
                env: env_ref,
                dotenv: &dotenv,
                offline,
                package_root: pkg,
                os: "linux",
                arch: "x86_64",
                http_transport: &http,
            };
            run_doctor_command(&s(args), &ctx)
        };

        assert_eq!(mask_secret(None), None);
        assert_eq!(mask_secret(Some("")), Some(String::new()));
        assert_eq!(mask_secret(Some("12345678")), Some("12345678".to_string()));
        assert_eq!(
            mask_secret(Some("1234567890")),
            Some("1234...7890".to_string())
        );
        assert_eq!(
            runtime_platform_label("macos", "aarch64").unwrap(),
            "darwin-arm64"
        );
        assert_eq!(
            runtime_platform_label("linux", "aarch64").unwrap(),
            "linux-arm64"
        );
        assert_eq!(
            runtime_platform_label("windows", "x86_64").unwrap(),
            "win32-x64"
        );
        assert_eq!(
            runtime_platform_label("macos", "x86_64").unwrap_err().code,
            "RUNTIME_PLATFORM_UNSUPPORTED"
        );

        // Help text & json.
        assert_eq!(run_doc(&["--help"], &env, false, Some(&dir)).exit_code, 0);
        assert_eq!(
            run_doc(&["--help", "--json"], &env, false, Some(&dir)).exit_code,
            0
        );

        // Invalid options, --force without --output, invalid --timeout-ms.
        assert_eq!(
            run_doc(&["--bad", "--json"], &env, false, Some(&dir)).exit_code,
            2
        );
        assert_eq!(
            run_doc(&["--force", "--json"], &env, false, Some(&dir)).exit_code,
            2
        );
        assert_eq!(
            run_doc(&["--timeout-ms", "100", "--json"], &env, false, Some(&dir)).exit_code,
            2
        );
        assert_eq!(
            run_doc(
                &["--online", "--timeout-ms", "0", "--json"],
                &env,
                false,
                Some(&dir)
            )
            .exit_code,
            2
        );

        // Local default production profile passes (json & text) + writes --output.
        let out_file = dir.join("doc-out.json");
        let ok_json = run_doc(
            &["--output", out_file.to_str().unwrap(), "--json"],
            &env,
            false,
            Some(&dir),
        );
        assert_eq!(ok_json.exit_code, 0, "{}", ok_json.stdout);
        let parsed: Value = serde_json::from_str(&ok_json.stdout).unwrap();
        assert_eq!(parsed["status"], json!("completed"));
        assert!(out_file.is_file());
        // Writing to existing file without --force -> partial + OUTPUT_UNAVAILABLE warning.
        let partial = run_doc(
            &["--output", out_file.to_str().unwrap(), "--json"],
            &env,
            false,
            Some(&dir),
        );
        assert_eq!(partial.exit_code, 1);
        assert_eq!(
            serde_json::from_str::<Value>(&partial.stdout).unwrap()["status"],
            json!("partial")
        );
        let ok_text = run_doc(&[], &env, false, Some(&dir));
        assert_eq!(ok_text.exit_code, 0);
        assert!(ok_text.stdout.contains("TianGong CLI doctor"));

        // --online passes (200), fails (503), fails (transport error), blocks under --offline.
        let on_ok = run_doc(&["--online", "--json"], &env, false, Some(&dir));
        assert_eq!(on_ok.exit_code, 0, "{}", on_ok.stdout);
        let on_503 = run_doc(
            &["--online", "--timeout-ms", "2000", "--json"],
            &env,
            false,
            Some(&dir),
        );
        assert_eq!(on_503.exit_code, 1);
        let on_err = run_doc(&["--online", "--json"], &env, false, Some(&dir));
        assert_eq!(on_err.exit_code, 1);
        let on_off = run_doc(&["--online", "--json"], &env, true, Some(&dir));
        assert_eq!(on_off.exit_code, 69);

        // Production mismatch conflict + missing required keys + text output + --online skipped.
        let conflict_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_OAUTH_CLIENT_ID".to_string(),
                PRODUCTION_OAUTH_CLIENT_ID.to_string(),
            ),
            (
                "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
                "secret-token-value".to_string(),
            ),
        ]);
        let unloaded = DotEnvStatus {
            loaded: false,
            path: dir.join(".env"),
            count: 0,
        };
        let bad_ctx = DoctorCommandContext {
            cwd: &dir,
            env: &conflict_env,
            dotenv: &unloaded,
            offline: false,
            package_root: None,
            os: "linux",
            arch: "x86_64",
            http_transport: &http,
        };
        let bad_text = run_doctor_command(&s(&["--online"]), &bad_ctx);
        assert_eq!(bad_text.exit_code, 1);
        assert!(
            bad_text
                .stdout
                .contains("Conflicts: production_profile_mismatch")
        );
        assert!(
            bad_text
                .stdout
                .contains("Missing required environment keys:")
        );

        // Invalid URL runtime failure inside --online (when local report says ok, e.g. bad URL path).
        let bad_url_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "https://custom.example/bad/path".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok".to_string()),
        ]);
        let bad_url_res = run_doc(&["--online", "--json"], &bad_url_env, false, Some(&dir));
        assert_eq!(bad_url_res.exit_code, 1);

        // Output write failure while doctor itself failed keeps status="failed".
        let conflict_out_res = run_doctor_command(
            &s(&["--output", out_file.to_str().unwrap(), "--json"]),
            &bad_ctx,
        );
        assert_eq!(conflict_out_res.exit_code, 1);
        assert_eq!(
            serde_json::from_str::<Value>(&conflict_out_res.stdout).unwrap()["status"],
            json!("failed")
        );

        // inspect_cli_runtime succeeds for standalone Rust bundles (no package.json) on POSIX and Windows,
        // and fails closed when standalone binary or package.json is not a regular file.
        let standalone_pkg = temp_pkg("standalone-rust");
        fs::remove_file(standalone_pkg.join("package.json")).unwrap();
        fs::create_dir_all(standalone_pkg.join("package.json")).unwrap();
        assert!(inspect_cli_runtime(&standalone_pkg, "linux", "x86_64").is_err());
        fs::remove_dir_all(standalone_pkg.join("package.json")).unwrap();
        fs::remove_dir_all(standalone_pkg.join("dist")).unwrap();
        fs::remove_file(standalone_pkg.join("bin/tiangong-lca.js")).unwrap();
        fs::create_dir_all(standalone_pkg.join("bin/tiangong-lca")).unwrap();
        assert!(inspect_cli_runtime(&standalone_pkg, "linux", "x86_64").is_err());
        fs::remove_dir_all(standalone_pkg.join("bin/tiangong-lca")).unwrap();
        fs::write(standalone_pkg.join("bin/tiangong-lca"), b"ELF-stub").unwrap();
        let posix_desc = inspect_cli_runtime(&standalone_pkg, "linux", "x86_64").unwrap();
        assert_eq!(posix_desc["scope"], json!("cli-binary"));
        assert_eq!(
            posix_desc["package"]["version"],
            json!(env!("CARGO_PKG_VERSION"))
        );
        fs::write(standalone_pkg.join("bin/tiangong-lca.exe"), b"MZ-stub").unwrap();
        let win_desc = inspect_cli_runtime(&standalone_pkg, "windows", "x86_64").unwrap();
        assert_eq!(win_desc["scope"], json!("cli-binary"));
        let _ = fs::remove_dir_all(&standalone_pkg);

        // inspect_cli_runtime succeeds even when optional bin/ directory is absent.
        let nobin_pkg = temp_pkg("nobin");
        fs::remove_dir_all(nobin_pkg.join("bin")).unwrap();
        assert!(inspect_cli_runtime(&nobin_pkg, "linux", "x86_64").is_ok());
        let _ = fs::remove_dir_all(&nobin_pkg);

        // inspect_cli_runtime failure cases.
        assert!(resolve_exe_display(None, &dir).ends_with("tiangong-lca"));
        assert!(inspect_cli_runtime(&dir, "freebsd", "x86_64").is_err());
        assert!(inspect_cli_runtime(&dir.join("missing"), "linux", "x86_64").is_err());
        let bad_pkg = temp_pkg("badpkg");
        fs::remove_file(bad_pkg.join("package.json")).unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::write(bad_pkg.join("package.json"), [0xffu8, 0xfe]).unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::write(bad_pkg.join("package.json"), "{").unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::write(
            bad_pkg.join("package.json"),
            r#"{"name":"other","version":"1.0.0"}"#,
        )
        .unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::write(
            bad_pkg.join("package.json"),
            r#"{"name":"@tiangong-lca/cli"}"#,
        )
        .unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::write(
            bad_pkg.join("package.json"),
            r#"{"name":"@tiangong-lca/cli","version":"0.5.0"}"#,
        )
        .unwrap();
        fs::remove_dir_all(bad_pkg.join("assets/tidas-schemas")).unwrap();
        assert!(inspect_cli_runtime(&bad_pkg, "linux", "x86_64").is_err());
        fs::remove_dir_all(bad_pkg.join("dist")).unwrap();
        fs::write(bad_pkg.join("dist"), "not-a-dir").unwrap();
        assert!(hash_regular_file(&bad_pkg, "dir").is_err());
        assert!(hash_regular_file(&bad_pkg.join("nope"), "nope").is_err());
        assert!(walk_runtime_dir(&bad_pkg, "dist", &mut Vec::new()).is_err());
        assert!(walk_runtime_dir(&bad_pkg, "nope", &mut Vec::new()).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let sym_pkg = temp_pkg("sym");
            fs::remove_dir_all(sym_pkg.join("dist")).unwrap();
            let real_dist = sym_pkg.join("real-dist");
            fs::create_dir_all(real_dist.join("src")).unwrap();
            symlink(&real_dist, sym_pkg.join("dist")).unwrap();
            assert!(inspect_cli_runtime(&sym_pkg, "linux", "x86_64").is_err());
            let _ = fs::remove_dir_all(&sym_pkg);

            let nested_pkg = temp_pkg("nested-sym");
            symlink(
                nested_pkg.join("package.json"),
                nested_pkg.join("assets/tidas-schemas/link.json"),
            )
            .unwrap();
            assert!(inspect_cli_runtime(&nested_pkg, "linux", "x86_64").is_err());
            let _ = fs::remove_dir_all(&nested_pkg);

            let unread_file = bad_pkg.join("unreadable.txt");
            fs::write(&unread_file, "secret").unwrap();
            let _ = fs::set_permissions(&unread_file, fs::Permissions::from_mode(0o000));
            assert!(hash_regular_file(&unread_file, "unreadable.txt").is_err());
            let _ = fs::set_permissions(&unread_file, fs::Permissions::from_mode(0o600));

            let unread_dir = bad_pkg.join("unreadable-dir");
            fs::create_dir_all(&unread_dir).unwrap();
            let _ = fs::set_permissions(&unread_dir, fs::Permissions::from_mode(0o000));
            assert!(walk_runtime_dir(&bad_pkg, "unreadable-dir", &mut Vec::new()).is_err());
            let _ = fs::set_permissions(&unread_dir, fs::Permissions::from_mode(0o700));
        }

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&bad_pkg);
    }
}
