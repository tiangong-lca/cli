use crate::CliResult;
use crate::dataset_remote::encode_uri_component;
use crate::envelope::{AppError, resolve_path, sha256_hex, stringify_json};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, SupabaseRestRuntime, assert_online,
    build_supabase_auth_headers, http_request_text, require_supabase_rest_runtime,
    resolve_user_session,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use url::Url;

const COMMAND_ENDPOINT: &str = "app_lca_release_commands";

pub const LCA_RELEASE_ACTIONS: &[&str] = &[
    "prepare",
    "upload",
    "finalize",
    "approve",
    "publish",
    "readback-verify",
    "unpublish",
    "status",
    "current",
    "calculation-bundle",
    "calculation-artifact",
    "artifact-download",
];

const REQUIRED_UPLOAD_PAIRS: &[&str] = &[
    "unit-process-full-closure.v1:tidas",
    "unit-process-full-closure.v1:ilcd",
    "standalone-lifecyclemodel-result-full-closure.v1:tidas",
    "standalone-lifecyclemodel-result-full-closure.v1:ilcd",
];

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn render_lca_release_help() -> &'static str {
    concat!(
        "Usage:\n",
        "  tiangong-lca release <action> [options]\n\n",
        "Workflow actions:\n",
        "  prepare              register an immutable publish plan from --input\n",
        "  upload               verify four local ZIPs, upload them, and write --output receipt\n",
        "  finalize             bind a Release Manifest and uploaded artifact refs from --input\n",
        "  approve              create a durable manager approval from --input\n",
        "  publish              publish an approved release from --input; credential fingerprint is derived locally\n",
        "  readback-verify      record independent artifact readback hashes from --input\n",
        "  unpublish            unpublish the current release from --input\n\n",
        "Read and download actions:\n",
        "  status               read --release-run-id\n",
        "  current              read the current public release\n",
        "  calculation-bundle   verify/sign bundle manifest and chunks for --package-id; requires --output\n",
        "  calculation-artifact download one exact --artifact-path from --package-id; requires --output\n",
        "  artifact-download    download one release ZIP by --artifact-id; requires --output\n\n",
        "Options:\n",
        "  --input <file>           JSON command or upload request\n",
        "  --output <path>         Durable JSON receipt/projection or downloaded bytes\n",
        "  --release-run-id <uuid> Release run for status\n",
        "  --package-id <uuid>     LCIA result package for Calculation Bundle reads\n",
        "  --artifact-id <uuid>    Published release artifact to download\n",
        "  --artifact-path <path>  Exact path from a Calculation Bundle manifest\n",
        "  --force                 Replace an existing output file\n",
        "  --dry-run               Validate and print the masked planned request without network writes\n",
        "  --json                  Print the stable compact JSON report; otherwise print Summary and Next\n",
        "  --base-url <url>        Override TIANGONG_LCA_API_BASE_URL\n",
        "  --timeout-ms <n>        Request timeout in milliseconds (default 60000)\n",
        "  -h, --help\n\n",
        "Official Production: run \"tiangong-lca auth login\" with no env setup.\n",
        "Custom environment (complete matching tuple required):\n",
        "  TIANGONG_LCA_API_BASE_URL\n",
        "  TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY\n",
        "  TIANGONG_LCA_OAUTH_CLIENT_ID and a prior \"tiangong-lca auth login\"\n\n",
        "Authorization and safety:\n",
        "  The OAuth session identifies the live account, and Database RPCs check that it has\n",
        "  data_product_manager. The service-role key never enters this CLI. Large bundle projections,\n",
        "  ZIPs, and chunks are written to files and verified against exact byte size and SHA-256.\n\n",
        "Examples:\n",
        "  tiangong-lca release prepare --input ./release-prepare.json --json\n",
        "  tiangong-lca release upload --input ./release-upload.json --output ./upload-receipt.json\n",
        "  tiangong-lca release calculation-bundle --package-id 11111111-1111-4111-8111-111111111111 --output ./calculation-bundle.json\n",
        "  tiangong-lca release calculation-artifact --package-id 11111111-1111-4111-8111-111111111111 --artifact-path chunks/lci-00000.jsonl.gz --output ./lci-00000.jsonl.gz"
    )
}

struct ReleaseFlags {
    help: bool,
    json: bool,
    dry_run: bool,
    force: bool,
    input_path: Option<String>,
    output_path: Option<String>,
    release_run_id: Option<String>,
    package_id: Option<String>,
    artifact_id: Option<String>,
    artifact_path: Option<String>,
    api_base_url: Option<String>,
    timeout_ms: u64,
}

fn parse_release_flags(args: &[String]) -> Result<ReleaseFlags, AppError> {
    let mut help = false;
    let mut json = false;
    let mut dry_run = false;
    let mut force = false;
    let mut singles: BTreeMap<String, String> = BTreeMap::new();
    let value_opts = [
        "input",
        "output",
        "release-run-id",
        "package-id",
        "artifact-id",
        "artifact-path",
        "base-url",
        "timeout-ms",
    ];
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" || arg == "-h" {
            help = true;
            i += 1;
        } else if arg == "--json" {
            json = true;
            i += 1;
        } else if arg == "--dry-run" {
            dry_run = true;
            i += 1;
        } else if arg == "--force" {
            force = true;
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--") {
            let (name, val) = if let Some((k, v)) = rest.split_once('=') {
                (k, Some(v.to_string()))
            } else {
                (rest, None)
            };
            if !value_opts.contains(&name) {
                return Err(AppError::cli(
                    "INVALID_ARGS",
                    format!("Unknown option '--{name}'"),
                    2,
                ));
            }
            let v = match val {
                Some(v) => v,
                None => {
                    i += 1;
                    let Some(next) = args.get(i) else {
                        return Err(AppError::cli(
                            "INVALID_ARGS",
                            format!("Option '--{name}' argument missing"),
                            2,
                        ));
                    };
                    next.clone()
                }
            };
            singles.insert(name.to_string(), v);
            i += 1;
        } else {
            return Err(AppError::cli(
                "INVALID_ARGS",
                format!("Unexpected argument '{arg}'"),
                2,
            ));
        }
    }

    let timeout_ms = match singles.get("timeout-ms") {
        Some(raw) if !raw.is_empty() => {
            let trimmed = raw.trim();
            let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
            let parsed = if digits.is_empty() {
                None
            } else {
                digits.parse::<u64>().ok()
            };
            match parsed {
                Some(n) if n > 0 && n <= MAX_SAFE_INTEGER => n,
                _ => {
                    return Err(AppError::cli(
                        "INVALID_TIMEOUT",
                        "Expected --timeout-ms to be a positive integer.",
                        2,
                    ));
                }
            }
        }
        _ => 60_000,
    };

    Ok(ReleaseFlags {
        help,
        json,
        dry_run,
        force,
        input_path: singles.remove("input"),
        output_path: singles.remove("output"),
        release_run_id: singles.remove("release-run-id"),
        package_id: singles.remove("package-id"),
        artifact_id: singles.remove("artifact-id"),
        artifact_path: singles.remove("artifact-path"),
        api_base_url: singles.remove("base-url"),
        timeout_ms,
    })
}

fn is_lower_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn required_string(value: Option<&Value>, field: &str) -> Result<String, AppError> {
    let Some(s) = value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_FIELD_REQUIRED",
            format!("Missing required {field}."),
            2,
            json!({ "field": field }),
        ));
    };
    Ok(s.to_string())
}

fn required_id(value: Option<&str>, flag: &str) -> Result<String, AppError> {
    let Some(s) = value.filter(|s| !s.is_empty()) else {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_ID_REQUIRED",
            format!("Missing required {flag} value."),
            2,
            json!({ "flag": flag }),
        ));
    };
    Ok(s.to_string())
}

fn required_path(cwd: &Path, value: Option<&str>, flag: &str) -> Result<PathBuf, AppError> {
    let Some(s) = value.filter(|s| !s.is_empty()) else {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_PATH_REQUIRED",
            format!("Missing required {flag} value."),
            2,
            json!({ "flag": flag }),
        ));
    };
    Ok(resolve_path(cwd, s))
}

fn read_object_input(
    cwd: &Path,
    input_path: Option<&str>,
) -> Result<(PathBuf, Map<String, Value>), AppError> {
    let resolved = required_path(cwd, input_path, "--input")?;
    let raw = match fs::read_to_string(&resolved) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::cli(
                "INPUT_NOT_FOUND",
                format!("Input file not found: {}", resolved.display()),
                2,
            ));
        }
        Err(err) => {
            return Err(AppError::cli_with_details(
                "INPUT_INVALID_JSON",
                format!("Input file is not valid JSON: {}", resolved.display()),
                2,
                json!(err.to_string()),
            ));
        }
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|err| {
        AppError::cli_with_details(
            "INPUT_INVALID_JSON",
            format!("Input file is not valid JSON: {}", resolved.display()),
            2,
            json!(err.to_string()),
        )
    })?;
    let Some(obj) = parsed.as_object() else {
        return Err(AppError::cli(
            "LCA_RELEASE_INPUT_OBJECT_REQUIRED",
            format!(
                "LCA release input must be a JSON object: {}",
                resolved.display()
            ),
            2,
        ));
    };
    Ok((resolved, obj.clone()))
}

