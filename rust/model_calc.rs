use flate2::read::GzDecoder;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, ParsedOptions,
    attach_reply_template, command_failure, json_f64, optional_text, parse_strict_options,
    read_command_input_from, render_result, require_json_object, require_json_text, require_text,
    resolve_cli_state_directory, resolve_path, sha256_hex, shell_argument,
    strip_windows_verbatim_prefix, write_command_output, write_private_file_atomic,
};
use crate::{CliResult, NextAction};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

const KNOWN_ENGINE_CODES: &[&str] = &[
    "local_mode_conflict",
    "local_input_required",
    "local_output_required",
    "local_output_exists",
    "local_input_bytes_limit",
    "local_preflight_blocked",
    "local_static_cache_required",
    "local_jobs_invalid",
    "local_batch_manifest_invalid",
    "local_batch_schema_invalid",
    "local_batch_items_invalid",
    "local_batch_item_id_invalid",
    "local_batch_duplicate_id",
    "local_batch_duplicate_output",
    "local_batch_input_budget_exceeded",
    "local_batch_incomplete",
    "local_resource_setting_invalid",
    "local_timeout_invalid",
    "local_input_schema",
    "local_input_budget",
    "local_document_limit",
    "local_method_selection",
    "local_model_required",
    "local_duplicate_dataset",
    "local_duplicate_background",
    "local_unused_background",
    "local_background_incomplete",
    "local_background_result_mismatch",
    "local_background_reference",
    "local_background_duplicate_inventory",
    "local_nonfinite_inventory",
    "local_inventory_direction",
    "local_dataset_kind",
    "local_required_text",
    "study_unlinked_exchange",
    "study_exact_method_missing",
    "study_duplicate_method",
    "study_method_limit",
];

const ALL_RESULT_KINDS: &[&str] = &["activities", "lci", "lcia", "contributions"];

pub struct ModelEngineOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub trait ModelEngineRunner {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        timeout_ms: u64,
    ) -> Result<ModelEngineOutput, AppError>;
}

pub struct SystemModelEngineRunner;

impl ModelEngineRunner for SystemModelEngineRunner {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        timeout_ms: u64,
    ) -> Result<ModelEngineOutput, AppError> {
        let mut child = Command::new(executable)
            .args(args)
            .env_clear()
            .envs(env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| {
                AppError::input(
                    "MODEL_RUNTIME_CHECK_FAILED",
                    "Failed to spawn local model_calculate executable.",
                )
            })?;
        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stderr_pipe = child.stderr.take().unwrap();
        let out_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });
        let err_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let status = loop {
            if let Ok(Some(st)) = child.try_wait() {
                break st.code();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(5));
        };
        let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
        let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();
        Ok(ModelEngineOutput {
            status,
            stdout,
            stderr,
        })
    }
}

pub struct ModelCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub is_windows: bool,
    pub package_root: Option<&'a Path>,
    pub stdin: &'a mut dyn Read,
    pub runner: &'a dyn ModelEngineRunner,
    pub http_transport: &'a dyn crate::supabase_http::HttpTransport,
}

pub enum ModelActionOutcome {
    Early(CliResult),
    Continue {
        value: Box<CommandResult>,
        artifact: Value,
        input_path: Option<String>,
    },
}

fn input_err_cat(code: &str, msg: impl Into<String>, cat: CommandErrorCategory) -> AppError {
    AppError {
        code: code.to_string(),
        message: msg.into(),
        category: Some(cat),
        exit_code: None,
        is_input: true,
        details: None,
    }
}

fn validate_threads(raw: Option<&str>, label: &str) -> Result<Option<u64>, AppError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let parsed = s
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| (1..=64).contains(&n));
    parsed.map(Some).ok_or_else(|| {
        AppError::input(
            "CALCULATION_RESOURCE_INVALID",
            format!("{label} must be an integer from 1 to 64."),
        )
    })
}

fn validate_run_limits(
    timeout: Option<&str>,
    max_bytes: Option<u64>,
) -> Result<(u64, u64), AppError> {
    let t = match timeout {
        None => 120_000,
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&n| (1..=2_147_483_647).contains(&n))
            .ok_or_else(|| {
                AppError::input(
                    "CALCULATION_RESOURCE_INVALID",
                    "timeout-ms must be 1..2147483647; maxInputBytes must be a positive safe integer.",
                )
            })?,
    };
    let mb = max_bytes.unwrap_or(4 * 1024 * 1024);
    if mb == 0 || mb > 9_007_199_254_740_991 {
        return Err(AppError::input(
            "CALCULATION_RESOURCE_INVALID",
            "timeout-ms must be 1..2147483647; maxInputBytes must be a positive safe integer.",
        ));
    }
    Ok((t, mb))
}

fn model_runtime_env(env: &BTreeMap<String, String>, threads: u64) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "TMPDIR",
        "TMP",
        "TEMP",
        "SystemRoot",
        "SYSTEMROOT",
        "WINDIR",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
    ] {
        if let Some(v) = env.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    let lim = threads.to_string();
    out.insert("OPENBLAS_NUM_THREADS".to_string(), lim.clone());
    out.insert("OMP_NUM_THREADS".to_string(), lim.clone());
    out.insert("RAYON_NUM_THREADS".to_string(), lim);
    out
}

fn model_runtime_file(env: &BTreeMap<String, String>, cwd: &Path) -> PathBuf {
    resolve_cli_state_directory(env, cwd).join("model-runtime.json")
}

fn read_model_runtime(
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<Map<String, Value>, AppError> {
    let file = model_runtime_file(env, cwd);
    if !file.exists() {
        return Ok(Map::new());
    }
    let invalid = || {
        input_err_cat(
            "MODEL_RUNTIME_CONFIG_INVALID",
            "Model runtime configuration is invalid. Run setup model-calculation with explicit --engine and --static-cache to replace it.",
            CommandErrorCategory::Environment,
        )
    };
    let text = fs::read_to_string(&file).map_err(|_| invalid())?;
    let parsed: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    let obj = parsed.as_object().ok_or_else(invalid)?;
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || !obj.get("engine").is_some_and(Value::is_string)
        || !obj.get("staticCache").is_some_and(Value::is_string)
    {
        return Err(invalid());
    }
    Ok(obj.clone())
}

fn resolve_model_runtime(
    engine_opt: Option<&str>,
    cache_opt: Option<&str>,
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<(String, PathBuf), AppError> {
    let explicit_engine =
        engine_opt.or_else(|| env.get("TIANGONG_LCA_MODEL_ENGINE").map(String::as_str));
    let explicit_cache = cache_opt.or_else(|| {
        env.get("TIANGONG_LCA_MODEL_STATIC_CACHE")
            .map(String::as_str)
    });
    let saved = if explicit_engine.is_some() && explicit_cache.is_some() {
        Map::new()
    } else {
        read_model_runtime(env, cwd)?
    };
    let engine = explicit_engine.or_else(|| saved.get("engine").and_then(Value::as_str));
    let cache = explicit_cache.or_else(|| saved.get("staticCache").and_then(Value::as_str));
    let (Some(eng), Some(sc)) = (engine, cache) else {
        return Err(input_err_cat(
            "MODEL_RUNTIME_NOT_CONFIGURED",
            "Run setup model-calculation --install <trusted-package-directory> (macOS ARM64, Linux glibc x64/ARM64, Windows x64), or configure an existing installation with --engine <executable> --static-cache <directory>.",
            CommandErrorCategory::Environment,
        ));
    };
    let eng_trimmed = eng.trim();
    let sc_trimmed = sc.trim();
    if eng_trimmed.is_empty() || sc_trimmed.is_empty() {
        return Err(AppError::input(
            "VALUE_REQUIRED",
            "engine and static-cache must be non-empty strings.",
        ));
    }
    Ok((eng_trimmed.to_string(), resolve_path(cwd, sc_trimmed)))
}

fn setup_model_runtime(
    engine_opt: Option<&str>,
    cache_opt: Option<&str>,
    check_only: bool,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    runner: &dyn ModelEngineRunner,
) -> Result<Value, AppError> {
    let (engine, static_cache) = resolve_model_runtime(engine_opt, cache_opt, env, cwd)?;
    let args = vec![
        "--check".to_string(),
        "--static-cache".to_string(),
        static_cache.to_string_lossy().into_owned(),
    ];
    let run = runner.run(&engine, &args, &model_runtime_env(env, 1), 120_000);
    let report = match run {
        Ok(out) if out.status == Some(0) => out,
        _ => {
            return Err(input_err_cat(
                "MODEL_RUNTIME_CHECK_FAILED",
                "Local engine or LCIA factor-cache check failed. Check the executable, its native dependencies and the complete factor directory. No configuration was changed.",
                CommandErrorCategory::Environment,
            ));
        }
    };
    let cap_err = || {
        input_err_cat(
            "MODEL_RUNTIME_UNSUPPORTED",
            "Selected engine does not expose the required Model calculation capability. Use a compatible model_calculate distribution.",
            CommandErrorCategory::Environment,
        )
    };
    let parsed: Value = serde_json::from_str(&report.stdout).map_err(|_| cap_err())?;
    let mut cap = parsed.as_object().cloned().ok_or_else(cap_err)?;
    let valid_cap = cap.get("status").and_then(Value::as_str) == Some("ready")
        && cap.get("profile").and_then(Value::as_str) == Some("lca.model-local.v1")
        && cap.get("inputSchema").and_then(Value::as_str) == Some("lca.model-input.v1")
        && cap.get("characterization").and_then(Value::as_str) == Some("method-defined-sparse")
        && cap
            .get("methodCount")
            .and_then(Value::as_u64)
            .is_some_and(|n| n >= 1);
    if !valid_cap {
        return Err(cap_err());
    }
    let cfg_file = model_runtime_file(env, cwd);
    let static_cache_str = static_cache.to_string_lossy().into_owned();
    if !check_only {
        let saved_engine = if Path::new(&engine).is_absolute()
            || (!engine.contains('/') && !engine.contains('\\'))
        {
            engine.clone()
        } else {
            resolve_path(cwd, &engine).to_string_lossy().into_owned()
        };
        let cfg_text = serde_json::to_string(&json!({
            "schemaVersion": 1,
            "engine": saved_engine,
            "staticCache": static_cache_str,
        }))
        .unwrap();
        write_private_file_atomic(&cfg_file, &cfg_text, true).map_err(|_| {
            input_err_cat(
                "MODEL_RUNTIME_CHECK_FAILED",
                "Could not save model runtime configuration.",
                CommandErrorCategory::Environment,
            )
        })?;
    }
    cap.insert("engine".to_string(), json!(engine));
    cap.insert("staticCache".to_string(), json!(static_cache_str));
    cap.insert(
        "configurationFile".to_string(),
        json!(cfg_file.to_string_lossy().into_owned()),
    );
    cap.insert("configured".to_string(), json!(!check_only));
    cap.insert("downloaded".to_string(), json!(false));
    Ok(Value::Object(cap))
}

fn install_invalid(message: &str) -> AppError {
    input_err_cat(
        "MODEL_INSTALL_INVALID",
        message,
        CommandErrorCategory::Environment,
    )
}

fn validate_relative_ustar_path(raw: &str) -> Result<String, AppError> {
    if raw.is_empty()
        || raw.len() > 255
        || raw.contains('\\')
        || raw.contains(':')
        || raw.starts_with('/')
        || raw.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(install_invalid(
            "Runtime manifest has invalid portable file path.",
        ));
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() > 32
        || parts.iter().any(|p| {
            p.is_empty()
                || *p == "."
                || *p == ".."
                || p.ends_with('.')
                || p.ends_with(' ')
                || matches!(p.to_ascii_lowercase().as_str(), ".git" | ".npmrc" | ".ssh")
                || p.eq_ignore_ascii_case(".env")
                || p.to_ascii_lowercase().starts_with(".env.")
        })
    {
        return Err(install_invalid(
            "Runtime manifest has invalid portable file path.",
        ));
    }
    Ok(raw.to_string())
}

fn validate_sha256_hex(raw: &str) -> Result<String, AppError> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(install_invalid("Runtime manifest has invalid SHA-256."));
    }
    Ok(raw.to_string())
}

fn ustar_field(header: &[u8], start: usize, len: usize) -> Result<String, AppError> {
    let slice = &header[start..start + len];
    let end = match slice.iter().position(|&b| b == 0) {
        Some(pos) => {
            if slice[pos..].iter().any(|&b| b != 0) {
                return Err(install_invalid("USTAR text padding is invalid."));
            }
            pos
        }
        None => len,
    };
    String::from_utf8(slice[..end].to_vec())
        .map_err(|_| install_invalid("USTAR paths must be valid UTF-8."))
}

fn ustar_octal(slice: &[u8]) -> Result<u64, AppError> {
    let mut end = slice.len();
    while end > 0 && matches!(slice[end - 1], 0 | b' ') {
        end -= 1;
    }
    let digits = &slice[..end];
    if digits.is_empty() || !digits.iter().all(|b| (b'0'..=b'7').contains(b)) {
        return Err(install_invalid(
            "USTAR numeric fields must use bounded octal.",
        ));
    }
    u64::from_str_radix(std::str::from_utf8(digits).unwrap(), 8)
        .map_err(|_| install_invalid("USTAR numeric fields must use bounded octal."))
}

struct PackageFileSpec {
    path: String,
    bytes: u64,
    sha256: String,
    mode: u32,
}

fn extract_verified_ustar_gz(
    archive: &Path,
    root: &Path,
    files: &[PackageFileSpec],
) -> Result<(), AppError> {
    let expected_bytes: u64 = 1024
        + files
            .iter()
            .map(|f| 512 + f.bytes.div_ceil(512) * 512)
            .sum::<u64>();
    let gz_file = File::open(archive)
        .map_err(|_| install_invalid("Could not open Model runtime archive."))?;
    let mut decoder = GzDecoder::new(gz_file);
    let mut tar_bytes = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|_| install_invalid("Model runtime archive could not be decompressed."))?;
        if n == 0 {
            break;
        }
        if (tar_bytes.len() as u64) + (n as u64) > expected_bytes {
            return Err(install_invalid(
                "Decoded archive exceeds its exact inventory size.",
            ));
        }
        tar_bytes.extend_from_slice(&chunk[..n]);
    }
    if tar_bytes.len() as u64 != expected_bytes {
        return Err(install_invalid(
            "Decoded archive size does not match its inventory.",
        ));
    }
    fs::create_dir_all(root).map_err(|_| install_invalid("Could not create runtime directory."))?;
    let mut pos = 0usize;
    for spec in files {
        let header = &tar_bytes[pos..pos + 512];
        pos += 512;
        let checksum = ustar_octal(&header[148..156])?;
        let computed: u64 = header
            .iter()
            .enumerate()
            .map(|(i, &b)| u64::from(if (148..156).contains(&i) { b' ' } else { b }))
            .sum();
        if computed != checksum
            || &header[257..263] != b"ustar\0"
            || &header[263..265] != b"00"
            || !matches!(header[156], 0 | b'0')
        {
            return Err(install_invalid(
                "Runtime archives require regular-file USTAR entries only.",
            ));
        }
        let prefix = ustar_field(header, 345, 155)?;
        let name = ustar_field(header, 0, 100)?;
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let mode = ustar_octal(&header[100..108])? as u32;
        let size = ustar_octal(&header[124..136])?;
        let linkname = ustar_field(header, 157, 100)?;
        if relative != spec.path || mode != spec.mode || size != spec.bytes || !linkname.is_empty()
        {
            return Err(install_invalid(
                "Archive path, mode or size differs from its trusted inventory.",
            ));
        }
        let content_len = spec.bytes as usize;
        let content = &tar_bytes[pos..pos + content_len];
        pos += content_len;
        if sha256_hex(content) != spec.sha256 {
            return Err(install_invalid(
                "An extracted file does not match its trusted SHA-256.",
            ));
        }
        let out_path = root.join(&spec.path);
        let _ = out_path.parent().map(fs::create_dir_all);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(spec.mode);
        }
        opts.open(&out_path)
            .and_then(|mut f| f.write_all(content))
            .map_err(|_| install_invalid("Could not write extracted runtime file."))?;
        let padding = (512 - (content_len % 512)) % 512;
        if padding > 0 {
            if tar_bytes[pos..pos + padding].iter().any(|&b| b != 0) {
                return Err(install_invalid("USTAR file padding must be empty."));
            }
            pos += padding;
        }
    }
    if tar_bytes[pos..pos + 1024].iter().any(|&b| b != 0) {
        return Err(install_invalid(
            "Runtime archive has unexpected entries or trailing content.",
        ));
    }
    Ok(())
}

fn install_model_runtime_for_host(
    bundle: &str,
    host: &str,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    runner: &dyn ModelEngineRunner,
) -> Result<Value, AppError> {
    if !matches!(
        host,
        "darwin-arm64" | "linux-x64" | "linux-arm64" | "win32-x64"
    ) {
        return Err(install_invalid(
            "Local Model packages support macOS ARM64, Linux glibc x64/ARM64 and Windows x64. macOS Intel is unsupported.",
        ));
    }
    let executable = if host == "win32-x64" {
        "bin/model_calculate.exe"
    } else {
        "bin/model_calculate"
    };
    let source = resolve_path(cwd, bundle);
    let manifest_path = source.join("manifest.json");
    let meta = fs::symlink_metadata(&manifest_path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= 1024 * 1024)
        .ok_or_else(|| {
            install_invalid(
                "Expected a regular manifest.json of at most 1 MiB in the selected package directory.",
            )
        })?;
    let _ = meta;
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|_| {
        install_invalid("Cannot read manifest.json in the selected package directory.")
    })?;
    let manifest_val: Value = serde_json::from_str(&manifest_text)
        .map_err(|_| install_invalid("Model package manifest.json is invalid JSON."))?;
    let manifest = manifest_val
        .as_object()
        .ok_or_else(|| install_invalid("Model package must be a JSON object."))?;
    if manifest.get("schema").and_then(Value::as_str) != Some("lca.model-runtime-package.v1")
        || manifest.get("platform").and_then(Value::as_str) != Some(host)
    {
        return Err(install_invalid(
            "Model package schema or platform is incompatible with this host.",
        ));
    }
    let raw_files = manifest
        .get("files")
        .and_then(Value::as_array)
        .filter(|a| (4..=1024).contains(&a.len()))
        .ok_or_else(|| install_invalid("Model package files array is invalid."))?;
    let mut specs = Vec::with_capacity(raw_files.len());
    let mut seen_lower = BTreeSet::new();
    let mut total_bytes = 0u64;
    for entry in raw_files {
        let obj = entry
            .as_object()
            .ok_or_else(|| install_invalid("Model package file entry must be an object."))?;
        let mode = obj
            .get("mode")
            .and_then(Value::as_u64)
            .filter(|&m| m == 420 || m == 493)
            .ok_or_else(|| install_invalid("Package file mode must be 0644 or 0755."))?
            as u32;
        let path_str =
            validate_relative_ustar_path(obj.get("path").and_then(Value::as_str).unwrap_or(""))?;
        let bytes = obj
            .get("bytes")
            .and_then(Value::as_u64)
            .filter(|&b| b <= 512 * 1024 * 1024)
            .ok_or_else(|| install_invalid("Package file bytes out of bounds."))?;
        let sha = validate_sha256_hex(obj.get("sha256").and_then(Value::as_str).unwrap_or(""))?;
        if !seen_lower.insert(path_str.to_ascii_lowercase()) {
            return Err(install_invalid(
                "Runtime manifest has duplicate package file.",
            ));
        }
        total_bytes += bytes;
        specs.push(PackageFileSpec {
            path: path_str,
            bytes,
            sha256: sha,
            mode,
        });
    }
    if total_bytes > 2 * 1024 * 1024 * 1024 {
        return Err(install_invalid("Unpacked Model package exceeds 2 GiB."));
    }
    for required in [
        executable,
        "cache/lciamethods/cache_manifest.json",
        "cache/lciamethods/list.json",
        "cache/lciamethods/flow_factors.json.gz",
    ] {
        if !specs.iter().any(|s| s.path == required) {
            return Err(install_invalid(&format!("Package is missing {required}.")));
        }
    }
    if specs.iter().find(|s| s.path == executable).unwrap().mode != 493 {
        return Err(install_invalid("Model engine must be executable."));
    }
    let archive_spec = manifest
        .get("archive")
        .and_then(Value::as_object)
        .ok_or_else(|| install_invalid("Model package archive metadata is missing."))?;
    let expected_bytes = archive_spec
        .get("bytes")
        .and_then(Value::as_u64)
        .filter(|&b| (1..=512 * 1024 * 1024).contains(&b))
        .ok_or_else(|| install_invalid("Model package archive bytes invalid."))?;
    let expected_sha = validate_sha256_hex(
        archive_spec
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )?;
    let archive_path = source.join("runtime.tar.gz");
    let archive_bytes = fs::symlink_metadata(&archive_path)
        .ok()
        .filter(|m| m.is_file() && !m.file_type().is_symlink())
        .and_then(|_| fs::read(&archive_path).ok())
        .ok_or_else(|| install_invalid("Model package archive runtime.tar.gz not found."))?;
    if archive_bytes.len() as u64 != expected_bytes || sha256_hex(&archive_bytes) != expected_sha {
        return Err(install_invalid(
            "Model package archive is incomplete or corrupted. Obtain the complete trusted package again.",
        ));
    }
    let parent = resolve_cli_state_directory(env, cwd).join("model-runtimes");
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let owned = parent.join(format!("install-{}-{seq}", std::process::id()));
    let root = owned.join("runtime");
    let install_attempt = (|| -> Result<Value, AppError> {
        let snapshot = owned.join("runtime.tar.gz");
        fs::create_dir_all(&owned)
            .and_then(|()| fs::write(&snapshot, &archive_bytes))
            .map_err(|_| install_invalid("Could not stage Model package archive."))?;
        extract_verified_ustar_gz(&snapshot, &root, &specs)?;
        let _ = fs::remove_file(&snapshot);
        let mut res = setup_model_runtime(
            Some(&root.join(executable).to_string_lossy()),
            Some(&root.join("cache").to_string_lossy()),
            false,
            env,
            cwd,
            runner,
        )?;
        let obj = res.as_object_mut().unwrap();
        obj.insert("installed".to_string(), json!(true));
        obj.insert(
            "installationDirectory".to_string(),
            json!(root.to_string_lossy().into_owned()),
        );
        obj.insert("downloaded".to_string(), json!(false));
        Ok(res)
    })();
    if install_attempt.is_err() {
        let _ = fs::remove_dir_all(&owned);
    }
    install_attempt
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const CURRENT_HOST_TUPLE: &str = "darwin-arm64";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const CURRENT_HOST_TUPLE: &str = "linux-x64";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const CURRENT_HOST_TUPLE: &str = "linux-arm64";
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const CURRENT_HOST_TUPLE: &str = "win32-x64";
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
)))]
const CURRENT_HOST_TUPLE: &str = "unsupported";

fn current_host_tuple() -> &'static str {
    CURRENT_HOST_TUPLE
}

pub fn run_setup_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    package_root: Option<&Path>,
    runner: &dyn ModelEngineRunner,
) -> CliResult {
    let mut value = CommandResult::new("setup model-calculation");
    let json_flag = args.iter().any(|a| a == "--json");
    let outcome = (|| -> Result<CliResult, AppError> {
        let action = args
            .first()
            .filter(|a| !a.starts_with('-'))
            .map(String::as_str);
        if let Some(act) = action
            && act != "model-calculation"
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Supported setup: model-calculation.",
            ));
        }
        let parsed = parse_strict_options(
            if action.is_some() { &args[1..] } else { args },
            &["help", "json", "check", "install", "engine", "static-cache"],
            &["help", "json", "check"],
            &[],
            "Invalid setup arguments; inspect setup --help.",
        )?;
        if action.is_none() || parsed.flags.contains("help") {
            let help = json!({
                "command": "setup model-calculation",
                "options": [
                    "--install <package-directory>",
                    "--engine <executable>",
                    "--static-cache <directory>",
                    "--check",
                    "--json"
                ],
                "defaults": { "check": false, "timeoutMs": 120000 },
                "effects": "Install an explicitly trusted local Model package (macOS ARM64, Linux glibc x64/ARM64, Windows x64), including native dependencies and LCIA methods, or configure existing engine/cache paths. Save configuration only after a successful readiness check. --install cannot be combined with path options or --check. --check is read-only. No login, download, database or queue is needed. Previous installations and Runs are retained.",
                "example": "tiangong-lca setup model-calculation --install /path/to/model-runtime-package --json",
                "next": "dataset model calculate --file input.json --output-dir run-1 --json"
            });
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&help).unwrap())
                } else {
                    format!(
                        "{}\n\n{}\nNext: {}\n",
                        help["example"].as_str().unwrap(),
                        help["effects"].as_str().unwrap(),
                        help["next"].as_str().unwrap()
                    )
                },
                stderr: String::new(),
            });
        }
        let check = parsed.flags.contains("check");
        value.data = if let Some(bundle) = parsed.singles.get("install") {
            if check
                || parsed.singles.contains_key("engine")
                || parsed.singles.contains_key("static-cache")
            {
                return Err(AppError::input(
                    "ARGUMENTS_INVALID",
                    "--install cannot be combined with --check, --engine or --static-cache.",
                ));
            }
            let bundle_trimmed = require_text(Some(bundle), "--install")?;
            install_model_runtime_for_host(&bundle_trimmed, current_host_tuple(), env, cwd, runner)?
        } else {
            setup_model_runtime(
                parsed.singles.get("engine").map(String::as_str),
                parsed.singles.get("static-cache").map(String::as_str),
                check,
                env,
                cwd,
                runner,
            )?
        };
        value.outcome = if check {
            "environment_checked"
        } else {
            "environment_configured"
        }
        .to_string();
        value.summary = if check {
            "Local Model engine and factor cache are ready; configuration unchanged."
        } else {
            "Local Model environment is ready and saved for subsequent calculations."
        }
        .to_string();
        value.next_actions = vec![NextAction {
            description: "Calculate a prepared local Model.".to_string(),
            command:
                "tiangong-lca dataset model calculate --file input.json --output-dir run-1 --json"
                    .to_string(),
        }];
        attach_reply_template(&mut value, "operation-completed", package_root);
        Ok(render_result(&value, json_flag, 0))
    })();
    match outcome {
        Ok(res) => res,
        Err(err) => {
            let f = command_failure(&err);
            value.status = "failed".to_string();
            value.summary = f.message.clone();
            value.error = Some(CommandErrorBody {
                code: f.code,
                category: f.category,
                message: f.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            value.next_actions = vec![NextAction {
                description: "Inspect setup inputs and effects.".to_string(),
                command: "tiangong-lca setup model-calculation --help --json".to_string(),
            }];
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_flag, f.exit_code)
        }
    }
}

fn calculation_diagnostic(stderr: &str) -> (String, bool) {
    for line in stderr.lines() {
        let Some(rest) = line.strip_prefix("Error: ") else {
            continue;
        };
        let rest_trimmed = rest.trim_end_matches('\r');
        let first_tok = rest_trimmed.split_whitespace().next().unwrap_or("");
        if matches!(
            first_tok,
            "study_connection_direction_mismatch"
                | "local_background_reference_missing"
                | "local_background_reference_mismatch"
                | "study_ambiguous_or_missing_exchange_port"
        ) {
            return (rest_trimmed.to_string(), true);
        }
        if KNOWN_ENGINE_CODES.contains(&first_tok) {
            return (first_tok.to_string(), false);
        }
    }
    (String::new(), false)
}

fn canonical_output_key(cwd: &Path, output_dir: &str, case_insensitive: bool) -> String {
    let mut cursor = resolve_path(cwd, output_dir);
    let mut tail = Vec::new();
    while !cursor.exists() && cursor.parent().is_some() {
        tail.push(cursor.file_name().unwrap().to_os_string());
        cursor.pop();
    }
    let mut joined = fs::canonicalize(&cursor)
        .map(strip_windows_verbatim_prefix)
        .unwrap_or(cursor);
    for seg in tail.into_iter().rev() {
        joined.push(seg);
    }
    let s = joined.to_string_lossy().into_owned();
    if case_insensitive {
        s.to_lowercase()
    } else {
        s
    }
}

fn paths_overlap(a: &str, b: &str) -> bool {
    let sep = std::path::MAIN_SEPARATOR;
    a == b || a.starts_with(&format!("{b}{sep}")) || b.starts_with(&format!("{a}{sep}"))
}

fn verify_run_artifacts(output: &Path) -> Result<(Value, Vec<Value>, Value), AppError> {
    let incomplete = || {
        input_err_cat(
            "CALCULATION_OUTPUT_INCOMPLETE",
            format!(
                "Engine did not deliver a complete run in {}. Inspect existing files before starting a new calculation.",
                output.display()
            ),
            CommandErrorCategory::Precondition,
        )
    };
    let summary_text = fs::read_to_string(output.join("summary.json")).map_err(|_| incomplete())?;
    let summary: Value = serde_json::from_str(&summary_text).map_err(|_| incomplete())?;
    let names = ["input", "prepared", "result", "summary"];
    if summary.get("status").and_then(Value::as_str) != Some("completed")
        || summary.get("profile").and_then(Value::as_str) != Some("lca.model-local.v1")
    {
        return Err(incomplete());
    }
    let mut artifacts = Vec::new();
    let mut files = Map::new();
    for name in names {
        let p = output.join(format!("{name}.json"));
        let meta = fs::metadata(&p)
            .ok()
            .filter(fs::Metadata::is_file)
            .ok_or_else(incomplete)?;
        let p_str = p.to_string_lossy().into_owned();
        artifacts.push(json!({
            "purpose": name,
            "path": p_str,
            "bytes": meta.len(),
        }));
        files.insert(name.to_string(), json!(p_str));
    }
    Ok((summary, artifacts, Value::Object(files)))
}

fn list_field(val: Option<&Value>) -> Vec<&Value> {
    match val {
        None => Vec::new(),
        Some(Value::Array(a)) => a.iter().collect(),
        Some(other) => vec![other],
    }
}

fn calc_identity(content: &Value) -> Result<(&'static str, String, String), AppError> {
    let obj = content.as_object().ok_or_else(|| {
        AppError::input(
            "CALCULATION_DATASET_INVALID",
            "Supply one canonical Model, Process, Flow, FlowProperty or UnitGroup document.",
        )
    })?;
    let kinds = [
        (
            "model",
            "lifeCycleModelDataSet",
            "lifeCycleModelInformation",
        ),
        ("process", "processDataSet", "processInformation"),
        ("flow", "flowDataSet", "flowInformation"),
        (
            "flowproperty",
            "flowPropertyDataSet",
            "flowPropertiesInformation",
        ),
        ("unitgroup", "unitGroupDataSet", "unitGroupInformation"),
    ];
    let found: Vec<_> = kinds
        .into_iter()
        .filter(|(_, w, _)| obj.get(*w).is_some_and(Value::is_object))
        .collect();
    if found.len() != 1 {
        return Err(AppError::input(
            "CALCULATION_DATASET_INVALID",
            "Supply one canonical Model, Process, Flow, FlowProperty or UnitGroup document.",
        ));
    }
    let (kind, wrapper, info_key) = found[0];
    let root = &obj[wrapper];
    let id = require_json_text(
        root.get(info_key)
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("common:UUID")),
        "dataset UUID",
    )?
    .to_string();
    let version = require_json_text(
        root.get("administrativeInformation")
            .and_then(|a| a.get("publicationAndOwnership"))
            .and_then(|p| p.get("common:dataSetVersion")),
        "dataset version",
    )?
    .to_string();
    Ok((kind, id, version))
}

fn parse_calc_ref(
    kind: &'static str,
    val: Option<&Value>,
) -> Result<(&'static str, String, String), AppError> {
    let obj = require_json_object(val, &format!("{kind} reference"))?;
    let version = require_json_text(obj.get("@version"), &format!("{kind} reference version"))?;
    if version == "latest" {
        return Err(AppError::input(
            "EXACT_VERSION_REQUIRED",
            "Calculation references require exact versions.",
        ));
    }
    let id = require_json_text(obj.get("@refObjectId"), &format!("{kind} reference UUID"))?;
    Ok((kind, id.to_string(), version.to_string()))
}

fn numerical_references(
    kind: &str,
    content: &Value,
) -> Result<Vec<(&'static str, String, String)>, AppError> {
    let mut out = Vec::new();
    match kind {
        "model" => {
            let root = &content["lifeCycleModelDataSet"];
            for inst in list_field(
                root.get("lifeCycleModelInformation")
                    .and_then(|i| i.get("technology"))
                    .and_then(|t| t.get("processes"))
                    .and_then(|p| p.get("processInstance")),
            ) {
                out.push(parse_calc_ref("process", inst.get("referenceToProcess"))?);
            }
        }
        "process" => {
            let root = &content["processDataSet"];
            for ex in list_field(root.get("exchanges").and_then(|e| e.get("exchange"))) {
                out.push(parse_calc_ref("flow", ex.get("referenceToFlowDataSet"))?);
            }
        }
        "flow" => {
            let root = &content["flowDataSet"];
            let pivot = root
                .get("flowInformation")
                .and_then(|i| i.get("quantitativeReference"))
                .and_then(|q| q.get("referenceToReferenceFlowProperty"));
            let pivot_str = pivot.map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            let selected: Vec<&Value> = list_field(
                root.get("flowProperties")
                    .and_then(|fp| fp.get("flowProperty")),
            )
            .into_iter()
            .filter(|v| {
                let id = v.get("@dataSetInternalID").map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
                pivot_str.is_some() && id == pivot_str
            })
            .collect();
            if pivot.is_none() || selected.len() != 1 {
                return Err(AppError::input(
                    "CALCULATION_REFERENCE_PROPERTY",
                    "Flow must select one reference FlowProperty by internal ID.",
                ));
            }
            out.push(parse_calc_ref(
                "flowproperty",
                selected[0].get("referenceToFlowPropertyDataSet"),
            )?);
        }
        "flowproperty" => {
            let root = &content["flowPropertyDataSet"];
            out.push(parse_calc_ref(
                "unitgroup",
                root.get("flowPropertiesInformation")
                    .and_then(|i| i.get("quantitativeReference"))
                    .and_then(|q| q.get("referenceToReferenceUnitGroup")),
            )?);
        }
        _ => {}
    }
    Ok(out)
}

fn load_prepare_selection(
    selection: &Value,
    input_path: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    http_transport: &dyn crate::supabase_http::HttpTransport,
) -> Result<Value, AppError> {
    let obj = selection
        .as_object()
        .ok_or_else(|| AppError::input("OBJECT_REQUIRED", "selection must be a JSON object."))?;
    if obj.len() != 1 {
        return Err(AppError::input(
            "CALCULATION_SELECTION_INVALID",
            "Select exactly one content, file or explicit remote Model.",
        ));
    }
    if let Some(content) = obj.get("content") {
        if !content.is_object() {
            return Err(AppError::input(
                "OBJECT_REQUIRED",
                "content must be a JSON object.",
            ));
        }
        return Ok(content.clone());
    }
    if let Some(file_val) = obj.get("file") {
        let raw_file = file_val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "file reference must be a non-empty string.",
                )
            })?;
        let target = if input_path == "-" {
            let p = Path::new(raw_file);
            if !p.is_absolute() {
                return Err(AppError::input(
                    "PATH_ABSOLUTE_REQUIRED",
                    "Stdin file references must be absolute.",
                ));
            }
            p.to_path_buf()
        } else {
            let base = resolve_path(cwd, input_path);
            resolve_path(base.parent().unwrap_or(cwd), raw_file)
        };
        let text = fs::read_to_string(&target)
            .map_err(|_| AppError::input("INPUT_READ_FAILED", "Could not read selection file."))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| AppError::input("INPUT_INVALID_JSON", "File must contain valid JSON."))?;
        if !parsed.is_object() {
            return Err(AppError::input(
                "OBJECT_REQUIRED",
                "file content must be a JSON object.",
            ));
        }
        return Ok(parsed);
    }
    let remote = obj
        .get("remote")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AppError::input(
                "CALCULATION_SELECTION_INVALID",
                "Select exactly one content, file or explicit remote Model.",
            )
        })?;
    let id = remote
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::input("VALUE_REQUIRED", "remote.id must be a non-empty string.")
        })?;
    let ver = remote
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::input(
                "VALUE_REQUIRED",
                "remote.version must be a non-empty string.",
            )
        })?;
    if ver == "latest" {
        return Err(AppError::input(
            "EXACT_VERSION_REQUIRED",
            "Model operations require an exact version.",
        ));
    }
    let (doc_opt, _) = crate::dataset_remote::load_remote_dataset_exact(
        "model",
        id,
        ver,
        cwd,
        env,
        offline,
        http_transport,
    )?;
    doc_opt.ok_or_else(|| {
        AppError::input(
            "MODEL_NOT_FOUND",
            "Exact Model identity not found or not visible.",
        )
    })
}

fn prepare_local_model(
    request: &Map<String, Value>,
    input_path: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    offline: bool,
    http_transport: &dyn crate::supabase_http::HttpTransport,
) -> Result<Value, AppError> {
    let allowed = [
        "model",
        "datasets",
        "backgrounds",
        "methods",
        "amount",
        "cutoffs",
        "limits",
        "allowRemoteLookup",
    ];
    if request.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(AppError::input(
            "CALCULATION_OPTION_UNKNOWN",
            "Unknown calculation preparation field. Inspect prepare --help.",
        ));
    }
    let allow_remote = match request.get("allowRemoteLookup") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(AppError::input(
                "CALCULATION_REMOTE_SETTING",
                "allowRemoteLookup must be boolean.",
            ));
        }
    };
    let array_opt = |key: &str| -> Result<Vec<Value>, AppError> {
        match request.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => Ok(items.clone()),
            Some(_) => Err(AppError::input(
                "CALCULATION_ARRAY_REQUIRED",
                format!("{key} must be an array."),
            )),
        }
    };
    let raw_methods = array_opt("methods")?;
    let mut methods = Vec::with_capacity(raw_methods.len());
    let mut method_ids = BTreeSet::new();
    for entry in &raw_methods {
        let m = entry
            .as_object()
            .ok_or_else(|| AppError::input("OBJECT_REQUIRED", "method must be a JSON object."))?;
        let id = m
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input("VALUE_REQUIRED", "method.id must be a non-empty string.")
            })?;
        let version = m
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "method.version must be a non-empty string.",
                )
            })?;
        if !method_ids.insert(id.to_string()) || version == "latest" {
            return Err(AppError::input(
                "CALCULATION_METHODS_INVALID",
                "Select distinct LCIA methods with exact versions.",
            ));
        }
        methods.push(json!({ "id": id, "version": version }));
    }
    if methods.is_empty() {
        return Err(AppError::input(
            "CALCULATION_METHODS_INVALID",
            "Select distinct LCIA methods with exact versions.",
        ));
    }
    let amount = match request.get("amount") {
        None => 1.0,
        Some(v) => v
            .as_f64()
            .filter(|&n| n.is_finite() && n > 0.0)
            .ok_or_else(|| {
                AppError::input(
                    "CALCULATION_AMOUNT_INVALID",
                    "amount must be finite and positive.",
                )
            })?,
    };
    let limits = match request.get("limits") {
        None => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => {
            return Err(AppError::input(
                "OBJECT_REQUIRED",
                "limits must be a JSON object.",
            ));
        }
    };
    let max_documents = match limits.get("maxDocuments") {
        None => 512usize,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n >= 1)
            .ok_or_else(|| {
                AppError::input(
                    "CALCULATION_DOCUMENT_LIMIT",
                    "maxDocuments must be a positive safe integer.",
                )
            })?,
    };
    let model = load_prepare_selection(
        request.get("model").unwrap_or(&Value::Null),
        input_path,
        cwd,
        env,
        offline,
        http_transport,
    )?;
    if calc_identity(&model)?.0 != "model" {
        return Err(AppError::input(
            "CALCULATION_MODEL_REQUIRED",
            "model must select a canonical Model.",
        ));
    }
    let mut documents: BTreeMap<(String, String, String), Value> = BTreeMap::new();
    for entry in array_opt("datasets")? {
        let doc = load_prepare_selection(&entry, input_path, cwd, env, offline, http_transport)?;
        let (k, id, ver) = calc_identity(&doc)?;
        let key = (k.to_string(), id, ver);
        if k == "model" || documents.contains_key(&key) {
            return Err(AppError::input(
                "CALCULATION_DUPLICATE_DATASET",
                "Provide each supporting dataset identity once, without additional Models.",
            ));
        }
        documents.insert(key, doc);
        if documents.len() + 1 > max_documents {
            return Err(AppError::input(
                "CALCULATION_DOCUMENT_LIMIT",
                "Input exceeds maxDocuments. Increase the explicit resource budget if appropriate.",
            ));
        }
    }
    let mut backgrounds = Vec::new();
    let mut background_sources: BTreeSet<(String, String, String)> = BTreeSet::new();
    for entry in array_opt("backgrounds")? {
        let bg = load_prepare_selection(&entry, input_path, cwd, env, offline, http_transport)?;
        if bg.get("schemaVersion").and_then(Value::as_u64) != Some(1)
            || bg.get("kind").and_then(Value::as_str) != Some("lci")
            || bg.get("complete").and_then(Value::as_bool) != Some(true)
        {
            return Err(AppError::input(
                "CALCULATION_BACKGROUND_INCOMPLETE",
                "Use a complete get-result --kind lci artifact.",
            ));
        }
        let src = bg.get("source").and_then(Value::as_object).ok_or_else(|| {
            AppError::input(
                "OBJECT_REQUIRED",
                "background source must be a JSON object.",
            )
        })?;
        let sid = src
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "background source.id must be a non-empty string.",
                )
            })?;
        let sver = src
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "background source.version must be a non-empty string.",
                )
            })?;
        let key = ("process".to_string(), sid.to_string(), sver.to_string());
        if !background_sources.insert(key) {
            return Err(AppError::input(
                "CALCULATION_BACKGROUND_DUPLICATE",
                "Select one inventory per background Process.",
            ));
        }
        backgrounds.push(bg);
    }
    let mut pending = numerical_references("model", &model)?;
    let model_procs: BTreeSet<(String, String, String)> = pending
        .iter()
        .map(|(k, id, v)| ((*k).to_string(), id.clone(), v.clone()))
        .collect();
    if background_sources.iter().any(|k| !model_procs.contains(k)) {
        return Err(AppError::input(
            "CALCULATION_BACKGROUND_UNUSED",
            "Every background must be an explicit Process instance in the Model.",
        ));
    }
    let mut used_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut used_docs: Vec<Value> = Vec::new();
    let mut idx = 0;
    while idx < pending.len() {
        let (kind, id, ver) = pending[idx].clone();
        idx += 1;
        let key = (kind.to_string(), id.clone(), ver.clone());
        if used_keys.contains(&key) {
            continue;
        }
        if used_docs.len() + 2 > max_documents {
            return Err(AppError::input(
                "CALCULATION_DOCUMENT_LIMIT",
                "Resolved dependencies exceed maxDocuments.",
            ));
        }
        let doc = if let Some(found) = documents.get(&key).cloned() {
            found
        } else if allow_remote {
            let (remote_opt, _) = crate::dataset_remote::load_remote_dataset_exact(
                kind,
                &id,
                &ver,
                cwd,
                env,
                offline,
                http_transport,
            )?;
            let Some(remote_doc) = remote_opt else {
                return Err(AppError::input(
                    "CALCULATION_DEPENDENCY_MISSING",
                    format!(
                        "Missing {kind} {id}@{ver}. Supply its content/file or explicitly enable allowRemoteLookup."
                    ),
                ));
            };
            remote_doc
        } else {
            return Err(AppError::input(
                "CALCULATION_DEPENDENCY_MISSING",
                format!(
                    "Missing {kind} {id}@{ver}. Supply its content/file or explicitly enable allowRemoteLookup."
                ),
            ));
        };
        if !background_sources.contains(&key) {
            pending.extend(numerical_references(kind, &doc)?);
        }
        used_keys.insert(key);
        used_docs.push(doc);
    }
    Ok(json!({
        "schemaVersion": "lca.model-input.v1",
        "model": model,
        "datasets": used_docs,
        "backgrounds": backgrounds,
        "methods": methods,
        "amount": json_f64(amount),
        "cutoffs": array_opt("cutoffs")?,
        "limits": Value::Object(limits),
    }))
}

fn read_bounded_scenario_file(file_path: &Path, limit: u64, id: &str) -> Result<String, AppError> {
    let meta = fs::metadata(file_path).map_err(|_| {
        AppError::input(
            "CALCULATION_INPUT_INVALID",
            format!("Batch item {id} input file could not be read."),
        )
    })?;
    if !meta.is_file() {
        return Err(AppError::input(
            "CALCULATION_INPUT_INVALID",
            format!("Batch item {id} input must be a regular file."),
        ));
    }
    if meta.len() > limit {
        return Err(AppError::input(
            "CALCULATION_INPUT_LIMIT",
            format!("Batch item {id} exceeds maxInputBytes."),
        ));
    }
    let bytes = fs::read(file_path).unwrap_or_default();
    String::from_utf8(bytes).map_err(|_| {
        AppError::input(
            "CALCULATION_INPUT_INVALID",
            format!("Batch item {id} input must contain valid JSON object."),
        )
    })
}