fn output_ref(output_path: &Path, bytes: &[u8], media_type: &str) -> Value {
    json!({
        "path": output_path.to_string_lossy(),
        "sha256": sha256_hex(bytes),
        "byteSize": bytes.len(),
        "mediaType": media_type,
    })
}

fn write_output(
    output_path: &Path,
    bytes: &[u8],
    media_type: &str,
    force: bool,
) -> Result<Value, AppError> {
    if output_path.exists() && !force {
        return Err(AppError::cli(
            "LCA_RELEASE_OUTPUT_EXISTS",
            format!(
                "Output already exists: {}. Use --force to replace it.",
                output_path.display()
            ),
            2,
        ));
    }
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = PathBuf::from(format!(
        "{}.{}.{seq}.tmp",
        output_path.display(),
        std::process::id()
    ));
    let write_res: std::io::Result<()> = (|| {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&temp_path).and_then(|mut f| f.write_all(bytes))?;
        fs::rename(&temp_path, output_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(output_path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_OUTPUT_WRITE_FAILED",
            format!(
                "Failed to write LCA release output: {}",
                output_path.display()
            ),
            1,
            json!(err.to_string()),
        ));
    }
    Ok(output_ref(output_path, bytes, media_type))
}

fn write_json_output(output_path: &Path, value: &Value, force: bool) -> Result<Value, AppError> {
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    write_output(output_path, text.as_bytes(), "application/json", force)
}

fn command_action(action: &str) -> &'static str {
    match action {
        "prepare" => "prepare",
        "finalize" => "finalize_artifacts",
        "approve" => "approve",
        "publish" => "publish",
        "readback-verify" => "readback_verify",
        "unpublish" => "unpublish",
        "status" => "get_release",
        "current" => "get_current",
        "calculation-bundle" | "calculation-artifact" => "get_calculation_bundle",
        _ => "create_artifact_download",
    }
}

fn build_command_payload(
    action: &str,
    flags: &ReleaseFlags,
    cwd: &Path,
) -> Result<(Value, Option<String>), AppError> {
    if matches!(
        action,
        "prepare" | "finalize" | "approve" | "publish" | "readback-verify" | "unpublish"
    ) {
        let (input_path, mut body) = read_object_input(cwd, flags.input_path.as_deref())?;
        body.insert("action".to_string(), json!(command_action(action)));
        if action == "publish" {
            body.shift_remove("credentialFingerprint");
        }
        return Ok((
            Value::Object(body),
            Some(input_path.to_string_lossy().into_owned()),
        ));
    }
    if action == "status" {
        let run_id = required_id(flags.release_run_id.as_deref(), "--release-run-id")?;
        return Ok((
            json!({ "action": command_action(action), "releaseRunId": run_id }),
            None,
        ));
    }
    if action == "current" {
        return Ok((json!({ "action": command_action(action) }), None));
    }
    if matches!(action, "calculation-bundle" | "calculation-artifact") {
        let package_id = required_id(flags.package_id.as_deref(), "--package-id")?;
        return Ok((
            json!({ "action": command_action(action), "packageId": package_id }),
            None,
        ));
    }
    let artifact_id = required_id(flags.artifact_id.as_deref(), "--artifact-id")?;
    Ok((
        json!({ "action": command_action(action), "artifactId": artifact_id }),
        None,
    ))
}

fn read_json_response(status: u16, body: &str, url: &str) -> Result<Map<String, Value>, AppError> {
    let parsed: Value = serde_json::from_str(body).map_err(|err| {
        AppError::cli_with_details(
            "LCA_RELEASE_REMOTE_INVALID_JSON",
            format!("Remote response was not valid JSON for {url}"),
            1,
            json!(err.to_string()),
        )
    })?;
    let Some(obj) = parsed.as_object() else {
        return Err(AppError::cli(
            "LCA_RELEASE_REMOTE_OBJECT_REQUIRED",
            format!("Remote response was not a JSON object for {url}"),
            1,
        ));
    };
    let ok_http = (200..300).contains(&status);
    if !ok_http || obj.get("ok") == Some(&Value::Bool(false)) {
        let code = obj
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("LCA_RELEASE_REMOTE_FAILED");
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("HTTP {status} returned from {url}"));
        let exit_code = if matches!(status, 401 | 403) { 3 } else { 1 };
        let details = obj
            .get("details")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| parsed.clone());
        return Err(AppError::cli_with_details(
            code, message, exit_code, details,
        ));
    }
    if obj.get("ok") != Some(&Value::Bool(true)) || !obj.contains_key("data") {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_REMOTE_ENVELOPE_INVALID",
            format!("Remote release response was missing ok:true and data for {url}"),
            1,
            parsed,
        ));
    }
    Ok(obj.clone())
}

fn invoke_command(
    url: &str,
    publishable_key: &str,
    access_token: &str,
    body: &Value,
    timeout_ms: u64,
    transport: &dyn HttpTransport,
) -> Result<Map<String, Value>, AppError> {
    let mut headers = build_supabase_auth_headers(publishable_key, access_token);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    let body_text = serde_json::to_string(body).unwrap();
    let resp = http_request_text(
        transport,
        "POST",
        url,
        &headers,
        Some(&body_text),
        HttpRequestOptions {
            timeout_ms,
            max_bytes: None,
            allow_redirects: false,
        },
    )?;
    read_json_response(resp.status, &resp.body, url)
}

struct LocalUploadArtifact {
    profile_id: String,
    format: String,
    sha256: String,
    byte_size: u64,
    media_type: String,
    file_path: PathBuf,
}

fn safe_positive_u64(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_u64()?;
    if n > 0 && n <= MAX_SAFE_INTEGER {
        Some(n)
    } else {
        None
    }
}

fn safe_non_negative_u64(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_u64()?;
    if n <= MAX_SAFE_INTEGER { Some(n) } else { None }
}

fn parse_local_upload_artifacts(
    value: &Map<String, Value>,
    input_path: &Path,
) -> Result<Vec<LocalUploadArtifact>, AppError> {
    let Some(raw_list) = value.get("artifacts").and_then(Value::as_array) else {
        return Err(AppError::cli(
            "LCA_RELEASE_UPLOAD_ARTIFACTS_REQUIRED",
            "Release upload input must contain artifacts[].",
            2,
        ));
    };
    let base_dir = input_path.parent().unwrap_or(Path::new("."));
    let mut artifacts = Vec::with_capacity(raw_list.len());
    for (index, candidate) in raw_list.iter().enumerate() {
        let Some(obj) = candidate.as_object() else {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_ARTIFACT_INVALID",
                format!("Release upload artifact {index} must be a JSON object."),
                2,
            ));
        };
        let profile_id = required_string(
            obj.get("profileId"),
            &format!("artifacts[{index}].profileId"),
        )?;
        let format = required_string(obj.get("format"), &format!("artifacts[{index}].format"))?;
        let sha256 = required_string(obj.get("sha256"), &format!("artifacts[{index}].sha256"))?;
        let media_type = required_string(
            obj.get("mediaType"),
            &format!("artifacts[{index}].mediaType"),
        )?;
        let local_path = required_string(obj.get("path"), &format!("artifacts[{index}].path"))?;
        if !is_lower_sha256(&sha256) {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_HASH_INVALID",
                format!("Release upload artifact {index} has an invalid SHA-256."),
                2,
            ));
        }
        let Some(expected_size) = safe_positive_u64(obj.get("byteSize")) else {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_SIZE_INVALID",
                format!("Release upload artifact {index} has an invalid byteSize."),
                2,
            ));
        };
        if media_type != "application/zip" {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_MEDIA_TYPE_INVALID",
                format!("Release upload artifact {index} must use application/zip."),
                2,
            ));
        }
        let file_path = resolve_path(base_dir, &local_path);
        let is_file = fs::metadata(&file_path).is_ok_and(|m| m.is_file());
        if !is_file {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_FILE_NOT_FOUND",
                format!(
                    "Release upload artifact file not found: {}",
                    file_path.display()
                ),
                2,
            ));
        }
        let bytes = fs::read(&file_path).map_err(|_| {
            AppError::cli(
                "LCA_RELEASE_UPLOAD_FILE_NOT_FOUND",
                format!(
                    "Release upload artifact file not found: {}",
                    file_path.display()
                ),
                2,
            )
        })?;
        if bytes.len() as u64 != expected_size {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_SIZE_MISMATCH",
                format!(
                    "Release upload artifact byte size mismatch: {}",
                    file_path.display()
                ),
                2,
            ));
        }
        if sha256_hex(&bytes) != sha256 {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_HASH_MISMATCH",
                format!(
                    "Release upload artifact SHA-256 mismatch: {}",
                    file_path.display()
                ),
                2,
            ));
        }
        artifacts.push(LocalUploadArtifact {
            profile_id,
            format,
            sha256,
            byte_size: bytes.len() as u64,
            media_type,
            file_path,
        });
    }
    let pairs: Vec<String> = artifacts
        .iter()
        .map(|a| format!("{}:{}", a.profile_id, a.format))
        .collect();
    let unique_pairs: BTreeSet<&str> = pairs.iter().map(String::as_str).collect();
    if artifacts.len() != REQUIRED_UPLOAD_PAIRS.len()
        || unique_pairs.len() != REQUIRED_UPLOAD_PAIRS.len()
        || REQUIRED_UPLOAD_PAIRS
            .iter()
            .any(|p| !unique_pairs.contains(p))
    {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_UPLOAD_SET_INVALID",
            "Release upload requires each TIDAS/ILCD profile pair exactly once.",
            2,
            json!({ "expected": REQUIRED_UPLOAD_PAIRS, "actual": pairs }),
        ));
    }
    artifacts.sort_by_key(|a| {
        let pair = format!("{}:{}", a.profile_id, a.format);
        REQUIRED_UPLOAD_PAIRS
            .iter()
            .position(|p| *p == pair)
            .unwrap()
    });
    Ok(artifacts)
}