fn calculate_local_single(
    input: &Value,
    engine_opt: Option<&str>,
    cache_opt: Option<&str>,
    output_dir_arg: &str,
    timeout_opt: Option<&str>,
    threads_opt: Option<&str>,
    ctx: &ModelCommandContext<'_>,
) -> Result<Value, AppError> {
    if input.get("schemaVersion").and_then(Value::as_str) != Some("lca.model-input.v1") {
        return Err(AppError::input(
            "CALCULATION_INPUT_INVALID",
            "Use dataset model prepare to assemble a complete local input.",
        ));
    }
    let (engine, cache) = resolve_model_runtime(engine_opt, cache_opt, ctx.env, ctx.cwd)?;
    let output = resolve_path(ctx.cwd, output_dir_arg);
    if output.exists() {
        return Err(input_err_cat(
            "CALCULATION_OUTPUT_EXISTS",
            "Choose a new output directory for each calculation. Existing results are never replaced.",
            CommandErrorCategory::Conflict,
        ));
    }
    let limits_max = match input.get("limits") {
        None => None,
        Some(Value::Object(m)) => match m.get("maxInputBytes") {
            None => None,
            Some(v) => Some(v.as_u64().ok_or_else(|| {
                AppError::input(
                    "CALCULATION_RESOURCE_INVALID",
                    "timeout-ms must be 1..2147483647; maxInputBytes must be a positive safe integer.",
                )
            })?),
        },
        Some(_) => {
            return Err(AppError::input(
                "OBJECT_REQUIRED",
                "limits must be a JSON object.",
            ));
        }
    };
    let threads = validate_threads(threads_opt, "--threads")?.unwrap_or(1);
    let (timeout, max_bytes) = validate_run_limits(timeout_opt, limits_max)?;
    let bytes = serde_json::to_string(input).unwrap();
    if bytes.len() as u64 > max_bytes {
        return Err(AppError::input(
            "CALCULATION_INPUT_LIMIT",
            "Input exceeds maxInputBytes. Increase the explicit resource budget if appropriate.",
        ));
    }
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = std::env::temp_dir().join(format!("tiangong-model-{}-{seq}", std::process::id()));
    let _ = fs::create_dir_all(&staging);
    let staged_input = staging.join("input.json");
    let _ = write_private_file_atomic(&staged_input, &bytes, true);
    let exec_args = vec![
        "--input".to_string(),
        staged_input.to_string_lossy().into_owned(),
        "--static-cache".to_string(),
        cache.to_string_lossy().into_owned(),
        "--output-dir".to_string(),
        output.to_string_lossy().into_owned(),
        "--max-input-bytes".to_string(),
        max_bytes.to_string(),
    ];
    let exec = ctx.runner.run(
        &engine,
        &exec_args,
        &model_runtime_env(ctx.env, threads),
        timeout,
    );
    let _ = fs::remove_dir_all(&staging);
    match exec {
        Ok(out) if out.status == Some(0) => {
            let (summary, artifacts, files) = verify_run_artifacts(&output)?;
            let mut merged = summary.as_object().cloned().unwrap_or_default();
            merged.insert("execution".to_string(), json!("local"));
            merged.insert(
                "outputDirectory".to_string(),
                json!(output.to_string_lossy().into_owned()),
            );
            merged.insert("timeoutMs".to_string(), json!(timeout));
            merged.insert("threads".to_string(), json!(threads));
            merged.insert("artifacts".to_string(), Value::Array(artifacts));
            merged.insert("files".to_string(), files);
            Ok(Value::Object(merged))
        }
        Ok(out) => {
            let (detail, input_err) = calculation_diagnostic(&out.stderr);
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            };
            let guidance = if input_err {
                "Inspect the named Process reference and connection ports: Flow/version, direction, signed amounts and units. Nonzero connected coefficients must be opposite (Input=-amount, Output=amount). Preserve original signs and the published background quantity; correct the input and use a new Run."
            } else {
                "Inspect the engine installation, input and resource limits."
            };
            Err(input_err_cat(
                "CALCULATION_EXECUTION_FAILED",
                format!(
                    "Local calculation did not complete{suffix}. {guidance} Retain any files in {}; no retry was attempted.",
                    output.display()
                ),
                CommandErrorCategory::Precondition,
            ))
        }
        Err(_) => Err(input_err_cat(
            "CALCULATION_EXECUTION_FAILED",
            format!(
                "Local calculation did not complete. Inspect the engine installation, input and resource limits. Retain any files in {}; no retry was attempted.",
                output.display()
            ),
            CommandErrorCategory::Precondition,
        )),
    }
}

fn calculate_local_batch(
    manifest_val: &Value,
    batch_path: &str,
    parsed: &ParsedOptions,
    ctx: &ModelCommandContext<'_>,
) -> Result<Value, AppError> {
    let manifest = manifest_val.as_object().ok_or_else(|| {
        AppError::input(
            "CALCULATION_INPUT_INVALID",
            "Batch manifest must use schemaVersion lca.model-batch-input.v1 with 1..1024 items.",
        )
    })?;
    let items = manifest
        .get("items")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 1024);
    if manifest.get("schemaVersion").and_then(Value::as_str) != Some("lca.model-batch-input.v1")
        || items.is_none()
    {
        return Err(AppError::input(
            "CALCULATION_INPUT_INVALID",
            "Batch manifest must use schemaVersion lca.model-batch-input.v1 with 1..1024 items.",
        ));
    }
    let (engine, cache) = resolve_model_runtime(
        parsed.singles.get("engine").map(String::as_str),
        parsed.singles.get("static-cache").map(String::as_str),
        ctx.env,
        ctx.cwd,
    )?;
    let jobs =
        validate_threads(parsed.singles.get("jobs").map(String::as_str), "--jobs")?.unwrap_or(1);
    let threads = validate_threads(
        parsed.singles.get("threads").map(String::as_str),
        "--threads",
    )?
    .unwrap_or(1);
    let (timeout, _) = validate_run_limits(
        parsed.singles.get("timeout-ms").map(String::as_str),
        Some(1),
    )?;
    let base_dir = if batch_path == "-" {
        ctx.cwd.to_path_buf()
    } else {
        resolve_path(ctx.cwd, batch_path)
            .parent()
            .unwrap_or(ctx.cwd)
            .to_path_buf()
    };
    let case_insensitive = cfg!(any(target_os = "macos", windows));
    let mut seen_ids = BTreeSet::new();
    let mut output_keys: Vec<String> = Vec::new();
    let mut prepared_items: Vec<(String, String, PathBuf, u64)> = Vec::new();
    let max_batch_read = 8 * 1024 * 1024;
    for raw_item in items.unwrap() {
        let entry = raw_item.as_object().ok_or_else(|| {
            AppError::input("OBJECT_REQUIRED", "batch item must be a JSON object.")
        })?;
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    "batch item id must be a non-empty string.",
                )
            })?;
        if id.len() > 128 || !seen_ids.insert(id.to_string()) {
            return Err(AppError::input(
                "CALCULATION_INPUT_INVALID",
                format!(
                    "Batch item id must be unique and at most 128 characters: {}.",
                    &id[..id.len().min(64)]
                ),
            ));
        }
        let file_rel = entry
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    format!("batch item {id} file must be a non-empty string."),
                )
            })?;
        let out_rel = entry
            .get("outputDir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::input(
                    "VALUE_REQUIRED",
                    format!("batch item {id} outputDir must be a non-empty string."),
                )
            })?;
        let input_file = resolve_path(&base_dir, file_rel);
        let output_dir = resolve_path(&base_dir, out_rel);
        let output_key = canonical_output_key(&base_dir, out_rel, case_insensitive);
        if output_keys.iter().any(|k| paths_overlap(k, &output_key)) {
            return Err(input_err_cat(
                "CALCULATION_OUTPUT_EXISTS",
                format!(
                    "Duplicate or nested output directory in batch manifest: {}.",
                    output_dir.display()
                ),
                CommandErrorCategory::Conflict,
            ));
        }
        if output_dir.exists() {
            return Err(input_err_cat(
                "CALCULATION_OUTPUT_EXISTS",
                format!(
                    "Choose a new output directory for each calculation ({} already exists).",
                    output_dir.display()
                ),
                CommandErrorCategory::Conflict,
            ));
        }
        output_keys.push(output_key);
        let item_limit = match entry.get("maxInputBytes") {
            None => max_batch_read,
            Some(v) => validate_run_limits(None, v.as_u64())?.1,
        };
        let raw_content =
            read_bounded_scenario_file(&input_file, item_limit.min(max_batch_read), id)?;
        let parsed_item: Value = serde_json::from_str(&raw_content).map_err(|_| {
            AppError::input(
                "CALCULATION_INPUT_INVALID",
                format!("Batch item {id} input must contain valid JSON object."),
            )
        })?;
        if parsed_item.get("schemaVersion").and_then(Value::as_str) != Some("lca.model-input.v1") {
            return Err(AppError::input(
                "CALCULATION_INPUT_INVALID",
                format!("Batch item {id} must use schemaVersion lca.model-input.v1."),
            ));
        }
        let max_bytes = entry
            .get("maxInputBytes")
            .and_then(Value::as_u64)
            .or_else(|| {
                parsed_item
                    .get("limits")
                    .and_then(|l| l.get("maxInputBytes"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(4 * 1024 * 1024);
        let (_, validated_max) = validate_run_limits(None, Some(max_bytes))?;
        if raw_content.len() as u64 > validated_max {
            return Err(AppError::input(
                "CALCULATION_INPUT_LIMIT",
                format!("Batch item {id} exceeds maxInputBytes."),
            ));
        }
        prepared_items.push((id.to_string(), raw_content, output_dir, validated_max));
    }

    let runtime_env = model_runtime_env(ctx.env, threads);
    let probe = ctx.runner.run(
        &engine,
        &["--describe".to_string()],
        &runtime_env,
        timeout.min(15_000),
    );
    let probe_out = match probe {
        Ok(o) if o.status == Some(0) => o,
        _ => {
            return Err(input_err_cat(
                "MODEL_RUNTIME_CHECK_FAILED",
                "Local engine capability probe failed. Check the executable and its native dependencies.",
                CommandErrorCategory::Environment,
            ));
        }
    };
    let desc: Value = serde_json::from_str(&probe_out.stdout).map_err(|_| {
        input_err_cat(
            "MODEL_RUNTIME_CHECK_FAILED",
            "Local engine returned an invalid capability description.",
            CommandErrorCategory::Environment,
        )
    })?;
    if desc
        .get("capabilities")
        .and_then(|c| c.get("batch"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Err(input_err_cat(
            "MODEL_RUNTIME_BATCH_UNSUPPORTED",
            "Selected local engine does not support batch calculation. Upgrade the local Model runtime package.",
            CommandErrorCategory::Environment,
        ));
    }
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging =
        std::env::temp_dir().join(format!("tiangong-model-batch-{}-{seq}", std::process::id()));
    let _ = fs::create_dir_all(&staging);
    let mut staged_items = Vec::with_capacity(prepared_items.len());
    let mut expected_by_id = BTreeMap::new();
    for (index, (id, bytes, out_dir, max_bytes)) in prepared_items.iter().enumerate() {
        let snap = staging.join(format!("input-{index}.json"));
        let _ = write_private_file_atomic(&snap, bytes, true);
        expected_by_id.insert(id.clone(), out_dir.clone());
        staged_items.push(json!({
            "id": id,
            "input": snap.to_string_lossy().into_owned(),
            "outputDir": out_dir.to_string_lossy().into_owned(),
            "maxInputBytes": max_bytes,
        }));
    }
    let manifest_file = staging.join("batch-manifest.json");
    let _ = write_private_file_atomic(
        &manifest_file,
        &serde_json::to_string(&json!({
            "schemaVersion": "lca.model-batch-input.v1",
            "items": staged_items,
        }))
        .unwrap(),
        true,
    );
    let exec_args = vec![
        "--batch".to_string(),
        manifest_file.to_string_lossy().into_owned(),
        "--static-cache".to_string(),
        cache.to_string_lossy().into_owned(),
        "--jobs".to_string(),
        jobs.to_string(),
    ];
    let execution = ctx.runner.run(&engine, &exec_args, &runtime_env, timeout);
    let _ = fs::remove_dir_all(&staging);
    let exec_out = execution.map_err(|_| {
        input_err_cat(
            "CALCULATION_EXECUTION_FAILED",
            "Local batch calculation did not complete. Inspect scenario outputs and engine diagnostics; no retry was attempted.",
            CommandErrorCategory::Precondition,
        )
    })?;
    let report: Option<Value> = serde_json::from_str(&exec_out.stdout)
        .ok()
        .filter(|v: &Value| {
            v.get("items")
                .and_then(Value::as_array)
                .is_some_and(|a| a.len() == staged_items.len())
        });
    let Some(report_val) = report else {
        let (detail, _) = calculation_diagnostic(&exec_out.stderr);
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(" ({detail})")
        };
        let code = if exec_out.status != Some(0) {
            "CALCULATION_EXECUTION_FAILED"
        } else {
            "CALCULATION_OUTPUT_INCOMPLETE"
        };
        return Err(input_err_cat(
            code,
            format!(
                "Local batch calculation did not complete{suffix}. Inspect scenario outputs and engine diagnostics; no retry was attempted."
            ),
            CommandErrorCategory::Precondition,
        ));
    };
    let mut seen_result_ids = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut completed_count = 0usize;
    let mut failed_count = 0usize;
    let mut sanitized_items = Vec::new();
    for raw_result in report_val["items"].as_array().unwrap() {
        let item = raw_result.as_object().ok_or_else(|| {
            input_err_cat(
                "CALCULATION_OUTPUT_INCOMPLETE",
                "Engine batch report contained an invalid item.",
                CommandErrorCategory::Precondition,
            )
        })?;
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                input_err_cat(
                    "CALCULATION_OUTPUT_INCOMPLETE",
                    "Engine batch report item missing id.",
                    CommandErrorCategory::Precondition,
                )
            })?;
        let out_str = item
            .get("outputDirectory")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                input_err_cat(
                    "CALCULATION_OUTPUT_INCOMPLETE",
                    "Engine batch report item missing outputDirectory.",
                    CommandErrorCategory::Precondition,
                )
            })?;
        let out_resolved = resolve_path(ctx.cwd, out_str);
        if expected_by_id.get(id) != Some(&out_resolved) || !seen_result_ids.insert(id.to_string())
        {
            return Err(input_err_cat(
                "CALCULATION_OUTPUT_INCOMPLETE",
                format!(
                    "Engine batch report contained an unexpected or duplicate item ({}).",
                    &id[..id.len().min(64)]
                ),
                CommandErrorCategory::Precondition,
            ));
        }
        if item.get("status").and_then(Value::as_str) == Some("completed") {
            let (summary, item_arts, _) = verify_run_artifacts(&out_resolved)?;
            completed_count += 1;
            artifacts.extend(item_arts);
            sanitized_items.push(json!({
                "id": id,
                "status": "completed",
                "outputDirectory": out_resolved.to_string_lossy().into_owned(),
                "summary": summary,
            }));
        } else {
            failed_count += 1;
            let raw_err = item.get("error").and_then(Value::as_str).unwrap_or("");
            let prefix = raw_err.split(':').next().unwrap_or("").trim();
            let err_code = if KNOWN_ENGINE_CODES.contains(&prefix) {
                prefix
            } else {
                "scenario_failed"
            };
            sanitized_items.push(json!({
                "id": id,
                "status": "failed",
                "outputDirectory": out_resolved.to_string_lossy().into_owned(),
                "error": err_code,
            }));
        }
    }
    let counts_match = report_val.get("totalCount").and_then(Value::as_u64)
        == Some(staged_items.len() as u64)
        && report_val.get("completedCount").and_then(Value::as_u64) == Some(completed_count as u64)
        && report_val.get("failedCount").and_then(Value::as_u64) == Some(failed_count as u64)
        && report_val.get("profile").and_then(Value::as_str) == Some("lca.model-local.v1");
    if !counts_match {
        return Err(input_err_cat(
            "CALCULATION_OUTPUT_INCOMPLETE",
            "Engine batch report counters or profile did not match verified scenario results.",
            CommandErrorCategory::Precondition,
        ));
    }
    let partial_failure = exec_out.status != Some(0) || failed_count > 0;
    let mut merged = report_val.as_object().cloned().unwrap_or_default();
    merged.insert(
        "status".to_string(),
        json!(if partial_failure {
            "failed"
        } else {
            "completed"
        }),
    );
    merged.insert("partialFailure".to_string(), json!(partial_failure));
    merged.insert("execution".to_string(), json!("local"));
    merged.insert("mode".to_string(), json!("batch"));
    merged.insert("timeoutMs".to_string(), json!(timeout));
    merged.insert("jobs".to_string(), json!(jobs));
    merged.insert("threads".to_string(), json!(threads));
    merged.insert("items".to_string(), Value::Array(sanitized_items));
    merged.insert("artifacts".to_string(), Value::Array(artifacts));
    Ok(Value::Object(merged))
}

fn preflight_local_model(
    input_arg: &str,
    parsed: &ParsedOptions,
    ctx: &ModelCommandContext<'_>,
) -> Result<Value, AppError> {
    let input_path = resolve_path(ctx.cwd, input_arg);
    if !fs::metadata(&input_path).is_ok_and(|m| m.is_file()) {
        return Err(AppError::input(
            "CALCULATION_INPUT_INVALID",
            format!(
                "Preflight input file not found or not a regular file: {}.",
                input_path.display()
            ),
        ));
    }
    let (engine, cache) = resolve_model_runtime(
        parsed.singles.get("engine").map(String::as_str),
        parsed.singles.get("static-cache").map(String::as_str),
        ctx.env,
        ctx.cwd,
    )?;
    let max_bytes_arg = match parsed.singles.get("max-input-bytes") {
        None => None,
        Some(raw) => Some(raw.trim().parse::<u64>().map_err(|_| {
            AppError::input(
                "CALCULATION_RESOURCE_INVALID",
                "timeout-ms must be 1..2147483647; maxInputBytes must be a positive safe integer.",
            )
        })?),
    };
    let (timeout, max_bytes) = validate_run_limits(
        parsed.singles.get("timeout-ms").map(String::as_str),
        max_bytes_arg,
    )?;
    let args = vec![
        "--preflight".to_string(),
        "--input".to_string(),
        input_path.to_string_lossy().into_owned(),
        "--static-cache".to_string(),
        cache.to_string_lossy().into_owned(),
        "--max-input-bytes".to_string(),
        max_bytes.to_string(),
    ];
    let exec = ctx
        .runner
        .run(&engine, &args, &model_runtime_env(ctx.env, 1), timeout);
    let out = exec.map_err(|_| {
        input_err_cat(
            "CALCULATION_PREFLIGHT_FAILED",
            "Local Model preflight did not complete. Inspect the engine installation, input and resource limits.",
            CommandErrorCategory::Precondition,
        )
    })?;
    let payload: Option<Value> = serde_json::from_str(&out.stdout)
        .ok()
        .filter(Value::is_object);
    let is_ready = payload.as_ref().is_some_and(|p| {
        out.status == Some(0)
            && p.get("status").and_then(Value::as_str) == Some("ready")
            && p.get("report").is_some_and(Value::is_object)
            && p.get("blockers").is_some_and(Value::is_array)
    });
    let is_blocked = payload.as_ref().is_some_and(|p| {
        p.get("status").and_then(Value::as_str) == Some("blocked")
            && p.get("blockers").is_some_and(Value::is_array)
    });
    if !is_ready && !is_blocked {
        let (detail, _) = calculation_diagnostic(&out.stderr);
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(" ({detail})")
        };
        return Err(input_err_cat(
            "CALCULATION_PREFLIGHT_FAILED",
            format!(
                "Local Model preflight did not complete{suffix}. Inspect the engine installation, input and resource limits."
            ),
            CommandErrorCategory::Precondition,
        ));
    }
    let mut merged = payload.unwrap().as_object().cloned().unwrap();
    merged.insert("execution".to_string(), json!("local"));
    merged.insert(
        "inputPath".to_string(),
        json!(input_path.to_string_lossy().into_owned()),
    );
    merged.insert("timeoutMs".to_string(), json!(timeout));
    merged.insert("maxInputBytes".to_string(), json!(max_bytes));
    merged.insert("runDirectoryCreated".to_string(), json!(false));
    Ok(Value::Object(merged))
}

pub fn run_dataset_model_action(
    action: &str,
    parsed: &ParsedOptions,
    mut local: CommandResult,
    json_flag: bool,
    ctx: &mut ModelCommandContext<'_>,
) -> Result<ModelActionOutcome, AppError> {
    if action == "preflight" {
        let input_path = require_text(parsed.singles.get("input"), "--input")?;
        let engine = optional_text(parsed.singles.get("engine"), "--engine")?;
        let static_cache = optional_text(parsed.singles.get("static-cache"), "--static-cache")?;
        let timeout_ms = optional_text(parsed.singles.get("timeout-ms"), "--timeout-ms")?;
        local.data = preflight_local_model(&input_path, parsed, ctx)?;
        let blocked = local.data.get("status").and_then(Value::as_str) == Some("blocked");
        local.status = if blocked { "failed" } else { "completed" }.to_string();
        local.outcome = if blocked {
            "preflight_blocked"
        } else {
            "preflight_ready"
        }
        .to_string();
        local.summary = if blocked {
            "Local Model preflight blocked; resolve reported blockers before calculation."
        } else {
            "Local Model preflight passed; no Run directory was created."
        }
        .to_string();
        local.completeness = json!({
            "scope": "local_model_preflight",
            "remoteMutation": false,
            "runDirectoryCreated": false,
        });
        local.context.as_object_mut().unwrap().insert(
            "effectiveInput".to_string(),
            json!({
                "execution": "local",
                "inputPath": input_path,
                "engine": local.data.get("engine").cloned().unwrap_or(Value::Null),
                "engineVersion": local.data.get("engineVersion").cloned().unwrap_or(Value::Null),
            }),
        );
        if blocked {
            local.error = Some(CommandErrorBody {
                code: "CALCULATION_PREFLIGHT_BLOCKED".to_string(),
                category: CommandErrorCategory::Precondition,
                message: local.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            local.next_actions = vec![NextAction {
                description:
                    "Resolve the reported blockers and rerun preflight before calculation."
                        .to_string(),
                command: String::new(),
            }];
            attach_reply_template(&mut local, "command-failed", ctx.package_root);
            return Ok(ModelActionOutcome::Early(render_result(
                &local, json_flag, 1,
            )));
        }
        let mut parts = vec!["tiangong-lca".to_string()];
        if ctx.offline {
            parts.push("--offline".to_string());
        }
        parts.push("dataset model calculate".to_string());
        parts.push(format!(
            "--file {}",
            shell_argument(&input_path, ctx.is_windows)
        ));
        if let Some(eng) = engine {
            parts.push(format!("--engine {}", shell_argument(&eng, ctx.is_windows)));
        }
        if let Some(sc) = static_cache {
            parts.push(format!(
                "--static-cache {}",
                shell_argument(&sc, ctx.is_windows)
            ));
        }
        if let Some(tm) = timeout_ms {
            parts.push(format!(
                "--timeout-ms {}",
                shell_argument(&tm, ctx.is_windows)
            ));
        }
        parts.push("--output-dir run-1".to_string());
        parts.push("--json".to_string());
        local.next_actions = vec![NextAction {
            description: "Run local calculation when ready.".to_string(),
            command: parts.join(" "),
        }];
        let artifact = local.data.clone();
        return Ok(ModelActionOutcome::Continue {
            value: Box::new(local),
            artifact,
            input_path: Some(input_path),
        });
    }

    if action == "prepare" {
        let input_path = require_text(parsed.singles.get("input"), "--input")?;
        if !parsed.singles.contains_key("output") {
            return Err(AppError::input(
                "OUTPUT_REQUIRED",
                "prepare requires --output for the complete calculation input.",
            ));
        }
        let req = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
        local.data = prepare_local_model(
            req.as_object().unwrap(),
            &input_path,
            ctx.cwd,
            ctx.env,
            ctx.offline,
            ctx.http_transport,
        )?;
        let artifact = local.data.clone();
        local.outcome = "calculation_input_prepared".to_string();
        local.summary =
            "Calculation input assembled; numerical validation and calculation have not run."
                .to_string();
        local.completeness = json!({
            "scope": "numerical_dependencies",
            "remoteMutation": false,
        });
        local.next_actions = vec![NextAction {
            description:
                "Configure the local engine and LCIA factor cache, then calculate the prepared input."
                    .to_string(),
            command: String::new(),
        }];
        return Ok(ModelActionOutcome::Continue {
            value: Box::new(local),
            artifact,
            input_path: Some(input_path),
        });
    }

    // calculate (single --file or --batch)
    let has_file = parsed.singles.contains_key("file");
    let has_batch = parsed.singles.contains_key("batch");
    if has_file == has_batch {
        return Err(AppError::input(
            "ARGUMENTS_INVALID",
            "Specify exactly one of --file or --batch for calculate.",
        ));
    }
    let (data, is_batch, input_path) = if has_batch {
        if parsed.singles.contains_key("output-dir") {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "--output-dir cannot be combined with --batch; declare outputDir on each batch item.",
            ));
        }
        let batch_path = require_text(parsed.singles.get("batch"), "--batch")?;
        let batch_val = read_command_input_from(ctx.cwd, &batch_path, ctx.stdin)?;
        let data = calculate_local_batch(&batch_val, &batch_path, parsed, ctx)?;
        (data, true, batch_path)
    } else {
        if parsed.singles.contains_key("jobs") {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "--jobs applies only to --batch calculations.",
            ));
        }
        let file_path = require_text(parsed.singles.get("file"), "--file")?;
        let out_dir = require_text(parsed.singles.get("output-dir"), "--output-dir")?;
        let content = read_command_input_from(ctx.cwd, &file_path, ctx.stdin)?;
        let data = calculate_local_single(
            &content,
            parsed.singles.get("engine").map(String::as_str),
            parsed.singles.get("static-cache").map(String::as_str),
            &out_dir,
            parsed.singles.get("timeout-ms").map(String::as_str),
            parsed.singles.get("threads").map(String::as_str),
            ctx,
        )?;
        (data, false, file_path)
    };
    let artifact = data.clone();
    let partial_batch =
        is_batch && data.get("partialFailure").and_then(Value::as_bool) == Some(true);
    let mut data_obj = data.as_object().cloned().unwrap_or_default();
    for a in data_obj
        .shift_remove("artifacts")
        .unwrap()
        .as_array()
        .unwrap()
    {
        local.artifacts.push(crate::envelope::ArtifactRecord {
            path: a["path"].as_str().unwrap_or("").to_string(),
            purpose: a["purpose"].as_str().unwrap_or("").to_string(),
            bytes: a["bytes"].as_u64().unwrap_or(0) as usize,
        });
    }
    local.status = if partial_batch { "failed" } else { "completed" }.to_string();
    local.outcome = if partial_batch {
        "calculation_partial_failure"
    } else {
        "calculation_completed"
    }
    .to_string();
    local.summary = if is_batch {
        format!(
            "Local batch calculation {} ({}/{} scenarios).",
            if partial_batch {
                "partially failed"
            } else {
                "completed"
            },
            data_obj
                .get("completedCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            data_obj
                .get("totalCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
    } else {
        "Local calculation completed; input, results and diagnostics saved in the new Run directory."
            .to_string()
    };
    local.completeness = json!({
        "scope": "local_calculation",
        "remoteMutation": false,
    });
    let mut eff = json!({
        "execution": "local",
        "engine": data_obj.get("engine").cloned().unwrap_or(Value::Null),
        "engineVersion": data_obj.get("engineVersion").cloned().unwrap_or(Value::Null),
    });
    if is_batch {
        eff.as_object_mut()
            .unwrap()
            .insert("mode".to_string(), json!("batch"));
    } else {
        eff.as_object_mut().unwrap().insert(
            "outputDirectory".to_string(),
            data_obj
                .get("outputDirectory")
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    local
        .context
        .as_object_mut()
        .unwrap()
        .insert("effectiveInput".to_string(), eff);
    local.data = Value::Object(data_obj);
    if is_batch {
        local.next_actions = vec![NextAction {
            description:
                "Read the saved results for each completed scenario directory with calculation result --kind all."
                    .to_string(),
            command: String::new(),
        }];
    } else {
        let out_dir_str = local.data["outputDirectory"].as_str().unwrap_or("");
        local.next_actions = vec![NextAction {
            description:
                "Read the saved inventory and method results. Compare independent runs without changing the input snapshot."
                    .to_string(),
            command: format!(
                "tiangong-lca calculation get --dir {} --json",
                shell_argument(out_dir_str, ctx.is_windows)
            ),
        }];
    }
    if partial_batch {
        local.error = Some(CommandErrorBody {
            code: "CALCULATION_EXECUTION_FAILED".to_string(),
            category: CommandErrorCategory::Precondition,
            message: local.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
        attach_reply_template(&mut local, "command-failed", ctx.package_root);
        return Ok(ModelActionOutcome::Early(render_result(
            &local, json_flag, 1,
        )));
    }
    Ok(ModelActionOutcome::Continue {
        value: Box::new(local),
        artifact,
        input_path: Some(input_path),
    })
}

fn analysis_invalid(message: &str) -> AppError {
    input_err_cat(
        "CALCULATION_ANALYSIS_INVALID",
        message,
        CommandErrorCategory::Precondition,
    )
}

fn parse_f64_vec(
    val: Option<&Value>,
    label: &str,
    expected_len: usize,
) -> Result<Vec<f64>, AppError> {
    let arr = val
        .and_then(Value::as_array)
        .filter(|a| a.len() == expected_len)
        .ok_or_else(|| analysis_invalid(&format!("Invalid {label} in the saved Run.")))?;
    let mut out = Vec::with_capacity(expected_len);
    for entry in arr {
        let n = entry
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| analysis_invalid(&format!("Invalid {label} in the saved Run.")))?;
        out.push(n);
    }
    Ok(out)
}

fn checked_product(left: f64, right: f64) -> Result<f64, AppError> {
    let v = left * right;
    if !v.is_finite() || (v == 0.0 && left != 0.0 && right != 0.0) {
        return Err(analysis_invalid(
            "Process contribution arithmetic exceeded numerical precision.",
        ));
    }
    Ok(v)
}

fn method_axis_json(entry: &Value) -> Result<Value, AppError> {
    let obj = require_json_object(Some(entry), "impact method")?;
    Ok(json!({
        "id": require_json_text(obj.get("id"), "method id")?,
        "version": require_json_text(obj.get("version"), "method version")?,
        "unit": require_json_text(obj.get("unit"), "method unit")?,
    }))
}

fn process_contributions(
    numeric: &Map<String, Value>,
    result: &Map<String, Value>,
) -> Result<Vec<Value>, AppError> {
    if result.get("completeLciaScores").and_then(Value::as_bool) != Some(true) {
        return Err(analysis_invalid(
            "Analysis requires complete saved LCIA scores.",
        ));
    }
    let raw_views = numeric
        .get("views")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| analysis_invalid("Missing process calculation views in the saved Run."))?;
    let mut ports = Vec::with_capacity(raw_views.len());
    for v in raw_views {
        let port = require_json_object(
            v.as_object().and_then(|o| o.get("port")),
            "process view port",
        )?;
        ports.push(Value::Object(port.clone()));
    }
    let raw_methods = numeric
        .get("methodAxes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| analysis_invalid("Missing impact methods in the saved Run."))?;
    let mut methods = Vec::with_capacity(raw_methods.len());
    for m in raw_methods {
        methods.push(method_axis_json(m)?);
    }
    let activity = parse_f64_vec(result.get("x"), "process quantities", ports.len())?;
    let scores = parse_f64_vec(result.get("h"), "LCIA scores", methods.len())?;
    let raw_b = numeric.get("b").and_then(Value::as_array).ok_or_else(|| {
        analysis_invalid("Missing inventory coefficient matrix in the saved Run.")
    })?;
    let mut inventory = Vec::with_capacity(raw_b.len());
    for row in raw_b {
        inventory.push(parse_f64_vec(
            Some(row),
            "inventory coefficient row",
            ports.len(),
        )?);
    }
    let raw_c = numeric
        .get("c")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| analysis_invalid("Missing characterization matrix in the saved Run."))?;
    if raw_c.len() != methods.len() {
        return Err(analysis_invalid(
            "Characterization rows do not match saved impact methods.",
        ));
    }
    let mut factors = Vec::with_capacity(raw_c.len());
    for row in raw_c {
        factors.push(parse_f64_vec(
            Some(row),
            "characterization row",
            inventory.len(),
        )?);
    }
    let mut out = Vec::with_capacity(methods.len() * ports.len());
    for (m_idx, method) in methods.iter().enumerate() {
        let mut amounts = Vec::with_capacity(ports.len());
        for view in 0..ports.len() {
            let mut sum = 0.0;
            for (flow, row) in inventory.iter().enumerate() {
                let scaled = checked_product(row[view], activity[view])?;
                sum += checked_product(scaled, factors[m_idx][flow])?;
            }
            amounts.push(sum);
        }
        let total = scores[m_idx];
        let sum: f64 = amounts.iter().sum();
        let magnitude: f64 = amounts.iter().map(|v| v.abs()).sum();
        if !sum.is_finite()
            || !magnitude.is_finite()
            || (sum - total).abs() > 1e-12 * magnitude.max(total.abs())
        {
            return Err(analysis_invalid(
                "Process contributions do not reconcile with the saved LCIA result.",
            ));
        }
        for (view, port) in ports.iter().enumerate() {
            out.push(json!({
                "method": method,
                "port": port,
                "total": json_f64(total),
                "amount": json_f64(amounts[view]),
            }));
        }
    }
    Ok(out)
}

fn calculation_basis(
    ref_val: Option<&Value>,
    amount_val: Option<&Value>,
) -> Result<Value, AppError> {
    let reference = require_json_object(ref_val, "calculation reference")?;
    let flow = require_json_object(reference.get("flow"), "reference flow")?;
    let amount = amount_val
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            analysis_invalid("Missing or invalid reference quantity in the saved Run.")
        })?;
    let pivot = reference
        .get("pivot")
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && v != 0.0)
        .ok_or_else(|| {
            analysis_invalid("Missing or invalid reference quantity in the saved Run.")
        })?;
    let flow_id = require_json_text(flow.get("id"), "reference flow id")?;
    let flow_ver = require_json_text(flow.get("version"), "reference flow version")?;
    let unit = require_json_text(reference.get("unit"), "reference unit")?;
    let sign = if pivot > 0.0 { 1 } else { -1 };
    Ok(json!({
        "flowId": flow_id,
        "flowVersion": flow_ver,
        "unit": unit,
        "directionSign": sign,
        "amount": json_f64(amount),
    }))
}

fn compare_local_calculations(baseline: &Value, scenario: &Value) -> Result<Value, AppError> {
    let basis = baseline
        .get("reference")
        .and_then(Value::as_object)
        .unwrap();
    let other = scenario
        .get("reference")
        .and_then(Value::as_object)
        .unwrap();
    if basis != other {
        return Err(analysis_invalid(
            "Use Runs with the same reference flow, unit, direction and quantity.",
        ));
    }
    let read_methods = |val: Option<&Value>| -> Result<Vec<(String, Value, f64)>, AppError> {
        let items = val
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| analysis_invalid("Missing LCIA results in the saved Run."))?;
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let method = method_axis_json(item)?;
            let amount = item
                .get("amount")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .ok_or_else(|| analysis_invalid("Invalid LCIA amount in the saved Run."))?;
            let key = serde_json::to_string(&method).unwrap();
            if !seen.insert(key.clone()) {
                return Err(analysis_invalid(
                    "Impact methods must be unique in each Run.",
                ));
            }
            out.push((key, method, amount));
        }
        Ok(out)
    };
    let before = read_methods(baseline.get("items"))?;
    let after_vec = read_methods(scenario.get("items"))?;
    if before.len() != after_vec.len() {
        return Err(analysis_invalid(
            "Use Runs with the same impact methods and units.",
        ));
    }
    let after_map: BTreeMap<String, f64> = after_vec.into_iter().map(|(k, _, a)| (k, a)).collect();
    let mut items = Vec::with_capacity(before.len());
    for (key, method, base_amt) in before {
        let Some(&next_amt) = after_map.get(&key) else {
            return Err(analysis_invalid(
                "Use Runs with the same impact methods and units.",
            ));
        };
        let change = next_amt - base_amt;
        if !change.is_finite() {
            return Err(analysis_invalid(
                "Scenario change exceeds numerical precision.",
            ));
        }
        items.push(json!({
            "method": method,
            "baseline": json_f64(base_amt),
            "scenario": json_f64(next_amt),
            "change": json_f64(change),
        }));
    }
    Ok(json!({
        "execution": "local",
        "kind": "comparison",
        "reference": Value::Object(basis.clone()),
        "count": items.len(),
        "items": items,
    }))
}

fn read_local_calculation(cwd: &Path, directory: &str, kind: &str) -> Result<Value, AppError> {
    let root = resolve_path(cwd, directory);
    let read_file = |name: &str| -> Result<(Value, Vec<u8>), AppError> {
        let file = root.join(name);
        let unavail = || {
            input_err_cat(
                "CALCULATION_ARTIFACT_UNAVAILABLE",
                format!(
                    "Cannot read complete {name} in {}. Check the selected Run directory; this command never recalculates.",
                    root.display()
                ),
                CommandErrorCategory::Precondition,
            )
        };
        let meta = fs::metadata(&file)
            .ok()
            .filter(|m| m.is_file() && m.len() <= 256 * 1024 * 1024)
            .ok_or_else(unavail)?;
        let _ = meta;
        let bytes = fs::read(&file).unwrap_or_default();
        let text = std::str::from_utf8(&bytes).map_err(|_| unavail())?;
        let parsed: Value = serde_json::from_str(text).map_err(|_| unavail())?;
        if !parsed.is_object() {
            return Err(unavail());
        }
        Ok((parsed, bytes))
    };
    let (summary, _) = read_file("summary.json")?;
    if summary.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || summary.get("status").and_then(Value::as_str) != Some("completed")
        || summary.get("profile").and_then(Value::as_str) != Some("lca.model-local.v1")
    {
        return Err(input_err_cat(
            "CALCULATION_RUN_UNSUPPORTED",
            "This directory is not a completed local Model Run.",
            CommandErrorCategory::Precondition,
        ));
    }
    let root_str = root.to_string_lossy().into_owned();
    if kind == "summary" {
        let mut out = summary.as_object().cloned().unwrap();
        out.insert("execution".to_string(), json!("local"));
        out.insert("outputDirectory".to_string(), json!(root_str));
        let mut files = Map::new();
        for n in ["input", "prepared", "result", "summary"] {
            files.insert(
                n.to_string(),
                json!(
                    root.join(format!("{n}.json"))
                        .to_string_lossy()
                        .into_owned()
                ),
            );
        }
        out.insert("files".to_string(), Value::Object(files));
        return Ok(Value::Object(out));
    }
    let (prepared, prepared_bytes) = read_file("prepared.json")?;
    let (result, _) = read_file("result.json")?;
    let prepared_sha = sha256_hex(&prepared_bytes);
    if prepared.get("profileId") != summary.get("profile")
        || result.get("profileId") != summary.get("profile")
        || !prepared.get("modelHash").is_some_and(Value::is_string)
        || prepared.get("modelHash") != result.get("modelHash")
        || result.get("preparedArtifactSha256").and_then(Value::as_str)
            != Some(prepared_sha.as_str())
    {
        return Err(input_err_cat(
            "CALCULATION_ARTIFACT_MISMATCH",
            "Prepared axes and result do not belong to the same calculation.",
            CommandErrorCategory::Precondition,
        ));
    }
    let numeric = prepared
        .get("numeric")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AppError::input("OBJECT_REQUIRED", "numerical axes must be a JSON object.")
        })?;
    let res_obj = result.as_object().unwrap();
    let base_ctx = json!({
        "execution": "local",
        "outputDirectory": root_str,
        "maxResidual": res_obj.get("maxResidual").cloned().unwrap_or(Value::Null),
        "engine": summary.get("engine").cloned().unwrap_or(Value::Null),
        "engineVersion": summary.get("engineVersion").cloned().unwrap_or(Value::Null),
    });
    let extract_kind = |k: &str| -> Result<Value, AppError> {
        let mut entry = base_ctx.as_object().cloned().unwrap();
        if k == "contributions" {
            let items = process_contributions(numeric, res_obj)?;
            entry.insert("kind".to_string(), json!(k));
            entry.insert("count".to_string(), json!(items.len()));
            entry.insert("items".to_string(), Value::Array(items));
            return Ok(Value::Object(entry));
        }
        let comparable = k == "comparable-lcia";
        if comparable && res_obj.get("completeLciaScores").and_then(Value::as_bool) != Some(true) {
            return Err(analysis_invalid(
                "Analysis requires complete saved LCIA scores.",
            ));
        }
        let impact = k == "lcia" || comparable;
        let axes_key = if k == "lci" {
            "inventoryAxes"
        } else if impact {
            "methodAxes"
        } else {
            "views"
        };
        let vals_key = if k == "lci" {
            "g"
        } else if impact {
            "h"
        } else {
            "x"
        };
        let axes = numeric.get(axes_key).and_then(Value::as_array);
        let vals = res_obj.get(vals_key).and_then(Value::as_array);
        let (Some(axes), Some(vals)) = (axes, vals) else {
            return Err(input_err_cat(
                "CALCULATION_RESULT_INVALID",
                "Result amounts and numerical axes are inconsistent.",
                CommandErrorCategory::Precondition,
            ));
        };
        if axes.len() != vals.len()
            || vals
                .iter()
                .any(|v| v.as_f64().is_none_or(|n| !n.is_finite()))
        {
            return Err(input_err_cat(
                "CALCULATION_RESULT_INVALID",
                "Result amounts and numerical axes are inconsistent.",
                CommandErrorCategory::Precondition,
            ));
        }
        let mut items = Vec::with_capacity(vals.len());
        for (ax, v) in axes.iter().zip(vals.iter()) {
            let mut ax_obj = ax
                .as_object()
                .cloned()
                .ok_or_else(|| AppError::input("OBJECT_REQUIRED", "axis must be a JSON object."))?;
            ax_obj.insert("amount".to_string(), v.clone());
            items.push(Value::Object(ax_obj));
        }
        entry.insert("kind".to_string(), json!(k));
        entry.insert("count".to_string(), json!(items.len()));
        entry.insert("items".to_string(), Value::Array(items));
        if comparable {
            entry.insert(
                "reference".to_string(),
                calculation_basis(numeric.get("reference"), summary.get("amount"))?,
            );
        }
        Ok(Value::Object(entry))
    };

    if kind.contains(',') {
        let kinds: Vec<&str> = kind.split(',').collect();
        let mut results_map = Map::new();
        for &k in &kinds {
            results_map.insert(k.to_string(), extract_kind(k)?);
        }
        let mut out = base_ctx.as_object().cloned().unwrap();
        out.insert("kinds".to_string(), json!(kinds));
        out.insert("results".to_string(), Value::Object(results_map));
        Ok(Value::Object(out))
    } else {
        extract_kind(kind)
    }
}

fn parse_result_kinds(raw: &str) -> Result<Vec<&'static str>, AppError> {
    if raw == "all" {
        return Ok(ALL_RESULT_KINDS.to_vec());
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw.split(',') {
        let canonical = match item {
            "lcia" => "lcia",
            "lci" => "lci",
            "activities" => "activities",
            "contributions" => "contributions",
            _ => {
                return Err(AppError::input(
                    "CALCULATION_KIND_INVALID",
                    "--kind must be all or unique comma-separated values from lcia, lci, activities, contributions.",
                ));
            }
        };
        if !seen.insert(canonical) {
            return Err(AppError::input(
                "CALCULATION_KIND_INVALID",
                "--kind must be all or unique comma-separated values from lcia, lci, activities, contributions.",
            ));
        }
        out.push(canonical);
    }
    Ok(out)
}

fn create_and_export_result_dir(
    cwd: &Path,
    out_dir: &Path,
    multi: bool,
    selected_kinds: &[&str],
    raw_data: &Value,
) -> Result<(Vec<crate::envelope::ArtifactRecord>, Value, Value), AppError> {
    if out_dir.exists() {
        return Err(input_err_cat(
            "CALCULATION_OUTPUT_EXISTS",
            "Choose a new output directory for exported results. Existing files are never replaced.",
            CommandErrorCategory::Conflict,
        ));
    }
    fs::create_dir(out_dir).map_err(|_| AppError::cli("CALCULATION_READ_FAILED", "", 1))?;
    export_result_files_to_dir(cwd, out_dir, multi, selected_kinds, raw_data)
}

fn export_result_files_to_dir(
    cwd: &Path,
    out_dir: &Path,
    multi: bool,
    selected_kinds: &[&str],
    raw_data: &Value,
) -> Result<(Vec<crate::envelope::ArtifactRecord>, Value, Value), AppError> {
    let mut artifacts = Vec::new();
    let export_res = (|| -> Result<(Value, usize), AppError> {
        if multi {
            let results = raw_data["results"].as_object().unwrap();
            let mut summarized = Map::new();
            let mut total = 0usize;
            for &k in selected_kinds {
                let entry = &results[k];
                total += entry["items"].as_array().unwrap().len();
                let target = out_dir.join(format!("{k}.json"));
                artifacts.push(write_command_output(
                    cwd,
                    &target.to_string_lossy(),
                    entry,
                    false,
                )?);
                let mut stripped = entry.as_object().cloned().unwrap();
                stripped.shift_remove("items");
                summarized.insert(k.to_string(), Value::Object(stripped));
            }
            let mut d = raw_data.as_object().cloned().unwrap();
            d.insert("results".to_string(), Value::Object(summarized));
            Ok((Value::Object(d), total))
        } else {
            let k = selected_kinds[0];
            let len = raw_data["items"].as_array().unwrap().len();
            let target = out_dir.join(format!("{k}.json"));
            artifacts.push(write_command_output(
                cwd,
                &target.to_string_lossy(),
                raw_data,
                false,
            )?);
            let mut stripped = raw_data.as_object().cloned().unwrap();
            stripped.shift_remove("items");
            Ok((Value::Object(stripped), len))
        }
    })();
    match export_res {
        Ok((data, total)) => Ok((
            artifacts,
            data,
            json!({
                "scope": "saved_run",
                "total": total,
                "returned": 0,
                "truncated": false,
                "completeArtifact": true,
            }),
        )),
        Err(err) => {
            let _ = fs::remove_dir_all(out_dir);
            Err(err)
        }
    }
}