struct SignedUpload<'a> {
    local: &'a LocalUploadArtifact,
    storage_bucket: String,
    object_key: String,
    token: String,
}

fn parse_upload_response<'a>(
    payload: &Map<String, Value>,
    local: &'a [LocalUploadArtifact],
) -> Result<Vec<SignedUpload<'a>>, AppError> {
    let Some(resp_artifacts) = payload.get("data").and_then(Value::as_array) else {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_UPLOAD_URLS_INVALID",
            "Release upload URL response did not contain all four artifacts.",
            1,
            Value::Object(payload.clone()),
        ));
    };
    if resp_artifacts.len() != local.len() {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_UPLOAD_URLS_INVALID",
            "Release upload URL response did not contain all four artifacts.",
            1,
            Value::Object(payload.clone()),
        ));
    }
    let mut out = Vec::with_capacity(local.len());
    for artifact in local {
        let matched = resp_artifacts.iter().find_map(|c| {
            let obj = c.as_object()?;
            if obj.get("profileId").and_then(Value::as_str) == Some(artifact.profile_id.as_str())
                && obj.get("format").and_then(Value::as_str) == Some(artifact.format.as_str())
            {
                Some(obj)
            } else {
                None
            }
        });
        let Some(m) = matched else {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_URL_MISSING",
                format!(
                    "Release upload URL is missing {}:{}.",
                    artifact.profile_id, artifact.format
                ),
                1,
            ));
        };
        if m.get("sha256").and_then(Value::as_str) != Some(artifact.sha256.as_str())
            || m.get("byteSize").and_then(Value::as_u64) != Some(artifact.byte_size)
            || m.get("mediaType").and_then(Value::as_str) != Some(artifact.media_type.as_str())
        {
            return Err(AppError::cli(
                "LCA_RELEASE_UPLOAD_URL_METADATA_MISMATCH",
                format!(
                    "Release upload URL metadata drifted for {}.",
                    artifact.file_path.display()
                ),
                1,
            ));
        }
        out.push(SignedUpload {
            local: artifact,
            storage_bucket: required_string(m.get("storageBucket"), "storageBucket")?,
            object_key: required_string(m.get("objectKey"), "objectKey")?,
            token: required_string(m.get("token"), "token")?,
        });
    }
    Ok(out)
}

fn encode_signed_upload_url(
    project_base_url: &str,
    bucket: &str,
    object_key: &str,
    token: &str,
) -> String {
    let clean_key = object_key
        .split('/')
        .filter(|s| !s.is_empty())
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    let clean_bucket = encode_uri_component(bucket);
    let base = format!(
        "{}/storage/v1/object/upload/sign/{clean_bucket}/{clean_key}",
        project_base_url.trim_end_matches('/')
    );
    let mut url = Url::parse(&base).unwrap();
    url.query_pairs_mut().append_pair("token", token);
    url.to_string()
}

fn run_upload(
    flags: &ReleaseFlags,
    runtime: &SupabaseRestRuntime,
    url: &str,
    cwd: &Path,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<Value, AppError> {
    let (input_path, input_obj) = read_object_input(cwd, flags.input_path.as_deref())?;
    let output_path = required_path(cwd, flags.output_path.as_deref(), "--output")?;
    let release_run_id = required_string(input_obj.get("releaseRunId"), "releaseRunId")?;
    let publish_plan_hash = required_string(input_obj.get("publishPlanHash"), "publishPlanHash")?;
    let artifacts = parse_local_upload_artifacts(&input_obj, &input_path)?;
    let req_artifacts: Vec<Value> = artifacts
        .iter()
        .map(|a| {
            json!({
                "profileId": a.profile_id,
                "format": a.format,
                "sha256": a.sha256,
                "byteSize": a.byte_size,
                "mediaType": a.media_type,
            })
        })
        .collect();
    let request_body = json!({
        "action": "create_artifact_uploads",
        "releaseRunId": release_run_id,
        "publishPlanHash": publish_plan_hash,
        "artifacts": req_artifacts,
    });
    if flags.dry_run {
        let planned_uploads: Vec<String> = artifacts
            .iter()
            .map(|a| a.file_path.to_string_lossy().into_owned())
            .collect();
        return Ok(json!({
            "schemaVersion": "tiangong.cli.lca-release.v1",
            "action": "upload",
            "status": "planned",
            "complete": false,
            "summary": {
                "releaseRunId": release_run_id,
                "artifactCount": artifacts.len(),
                "outputPath": output_path.to_string_lossy(),
            },
            "request": {
                "method": "POST",
                "url": url,
                "headers": { "Authorization": "Bearer ****", "apikey": "****" },
                "body": request_body,
                "plannedUploads": planned_uploads,
            },
            "warnings": [],
            "nextCommands": [
                format!(
                    "tiangong-lca release upload --input {} --output {}",
                    input_path.display(),
                    output_path.display()
                )
            ],
        }));
    }

    assert_online(offline)?;
    let session = resolve_user_session(
        runtime,
        transport,
        flags.timeout_ms,
        false,
        SystemTime::now(),
    )?;
    let signed = invoke_command(
        url,
        &runtime.publishable_key,
        &session.access_token,
        &request_body,
        flags.timeout_ms,
        transport,
    )?;
    let uploads = parse_upload_response(&signed, &artifacts)?;

    for upload in &uploads {
        let put_url = encode_signed_upload_url(
            &session.project_base_url,
            &upload.storage_bucket,
            &upload.object_key,
            &upload.token,
        );
        let bytes = fs::read(&upload.local.file_path).map_err(|err| {
            AppError::cli_with_details(
                "LCA_RELEASE_ARTIFACT_UPLOAD_FAILED",
                format!(
                    "Failed to upload release artifact: {}",
                    upload.local.file_path.display()
                ),
                1,
                json!(err.to_string()),
            )
        })?;
        let headers = vec![
            ("apikey".to_string(), runtime.publishable_key.clone()),
            (
                "Authorization".to_string(),
                format!("Bearer {}", runtime.publishable_key),
            ),
            ("x-upsert".to_string(), "false".to_string()),
            ("cache-control".to_string(), "max-age=31536000".to_string()),
            ("content-type".to_string(), upload.local.media_type.clone()),
        ];
        let resp = transport
            .request_raw(
                "PUT",
                &put_url,
                &headers,
                Some(&bytes),
                HttpRequestOptions {
                    timeout_ms: flags.timeout_ms,
                    max_bytes: None,
                    allow_redirects: false,
                },
            )
            .map_err(|err| {
                AppError::cli_with_details(
                    "LCA_RELEASE_ARTIFACT_UPLOAD_FAILED",
                    format!(
                        "Failed to upload release artifact: {}",
                        upload.local.file_path.display()
                    ),
                    1,
                    json!(err.message),
                )
            })?;
        if !(200..300).contains(&resp.status) {
            let body_txt = String::from_utf8_lossy(&resp.body);
            let msg = serde_json::from_str::<Value>(body_txt.trim())
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| format!("HTTP {} error", resp.status));
            return Err(AppError::cli_with_details(
                "LCA_RELEASE_ARTIFACT_UPLOAD_FAILED",
                format!(
                    "Failed to upload release artifact: {}",
                    upload.local.file_path.display()
                ),
                1,
                json!(msg),
            ));
        }
    }

    let receipt_artifacts: Vec<Value> = uploads
        .iter()
        .map(|u| {
            json!({
                "profileId": u.local.profile_id,
                "format": u.local.format,
                "storageBucket": u.storage_bucket,
                "objectKey": u.object_key,
                "sha256": u.local.sha256,
                "byteSize": u.local.byte_size,
                "mediaType": u.local.media_type,
            })
        })
        .collect();
    let receipt = json!({
        "schemaVersion": "tiangong.release-upload-receipt.v1",
        "releaseRunId": release_run_id,
        "publishPlanHash": publish_plan_hash,
        "artifacts": receipt_artifacts,
    });
    let output = write_json_output(&output_path, &receipt, flags.force)?;
    Ok(json!({
        "schemaVersion": "tiangong.cli.lca-release.v1",
        "action": "upload",
        "status": "completed",
        "complete": true,
        "summary": {
            "releaseRunId": release_run_id,
            "artifactCount": uploads.len(),
        },
        "data": receipt,
        "output": output,
        "warnings": [],
        "nextCommands": ["tiangong-lca release finalize --input ./release-finalize.json --json"],
    }))
}

fn parse_signed_download_url(signed_url: &str) -> Result<(String, String), AppError> {
    let parsed = Url::parse(signed_url).map_err(|_| {
        AppError::cli(
            "LCA_RELEASE_DOWNLOAD_URL_INVALID",
            "Download metadata contains an invalid signedDownloadUrl.",
            1,
        )
    })?;
    let host = parsed.host_str().unwrap_or("");
    let protocol_allowed = parsed.scheme() == "https"
        || (parsed.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]"));
    if !protocol_allowed || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::cli(
            "LCA_RELEASE_DOWNLOAD_URL_INVALID",
            "Download URL must use https: (or loopback http:) without embedded credentials.",
            1,
        ));
    }
    let origin = parsed.origin().ascii_serialization();
    Ok((parsed.to_string(), format!("{origin}{}", parsed.path())))
}

fn download_bytes(
    signed_url: &str,
    timeout_ms: u64,
    transport: &dyn HttpTransport,
    expected_byte_size: u64,
) -> Result<Vec<u8>, AppError> {
    let (href, redacted) = parse_signed_download_url(signed_url)?;
    let max_bytes = usize::try_from(expected_byte_size).ok();
    let resp = transport
        .request_raw(
            "GET",
            &href,
            &[("Accept".to_string(), "application/octet-stream".to_string())],
            None,
            HttpRequestOptions {
                timeout_ms,
                max_bytes,
                allow_redirects: false,
            },
        )
        .map_err(|err| {
            if err.code == "REMOTE_RESPONSE_TOO_LARGE" {
                AppError::cli_with_details(
                    "LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH",
                    "Downloaded artifact byte size differs from the durable reference.",
                    1,
                    json!({ "expected": expected_byte_size }),
                )
            } else {
                err
            }
        })?;
    if !(200..300).contains(&resp.status) {
        return Err(AppError::cli(
            "LCA_RELEASE_DOWNLOAD_FAILED",
            format!("HTTP {} returned while downloading {redacted}", resp.status),
            1,
        ));
    }
    if let Some(cl) = resp.headers.get("content-length") {
        let trimmed = cl.trim();
        if !trimmed.is_empty()
            && trimmed.bytes().all(|b| b.is_ascii_digit())
            && let Ok(parsed_len) = trimmed.parse::<u64>()
            && parsed_len > expected_byte_size
        {
            return Err(AppError::cli_with_details(
                "LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH",
                "Downloaded artifact byte size differs from the durable reference.",
                1,
                json!({ "expected": expected_byte_size, "actual": parsed_len }),
            ));
        }
    }
    Ok(resp.body)
}