pub fn run_calculation_command(
    args: &[String],
    cwd: &Path,
    is_windows: bool,
    package_root: Option<&Path>,
) -> CliResult {
    let action = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let operation = match action {
        Some(act) => format!("calculation {act}"),
        None => "calculation".to_string(),
    };
    let mut value = CommandResult::new(&operation);
    let json_flag = args.iter().any(|a| a == "--json");

    let outcome = (|| -> Result<CliResult, AppError> {
        if let Some(act) = action
            && !matches!(act, "get" | "result" | "compare")
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Select calculation get, result or compare.",
            ));
        }
        let mut allowed = vec!["help", "json", "dir"];
        if action == Some("result") {
            allowed.extend(["kind", "output-dir"]);
        }
        if action == Some("compare") {
            allowed.push("scenario");
        }
        if action != Some("get") {
            allowed.push("output");
        }
        let parsed = parse_strict_options(
            if action.is_some() { &args[1..] } else { args },
            &allowed,
            &["help", "json"],
            &[],
            "Invalid calculation arguments; inspect calculation --help.",
        )?;
        if action.is_none() || parsed.flags.contains("help") {
            let options = match action {
                Some("get") => json!(["--dir <run-directory>", "--json"]),
                Some("compare") => json!([
                    "--dir <baseline-run>",
                    "--scenario <scenario-run>",
                    "--output <new-file>",
                    "--json"
                ]),
                _ => json!([
                    "--dir <run-directory>",
                    "--kind lcia|lci|activities|contributions|all|<k1,k2,...>",
                    "--output <new-file>",
                    "--output-dir <new-directory>",
                    "--json"
                ]),
            };
            let examples = vec![
                "tiangong-lca calculation get --dir run-1 --json",
                "tiangong-lca calculation result --dir run-1 --kind contributions --output contributions.json --json",
                "tiangong-lca calculation result --dir run-1 --kind all --output-dir exports --json",
                "tiangong-lca calculation compare --dir run-1 --scenario run-2 --json",
            ];
            let effects = "Read saved local Runs. Get reads the completion summary. Result reads one or multiple result kinds from a single verified load, or derives process contributions. Compare reads the actual impact results of two completed Runs with the same reference basis and methods. Use --output or --output-dir for complete large results. Multi-kind stdout caps each kind at 20 items.";
            let help = json!({
                "command": operation,
                "operations": ["get", "result", "compare"],
                "options": options,
                "resultKinds": {
                    "lcia": "LCIA results",
                    "lci": "life cycle inventory",
                    "activities": "process quantities",
                    "contributions": "process contributions"
                },
                "defaults": { "kind": "lcia", "stdoutItemsPerKind": 20 },
                "effects": effects,
                "examples": examples,
            });
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&help).unwrap())
                } else {
                    format!("{}\n\n{effects}\n", examples.join("\n"))
                },
                stderr: String::new(),
            });
        }
        if parsed.singles.contains_key("output") && parsed.singles.contains_key("output-dir") {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "--output and --output-dir are mutually exclusive.",
            ));
        }
        let output_file = optional_text(parsed.singles.get("output"), "--output")?;
        let output_dir_arg = optional_text(parsed.singles.get("output-dir"), "--output-dir")?;
        let dir = require_text(parsed.singles.get("dir"), "--dir")?;
        let selected_kinds = if action == Some("result") {
            let kind_str = match parsed.singles.get("kind") {
                Some(v) => require_text(Some(v), "--kind")?,
                None => "lcia".to_string(),
            };
            parse_result_kinds(&kind_str)?
        } else {
            Vec::new()
        };
        let multi = action == Some("result") && selected_kinds.len() > 1;
        let raw_data = if action == Some("compare") {
            let scenario = require_text(parsed.singles.get("scenario"), "--scenario")?;
            let base_lcia = read_local_calculation(cwd, &dir, "comparable-lcia")?;
            let scen_lcia = read_local_calculation(cwd, &scenario, "comparable-lcia")?;
            value.summary = "Compared LCIA results from two saved calculations.".to_string();
            compare_local_calculations(&base_lcia, &scen_lcia)?
        } else if multi {
            value.summary = format!(
                "Read {} from the saved calculation.",
                selected_kinds.join(", ")
            );
            read_local_calculation(cwd, &dir, &selected_kinds.join(","))?
        } else {
            let kind = if action == Some("get") {
                "summary"
            } else {
                selected_kinds[0]
            };
            let label = match kind {
                "summary" => "calculation status",
                "lcia" => "LCIA results",
                "lci" => "life cycle inventory",
                "activities" => "process quantities",
                _ => "process contributions",
            };
            value.summary = format!("Read {label} from the saved calculation.");
            read_local_calculation(cwd, &dir, kind)?
        };

        value.outcome = "calculation_read".to_string();
        let mut ctx_map = Map::new();
        ctx_map.insert("execution".to_string(), json!("local"));
        if let Some(od) = raw_data.get("outputDirectory") {
            ctx_map.insert("outputDirectory".to_string(), od.clone());
        }
        value.context = Value::Object(ctx_map);
        value.completeness = json!({
            "scope": "saved_run",
            "truncated": false,
        });

        if let Some(od_arg) = output_dir_arg {
            let out_dir = resolve_path(cwd, &od_arg);
            let (exported_arts, exported_data, exported_comp) =
                create_and_export_result_dir(cwd, &out_dir, multi, &selected_kinds, &raw_data)?;
            value.artifacts.extend(exported_arts);
            value.data = exported_data;
            value.completeness = exported_comp;
        } else if multi {
            if let Some(of) = &output_file {
                value
                    .artifacts
                    .push(write_command_output(cwd, of, &raw_data, false)?);
            }
            let results = raw_data["results"].as_object().unwrap();
            let mut summarized = Map::new();
            let mut total = 0usize;
            let mut returned = 0usize;
            let mut truncated = false;
            for &k in &selected_kinds {
                let entry = &results[k];
                let items = entry["items"].as_array().unwrap();
                total += items.len();
                let entry_trunc = output_file.is_none() && items.len() > 20;
                truncated |= entry_trunc;
                let mut stripped = entry.as_object().cloned().unwrap();
                if output_file.is_some() {
                    stripped.shift_remove("items");
                } else {
                    let cap = items.len().min(20);
                    returned += cap;
                    stripped.insert("items".to_string(), Value::Array(items[..cap].to_vec()));
                }
                summarized.insert(k.to_string(), Value::Object(stripped));
            }
            let mut d = raw_data.as_object().cloned().unwrap();
            d.insert("results".to_string(), Value::Object(summarized));
            value.data = Value::Object(d);
            value.completeness = json!({
                "scope": "saved_run",
                "total": total,
                "returned": returned,
                "truncated": truncated,
                "completeArtifact": output_file.is_some(),
            });
        } else if action != Some("get") {
            let items = raw_data["items"].as_array().unwrap();
            if let Some(of) = &output_file {
                value
                    .artifacts
                    .push(write_command_output(cwd, of, &raw_data, false)?);
            }
            if output_file.is_some() || items.len() > 20 {
                let mut stripped = raw_data.as_object().cloned().unwrap();
                let ret = if output_file.is_some() {
                    stripped.shift_remove("items");
                    0
                } else {
                    stripped.insert("items".to_string(), Value::Array(items[..20].to_vec()));
                    20
                };
                value.data = Value::Object(stripped);
                value.completeness = json!({
                    "scope": "saved_run",
                    "total": items.len(),
                    "returned": ret,
                    "truncated": output_file.is_none() && items.len() > 20,
                    "completeArtifact": output_file.is_some(),
                });
            } else {
                value.data = raw_data;
            }
        } else {
            value.data = raw_data;
        }
        value.next_actions = vec![NextAction {
            description: "Read the full inventory from this Run.".to_string(),
            command: format!(
                "tiangong-lca calculation result --dir {} --kind lci --output lci.json --json",
                shell_argument(&dir, is_windows)
            ),
        }];
        attach_reply_template(&mut value, "query-result", package_root);
        Ok(render_result(&value, json_flag, 0))
    })();

    match outcome {
        Ok(res) => res,
        Err(err) => {
            value.artifacts.clear();
            let f = command_failure(&err);
            value.status = "failed".to_string();
            value.summary = f.message.clone();
            value.error = Some(CommandErrorBody {
                code: f.code,
                category: f.category,
                message: f.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_flag, f.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::cell::RefCell;

    fn temp_dir(label: &str) -> PathBuf {
        let id = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-mcalc-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(dir.join("assets/reply-templates")).unwrap();
        for tpl in [
            "query-result",
            "operation-completed",
            "command-failed",
            "conflict-result",
        ] {
            fs::write(dir.join(format!("assets/reply-templates/{tpl}.md")), "ok").unwrap();
        }
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    type MockCallback = Box<dyn Fn(&[String])>;

    struct MockRunner {
        outputs: RefCell<Vec<Result<ModelEngineOutput, AppError>>>,
        on_call: Option<MockCallback>,
    }

    impl MockRunner {
        fn new(outputs: Vec<Result<ModelEngineOutput, AppError>>) -> Self {
            Self {
                outputs: RefCell::new(outputs),
                on_call: None,
            }
        }
    }

    impl ModelEngineRunner for MockRunner {
        fn run(
            &self,
            _exe: &str,
            args: &[String],
            _env: &BTreeMap<String, String>,
            _timeout_ms: u64,
        ) -> Result<ModelEngineOutput, AppError> {
            if let Some(cb) = &self.on_call {
                cb(args);
            }
            self.outputs.borrow_mut().remove(0)
        }
    }

    fn write_ustar_header(path: &str, mode: u32, size: usize) -> [u8; 512] {
        let mut hdr = [0u8; 512];
        let (prefix, name) = if path.len() > 100 {
            path.rsplit_once('/').unwrap()
        } else {
            ("", path)
        };
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        let mode_s = format!("{mode:07o}\0");
        hdr[100..108].copy_from_slice(mode_s.as_bytes());
        let size_s = format!("{size:011o}\0");
        hdr[124..136].copy_from_slice(size_s.as_bytes());
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        hdr[148..156].fill(b' ');
        let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let sum_s = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(sum_s.as_bytes());
        hdr
    }

    fn build_tar_gz(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for &(p, mode, data) in entries {
            tar.extend_from_slice(&write_ustar_header(p, mode, data.len()));
            tar.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar.resize(tar.len() + pad, 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    fn write_complete_run(dir: &Path, amount: f64, h_vals: &[f64], method_count: usize) {
        fs::create_dir_all(dir).unwrap();
        let method_axes: Vec<Value> = (0..method_count)
            .map(|i| json!({ "id": format!("m-{i}"), "version": "01.00.000", "unit": "kg CO2e" }))
            .collect();
        let c_rows: Vec<Value> = h_vals.iter().map(|&v| json!([v])).collect();
        let prepared = json!({
            "profileId": "lca.model-local.v1",
            "modelHash": "hash-1",
            "numeric": {
                "views": [{ "port": { "instance": "0", "flow": "f-1" } }],
                "inventoryAxes": [{ "flowId": "ef-1", "unit": "kg" }],
                "methodAxes": method_axes,
                "b": [[1.0]],
                "c": c_rows,
                "reference": {
                    "flow": { "id": "rf-1", "version": "01.00.000" },
                    "unit": "kg",
                    "pivot": 1.0
                }
            }
        });
        let prep_bytes = serde_json::to_vec(&prepared).unwrap();
        let prep_sha = sha256_hex(&prep_bytes);
        let result = json!({
            "profileId": "lca.model-local.v1",
            "modelHash": "hash-1",
            "preparedArtifactSha256": prep_sha,
            "completeLciaScores": true,
            "maxResidual": 0.0,
            "x": [1.0],
            "g": [1.0],
            "h": h_vals,
        });
        let summary = json!({
            "schemaVersion": 1,
            "status": "completed",
            "profile": "lca.model-local.v1",
            "engine": "model_calculate",
            "engineVersion": "0.1.0",
            "amount": amount,
        });
        fs::write(dir.join("input.json"), "{}").unwrap();
        fs::write(dir.join("prepared.json"), prep_bytes).unwrap();
        fs::write(
            dir.join("result.json"),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("summary.json"),
            serde_json::to_vec(&summary).unwrap(),
        )
        .unwrap();
    }

    fn ready_cap_json() -> String {
        json!({
            "status": "ready",
            "profile": "lca.model-local.v1",
            "inputSchema": "lca.model-input.v1",
            "characterization": "method-defined-sparse",
            "methodCount": 1
        })
        .to_string()
    }

    #[test]
    fn setup_and_install_cover_ustar_verification_and_errors() {
        let dir = temp_dir("setup");
        let state = dir.join("state");
        let mut env = BTreeMap::new();
        env.insert(
            "XDG_STATE_HOME".to_string(),
            state.to_string_lossy().into_owned(),
        );
        env.insert(
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_default(),
        );

        // SystemModelEngineRunner smoke: failure, normal exit, timeout kill.
        let sys = SystemModelEngineRunner;
        assert!(sys.run("/nonexistent-model-bin", &[], &env, 1000).is_err());
        let self_exe = std::env::current_exe().unwrap();
        let ran = sys
            .run(
                self_exe.to_str().unwrap(),
                &["--version".to_string()],
                &env,
                5000,
            )
            .unwrap();
        assert!(ran.status.is_some());
        #[cfg(unix)]
        {
            let timed = sys.run("/bin/sleep", &["2".to_string()], &env, 30).unwrap();
            assert!(timed.status.is_none());
        }

        // Help (text & json) + bad action + bad flags + unconfigured.
        let h_txt = run_setup_command(
            &s(&["--help"]),
            &dir,
            &env,
            Some(&dir),
            &MockRunner::new(vec![]),
        );
        assert_eq!(h_txt.exit_code, 0);
        let h_json = run_setup_command(
            &s(&["model-calculation", "--help", "--json"]),
            &dir,
            &env,
            Some(&dir),
            &MockRunner::new(vec![]),
        );
        assert_eq!(h_json.exit_code, 0);
        assert_eq!(
            run_setup_command(
                &s(&["bogus", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--nope", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--check", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_setup_command(
                &s(&[
                    "model-calculation",
                    "--engine",
                    " ",
                    "--static-cache",
                    "c",
                    "--json"
                ]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            2
        );

        // Configure + check + invalid saved config + engine failures.
        let runner_ok = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(0),
            stdout: ready_cap_json(),
            stderr: String::new(),
        })]);
        let cfg_res = run_setup_command(
            &s(&[
                "model-calculation",
                "--engine",
                "./bin/model_calculate",
                "--static-cache",
                "cache",
                "--json",
            ]),
            &dir,
            &env,
            Some(&dir),
            &runner_ok,
        );
        assert_eq!(cfg_res.exit_code, 0);
        // Now check using saved config.
        let runner_chk = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(0),
            stdout: ready_cap_json(),
            stderr: String::new(),
        })]);
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--check", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &runner_chk
            )
            .exit_code,
            0
        );
        // Engine check failure + unsupported cap + invalid JSON cap.
        for out in [
            Err(AppError::input("E", "e")),
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: "{".to_string(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: "{}".to_string(),
                stderr: String::new(),
            }),
        ] {
            let r = MockRunner::new(vec![out]);
            assert_eq!(
                run_setup_command(
                    &s(&[
                        "model-calculation",
                        "--engine",
                        "model_calculate",
                        "--static-cache",
                        "c",
                        "--json"
                    ]),
                    &dir,
                    &env,
                    Some(&dir),
                    &r
                )
                .exit_code,
                1
            );
        }
        // Corrupt saved config file.
        let cfg_path = model_runtime_file(&env, &dir);
        fs::write(&cfg_path, "{}").unwrap();
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--check", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            1
        );
        fs::write(&cfg_path, "{").unwrap();
        assert_eq!(
            read_model_runtime(&env, &dir).unwrap_err().code,
            "MODEL_RUNTIME_CONFIG_INVALID"
        );
        let _ = fs::remove_file(&cfg_path);

        // --install conflict with --check.
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--install", "pkg", "--check", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            2
        );

        // Build a valid verified local package and install it via run_setup_command.
        let host = current_host_tuple();
        #[cfg(windows)]
        const TEST_EXE_REL: &str = "bin/model_calculate.exe";
        #[cfg(not(windows))]
        const TEST_EXE_REL: &str = "bin/model_calculate";
        let exe_rel = TEST_EXE_REL;
        let entries: Vec<(&str, u32, &[u8])> = vec![
            (exe_rel, 493, b"#!/bin/sh\n"),
            ("cache/lciamethods/cache_manifest.json", 420, b"{}"),
            ("cache/lciamethods/list.json", 420, b"[]"),
            ("cache/lciamethods/flow_factors.json.gz", 420, b"gz"),
        ];
        let tar_gz = build_tar_gz(&entries);
        let pkg_dir = dir.join("pkg");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join("runtime.tar.gz"), &tar_gz).unwrap();
        let manifest_files: Vec<Value> = entries
            .iter()
            .map(|(p, m, d)| {
                json!({ "path": p, "bytes": d.len(), "sha256": sha256_hex(d), "mode": m })
            })
            .collect();
        fs::write(
            pkg_dir.join("manifest.json"),
            json!({
                "schema": "lca.model-runtime-package.v1",
                "platform": host,
                "archive": { "bytes": tar_gz.len(), "sha256": sha256_hex(&tar_gz) },
                "files": manifest_files,
            })
            .to_string(),
        )
        .unwrap();
        let inst_runner = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(0),
            stdout: ready_cap_json(),
            stderr: String::new(),
        })]);
        let inst_res = run_setup_command(
            &s(&[
                "model-calculation",
                "--install",
                pkg_dir.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            &env,
            Some(&dir),
            &inst_runner,
        );
        assert_eq!(inst_res.exit_code, 0);
        assert!(inst_res.stdout.contains("\"installed\":true"));

        // Install error paths: unsupported host, win32 path check, missing/bad manifest, bad fields, bad archive, bad USTAR.
        assert!(
            install_model_runtime_for_host("x", "darwin-x64", &env, &dir, &MockRunner::new(vec![]))
                .is_err()
        );
        assert!(
            install_model_runtime_for_host(
                "missing-pkg",
                "win32-x64",
                &env,
                &dir,
                &MockRunner::new(vec![])
            )
            .is_err()
        );
        assert!(validate_relative_ustar_path("").is_err());
        assert!(validate_relative_ustar_path("../a").is_err());
        assert!(validate_relative_ustar_path(".env").is_err());
        assert!(validate_sha256_hex("short").is_err());
        assert!(ustar_field(&[b'a', 0, b'b'], 0, 3).is_err());
        assert!(ustar_field(&[0xff, 0xfe], 0, 2).is_err());
        assert!(ustar_octal(b"999").is_err());
        assert!(ustar_octal(b"777777777777777777777777").is_err());

        // USTAR edge error checks via extract_verified_ustar_gz.
        let bad_gz = dir.join("bad.tar.gz");
        fs::write(&bad_gz, b"not gzip").unwrap();
        assert!(extract_verified_ustar_gz(&dir.join("missing.gz"), &dir.join("x"), &[]).is_err());
        assert!(extract_verified_ustar_gz(&bad_gz, &dir.join("x"), &[]).is_err());
        let short_tar = {
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            gz.write_all(&[0u8; 512]).unwrap();
            gz.finish().unwrap()
        };
        fs::write(&bad_gz, &short_tar).unwrap();
        assert!(extract_verified_ustar_gz(&bad_gz, &dir.join("x"), &[]).is_err());
        let big_tar = {
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            gz.write_all(&[0u8; 2048]).unwrap();
            gz.finish().unwrap()
        };
        fs::write(&bad_gz, &big_tar).unwrap();
        assert!(extract_verified_ustar_gz(&bad_gz, &dir.join("x"), &[]).is_err());
        // Non-zero trailing bytes.
        let bad_trail = {
            let mut raw = vec![0u8; 1024];
            raw[1023] = 1;
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            gz.write_all(&raw).unwrap();
            gz.finish().unwrap()
        };
        fs::write(&bad_gz, &bad_trail).unwrap();
        assert!(extract_verified_ustar_gz(&bad_gz, &dir.join("x"), &[]).is_err());

        // Corrupt header/checksum, mismatch entry, bad sha, bad padding.
        let spec_one = PackageFileSpec {
            path: "a/b.txt".to_string(),
            bytes: 1,
            sha256: sha256_hex(b"x"),
            mode: 420,
        };
        let mut tar_bad_hdr = vec![0u8; 512 + 512 + 1024];
        tar_bad_hdr[..512].copy_from_slice(&write_ustar_header("a/b.txt", 420, 1));
        tar_bad_hdr[257] = b'X';
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_bad_hdr).unwrap();
        fs::write(&bad_gz, gz.finish().unwrap()).unwrap();
        assert!(
            extract_verified_ustar_gz(&bad_gz, &dir.join("x1"), std::slice::from_ref(&spec_one))
                .is_err()
        );

        let mut tar_mismatch = vec![0u8; 512 + 512 + 1024];
        tar_mismatch[..512].copy_from_slice(&write_ustar_header("a/other.txt", 420, 1));
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_mismatch).unwrap();
        fs::write(&bad_gz, gz.finish().unwrap()).unwrap();
        assert!(
            extract_verified_ustar_gz(&bad_gz, &dir.join("x2"), std::slice::from_ref(&spec_one))
                .is_err()
        );

        let mut tar_bad_sha = vec![0u8; 512 + 512 + 1024];
        tar_bad_sha[..512].copy_from_slice(&write_ustar_header("a/b.txt", 420, 1));
        tar_bad_sha[512] = b'y';
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_bad_sha).unwrap();
        fs::write(&bad_gz, gz.finish().unwrap()).unwrap();
        assert!(
            extract_verified_ustar_gz(&bad_gz, &dir.join("x3"), std::slice::from_ref(&spec_one))
                .is_err()
        );

        let mut tar_bad_pad = vec![0u8; 512 + 512 + 1024];
        tar_bad_pad[..512].copy_from_slice(&write_ustar_header("a/b.txt", 420, 1));
        tar_bad_pad[512] = b'x';
        tar_bad_pad[513] = 1;
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_bad_pad).unwrap();
        fs::write(&bad_gz, gz.finish().unwrap()).unwrap();
        assert!(
            extract_verified_ustar_gz(&bad_gz, &dir.join("x4"), std::slice::from_ref(&spec_one))
                .is_err()
        );

        // Long USTAR prefix path (>100 bytes).
        let long_path = format!("{}/file.txt", "a".repeat(95));
        let spec_long = PackageFileSpec {
            path: long_path.clone(),
            bytes: 1,
            sha256: sha256_hex(b"z"),
            mode: 420,
        };
        let long_gz = build_tar_gz(&[(&long_path, 420, b"z")]);
        fs::write(&bad_gz, &long_gz).unwrap();
        assert!(extract_verified_ustar_gz(&bad_gz, &dir.join("x5"), &[spec_long]).is_ok());

        // Manifest validation errors in install_model_runtime_for_host.
        let bad_pkg = dir.join("bad-pkg");
        fs::create_dir_all(&bad_pkg).unwrap();
        for body in [
            "{".to_string(),
            "[]".to_string(),
            json!({"schema": "bad", "platform": host}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": []}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [1,2,3,4]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [
                {"path": "a", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 777},
                {"path": "b", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "c", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "d", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420}
            ]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [
                {"path": "a", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "A", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "c", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "d", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420}
            ]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [
                {"path": "a", "bytes": 536870912, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "b", "bytes": 536870912, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "c", "bytes": 536870912, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "d", "bytes": 536870912, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "e", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420}
            ]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [
                {"path": "a", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "b", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "c", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "d", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420}
            ]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": [
                {"path": exe_rel, "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": sha256_hex(b"a"), "mode": 420}
            ]}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": manifest_files}).to_string(),
            json!({"schema": "lca.model-runtime-package.v1", "platform": host, "files": manifest_files, "archive": {"bytes": 1, "sha256": sha256_hex(b"x")}}).to_string(),
        ] {
            fs::write(bad_pkg.join("manifest.json"), body).unwrap();
            assert!(
                install_model_runtime_for_host(
                    bad_pkg.to_str().unwrap(),
                    host,
                    &env,
                    &dir,
                    &MockRunner::new(vec![])
                )
                .is_err()
            );
        }
        // Corrupted archive mismatch + cleanup on failed check.
        fs::write(bad_pkg.join("runtime.tar.gz"), b"wrong").unwrap();
        assert!(
            install_model_runtime_for_host(
                bad_pkg.to_str().unwrap(),
                host,
                &env,
                &dir,
                &MockRunner::new(vec![])
            )
            .is_err()
        );
        let fail_runner = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(1),
            stdout: String::new(),
            stderr: String::new(),
        })]);
        assert!(
            install_model_runtime_for_host(
                pkg_dir.to_str().unwrap(),
                host,
                &env,
                &dir,
                &fail_runner
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_prepare_preflight_calculate_and_calculation_commands_cover_all_paths() {
        let dir = temp_dir("model-calc");
        let mut env = BTreeMap::new();
        env.insert(
            "TIANGONG_LCA_MODEL_ENGINE".to_string(),
            "model_calculate".to_string(),
        );
        env.insert(
            "TIANGONG_LCA_MODEL_STATIC_CACHE".to_string(),
            dir.join("cache").to_string_lossy().into_owned(),
        );

        // Prepare happy path with full dependency chain model -> process -> flow -> flowproperty -> unitgroup + background.
        let model = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": "m-1" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                { "referenceToProcess": { "@refObjectId": "p-1", "@version": "01.00.000" } },
                                { "referenceToProcess": { "@refObjectId": "p-bg", "@version": "01.00.000" } }
                            ]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let proc1 = json!({
            "processDataSet": {
                "processInformation": { "dataSetInformation": { "common:UUID": "p-1" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "exchanges": {
                    "exchange": [
                        { "referenceToFlowDataSet": { "@refObjectId": "f-1", "@version": "01.00.000" } },
                        { "referenceToFlowDataSet": { "@refObjectId": "f-1", "@version": "01.00.000" } }
                    ]
                }
            }
        });
        let proc_bg = json!({
            "processDataSet": {
                "processInformation": { "dataSetInformation": { "common:UUID": "p-bg" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "exchanges": { "exchange": [{ "referenceToFlowDataSet": { "@refObjectId": "missing-unexpanded", "@version": "01.00.000" } }] }
            }
        });
        let flow1 = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": "f-1" },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": 0 }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": {
                    "flowProperty": [{ "@dataSetInternalID": "0", "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-1", "@version": "01.00.000" } }]
                }
            }
        });
        let fp1 = json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": "fp-1" },
                    "quantitativeReference": { "referenceToReferenceUnitGroup": { "@refObjectId": "ug-1", "@version": "01.00.000" } }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let ug1 = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": { "dataSetInformation": { "common:UUID": "ug-1" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let bg_lci = json!({ "schemaVersion": 1, "kind": "lci", "complete": true, "source": { "id": "p-bg", "version": "01.00.000" } });
        let ug_file = dir.join("ug1.json");
        fs::write(&ug_file, serde_json::to_string(&ug1).unwrap()).unwrap();
        let prep_req = json!({
            "model": { "content": model },
            "datasets": [
                { "content": proc1 },
                { "content": proc_bg },
                { "content": flow1 },
                { "content": fp1 },
                { "file": "ug1.json" }
            ],
            "backgrounds": [{ "content": bg_lci }],
            "methods": [{ "id": "m-1", "version": "01.00.000" }],
            "amount": 2,
            "cutoffs": [],
            "limits": { "maxDocuments": 20 }
        });
        let prep_req_file = dir.join("prep-req.json");
        fs::write(&prep_req_file, serde_json::to_string(&prep_req).unwrap()).unwrap();
        let ureq_http = crate::supabase_http::UreqTransport;
        let prepared_input = prepare_local_model(
            prep_req.as_object().unwrap(),
            prep_req_file.to_str().unwrap(),
            &dir,
            &env,
            true,
            &ureq_http,
        )
        .unwrap();
        assert_eq!(prepared_input["schemaVersion"], json!("lca.model-input.v1"));
        assert_eq!(prepared_input["datasets"].as_array().unwrap().len(), 5);

        // Prepare via dataset command (requires --output) + error cases.
        let prep_out = dir.join("prepared-input.json");
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        let tidas_runner = crate::tidas_exec::SystemTidasRunner;
        let mut dctx = crate::dataset_local::DatasetCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: Some(&dir),
            emit_json_stdout: true,
            stdin: &mut cursor,
            model_runner: &MockRunner::new(vec![]),
            tidas_runner: &tidas_runner,
            http_transport: &ureq_http,
        };
        let p_no_out = crate::dataset_local::run_dataset_command(
            &s(&[
                "model",
                "prepare",
                "--input",
                prep_req_file.to_str().unwrap(),
                "--json",
            ]),
            &mut dctx,
        );
        assert_eq!(p_no_out.exit_code, 2);
        let p_ok = crate::dataset_local::run_dataset_command(
            &s(&[
                "model",
                "prepare",
                "--input",
                prep_req_file.to_str().unwrap(),
                "--output",
                prep_out.to_str().unwrap(),
                "--json",
            ]),
            &mut dctx,
        );
        assert_eq!(p_ok.exit_code, 0);
        assert!(p_ok.stdout.contains("\"datasetCount\":5"));

        // Prepare validation errors.
        for bad in [
            json!({ "extra": 1 }),
            json!({ "allowRemoteLookup": "yes" }),
            json!({ "methods": "bad" }),
            json!({ "methods": [] }),
            json!({ "methods": [{ "id": "m", "version": "latest" }] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "amount": -1 }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "limits": 1 }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "limits": { "maxDocuments": 0 } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": proc1 } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "datasets": [{ "content": model }] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "datasets": [{ "content": proc1 }], "limits": { "maxDocuments": 1 } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "backgrounds": [{ "content": {} }] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "backgrounds": [{ "content": bg_lci }, { "content": bg_lci }] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "backgrounds": [{ "content": { "schemaVersion": 1, "kind": "lci", "complete": true, "source": { "id": "other", "version": "01.00.000" } } }] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "datasets": [] }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": model }, "datasets": [], "allowRemoteLookup": true }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "remote": { "id": "1", "version": "01.00.000" } } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "file": "rel.json" } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": 1 } }),
            json!({ "methods": [{ "id": "m", "version": "01.00.000" }], "model": { "content": {}, "file": "x" } }),
        ] {
            assert!(
                prepare_local_model(bad.as_object().unwrap(), "-", &dir, &env, true, &ureq_http)
                    .is_err()
            );
        }
        assert!(calc_identity(&json!(1)).is_err());
        assert!(
            parse_calc_ref(
                "flow",
                Some(&json!({"@version": "latest", "@refObjectId": "1"}))
            )
            .is_err()
        );
        assert!(numerical_references("flow", &json!({"flowDataSet": {}})).is_err());
        assert!(
            load_prepare_selection(
                &json!({"file": ug_file.to_str().unwrap()}),
                "-",
                &dir,
                &env,
                true,
                &ureq_http
            )
            .is_ok()
        );
        assert!(
            load_prepare_selection(
                &json!({"file": dir.join("missing.json").to_str().unwrap()}),
                "-",
                &dir,
                &env,
                true,
                &ureq_http
            )
            .is_err()
        );
        let bad_sel = dir.join("bad-sel.json");
        fs::write(&bad_sel, "1").unwrap();
        assert!(
            load_prepare_selection(
                &json!({"file": bad_sel.to_str().unwrap()}),
                "-",
                &dir,
                &env,
                true,
                &ureq_http
            )
            .is_err()
        );
        fs::write(&bad_sel, "{").unwrap();
        assert!(
            load_prepare_selection(
                &json!({"file": bad_sel.to_str().unwrap()}),
                "-",
                &dir,
                &env,
                true,
                &ureq_http
            )
            .is_err()
        );

        // Preflight: ready, blocked, failed, missing file, bad limits.
        let pf_ready = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(0),
            stdout: json!({"status": "ready", "engine": "model_calculate", "engineVersion": "0.1", "report": {}, "blockers": []}).to_string(),
            stderr: String::new(),
        })]);
        let mut dctx_pf = crate::dataset_local::DatasetCommandContext {
            cwd: &dir,
            env: &env,
            offline: true,
            is_windows: false,
            package_root: Some(&dir),
            emit_json_stdout: true,
            stdin: &mut cursor,
            model_runner: &pf_ready,
            tidas_runner: &tidas_runner,
            http_transport: &ureq_http,
        };
        let pf_res = crate::dataset_local::run_dataset_command(
            &s(&[
                "model",
                "preflight",
                "--input",
                prep_out.to_str().unwrap(),
                "--engine",
                "model_calculate",
                "--static-cache",
                dir.join("cache").to_str().unwrap(),
                "--timeout-ms",
                "5000",
                "--max-input-bytes",
                "4194304",
                "--json",
            ]),
            &mut dctx_pf,
        );
        assert_eq!(pf_res.exit_code, 0);
        assert!(pf_res.stdout.contains("--offline"));

        let pf_blocked = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(1),
            stdout: json!({"status": "blocked", "blockers": [{"code": "x"}]}).to_string(),
            stderr: String::new(),
        })]);
        dctx_pf.model_runner = &pf_blocked;
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "preflight",
                    "--input",
                    prep_out.to_str().unwrap(),
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            1
        );
        let pf_fail = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(1),
            stdout: String::new(),
            stderr: "Error: local_input_schema\n".to_string(),
        })]);
        dctx_pf.model_runner = &pf_fail;
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "preflight",
                    "--input",
                    prep_out.to_str().unwrap(),
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            1
        );
        let pf_err = MockRunner::new(vec![Err(AppError::input("E", "e"))]);
        dctx_pf.model_runner = &pf_err;
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "preflight",
                    "--input",
                    prep_out.to_str().unwrap(),
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            1
        );
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&["model", "preflight", "--input", "missing.json", "--json"]),
                &mut dctx_pf
            )
            .exit_code,
            2
        );
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "preflight",
                    "--input",
                    prep_out.to_str().unwrap(),
                    "--max-input-bytes",
                    "abc",
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            2
        );

        // Calculate single + errors + diagnostics.
        let run1_dir = dir.join("run-1");
        let run1_clone = run1_dir.clone();
        let mut calc_runner = MockRunner::new(vec![Ok(ModelEngineOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })]);
        calc_runner.on_call = Some(Box::new(move |_| {
            write_complete_run(&run1_clone, 1.0, &[10.0], 1);
        }));
        dctx_pf.model_runner = &calc_runner;
        let calc_ok = crate::dataset_local::run_dataset_command(
            &s(&[
                "model",
                "calculate",
                "--file",
                prep_out.to_str().unwrap(),
                "--output-dir",
                run1_dir.to_str().unwrap(),
                "--threads",
                "2",
                "--json",
            ]),
            &mut dctx_pf,
        );
        assert_eq!(calc_ok.exit_code, 0);
        // Existing output-dir -> conflict.
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "calculate",
                    "--file",
                    prep_out.to_str().unwrap(),
                    "--output-dir",
                    run1_dir.to_str().unwrap(),
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            1
        );
        // Both/neither --file/--batch, --jobs with --file, --output-dir with --batch.
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&["model", "calculate", "--json"]),
                &mut dctx_pf
            )
            .exit_code,
            2
        );
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "calculate",
                    "--file",
                    "a",
                    "--jobs",
                    "2",
                    "--output-dir",
                    "b",
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            2
        );
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "calculate",
                    "--batch",
                    "a",
                    "--output-dir",
                    "b",
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            2
        );
        // Execution failed with diagnostic detail (both input_err & engine code) + runner Err.
        for out in [
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "Error: study_connection_direction_mismatch flow=f1\n".to_string(),
            }),
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "Error: local_input_schema\n".to_string(),
            }),
            Err(AppError::input("E", "e")),
        ] {
            let r = MockRunner::new(vec![out]);
            let mut c_err = std::io::Cursor::new(Vec::<u8>::new());
            let mut dctx_err = crate::dataset_local::DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline: true,
                is_windows: false,
                package_root: Some(&dir),
                emit_json_stdout: true,
                stdin: &mut c_err,
                model_runner: &r,
                tidas_runner: &tidas_runner,
                http_transport: &ureq_http,
            };
            assert_eq!(
                crate::dataset_local::run_dataset_command(
                    &s(&[
                        "model",
                        "calculate",
                        "--file",
                        prep_out.to_str().unwrap(),
                        "--output-dir",
                        dir.join("run-fail").to_str().unwrap(),
                        "--json"
                    ]),
                    &mut dctx_err
                )
                .exit_code,
                1
            );
        }
        assert!(validate_threads(Some("0"), "--threads").is_err());
        assert!(validate_run_limits(Some("0"), None).is_err());
        assert!(validate_run_limits(None, Some(0)).is_err());
        assert_eq!(calculation_diagnostic("no error").0, "");

        // Batch calculation (complete + partial failure + validation errors).
        let b_out1 = dir.join("batch-r1");
        let b_out2 = dir.join("batch-r2");
        let batch_file = dir.join("batch.json");
        fs::write(
            &batch_file,
            json!({
                "schemaVersion": "lca.model-batch-input.v1",
                "items": [
                    { "id": "s1", "file": "prepared-input.json", "outputDir": "batch-r1" },
                    { "id": "s2", "file": "prepared-input.json", "outputDir": "batch-r2" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let b_out1_c = b_out1.clone();
        let b_out2_c = b_out2.clone();
        let mut b_runner = MockRunner::new(vec![
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: json!({"capabilities": {"batch": true}}).to_string(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: json!({
                    "profile": "lca.model-local.v1",
                    "totalCount": 2,
                    "completedCount": 1,
                    "failedCount": 1,
                    "items": [
                        { "id": "s1", "status": "completed", "outputDirectory": b_out1.to_string_lossy() },
                        { "id": "s2", "status": "failed", "outputDirectory": b_out2.to_string_lossy(), "error": "local_input_schema: bad" }
                    ]
                })
                .to_string(),
                stderr: String::new(),
            }),
        ]);
        b_runner.on_call = Some(Box::new(move |args| {
            if args.first().map(String::as_str) == Some("--batch") {
                write_complete_run(&b_out1_c, 1.0, &[10.0], 1);
            }
        }));
        dctx_pf.model_runner = &b_runner;
        let b_partial = crate::dataset_local::run_dataset_command(
            &s(&[
                "model",
                "calculate",
                "--batch",
                batch_file.to_str().unwrap(),
                "--jobs",
                "2",
                "--json",
            ]),
            &mut dctx_pf,
        );
        assert_eq!(b_partial.exit_code, 1);
        assert!(b_partial.stdout.contains("partially failed"));

        // Clean single-item batch (exit 0).
        let b_clean_file = dir.join("batch-clean.json");
        fs::write(
            &b_clean_file,
            json!({
                "schemaVersion": "lca.model-batch-input.v1",
                "items": [{ "id": "s2", "file": "prepared-input.json", "outputDir": "batch-r2", "maxInputBytes": 4194304 }]
            })
            .to_string(),
        )
        .unwrap();
        let mut b_ok_runner = MockRunner::new(vec![
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: json!({"capabilities": {"batch": true}}).to_string(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: json!({
                    "profile": "lca.model-local.v1",
                    "totalCount": 1,
                    "completedCount": 1,
                    "failedCount": 0,
                    "items": [{ "id": "s2", "status": "completed", "outputDirectory": b_out2.to_string_lossy() }]
                })
                .to_string(),
                stderr: String::new(),
            }),
        ]);
        b_ok_runner.on_call = Some(Box::new(move |args| {
            if args.first().map(String::as_str) == Some("--batch") {
                write_complete_run(&b_out2_c, 1.0, &[12.0], 1);
            }
        }));
        dctx_pf.model_runner = &b_ok_runner;
        assert_eq!(
            crate::dataset_local::run_dataset_command(
                &s(&[
                    "model",
                    "calculate",
                    "--batch",
                    b_clean_file.to_str().unwrap(),
                    "--json"
                ]),
                &mut dctx_pf
            )
            .exit_code,
            0
        );

        // Calculation get / result (single, multi, all, >20 cap, --output, --output-dir) / compare.
        let run_big = dir.join("run-big");
        write_complete_run(&run_big, 1.0, &[1.0; 25], 25);
        assert_eq!(
            run_calculation_command(&s(&["--help"]), &dir, false, Some(&dir)).exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(&s(&["get", "--help", "--json"]), &dir, false, Some(&dir))
                .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&["compare", "--help", "--json"]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(&s(&["bogus", "--json"]), &dir, false, Some(&dir)).exit_code,
            2
        );
        assert_eq!(
            run_calculation_command(&s(&["get", "--bad", "--json"]), &dir, false, Some(&dir))
                .exit_code,
            2
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    "x",
                    "--output",
                    "a",
                    "--output-dir",
                    "b",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "bad",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "lcia,lcia",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_calculation_command(
                &s(&["get", "--dir", run1_dir.to_str().unwrap(), "--json"]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        // Single kind <=20, single kind >20 truncated, single kind --output, single kind --output-dir.
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "activities",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "lci",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        let r_trunc = run_calculation_command(
            &s(&[
                "result",
                "--dir",
                run_big.to_str().unwrap(),
                "--kind",
                "lcia",
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
        );
        assert_eq!(r_trunc.exit_code, 0);
        assert!(r_trunc.stdout.contains("\"truncated\":true"));
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "contributions",
                    "--output",
                    dir.join("c.json").to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "lcia",
                    "--output-dir",
                    dir.join("exp-single").to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        // Multi kind: stdout (capped), --output, --output-dir, existing --output-dir conflict.
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run_big.to_str().unwrap(),
                    "--kind",
                    "all",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "lcia,lci",
                    "--output",
                    dir.join("multi.json").to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        let exp_all = dir.join("exp-all");
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "all",
                    "--output-dir",
                    exp_all.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    run1_dir.to_str().unwrap(),
                    "--kind",
                    "all",
                    "--output-dir",
                    exp_all.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            1
        );
        // Compare run1 vs b_out2.
        let cmp = run_calculation_command(
            &s(&[
                "compare",
                "--dir",
                run1_dir.to_str().unwrap(),
                "--scenario",
                b_out2.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
        );
        assert_eq!(cmp.exit_code, 0);
        let cmp_v: Value = serde_json::from_str(&cmp.stdout).unwrap();
        assert_eq!(cmp_v["data"]["items"][0]["change"], json!(2));

        // Corrupt run artifacts & analysis error branches.
        let bad_run = dir.join("bad-run");
        write_complete_run(&bad_run, 1.0, &[10.0], 1);
        assert!(read_local_calculation(&dir, "missing-run", "summary").is_err());
        fs::write(
            bad_run.join("summary.json"),
            json!({"schemaVersion": 2}).to_string(),
        )
        .unwrap();
        assert!(read_local_calculation(&dir, bad_run.to_str().unwrap(), "summary").is_err());
        write_complete_run(&bad_run, 1.0, &[10.0], 1);
        fs::write(
            bad_run.join("result.json"),
            json!({"profileId": "wrong"}).to_string(),
        )
        .unwrap();
        assert!(read_local_calculation(&dir, bad_run.to_str().unwrap(), "lcia").is_err());
        assert!(checked_product(1e308, 1e308).is_err());
        assert!(
            compare_local_calculations(
                &json!({"reference": {"a": 1}, "items": []}),
                &json!({"reference": {"a": 2}, "items": []})
            )
            .is_err()
        );
        assert!(compare_local_calculations(
            &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount":1},{"id":"m","version":"1","unit":"u","amount":1}]}),
            &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount":1}]})
        ).is_err());
        assert!(compare_local_calculations(
            &json!({"reference": {"a": 1}, "items": [{"id":"m1","version":"1","unit":"u","amount":1}]}),
            &json!({"reference": {"a": 1}, "items": [{"id":"m2","version":"1","unit":"u","amount":1}]})
        ).is_err());
        assert!(compare_local_calculations(
            &json!({"reference": {"a": 1}, "items": [{"id":"m1","version":"1","unit":"u","amount":1}]}),
            &json!({"reference": {"a": 1}, "items": [{"id":"m1","version":"1","unit":"u","amount":1},{"id":"m2","version":"1","unit":"u","amount":2}]})
        ).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_calc_edge_errors_cover_batch_artifacts_and_analysis() {
        let dir = temp_dir("edges");
        let mut env = BTreeMap::new();
        env.insert(
            "TIANGONG_LCA_MODEL_ENGINE".to_string(),
            "model_calculate".to_string(),
        );
        env.insert(
            "TIANGONG_LCA_MODEL_STATIC_CACHE".to_string(),
            dir.join("cache").to_string_lossy().into_owned(),
        );
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        let runner = MockRunner::new(vec![]);
        let ureq_http = crate::supabase_http::UreqTransport;
        let ctx = ModelCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: Some(&dir),
            stdin: &mut cursor,
            runner: &runner,
            http_transport: &ureq_http,
        };

        // canonical_output_key case-sensitive & case-insensitive + relative path + verify_run_artifacts errors.
        let k_cs = canonical_output_key(&dir, "sub/new-dir", false);
        let k_ci = canonical_output_key(&dir, "sub/new-dir", true);
        assert!(k_cs.ends_with("new-dir"));
        assert!(k_ci.ends_with("new-dir"));
        assert!(paths_overlap(&k_cs, &k_cs));
        let bad_out = dir.join("bad-out");
        fs::create_dir_all(&bad_out).unwrap();
        assert!(verify_run_artifacts(&bad_out).is_err());
        fs::write(
            bad_out.join("summary.json"),
            json!({"status": "failed"}).to_string(),
        )
        .unwrap();
        assert!(verify_run_artifacts(&bad_out).is_err());
        fs::write(
            bad_out.join("summary.json"),
            json!({"status": "completed", "profile": "lca.model-local.v1"}).to_string(),
        )
        .unwrap();
        assert!(verify_run_artifacts(&bad_out).is_err());

        // Single calculate input validation errors.
        assert!(calculate_local_single(&json!({}), None, None, "r", None, None, &ctx).is_err());
        assert!(
            calculate_local_single(
                &json!({"schemaVersion": "lca.model-input.v1", "limits": 1}),
                None,
                None,
                "r",
                None,
                None,
                &ctx
            )
            .is_err()
        );
        assert!(
            calculate_local_single(
                &json!({"schemaVersion": "lca.model-input.v1", "limits": {"maxInputBytes": "bad"}}),
                None,
                None,
                "r",
                None,
                None,
                &ctx
            )
            .is_err()
        );
        assert!(
            calculate_local_single(
                &json!({"schemaVersion": "lca.model-input.v1", "limits": {"maxInputBytes": 1}}),
                None,
                None,
                "r",
                None,
                None,
                &ctx
            )
            .is_err()
        );
        let dummy_in = json!({"schemaVersion": "lca.model-input.v1"});
        let empty_parsed = ParsedOptions::default();
        // Batch manifest errors.
        let valid_scen = dir.join("scen.json");
        fs::write(&valid_scen, serde_json::to_string(&dummy_in).unwrap()).unwrap();
        let bad_scen = dir.join("bad-scen.json");
        fs::write(&bad_scen, "{").unwrap();
        let wrong_schema = dir.join("wrong-scen.json");
        fs::write(&wrong_schema, "{}").unwrap();
        let existing_od = dir.join("exists-od");
        fs::create_dir_all(&existing_od).unwrap();
        let scen_dir = dir.join("scen-dir");
        fs::create_dir_all(&scen_dir).unwrap();
        let non_utf8 = dir.join("non-utf8.json");
        fs::write(&non_utf8, [0xff, 0xfe]).unwrap();
        assert!(read_bounded_scenario_file(&dir.join("missing.json"), 1024, "x").is_err());
        assert!(read_bounded_scenario_file(&scen_dir, 1024, "x").is_err());
        assert!(read_bounded_scenario_file(&valid_scen, 1, "x").is_err());
        assert!(read_bounded_scenario_file(&non_utf8, 1024, "x").is_err());
        for bad_batch in [
            json!(1),
            json!({"schemaVersion": "bad", "items": []}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [1]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "scen.json", "outputDir": "o1"}, {"id": "a", "file": "scen.json", "outputDir": "o2"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "scen.json"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "scen.json", "outputDir": "o1"}, {"id": "b", "file": "scen.json", "outputDir": "o1/sub"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "scen.json", "outputDir": "exists-od"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "bad-scen.json", "outputDir": "o1"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "wrong-scen.json", "outputDir": "o1"}]}),
            json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "a", "file": "scen.json", "outputDir": "o1", "maxInputBytes": 1}]}),
        ] {
            assert!(calculate_local_batch(&bad_batch, "-", &empty_parsed, &ctx).is_err());
        }
        // Batch probe & report validation failures.
        let one_batch = json!({
            "schemaVersion": "lca.model-batch-input.v1",
            "items": [{"id": "s1", "file": "scen.json", "outputDir": "o-probe"}]
        });
        for outputs in [
            vec![Err(AppError::input("E", "e"))],
            vec![Ok(ModelEngineOutput { status: Some(0), stdout: "{".to_string(), stderr: String::new() })],
            vec![Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": false}}).to_string(), stderr: String::new() })],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Err(AppError::input("E", "e")),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(0), stdout: "{}".to_string(), stderr: String::new() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(1), stdout: "{}".to_string(), stderr: "Error: local_input_schema\n".to_string() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"items": [1]}).to_string(), stderr: String::new() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"items": [{}]}).to_string(), stderr: String::new() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"items": [{"id": "s1"}]}).to_string(), stderr: String::new() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"items": [{"id": "wrong", "outputDirectory": "o-probe"}]}).to_string(), stderr: String::new() }),
            ],
            vec![
                Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
                Ok(ModelEngineOutput {
                    status: Some(0),
                    stdout: json!({
                        "profile": "wrong",
                        "totalCount": 1,
                        "completedCount": 0,
                        "failedCount": 1,
                        "items": [{"id": "s1", "status": "failed", "outputDirectory": dir.join("o-probe").to_string_lossy(), "error": "unknown_err"}]
                    }).to_string(),
                    stderr: String::new(),
                }),
            ],
        ] {
            let r = MockRunner::new(outputs);
            let mut c2 = std::io::Cursor::new(Vec::<u8>::new());
            let ctx2 = ModelCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: Some(&dir),
                stdin: &mut c2,
                runner: &r,
                http_transport: &ureq_http,
            };
            assert!(calculate_local_batch(&one_batch, "-", &empty_parsed, &ctx2).is_err());
        }

        // Analysis & read_local_calculation error branches.
        assert!(parse_f64_vec(Some(&json!([1.0])), "x", 2).is_err());
        assert!(parse_f64_vec(Some(&json!(["bad"])), "x", 1).is_err());
        assert!(method_axis_json(&json!(1)).is_err());
        assert!(method_axis_json(&json!({})).is_err());
        assert!(process_contributions(&Map::new(), &Map::new()).is_err());
        let ok_res = json!({"completeLciaScores": true, "x": [1.0], "h": [99.0]});
        let ok_res_map = ok_res.as_object().unwrap();
        for bad_num in [
            json!({}),
            json!({"views": [1]}),
            json!({"views": [{"port": {}}]}),
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}]}),
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1.0]]}),
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1.0]], "c": [[1.0], [2.0]]}),
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1.0]], "c": [[1.0]]}),
        ] {
            assert!(process_contributions(bad_num.as_object().unwrap(), ok_res_map).is_err());
        }
        assert!(calculation_basis(None, Some(&json!(1))).is_err());
        assert!(calculation_basis(Some(&json!({})), Some(&json!(1))).is_err());
        assert!(calculation_basis(Some(&json!({"flow": {}})), None).is_err());
        assert!(
            calculation_basis(Some(&json!({"flow": {}, "pivot": 0})), Some(&json!(1))).is_err()
        );
        assert!(
            calculation_basis(
                Some(&json!({"flow": {"id": "f", "version": "1"}, "unit": "kg", "pivot": -1.0})),
                Some(&json!(1))
            )
            .unwrap()["directionSign"]
                == json!(-1)
        );
        assert!(
            compare_local_calculations(
                &json!({"reference": {"a": 1}, "items": []}),
                &json!({"reference": {"a": 1}, "items": []})
            )
            .is_err()
        );
        assert!(
            compare_local_calculations(
                &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount":"bad"}]}),
                &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount":1}]})
            )
            .is_err()
        );
        assert!(
            compare_local_calculations(
                &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount": -1e308}]}),
                &json!({"reference": {"a": 1}, "items": [{"id":"m","version":"1","unit":"u","amount": 1e308}]})
            )
            .is_err()
        );

        // read_local_calculation corruptions & default --kind + output-dir creation error.
        let rdir = dir.join("run-corrupt");
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        assert_eq!(
            run_calculation_command(
                &s(&["result", "--dir", rdir.to_str().unwrap(), "--json"]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "result",
                    "--dir",
                    rdir.to_str().unwrap(),
                    "--output-dir",
                    dir.join("no-parent/x").to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            1
        );
        // Non-object summary.json, missing numeric, incomplete lcia, mismatched axis lengths, non-object axis.
        fs::write(rdir.join("summary.json"), "[]").unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "summary").is_err());

        write_complete_run(&rdir, 1.0, &[1.0], 1);
        let prep_no_num = json!({"profileId": "lca.model-local.v1", "modelHash": "h"});
        let pbytes = serde_json::to_vec(&prep_no_num).unwrap();
        let psha = sha256_hex(&pbytes);
        fs::write(rdir.join("prepared.json"), pbytes).unwrap();
        fs::write(
            rdir.join("result.json"),
            json!({"profileId": "lca.model-local.v1", "modelHash": "h", "preparedArtifactSha256": psha}).to_string(),
        )
        .unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia").is_err());

        let prep_bad_ax = json!({"profileId": "lca.model-local.v1", "modelHash": "h", "numeric": {"methodAxes": [1]}});
        let pbytes2 = serde_json::to_vec(&prep_bad_ax).unwrap();
        let psha2 = sha256_hex(&pbytes2);
        fs::write(rdir.join("prepared.json"), pbytes2).unwrap();
        fs::write(
            rdir.join("result.json"),
            json!({"profileId": "lca.model-local.v1", "modelHash": "h", "preparedArtifactSha256": psha2, "completeLciaScores": false, "h": [1.0]}).to_string(),
        )
        .unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "comparable-lcia").is_err());
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia").is_err());
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lci").is_err());
        fs::write(
            rdir.join("result.json"),
            json!({"profileId": "lca.model-local.v1", "modelHash": "h", "preparedArtifactSha256": psha2, "h": [1.0, 2.0]}).to_string(),
        )
        .unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia").is_err());

        // Also cover list_field non-array branch + flow string pivot + non-string id.
        assert_eq!(list_field(Some(&json!(1))).len(), 1);
        let flow_str_pivot = json!({
            "flowDataSet": {
                "flowInformation": { "quantitativeReference": { "referenceToReferenceFlowProperty": "0" } },
                "flowProperties": {
                    "flowProperty": { "@dataSetInternalID": 0, "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-1", "@version": "01.00.000" } }
                }
            }
        });
        assert_eq!(
            numerical_references("flow", &flow_str_pivot).unwrap().len(),
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_calc_remaining_error_and_branch_coverage() {
        let dir = temp_dir("rem");
        let mut env = BTreeMap::new();
        let state = dir.join("state");
        env.insert(
            "XDG_STATE_HOME".to_string(),
            state.to_string_lossy().into_owned(),
        );

        // read_model_runtime: directory at model-runtime.json + non-object JSON.
        let rt_file = model_runtime_file(&env, &dir);
        fs::create_dir_all(&rt_file).unwrap();
        assert!(read_model_runtime(&env, &dir).is_err());
        fs::remove_dir_all(&rt_file).unwrap();
        fs::write(&rt_file, "[]").unwrap();
        assert!(read_model_runtime(&env, &dir).is_err());
        let _ = fs::remove_file(&rt_file);

        // setup_model_runtime: non-object cap JSON, bare engine name, config save error.
        let ok_cap = json!({
            "status": "ready",
            "profile": "lca.model-local.v1",
            "inputSchema": "lca.model-input.v1",
            "characterization": "method-defined-sparse",
            "methodCount": 1
        })
        .to_string();
        assert!(
            setup_model_runtime(
                Some("model_calculate"),
                Some("cache"),
                true,
                &env,
                &dir,
                &MockRunner::new(vec![Ok(ModelEngineOutput {
                    status: Some(0),
                    stdout: "[]".to_string(),
                    stderr: String::new(),
                })])
            )
            .is_err()
        );
        assert!(
            setup_model_runtime(
                Some("model_calculate"),
                Some("cache"),
                false,
                &env,
                &dir,
                &MockRunner::new(vec![Ok(ModelEngineOutput {
                    status: Some(0),
                    stdout: ok_cap.clone(),
                    stderr: String::new(),
                })])
            )
            .is_ok()
        );
        let file_state = dir.join("state-as-file");
        fs::write(&file_state, "x").unwrap();
        let mut bad_env = BTreeMap::new();
        bad_env.insert(
            "XDG_STATE_HOME".to_string(),
            file_state.to_string_lossy().into_owned(),
        );
        assert!(
            setup_model_runtime(
                Some("/bin/eng"),
                Some("cache"),
                false,
                &bad_env,
                &dir,
                &MockRunner::new(vec![Ok(ModelEngineOutput {
                    status: Some(0),
                    stdout: ok_cap.clone(),
                    stderr: String::new(),
                })])
            )
            .is_err()
        );

        // extract_verified_ustar_gz errors: root is file, invalid header fields, write error, exact 512-byte file.
        let exact_512 = vec![b'z'; 512];
        let spec_512 = vec![PackageFileSpec {
            path: "a.bin".to_string(),
            bytes: 512,
            sha256: sha256_hex(&exact_512),
            mode: 420,
        }];
        let tar_512 = build_tar_gz(&[("a.bin", 420, &exact_512)]);
        let gz_512 = dir.join("exact512.tar.gz");
        fs::write(&gz_512, &tar_512).unwrap();
        assert!(extract_verified_ustar_gz(&gz_512, &file_state, &spec_512).is_err());
        let out_512 = dir.join("out-512");
        assert!(extract_verified_ustar_gz(&gz_512, &out_512, &spec_512).is_ok());
        // Already exists -> create_new fails -> write extracted runtime file error.
        assert!(extract_verified_ustar_gz(&gz_512, &out_512, &spec_512).is_err());

        // Helper to build a mutated single-file USTAR gz.
        let write_mut_tar = |name: &str, mutate: &dyn Fn(&mut [u8])| -> PathBuf {
            let mut tar = vec![0u8; 512 + 1024];
            tar[0..3].copy_from_slice(b"a.b");
            tar[100..108].copy_from_slice(b"0000644\0");
            tar[124..136].copy_from_slice(b"00000000000\0");
            tar[156] = b'0';
            tar[257..263].copy_from_slice(b"ustar\0");
            tar[263..265].copy_from_slice(b"00");
            mutate(&mut tar[0..512]);
            if tar[148] == 0 {
                let sum: u64 = tar[0..512]
                    .iter()
                    .enumerate()
                    .map(|(i, &b)| u64::from(if (148..156).contains(&i) { b' ' } else { b }))
                    .sum();
                let chk = format!("{sum:06o}\0 ");
                tar[148..156].copy_from_slice(chk.as_bytes());
            }
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&tar).unwrap();
            let p = dir.join(name);
            fs::write(&p, enc.finish().unwrap()).unwrap();
            p
        };
        let empty_spec = vec![PackageFileSpec {
            path: "a.b".to_string(),
            bytes: 0,
            sha256: sha256_hex(b""),
            mode: 420,
        }];
        let bad_chk = write_mut_tar("m1.tgz", &|h| h[148..156].copy_from_slice(b"zzzzzzzz"));
        let bad_pfx = write_mut_tar("m2.tgz", &|h| h[345] = 0xff);
        let bad_nam = write_mut_tar("m3.tgz", &|h| h[0] = 0xff);
        let bad_mod = write_mut_tar("m4.tgz", &|h| h[100..108].copy_from_slice(b"9999999\0"));
        let bad_siz = write_mut_tar("m5.tgz", &|h| h[124..136].copy_from_slice(b"99999999999\0"));
        let bad_lnk = write_mut_tar("m6.tgz", &|h| h[157] = 0xff);
        for (idx, p) in [bad_chk, bad_pfx, bad_nam, bad_mod, bad_siz, bad_lnk]
            .iter()
            .enumerate()
        {
            assert!(
                extract_verified_ustar_gz(p, &dir.join(format!("m-out-{idx}")), &empty_spec)
                    .is_err()
            );
        }

        // install_model_runtime_for_host error paths.
        let pkg = dir.join("bad-pkg");
        fs::create_dir_all(&pkg).unwrap();
        fs::write(pkg.join("manifest.json"), [0xffu8, 0xfe]).unwrap();
        assert!(
            install_model_runtime_for_host(
                pkg.to_str().unwrap(),
                "linux-x64",
                &env,
                &dir,
                &MockRunner::new(vec![])
            )
            .is_err()
        );
        let dummy_sha = "a".repeat(64);
        for bad_man in [
            json!({"schema": "lca.model-runtime-package.v1", "platform": "linux-x64", "files": [
                {"path": "../bad", "bytes": 1, "sha256": dummy_sha, "mode": 493},
                {"path": "b", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "c", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "d", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ]}),
            json!({"schema": "lca.model-runtime-package.v1", "platform": "linux-x64", "files": [
                {"path": "bin/model_calculate", "bytes": 9999999999u64, "sha256": dummy_sha, "mode": 493},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ]}),
            json!({"schema": "lca.model-runtime-package.v1", "platform": "linux-x64", "files": [
                {"path": "bin/model_calculate", "bytes": 1, "sha256": "bad", "mode": 493},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ]}),
            json!({"schema": "lca.model-runtime-package.v1", "platform": "linux-x64", "files": [
                {"path": "bin/model_calculate", "bytes": 1, "sha256": dummy_sha, "mode": 493},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ], "archive": {"bytes": 0, "sha256": dummy_sha}}),
            json!({"schema": "lca.model-runtime-package.v1", "platform": "linux-x64", "files": [
                {"path": "bin/model_calculate", "bytes": 1, "sha256": dummy_sha, "mode": 493},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ], "archive": {"bytes": 10, "sha256": "bad"}}),
        ] {
            fs::write(pkg.join("manifest.json"), bad_man.to_string()).unwrap();
            assert!(
                install_model_runtime_for_host(
                    pkg.to_str().unwrap(),
                    "linux-x64",
                    &env,
                    &dir,
                    &MockRunner::new(vec![])
                )
                .is_err()
            );
        }
        // Valid manifest + corrupt archive matching archive sha256 -> hits bad_env stage error & extract error.
        let bad_arc = b"not-a-gzip-archive";
        fs::write(pkg.join("runtime.tar.gz"), bad_arc).unwrap();
        let valid_man = json!({
            "schema": "lca.model-runtime-package.v1",
            "platform": "linux-x64",
            "files": [
                {"path": "bin/model_calculate", "bytes": 1, "sha256": dummy_sha, "mode": 493},
                {"path": "cache/lciamethods/cache_manifest.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/list.json", "bytes": 1, "sha256": dummy_sha, "mode": 420},
                {"path": "cache/lciamethods/flow_factors.json.gz", "bytes": 1, "sha256": dummy_sha, "mode": 420}
            ],
            "archive": {"bytes": bad_arc.len(), "sha256": sha256_hex(bad_arc)}
        });
        fs::write(pkg.join("manifest.json"), valid_man.to_string()).unwrap();
        assert!(
            install_model_runtime_for_host(
                pkg.to_str().unwrap(),
                "linux-x64",
                &bad_env,
                &dir,
                &MockRunner::new(vec![])
            )
            .is_err()
        );
        assert!(
            install_model_runtime_for_host(
                pkg.to_str().unwrap(),
                "linux-x64",
                &env,
                &dir,
                &MockRunner::new(vec![])
            )
            .is_err()
        );
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--install", " ", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_setup_command(
                &s(&["model-calculation", "--install", "no-such-pkg", "--json"]),
                &dir,
                &env,
                Some(&dir),
                &MockRunner::new(vec![])
            )
            .exit_code,
            1
        );

        // verify_run_artifacts invalid JSON summary.
        let bad_sum_dir = dir.join("bad-sum");
        fs::create_dir_all(&bad_sum_dir).unwrap();
        fs::write(bad_sum_dir.join("summary.json"), "{").unwrap();
        assert!(verify_run_artifacts(&bad_sum_dir).is_err());

        // calc_identity / parse_calc_ref / numerical_references / load_prepare_selection / prepare_local_model errors.
        assert!(calc_identity(&json!({"processDataSet": {}, "flowDataSet": {}})).is_err());
        assert!(calc_identity(&json!({"processDataSet": {}})).is_err());
        assert!(calc_identity(&json!({"processDataSet": {"processInformation": {"dataSetInformation": {"common:UUID": "u1"}}}})).is_err());
        assert!(parse_calc_ref("process", None).is_err());
        assert!(parse_calc_ref("process", Some(&json!({}))).is_err());
        assert!(parse_calc_ref("process", Some(&json!({"@version": "01.00.000"}))).is_err());
        assert!(numerical_references("model", &json!({"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"technology": {"processes": {"processInstance": [{}]}}}}} )).is_err());
        assert!(
            numerical_references(
                "process",
                &json!({"processDataSet": {"exchanges": {"exchange": [{}]}}})
            )
            .is_err()
        );
        assert!(numerical_references("flow", &json!({"flowDataSet": {"flowInformation": {"quantitativeReference": {"referenceToReferenceFlowProperty": "0"}}, "flowProperties": {"flowProperty": [{"@dataSetInternalID": "0"}]}}})).is_err());
        assert!(numerical_references("flowproperty", &json!({"flowPropertyDataSet": {}})).is_err());
        let ureq_http_sel = crate::supabase_http::UreqTransport;
        assert!(load_prepare_selection(&json!(1), "-", &dir, &env, true, &ureq_http_sel).is_err());
        assert!(
            load_prepare_selection(&json!({"file": " "}), "-", &dir, &env, true, &ureq_http_sel)
                .is_err()
        );

        let m_doc = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000001" },
                    "technology": { "processes": { "processInstance": [{ "referenceToProcess": { "@refObjectId": "00000000-0000-4000-8000-000000000011", "@version": "01.00.000" } }] } }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let p_doc = json!({
            "processDataSet": {
                "processInformation": { "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000011" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "exchanges": { "exchange": [{ "referenceToFlowDataSet": { "@refObjectId": "00000000-0000-4000-8000-000000000021", "@version": "01.00.000" } }] }
            }
        });
        let f_doc = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000021" },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": { "flowProperty": [{ "@dataSetInternalID": "0", "referenceToFlowPropertyDataSet": { "@refObjectId": "00000000-0000-4000-8000-000000000031", "@version": "01.00.000" } }] }
            }
        });
        let fp_doc = json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000031" },
                    "quantitativeReference": { "referenceToReferenceUnitGroup": { "@refObjectId": "00000000-0000-4000-8000-000000000041", "@version": "01.00.000" } }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let ug_doc = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": { "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000041" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let ureq_http = crate::supabase_http::UreqTransport;
        for bad_prep in [
            json!({"methods": [1]}),
            json!({"methods": [{}]}),
            json!({"methods": [{"id": "m1"}]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": {}}}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": p_doc}}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "datasets": 123}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "datasets": [1]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "datasets": [{"content": {}}]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "backgrounds": 123}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "backgrounds": [1]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "backgrounds": [{"content": {"schemaVersion": 1, "kind": "lci", "complete": true}}]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "backgrounds": [{"content": {"schemaVersion": 1, "kind": "lci", "complete": true, "source": {}}}] }),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "backgrounds": [{"content": {"schemaVersion": 1, "kind": "lci", "complete": true, "source": {"id": "p1"}}}] }),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": {"lifeCycleModelDataSet": {"lifeCycleModelInformation": {"dataSetInformation": {"common:UUID": "m1"}, "technology": {"processes": {"processInstance": [{}]}}}, "administrativeInformation": {"publicationAndOwnership": {"common:dataSetVersion": "01.00.000"}}}}}}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "datasets": [{"content": {"processDataSet": {"processInformation": {"dataSetInformation": {"common:UUID": "00000000-0000-4000-8000-000000000011"}}, "administrativeInformation": {"publicationAndOwnership": {"common:dataSetVersion": "01.00.000"}}, "exchanges": {"exchange": [{}]}}}}]}),
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "model": {"content": m_doc}, "datasets": [{"content": p_doc}, {"content": f_doc}, {"content": fp_doc}, {"content": ug_doc}], "cutoffs": "bad"}),
            // BFS hits maxDocuments limit (model + 1 dataset => maxDocuments=2 fails on 2nd resolved dep).
            json!({"methods": [{"id": "m1", "version": "01.00.000"}], "limits": {"maxDocuments": 2}, "model": {"content": m_doc}, "datasets": [{"content": p_doc}]}),
        ] {
            assert!(
                prepare_local_model(
                    bad_prep.as_object().unwrap(),
                    "-",
                    &dir,
                    &env,
                    true,
                    &ureq_http,
                )
                .is_err()
            );
        }

        // calculate_local_single / batch / preflight / run_dataset_model_action error paths.
        let mk_parsed = |pairs: &[(&str, &str)]| -> ParsedOptions {
            let mut p = ParsedOptions::default();
            for &(k, v) in pairs {
                p.singles.insert(k.to_string(), v.to_string());
            }
            p
        };
        let empty_env = BTreeMap::new();
        let runner_empty = MockRunner::new(vec![]);
        let mut in0: &[u8] = &[];
        let ctx_no_rt = ModelCommandContext {
            cwd: &dir,
            env: &empty_env,
            stdin: &mut in0,
            offline: true,
            is_windows: false,
            package_root: Some(&dir),
            runner: &runner_empty,
            http_transport: &ureq_http,
        };
        assert_eq!(
            calculation_diagnostic("Error: secret_internal_error"),
            (String::new(), false)
        );
        let valid_in = json!({"schemaVersion": "lca.model-input.v1", "limits": {}});
        let valid_no_lim = json!({"schemaVersion": "lca.model-input.v1"});
        assert!(
            calculate_local_single(&valid_in, None, None, "r1", None, None, &ctx_no_rt).is_err()
        );
        let runner_s = MockRunner::new(vec![
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: String::new(),
            }),
        ]);
        let mut in1: &[u8] = &[];
        let ctx_s = ModelCommandContext {
            cwd: &dir,
            env: &env,
            stdin: &mut in1,
            offline: true,
            is_windows: false,
            package_root: Some(&dir),
            runner: &runner_s,
            http_transport: &ureq_http,
        };
        assert!(
            calculate_local_single(
                &valid_no_lim,
                Some("eng"),
                Some("cache"),
                "r1",
                None,
                Some("bad"),
                &ctx_s
            )
            .is_err()
        );
        assert!(
            calculate_local_single(
                &valid_in,
                Some("eng"),
                Some("cache"),
                "r1",
                Some("bad"),
                None,
                &ctx_s
            )
            .is_err()
        );
        // Exit 0 without creating artifacts -> verify_run_artifacts fails; exit 1 with empty stderr -> suffix empty.
        assert!(
            calculate_local_single(
                &valid_in,
                Some("eng"),
                Some("cache"),
                "r-inc",
                None,
                None,
                &ctx_s
            )
            .is_err()
        );
        assert!(
            calculate_local_single(
                &valid_in,
                Some("eng"),
                Some("cache"),
                "r-fail",
                None,
                None,
                &ctx_s
            )
            .is_err()
        );

        // Batch error branches.
        let scen_f = dir.join("scen-ok.json");
        fs::write(
            &scen_f,
            json!({"schemaVersion": "lca.model-input.v1", "limits": {"maxInputBytes": 10}})
                .to_string(),
        )
        .unwrap();
        let b_man = json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "s1", "file": scen_f.to_str().unwrap(), "outputDir": "b-out-1"}]});
        let p_empty = mk_parsed(&[]);
        assert!(calculate_local_batch(&b_man, "-", &p_empty, &ctx_no_rt).is_err());
        let p_bad_j = mk_parsed(&[("engine", "e"), ("static-cache", "c"), ("jobs", "0")]);
        assert!(calculate_local_batch(&b_man, "-", &p_bad_j, &ctx_s).is_err());
        let p_bad_t = mk_parsed(&[("engine", "e"), ("static-cache", "c"), ("threads", "0")]);
        assert!(calculate_local_batch(&b_man, "-", &p_bad_t, &ctx_s).is_err());
        let p_bad_to = mk_parsed(&[("engine", "e"), ("static-cache", "c"), ("timeout-ms", "0")]);
        assert!(calculate_local_batch(&b_man, "-", &p_bad_to, &ctx_s).is_err());
        let p_ok = mk_parsed(&[("engine", "e"), ("static-cache", "c")]);
        // Item maxInputBytes invalid + item limits.maxInputBytes exceeded (raw len > 10).
        let b_bad_lim = json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "s1", "file": scen_f.to_str().unwrap(), "outputDir": "b-out-2", "maxInputBytes": 0}]});
        assert!(calculate_local_batch(&b_bad_lim, "-", &p_ok, &ctx_s).is_err());
        assert!(calculate_local_batch(&b_man, "-", &p_ok, &ctx_s).is_err());
        let scen_zero_lim = dir.join("scen-zero.json");
        fs::write(
            &scen_zero_lim,
            json!({"schemaVersion": "lca.model-input.v1", "limits": {"maxInputBytes": 0}})
                .to_string(),
        )
        .unwrap();
        let b_zero_lim = json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "s1", "file": scen_zero_lim.to_str().unwrap(), "outputDir": "b-out-3"}]});
        assert!(calculate_local_batch(&b_zero_lim, "-", &p_ok, &ctx_s).is_err());
        // Batch item completed without written artifacts -> verify_run_artifacts fails.
        let scen_good = dir.join("scen-good.json");
        fs::write(
            &scen_good,
            json!({"schemaVersion": "lca.model-input.v1"}).to_string(),
        )
        .unwrap();
        let b_inc_out = dir.join("b-inc-out");
        let b_inc = json!({"schemaVersion": "lca.model-batch-input.v1", "items": [{"id": "s1", "file": scen_good.to_str().unwrap(), "outputDir": b_inc_out.to_str().unwrap()}]});
        let runner_bi = MockRunner::new(vec![
            Ok(ModelEngineOutput { status: Some(0), stdout: json!({"capabilities": {"batch": true}}).to_string(), stderr: String::new() }),
            Ok(ModelEngineOutput { status: Some(0), stdout: json!({"profile": "lca.model-local.v1", "totalCount": 1, "completedCount": 1, "failedCount": 0, "items": [{"id": "s1", "status": "completed", "outputDirectory": b_inc_out.to_str().unwrap()}]}).to_string(), stderr: String::new() }),
        ]);
        let mut in2: &[u8] = &[];
        let ctx_bi = ModelCommandContext {
            cwd: &dir,
            env: &env,
            stdin: &mut in2,
            offline: false,
            is_windows: false,
            package_root: Some(&dir),
            runner: &runner_bi,
            http_transport: &ureq_http,
        };
        assert!(calculate_local_batch(&b_inc, "-", &p_ok, &ctx_bi).is_err());

        // Preflight error branches & run_dataset_model_action option errors + preflight next_actions flags.
        assert!(preflight_local_model(scen_good.to_str().unwrap(), &p_empty, &ctx_no_rt).is_err());
        assert!(preflight_local_model(scen_good.to_str().unwrap(), &p_bad_to, &ctx_s).is_err());
        let runner_pf = MockRunner::new(vec![
            Ok(ModelEngineOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: json!({"status": "ready", "report": {}, "blockers": []}).to_string(),
                stderr: String::new(),
            }),
            Ok(ModelEngineOutput {
                status: Some(0),
                stdout: json!({"status": "ready", "report": {}, "blockers": []}).to_string(),
                stderr: String::new(),
            }),
        ]);
        let mut in3: &[u8] = &[];
        let mut ctx_pf = ModelCommandContext {
            cwd: &dir,
            env: &env,
            stdin: &mut in3,
            offline: true,
            is_windows: false,
            package_root: Some(&dir),
            runner: &runner_pf,
            http_transport: &ureq_http,
        };
        assert!(preflight_local_model(scen_good.to_str().unwrap(), &p_ok, &ctx_pf).is_err());
        // preflight action: missing --input, empty --engine, empty --static-cache, empty --timeout-ms.
        assert!(
            run_dataset_model_action(
                "preflight",
                &p_empty,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_err()
        );
        for bad_k in ["engine", "static-cache", "timeout-ms"] {
            let p = mk_parsed(&[("input", scen_good.to_str().unwrap()), (bad_k, " ")]);
            assert!(
                run_dataset_model_action(
                    "preflight",
                    &p,
                    CommandResult::new("m"),
                    true,
                    &mut ctx_pf
                )
                .is_err()
            );
        }
        // preflight ready with --offline + --engine + --static-cache + --timeout-ms, then without any of them.
        let p_pf_full = mk_parsed(&[
            ("engine", "e"),
            ("static-cache", "c"),
            ("input", scen_good.to_str().unwrap()),
            ("timeout-ms", "5000"),
        ]);
        assert!(
            run_dataset_model_action(
                "preflight",
                &p_pf_full,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_ok()
        );
        let p_pf_min = mk_parsed(&[("input", scen_good.to_str().unwrap())]);
        ctx_pf.offline = false;
        assert!(
            run_dataset_model_action(
                "preflight",
                &p_pf_min,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_ok()
        );

        // prepare & calculate option/input error branches in run_dataset_model_action.
        assert!(
            run_dataset_model_action(
                "prepare",
                &p_empty,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_err()
        );
        let p_prep_miss = mk_parsed(&[("input", "missing-prep.json"), ("output", "o.json")]);
        assert!(
            run_dataset_model_action(
                "prepare",
                &p_prep_miss,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_err()
        );
        let bad_prep_f = dir.join("bad-prep.json");
        fs::write(&bad_prep_f, "{}").unwrap();
        let p_prep_bad = mk_parsed(&[
            ("input", bad_prep_f.to_str().unwrap()),
            ("output", "o.json"),
        ]);
        assert!(
            run_dataset_model_action(
                "prepare",
                &p_prep_bad,
                CommandResult::new("m"),
                true,
                &mut ctx_pf
            )
            .is_err()
        );

        for bad_calc in [
            vec![("batch", " ")],
            vec![("batch", "missing-b.json")],
            vec![("batch", bad_prep_f.to_str().unwrap())],
            vec![("file", " "), ("output-dir", "od")],
            vec![("file", scen_good.to_str().unwrap()), ("output-dir", " ")],
            vec![("file", "missing-f.json"), ("output-dir", "od")],
        ] {
            let p = mk_parsed(&bad_calc);
            assert!(
                run_dataset_model_action(
                    "calculate",
                    &p,
                    CommandResult::new("m"),
                    true,
                    &mut ctx_pf
                )
                .is_err()
            );
        }

        // Analysis & calculation errors: checked_product underflow, method_axis_json, process_contributions, calculation_basis, compare_local_calculations, read_local_calculation, run_calculation_command.
        assert!(checked_product(1e-300, 1e-300).is_err());
        assert!(method_axis_json(&json!({"id": "m"})).is_err());
        assert!(method_axis_json(&json!({"id": "m", "version": "1"})).is_err());
        assert!(
            process_contributions(
                json!({"views": [{"port": {}}], "methodAxes": [{"id": "m"}]})
                    .as_object()
                    .unwrap(),
                json!({"completeLciaScores": true}).as_object().unwrap()
            )
            .is_err()
        );
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": []}).as_object().unwrap()
        ).is_err());
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": [1.0], "h": []}).as_object().unwrap()
        ).is_err());
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[]]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": [1.0], "h": [1.0]}).as_object().unwrap()
        ).is_err());
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1.0]], "c": [[]]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": [1.0], "h": [1.0]}).as_object().unwrap()
        ).is_err());
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1e308]], "c": [[1.0]]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": [1e10], "h": [1.0]}).as_object().unwrap()
        ).is_err());
        assert!(process_contributions(
            json!({"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "b": [[1e308]], "c": [[1e10]]}).as_object().unwrap(),
            json!({"completeLciaScores": true, "x": [1.0], "h": [1.0]}).as_object().unwrap()
        ).is_err());
        assert!(
            calculation_basis(Some(&json!({"flow": {}, "pivot": 1.0})), Some(&json!(1.0))).is_err()
        );
        assert!(
            calculation_basis(
                Some(&json!({"flow": {"id": "f"}, "pivot": 1.0})),
                Some(&json!(1.0))
            )
            .is_err()
        );
        assert!(
            calculation_basis(
                Some(&json!({"flow": {"id": "f", "version": "1"}, "pivot": 1.0})),
                Some(&json!(1.0))
            )
            .is_err()
        );
        assert!(
            compare_local_calculations(
                &json!({"reference": {"a": 1}, "items": [{}]}),
                &json!({"reference": {"a": 1}, "items": []})
            )
            .is_err()
        );
        assert!(compare_local_calculations(&json!({"reference": {"a": 1}, "items": [{"id": "m", "version": "1", "unit": "u", "amount": 1.0}]}), &json!({"reference": {"a": 1}, "items": []})).is_err());

        let rdir = dir.join("run-rem");
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        // Invalid UTF-8 & invalid JSON in summary/prepared/result.
        fs::write(rdir.join("summary.json"), [0xffu8, 0xfe]).unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "summary").is_err());
        fs::write(rdir.join("summary.json"), "{").unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "summary").is_err());
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        fs::remove_file(rdir.join("prepared.json")).unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia").is_err());
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        fs::remove_file(rdir.join("result.json")).unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia").is_err());
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        // Contributions error inside read_local_calculation + comparable-lcia basis error + multi-kind error.
        let bad_c_prep = json!({"profileId": "lca.model-local.v1", "modelHash": "h", "numeric": {"views": [{"port": {}}], "methodAxes": [{"id": "m", "version": "1", "unit": "u"}], "reference": {"flow": {}}}});
        let bc_bytes = serde_json::to_vec(&bad_c_prep).unwrap();
        let bc_sha = sha256_hex(&bc_bytes);
        fs::write(rdir.join("prepared.json"), bc_bytes).unwrap();
        fs::write(rdir.join("result.json"), json!({"profileId": "lca.model-local.v1", "modelHash": "h", "preparedArtifactSha256": bc_sha, "completeLciaScores": true, "x": [1.0], "h": [1.0]}).to_string()).unwrap();
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "contributions").is_err());
        assert!(read_local_calculation(&dir, rdir.to_str().unwrap(), "comparable-lcia").is_err());
        assert!(
            read_local_calculation(&dir, rdir.to_str().unwrap(), "lcia,contributions").is_err()
        );

        // run_calculation_command error branches + export_result_files_to_dir cleanup.
        write_complete_run(&rdir, 1.0, &[1.0], 1);
        let rdir_s = rdir.to_str().unwrap();
        let rdir_bad = dir.join("run-missing");
        let rdir_bad_s = rdir_bad.to_str().unwrap();
        let existing_out = dir.join("exist-calc.json");
        fs::write(&existing_out, "{}").unwrap();
        let exist_s = existing_out.to_str().unwrap();
        for bad_args in [
            vec!["result", "--dir", rdir_s, "--output", " ", "--json"],
            vec!["result", "--dir", rdir_s, "--output-dir", " ", "--json"],
            vec!["result", "--json"],
            vec!["result", "--dir", rdir_s, "--kind", " ", "--json"],
            vec!["compare", "--dir", rdir_s, "--json"],
            vec![
                "compare",
                "--dir",
                rdir_bad_s,
                "--scenario",
                rdir_s,
                "--json",
            ],
            vec![
                "compare",
                "--dir",
                rdir_s,
                "--scenario",
                rdir_bad_s,
                "--json",
            ],
            vec![
                "result", "--dir", rdir_bad_s, "--kind", "lcia,lci", "--json",
            ],
            vec!["result", "--dir", rdir_bad_s, "--kind", "lcia", "--json"],
            vec![
                "result", "--dir", rdir_s, "--kind", "lcia,lci", "--output", exist_s, "--json",
            ],
            vec![
                "result", "--dir", rdir_s, "--kind", "lcia", "--output", exist_s, "--json",
            ],
        ] {
            assert!(run_calculation_command(&s(&bad_args), &dir, false, Some(&dir)).exit_code >= 1);
        }
        // compare mismatch via CLI.
        let rdir2 = dir.join("run-rem2");
        write_complete_run(&rdir2, 2.0, &[2.0], 1);
        assert_eq!(
            run_calculation_command(
                &s(&[
                    "compare",
                    "--dir",
                    rdir_s,
                    "--scenario",
                    rdir2.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir)
            )
            .exit_code,
            1
        );
        // export_result_files_to_dir failure cleans up out_dir (single + multi).
        let exp_s = dir.join("exp-fail-single");
        fs::create_dir_all(&exp_s).unwrap();
        fs::write(exp_s.join("lcia.json"), "x").unwrap();
        assert!(
            export_result_files_to_dir(&dir, &exp_s, false, &["lcia"], &json!({"items": []}))
                .is_err()
        );
        assert!(!exp_s.exists());
        let exp_m = dir.join("exp-fail-multi");
        fs::create_dir_all(&exp_m).unwrap();
        fs::write(exp_m.join("lcia.json"), "x").unwrap();
        assert!(
            export_result_files_to_dir(
                &dir,
                &exp_m,
                true,
                &["lcia", "lci"],
                &json!({"results": {"lcia": {"items": []}, "lci": {"items": []}}})
            )
            .is_err()
        );
        assert!(!exp_m.exists());

        // Remote model loading and allowRemoteLookup edge cases in model prepare.
        let model_id = "11111111-1111-4111-8111-111111111111";
        let proc_id = "22222222-2222-4222-8222-222222222222";
        let remote_model_doc = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": {
                        "common:UUID": model_id,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Remote Model" }] }
                    },
                    "technology": {
                        "processes": {
                            "processInstance": [{
                                "@dataSetInternalID": "0",
                                "referenceToProcess": {
                                    "@refObjectId": proc_id,
                                    "@version": "01.00.000",
                                    "@type": "process data set"
                                },
                                "scalingFactor": "1"
                            }]
                        }
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let remote_proc_doc = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": {
                        "common:UUID": proc_id,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Remote Proc" }] }
                    },
                    "quantitativeReference": { "@type": "Reference flow(s)", "referenceToReferenceFlow": "0" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "exchangeDirection": "Output",
                        "meanAmount": "1",
                        "resultingAmount": "1",
                        "referenceToFlowDataSet": { "@refObjectId": "33333333-3333-4333-8333-333333333333", "@version": "01.00.000", "@type": "flow data set" }
                    }]
                }
            }
        });
        let remote_flow_doc = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": "33333333-3333-4333-8333-333333333333",
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Flow" }] }
                    },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "flowProperties": { "flowProperty": [] }
            }
        });
        let remote_env = BTreeMap::from([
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
        struct QueueHttp(
            std::cell::RefCell<Vec<Result<crate::supabase_http::RawHttpResponse, AppError>>>,
        );
        impl crate::supabase_http::HttpTransport for QueueHttp {
            fn request_raw(
                &self,
                _method: &str,
                _url: &str,
                _headers: &[(String, String)],
                _body: Option<&[u8]>,
                _options: crate::supabase_http::HttpRequestOptions,
            ) -> Result<crate::supabase_http::RawHttpResponse, AppError> {
                self.0.borrow_mut().remove(0)
            }
        }
        let ok_json = |val: Value| {
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: serde_json::to_vec(&val).unwrap(),
            })
        };
        let empty_http = QueueHttp(std::cell::RefCell::new(vec![]));
        let test_methods =
            json!([{ "id": "44444444-4444-4444-8444-444444444444", "version": "01.00.000" }]);
        for bad_req in [
            json!({ "model": { "remote": 1 }, "methods": test_methods }),
            json!({ "model": { "remote": { "id": " ", "version": "01.00.000" } }, "methods": test_methods }),
            json!({ "model": { "remote": { "id": model_id, "version": " " } }, "methods": test_methods }),
            json!({ "model": { "remote": { "id": model_id, "version": "latest" } }, "methods": test_methods }),
        ] {
            let err = prepare_local_model(
                bad_req.as_object().unwrap(),
                "-",
                &dir,
                &remote_env,
                false,
                &empty_http,
            )
            .unwrap_err();
            assert!(matches!(
                err.code.as_str(),
                "CALCULATION_SELECTION_INVALID" | "VALUE_REQUIRED" | "EXACT_VERSION_REQUIRED"
            ));
        }
        let auth_ok =
            || ok_json(json!({ "id": "u1", "role": "authenticated", "email": "u@example.com" }));
        let not_found_http =
            QueueHttp(std::cell::RefCell::new(vec![auth_ok(), ok_json(json!([]))]));
        assert_eq!(
            prepare_local_model(
                json!({ "model": { "remote": { "id": model_id, "version": "01.00.000" } }, "methods": test_methods })
                    .as_object()
                    .unwrap(),
                "-",
                &dir,
                &remote_env,
                false,
                &not_found_http,
            )
            .unwrap_err()
            .code,
            "MODEL_NOT_FOUND"
        );
        let missing_dep_http = QueueHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_json(json!([{ "id": model_id, "version": "01.00.000", "json": remote_model_doc }])),
            auth_ok(),
            ok_json(json!([])),
        ]));
        assert_eq!(
            prepare_local_model(
                json!({ "model": { "remote": { "id": model_id, "version": "01.00.000" } }, "methods": test_methods, "allowRemoteLookup": true })
                    .as_object()
                    .unwrap(),
                "-",
                &dir,
                &remote_env,
                false,
                &missing_dep_http,
            )
            .unwrap_err()
            .code,
            "CALCULATION_DEPENDENCY_MISSING"
        );
        let full_remote_http = QueueHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_json(json!([{ "id": model_id, "version": "01.00.000", "json": remote_model_doc }])),
            auth_ok(),
            ok_json(json!([{ "id": proc_id, "version": "01.00.000", "json": remote_proc_doc }])),
            auth_ok(),
            ok_json(
                json!([{ "id": "33333333-3333-4333-8333-333333333333", "version": "01.00.000", "json": remote_flow_doc }]),
            ),
        ]));
        let prepared_err = prepare_local_model(
            json!({ "model": { "remote": { "id": model_id, "version": "01.00.000" } }, "methods": test_methods, "allowRemoteLookup": true })
                .as_object()
                .unwrap(),
            "-",
            &dir,
            &remote_env,
            false,
            &full_remote_http,
        )
        .unwrap_err();
        assert_eq!(prepared_err.code, "CALCULATION_REFERENCE_PROPERTY");

        let _ = fs::remove_dir_all(&dir);
    }
}