fn select_download(
    action: &str,
    data: &Value,
    artifact_path: Option<&str>,
) -> Result<Map<String, Value>, AppError> {
    let root = data.as_object().cloned().unwrap_or_default();
    if action == "artifact-download" {
        return Ok(root);
    }
    let artifacts = root
        .get("calculationBundle")
        .and_then(Value::as_object)
        .and_then(|b| b.get("artifacts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let requested = required_id(artifact_path, "--artifact-path")?;
    let selected = artifacts.iter().find_map(|a| {
        let obj = a.as_object()?;
        if obj.get("path").and_then(Value::as_str) == Some(requested.as_str()) {
            Some(obj.clone())
        } else {
            None
        }
    });
    match selected {
        Some(obj) => Ok(obj),
        None => {
            let candidates: Vec<String> = artifacts
                .iter()
                .filter_map(|a| {
                    a.as_object()
                        .and_then(|o| o.get("path"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .take(20)
                .collect();
            Err(AppError::cli_with_details(
                "LCA_RELEASE_CALCULATION_ARTIFACT_NOT_FOUND",
                format!("Calculation Bundle artifact not found: {requested}"),
                2,
                json!({ "candidates": candidates, "total": artifacts.len() }),
            ))
        }
    }
}

fn write_download(
    action: &str,
    flags: &ReleaseFlags,
    data: &Value,
    cwd: &Path,
    transport: &dyn HttpTransport,
) -> Result<(Value, Map<String, Value>), AppError> {
    let output_path = required_path(cwd, flags.output_path.as_deref(), "--output")?;
    let selected = select_download(action, data, flags.artifact_path.as_deref())?;
    let signed_url = required_string(selected.get("signedDownloadUrl"), "signedDownloadUrl")?;
    let expected_sha = required_string(selected.get("sha256"), "sha256")?;
    let Some(expected_size) = safe_non_negative_u64(selected.get("byteSize")) else {
        return Err(AppError::cli(
            "LCA_RELEASE_DOWNLOAD_SIZE_INVALID",
            "Download metadata contains an invalid byteSize.",
            1,
        ));
    };
    let bytes = download_bytes(&signed_url, flags.timeout_ms, transport, expected_size)?;
    if bytes.len() as u64 != expected_size {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH",
            "Downloaded artifact byte size differs from the durable reference.",
            1,
            json!({ "expected": expected_size, "actual": bytes.len() }),
        ));
    }
    let observed_sha = sha256_hex(&bytes);
    if observed_sha != expected_sha {
        return Err(AppError::cli_with_details(
            "LCA_RELEASE_DOWNLOAD_HASH_MISMATCH",
            "Downloaded artifact SHA-256 differs from the durable reference.",
            1,
            json!({ "expected": expected_sha, "actual": observed_sha }),
        ));
    }
    let media_type = selected
        .get("mediaType")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream");
    let output = write_output(&output_path, &bytes, media_type, flags.force)?;
    Ok((output, selected))
}

fn next_commands_for(action: &str, data: &Value) -> Vec<String> {
    let run_id = data
        .as_object()
        .and_then(|o| o.get("releaseRunId"))
        .and_then(Value::as_str)
        .unwrap_or("<run-id>");
    match action {
        "prepare" => vec![
            "tiangong-lca release upload --input ./release-upload.json --output ./upload-receipt.json"
                .to_string(),
        ],
        "finalize" => vec![
            "tiangong-lca release approve --input ./release-approval.json --json".to_string(),
        ],
        "approve" => vec![
            "tiangong-lca release publish --input ./release-publish.json --json".to_string(),
        ],
        "publish" => vec![
            "tiangong-lca release readback-verify --input ./release-readback.json --json"
                .to_string(),
        ],
        "readback-verify" => {
            vec![format!(
                "tiangong-lca release status --release-run-id {run_id} --json"
            )]
        }
        "unpublish" => vec!["tiangong-lca release current --json".to_string()],
        "calculation-bundle" => vec![
            "tiangong-lca release calculation-artifact --package-id <package-id> --artifact-path <path> --output ./result.jsonl.gz"
                .to_string(),
        ],
        _ => Vec::new(),
    }
}

fn summarize(action: &str, data: &Value) -> Value {
    let rec = data.as_object();
    if action == "calculation-bundle" {
        let bundle = rec
            .and_then(|o| o.get("calculationBundle"))
            .and_then(Value::as_object);
        let scope = bundle
            .and_then(|b| b.get("manifest"))
            .and_then(Value::as_object)
            .and_then(|m| m.get("scope"))
            .and_then(Value::as_object);
        let artifact_count = bundle
            .and_then(|b| b.get("artifacts"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        return json!({
            "packageId": rec.and_then(|o| o.get("packageId")).cloned().unwrap_or(Value::Null),
            "calculationId": bundle.and_then(|b| b.get("calculationId")).cloned().unwrap_or(Value::Null),
            "bundleContentHash": bundle.and_then(|b| b.get("bundleContentHash")).cloned().unwrap_or(Value::Null),
            "processCount": scope.and_then(|s| s.get("processCount")).cloned().unwrap_or(Value::Null),
            "artifactCount": artifact_count,
        });
    }
    json!({
        "releaseRunId": rec.and_then(|o| o.get("releaseRunId")).cloned().unwrap_or(Value::Null),
        "releaseVersion": rec.and_then(|o| o.get("releaseVersion")).cloned().unwrap_or(Value::Null),
        "status": rec.and_then(|o| o.get("status")).cloned().unwrap_or_else(|| json!("completed")),
    })
}

fn render_lca_release_report(report: &Value) -> String {
    let action = report["action"].as_str().unwrap();
    let status = report["status"].as_str().unwrap();
    let complete = report["complete"].as_bool().unwrap();
    let mut lines = vec![
        format!("LCA release {action}: {status}"),
        String::new(),
        "Summary:".to_string(),
    ];
    for (k, v) in report["summary"].as_object().unwrap() {
        let rendered = match v.as_str() {
            Some(s) => s.to_string(),
            None => serde_json::to_string(v).unwrap(),
        };
        lines.push(format!("- {k}: {rendered}"));
    }
    lines.push(format!("- complete: {complete}"));
    if let Some(out) = report.get("output").and_then(Value::as_object) {
        lines.push(format!(
            "- output: {} ({})",
            out["path"].as_str().unwrap(),
            out["sha256"].as_str().unwrap()
        ));
    }
    lines.push(String::new());
    lines.push("Next:".to_string());
    let next_cmds = report["nextCommands"].as_array().unwrap();
    if next_cmds.is_empty() {
        lines.push("- none".to_string());
    } else {
        for cmd in next_cmds {
            lines.push(format!("- {}", cmd.as_str().unwrap()));
        }
    }
    format!("{}\n", lines.join("\n"))
}

fn run_lca_release(
    action: &str,
    flags: &ReleaseFlags,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<Value, AppError> {
    let runtime = require_supabase_rest_runtime(env, cwd)?;
    let url = format!("{}/{COMMAND_ENDPOINT}", runtime.functions_base_url);
    if action == "upload" {
        return run_upload(flags, &runtime, &url, cwd, offline, transport);
    }

    let (body, input_path) = build_command_payload(action, flags, cwd)?;
    if flags.dry_run {
        return Ok(json!({
            "schemaVersion": "tiangong.cli.lca-release.v1",
            "action": action,
            "status": "planned",
            "complete": false,
            "summary": { "inputPath": input_path },
            "request": {
                "method": "POST",
                "url": url,
                "headers": { "Authorization": "Bearer ****", "apikey": "****" },
                "body": body,
            },
            "warnings": [],
            "nextCommands": [],
        }));
    }

    assert_online(offline)?;
    let session = resolve_user_session(
        &runtime,
        transport,
        flags.timeout_ms,
        false,
        SystemTime::now(),
    )?;
    let envelope = invoke_command(
        &url,
        &runtime.publishable_key,
        &session.access_token,
        &body,
        flags.timeout_ms,
        transport,
    )?;
    let data = envelope.get("data").cloned().unwrap();

    if matches!(action, "artifact-download" | "calculation-artifact") {
        let (output, selected) = write_download(action, flags, &data, cwd, transport)?;
        return Ok(json!({
            "schemaVersion": "tiangong.cli.lca-release.v1",
            "action": action,
            "status": "completed",
            "complete": true,
            "summary": {
                "artifactId": selected.get("artifactId").cloned().unwrap_or(Value::Null),
                "artifactPath": selected.get("path").cloned().unwrap_or(Value::Null),
            },
            "output": output,
            "warnings": [],
            "nextCommands": [],
        }));
    }

    let output = if action == "calculation-bundle" {
        let out_path = required_path(cwd, flags.output_path.as_deref(), "--output")?;
        Some(write_json_output(&out_path, &data, flags.force)?)
    } else if let Some(ref out_raw) = flags.output_path {
        let out_path = resolve_path(cwd, out_raw);
        Some(write_json_output(&out_path, &data, flags.force)?)
    } else {
        None
    };

    let mut report = Map::new();
    report.insert(
        "schemaVersion".to_string(),
        json!("tiangong.cli.lca-release.v1"),
    );
    report.insert("action".to_string(), json!(action));
    report.insert("status".to_string(), json!("completed"));
    report.insert("complete".to_string(), json!(true));
    report.insert("summary".to_string(), summarize(action, &data));
    if let Some(out) = output {
        report.insert("output".to_string(), out);
    } else {
        report.insert("data".to_string(), data.clone());
    }
    report.insert("warnings".to_string(), json!([]));
    report.insert(
        "nextCommands".to_string(),
        json!(next_commands_for(action, &data)),
    );
    Ok(Value::Object(report))
}

fn legacy_release_error(err: AppError, emit_json_stdout: bool) -> CliResult {
    let mut err_obj = Map::new();
    err_obj.insert("code".to_string(), json!(err.code));
    err_obj.insert("message".to_string(), json!(err.message));
    if let Some(det) = err.details {
        err_obj.insert("details".to_string(), *det);
    }
    let payload = json!({ "error": Value::Object(err_obj) });
    let serialized = format!("{}\n", serde_json::to_string(&payload).unwrap());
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

pub fn run_release_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    emit_json_stdout: bool,
    transport: &dyn HttpTransport,
) -> CliResult {
    let subcommand = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let Some(sub) = subcommand else {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_lca_release_help()),
            stderr: String::new(),
        };
    };

    let run = (|| -> Result<CliResult, AppError> {
        let flags = parse_release_flags(&args[1..])?;
        if flags.help {
            return Ok(CliResult {
                exit_code: 0,
                stdout: format!("{}\n", render_lca_release_help()),
                stderr: String::new(),
            });
        }
        if !LCA_RELEASE_ACTIONS.contains(&sub) {
            return Err(AppError::cli_with_details(
                "LCA_RELEASE_ACTION_UNSUPPORTED",
                format!("Unsupported release action: {sub}"),
                2,
                json!({ "actions": LCA_RELEASE_ACTIONS }),
            ));
        }
        let mut effective_env = env.clone();
        if let Some(ref base_url) = flags.api_base_url {
            effective_env.insert("TIANGONG_LCA_API_BASE_URL".to_string(), base_url.clone());
        }
        let report = run_lca_release(sub, &flags, cwd, &effective_env, offline, transport)?;
        Ok(CliResult {
            exit_code: 0,
            stdout: if flags.json {
                stringify_json(&report, true)
            } else {
                render_lca_release_report(&report)
            },
            stderr: String::new(),
        })
    })();

    match run {
        Ok(res) => res,
        Err(err) => legacy_release_error(err, emit_json_stdout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::RawHttpResponse;
    use std::sync::{Arc, Mutex};

    const RUN_ID: &str = "11111111-1111-4111-8111-111111111111";
    const PKG_ID: &str = "22222222-2222-4222-8222-222222222222";
    const ART_ID: &str = "33333333-3333-4333-8333-333333333333";
    const UID: &str = "44444444-4444-4444-8444-444444444444";

    fn s_args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    fn mk_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-release-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn base_env(dir: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999".to_string(),
            ),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "sb_pub".to_string(),
            ),
            (
                "TIANGONG_LCA_AUTH_MODE".to_string(),
                "access-token".to_string(),
            ),
            (
                "TIANGONG_LCA_ACCESS_TOKEN".to_string(),
                "tok-secret".to_string(),
            ),
            ("HOME".to_string(), dir.to_string_lossy().into_owned()),
        ])
    }

    type Handler = Box<
        dyn Fn(
                &str,
                &str,
                &[(String, String)],
                Option<&[u8]>,
                HttpRequestOptions,
            ) -> Result<RawHttpResponse, AppError>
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
            o: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            (self.0)(m, u, h, b, o)
        }
    }

    fn json_resp(status: u16, body: Value) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    type UploadFixtureItem = (String, String, PathBuf, String, usize);

    fn make_upload_fixture(dir: &Path) -> (PathBuf, Vec<UploadFixtureItem>) {
        let mut items = Vec::new();
        for (idx, pair) in REQUIRED_UPLOAD_PAIRS.iter().enumerate() {
            let (prof, fmt) = pair.split_once(':').unwrap();
            let bytes = format!("zip-bytes-{idx}").into_bytes();
            let fpath = dir.join(format!("{idx}.zip"));
            fs::write(&fpath, &bytes).unwrap();
            items.push((
                prof.to_string(),
                fmt.to_string(),
                fpath,
                sha256_hex(&bytes),
                bytes.len(),
            ));
        }
        let input_path = dir.join("upload.json");
        let reordered = [&items[3], &items[1], &items[0], &items[2]];
        let arts: Vec<Value> = reordered
            .iter()
            .enumerate()
            .map(|(i, (prof, fmt, fpath, sha, sz))| {
                let p_str = if i == 2 {
                    "0.zip".to_string()
                } else {
                    fpath.to_string_lossy().into_owned()
                };
                json!({
                    "profileId": prof,
                    "format": fmt,
                    "path": p_str,
                    "sha256": sha,
                    "byteSize": sz,
                    "mediaType": "application/zip",
                })
            })
            .collect();
        fs::write(
            &input_path,
            serde_json::to_string(&json!({
                "releaseRunId": RUN_ID,
                "publishPlanHash": "a".repeat(64),
                "artifacts": arts,
            }))
            .unwrap(),
        )
        .unwrap();
        (input_path, items)
    }

    #[test]
    fn release_help_flags_dry_run_all_actions_and_errors_cover_all_branches() {
        let dir = mk_dir("main");
        let env = base_env(&dir);
        let noop_http = FnHttp(Box::new(|_, _, _, _, _| {
            Err(AppError::cli("UNEXPECTED", "unexpected", 1))
        }));

        // Help & flag parsing
        assert_eq!(
            run_release_command(&[], &dir, &env, false, false, &noop_http).exit_code,
            0
        );
        assert_eq!(
            run_release_command(&s_args(&["--help"]), &dir, &env, false, false, &noop_http)
                .exit_code,
            0
        );
        assert_eq!(
            run_release_command(
                &s_args(&["prepare", "-h"]),
                &dir,
                &env,
                false,
                false,
                &noop_http
            )
            .exit_code,
            0
        );
        for bad in [
            vec!["prepare", "--unknown"],
            vec!["prepare", "--input"],
            vec!["prepare", "extra-pos"],
            vec!["prepare", "--timeout-ms", "0"],
            vec!["prepare", "--timeout-ms", "abc"],
            vec!["bogus-action", "--json"],
            vec!["prepare"],
            vec!["status"],
            vec!["calculation-bundle"],
            vec!["artifact-download"],
        ] {
            let r = run_release_command(&s_args(&bad), &dir, &env, false, true, &noop_http);
            assert_eq!(r.exit_code, 2, "bad={bad:?}");
            assert!(!r.stdout.is_empty());
        }
        // Non-json error emits empty stdout
        let r_err_plain =
            run_release_command(&s_args(&["bogus"]), &dir, &env, false, false, &noop_http);
        assert_eq!(r_err_plain.exit_code, 2);
        assert!(r_err_plain.stdout.is_empty());

        // Input read errors: missing file, directory (non-NotFound), invalid JSON, non-object JSON
        assert_eq!(
            read_object_input(&dir, Some("missing.json"))
                .unwrap_err()
                .code,
            "INPUT_NOT_FOUND"
        );
        let sub_dir = dir.join("is-dir");
        fs::create_dir_all(&sub_dir).unwrap();
        assert_eq!(
            read_object_input(&dir, Some(sub_dir.to_str().unwrap()))
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        let bad_json = dir.join("bad.json");
        fs::write(&bad_json, "{").unwrap();
        assert_eq!(
            read_object_input(&dir, Some(bad_json.to_str().unwrap()))
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        let arr_json = dir.join("arr.json");
        fs::write(&arr_json, "[]").unwrap();
        assert_eq!(
            read_object_input(&dir, Some(arr_json.to_str().unwrap()))
                .unwrap_err()
                .code,
            "LCA_RELEASE_INPUT_OBJECT_REQUIRED"
        );

        // Dry-run across all 11 direct actions (including --base-url, --timeout-ms=, publish stripping credentialFingerprint)
        let cmd_in = dir.join("cmd.json");
        fs::write(
            &cmd_in,
            serde_json::to_string(&json!({"releaseRunId": RUN_ID, "credentialFingerprint": "x"}))
                .unwrap(),
        )
        .unwrap();
        for action in LCA_RELEASE_ACTIONS {
            if *action == "upload" {
                continue;
            }
            let r = run_release_command(
                &s_args(&[
                    action,
                    "--input",
                    cmd_in.to_str().unwrap(),
                    "--release-run-id",
                    RUN_ID,
                    "--package-id",
                    PKG_ID,
                    "--artifact-id",
                    ART_ID,
                    "--base-url=http://127.0.0.1:9999",
                    "--timeout-ms=5000",
                    "--dry-run",
                    "--json",
                ]),
                &dir,
                &env,
                true,
                true,
                &noop_http,
            );
            assert_eq!(r.exit_code, 0, "dry-run action={action}");
            let v: Value = serde_json::from_str(&r.stdout).unwrap();
            assert_eq!(v["status"], "planned");
            assert!(!r.stdout.contains("tok-secret"));
            if *action == "publish" {
                assert!(v["request"]["body"].get("credentialFingerprint").is_none());
            }
        }
        // Human text rendering for dry-run
        let r_human_dry = run_release_command(
            &s_args(&["current", "--dry-run"]),
            &dir,
            &env,
            true,
            false,
            &noop_http,
        );
        assert_eq!(r_human_dry.exit_code, 0);
        assert!(r_human_dry.stdout.contains("- none"));

        // Upload dry-run + validation errors
        let (up_in, _) = make_upload_fixture(&dir);
        let up_out = dir.join("receipt.json");
        let r_up_dry = run_release_command(
            &s_args(&[
                "upload",
                "--input",
                up_in.to_str().unwrap(),
                "--output",
                up_out.to_str().unwrap(),
                "--dry-run",
                "--json",
            ]),
            &dir,
            &env,
            true,
            true,
            &noop_http,
        );
        assert_eq!(r_up_dry.exit_code, 0);
        let up_dry_v: Value = serde_json::from_str(&r_up_dry.stdout).unwrap();
        assert_eq!(up_dry_v["summary"]["artifactCount"], 4);

        let dummy_path = dir.join("dummy.json");
        assert_eq!(
            parse_local_upload_artifacts(&Map::new(), &dummy_path)
                .err()
                .unwrap()
                .code,
            "LCA_RELEASE_UPLOAD_ARTIFACTS_REQUIRED"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [1]}).as_object().unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_ARTIFACT_INVALID"
        );
        let z0 = dir.join("0.zip");
        let z0_bytes = fs::read(&z0).unwrap();
        let z0_sha = sha256_hex(&z0_bytes);
        let mk_art = |sha: &str, sz: Value, mt: &str, p: &str| {
            json!({
                "profileId": "unit-process-full-closure.v1",
                "format": "tidas",
                "sha256": sha,
                "byteSize": sz,
                "mediaType": mt,
                "path": p,
            })
        };
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art("bad", json!(1), "application/zip", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_HASH_INVALID"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&z0_sha, json!(0), "application/zip", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_SIZE_INVALID"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&z0_sha, json!(z0_bytes.len()), "text/plain", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_MEDIA_TYPE_INVALID"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&z0_sha, json!(z0_bytes.len()), "application/zip", "missing.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_FILE_NOT_FOUND"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&z0_sha, json!(999), "application/zip", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_SIZE_MISMATCH"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&"b".repeat(64), json!(z0_bytes.len()), "application/zip", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_HASH_MISMATCH"
        );
        assert_eq!(
            parse_local_upload_artifacts(
                json!({"artifacts": [mk_art(&z0_sha, json!(z0_bytes.len()), "application/zip", "0.zip")]})
                    .as_object()
                    .unwrap(),
                &dummy_path
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_SET_INVALID"
        );
        // Unreadable file inside parse_local_upload_artifacts
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let nr = dir.join("nr.zip");
            fs::write(&nr, b"x").unwrap();
            fs::set_permissions(&nr, fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(
                parse_local_upload_artifacts(
                    json!({"artifacts": [mk_art(&sha256_hex(b"x"), json!(1), "application/zip", "nr.zip")]})
                        .as_object()
                        .unwrap(),
                    &dummy_path
                )
                .err()
                .unwrap()
                .code,
                "LCA_RELEASE_UPLOAD_FILE_NOT_FOUND"
            );
            fs::set_permissions(&nr, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(
            required_string(None, "f").unwrap_err().code,
            "LCA_RELEASE_FIELD_REQUIRED"
        );
        assert_eq!(safe_non_negative_u64(Some(&json!(u64::MAX))), None);

        // Live workflow, upload, calculation-bundle, calculation-artifact, artifact-download + every error branch
        let mode = Arc::new(Mutex::new("ok".to_string()));
        let mode_c = mode.clone();
        let dl_bytes = b"release-artifact-content".to_vec();
        let dl_sha = sha256_hex(&dl_bytes);
        let dl_bytes_c = dl_bytes.clone();
        let dl_sha_c = dl_sha.clone();
        let live_http = FnHttp(Box::new(move |method, url, _headers, body, opts| {
            let m = mode_c.lock().unwrap().clone();
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": "mgr@example.com"}),
                );
            }
            if url.contains("/storage/v1/object/upload/sign/") {
                assert_eq!(method, "PUT");
                if m == "put_net_err" {
                    return Err(AppError::cli("NET", "net boom", 1));
                }
                if m == "put_http_err" {
                    return json_resp(500, json!({"message": "storage down"}));
                }
                if m == "put_http_text_err" {
                    return Ok(RawHttpResponse {
                        status: 500,
                        headers: BTreeMap::new(),
                        body: b"oops".to_vec(),
                    });
                }
                return json_resp(200, json!({"Key": "lca_results/ok.zip"}));
            }
            if url.contains("/signed-download/") {
                if m == "dl_too_large_err" {
                    return Err(AppError::cli("REMOTE_RESPONSE_TOO_LARGE", "too big", 1));
                }
                if m == "dl_net_err" {
                    return Err(AppError::cli("REMOTE_REQUEST_FAILED", "net fail", 1));
                }
                if m == "dl_http_err" {
                    return json_resp(404, json!({"message": "missing"}));
                }
                if m == "dl_cl_mismatch" {
                    return Ok(RawHttpResponse {
                        status: 200,
                        headers: BTreeMap::from([(
                            "content-length".to_string(),
                            (dl_bytes_c.len() + 10).to_string(),
                        )]),
                        body: dl_bytes_c.clone(),
                    });
                }
                if m == "dl_short" {
                    return Ok(RawHttpResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: b"short".to_vec(),
                    });
                }
                if m == "dl_hash_bad" {
                    return Ok(RawHttpResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: vec![b'X'; dl_bytes_c.len()],
                    });
                }
                let _ = opts;
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([(
                        "content-length".to_string(),
                        dl_bytes_c.len().to_string(),
                    )]),
                    body: dl_bytes_c.clone(),
                });
            }
            if m == "bad_json" {
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: b"{".to_vec(),
                });
            }
            if m == "non_obj" {
                return json_resp(200, json!([]));
            }
            if m == "http_401" {
                return json_resp(
                    401,
                    json!({"ok": false, "code": "AUTH_DENIED", "message": "denied"}),
                );
            }
            if m == "http_500_minimal" {
                return json_resp(500, json!({}));
            }
            if m == "missing_ok" {
                return json_resp(200, json!({"data": {}}));
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let act = req["action"].as_str().unwrap();
            if act == "create_artifact_uploads" {
                let arts = req["artifacts"].as_array().unwrap();
                let mut resp_arts: Vec<Value> = arts
                    .iter()
                    .map(|a| {
                        let mut o = a.as_object().unwrap().clone();
                        o.insert("storageBucket".to_string(), json!("lca_results"));
                        o.insert(
                            "objectKey".to_string(),
                            json!(format!(
                                "lca-releases/{}/{}.zip",
                                o["profileId"].as_str().unwrap(),
                                o["format"].as_str().unwrap()
                            )),
                        );
                        o.insert("token".to_string(), json!("tok-upload-1"));
                        Value::Object(o)
                    })
                    .collect();
                if m == "up_not_arr" {
                    return json_resp(200, json!({"ok": true, "data": {}}));
                }
                if m == "up_short" {
                    resp_arts.pop();
                } else if m == "up_missing_pair" {
                    resp_arts[0]["format"] = json!("other");
                } else if m == "up_drift" {
                    resp_arts[0]["sha256"] = json!("f".repeat(64));
                }
                return json_resp(200, json!({"ok": true, "data": resp_arts}));
            }
            if act == "get_calculation_bundle" {
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "data": {
                            "packageId": PKG_ID,
                            "calculationBundle": {
                                "calculationId": "calc-1",
                                "bundleContentHash": "c".repeat(64),
                                "manifest": { "scope": { "processCount": 12 } },
                                "artifacts": [{
                                    "path": "chunks/lci-00000.jsonl.gz",
                                    "sha256": dl_sha_c,
                                    "byteSize": dl_bytes_c.len(),
                                    "mediaType": "application/gzip",
                                    "signedDownloadUrl": "http://127.0.0.1:9999/signed-download/chunk.gz?sig=1"
                                }]
                            }
                        }
                    }),
                );
            }
            if act == "create_artifact_download" {
                let sz_val = if m == "dl_bad_size_meta" {
                    json!(-1)
                } else {
                    json!(dl_bytes_c.len())
                };
                let url_val = if m == "dl_bad_url_parse" {
                    "not-a-url"
                } else if m == "dl_bad_url_scheme" {
                    "http://example.com/signed-download/x"
                } else {
                    "http://127.0.0.1:9999/signed-download/art.zip?sig=1"
                };
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "data": {
                            "artifactId": ART_ID,
                            "sha256": dl_sha_c,
                            "byteSize": sz_val,
                            "mediaType": "application/zip",
                            "signedDownloadUrl": url_val
                        }
                    }),
                );
            }
            json_resp(
                200,
                json!({
                    "ok": true,
                    "data": { "releaseRunId": RUN_ID, "releaseVersion": "1.0.0", "status": "ok" }
                }),
            )
        }));

        // Offline live call blocked
        assert_eq!(
            run_release_command(
                &s_args(&["current", "--json"]),
                &dir,
                &env,
                true,
                true,
                &live_http
            )
            .exit_code,
            69
        );

        // Live workflow commands (prepare, finalize, approve, publish, readback-verify, unpublish, status, current) + --output
        for action in [
            "prepare",
            "finalize",
            "approve",
            "publish",
            "readback-verify",
            "unpublish",
            "status",
            "current",
        ] {
            let r = run_release_command(
                &s_args(&[
                    action,
                    "--input",
                    cmd_in.to_str().unwrap(),
                    "--release-run-id",
                    RUN_ID,
                ]),
                &dir,
                &env,
                false,
                false,
                &live_http,
            );
            assert_eq!(r.exit_code, 0, "live action={action}");
        }
        let cur_out = dir.join("cur.json");
        assert_eq!(
            run_release_command(
                &s_args(&["current", "--output", cur_out.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            0
        );
        // Existing output without --force fails; with --force succeeds
        assert_eq!(
            run_release_command(
                &s_args(&["current", "--output", cur_out.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "current",
                    "--output",
                    cur_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            0
        );
        // Output write failure (target is existing directory with --force)
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "current",
                    "--output",
                    sub_dir.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            1
        );

        // Live upload success + human report + upload errors
        let r_up = run_release_command(
            &s_args(&[
                "upload",
                "--input",
                up_in.to_str().unwrap(),
                "--output",
                up_out.to_str().unwrap(),
            ]),
            &dir,
            &env,
            false,
            false,
            &live_http,
        );
        assert_eq!(r_up.exit_code, 0);
        assert!(r_up.stdout.contains("- output:"));
        let rec_text = fs::read_to_string(&up_out).unwrap();
        assert!(!rec_text.contains("tok-upload-1"));

        for m in [
            "up_not_arr",
            "up_short",
            "up_missing_pair",
            "up_drift",
            "put_net_err",
            "put_http_err",
            "put_http_text_err",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_eq!(
                run_release_command(
                    &s_args(&[
                        "upload",
                        "--input",
                        up_in.to_str().unwrap(),
                        "--output",
                        up_out.to_str().unwrap(),
                        "--force",
                        "--json",
                    ]),
                    &dir,
                    &env,
                    false,
                    true,
                    &live_http,
                )
                .exit_code,
                1,
                "upload err mode={m}"
            );
        }
        // Upload file disappears between parse and PUT read -> LCA_RELEASE_ARTIFACT_UPLOAD_FAILED
        *mode.lock().unwrap() = "ok".to_string();
        let vanish_dir = mk_dir("vanish");
        let (vanish_in, vanish_items) = make_upload_fixture(&vanish_dir);
        let vanish_f = vanish_items[0].2.clone();
        let vanish_http = FnHttp(Box::new(move |_, url, _, body, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": "mgr@example.com"}),
                );
            }
            let _ = fs::remove_file(&vanish_f);
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let resp_arts: Vec<Value> = req["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    let mut o = a.as_object().unwrap().clone();
                    o.insert("storageBucket".to_string(), json!("b"));
                    o.insert("objectKey".to_string(), json!("k.zip"));
                    o.insert("token".to_string(), json!("t"));
                    Value::Object(o)
                })
                .collect();
            json_resp(200, json!({"ok": true, "data": resp_arts}))
        }));
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    vanish_in.to_str().unwrap(),
                    "--output",
                    vanish_dir.join("r.json").to_str().unwrap(),
                    "--json",
                ]),
                &vanish_dir,
                &env,
                false,
                true,
                &vanish_http,
            )
            .exit_code,
            1
        );
        let _ = fs::remove_dir_all(&vanish_dir);

        // Live calculation-bundle, calculation-artifact, artifact-download + errors
        *mode.lock().unwrap() = "ok".to_string();
        let bundle_out = dir.join("bundle.json");
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "calculation-bundle",
                    "--package-id",
                    PKG_ID,
                    "--output",
                    bundle_out.to_str().unwrap(),
                    "--json",
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            0
        );
        let chunk_out = dir.join("chunk.gz");
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "calculation-artifact",
                    "--package-id",
                    PKG_ID,
                    "--artifact-path",
                    "chunks/lci-00000.jsonl.gz",
                    "--output",
                    chunk_out.to_str().unwrap(),
                    "--json",
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            0
        );
        assert_eq!(fs::read(&chunk_out).unwrap(), dl_bytes);
        // Calculation-artifact not found
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "calculation-artifact",
                    "--package-id",
                    PKG_ID,
                    "--artifact-path",
                    "chunks/missing.gz",
                    "--output",
                    dir.join("m.gz").to_str().unwrap(),
                    "--json",
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            2
        );
        // Artifact-download success + every download error mode
        let art_out = dir.join("art.zip");
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "artifact-download",
                    "--artifact-id",
                    ART_ID,
                    "--output",
                    art_out.to_str().unwrap(),
                    "--json",
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http,
            )
            .exit_code,
            0
        );
        for m in [
            "dl_bad_size_meta",
            "dl_bad_url_parse",
            "dl_bad_url_scheme",
            "dl_too_large_err",
            "dl_net_err",
            "dl_http_err",
            "dl_cl_mismatch",
            "dl_short",
            "dl_hash_bad",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_eq!(
                run_release_command(
                    &s_args(&[
                        "artifact-download",
                        "--artifact-id",
                        ART_ID,
                        "--output",
                        art_out.to_str().unwrap(),
                        "--force",
                        "--json",
                    ]),
                    &dir,
                    &env,
                    false,
                    true,
                    &live_http,
                )
                .exit_code,
                1,
                "dl mode={m}"
            );
        }
        // Remote envelope errors (bad_json, non_obj, http_401 -> exit 3, http_500_minimal, missing_ok)
        for (m, exp_exit) in [
            ("bad_json", 1),
            ("non_obj", 1),
            ("http_401", 3),
            ("http_500_minimal", 1),
            ("missing_ok", 1),
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert_eq!(
                run_release_command(
                    &s_args(&["current", "--json"]),
                    &dir,
                    &env,
                    false,
                    true,
                    &live_http
                )
                .exit_code,
                exp_exit,
                "env mode={m}"
            );
        }

        // Remaining coverage branches: noop_http call, write_output parent/open errors,
        // read_json_response details filter, invoke_command transport error, safe_* u64 None,
        // upload/download missing fields, summarize default status, bad runtime env, session error.
        assert!(
            noop_http
                .request_raw(
                    "GET",
                    "http://127.0.0.1",
                    &[],
                    None,
                    HttpRequestOptions {
                        timeout_ms: 1000,
                        max_bytes: None,
                        allow_redirects: false,
                    },
                )
                .is_err()
        );
        let reg_file = dir.join("reg.txt");
        fs::write(&reg_file, b"x").unwrap();
        assert_eq!(
            write_output(&reg_file.join("child.json"), b"a", "application/json", true)
                .unwrap_err()
                .code,
            "LCA_RELEASE_OUTPUT_WRITE_FAILED"
        );
        assert_eq!(
            write_output(Path::new("/"), b"a", "application/json", true)
                .unwrap_err()
                .code,
            "LCA_RELEASE_OUTPUT_WRITE_FAILED"
        );
        assert_eq!(
            write_output(&dir.join("bad\0name.json"), b"a", "application/json", true)
                .unwrap_err()
                .code,
            "LCA_RELEASE_OUTPUT_WRITE_FAILED"
        );
        assert_eq!(
            read_json_response(
                500,
                r#"{"ok":false,"details":{"k":1},"message":"boom"}"#,
                "http://127.0.0.1"
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_REMOTE_FAILED"
        );
        assert_eq!(
            read_json_response(
                500,
                r#"{"ok":false,"details":null,"message":"boom"}"#,
                "http://127.0.0.1"
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_REMOTE_FAILED"
        );
        assert!(
            invoke_command(
                "http://127.0.0.1",
                "pk",
                "tok",
                &json!({}),
                1000,
                &noop_http
            )
            .is_err()
        );
        assert_eq!(safe_positive_u64(None), None);
        assert_eq!(safe_positive_u64(Some(&json!("x"))), None);
        assert_eq!(safe_non_negative_u64(None), None);
        assert_eq!(safe_non_negative_u64(Some(&json!("x"))), None);
        for missing_key in ["profileId", "format", "sha256", "mediaType", "path"] {
            let mut art = mk_art(&z0_sha, json!(z0_bytes.len()), "application/zip", "0.zip");
            art.as_object_mut().unwrap().remove(missing_key);
            assert_eq!(
                parse_local_upload_artifacts(
                    json!({"artifacts": [art]}).as_object().unwrap(),
                    &dummy_path
                )
                .err()
                .unwrap()
                .code,
                "LCA_RELEASE_FIELD_REQUIRED"
            );
        }
        let valid_locals = parse_local_upload_artifacts(
            serde_json::from_str::<Value>(&fs::read_to_string(&up_in).unwrap())
                .unwrap()
                .as_object()
                .unwrap(),
            &up_in,
        )
        .unwrap();
        assert_eq!(
            parse_upload_response(
                json!({"data": [1, 2, 3, 4]}).as_object().unwrap(),
                &valid_locals
            )
            .err()
            .unwrap()
            .code,
            "LCA_RELEASE_UPLOAD_URL_MISSING"
        );
        for missing_key in ["storageBucket", "objectKey", "token"] {
            let mut arr: Vec<Value> = valid_locals
                .iter()
                .map(|a| {
                    json!({
                        "profileId": a.profile_id,
                        "format": a.format,
                        "sha256": a.sha256,
                        "byteSize": a.byte_size,
                        "mediaType": a.media_type,
                        "storageBucket": "b",
                        "objectKey": "k",
                        "token": "t",
                    })
                })
                .collect();
            arr[0].as_object_mut().unwrap().remove(missing_key);
            assert_eq!(
                parse_upload_response(
                    json!({"data": Value::Array(arr)}).as_object().unwrap(),
                    &valid_locals
                )
                .err()
                .unwrap()
                .code,
                "LCA_RELEASE_FIELD_REQUIRED"
            );
        }
        // Upload missing input/output/releaseRunId/publishPlanHash/bad artifacts/offline/session/invoke/error-key/write-err
        assert_eq!(
            run_release_command(
                &s_args(&["upload", "--json"]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_release_command(
                &s_args(&["upload", "--input", up_in.to_str().unwrap(), "--json"]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        let up_no_run = dir.join("up-no-run.json");
        fs::write(&up_no_run, r#"{"publishPlanHash":"h","artifacts":[]}"#).unwrap();
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_no_run.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        let up_no_plan = dir.join("up-no-plan.json");
        fs::write(
            &up_no_plan,
            format!(r#"{{"releaseRunId":"{RUN_ID}","artifacts":[]}}"#),
        )
        .unwrap();
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_no_plan.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        let up_bad_arts = dir.join("up-bad-arts.json");
        fs::write(
            &up_bad_arts,
            format!(r#"{{"releaseRunId":"{RUN_ID}","publishPlanHash":"h"}}"#),
        )
        .unwrap();
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_bad_arts.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_in.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                true,
                true,
                &live_http
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_in.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &noop_http
            )
            .exit_code,
            1
        );
        *mode.lock().unwrap() = "http_500_minimal".to_string();
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_in.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            1
        );
        let err_key_http = FnHttp(Box::new(|method, url, _, body, _| {
            if url.contains("/auth/v1/user") {
                return json_resp(
                    200,
                    json!({"id": UID, "role": "authenticated", "email": "mgr@example.com"}),
                );
            }
            if method == "PUT" {
                return json_resp(500, json!({"error": "storage error field"}));
            }
            let req: Value = serde_json::from_slice(body.unwrap()).unwrap();
            let resp_arts: Vec<Value> = req["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    let mut o = a.as_object().unwrap().clone();
                    o.insert("storageBucket".to_string(), json!("b"));
                    o.insert("objectKey".to_string(), json!("k.zip"));
                    o.insert("token".to_string(), json!("t"));
                    Value::Object(o)
                })
                .collect();
            json_resp(200, json!({"ok": true, "data": resp_arts}))
        }));
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_in.to_str().unwrap(),
                    "--output",
                    up_out.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &err_key_http
            )
            .exit_code,
            1
        );
        *mode.lock().unwrap() = "ok".to_string();
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "upload",
                    "--input",
                    up_in.to_str().unwrap(),
                    "--output",
                    sub_dir.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            1
        );

        // select_download & write_download edge branches
        assert_eq!(
            select_download("calculation-artifact", &json!({}), None)
                .unwrap_err()
                .code,
            "LCA_RELEASE_ID_REQUIRED"
        );
        assert_eq!(
            select_download(
                "calculation-artifact",
                &json!({"calculationBundle": {"artifacts": [1]}}),
                Some("x")
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_CALCULATION_ARTIFACT_NOT_FOUND"
        );
        let dl_flags_no_out = parse_release_flags(&[]).unwrap();
        assert_eq!(
            write_download(
                "artifact-download",
                &dl_flags_no_out,
                &json!({}),
                &dir,
                &live_http
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_PATH_REQUIRED"
        );
        let dl_flags_ok =
            parse_release_flags(&s_args(&["--output", art_out.to_str().unwrap()])).unwrap();
        assert_eq!(
            write_download(
                "artifact-download",
                &dl_flags_ok,
                &json!({}),
                &dir,
                &live_http
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_FIELD_REQUIRED"
        );
        assert_eq!(
            write_download(
                "artifact-download",
                &dl_flags_ok,
                &json!({"signedDownloadUrl": "http://127.0.0.1:9999/signed-download/x"}),
                &dir,
                &live_http
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_FIELD_REQUIRED"
        );
        assert_eq!(
            write_download(
                "artifact-download",
                &dl_flags_ok,
                &json!({
                    "signedDownloadUrl": "http://127.0.0.1:9999/signed-download/x",
                    "sha256": dl_sha,
                    "byteSize": dl_bytes.len(),
                }),
                &dir,
                &live_http
            )
            .unwrap_err()
            .code,
            "LCA_RELEASE_OUTPUT_EXISTS"
        );
        assert_eq!(summarize("current", &json!({}))["status"], "completed");

        // run_lca_release edge branches: invalid env, session fail, calculation-bundle missing/bad output
        let mut bad_env = BTreeMap::new();
        bad_env.insert(
            "TIANGONG_LCA_API_BASE_URL".to_string(),
            "https://custom.invalid".to_string(),
        );
        assert_eq!(
            run_release_command(
                &s_args(&["current", "--json"]),
                &dir,
                &bad_env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_release_command(
                &s_args(&["current", "--json"]),
                &dir,
                &env,
                false,
                true,
                &noop_http
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_release_command(
                &s_args(&["calculation-bundle", "--package-id", PKG_ID, "--json"]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_release_command(
                &s_args(&[
                    "calculation-bundle",
                    "--package-id",
                    PKG_ID,
                    "--output",
                    sub_dir.to_str().unwrap(),
                    "--force",
                    "--json"
                ]),
                &dir,
                &env,
                false,
                true,
                &live_http
            )
            .exit_code,
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
