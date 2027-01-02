use crate::envelope::{AppError, sha256_hex};
use crate::supabase_http::{
    HttpRequestOptions, HttpTransport, assert_online, with_state_file_lock,
};
use crate::{CliResult, cli_failure};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use url::Url;

const PCR_PIN_SCHEMA: &str = "tiangong-lca.pcr-snapshot-lock.v1";
const PCR_CACHE_MARKER: &[u8] = b"{\"schema\":\"tiangong-lca.pcr-snapshot-cache.v1\"}\n";
const PCR_TOOL_LOCK_SCHEMA: &str = "tiangong-lca.pcr-tool-lock.v1";
const PCR_VERIFY_SCHEMA: &str = "tiangong-lca.pcr-library-verification.v1";
const PCR_STATUS_SCHEMA: &str = "tiangong-lca.pcr-snapshot-status.v1";
const PCR_RELEASE_ORIGIN: &str = "https://github.com/tiangong-lca/pcr/releases/download/";
const PCR_API_URL: &str = "https://api.github.com/repos/tiangong-lca/pcr/releases";
const LOCK_FILE: &str = "pcr-snapshot-lock.json";
const TOOL_LOCK: &str = "pcr-tool-lock.json";
const VERIFY_FILE: &str = "pcr-library-verification.json";

const PCR_METADATA_LIMIT: usize = 1024 * 1024;
const PCR_DATABASE_LIMIT: u64 = 512 * 1024 * 1024;
const INVENTORY_MAX_FILES: usize = 50_000;
const INVENTORY_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const EXEC_MAX_BUFFER: usize = 16 * 1024 * 1024;

const LEGACY_SOURCE: &str = "dc0638e2814c7108a6e4dea6d701c02824b3658d";
const LEGACY_FINGERPRINT: &str =
    "sha256:79e28dac12e712c30cc77e1cb0a86f3ed63a06e10a1fb22602213456ef906090";

const HISTORICAL_VERSION: &str = "0.3.1";
const HISTORICAL_SOURCE_COMMIT: &str = "4226d2ab97d53682c967dd29a2a04d97debfc15e";
const HISTORICAL_SOURCE_FINGERPRINT: &str =
    "sha256:3f267da4e67ccb0be0b900d4416be11ebaaddb9e60f2f6390f9c85f2e0a893de";
const HISTORICAL_SOURCE_SHA256: &str =
    "sha256:c7b77787ca883ed4169bbda356b538232a34489ddefd132c7b0fd30eff846ae3";
const HISTORICAL_RELEASE_SHA256: &str =
    "18ff3a7d8ecb39e72a4642747b0fc2af5d0f4c9e25a54a80d7c7f0e144c5f5b9";
const HISTORICAL_DB_BYTES: u64 = 40_386_560;
const HISTORICAL_DB_SHA256: &str =
    "a2ddd7717f8df3651100c4f08cb97a65e6c8fa2a5b2699f25560b92b4e7a85de";
const HISTORICAL_SIDECAR_BYTES: u64 = 918;
const HISTORICAL_SIDECAR_SHA256: &str =
    "6a3771c6b6a77090494ef2d4f52fec8fa3baf20e735c8ff88b1e4280df5c3a58";

const PCR_HELP: &str = concat!(
    "Usage: tiangong-lca pcr snapshot ensure|status --task-dir <absolute-dir> [--cache-dir <absolute-dir>] [--version <stable-version>] [--library <absolute-library.sqlite> --library-sha256 sha256:<hex>] [--tool-root <installed-PCR-package>] [--offline] [--json]\n",
    "       tiangong-lca pcr exec --task-dir <absolute-dir> [--cache-dir <absolute-dir>] -- <PCR arguments>\n\n",
    "New tasks select the latest compatible published snapshot. Existing tasks retain their exact pin and tool. Explicit versions and local libraries suppress latest discovery; offline preparation uses verified cached snapshots. PCR execution always verifies and supplies the task pin. Tools are explicit installed packages, separately trusted by the caller. No login or install scripts.\n",
);

const NODE_BUILTINS: &[&str] = &[
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "sqlite",
    "stream",
    "string_decoder",
    "sys",
    "test",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];

// --- Serializable contract structs in EXACT JS property order ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ReaderProfile {
    version: String,
    #[serde(rename = "libraryFormats")]
    library_formats: Vec<u64>,
    #[serde(rename = "projectionContracts")]
    projection_contracts: Vec<String>,
    #[serde(rename = "commandProtocol")]
    command_protocol: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct SnapshotCompatibility {
    schema: u64,
    #[serde(rename = "libraryFormat")]
    library_format: u64,
    #[serde(rename = "projectionContracts")]
    projection_contracts: Vec<String>,
    #[serde(rename = "minimumReaderVersion")]
    minimum_reader_version: String,
    #[serde(rename = "commandProtocol")]
    command_protocol: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FileProof {
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ReleasePin {
    url: String,
    sha256: String,
    source_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SnapshotIdentity {
    version: String,
    source_commit: String,
    source_sha256: String,
    database: FileProof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct SnapshotPin {
    schema: &'static str,
    version: String,
    source_commit: String,
    source_sha256: String,
    format_version: u64,
    database: FileProof,
    sidecar: FileProof,
    release: Option<ReleasePin>,
    selection: Option<String>,
    compatibility: SnapshotCompatibility,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RuntimeFileFact {
    pub(crate) path: String,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ToolSelection {
    schema: &'static str,
    root: String,
    entry: String,
    reader: ReaderProfile,
    content_sha256: String,
    source_commit: String,
    source_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct VerificationReceipt {
    schema: &'static str,
    snapshot_pin_sha256: String,
    tool_content_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct SnapshotCommandOutput {
    schema: &'static str,
    status: &'static str,
    pin: Option<SnapshotPin>,
    library: Option<String>,
    lock_file: String,
    network: &'static str,
    task_usable: bool,
    tool: Option<ToolSelection>,
}

struct SnapshotResolution {
    status: &'static str,
    pin: Option<SnapshotPin>,
    library: Option<PathBuf>,
    lock_file: PathBuf,
    network: &'static str,
}

struct SelectedSnapshot {
    pin: SnapshotPin,
    sidecar: Vec<u8>,
    release: Vec<u8>,
}

// --- Process runner trait ---

pub struct PcrProcessOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub failed: bool,
}

pub trait PcrProcessRunner {
    fn run(
        &self,
        executable: &str,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> PcrProcessOutput;
}

pub struct SystemPcrProcessRunner;

pub(crate) fn read_bounded_stream(reader: &mut dyn Read, limit: usize) -> Result<Vec<u8>, ()> {
    let mut out = Vec::new();
    let res = reader.take(limit as u64 + 1).read_to_end(&mut out);
    if res.is_err() || out.len() > limit {
        return Err(());
    }
    Ok(out)
}

impl SystemPcrProcessRunner {
    fn run_with_limit(
        &self,
        executable: &str,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        limit: usize,
    ) -> PcrProcessOutput {
        let mut cmd = Command::new(executable);
        cmd.args(argv)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let Ok(mut child) = cmd.spawn() else {
            return PcrProcessOutput {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                failed: true,
            };
        };
        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stderr_pipe = child.stderr.take().unwrap();
        let t_out = thread::spawn(move || read_bounded_stream(&mut stdout_pipe, limit));
        let t_err = thread::spawn(move || read_bounded_stream(&mut stderr_pipe, limit));
        let out_res = t_out.join().unwrap_or(Err(()));
        let err_res = t_err.join().unwrap_or(Err(()));
        if out_res.is_err() || err_res.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return PcrProcessOutput {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                failed: true,
            };
        }
        let exit = child.wait().ok();
        PcrProcessOutput {
            status: exit.and_then(|s| s.code()),
            stdout: String::from_utf8_lossy(&out_res.unwrap()).into_owned(),
            stderr: String::from_utf8_lossy(&err_res.unwrap()).into_owned(),
            failed: false,
        }
    }
}

impl PcrProcessRunner for SystemPcrProcessRunner {
    fn run(
        &self,
        executable: &str,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> PcrProcessOutput {
        self.run_with_limit(executable, argv, cwd, env, EXEC_MAX_BUFFER)
    }
}

// --- Error helpers ---

fn pcr_err(code: &str, message: impl Into<String>) -> AppError {
    AppError::cli(&format!("PCR_SNAPSHOT_{code}"), message, 2)
}

pub(crate) fn runtime_err(code: &str, message: impl Into<String>) -> AppError {
    AppError::cli(code, message, 69)
}

// --- Contract helpers ---

fn baseline_reader() -> ReaderProfile {
    ReaderProfile {
        version: "0.4.1".to_string(),
        library_formats: vec![1],
        projection_contracts: vec!["1".to_string(), "2".to_string()],
        command_protocol: 1,
    }
}

fn legacy_compatibility() -> SnapshotCompatibility {
    SnapshotCompatibility {
        schema: 1,
        library_format: 1,
        projection_contracts: vec!["1".to_string(), "2".to_string()],
        minimum_reader_version: "0.4.1".to_string(),
        command_protocol: 1,
    }
}

fn historical_compatibility() -> SnapshotCompatibility {
    SnapshotCompatibility {
        schema: 1,
        library_format: 1,
        projection_contracts: vec!["1".to_string()],
        minimum_reader_version: "0.4.1".to_string(),
        command_protocol: 1,
    }
}

fn require_object(value: &Value) -> Result<&Map<String, Value>, AppError> {
    value
        .as_object()
        .ok_or_else(|| pcr_err("INVALID", "Expected a PCR metadata object."))
}

fn require_obj_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a Map<String, Value>, AppError> {
    map.get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| pcr_err("INVALID", "Expected a PCR metadata object."))
}

fn write_failed_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_WRITE_FAILED",
        "Runtime artifact could not be written completely.",
    )
}

pub(crate) fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_sha(value: Option<&Value>) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(pcr_err("INVALID", "Expected a lowercase SHA-256."));
    };
    if !is_lower_hex(s, 64) {
        return Err(pcr_err("INVALID", "Expected a lowercase SHA-256."));
    }
    Ok(s.to_string())
}

fn parse_prefixed_sha(value: Option<&Value>) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(pcr_err(
            "INVALID",
            "Expected sha256:<64 lowercase hex digits>.",
        ));
    };
    let Some(hex) = s.strip_prefix("sha256:") else {
        return Err(pcr_err(
            "INVALID",
            "Expected sha256:<64 lowercase hex digits>.",
        ));
    };
    let valid = parse_sha(Some(&Value::String(hex.to_string())))?;
    Ok(format!("sha256:{valid}"))
}

pub(crate) fn parse_u64_exact(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    if v.is_u64() {
        let n = v.as_u64().unwrap();
        if n <= MAX_SAFE_INTEGER {
            return Some(n);
        }
    }
    None
}

fn parse_stable_version_parts(s: &str) -> Result<[u64; 3], AppError> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return Err(pcr_err("INVALID", "Expected an exact stable PCR version."));
    }
    let mut out = [0u64; 3];
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return Err(pcr_err("INVALID", "Expected an exact stable PCR version."));
        }
        let Ok(n) = part.parse::<u64>() else {
            return Err(pcr_err("INVALID", "Expected an exact stable PCR version."));
        };
        if n > MAX_SAFE_INTEGER {
            return Err(pcr_err("INVALID", "Expected an exact stable PCR version."));
        }
        out[idx] = n;
    }
    Ok(out)
}

fn parse_stable_version(value: Option<&Value>) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(pcr_err("INVALID", "Expected an exact stable PCR version."));
    };
    let _ = parse_stable_version_parts(s)?;
    Ok(s.to_string())
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let left = parse_stable_version_parts(a).unwrap();
    let right = parse_stable_version_parts(b).unwrap();
    left.cmp(&right)
}

fn parse_proof(value: Option<&Value>, maximum: u64) -> Result<FileProof, AppError> {
    let Some(v) = value else {
        return Err(pcr_err("INVALID", "Expected a PCR metadata object."));
    };
    let data = require_object(v)?;
    let Some(bytes) = parse_u64_exact(data.get("bytes")).filter(|&n| n >= 1 && n <= maximum) else {
        return Err(pcr_err(
            "LIMIT",
            "PCR artifact size is outside the supported budget.",
        ));
    };
    Ok(FileProof {
        bytes,
        sha256: parse_sha(data.get("sha256"))?,
    })
}

pub(crate) fn parse_json_bytes(bytes: &[u8]) -> Result<Value, AppError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| pcr_err("INVALID", "PCR metadata must be complete UTF-8 JSON."))?;
    serde_json::from_str::<Value>(text)
        .map_err(|_| pcr_err("INVALID", "PCR metadata must be complete UTF-8 JSON."))
}

fn parse_snapshot_identity(value: &Value) -> Result<SnapshotIdentity, AppError> {
    let data = require_object(value)?;
    let snapshot = require_obj_field(data, "snapshot")?;
    if data.get("kind").and_then(Value::as_str) != Some("tiangong-pcr-library") {
        return Err(pcr_err("INVALID", "Unknown PCR snapshot kind."));
    }
    if parse_u64_exact(data.get("format_version")) != Some(1) {
        return Err(pcr_err(
            "INCOMPATIBLE",
            "This CLI supports PCR snapshot format 1 only.",
        ));
    }
    let langs_ok = snapshot
        .get("available_languages")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.len() == 1 && arr[0].as_str() == Some("en-US"));
    if !langs_ok {
        return Err(pcr_err(
            "INCOMPATIBLE",
            "This CLI supports English PCR snapshots only.",
        ));
    }
    let Some(commit) = snapshot
        .get("source_commit")
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 40))
    else {
        return Err(pcr_err("INVALID", "PCR source commit must be exact."));
    };
    let indexes = require_obj_field(data, "index_sha256")?;
    for name in ["records", "aliases", "coverage", "files"] {
        parse_prefixed_sha(indexes.get(name))?;
    }
    let db_prefixed = parse_prefixed_sha(data.get("sha256"))?;
    let mut proof_obj = Map::new();
    if let Some(b) = data.get("bytes") {
        proof_obj.insert("bytes".to_string(), b.clone());
    }
    proof_obj.insert(
        "sha256".to_string(),
        Value::String(db_prefixed[7..].to_string()),
    );
    let database = parse_proof(Some(&Value::Object(proof_obj)), PCR_DATABASE_LIMIT)?;
    Ok(SnapshotIdentity {
        version: parse_stable_version(snapshot.get("content_version"))?,
        source_commit: commit.to_string(),
        source_sha256: parse_prefixed_sha(snapshot.get("source_sha256"))?,
        database,
    })
}

fn release_url(version: &str, filename: &str) -> String {
    format!("{PCR_RELEASE_ORIGIN}v{version}/{filename}")
}

fn cache_key(pin: &SnapshotPin) -> String {
    let mut normalized = pin.clone();
    normalized.selection = None;
    let json = serde_json::to_string(&normalized).unwrap();
    sha256_hex(json.as_bytes())
}

fn sorted_keys_csv(map: &Map<String, Value>) -> String {
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys.join(",")
}

fn is_positive_decimal_str(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_compatibility(value: Option<&Value>) -> Result<SnapshotCompatibility, AppError> {
    let data = value
        .and_then(Value::as_object)
        .ok_or_else(|| pcr_err("INVALID", "Expected a PCR metadata object."))?;
    let key_csv = sorted_keys_csv(data);
    let library_format = parse_u64_exact(data.get("libraryFormat")).filter(|&n| n >= 1);
    let command_protocol = parse_u64_exact(data.get("commandProtocol")).filter(|&n| n >= 1);
    let contracts = data.get("projectionContracts").and_then(Value::as_array);
    let mut contract_strs = Vec::new();
    let mut unique = BTreeSet::new();
    let mut contracts_ok = false;
    if let Some(arr) = contracts
        && !arr.is_empty()
        && arr.len() <= 16
    {
        contracts_ok = true;
        for item in arr {
            let Some(s) = item.as_str().filter(|s| is_positive_decimal_str(s)) else {
                contracts_ok = false;
                break;
            };
            if !unique.insert(s) {
                contracts_ok = false;
                break;
            }
            contract_strs.push(s.to_string());
        }
    }
    if key_csv != "commandProtocol,libraryFormat,minimumReaderVersion,projectionContracts,schema"
        || parse_u64_exact(data.get("schema")) != Some(1)
        || library_format.is_none()
        || command_protocol.is_none()
        || !contracts_ok
    {
        return Err(pcr_err(
            "INCOMPATIBLE",
            "Unknown or malformed PCR compatibility contract.",
        ));
    }
    Ok(SnapshotCompatibility {
        schema: 1,
        library_format: library_format.unwrap(),
        projection_contracts: contract_strs,
        minimum_reader_version: parse_stable_version(data.get("minimumReaderVersion"))?,
        command_protocol: command_protocol.unwrap(),
    })
}

fn parse_pin(value: &Value) -> Result<SnapshotPin, AppError> {
    let data = require_object(value)?;
    let selection = data.get("selection").and_then(Value::as_str);
    let valid_selection = matches!(
        selection,
        Some("latest-compatible" | "explicit-version" | "explicit-library" | "offline-cache")
    );
    if sorted_keys_csv(data)
        != "compatibility,database,format_version,release,schema,selection,sidecar,source_commit,source_sha256,version"
        || data.get("schema").and_then(Value::as_str) != Some(PCR_PIN_SCHEMA)
        || parse_u64_exact(data.get("format_version")) != Some(1)
        || !valid_selection
    {
        return Err(pcr_err("PIN_INVALID", "Invalid immutable PCR task pin."));
    }
    let Some(commit) = data
        .get("source_commit")
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 40))
    else {
        return Err(pcr_err("PIN_INVALID", "Invalid pinned PCR source commit."));
    };
    let version = parse_stable_version(data.get("version"))?;
    let release = match data.get("release").unwrap() {
        Value::Null => None,
        other => {
            let selected = require_object(other)?;
            let expected_url = release_url(&version, "release.json");
            if sorted_keys_csv(selected) != "sha256,source_fingerprint,url"
                || selected.get("url").and_then(Value::as_str) != Some(expected_url.as_str())
            {
                return Err(pcr_err(
                    "PIN_INVALID",
                    "PCR release pin must name the canonical exact release.",
                ));
            }
            Some(ReleasePin {
                url: expected_url,
                sha256: parse_sha(selected.get("sha256"))?,
                source_fingerprint: parse_prefixed_sha(selected.get("source_fingerprint"))?,
            })
        }
    };
    Ok(SnapshotPin {
        schema: PCR_PIN_SCHEMA,
        version,
        source_commit: commit.to_string(),
        source_sha256: parse_prefixed_sha(data.get("source_sha256"))?,
        format_version: 1,
        database: parse_proof(data.get("database"), PCR_DATABASE_LIMIT)?,
        sidecar: parse_proof(data.get("sidecar"), PCR_METADATA_LIMIT as u64)?,
        release,
        selection: Some(selection.unwrap().to_string()),
        compatibility: parse_compatibility(data.get("compatibility"))?,
    })
}

fn is_audited_historical_content(identity: &SnapshotIdentity, sidecar: &FileProof) -> bool {
    identity.version == HISTORICAL_VERSION
        && identity.source_commit == HISTORICAL_SOURCE_COMMIT
        && identity.source_sha256 == HISTORICAL_SOURCE_SHA256
        && identity.database.bytes == HISTORICAL_DB_BYTES
        && identity.database.sha256 == HISTORICAL_DB_SHA256
        && sidecar.bytes == HISTORICAL_SIDECAR_BYTES
        && sidecar.sha256 == HISTORICAL_SIDECAR_SHA256
}

fn compatible_reader(compatibility: &SnapshotCompatibility, reader: &ReaderProfile) -> bool {
    reader
        .library_formats
        .contains(&compatibility.library_format)
        && compatibility
            .projection_contracts
            .iter()
            .all(|item| reader.projection_contracts.contains(item))
        && reader.command_protocol == compatibility.command_protocol
        && compare_versions(&reader.version, &compatibility.minimum_reader_version)
            != std::cmp::Ordering::Less
}

// --- Distribution URL validation (mirrors src/lib/runtime/manifest-values.ts) ---

pub(crate) fn distribution_url(raw: &str, redirected: bool) -> Result<String, AppError> {
    if raw.is_empty() || raw.len() > 4096 || raw.bytes().any(|b| b < 32 || b == 127) {
        return Err(runtime_err(
            "RUNTIME_MANIFEST_INVALID",
            "Runtime manifest has invalid distribution URL.",
        ));
    }
    let parsed = Url::parse(raw).map_err(|_| {
        runtime_err(
            "RUNTIME_MANIFEST_INVALID",
            "Runtime manifest has invalid distribution URL.",
        )
    })?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.port().is_some()
    {
        return Err(runtime_err(
            "RUNTIME_MANIFEST_INVALID",
            "Runtime manifest has invalid distribution URL.",
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    let primary = matches!(host, "github.com" | "nodejs.org" | "registry.npmjs.org");
    let redirect_host = matches!(
        host,
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
    );
    if !primary && !(redirected && redirect_host) {
        return Err(runtime_err(
            "RUNTIME_MANIFEST_INVALID",
            "Runtime manifest has invalid distribution origin.",
        ));
    }
    if !redirected {
        let path = parsed.path();
        if parsed.query().is_some() || path.split('/').any(|seg| matches!(seg, "latest" | "heads"))
        {
            return Err(runtime_err(
                "RUNTIME_MANIFEST_INVALID",
                "Runtime manifest has invalid immutable distribution URL.",
            ));
        }
        if host == "github.com" {
            let segs: Vec<&str> = path.split('/').skip(1).collect();
            let valid = segs.len() == 6
                && segs.iter().all(|s| !s.is_empty())
                && segs[2] == "releases"
                && segs[3] == "download";
            if !valid {
                return Err(runtime_err(
                    "RUNTIME_MANIFEST_INVALID",
                    "Runtime manifest has invalid release asset URL.",
                ));
            }
        } else if host == "nodejs.org" {
            let segs: Vec<&str> = path.split('/').skip(1).collect();
            let valid = segs.len() == 3
                && segs[0] == "dist"
                && segs[1].strip_prefix('v').is_some_and(|v| {
                    let parts: Vec<&str> = v.split('.').collect();
                    parts.len() == 3
                        && parts
                            .iter()
                            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                })
                && !segs[2].is_empty();
            if !valid {
                return Err(runtime_err(
                    "RUNTIME_MANIFEST_INVALID",
                    "Runtime manifest has invalid Node release URL.",
                ));
            }
        } else {
            let valid = path.rsplit_once("/-/").is_some_and(|(_, file)| {
                !file.contains('/')
                    && file.strip_suffix(".tgz").is_some_and(|stem| {
                        stem.rsplit_once('-').is_some_and(|(pkg, ver)| {
                            !pkg.is_empty() && {
                                let parts: Vec<&str> = ver.split('.').collect();
                                parts.len() == 3
                                    && parts.iter().all(|p| {
                                        !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())
                                    })
                            }
                        })
                    })
            });
            if !valid {
                return Err(runtime_err(
                    "RUNTIME_MANIFEST_INVALID",
                    "Runtime manifest has invalid registry tarball URL.",
                ));
            }
        }
    }
    Ok(parsed.into())
}

// --- Storage, path canonicalization, and hashing (mirrors runtime/storage.ts & runtime/files.ts) ---

pub(crate) fn normalize_display_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn clean_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn env_get_ci<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env.iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

fn resolve_home_from(env: &BTreeMap<String, String>, fallback: Option<String>) -> PathBuf {
    if let Some(h) = env_get_ci(env, "HOME").or_else(|| env_get_ci(env, "USERPROFILE")) {
        return PathBuf::from(h);
    }
    fallback
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn resolve_home_dir(env: &BTreeMap<String, String>) -> PathBuf {
    #[cfg(windows)]
    let sys_home = std::env::var("USERPROFILE").ok();
    #[cfg(not(windows))]
    let sys_home = std::env::var("HOME").ok();
    resolve_home_from(env, sys_home)
}

fn default_pcr_cache(env: &BTreeMap<String, String>, platform: &str) -> PathBuf {
    let home = resolve_home_dir(env);
    let base = match platform {
        "macos" => home.join("Library").join("Caches"),
        "windows" => env_get_ci(env, "LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local")),
        _ => env_get_ci(env, "XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache")),
    };
    base.join("tiangong-lca").join("pcr-snapshots").join("v1")
}

pub(crate) fn canonical_cache_root(value: &str, home_dir: &Path) -> Result<PathBuf, AppError> {
    let raw = Path::new(value);
    if !raw.is_absolute() {
        return Err(runtime_err(
            "RUNTIME_CACHE_PATH",
            "Runtime cache must be an absolute directory.",
        ));
    }
    let mut current = clean_lexical_path(raw);
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    while !current.exists() && current.parent().is_some() {
        missing.push(current.file_name().unwrap().to_os_string());
        current = current.parent().unwrap().to_path_buf();
    }
    let canonical = fs::metadata(&current)
        .ok()
        .filter(|m| missing.is_empty() || m.is_dir())
        .and_then(|_| fs::canonicalize(&current).ok())
        .ok_or_else(|| {
            runtime_err(
                "RUNTIME_CACHE_PATH",
                "Runtime cache parent must be a directory.",
            )
        })?;
    let mut root = normalize_display_path(&canonical);
    for seg in missing.into_iter().rev() {
        root.push(seg);
    }
    let canon_home = fs::canonicalize(home_dir)
        .map(|p| normalize_display_path(&p))
        .unwrap_or_else(|_| home_dir.to_path_buf());
    if root.parent().is_none() || root == home_dir || root == canon_home {
        return Err(runtime_err(
            "RUNTIME_CACHE_PATH",
            "A filesystem or home root cannot be a runtime cache.",
        ));
    }
    Ok(root)
}

pub(crate) fn cache_path(root: &Path, relative: &str) -> Result<PathBuf, AppError> {
    if relative.is_empty()
        || relative.contains('\\')
        || Path::new(relative).is_absolute()
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(runtime_err(
            "RUNTIME_CACHE_PATH",
            "Cache paths must remain within the owned root.",
        ));
    }
    let segments: Vec<&str> = relative.split('/').collect();
    let mut final_path = root.to_path_buf();
    for seg in &segments {
        final_path.push(seg);
    }
    let mut current = root.to_path_buf();
    for idx in 0..=segments.len() {
        if idx > 0 {
            current.push(segments[idx - 1]);
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || (current != final_path && !meta.is_dir()) {
                    return Err(runtime_err(
                        "RUNTIME_CACHE_PATH",
                        "Cache paths cannot traverse links or non-directories.",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(runtime_err(
                    "RUNTIME_CACHE_PATH",
                    "Cache paths cannot traverse links or non-directories.",
                ));
            }
        }
    }
    Ok(final_path)
}

pub(crate) fn mkdir_private(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn finalize_write_once(
    link_res: std::io::Result<()>,
    target: &Path,
    bytes: &[u8],
) -> Result<(), AppError> {
    if let Err(err) = link_res {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            if fs::read(target).ok().as_deref() == Some(bytes) {
                return Ok(());
            }
            return Err(runtime_err(
                "RUNTIME_CACHE_CONFLICT",
                "Concurrent cache records disagree.",
            ));
        }
        return Err(runtime_err(
            "RUNTIME_WRITE_FAILED",
            "Runtime artifact could not be written completely.",
        ));
    }
    Ok(())
}

pub(crate) fn write_once(root: &Path, relative: &str, bytes: &[u8]) -> Result<(), AppError> {
    let target = cache_path(root, relative)?;
    let parent = target.parent().unwrap();
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if !meta.file_type().is_file() || fs::read(&target).ok().as_deref() != Some(bytes) {
            return Err(runtime_err(
                "RUNTIME_CACHE_CONFLICT",
                "An immutable cache record cannot be replaced.",
            ));
        }
        return Ok(());
    }
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        "{}.{}.{seq}.tmp",
        target.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let link_res: std::io::Result<()> = mkdir_private(parent).and_then(|()| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&temp)
            .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
            .and_then(|()| fs::hard_link(&temp, &target))
    });
    let _ = fs::remove_file(&temp);
    finalize_write_once(link_res, &target, bytes)
}

pub(crate) fn hash_runtime_file(file: &Path, label: &str) -> Result<RuntimeFileFact, AppError> {
    let before = fs::symlink_metadata(file).map_err(|_| {
        runtime_err(
            "RUNTIME_FILE_INVALID",
            "Runtime files must be bounded regular files.",
        )
    })?;
    if before.file_type().is_symlink() || !before.is_file() || before.len() > PCR_DATABASE_LIMIT {
        return Err(runtime_err(
            "RUNTIME_FILE_INVALID",
            "Runtime files must be bounded regular files.",
        ));
    }
    let hashed: std::io::Result<(u64, String, bool)> = File::open(file).and_then(|mut f| {
        let mut hasher = Sha256::new();
        std::io::copy(&mut f, &mut hasher).map(|bytes| {
            let after = f.metadata().ok();
            let selected = fs::symlink_metadata(file).ok();
            let unchanged = bytes == before.len()
                && after.is_some_and(|m| {
                    m.len() == before.len() && m.modified().ok() == before.modified().ok()
                })
                && selected.is_some_and(|m| !m.file_type().is_symlink() && m.is_file());
            (bytes, format!("{:x}", hasher.finalize()), unchanged)
        })
    });
    match hashed {
        Ok((bytes, sha256, true)) => Ok(RuntimeFileFact {
            path: label.to_string(),
            bytes,
            sha256,
            link_target: None,
        }),
        _ => Err(runtime_err(
            "RUNTIME_FILE_CHANGED",
            "Runtime file changed during inspection.",
        )),
    }
}

fn assert_inventory_budget(count: usize, bytes: u64) -> Result<(), AppError> {
    if count > INVENTORY_MAX_FILES || bytes > INVENTORY_MAX_BYTES {
        return Err(runtime_err(
            "RUNTIME_INVENTORY_LIMIT",
            "Runtime inventory exceeds its bounded file or byte budget.",
        ));
    }
    Ok(())
}

// --- Release discovery & bounded HTTP download (mirrors pcr/release.ts & runtime/download.ts) ---

fn is_valid_published_at(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 10 {
        return false;
    }
    let date = &s[..10];
    let dparts: Vec<&str> = date.split('-').collect();
    if dparts.len() != 3 || dparts[0].len() != 4 || dparts[1].len() != 2 || dparts[2].len() != 2 {
        return false;
    }
    let Ok(year) = dparts[0].parse::<u32>() else {
        return false;
    };
    let Ok(month) = dparts[1].parse::<u32>() else {
        return false;
    };
    let Ok(day) = dparts[2].parse::<u32>() else {
        return false;
    };
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    if s.len() == 10 {
        return true;
    }
    let rest = &s[10..];
    if !rest.starts_with('T') && !rest.starts_with('t') {
        return false;
    }
    let t = &rest[1..];
    if t.len() < 8 {
        return false;
    }
    let hm_sec: Vec<&str> = t[..8].split(':').collect();
    if hm_sec.len() != 3 {
        return false;
    }
    let (Ok(hh), Ok(mm), Ok(ss)) = (
        hm_sec[0].parse::<u32>(),
        hm_sec[1].parse::<u32>(),
        hm_sec[2].parse::<u32>(),
    ) else {
        return false;
    };
    if hh > 23 || mm > 59 || ss > 59 {
        return false;
    }
    let mut tail = &t[8..];
    if let Some(after_dot) = tail.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        tail = &after_dot[digits..];
    }
    tail.is_empty()
        || tail == "Z"
        || tail == "z"
        || ((tail.starts_with('+') || tail.starts_with('-'))
            && tail.len() == 6
            && tail.as_bytes()[3] == b':'
            && tail[1..3].parse::<u32>().is_ok_and(|h| h <= 23)
            && tail[4..6].parse::<u32>().is_ok_and(|m| m <= 59))
}

fn metadata_bytes(
    url: &str,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<Vec<u8>, AppError> {
    assert_online(offline)?;
    let headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("Accept-Encoding".to_string(), "identity".to_string()),
    ];
    let mut target = url.to_string();
    let mut redirects = 0usize;
    loop {
        let resp = transport
            .request_raw(
                "GET",
                &target,
                &headers,
                None,
                HttpRequestOptions {
                    timeout_ms: 30_000,
                    max_bytes: Some(PCR_METADATA_LIMIT),
                    allow_redirects: false,
                },
            )
            .map_err(|err| {
                if err.code == "REMOTE_RESPONSE_TOO_LARGE" {
                    pcr_err("LIMIT", "PCR metadata exceeds 1 MiB.")
                } else {
                    pcr_err("HTTP", "PCR publisher did not return complete metadata.")
                }
            })?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let location = resp.headers.get("location").map(String::as_str);
            if location.is_none() || redirects >= 5 || url.starts_with(PCR_API_URL) {
                return Err(pcr_err(
                    "REDIRECT",
                    "PCR metadata exceeded its redirect contract.",
                ));
            }
            let next = Url::parse(&target)
                .and_then(|base| base.join(location.unwrap()))
                .map_err(|_| pcr_err("REDIRECT", "PCR metadata exceeded its redirect contract."))?;
            target = distribution_url(next.as_str(), true)?;
            redirects += 1;
            continue;
        }
        if resp.status != 200 {
            return Err(pcr_err(
                "HTTP",
                "PCR publisher did not return complete metadata.",
            ));
        }
        if resp.body.len() > PCR_METADATA_LIMIT {
            return Err(pcr_err("LIMIT", "PCR metadata exceeds 1 MiB."));
        }
        return Ok(resp.body);
    }
}

fn published_version(value: &Value) -> Result<Option<String>, AppError> {
    let release = require_object(value)?;
    if release.get("draft") != Some(&Value::Bool(false))
        || release.get("prerelease") != Some(&Value::Bool(false))
    {
        return Ok(None);
    }
    let Some(published_at) = release.get("published_at").and_then(Value::as_str) else {
        return Ok(None);
    };
    if !is_valid_published_at(published_at) {
        return Ok(None);
    }
    let Some(tag) = release.get("tag_name").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(ver) = tag.strip_prefix('v') else {
        return Ok(None);
    };
    if parse_stable_version_parts(ver).is_err() {
        return Ok(None);
    }
    Ok(Some(ver.to_string()))
}

fn published_versions(
    transport: &dyn HttpTransport,
    offline: bool,
    explicit: Option<&str>,
) -> Result<Vec<String>, AppError> {
    if let Some(exp) = explicit {
        let version = parse_stable_version(Some(&Value::String(exp.to_string())))?;
        let raw = metadata_bytes(
            &format!("{PCR_API_URL}/tags/v{version}"),
            transport,
            offline,
        )?;
        let parsed = parse_json_bytes(&raw)?;
        if published_version(&parsed)?.as_deref() != Some(version.as_str()) {
            return Err(pcr_err(
                "UNPUBLISHED",
                "The selected PCR version is not a stable published release.",
            ));
        }
        return Ok(vec![version]);
    }
    let mut versions: BTreeSet<String> = BTreeSet::new();
    for page in 1..=10 {
        let raw = metadata_bytes(
            &format!("{PCR_API_URL}?per_page=100&page={page}"),
            transport,
            offline,
        )?;
        let parsed = parse_json_bytes(&raw)?;
        let Some(items) = parsed.as_array().filter(|a| a.len() <= 100) else {
            return Err(pcr_err("INVALID", "Invalid bounded PCR release listing."));
        };
        for release in items {
            if let Some(v) = published_version(release)? {
                versions.insert(v);
            }
        }
        if items.len() < 100 {
            let mut out: Vec<String> = versions.into_iter().collect();
            out.sort_by(|a, b| compare_versions(b, a));
            return Ok(out);
        }
    }
    Err(pcr_err(
        "DISCOVERY_INCOMPLETE",
        "PCR release discovery exceeded 1000 releases; choose an exact version.",
    ))
}

fn select_published_snapshot(
    transport: &dyn HttpTransport,
    offline: bool,
    explicit: Option<&str>,
    reader: &ReaderProfile,
) -> Result<SelectedSnapshot, AppError> {
    let versions = published_versions(transport, offline, explicit)?;
    for version in versions {
        let url = release_url(&version, "release.json");
        let release_bytes = metadata_bytes(&url, transport, offline)?;
        let release_val = parse_json_bytes(&release_bytes)?;
        let release = require_object(&release_val)?;
        if parse_u64_exact(release.get("schema")) != Some(1)
            || release.get("kind").and_then(Value::as_str) != Some("pcr-product-release")
        {
            if explicit.is_some() {
                return Err(pcr_err(
                    "INCOMPATIBLE",
                    "Unsupported PCR product release schema.",
                ));
            }
            continue;
        }
        let identity = require_obj_field(release, "identity")?;
        let expected_tag = format!("v{version}");
        let commit = identity
            .get("sourceCommit")
            .and_then(Value::as_str)
            .filter(|s| is_lower_hex(s, 40));
        if parse_u64_exact(identity.get("schema")) != Some(1)
            || identity.get("version").and_then(Value::as_str) != Some(version.as_str())
            || identity.get("tag").and_then(Value::as_str) != Some(expected_tag.as_str())
            || commit.is_none()
        {
            return Err(pcr_err(
                "INVALID",
                "PCR release identity differs from the published version.",
            ));
        }
        let commit = commit.unwrap();
        let source_fingerprint = parse_prefixed_sha(identity.get("sourceFingerprint"))?;
        let compatibility = if let Some(compat_val) = release.get("compatibility") {
            let compat_obj = require_object(compat_val)?;
            let Some(schema) = parse_u64_exact(compat_obj.get("schema")).filter(|&n| n >= 1) else {
                return Err(pcr_err(
                    "INVALID",
                    "PCR compatibility schema must be a positive safe integer.",
                ));
            };
            if schema != 1 {
                if explicit.is_some() {
                    return Err(pcr_err(
                        "INCOMPATIBLE",
                        "Unsupported PCR release compatibility schema.",
                    ));
                }
                continue;
            }
            Some(parse_compatibility(Some(compat_val))?)
        } else {
            let release_digest = sha256_hex(&release_bytes);
            let historical = version == HISTORICAL_VERSION
                && commit == HISTORICAL_SOURCE_COMMIT
                && source_fingerprint == HISTORICAL_SOURCE_FINGERPRINT
                && release_digest == HISTORICAL_RELEASE_SHA256;
            if version == "0.4.1"
                && commit == LEGACY_SOURCE
                && source_fingerprint == LEGACY_FINGERPRINT
            {
                Some(legacy_compatibility())
            } else if historical {
                Some(historical_compatibility())
            } else {
                None
            }
        };
        let Some(compatibility) =
            compatibility.filter(|c| c.library_format == 1 && compatible_reader(c, reader))
        else {
            if explicit.is_some() {
                return Err(pcr_err(
                    "INCOMPATIBLE",
                    "PCR content is incompatible with the selected reader.",
                ));
            }
            continue;
        };
        let Some(artifacts) = release.get("artifacts").and_then(Value::as_array) else {
            return Err(pcr_err("INVALID", "PCR release has no artifact proofs."));
        };
        let find_proof = |name: &str, limit: u64| -> Result<FileProof, AppError> {
            let mut matched: Vec<&Value> = Vec::new();
            for entry in artifacts {
                let obj = require_object(entry)?;
                if obj.get("filename").and_then(Value::as_str) == Some(name) {
                    matched.push(entry);
                }
            }
            if matched.len() != 1 {
                return Err(pcr_err(
                    "INVALID",
                    "PCR release must bind each selected artifact exactly once.",
                ));
            }
            parse_proof(Some(matched[0]), limit)
        };
        let database = find_proof("library.sqlite", PCR_DATABASE_LIMIT)?;
        let sidecar_proof = find_proof("library.sqlite.json", PCR_METADATA_LIMIT as u64)?;
        let sidecar = metadata_bytes(
            &release_url(&version, "library.sqlite.json"),
            transport,
            offline,
        )?;
        if sidecar.len() as u64 != sidecar_proof.bytes
            || sha256_hex(&sidecar) != sidecar_proof.sha256
        {
            return Err(pcr_err(
                "INTEGRITY",
                "PCR sidecar differs from the sealed release artifact.",
            ));
        }
        let sidecar_val = parse_json_bytes(&sidecar)?;
        let sidecar_obj = require_object(&sidecar_val)?;
        if parse_u64_exact(sidecar_obj.get("format_version")) != Some(compatibility.library_format)
        {
            return Err(pcr_err(
                "INTEGRITY",
                "PCR snapshot format differs from its release compatibility contract.",
            ));
        }
        let snapshot = parse_snapshot_identity(&sidecar_val)?;
        if snapshot.version != version
            || snapshot.source_commit != commit
            || snapshot.database != database
        {
            return Err(pcr_err(
                "INTEGRITY",
                "PCR snapshot identity differs from the sealed release.",
            ));
        }
        return Ok(SelectedSnapshot {
            pin: SnapshotPin {
                schema: PCR_PIN_SCHEMA,
                version: snapshot.version,
                source_commit: snapshot.source_commit,
                source_sha256: snapshot.source_sha256,
                format_version: 1,
                database: snapshot.database,
                sidecar: sidecar_proof,
                release: Some(ReleasePin {
                    url,
                    sha256: sha256_hex(&release_bytes),
                    source_fingerprint,
                }),
                selection: Some(if explicit.is_none() {
                    "latest-compatible".to_string()
                } else {
                    "explicit-version".to_string()
                }),
                compatibility,
            },
            sidecar,
            release: release_bytes,
        });
    }
    Err(pcr_err(
        "INCOMPATIBLE",
        "No supported published PCR snapshot is available.",
    ))
}

fn download_archive_attempt(
    archive_url: &str,
    expected: &FileProof,
    dest_file: &Path,
    transport: &dyn HttpTransport,
) -> Result<(), (bool, AppError)> {
    let mut url = distribution_url(archive_url, false).map_err(|e| (false, e))?;
    let headers = vec![
        ("Accept".to_string(), "application/octet-stream".to_string()),
        ("Accept-Encoding".to_string(), "identity".to_string()),
    ];
    let mut redirects = 0usize;
    loop {
        let resp = transport
            .request_raw(
                "GET",
                &url,
                &headers,
                None,
                HttpRequestOptions {
                    timeout_ms: 30_000,
                    max_bytes: Some(expected.bytes as usize),
                    allow_redirects: false,
                },
            )
            .map_err(|err| {
                if err.code == "REMOTE_RESPONSE_TOO_LARGE" {
                    (
                        false,
                        runtime_err(
                            "RUNTIME_DOWNLOAD_SIZE",
                            "Runtime archive exceeds its declared byte count.",
                        ),
                    )
                } else {
                    (
                        true,
                        runtime_err(
                            "RUNTIME_DOWNLOAD_HTTP",
                            "Runtime download connection failed.",
                        ),
                    )
                }
            })?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let location = resp.headers.get("location").map(String::as_str);
            if location.is_none() || redirects >= 5 {
                return Err((
                    false,
                    runtime_err(
                        "RUNTIME_DOWNLOAD_REDIRECT",
                        "Runtime download exceeded its redirect contract.",
                    ),
                ));
            }
            let next = Url::parse(&url)
                .and_then(|base| base.join(location.unwrap()))
                .map_err(|_| {
                    (
                        false,
                        runtime_err(
                            "RUNTIME_DOWNLOAD_REDIRECT",
                            "Runtime download exceeded its redirect contract.",
                        ),
                    )
                })?;
            url = distribution_url(next.as_str(), true).map_err(|e| (false, e))?;
            redirects += 1;
            continue;
        }
        if resp.status == 408 || resp.status == 429 || resp.status >= 500 {
            return Err((
                true,
                runtime_err(
                    "RUNTIME_DOWNLOAD_HTTP",
                    "Runtime release source is temporarily unavailable.",
                ),
            ));
        }
        if resp.status != 200 {
            return Err((
                false,
                runtime_err(
                    "RUNTIME_DOWNLOAD_HTTP",
                    "Runtime release source did not return a complete artifact.",
                ),
            ));
        }
        if let Some(cl) = resp.headers.get("content-length")
            && (!cl.bytes().all(|b| b.is_ascii_digit())
                || cl.parse::<u64>().ok() != Some(expected.bytes))
        {
            return Err((
                false,
                runtime_err(
                    "RUNTIME_DOWNLOAD_SIZE",
                    "Runtime archive Content-Length does not match its manifest.",
                ),
            ));
        }
        if resp.body.len() as u64 > expected.bytes {
            return Err((
                false,
                runtime_err(
                    "RUNTIME_DOWNLOAD_SIZE",
                    "Runtime archive exceeds its declared byte count.",
                ),
            ));
        }
        if resp.body.len() as u64 != expected.bytes || sha256_hex(&resp.body) != expected.sha256 {
            return Err((
                false,
                runtime_err(
                    "RUNTIME_DOWNLOAD_INTEGRITY",
                    "Runtime archive bytes or digest do not match the trusted manifest.",
                ),
            ));
        }
        let write_res: std::io::Result<()> = {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(dest_file)
                .and_then(|mut f| f.write_all(&resp.body).and_then(|()| f.sync_all()))
        };
        if write_res.is_err() {
            let _ = fs::remove_file(dest_file);
            return Err((
                false,
                runtime_err(
                    "RUNTIME_WRITE_FAILED",
                    "Runtime artifact could not be written completely.",
                ),
            ));
        }
        return Ok(());
    }
}

pub(crate) fn download_runtime_archive(
    archive_url: &str,
    expected: &FileProof,
    dest_file: &Path,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<(), AppError> {
    assert_online(offline)?;
    match download_archive_attempt(archive_url, expected, dest_file, transport) {
        Ok(()) => Ok(()),
        Err((true, _)) => download_archive_attempt(archive_url, expected, dest_file, transport)
            .map_err(|(_, e)| e),
        Err((false, e)) => Err(e),
    }
}

// --- Snapshot cache & pinning (mirrors src/lib/pcr/cache.ts) ---

struct SnapshotOptions<'a> {
    task_dir: &'a str,
    cache_dir: Option<&'a str>,
    version: Option<&'a str>,
    library: Option<&'a str>,
    library_sha256: Option<&'a str>,
    offline_flag: bool,
    reader: Option<ReaderProfile>,
}

fn read_bounded_bytes(root: &Path, relative: &str) -> Result<Vec<u8>, AppError> {
    let filename = cache_path(root, relative)?;
    let bytes = fs::symlink_metadata(&filename)
        .ok()
        .filter(|m| m.is_file() && m.len() <= PCR_METADATA_LIMIT as u64)
        .and_then(|_| fs::read(&filename).ok())
        .filter(|b| b.len() <= PCR_METADATA_LIMIT);
    bytes.ok_or_else(|| pcr_err("FILE", "PCR metadata must be a bounded regular file."))
}

fn read_bounded_json(root: &Path, relative: &str) -> Result<Value, AppError> {
    read_bounded_bytes(root, relative).and_then(|b| parse_json_bytes(&b))
}

fn match_file(root: &Path, relative: &str, expected: &FileProof) -> Result<(), AppError> {
    let observed = cache_path(root, relative).and_then(|p| hash_runtime_file(&p, relative))?;
    if observed.bytes != expected.bytes || observed.sha256 != expected.sha256 {
        return Err(pcr_err("INTEGRITY", "Pinned PCR artifact bytes changed."));
    }
    Ok(())
}

fn open_cache(root: &Path, create: bool) -> Result<(), AppError> {
    let marker = cache_path(root, ".pcr-cache.json")?;
    if !marker.exists() {
        if let Ok(meta) = fs::symlink_metadata(root) {
            let non_empty = meta.is_dir()
                && fs::read_dir(root)
                    .map(|mut it| it.next().is_some())
                    .unwrap_or(true);
            if !meta.is_dir() || non_empty {
                return Err(pcr_err(
                    "CACHE_UNOWNED",
                    "Existing data is not a PCR snapshot cache.",
                ));
            }
        }
        if !create {
            return Ok(());
        }
        mkdir_private(root)
            .map_err(write_failed_err)
            .and_then(|()| write_once(root, ".pcr-cache.json", PCR_CACHE_MARKER))?;
    }
    if read_bounded_bytes(root, ".pcr-cache.json").ok().as_deref() != Some(PCR_CACHE_MARKER) {
        return Err(pcr_err(
            "CACHE_UNOWNED",
            "PCR cache ownership marker is invalid.",
        ));
    }
    Ok(())
}

fn resolve_roots(
    options: &SnapshotOptions<'_>,
    env: &BTreeMap<String, String>,
    platform: &str,
) -> Result<(PathBuf, PathBuf), AppError> {
    let home = resolve_home_dir(env);
    let task = canonical_cache_root(options.task_dir, &home)?;
    let default_cache = default_pcr_cache(env, platform);
    let cache_str = options
        .cache_dir
        .map(ToString::to_string)
        .unwrap_or_else(|| default_cache.to_string_lossy().into_owned());
    let cache = canonical_cache_root(&cache_str, &home)?;
    if task == cache || task.starts_with(&cache) || cache.starts_with(&task) {
        return Err(pcr_err(
            "PATH",
            "Task and PCR cache must be separate directory trees.",
        ));
    }
    Ok((task, cache))
}

fn list_sorted_names(dir: &Path) -> Result<Vec<String>, AppError> {
    let entries = fs::read_dir(dir).map_err(|_| {
        pcr_err(
            "CACHE_UNOWNED",
            "PCR snapshot cache contains unknown or missing artifacts.",
        )
    })?;
    let mut names = Vec::new();
    for entry in entries.flatten() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn verify_cached_snapshot(cache: &Path, pin: &SnapshotPin) -> Result<PathBuf, AppError> {
    open_cache(cache, false)?;
    let relative = format!("snapshots/{}", cache_key(pin));
    let dir = cache.join(&relative);
    let names = list_sorted_names(&dir)?;
    if names.join(",") != "library.sqlite,library.sqlite.json,pin.json,release.json" {
        return Err(pcr_err(
            "CACHE_UNOWNED",
            "PCR snapshot cache contains unknown or missing artifacts.",
        ));
    }
    let mut stored =
        read_bounded_json(cache, &format!("{relative}/pin.json")).and_then(|v| parse_pin(&v))?;
    stored.selection = pin.selection.clone();
    if &stored != pin {
        return Err(pcr_err(
            "PIN_CONFLICT",
            "Cached PCR snapshot identity differs from the task pin.",
        ));
    }
    let sidecar_bytes = match_file(cache, &format!("{relative}/library.sqlite"), &pin.database)
        .and_then(|()| read_bounded_bytes(cache, &format!("{relative}/library.sqlite.json")))?;
    if sidecar_bytes.len() as u64 != pin.sidecar.bytes
        || sha256_hex(&sidecar_bytes) != pin.sidecar.sha256
    {
        return Err(pcr_err("INTEGRITY", "Pinned PCR artifact bytes changed."));
    }
    let identity = parse_json_bytes(&sidecar_bytes).and_then(|v| parse_snapshot_identity(&v))?;
    if identity.version != pin.version
        || identity.source_commit != pin.source_commit
        || identity.source_sha256 != pin.source_sha256
        || identity.database != pin.database
    {
        return Err(pcr_err(
            "PIN_CONFLICT",
            "PCR sidecar identity differs from the task pin.",
        ));
    }
    let release = read_bounded_bytes(cache, &format!("{relative}/release.json"))?;
    if let Some(ref rel) = pin.release
        && sha256_hex(&release) != rel.sha256
    {
        return Err(pcr_err("INTEGRITY", "PCR release metadata changed."));
    }
    Ok(dir.join("library.sqlite"))
}

fn build_resolution(
    task: &Path,
    cache: &Path,
    pin: Option<SnapshotPin>,
    network: &'static str,
) -> Result<SnapshotResolution, AppError> {
    let library = match &pin {
        Some(p) => Some(verify_cached_snapshot(cache, p)?),
        None => None,
    };
    Ok(SnapshotResolution {
        status: if pin.is_some() {
            "snapshot-ready"
        } else {
            "missing"
        },
        pin,
        library,
        lock_file: task.join(LOCK_FILE),
        network,
    })
}

fn retained_pin(task: &Path) -> Result<Option<SnapshotPin>, AppError> {
    let lock = task.join(LOCK_FILE);
    if !lock.exists() {
        return Ok(None);
    }
    read_bounded_json(task, LOCK_FILE)
        .and_then(|v| parse_pin(&v))
        .map(Some)
}

fn split_library_path(lib: &str) -> Result<(&Path, &str), AppError> {
    let lib_path = Path::new(lib);
    if !lib_path.is_absolute() {
        return Err(pcr_err(
            "PATH",
            "Explicit PCR library paths must be absolute.",
        ));
    }
    let (Some(dir), Some(fname)) = (
        lib_path.parent(),
        lib_path.file_name().and_then(|s| s.to_str()),
    ) else {
        return Err(pcr_err(
            "PATH",
            "Explicit PCR library paths must be absolute.",
        ));
    };
    Ok((dir, fname))
}

fn assert_selection(
    options: &SnapshotOptions<'_>,
    pin: &SnapshotPin,
    home: &Path,
) -> Result<(), AppError> {
    if let Some(v) = options.version
        && v != pin.version
    {
        return Err(pcr_err(
            "PIN_CONFLICT",
            "The task already pins another PCR version.",
        ));
    }
    if let Some(s) = options.library_sha256
        && s != format!("sha256:{}", pin.database.sha256)
    {
        return Err(pcr_err(
            "PIN_CONFLICT",
            "The task already pins another PCR checksum.",
        ));
    }
    if let Some(lib) = options.library {
        let (dir, fname) = split_library_path(lib)?;
        let root = canonical_cache_root(&dir.to_string_lossy(), home)?;
        match_file(&root, fname, &pin.database)?;
        match_file(&root, &format!("{fname}.json"), &pin.sidecar)?;
    }
    Ok(())
}

fn inspect_pcr_snapshot(
    options: &SnapshotOptions<'_>,
    env: &BTreeMap<String, String>,
    platform: &str,
) -> Result<SnapshotResolution, AppError> {
    let (task, cache) = resolve_roots(options, env, platform)?;
    let home = resolve_home_dir(env);
    let pin = retained_pin(&task)?;
    if let Some(ref p) = pin {
        assert_selection(options, p, &home)?;
    }
    build_resolution(&task, &cache, pin, "none")
}

fn local_selection(
    options: &SnapshotOptions<'_>,
    home: &Path,
) -> Result<SelectedSnapshot, AppError> {
    let (Some(lib), Some(lib_sha)) = (
        options.library.filter(|s| !s.is_empty()),
        options.library_sha256.filter(|s| !s.is_empty()),
    ) else {
        return Err(pcr_err(
            "PIN_REQUIRED",
            "Explicit local PCR libraries require --library and --library-sha256 together.",
        ));
    };
    let (dir, filename) = split_library_path(lib)?;
    let root = canonical_cache_root(&dir.to_string_lossy(), home)?;
    let sidecar = read_bounded_bytes(&root, &format!("{filename}.json"))?;
    let identity = parse_json_bytes(&sidecar).and_then(|v| parse_snapshot_identity(&v))?;
    let sidecar_proof = FileProof {
        bytes: sidecar.len() as u64,
        sha256: sha256_hex(&sidecar),
    };
    let historical = is_audited_historical_content(&identity, &sidecar_proof);
    let compatibility = if historical {
        historical_compatibility()
    } else {
        legacy_compatibility()
    };
    if !historical && (identity.version != "0.4.1" || identity.source_commit != LEGACY_SOURCE) {
        return Err(pcr_err(
            "INCOMPATIBLE",
            "Local library selection requires an audited content compatibility profile.",
        ));
    }
    if lib_sha != format!("sha256:{}", identity.database.sha256)
        || options.version.is_some_and(|v| v != identity.version)
    {
        return Err(pcr_err("PIN_CONFLICT", "Explicit PCR selectors disagree."));
    }
    match_file(&root, filename, &identity.database)?;
    Ok(SelectedSnapshot {
        pin: SnapshotPin {
            schema: PCR_PIN_SCHEMA,
            version: identity.version,
            source_commit: identity.source_commit,
            source_sha256: identity.source_sha256,
            format_version: 1,
            database: identity.database,
            sidecar: sidecar_proof,
            release: None,
            selection: Some("explicit-library".to_string()),
            compatibility,
        },
        sidecar,
        release: b"null\n".to_vec(),
    })
}

fn offline_selection(
    cache: &Path,
    version: Option<&str>,
    reader: &ReaderProfile,
) -> Result<SelectedSnapshot, AppError> {
    open_cache(cache, false)?;
    let directory = cache.join("snapshots");
    let mut candidates: Vec<SnapshotPin> = Vec::new();
    if directory.exists() {
        for key in list_sorted_names(&directory)? {
            if !is_lower_hex(&key, 64) {
                return Err(pcr_err(
                    "CACHE_UNOWNED",
                    "PCR cache contains an unknown snapshot directory.",
                ));
            }
            let pin = read_bounded_json(cache, &format!("snapshots/{key}/pin.json"))
                .and_then(|v| parse_pin(&v))?;
            if cache_key(&pin) != key {
                return Err(pcr_err(
                    "CACHE_UNOWNED",
                    "PCR cache key differs from its snapshot identity.",
                ));
            }
            verify_cached_snapshot(cache, &pin)?;
            if version.is_none_or(|v| v == pin.version)
                && compatible_reader(&pin.compatibility, reader)
            {
                candidates.push(pin);
            }
        }
    }
    candidates.sort_by(|a, b| compare_versions(&b.version, &a.version));
    let Some(mut chosen) = candidates.into_iter().next() else {
        return Err(pcr_err(
            "OFFLINE_MISSING",
            "No verified selected PCR snapshot is available offline.",
        ));
    };
    let relative = format!("snapshots/{}", cache_key(&chosen));
    let sidecar = fs::read(cache.join(&relative).join("library.sqlite.json")).unwrap();
    let release = fs::read(cache.join(&relative).join("release.json")).unwrap();
    chosen.selection = Some("offline-cache".to_string());
    Ok(SelectedSnapshot {
        pin: chosen,
        sidecar,
        release,
    })
}

fn ensure_pcr_snapshot(
    options: &SnapshotOptions<'_>,
    env: &BTreeMap<String, String>,
    platform: &str,
    global_offline: bool,
    transport: &dyn HttpTransport,
) -> Result<SnapshotResolution, AppError> {
    let (task, cache) = resolve_roots(options, env, platform)?;
    let home = resolve_home_dir(env);
    if options.library.is_some() != options.library_sha256.is_some() {
        return Err(pcr_err(
            "PIN_REQUIRED",
            "Local PCR selection requires both path and trusted checksum.",
        ));
    }
    let task_lock = task.join(".pcr-snapshot");
    let mut resolved: Option<SnapshotResolution> = None;
    with_state_file_lock(
        &task_lock,
        "Immutable task PCR snapshot preparation",
        10_000,
        &mut || {
            if let Some(retained) = retained_pin(&task)? {
                assert_selection(options, &retained, &home)?;
                resolved = Some(build_resolution(&task, &cache, Some(retained), "none")?);
                return Ok(());
            }
            let reader = options.reader.clone().unwrap_or_else(baseline_reader);
            let selected = if options.library.is_some() {
                local_selection(options, &home)?
            } else if options.offline_flag {
                offline_selection(&cache, options.version, &reader)?
            } else {
                select_published_snapshot(transport, global_offline, options.version, &reader)?
            };
            if !compatible_reader(&selected.pin.compatibility, &reader) {
                return Err(pcr_err(
                    "INCOMPATIBLE",
                    "PCR snapshot is incompatible with the selected reader.",
                ));
            }
            let init_lock = PathBuf::from(format!("{}.initialize", cache.display()));
            with_state_file_lock(
                &init_lock,
                "PCR cache ownership initialization",
                10_000,
                &mut || open_cache(&cache, true),
            )?;
            let key = cache_key(&selected.pin);
            let relative = format!("snapshots/{key}");
            let install_lock = cache.join("locks").join(&key);
            with_state_file_lock(
                &install_lock,
                "PCR snapshot cache installation",
                10_000,
                &mut || {
                    let target_dir = cache.join(&relative);
                    if target_dir.exists() {
                        verify_cached_snapshot(&cache, &selected.pin)?;
                        return Ok(());
                    }
                    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
                    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
                    let stage = format!("staging/{}-{seq}", std::process::id());
                    let stage_dir = cache.join(&stage);
                    let install_res: Result<(), AppError> = mkdir_private(&stage_dir)
                        .map_err(write_failed_err)
                        .and_then(|()| {
                            let staged_db = stage_dir.join("library.sqlite");
                            if let Some(lib) = options.library {
                                fs::copy(lib, &staged_db)
                                    .map(|_| ())
                                    .map_err(write_failed_err)
                                    .and_then(|()| {
                                        match_file(
                                            &cache,
                                            &format!("{stage}/library.sqlite"),
                                            &selected.pin.database,
                                        )
                                    })
                            } else {
                                download_runtime_archive(
                                    &release_url(&selected.pin.version, "library.sqlite"),
                                    &selected.pin.database,
                                    &staged_db,
                                    transport,
                                    global_offline,
                                )
                            }
                        })
                        .and_then(|()| {
                            let pin_bytes =
                                format!("{}\n", serde_json::to_string(&selected.pin).unwrap());
                            write_once(
                                &cache,
                                &format!("{stage}/library.sqlite.json"),
                                &selected.sidecar,
                            )
                            .and_then(|()| {
                                write_once(
                                    &cache,
                                    &format!("{stage}/release.json"),
                                    &selected.release,
                                )
                            })
                            .and_then(|()| {
                                write_once(
                                    &cache,
                                    &format!("{stage}/pin.json"),
                                    pin_bytes.as_bytes(),
                                )
                            })
                            .and_then(|()| {
                                mkdir_private(&cache.join("snapshots"))
                                    .and_then(|()| fs::rename(&stage_dir, &target_dir))
                                    .map_err(write_failed_err)
                            })
                        });
                    let _ = fs::remove_dir_all(&stage_dir);
                    install_res
                },
            )?;
            let pin_bytes = format!("{}\n", serde_json::to_string(&selected.pin).unwrap());
            let network = if matches!(
                selected.pin.selection.as_deref(),
                Some("latest-compatible" | "explicit-version")
            ) {
                "checked-published"
            } else {
                "none"
            };
            verify_cached_snapshot(&cache, &selected.pin).and_then(|lib| {
                write_once(&task, LOCK_FILE, pin_bytes.as_bytes()).map(|()| {
                    resolved = Some(SnapshotResolution {
                        status: "snapshot-ready",
                        pin: Some(selected.pin),
                        library: Some(lib),
                        lock_file: task.join(LOCK_FILE),
                        network,
                    });
                })
            })
        },
    )?;
    Ok(resolved.unwrap())
}

// --- Installed @tiangong-lca/pcr Node tool inspection, closure & execution (mirrors pcr/tool.ts) ---

fn is_valid_pkg_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_package_name(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix('@') {
        let Some((scope, pkg)) = rest.split_once('/') else {
            return false;
        };
        !pkg.contains('/') && is_valid_pkg_segment(scope) && is_valid_pkg_segment(pkg)
    } else {
        !name.contains('/') && is_valid_pkg_segment(name)
    }
}

fn is_package_manifest_path(p: &str) -> bool {
    let Some(rest) = p.strip_suffix("/package.json") else {
        return false;
    };
    let mut rem = rest;
    loop {
        let Some(after_nm) = rem.strip_prefix("node_modules/") else {
            return false;
        };
        if let Some(idx) = after_nm.find("/node_modules/") {
            if !is_valid_package_name(&after_nm[..idx]) {
                return false;
            }
            rem = &after_nm[idx + 1..];
        } else {
            return is_valid_package_name(after_nm);
        }
    }
}

fn is_node_builtin(name: &str) -> bool {
    name.starts_with("node:") || NODE_BUILTINS.contains(&name)
}

fn read_tool_json(root: &Path, relative: &str) -> Result<Value, AppError> {
    let filename = cache_path(root, relative)?;
    let bytes = fs::symlink_metadata(&filename)
        .ok()
        .filter(|m| m.is_file() && m.len() <= PCR_METADATA_LIMIT as u64)
        .and_then(|_| fs::read(&filename).ok())
        .ok_or_else(|| {
            pcr_err(
                "TOOL_INVALID",
                "PCR tool metadata must be bounded regular files.",
            )
        })?;
    parse_json_bytes(&bytes)
}

fn has_dts_suffix(s: &str) -> bool {
    s.ends_with(".d.ts") || s.ends_with(".d.cts") || s.ends_with(".d.mts")
}

fn has_js_ts_node_suffix(s: &str) -> bool {
    s.ends_with(".js")
        || s.ends_with(".cjs")
        || s.ends_with(".mjs")
        || s.ends_with(".ts")
        || s.ends_with(".cts")
        || s.ends_with(".mts")
        || s.ends_with(".node")
}

fn resolve_file_candidate(base: &Path) -> Option<PathBuf> {
    if fs::metadata(base).is_ok_and(|m| m.is_file()) {
        return Some(base.to_path_buf());
    }
    for ext in [".js", ".json", ".node"] {
        let mut os = base.as_os_str().to_os_string();
        os.push(ext);
        let p = PathBuf::from(os);
        if fs::metadata(&p).is_ok_and(|m| m.is_file()) {
            return Some(p);
        }
    }
    if fs::metadata(base).is_ok_and(|m| m.is_dir()) {
        for idx in ["index.js", "index.json", "index.node"] {
            let p = base.join(idx);
            if fs::metadata(&p).is_ok_and(|m| m.is_file()) {
                return Some(p);
            }
        }
    }
    None
}

fn resolve_exports_root(exports: &Value) -> Option<&str> {
    match exports {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => {
            if let Some(dot) = map.get(".") {
                return resolve_exports_root(dot);
            }
            for cond in ["node", "require", "import", "default"] {
                if let Some(v) = map.get(cond)
                    && let Some(found) = resolve_exports_root(v)
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn resolve_package_entry(pkg_dir: &Path) -> Option<PathBuf> {
    let pkg_json = pkg_dir.join("package.json");
    if let Ok(bytes) = fs::read(&pkg_json)
        && let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes)
    {
        if let Some(exports) = map.get("exports") {
            let target = resolve_exports_root(exports)?;
            return resolve_file_candidate(&pkg_dir.join(target));
        }
        if let Some(main_field) = map.get("main").and_then(Value::as_str)
            && let Some(found) = resolve_file_candidate(&pkg_dir.join(main_field))
        {
            return Some(found);
        }
    }
    for idx in ["index.js", "index.json", "index.node"] {
        let p = pkg_dir.join(idx);
        if fs::metadata(&p).is_ok_and(|m| m.is_file()) {
            return Some(p);
        }
    }
    None
}

fn resolve_node_module(from_manifest: &Path, pkg_name: &str) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut cur = from_manifest.parent();
    while let Some(d) = cur {
        let nm = d.join("node_modules");
        dirs.push(nm);
        cur = d.parent();
    }
    for nm in &dirs {
        let candidate = nm.join(pkg_name);
        if let Some(found) = resolve_package_entry(&candidate) {
            return (Some(found), dirs);
        }
        for ext in [".js", ".json", ".node"] {
            let mut os = candidate.as_os_str().to_os_string();
            os.push(ext);
            let p = PathBuf::from(os);
            if fs::metadata(&p).is_ok_and(|m| m.is_file()) {
                return (Some(p), dirs);
            }
        }
    }
    (None, dirs)
}

fn relative_posix(root: &Path, target: &Path) -> Option<String> {
    let rel = target.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn canonical_relative_in_root(root: &Path, path: &Path, message: &str) -> Result<String, AppError> {
    fs::canonicalize(path)
        .ok()
        .and_then(|c| relative_posix(root, &normalize_display_path(&c)))
        .ok_or_else(|| pcr_err("TOOL_CLOSURE", message))
}

fn is_declaration_only(
    root: &Path,
    inventory: &BTreeSet<String>,
    directory: &Path,
) -> Result<bool, AppError> {
    let relative = canonical_relative_in_root(
        root,
        directory,
        "PCR dependency metadata cannot come from outside the selected tool tree.",
    )?;
    let canonical = root.join(&relative);
    let metadata_val = read_tool_json(root, &format!("{relative}/package.json"))?;
    let metadata = require_object(&metadata_val)?;
    let types = metadata
        .get("types")
        .or_else(|| metadata.get("typings"))
        .and_then(Value::as_str);
    let Some(types_str) = types.filter(|s| has_dts_suffix(s)) else {
        return Ok(false);
    };
    let declaration = clean_lexical_path(&canonical.join(types_str));
    if !declaration.starts_with(&canonical) || declaration == canonical {
        return Err(pcr_err(
            "TOOL_CLOSURE",
            "PCR declaration entries must stay inside their bundled package.",
        ));
    }
    let entry = relative_posix(root, &declaration).unwrap();
    if cache_path(root, &entry).is_err() || !inventory.contains(&entry) {
        return Ok(false);
    }
    let prefix = format!("{relative}/");
    let has_code = inventory.iter().any(|file| {
        file.starts_with(&prefix)
            && !file[prefix.len()..].contains("node_modules/")
            && has_js_ts_node_suffix(file)
            && !has_dts_suffix(file)
    });
    Ok(!has_code)
}

fn assert_declared_closure(root: &Path, files: &[RuntimeFileFact]) -> Result<(), AppError> {
    let inventory: BTreeSet<String> = files.iter().map(|f| f.path.clone()).collect();
    for file in files
        .iter()
        .filter(|f| f.path == "package.json" || is_package_manifest_path(&f.path))
    {
        let meta_val = read_tool_json(root, &file.path)?;
        let metadata = require_object(&meta_val)?;
        let empty = Map::new();
        let required = match metadata.get("dependencies") {
            Some(v) => require_object(v)?,
            None => &empty,
        };
        let optional = match metadata.get("optionalDependencies") {
            Some(v) => require_object(v)?,
            None => &empty,
        };
        let peers = match metadata.get("peerDependencies") {
            Some(v) => require_object(v)?,
            None => &empty,
        };
        let peer_meta = match metadata.get("peerDependenciesMeta") {
            Some(v) => require_object(v)?,
            None => &empty,
        };
        let mut edges: BTreeMap<String, (&Value, bool)> = BTreeMap::new();
        for (name, spec) in required {
            edges.insert(name.clone(), (spec, false));
        }
        for (name, spec) in optional {
            edges.insert(name.clone(), (spec, true));
        }
        for (name, spec) in peers {
            if !edges.contains_key(name) {
                let is_opt = match peer_meta.get(name) {
                    Some(v) => require_object(v)?.get("optional") == Some(&Value::Bool(true)),
                    None => false,
                };
                edges.insert(name.clone(), (spec, is_opt));
            }
        }
        let manifest_abs = root.join(&file.path);
        for (name, (spec, is_optional)) in edges {
            let valid_spec = spec
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 1024);
            if !is_valid_package_name(&name) || !valid_spec {
                return Err(pcr_err(
                    "TOOL_CLOSURE",
                    "PCR runtime dependency declarations must name bounded packages.",
                ));
            }
            if is_node_builtin(&name) {
                return Err(pcr_err(
                    "TOOL_CLOSURE",
                    "PCR package declarations cannot resolve to built-in modules.",
                ));
            }
            let (resolved, candidates) = resolve_node_module(&manifest_abs, &name);
            let Some(resolved_path) = resolved else {
                let present = candidates
                    .iter()
                    .find(|d| d.join(&name).join("package.json").exists());
                if let Some(present_dir) = present
                    && is_declaration_only(root, &inventory, &present_dir.join(&name))?
                {
                    continue;
                }
                if is_optional {
                    if candidates.iter().any(|d| d.join(&name).exists()) {
                        return Err(pcr_err(
                            "TOOL_CLOSURE",
                            "A declared optional PCR package is present but cannot be resolved.",
                        ));
                    }
                    continue;
                }
                return Err(pcr_err(
                    "TOOL_CLOSURE",
                    format!(
                        "PCR dependency {name} declared by {} is missing or cannot be resolved.",
                        file.path
                    ),
                ));
            };
            let relative = canonical_relative_in_root(
                root,
                &resolved_path,
                "PCR runtime dependencies cannot resolve outside the selected tool tree.",
            )?;
            if cache_path(root, &relative).is_err() || !inventory.contains(&relative) {
                return Err(pcr_err(
                    "TOOL_CLOSURE",
                    "PCR dependency entry is absent from the pinned file inventory.",
                ));
            }
        }
    }
    Ok(())
}

fn is_valid_bin_link_path(filename: &str) -> bool {
    let Some(name) = filename.strip_prefix("node_modules/.bin/") else {
        return false;
    };
    !name.is_empty()
        && !name.contains('/')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn record_inventory_file(
    files: &mut Vec<RuntimeFileFact>,
    total_bytes: &mut u64,
    file: &Path,
    label: &str,
    link_target: Option<String>,
) -> Result<(), AppError> {
    let mut fact = hash_runtime_file(file, label)?;
    fact.link_target = link_target;
    *total_bytes += fact.bytes;
    files.push(fact);
    assert_inventory_budget(files.len(), *total_bytes)
}

fn walk_tool_tree(
    root: &Path,
    relative: &str,
    depth: usize,
    dependencies: &Map<String, Value>,
    files: &mut Vec<RuntimeFileFact>,
    total_bytes: &mut u64,
) -> Result<(), AppError> {
    if depth > 32 {
        return Err(pcr_err(
            "TOOL_LIMIT",
            "PCR tool directory nesting exceeds its budget.",
        ));
    }
    let directory = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    let dir_entries = fs::symlink_metadata(&directory)
        .ok()
        .filter(|m| m.is_dir())
        .and_then(|_| fs::read_dir(&directory).ok())
        .ok_or_else(|| pcr_err("TOOL_INVALID", "PCR tool root must be a directory."))?;
    let mut names = Vec::new();
    for entry in dir_entries.flatten() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    for name in names {
        let filename = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        let absolute = directory.join(&name);
        let meta = fs::symlink_metadata(&absolute).unwrap();
        if meta.file_type().is_symlink() {
            if !is_valid_bin_link_path(&filename) {
                return Err(pcr_err(
                    "TOOL_LINK",
                    "Only declared bundled dependency bin links are supported.",
                ));
            }
            let (target, link) = fs::canonicalize(&absolute)
                .ok()
                .zip(fs::read_link(&absolute).ok())
                .ok_or_else(|| {
                    pcr_err(
                        "TOOL_LINK",
                        "Bundled dependency bin links must stay inside the selected tool.",
                    )
                })?;
            let target = normalize_display_path(&target);
            let Some(target_relative) = relative_posix(root, &target) else {
                return Err(pcr_err(
                    "TOOL_LINK",
                    "Bundled dependency bin links must stay inside the selected tool.",
                ));
            };
            if link.is_absolute() {
                return Err(pcr_err(
                    "TOOL_LINK",
                    "Bundled dependency bin links must stay inside the selected tool.",
                ));
            }
            let mut admitted = false;
            for dep in dependencies.keys() {
                let dep_root = root.join("node_modules").join(dep);
                if let Ok(Value::Object(dep_meta)) =
                    read_tool_json(root, &format!("node_modules/{dep}/package.json"))
                {
                    let declared = match dep_meta.get("bin") {
                        Some(Value::String(s)) => Some(s.as_str()),
                        Some(Value::Object(m)) => m.get(&name).and_then(Value::as_str),
                        _ => None,
                    };
                    if let Some(d) = declared
                        && clean_lexical_path(&dep_root.join(d)) == target
                    {
                        admitted = true;
                        break;
                    }
                }
            }
            if !admitted {
                return Err(pcr_err(
                    "TOOL_LINK",
                    "Dependency bin link does not match bundled package metadata.",
                ));
            }
            record_inventory_file(
                files,
                total_bytes,
                &root.join(&target_relative),
                &filename,
                Some(link.to_string_lossy().into_owned()),
            )?;
        } else if meta.is_dir() {
            walk_tool_tree(root, &filename, depth + 1, dependencies, files, total_bytes)?;
        } else {
            record_inventory_file(files, total_bytes, &absolute, &filename, None)?;
        }
    }
    Ok(())
}

fn inspect_pcr_tool(
    selected_root: &str,
    home: &Path,
    mut capture: Option<&mut Vec<RuntimeFileFact>>,
) -> Result<ToolSelection, AppError> {
    let root = canonical_cache_root(selected_root, home)?;
    let manifest_val = read_tool_json(&root, "package.json")?;
    let manifest = require_object(&manifest_val)?;
    if manifest.get("name").and_then(Value::as_str) != Some("@tiangong-lca/pcr")
        || manifest.get("private") == Some(&Value::Bool(true))
        || manifest.get("type").and_then(Value::as_str) != Some("module")
    {
        return Err(pcr_err(
            "TOOL_INVALID",
            "Select an installed compiled @tiangong-lca/pcr package explicitly.",
        ));
    }
    let version = parse_stable_version(manifest.get("version"))?;
    let identity_val = read_tool_json(&root, "product-release.json")?;
    let identity = require_object(&identity_val)?;
    if compare_versions(&version, "0.4.1") == std::cmp::Ordering::Less {
        return Err(pcr_err(
            "TOOL_INCOMPATIBLE",
            "Task PCR consumption requires reader 0.4.1 or newer.",
        ));
    }
    let expected_tag = format!("v{version}");
    let source_commit = identity
        .get("sourceCommit")
        .and_then(Value::as_str)
        .filter(|s| is_lower_hex(s, 40));
    let source_fingerprint = identity
        .get("sourceFingerprint")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("sha256:") && is_lower_hex(&s[7..], 64));
    if parse_u64_exact(identity.get("schema")) != Some(1)
        || identity.get("version").and_then(Value::as_str) != Some(version.as_str())
        || identity.get("tag").and_then(Value::as_str) != Some(expected_tag.as_str())
        || source_commit.is_none()
        || source_fingerprint.is_none()
        || manifest.get("gitHead").and_then(Value::as_str) != source_commit
    {
        return Err(pcr_err(
            "TOOL_INVALID",
            "PCR installed package metadata must match its product identity.",
        ));
    }
    let source_commit = source_commit.unwrap().to_string();
    let source_fingerprint = source_fingerprint.unwrap().to_string();
    let bins = require_obj_field(manifest, "bin")?;
    let Some(entry) = bins
        .get("tiangong-pcr")
        .and_then(Value::as_str)
        .filter(|s| s.ends_with(".js") || s.ends_with(".mjs") || s.ends_with(".cjs"))
    else {
        return Err(pcr_err(
            "TOOL_INVALID",
            "PCR tool must declare a compiled Node entry.",
        ));
    };
    let _ = cache_path(&root, entry)?;
    let caps_path = root.join("reader-capabilities.json");
    let reader = if caps_path.exists() {
        let caps_val = read_tool_json(&root, "reader-capabilities.json")?;
        let caps = require_object(&caps_val)?;
        let formats_arr = caps.get("libraryFormats").and_then(Value::as_array);
        let mut formats = Vec::new();
        let mut format_set = BTreeSet::new();
        let mut formats_ok = false;
        if let Some(arr) = formats_arr
            && !arr.is_empty()
            && arr.len() <= 16
        {
            formats_ok = true;
            for item in arr {
                let Some(n) = parse_u64_exact(Some(item)).filter(|&n| n >= 1) else {
                    formats_ok = false;
                    break;
                };
                if !format_set.insert(n) {
                    formats_ok = false;
                    break;
                }
                formats.push(n);
            }
        }
        let contracts_arr = caps.get("projectionContracts").and_then(Value::as_array);
        let mut contracts = Vec::new();
        let mut contract_set = BTreeSet::new();
        let mut contracts_ok = false;
        if let Some(arr) = contracts_arr
            && !arr.is_empty()
            && arr.len() <= 16
        {
            contracts_ok = true;
            for item in arr {
                let Some(s) = item.as_str().filter(|s| is_positive_decimal_str(s)) else {
                    contracts_ok = false;
                    break;
                };
                if !contract_set.insert(s) {
                    contracts_ok = false;
                    break;
                }
                contracts.push(s.to_string());
            }
        }
        if sorted_keys_csv(caps) != "commandProtocol,kind,libraryFormats,projectionContracts,schema"
            || parse_u64_exact(caps.get("schema")) != Some(1)
            || caps.get("kind").and_then(Value::as_str) != Some("pcr-reader-capabilities")
            || !formats_ok
            || !contracts_ok
            || parse_u64_exact(caps.get("commandProtocol")) != Some(1)
        {
            return Err(pcr_err(
                "TOOL_INCOMPATIBLE",
                "Unsupported PCR reader capability contract.",
            ));
        }
        ReaderProfile {
            version,
            library_formats: formats,
            projection_contracts: contracts,
            command_protocol: 1,
        }
    } else {
        if version != "0.4.1"
            || source_commit != LEGACY_SOURCE
            || source_fingerprint != LEGACY_FINGERPRINT
        {
            return Err(pcr_err(
                "TOOL_INCOMPATIBLE",
                "PCR tool lacks declared reader capabilities and is not the audited legacy 0.4.1 reader.",
            ));
        }
        baseline_reader()
    };
    let dependencies = require_obj_field(manifest, "dependencies")?;
    for (name, expected) in dependencies {
        let Some(exp_ver) = expected.as_str() else {
            return Err(pcr_err("TOOL_INVALID", "Invalid bundled PCR dependency."));
        };
        if !is_valid_package_name(name) {
            return Err(pcr_err("TOOL_INVALID", "Invalid bundled PCR dependency."));
        }
        let dep_val = read_tool_json(&root, &format!("node_modules/{name}/package.json"))?;
        let dep_obj = require_object(&dep_val)?;
        if dep_obj.get("version").and_then(Value::as_str) != Some(exp_ver) {
            return Err(pcr_err(
                "TOOL_INVALID",
                "Installed PCR dependency differs from its frozen package version.",
            ));
        }
    }
    let mut files: Vec<RuntimeFileFact> = Vec::new();
    let mut total_bytes = 0u64;
    walk_tool_tree(&root, "", 0, dependencies, &mut files, &mut total_bytes)?;
    assert_declared_closure(&root, &files)?;
    if let Some(ref mut cap) = capture {
        for f in &files {
            if f.link_target.is_none() {
                cap.push(f.clone());
            }
        }
    }
    if !files.iter().any(|f| f.path == entry) {
        return Err(pcr_err(
            "TOOL_INVALID",
            "Declared PCR entry is missing from the package inventory.",
        ));
    }
    let content_json = serde_json::to_string(&files).unwrap();
    Ok(ToolSelection {
        schema: PCR_TOOL_LOCK_SCHEMA,
        root: root.to_string_lossy().into_owned(),
        entry: entry.to_string(),
        reader,
        content_sha256: sha256_hex(content_json.as_bytes()),
        source_commit,
        source_fingerprint,
    })
}

fn selected_pcr_tool_with_capture(
    task_dir: &str,
    explicit_root: Option<&str>,
    home: &Path,
    capture: Option<&mut Vec<RuntimeFileFact>>,
) -> Result<Option<ToolSelection>, AppError> {
    let task = canonical_cache_root(task_dir, home)?;
    let lock = task.join(TOOL_LOCK);
    if !lock.exists() {
        return match explicit_root {
            Some(r) => Ok(Some(inspect_pcr_tool(r, home, capture)?)),
            None => Ok(None),
        };
    }
    let stored_val = read_tool_json(&task, TOOL_LOCK)?;
    let stored = require_object(&stored_val)?;
    let Some(stored_root) = stored.get("root").and_then(Value::as_str) else {
        return Err(pcr_err(
            "TOOL_INVALID",
            "Invalid retained PCR tool selection.",
        ));
    };
    let current = inspect_pcr_tool(stored_root, home, capture)?;
    let current_val = serde_json::to_value(&current).unwrap();
    let explicit_conflict = match explicit_root {
        Some(r) => canonical_cache_root(r, home)?.to_string_lossy() != current.root,
        None => false,
    };
    if stored_val != current_val || explicit_conflict {
        return Err(pcr_err(
            "TOOL_CHANGED",
            "The immutable task PCR tool selection changed.",
        ));
    }
    Ok(Some(current))
}

fn selected_pcr_tool(
    task_dir: &str,
    explicit_root: Option<&str>,
    home: &Path,
) -> Result<Option<ToolSelection>, AppError> {
    selected_pcr_tool_with_capture(task_dir, explicit_root, home, None)
}

fn bind_pcr_tool(
    options: &SnapshotOptions<'_>,
    selected: &ToolSelection,
    env: &BTreeMap<String, String>,
    platform: &str,
) -> Result<(), AppError> {
    let home = resolve_home_dir(env);
    let snapshot = inspect_pcr_snapshot(options, env, platform)?;
    let Some(ref pin) = snapshot.pin else {
        return Err(pcr_err(
            "TOOL_INCOMPATIBLE",
            "Selected PCR reader cannot consume the task snapshot.",
        ));
    };
    if !compatible_reader(&pin.compatibility, &selected.reader) {
        return Err(pcr_err(
            "TOOL_INCOMPATIBLE",
            "Selected PCR reader cannot consume the task snapshot.",
        ));
    }
    let current = inspect_pcr_tool(&selected.root, &home, None)?;
    if &current != selected {
        return Err(pcr_err(
            "TOOL_CHANGED",
            "PCR tool changed during preparation.",
        ));
    }
    let task = snapshot.lock_file.parent().unwrap();
    let payload = format!("{}\n", serde_json::to_string(selected).unwrap());
    write_once(task, TOOL_LOCK, payload.as_bytes())
}

fn pcr_integrity_verified(
    options: &SnapshotOptions<'_>,
    tool: &ToolSelection,
    env: &BTreeMap<String, String>,
    platform: &str,
) -> Result<bool, AppError> {
    let home = resolve_home_dir(env);
    let task = canonical_cache_root(options.task_dir, &home)?;
    if !task.join(VERIFY_FILE).exists() {
        return Ok(false);
    }
    let snapshot = inspect_pcr_snapshot(options, env, platform)?;
    let pin_json = serde_json::to_string(&snapshot.pin).unwrap();
    let expected = VerificationReceipt {
        schema: PCR_VERIFY_SCHEMA,
        snapshot_pin_sha256: sha256_hex(pin_json.as_bytes()),
        tool_content_sha256: tool.content_sha256.clone(),
    };
    let observed = read_tool_json(&task, VERIFY_FILE)?;
    if observed != serde_json::to_value(&expected).unwrap() {
        return Err(pcr_err(
            "INTEGRITY",
            "PCR library verification receipt differs from the task and reader bytes.",
        ));
    }
    Ok(true)
}

fn is_disallowed_exec_arg(arg: &str) -> bool {
    arg.len() > 16_384
        || arg.contains('\0')
        || arg == "--"
        || matches!(arg, "--root" | "--library" | "--library-sha256")
        || arg.starts_with("--root=")
        || arg.starts_with("--library=")
        || arg.starts_with("--library-sha256=")
}

struct BoundDispatch<'a> {
    tool_root: &'a Path,
    task: &'a Path,
    bound_paths: &'a [PathBuf],
    closure: &'a [RuntimeFileFact],
    argv: &'a [String],
    executable: &'a str,
    child_env: &'a BTreeMap<String, String>,
}

fn dispatch_verified_pcr(
    dispatch: &BoundDispatch<'_>,
    runner: &dyn PcrProcessRunner,
) -> Result<CliResult, AppError> {
    let all_bound_ok = dispatch
        .bound_paths
        .iter()
        .all(|p| hash_runtime_file(p, &p.to_string_lossy()).is_ok())
        && dispatch.closure.iter().all(|item| {
            cache_path(dispatch.tool_root, &item.path)
                .and_then(|p| hash_runtime_file(&p, &item.path))
                .is_ok_and(|obs| obs == *item)
        });
    if !all_bound_ok {
        return Err(pcr_err(
            "TOOL_CHANGED",
            "PCR reader closure changed before command binding.",
        ));
    }
    let output = runner.run(
        dispatch.executable,
        dispatch.argv,
        dispatch.task,
        dispatch.child_env,
    );
    let Some(code) = output.status.filter(|_| !output.failed) else {
        return Err(pcr_err("EXECUTION", "PCR tool did not complete normally."));
    };
    Ok(CliResult {
        exit_code: u8::try_from(code).unwrap_or(1),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn build_child_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, val) in env {
        let upper = key.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "USERPROFILE"
                | "SYSTEMROOT"
                | "WINDIR"
                | "TEMP"
                | "TMP"
                | "TMPDIR"
                | "LANG"
                | "LC_ALL"
        ) {
            out.insert(key.clone(), val.clone());
        }
    }
    out
}

fn run_pinned_pcr(
    options: &SnapshotOptions<'_>,
    args: &[String],
    env: &BTreeMap<String, String>,
    platform: &str,
    runner: &dyn PcrProcessRunner,
    verify_mode: bool,
) -> Result<CliResult, AppError> {
    if args.is_empty() || args.len() > 256 || args.iter().any(|a| is_disallowed_exec_arg(a)) {
        return Err(pcr_err(
            "ARGUMENT",
            "PCR execution requires bounded arguments without source-selector overrides.",
        ));
    }
    let home = resolve_home_dir(env);
    let mut closure: Vec<RuntimeFileFact> = Vec::new();
    let Some(tool) =
        selected_pcr_tool_with_capture(options.task_dir, None, &home, Some(&mut closure))?
    else {
        return Err(pcr_err(
            "TOOL_REQUIRED",
            "Prepare the task with an explicit --tool-root before PCR execution.",
        ));
    };
    let snapshot = inspect_pcr_snapshot(options, env, platform)?;
    let (Some(ref pin), Some(ref library)) = (snapshot.pin, snapshot.library) else {
        return Err(pcr_err(
            "TOOL_INCOMPATIBLE",
            "PCR execution requires a compatible pinned snapshot.",
        ));
    };
    if !compatible_reader(&pin.compatibility, &tool.reader) {
        return Err(pcr_err(
            "TOOL_INCOMPATIBLE",
            "PCR execution requires a compatible pinned snapshot.",
        ));
    }
    if !verify_mode && !pcr_integrity_verified(options, &tool, env, platform)? {
        return Err(pcr_err(
            "NOT_VERIFIED",
            "Run pcr snapshot ensure to verify the retained task library before consuming it.",
        ));
    }
    let task = snapshot.lock_file.parent().unwrap();
    let tool_root = PathBuf::from(&tool.root);
    let entry = tool_root.join(&tool.entry);
    let mut bound_paths = vec![
        library.clone(),
        PathBuf::from(format!("{}.json", library.display())),
        snapshot.lock_file.clone(),
        task.join(TOOL_LOCK),
    ];
    if !verify_mode {
        bound_paths.push(task.join(VERIFY_FILE));
    }
    let local_only = matches!(args[0].as_str(), "inspect" | "calculate");
    let mut argv = vec![entry.to_string_lossy().into_owned()];
    argv.extend(args.iter().cloned());
    if !local_only {
        argv.push("--library".to_string());
        argv.push(library.to_string_lossy().into_owned());
        argv.push("--library-sha256".to_string());
        argv.push(format!("sha256:{}", pin.database.sha256));
    }
    let executable = env
        .get("TIANGONG_LCA_NODE_BIN")
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("node");
    let child_env = build_child_env(env);
    dispatch_verified_pcr(
        &BoundDispatch {
            tool_root: &tool_root,
            task,
            bound_paths: &bound_paths,
            closure: &closure,
            argv: &argv,
            executable,
            child_env: &child_env,
        },
        runner,
    )
}

fn verify_pinned_pcr_integrity(
    options: &SnapshotOptions<'_>,
    tool: &ToolSelection,
    env: &BTreeMap<String, String>,
    platform: &str,
    runner: &dyn PcrProcessRunner,
) -> Result<(), AppError> {
    let snapshot = inspect_pcr_snapshot(options, env, platform)?;
    let verify_args = vec![
        "library".to_string(),
        "verify".to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    let result = run_pinned_pcr(options, &verify_args, env, platform, runner, true)?;
    if result.exit_code != 0 {
        return Err(pcr_err(
            "LIBRARY_INVALID",
            "The selected PCR reader rejected snapshot integrity.",
        ));
    }
    let observed_val = parse_json_bytes(result.stdout.as_bytes())?;
    let observed = require_object(&observed_val)?;
    let identity = require_obj_field(observed, "snapshot")?;
    let pin = snapshot.pin.as_ref().unwrap();
    if observed.get("verified") != Some(&Value::Bool(true))
        || observed.get("tool_version").and_then(Value::as_str)
            != Some(tool.reader.version.as_str())
        || identity.get("content_version").and_then(Value::as_str) != Some(pin.version.as_str())
        || identity.get("source_commit").and_then(Value::as_str) != Some(pin.source_commit.as_str())
        || observed.get("sha256").and_then(Value::as_str)
            != Some(format!("sha256:{}", pin.database.sha256).as_str())
    {
        return Err(pcr_err(
            "LIBRARY_INVALID",
            "PCR library verification did not bind the task snapshot and selected reader.",
        ));
    }
    let task = snapshot.lock_file.parent().unwrap();
    let pin_json = serde_json::to_string(&snapshot.pin).unwrap();
    let receipt = VerificationReceipt {
        schema: PCR_VERIFY_SCHEMA,
        snapshot_pin_sha256: sha256_hex(pin_json.as_bytes()),
        tool_content_sha256: tool.content_sha256.clone(),
    };
    let payload = format!("{}\n", serde_json::to_string(&receipt).unwrap());
    write_once(task, VERIFY_FILE, payload.as_bytes())
}

// --- CLI command flag parsing & dispatch (mirrors src/commands/pcr.ts) ---

struct PcrFlags {
    task_dir: Option<String>,
    cache_dir: Option<String>,
    version: Option<String>,
    library: Option<String>,
    library_sha256: Option<String>,
    tool_root: Option<String>,
    offline: bool,
    json: bool,
}

fn parse_pcr_flags(args: &[String]) -> Result<PcrFlags, AppError> {
    let mut flags = PcrFlags {
        task_dir: None,
        cache_dir: None,
        version: None,
        library: None,
        library_sha256: None,
        tool_root: None,
        offline: false,
        json: false,
    };
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--offline" {
            flags.offline = true;
            i += 1;
            continue;
        }
        if arg == "--json" {
            flags.json = true;
            i += 1;
            continue;
        }
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(pcr_err(
                "ARGUMENT",
                "PCR commands accept only their declared flags.",
            ));
        };
        let (name, inline) = match rest.split_once('=') {
            Some((k, v)) => (k, Some(v.to_string())),
            None => (rest, None),
        };
        let slot = match name {
            "task-dir" => &mut flags.task_dir,
            "cache-dir" => &mut flags.cache_dir,
            "version" => &mut flags.version,
            "library" => &mut flags.library,
            "library-sha256" => &mut flags.library_sha256,
            "tool-root" => &mut flags.tool_root,
            _ => {
                return Err(pcr_err(
                    "ARGUMENT",
                    "PCR commands accept only their declared flags.",
                ));
            }
        };
        let val = match inline {
            Some(v) => v,
            None => {
                i += 1;
                let Some(next) = args.get(i) else {
                    return Err(pcr_err(
                        "ARGUMENT",
                        "PCR commands accept only their declared flags.",
                    ));
                };
                next.clone()
            }
        };
        *slot = Some(val);
        i += 1;
    }
    Ok(flags)
}

pub struct PcrCommandContext<'a> {
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub emit_json_stdout: bool,
    pub platform: &'a str,
    pub http_transport: &'a dyn HttpTransport,
    pub process_runner: &'a dyn PcrProcessRunner,
}

fn run_pcr_inner(args: &[String], ctx: &PcrCommandContext<'_>) -> Result<CliResult, AppError> {
    let subcommand = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let rest = if subcommand.is_some() {
        &args[1..]
    } else {
        args
    };
    let sep_idx = rest.iter().position(|a| a == "--");
    let wrapper_args = match sep_idx {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if subcommand.is_none() || wrapper_args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(CliResult {
            exit_code: 0,
            stdout: PCR_HELP.to_string(),
            stderr: String::new(),
        });
    }
    let sub = subcommand.unwrap();
    let is_exec = sub == "exec";
    let operation = if is_exec {
        Some("exec")
    } else {
        rest.first().map(String::as_str)
    };
    if (!is_exec && sub != "snapshot") || !matches!(operation, Some("ensure" | "status" | "exec")) {
        return Err(pcr_err("ARGUMENT", "Unknown PCR operation."));
    }
    let input = if is_exec { rest } else { &rest[1..] };
    let separator = input.iter().position(|a| a == "--");
    if is_exec && separator.is_none() {
        return Err(pcr_err("ARGUMENT", "Use -- before PCR tool arguments."));
    }
    let flag_slice = match separator {
        Some(idx) => &input[..idx],
        None => input,
    };
    let flags = parse_pcr_flags(flag_slice)?;
    let Some(task_dir) = flags.task_dir.as_deref().filter(|s| !s.is_empty()) else {
        return Err(pcr_err("ARGUMENT", "PCR operations require --task-dir."));
    };
    if separator.is_some() && !is_exec {
        return Err(pcr_err(
            "ARGUMENT",
            "Snapshot operations accept no trailing arguments.",
        ));
    }
    let effective_offline = flags.offline || ctx.offline;
    if is_exec
        && (flags.version.is_some()
            || flags.library.is_some()
            || flags.library_sha256.is_some()
            || flags.tool_root.is_some()
            || effective_offline
            || flags.json)
    {
        return Err(pcr_err(
            "ARGUMENT",
            "PCR exec accepts task/cache selection only.",
        ));
    }
    let mut options = SnapshotOptions {
        task_dir,
        cache_dir: flags.cache_dir.as_deref(),
        version: flags.version.as_deref(),
        library: flags.library.as_deref(),
        library_sha256: flags.library_sha256.as_deref(),
        offline_flag: effective_offline,
        reader: None,
    };
    if is_exec {
        let child_args = &input[separator.unwrap() + 1..];
        return run_pinned_pcr(
            &options,
            child_args,
            ctx.env,
            ctx.platform,
            ctx.process_runner,
            false,
        );
    }
    let home = resolve_home_dir(ctx.env);
    let tool = selected_pcr_tool(options.task_dir, flags.tool_root.as_deref(), &home)?;
    if let Some(ref t) = tool {
        options.reader = Some(t.reader.clone());
    }
    let snapshot = if operation == Some("ensure") {
        ensure_pcr_snapshot(
            &options,
            ctx.env,
            ctx.platform,
            ctx.offline,
            ctx.http_transport,
        )?
    } else {
        inspect_pcr_snapshot(&options, ctx.env, ctx.platform)?
    };
    if operation == Some("ensure")
        && let Some(ref t) = tool
    {
        bind_pcr_tool(&options, t, ctx.env, ctx.platform)?;
        if !pcr_integrity_verified(&options, t, ctx.env, ctx.platform)? {
            verify_pinned_pcr_integrity(&options, t, ctx.env, ctx.platform, ctx.process_runner)?;
        }
    }
    let task_usable = snapshot.status == "snapshot-ready"
        && tool.is_some()
        && snapshot
            .lock_file
            .parent()
            .unwrap()
            .join(TOOL_LOCK)
            .exists()
        && pcr_integrity_verified(&options, tool.as_ref().unwrap(), ctx.env, ctx.platform)?;
    let exit_code = if snapshot.status == "missing" { 2 } else { 0 };
    let version_label = snapshot
        .pin
        .as_ref()
        .map(|p| p.version.as_str())
        .unwrap_or("not selected");
    let status_label = if task_usable {
        "task-ready"
    } else {
        snapshot.status
    };
    let lock_file_str = snapshot.lock_file.to_string_lossy().into_owned();
    let stdout = if flags.json {
        let output = SnapshotCommandOutput {
            schema: PCR_STATUS_SCHEMA,
            status: snapshot.status,
            pin: snapshot.pin,
            library: snapshot.library.map(|p| p.to_string_lossy().into_owned()),
            lock_file: lock_file_str,
            network: snapshot.network,
            task_usable,
            tool,
        };
        format!("{}\n", serde_json::to_string(&output).unwrap())
    } else {
        format!("PCR {version_label} ({status_label})\n{lock_file_str}\n")
    };
    Ok(CliResult {
        exit_code,
        stdout,
        stderr: String::new(),
    })
}

pub fn run_pcr_command(args: &[String], ctx: &PcrCommandContext<'_>) -> CliResult {
    match run_pcr_inner(args, ctx) {
        Ok(res) => res,
        Err(err) => cli_failure(
            &err.code,
            err.message,
            err.exit_code.unwrap_or(2),
            ctx.emit_json_stdout,
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::RawHttpResponse;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    type HttpFn = Box<
        dyn Fn(
            &str,
            &str,
            &[(String, String)],
            Option<&[u8]>,
            HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError>,
    >;
    struct FnHttp(HttpFn);

    impl HttpTransport for FnHttp {
        fn request_raw(
            &self,
            method: &str,
            url: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
            options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            (self.0)(method, url, headers, body, options)
        }
    }

    type RunnerFn =
        Box<dyn Fn(&str, &[String], &Path, &BTreeMap<String, String>) -> PcrProcessOutput>;
    struct FnRunner(RunnerFn);

    impl PcrProcessRunner for FnRunner {
        fn run(
            &self,
            executable: &str,
            argv: &[String],
            cwd: &Path,
            env: &BTreeMap<String, String>,
        ) -> PcrProcessOutput {
            (self.0)(executable, argv, cwd, env)
        }
    }

    fn s_args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    fn mk_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-pcr-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    struct Fixture {
        base: PathBuf,
        task: PathBuf,
        cache: PathBuf,
        local: PathBuf,
        tool: PathBuf,
        database: Vec<u8>,
        sidecar: Value,
        sidecar_bytes: Vec<u8>,
        release: Value,
        manifest: Value,
        lib_path: PathBuf,
        lib_sha: String,
    }

    fn make_fixture(label: &str) -> Fixture {
        let base = mk_dir(label);
        let task = base.join("task");
        let cache = base.join("cache");
        let local = base.join("local");
        let tool = base.join("tool");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&tool).unwrap();
        let database = b"Test snapshot transport bytes.".to_vec();
        let db_sha = sha256_hex(&database);
        let sidecar = json!({
            "kind": "tiangong-pcr-library",
            "format_version": 1,
            "snapshot": {
                "available_languages": ["en-US"],
                "content_version": "0.4.1",
                "source_commit": LEGACY_SOURCE,
                "source_sha256": format!("sha256:{}", "1".repeat(64)),
            },
            "bytes": database.len(),
            "sha256": format!("sha256:{db_sha}"),
            "index_sha256": {
                "records": format!("sha256:{}", "2".repeat(64)),
                "aliases": format!("sha256:{}", "2".repeat(64)),
                "coverage": format!("sha256:{}", "2".repeat(64)),
                "files": format!("sha256:{}", "2".repeat(64)),
            }
        });
        let sidecar_bytes = serde_json::to_vec(&sidecar).unwrap();
        let lib_path = local.join("library.sqlite");
        fs::write(&lib_path, &database).unwrap();
        fs::write(local.join("library.sqlite.json"), &sidecar_bytes).unwrap();
        let release = json!({
            "schema": 1,
            "kind": "pcr-product-release",
            "identity": {
                "schema": 1,
                "version": "0.4.1",
                "tag": "v0.4.1",
                "sourceCommit": LEGACY_SOURCE,
                "sourceFingerprint": LEGACY_FINGERPRINT,
            },
            "artifacts": [
                { "filename": "library.sqlite", "bytes": database.len(), "sha256": db_sha },
                { "filename": "library.sqlite.json", "bytes": sidecar_bytes.len(), "sha256": sha256_hex(&sidecar_bytes) },
            ]
        });
        let manifest = json!({
            "name": "@tiangong-lca/pcr",
            "version": "0.4.1",
            "type": "module",
            "gitHead": LEGACY_SOURCE,
            "bin": { "tiangong-pcr": "entry.js" },
            "dependencies": {},
        });
        fs::write(
            tool.join("package.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            tool.join("product-release.json"),
            serde_json::to_string(&release["identity"]).unwrap(),
        )
        .unwrap();
        fs::write(
            tool.join("entry.js"),
            r#"import fs from "node:fs"; const args=process.argv.slice(2); console.log(JSON.stringify(args[0]==="library"&&args[1]==="verify"?{tool_version:"0.4.1",...JSON.parse(fs.readFileSync(args[args.indexOf("--library")+1]+".json","utf8")),verified:true}:args));"#,
        )
        .unwrap();
        Fixture {
            base,
            task,
            cache,
            local,
            tool,
            database,
            sidecar,
            sidecar_bytes,
            release,
            manifest,
            lib_path,
            lib_sha: format!("sha256:{db_sha}"),
        }
    }

    fn ok_resp(body: Vec<u8>) -> Result<RawHttpResponse, AppError> {
        Ok(RawHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body,
        })
    }

    #[test]
    fn pcr_contracts_urls_storage_and_release_discovery_cover_all_branches() {
        let f = make_fixture("contracts");
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let home = f.base.join("home");
        fs::create_dir_all(&home).unwrap();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.remove("XDG_CACHE_HOME");
        env.remove("LOCALAPPDATA");
        assert!(
            default_pcr_cache(&env, "macos")
                .ends_with("Library/Caches/tiangong-lca/pcr-snapshots/v1")
        );
        assert!(
            default_pcr_cache(&env, "windows")
                .ends_with("AppData/Local/tiangong-lca/pcr-snapshots/v1")
        );
        assert!(default_pcr_cache(&env, "linux").ends_with(".cache/tiangong-lca/pcr-snapshots/v1"));
        env.insert(
            "LOCALAPPDATA".to_string(),
            f.base.to_string_lossy().into_owned(),
        );
        env.insert(
            "XDG_CACHE_HOME".to_string(),
            f.base.to_string_lossy().into_owned(),
        );
        assert!(default_pcr_cache(&env, "windows").starts_with(&f.base));
        assert!(default_pcr_cache(&env, "linux").starts_with(&f.base));
        let mut env_userprof = BTreeMap::new();
        env_userprof.insert(
            "USERPROFILE".to_string(),
            home.to_string_lossy().into_owned(),
        );
        assert_eq!(resolve_home_dir(&env_userprof), home);
        let _ = resolve_home_dir(&BTreeMap::new());

        // Strict contract validators
        assert!(require_object(&json!(1)).is_err());
        assert!(parse_sha(None).is_err());
        assert!(parse_sha(Some(&json!("BAD"))).is_err());
        assert!(parse_prefixed_sha(None).is_err());
        assert!(parse_prefixed_sha(Some(&json!("bad"))).is_err());
        assert!(parse_u64_exact(Some(&json!(u64::MAX))).is_none());
        assert!(parse_stable_version(None).is_err());
        for bad_v in [
            "1.2",
            "01.2.3",
            "999999999999999999999.1.1",
            "9007199254740992.0.0",
        ] {
            assert!(parse_stable_version(Some(&json!(bad_v))).is_err());
        }
        assert!(parse_proof(None, 10).is_err());
        assert!(parse_proof(Some(&json!({"bytes": 0, "sha256": "a".repeat(64)})), 10).is_err());
        assert!(parse_json_bytes(&[0xff]).is_err());
        assert!(parse_json_bytes(b"{").is_err());
        assert!(parse_compatibility(None).is_err());
        for bad_c in [
            json!({"schema": 2, "libraryFormat": 1, "projectionContracts": ["1"], "minimumReaderVersion": "0.4.1", "commandProtocol": 1}),
            json!({"schema": 1, "libraryFormat": 1, "projectionContracts": ["x"], "minimumReaderVersion": "0.4.1", "commandProtocol": 1}),
            json!({"schema": 1, "libraryFormat": 1, "projectionContracts": ["1", "1"], "minimumReaderVersion": "0.4.1", "commandProtocol": 1}),
        ] {
            assert!(parse_compatibility(Some(&bad_c)).is_err());
        }
        assert!(parse_pin(&json!({"schema": "bad"})).is_err());
        let good_pin = json!({
            "schema": PCR_PIN_SCHEMA,
            "version": "0.4.1",
            "source_commit": LEGACY_SOURCE,
            "source_sha256": format!("sha256:{}", "1".repeat(64)),
            "format_version": 1,
            "database": { "bytes": 1, "sha256": "a".repeat(64) },
            "sidecar": { "bytes": 1, "sha256": "b".repeat(64) },
            "release": null,
            "selection": "explicit-library",
            "compatibility": {
                "schema": 1,
                "libraryFormat": 1,
                "projectionContracts": ["1"],
                "minimumReaderVersion": "0.4.1",
                "commandProtocol": 1
            }
        });
        assert!(parse_pin(&good_pin).is_ok());
        let mut bad_pin_commit = good_pin.clone();
        bad_pin_commit["source_commit"] = json!("short");
        assert!(parse_pin(&bad_pin_commit).is_err());
        let mut bad_pin_rel = good_pin.clone();
        bad_pin_rel["release"] = json!({"url": "https://evil", "sha256": "a".repeat(64), "source_fingerprint": format!("sha256:{}", "1".repeat(64))});
        assert!(parse_pin(&bad_pin_rel).is_err());

        // snapshotIdentity rejections
        assert!(parse_snapshot_identity(&json!({"kind": "bad", "snapshot": {}})).is_err());
        assert!(
            parse_snapshot_identity(
                &json!({"kind": "tiangong-pcr-library", "format_version": 2, "snapshot": {}})
            )
            .is_err()
        );
        assert!(parse_snapshot_identity(&json!({"kind": "tiangong-pcr-library", "format_version": 1, "snapshot": {"available_languages": ["zh-CN"]}})).is_err());
        assert!(parse_snapshot_identity(&json!({"kind": "tiangong-pcr-library", "format_version": 1, "snapshot": {"available_languages": ["en-US"], "source_commit": "bad"}})).is_err());
        assert!(parse_snapshot_identity(&json!({"kind": "tiangong-pcr-library", "format_version": 1, "snapshot": {"available_languages": ["en-US"], "source_commit": LEGACY_SOURCE}})).is_err());

        // distribution_url rejections & passes
        for bad_u in [
            "",
            "https://github.com/\x01",
            "not-a-url",
            "http://github.com/a/b/releases/download/v1/f",
            "https://u@github.com/a/b/releases/download/v1/f",
            "https://github.com:8443/a/b/releases/download/v1/f",
            "https://evil.example/a",
            "https://github.com/a/b/releases/download/latest/f",
            "https://github.com/a/b/releases/download/v1/f?x=1",
            "https://github.com/a/b/blob/v1/f",
        ] {
            assert!(distribution_url(bad_u, false).is_err(), "bad_u={bad_u}");
        }
        assert!(
            distribution_url("https://release-assets.githubusercontent.com/x?sig=1", true).is_ok()
        );

        // Date validation
        for ok_d in [
            "2026-10-01",
            "2026-10-01T00:00:00Z",
            "2026-10-01T12:30:45.123+08:00",
        ] {
            assert!(is_valid_published_at(ok_d), "ok_d={ok_d}");
        }
        for bad_d in [
            "short",
            "2026-1-01",
            "xxxx-01-01",
            "2026-xx-01",
            "2026-01-xx",
            "1969-01-01",
            "2026-13-01",
            "2026-10-01X00:00:00Z",
            "2026-10-01T12:00",
            "2026-10-01T12-00-00Z",
            "2026-10-01Txx:00:00Z",
            "2026-10-01T25:00:00Z",
            "2026-10-01T12:00:00.Z",
            "2026-10-01T12:00:00BAD",
        ] {
            assert!(!is_valid_published_at(bad_d), "bad_d={bad_d}");
        }

        // Canonical root & cache_path & write_once & hash_runtime_file edges
        assert!(canonical_cache_root("relative", &home).is_err());
        assert!(canonical_cache_root("/", &home).is_err());
        assert!(canonical_cache_root(&home.to_string_lossy(), &home).is_err());
        let reg_file = f.base.join("reg");
        fs::write(&reg_file, b"x").unwrap();
        assert!(canonical_cache_root(&reg_file.join("child").to_string_lossy(), &home).is_err());
        assert_eq!(
            clean_lexical_path(Path::new("/a/./b/../c")),
            PathBuf::from("/a/c")
        );
        assert!(cache_path(&f.base, "").is_err());
        assert!(cache_path(&f.base, "../x").is_err());
        assert!(cache_path(&f.base, "a\\b").is_err());
        assert!(cache_path(&f.base, "reg/child").is_err());
        assert!(cache_path(&f.base, "bad\0seg").is_err());
        write_once(&f.base, "once.txt", b"hello").unwrap();
        write_once(&f.base, "once.txt", b"hello").unwrap();
        assert!(write_once(&f.base, "once.txt", b"diff").is_err());
        assert!(write_once(&f.base, "reg/sub.txt", b"x").is_err());
        assert!(hash_runtime_file(&f.base.join("missing"), "m").is_err());
        assert!(hash_runtime_file(&f.base, "dir").is_err());
        assert!(assert_inventory_budget(INVENTORY_MAX_FILES + 1, 0).is_err());

        // Release discovery, redirects, errors, historical 0.3.1, and downloads
        let mode = Arc::new(Mutex::new("ok".to_string()));
        let mode_c = mode.clone();
        let rel_c = f.release.clone();
        let side_c = f.sidecar_bytes.clone();
        let db_c = f.database.clone();
        let hop_count = Arc::new(Mutex::new(0usize));
        let hop_c = hop_count.clone();
        let http = FnHttp(Box::new(move |_, url, _, _, _| {
            let m = mode_c.lock().unwrap().clone();
            if m == "too_large" {
                return Err(AppError::cli("REMOTE_RESPONSE_TOO_LARGE", "big", 1));
            }
            if m == "net_err" {
                return Err(AppError::cli("NET", "boom", 1));
            }
            if m == "http_503" {
                return Ok(RawHttpResponse {
                    status: 503,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                });
            }
            if m == "http_404" {
                return Ok(RawHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                });
            }
            if m == "oversize_body" {
                return ok_resp(vec![b'x'; PCR_METADATA_LIMIT + 1]);
            }
            if m == "redir_no_loc" {
                return Ok(RawHttpResponse {
                    status: 302,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                });
            }
            if m == "redir_loop" {
                return Ok(RawHttpResponse {
                    status: 302,
                    headers: BTreeMap::from([(
                        "location".to_string(),
                        "https://release-assets.githubusercontent.com/file".to_string(),
                    )]),
                    body: Vec::new(),
                });
            }
            if m == "redir_bad_url" {
                return Ok(RawHttpResponse {
                    status: 302,
                    headers: BTreeMap::from([("location".to_string(), "http://[::1".to_string())]),
                    body: Vec::new(),
                });
            }
            if m == "redir_once" {
                let mut c = hop_c.lock().unwrap();
                if *c == 0 {
                    *c += 1;
                    return Ok(RawHttpResponse {
                        status: 302,
                        headers: BTreeMap::from([(
                            "location".to_string(),
                            "https://release-assets.githubusercontent.com/file?sig=1".to_string(),
                        )]),
                        body: Vec::new(),
                    });
                }
                return ok_resp(db_c.clone());
            }
            if m == "cl_bad" {
                return Ok(RawHttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-length".to_string(), "9999".to_string())]),
                    body: db_c.clone(),
                });
            }
            if m == "dl_bigger" {
                let mut big = db_c.clone();
                big.push(b'!');
                return ok_resp(big);
            }
            if m == "dl_corrupt" {
                return ok_resp(vec![b'Z'; db_c.len()]);
            }
            if m == "list_non_array" {
                return ok_resp(b"{}".to_vec());
            }
            if m == "list_100" {
                let arr: Vec<Value> = (0..100).map(|_| json!({"draft": true})).collect();
                return ok_resp(serde_json::to_vec(&arr).unwrap());
            }
            if m == "list_mixed" {
                let arr = json!([
                    {"draft": true},
                    {"draft": false, "prerelease": true},
                    {"draft": false, "prerelease": false, "published_at": null},
                    {"draft": false, "prerelease": false, "published_at": "bad", "tag_name": "v1.0.0"},
                    {"draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": 1},
                    {"draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "1.0.0"},
                    {"draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v1.0.0-next"},
                    {"draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v0.5.0"},
                    {"draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v0.4.1"},
                ]);
                return ok_resp(serde_json::to_vec(&arr).unwrap());
            }
            if url.starts_with(PCR_API_URL) {
                if url.contains("/tags/") {
                    if m == "unpublished" {
                        return ok_resp(serde_json::to_vec(&json!({"draft": true})).unwrap());
                    }
                    let ver = url.rsplit("/v").next().unwrap();
                    return ok_resp(
                        serde_json::to_vec(&json!({
                            "draft": false,
                            "prerelease": false,
                            "published_at": "2026-10-01T00:00:00Z",
                            "tag_name": format!("v{ver}"),
                        }))
                        .unwrap(),
                    );
                }
                return ok_resp(
                    serde_json::to_vec(&json!([{
                        "draft": false,
                        "prerelease": false,
                        "published_at": "2026-10-01T00:00:00Z",
                        "tag_name": "v0.4.1",
                    }]))
                    .unwrap(),
                );
            }
            if url.ends_with("/release.json") {
                if m == "rel_schema2" {
                    let mut r = rel_c.clone();
                    r["schema"] = json!(2);
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_bad_id" {
                    let mut r = rel_c.clone();
                    r["identity"]["version"] = json!("9.9.9");
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_bad_compat_schema" {
                    let mut r = rel_c.clone();
                    r["compatibility"] = json!({"schema": 0});
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_compat_schema2" {
                    let mut r = rel_c.clone();
                    r["compatibility"] = json!({"schema": 2});
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_incompat" {
                    let mut r = rel_c.clone();
                    r["compatibility"] = json!({
                        "schema": 1,
                        "libraryFormat": 2,
                        "projectionContracts": ["1"],
                        "minimumReaderVersion": "0.4.1",
                        "commandProtocol": 1,
                    });
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_untrusted_legacy" {
                    let mut r = rel_c.clone();
                    r["identity"]["sourceFingerprint"] =
                        json!(format!("sha256:{}", "0".repeat(64)));
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_no_arts" {
                    let mut r = rel_c.clone();
                    r["artifacts"] = json!(null);
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                if m == "rel_dup_arts" {
                    let mut r = rel_c.clone();
                    r["artifacts"] = json!([]);
                    return ok_resp(serde_json::to_vec(&r).unwrap());
                }
                return ok_resp(serde_json::to_vec(&rel_c).unwrap());
            }
            if url.ends_with("/library.sqlite.json") {
                if m == "sidecar_tamper" {
                    return ok_resp(b"{}".to_vec());
                }
                return ok_resp(side_c.clone());
            }
            ok_resp(db_c.clone())
        }));

        *mode.lock().unwrap() = "ok".to_string();
        assert_eq!(
            select_published_snapshot(&http, false, Some("0.4.1"), &baseline_reader())
                .unwrap()
                .pin
                .version,
            "0.4.1"
        );
        let dl_ok = f.base.join("dl-ok.sqlite");
        let proof_tmp = FileProof {
            bytes: f.database.len() as u64,
            sha256: sha256_hex(&f.database),
        };
        download_runtime_archive(
            &release_url("0.4.1", "library.sqlite"),
            &proof_tmp,
            &dl_ok,
            &http,
            false,
        )
        .unwrap();

        // metadata_bytes error branches
        assert!(metadata_bytes(PCR_API_URL, &http, true).is_err());
        for m in [
            "too_large",
            "net_err",
            "http_503",
            "oversize_body",
            "redir_no_loc",
            "redir_loop",
            "redir_bad_url",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert!(
                metadata_bytes(&release_url("0.4.1", "release.json"), &http, false).is_err(),
                "m={m}"
            );
        }
        *mode.lock().unwrap() = "redir_once".to_string();
        *hop_count.lock().unwrap() = 0;
        assert_eq!(
            metadata_bytes(&release_url("0.4.1", "release.json"), &http, false).unwrap(),
            f.database
        );

        // published_versions branches
        *mode.lock().unwrap() = "list_mixed".to_string();
        assert_eq!(
            published_versions(&http, false, None).unwrap(),
            vec!["0.5.0".to_string(), "0.4.1".to_string()]
        );
        for (m, exp) in [
            ("unpublished", Some("0.4.1")),
            ("list_non_array", None),
            ("list_100", None),
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert!(published_versions(&http, false, exp).is_err(), "m={m}");
        }

        // select_published_snapshot branches
        let reader = baseline_reader();
        for (m, exp) in [
            ("rel_schema2", Some("0.4.1")),
            ("rel_schema2", None),
            ("rel_bad_id", Some("0.4.1")),
            ("rel_bad_compat_schema", Some("0.4.1")),
            ("rel_compat_schema2", Some("0.4.1")),
            ("rel_compat_schema2", None),
            ("rel_incompat", Some("0.4.1")),
            ("rel_incompat", None),
            ("rel_untrusted_legacy", None),
            ("rel_no_arts", Some("0.4.1")),
            ("rel_dup_arts", Some("0.4.1")),
            ("sidecar_tamper", Some("0.4.1")),
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert!(
                select_published_snapshot(&http, false, exp, &reader).is_err(),
                "m={m} exp={exp:?}"
            );
        }
        // Sidecar format mismatch & identity mismatch
        for bad_side in [
            json!({
                "kind": "tiangong-pcr-library",
                "format_version": 2,
                "snapshot": f.sidecar["snapshot"],
                "bytes": f.database.len(),
                "sha256": f.lib_sha,
                "index_sha256": f.sidecar["index_sha256"],
            }),
            json!({
                "kind": "tiangong-pcr-library",
                "format_version": 1,
                "snapshot": {
                    "available_languages": ["en-US"],
                    "content_version": "0.4.0",
                    "source_commit": LEGACY_SOURCE,
                    "source_sha256": f.sidecar["snapshot"]["source_sha256"],
                },
                "bytes": f.database.len(),
                "sha256": f.lib_sha,
                "index_sha256": f.sidecar["index_sha256"],
            }),
        ] {
            let sb = serde_json::to_vec(&bad_side).unwrap();
            let mut r = f.release.clone();
            r["artifacts"][1] = json!({
                "filename": "library.sqlite.json",
                "bytes": sb.len(),
                "sha256": sha256_hex(&sb),
            });
            let rb = serde_json::to_vec(&r).unwrap();
            let h = FnHttp(Box::new(move |_, url, _, _, _| {
                if url.starts_with(PCR_API_URL) {
                    return ok_resp(
                        serde_json::to_vec(&json!({
                            "draft": false,
                            "prerelease": false,
                            "published_at": "2026-10-01",
                            "tag_name": "v0.4.1"
                        }))
                        .unwrap(),
                    );
                }
                if url.ends_with("/release.json") {
                    return ok_resp(rb.clone());
                }
                ok_resp(sb.clone())
            }));
            assert!(select_published_snapshot(&h, false, Some("0.4.1"), &reader).is_err());
        }

        // Audited historical 0.3.1 fixture from repo
        let hist_rel_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("test/fixtures/pcr-v0.3.1/release.fixture");
        let hist_side_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("test/fixtures/pcr-v0.3.1/library.sqlite.fixture");
        let hist_rel = fs::read(&hist_rel_path).unwrap();
        let hist_side = fs::read(&hist_side_path).unwrap();
        let hist_ident = parse_snapshot_identity(&parse_json_bytes(&hist_side).unwrap()).unwrap();
        let hist_side_proof = FileProof {
            bytes: hist_side.len() as u64,
            sha256: sha256_hex(&hist_side),
        };
        assert!(is_audited_historical_content(&hist_ident, &hist_side_proof));
        let h_hist = FnHttp(Box::new(move |_, url, _, _, _| {
            if url.starts_with(PCR_API_URL) {
                return ok_resp(
                    serde_json::to_vec(&json!([{
                        "draft": false,
                        "prerelease": false,
                        "published_at": "2026-10-03T07:28:03Z",
                        "tag_name": "v0.3.1"
                    }]))
                    .unwrap(),
                );
            }
            if url.ends_with("/release.json") {
                return ok_resp(hist_rel.clone());
            }
            ok_resp(hist_side.clone())
        }));
        let hist_sel = select_published_snapshot(&h_hist, false, None, &reader).unwrap();
        assert_eq!(hist_sel.pin.version, "0.3.1");

        // download_runtime_archive branches
        let proof_db = FileProof {
            bytes: f.database.len() as u64,
            sha256: sha256_hex(&f.database),
        };
        let dl_url = release_url("0.4.1", "library.sqlite");
        let dl_dest = f.base.join("dl.sqlite");
        assert!(download_runtime_archive(&dl_url, &proof_db, &dl_dest, &http, true).is_err());
        for m in [
            "too_large",
            "net_err",
            "redir_no_loc",
            "redir_bad_url",
            "redir_loop",
            "http_503",
            "http_404",
            "cl_bad",
            "dl_bigger",
            "dl_corrupt",
        ] {
            *mode.lock().unwrap() = m.to_string();
            assert!(
                download_runtime_archive(&dl_url, &proof_db, &dl_dest, &http, false).is_err(),
                "dl m={m}"
            );
        }
        *mode.lock().unwrap() = "redir_once".to_string();
        *hop_count.lock().unwrap() = 0;
        download_runtime_archive(&dl_url, &proof_db, &dl_dest, &http, false).unwrap();
        // Write to existing file fails create_new
        *hop_count.lock().unwrap() = 0;
        assert!(download_runtime_archive(&dl_url, &proof_db, &dl_dest, &http, false).is_err());

        let _ = fs::remove_dir_all(&f.base);
    }

    #[test]
    fn pcr_cache_tool_closure_verify_exec_and_cli_cover_all_branches() {
        let f = make_fixture("full");
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let home = f.base.join("home");
        fs::create_dir_all(&home).unwrap();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert("PCR_LIBRARY".to_string(), "/evil".to_string());
        env.insert("NODE_OPTIONS".to_string(), "--require bad".to_string());

        let rel_c = f.release.clone();
        let side_c = f.sidecar_bytes.clone();
        let db_c = f.database.clone();
        let http = FnHttp(Box::new(move |_, url, _, _, _| {
            if url.starts_with(PCR_API_URL) {
                if url.contains("/tags/") {
                    return ok_resp(
                        serde_json::to_vec(&json!({
                            "draft": false,
                            "prerelease": false,
                            "published_at": "2026-10-01T00:00:00Z",
                            "tag_name": "v0.4.1"
                        }))
                        .unwrap(),
                    );
                }
                return ok_resp(
                    serde_json::to_vec(&json!([{
                        "draft": false,
                        "prerelease": false,
                        "published_at": "2026-10-01T00:00:00Z",
                        "tag_name": "v0.4.1"
                    }]))
                    .unwrap(),
                );
            }
            if url.ends_with("/release.json") {
                return ok_resp(serde_json::to_vec(&rel_c).unwrap());
            }
            if url.ends_with("/library.sqlite.json") {
                return ok_resp(side_c.clone());
            }
            ok_resp(db_c.clone())
        }));

        let sys_runner = SystemPcrProcessRunner;
        let ctx = PcrCommandContext {
            env: &env,
            offline: false,
            emit_json_stdout: true,
            platform: std::env::consts::OS,
            http_transport: &http,
            process_runner: &sys_runner,
        };

        // Help & argument validation
        assert_eq!(run_pcr_command(&[], &ctx).exit_code, 0);
        assert_eq!(
            run_pcr_command(&s_args(&["snapshot", "--help"]), &ctx).exit_code,
            0
        );
        for bad in [
            vec!["bogus"],
            vec!["snapshot"],
            vec!["snapshot", "unknown"],
            vec!["exec"],
            vec!["snapshot", "status", "--unknown"],
            vec!["snapshot", "status", "positional"],
            vec!["snapshot", "status", "--task-dir"],
            vec!["snapshot", "status"],
            vec![
                "snapshot",
                "status",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--",
            ],
            vec![
                "exec",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--version=0.4.1",
                "--",
                "guidance",
            ],
        ] {
            let r = run_pcr_command(&s_args(&bad), &ctx);
            assert_eq!(r.exit_code, 2, "bad={bad:?}");
        }

        // Status missing (exit 2) in both JSON and text; creates no files
        let st_missing = run_pcr_command(
            &s_args(&[
                "snapshot",
                "status",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--json",
            ]),
            &ctx,
        );
        assert_eq!(st_missing.exit_code, 2);
        assert_eq!(
            serde_json::from_str::<Value>(&st_missing.stdout).unwrap()["status"],
            "missing"
        );
        assert!(!f.task.exists());
        let st_text = run_pcr_command(
            &s_args(&[
                "snapshot",
                "status",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
            ]),
            &ctx,
        );
        assert!(st_text.stdout.contains("not selected"));

        // Ensure online (no tool-root) -> snapshot-ready, then with tool-root -> task-ready, then idempotent + exec
        let r_online = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
            ]),
            &ctx,
        );
        assert_eq!(r_online.exit_code, 0);
        assert!(r_online.stdout.contains("snapshot-ready"));

        let r_tool = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--tool-root",
                f.tool.to_str().unwrap(),
                "--json",
            ]),
            &ctx,
        );
        assert_eq!(r_tool.exit_code, 0, "stderr={}", r_tool.stderr);
        let ready_json: Value = serde_json::from_str(&r_tool.stdout).unwrap();
        assert_eq!(ready_json["task_usable"], true);
        assert_eq!(ready_json["network"], "none");

        let r_idemp = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--tool-root",
                f.tool.to_str().unwrap(),
            ]),
            &ctx,
        );
        assert_eq!(r_idemp.exit_code, 0);
        assert!(r_idemp.stdout.contains("task-ready"));

        // Real node exec for guidance (appends --library) and calculate (local-only)
        let r_exec_g = run_pcr_command(
            &s_args(&[
                "exec",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--",
                "guidance",
                "--pcr",
                "x",
            ]),
            &ctx,
        );
        assert_eq!(r_exec_g.exit_code, 0, "stderr={}", r_exec_g.stderr);
        let exec_args: Value = serde_json::from_str(&r_exec_g.stdout).unwrap();
        assert_eq!(exec_args[3], "--library");
        let r_exec_c = run_pcr_command(
            &s_args(&[
                "exec",
                "--task-dir",
                f.task.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--",
                "calculate",
                "--input",
                "a.json",
            ]),
            &ctx,
        );
        assert_eq!(r_exec_c.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&r_exec_c.stdout).unwrap(),
            json!(["calculate", "--input", "a.json"])
        );

        // SystemPcrProcessRunner spawn failure + bounded buffer overflow
        let bad_spawn = sys_runner.run(
            "/nonexistent-node-binary-xyz",
            &[],
            &f.base,
            &BTreeMap::new(),
        );
        assert!(bad_spawn.failed);
        assert!(read_bounded_stream(&mut &b"abcdef"[..], 3).is_err());

        // Local explicit library + offline cache selection + conflict assertions
        let task_local = f.base.join("task-local");
        let r_loc = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                task_local.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--library",
                f.lib_path.to_str().unwrap(),
                "--library-sha256",
                &f.lib_sha,
                "--json",
            ]),
            &ctx,
        );
        assert_eq!(r_loc.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&r_loc.stdout).unwrap()["pin"]["selection"],
            "explicit-library"
        );
        // Retained task with explicit --library check + version/sha conflicts
        let r_loc_again = run_pcr_command(
            &s_args(&[
                "snapshot",
                "status",
                "--task-dir",
                task_local.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--library",
                f.lib_path.to_str().unwrap(),
                "--library-sha256",
                &f.lib_sha,
                "--json",
            ]),
            &ctx,
        );
        assert_eq!(r_loc_again.exit_code, 0);
        for bad_sel in [
            vec![
                "snapshot",
                "status",
                "--task-dir",
                task_local.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--version",
                "0.4.2",
            ],
            vec![
                "snapshot",
                "status",
                "--task-dir",
                task_local.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--library-sha256",
                "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            ],
        ] {
            assert_eq!(run_pcr_command(&s_args(&bad_sel), &ctx).exit_code, 2);
        }

        // Offline selection from populated cache, and offline missing
        let task_off = f.base.join("task-off");
        let r_off = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                task_off.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--offline",
                "--json",
            ]),
            &ctx,
        );
        assert_eq!(r_off.exit_code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&r_off.stdout).unwrap()["pin"]["selection"],
            "offline-cache"
        );
        let task_off_miss = f.base.join("task-off-miss");
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "ensure",
                    "--task-dir",
                    task_off_miss.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                    "--offline",
                    "--version",
                    "9.9.9",
                ]),
                &ctx,
            )
            .exit_code,
            2
        );

        // Local selection error branches + task/cache overlap + unowned cache
        let task_fresh = f.base.join("task-fresh");
        for bad_opts in [
            SnapshotOptions {
                task_dir: f.cache.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: None,
                library: None,
                library_sha256: None,
                offline_flag: false,
                reader: None,
            },
            SnapshotOptions {
                task_dir: task_fresh.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: None,
                library: Some(f.lib_path.to_str().unwrap()),
                library_sha256: None,
                offline_flag: false,
                reader: None,
            },
            SnapshotOptions {
                task_dir: task_fresh.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: None,
                library: Some(""),
                library_sha256: Some(&f.lib_sha),
                offline_flag: false,
                reader: None,
            },
            SnapshotOptions {
                task_dir: task_fresh.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: None,
                library: Some("rel.sqlite"),
                library_sha256: Some(&f.lib_sha),
                offline_flag: false,
                reader: None,
            },
            SnapshotOptions {
                task_dir: task_fresh.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: Some("0.4.2"),
                library: Some(f.lib_path.to_str().unwrap()),
                library_sha256: Some(&f.lib_sha),
                offline_flag: false,
                reader: None,
            },
            SnapshotOptions {
                task_dir: task_fresh.to_str().unwrap(),
                cache_dir: Some(f.cache.to_str().unwrap()),
                version: None,
                library: Some(f.lib_path.to_str().unwrap()),
                library_sha256: Some(&f.lib_sha),
                offline_flag: false,
                reader: Some(ReaderProfile {
                    version: "0.4.1".to_string(),
                    library_formats: vec![1],
                    projection_contracts: vec!["1".to_string()],
                    command_protocol: 2,
                }),
            },
        ] {
            assert!(ensure_pcr_snapshot(&bad_opts, &env, "linux", false, &http).is_err());
        }
        // Local audited historical & unaudited rejection
        let local_bad = f.base.join("local-bad");
        fs::create_dir_all(&local_bad).unwrap();
        let lb_path = local_bad.join("library.sqlite");
        fs::write(&lb_path, &f.database).unwrap();
        let mut bad_sc = f.sidecar.clone();
        bad_sc["snapshot"]["content_version"] = json!("0.4.2");
        fs::write(
            local_bad.join("library.sqlite.json"),
            serde_json::to_vec(&bad_sc).unwrap(),
        )
        .unwrap();
        let opts_un = SnapshotOptions {
            task_dir: task_fresh.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(lb_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        assert!(ensure_pcr_snapshot(&opts_un, &env, "linux", false, &http).is_err());

        // Cache corruption & unowned cache checks
        let unowned = f.base.join("unowned-cache");
        fs::create_dir_all(&unowned).unwrap();
        fs::write(unowned.join("foreign"), b"x").unwrap();
        assert!(open_cache(&unowned, true).is_err());
        let cache2 = f.base.join("cache2");
        let task2 = f.base.join("task2");
        let opts2 = SnapshotOptions {
            task_dir: task2.to_str().unwrap(),
            cache_dir: Some(cache2.to_str().unwrap()),
            version: None,
            library: Some(f.lib_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        let r2 = ensure_pcr_snapshot(&opts2, &env, "linux", false, &http).unwrap();
        let snap_dir = r2.library.as_ref().unwrap().parent().unwrap().to_path_buf();
        // Extra file in snapshot dir
        fs::write(snap_dir.join("extra"), b"x").unwrap();
        assert!(inspect_pcr_snapshot(&opts2, &env, "linux").is_err());
        fs::remove_file(snap_dir.join("extra")).unwrap();
        // Corrupted database bytes
        fs::write(snap_dir.join("library.sqlite"), b"corrupt").unwrap();
        assert!(inspect_pcr_snapshot(&opts2, &env, "linux").is_err());
        fs::write(snap_dir.join("library.sqlite"), &f.database).unwrap();
        // Divergent stored pin.json
        let orig_pin_bytes = fs::read(snap_dir.join("pin.json")).unwrap();
        let mut alt_pin = r2.pin.clone().unwrap();
        alt_pin.source_sha256 = format!("sha256:{}", "9".repeat(64));
        fs::write(
            snap_dir.join("pin.json"),
            serde_json::to_vec(&alt_pin).unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_snapshot(&opts2, &env, "linux").is_err());
        // Sidecar identity mismatch (move cache dir + update task pin to alt_pin)
        let alt_dir = cache2.join("snapshots").join(cache_key(&alt_pin));
        fs::rename(&snap_dir, &alt_dir).unwrap();
        fs::write(task2.join(LOCK_FILE), serde_json::to_vec(&alt_pin).unwrap()).unwrap();
        assert!(inspect_pcr_snapshot(&opts2, &env, "linux").is_err());
        // Restore & check release metadata mismatch
        fs::rename(&alt_dir, &snap_dir).unwrap();
        fs::write(snap_dir.join("pin.json"), &orig_pin_bytes).unwrap();
        fs::write(task2.join(LOCK_FILE), &orig_pin_bytes).unwrap();
        // Offline cache bad snapshot dir name + wrong key hash
        fs::create_dir_all(cache2.join("snapshots/badkey")).unwrap();
        assert!(offline_selection(&cache2, None, &baseline_reader()).is_err());
        fs::remove_dir(cache2.join("snapshots/badkey")).unwrap();
        let wrong_hex = cache2.join("snapshots").join("0".repeat(64));
        fs::rename(&snap_dir, &wrong_hex).unwrap();
        assert!(offline_selection(&cache2, None, &baseline_reader()).is_err());
        fs::rename(&wrong_hex, &snap_dir).unwrap();
        // Bad cache marker & oversized/non-file metadata
        fs::write(cache2.join(".pcr-cache.json"), b"bad").unwrap();
        assert!(open_cache(&cache2, false).is_err());
        fs::write(cache2.join(".pcr-cache.json"), PCR_CACHE_MARKER).unwrap();
        let big_lock = f.base.join("task-big");
        fs::create_dir_all(&big_lock).unwrap();
        fs::write(big_lock.join(LOCK_FILE), vec![b' '; PCR_METADATA_LIMIT + 1]).unwrap();
        assert!(read_bounded_bytes(&big_lock, LOCK_FILE).is_err());

        // Release metadata mismatch in cache (on online-pinned f.cache)
        let online_pin = retained_pin(&f.task).unwrap().unwrap();
        let online_dir = f.cache.join("snapshots").join(cache_key(&online_pin));
        let orig_rel = fs::read(online_dir.join("release.json")).unwrap();
        fs::write(online_dir.join("release.json"), b"tampered").unwrap();
        assert!(verify_cached_snapshot(&f.cache, &online_pin).is_err());
        fs::write(online_dir.join("release.json"), &orig_rel).unwrap();

        // Tool inspection: capabilities, dependencies, closure, declaration-only, symlinks, errors
        let t2 = f.base.join("tool2");
        fs::create_dir_all(t2.join("node_modules/@scope/dep")).unwrap();
        fs::create_dir_all(t2.join("node_modules/decl")).unwrap();
        fs::create_dir_all(t2.join("node_modules/expkg")).unwrap();
        fs::create_dir_all(t2.join("node_modules/.bin")).unwrap();
        fs::write(t2.join("entry.js"), "export {};").unwrap();
        fs::write(
            t2.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();
        let caps = json!({
            "schema": 1,
            "kind": "pcr-reader-capabilities",
            "libraryFormats": [1],
            "projectionContracts": ["1", "2"],
            "commandProtocol": 1
        });
        fs::write(
            t2.join("reader-capabilities.json"),
            serde_json::to_string(&caps).unwrap(),
        )
        .unwrap();
        fs::write(
            t2.join("node_modules/@scope/dep/package.json"),
            serde_json::to_string(&json!({
                "name": "@scope/dep",
                "version": "1.0.0",
                "main": "index",
                "bin": { "depbin": "index.js" },
                "optionalDependencies": { "absent-opt": "1.0.0" },
                "peerDependencies": { "absent-peer": "1.0.0" },
                "peerDependenciesMeta": { "absent-peer": { "optional": true } }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            t2.join("node_modules/@scope/dep/index.js"),
            "module.exports={};",
        )
        .unwrap();
        fs::write(
            t2.join("node_modules/decl/package.json"),
            serde_json::to_string(&json!({
                "name": "decl",
                "version": "1.0.0",
                "types": "index.d.ts"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            t2.join("node_modules/decl/index.d.ts"),
            "export type X = string;",
        )
        .unwrap();
        fs::write(
            t2.join("node_modules/expkg/package.json"),
            serde_json::to_string(&json!({
                "name": "expkg",
                "version": "1.0.0",
                "exports": { ".": { "default": "./main.js" } }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(t2.join("node_modules/expkg/main.js"), "module.exports={};").unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": {
                    "@scope/dep": "1.0.0",
                    "decl": "1.0.0",
                    "expkg": "1.0.0"
                }
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "../@scope/dep/index.js",
                t2.join("node_modules/.bin/depbin"),
            )
            .unwrap();
        }
        let inspected = inspect_pcr_tool(t2.to_str().unwrap(), &home, None).unwrap();
        assert_eq!(inspected.reader.command_protocol, 1);
        #[cfg(unix)]
        {
            fs::remove_file(t2.join("node_modules/.bin/depbin")).unwrap();
        }

        // Bad tool cases: invalid capabilities, bad package name/version, missing entry, deep nesting, builtins, external fallback, optional present, declaration escape, bad bin link
        for bad_cap in [
            json!({"schema": 2, "kind": "pcr-reader-capabilities", "libraryFormats": [1], "projectionContracts": ["1"], "commandProtocol": 1}),
            json!({"schema": 1, "kind": "pcr-reader-capabilities", "libraryFormats": [0], "projectionContracts": ["1"], "commandProtocol": 1}),
            json!({"schema": 1, "kind": "pcr-reader-capabilities", "libraryFormats": [1, 1], "projectionContracts": ["1"], "commandProtocol": 1}),
            json!({"schema": 1, "kind": "pcr-reader-capabilities", "libraryFormats": [1], "projectionContracts": ["x"], "commandProtocol": 1}),
            json!({"schema": 1, "kind": "pcr-reader-capabilities", "libraryFormats": [1], "projectionContracts": ["1", "1"], "commandProtocol": 1}),
        ] {
            fs::write(
                t2.join("reader-capabilities.json"),
                serde_json::to_string(&bad_cap).unwrap(),
            )
            .unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        }
        fs::remove_file(t2.join("reader-capabilities.json")).unwrap();
        // Unaudited legacy identity without capabilities
        let mut bad_id = f.release["identity"].clone();
        bad_id["sourceFingerprint"] = json!(format!("sha256:{}", "0".repeat(64)));
        fs::write(
            t2.join("product-release.json"),
            serde_json::to_string(&bad_id).unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        fs::write(
            t2.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();

        // Bad package.json variations
        for bad_pkg in [
            json!({"name": "other", "version": "0.4.1", "type": "module"}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.3.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": "bad", "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.ts"}, "dependencies": {}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "missing.js"}, "dependencies": {}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {"bad": 1}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {"../bad": "1.0.0"}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {"@scope/dep": "9.9.9"}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {}, "peerDependencies": {"fs": "*"}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {}, "peerDependencies": {"../bad": "*"}}),
            json!({"name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE, "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {}, "peerDependencies": {"missing-dep": "*"}}),
        ] {
            fs::write(
                t2.join("package.json"),
                serde_json::to_string(&bad_pkg).unwrap(),
            )
            .unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        }

        // Present unresolvable optional dep, declaration escape, external parent fallback
        fs::create_dir_all(t2.join("node_modules/maybe")).unwrap();
        fs::write(
            t2.join("node_modules/maybe/package.json"),
            r#"{"name":"maybe","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": {},
                "optionalDependencies": { "maybe": "1.0.0" }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        fs::write(
            t2.join("node_modules/decl/package.json"),
            r#"{"name":"decl","version":"1.0.0","types":"../escape.d.ts"}"#,
        )
        .unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": { "decl": "1.0.0" }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        fs::write(
            t2.join("node_modules/decl/package.json"),
            r#"{"name":"decl","version":"1.0.0","types":"missing.d.ts"}"#,
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());

        // External parent package resolution rejected
        let ext = f.base.join("node_modules/outside");
        fs::create_dir_all(&ext).unwrap();
        fs::write(
            ext.join("package.json"),
            r#"{"name":"outside","version":"1.0.0","main":"index.js"}"#,
        )
        .unwrap();
        fs::write(ext.join("index.js"), "module.exports=1;").unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": {},
                "peerDependencies": { "outside": "*" }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
        // External declaration-only rejected
        let ext_d = f.base.join("node_modules/extdecl");
        fs::create_dir_all(&ext_d).unwrap();
        fs::write(
            ext_d.join("package.json"),
            r#"{"name":"extdecl","version":"1.0.0","types":"index.d.ts"}"#,
        )
        .unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": {},
                "peerDependencies": { "extdecl": "*" }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());

        // Symlink rejections on unix
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "../@scope/dep/index.js",
                t2.join("node_modules/.bin/depbin"),
            )
            .unwrap();
            fs::write(
                t2.join("package.json"),
                serde_json::to_string(&json!({
                    "name": "@tiangong-lca/pcr",
                    "version": "0.4.1",
                    "type": "module",
                    "gitHead": LEGACY_SOURCE,
                    "bin": { "tiangong-pcr": "entry.js" },
                    "dependencies": {}
                }))
                .unwrap(),
            )
            .unwrap();
            // Unadmitted bin link (dependencies empty)
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
            fs::remove_file(t2.join("node_modules/.bin/depbin")).unwrap();
            // Broken symlink target
            std::os::unix::fs::symlink(
                "../@scope/dep/missing.js",
                t2.join("node_modules/.bin/depbin"),
            )
            .unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
            fs::remove_file(t2.join("node_modules/.bin/depbin")).unwrap();
            // Absolute symlink target
            std::os::unix::fs::symlink(
                t2.join("node_modules/@scope/dep/index.js"),
                t2.join("node_modules/.bin/depbin"),
            )
            .unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
            fs::remove_file(t2.join("node_modules/.bin/depbin")).unwrap();
            // Symlink outside root
            std::os::unix::fs::symlink(ext.join("index.js"), t2.join("node_modules/.bin/depbin"))
                .unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
            fs::remove_file(t2.join("node_modules/.bin/depbin")).unwrap();
            // Symlink outside node_modules/.bin
            std::os::unix::fs::symlink("entry.js", t2.join("bad-link")).unwrap();
            assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());
            fs::remove_file(t2.join("bad-link")).unwrap();
        }
        // Deep nesting > 32
        let mut deep = t2.clone();
        for _ in 0..34 {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(
            t2.join("package.json"),
            serde_json::to_string(&f.manifest).unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(t2.to_str().unwrap(), &home, None).is_err());

        // Helper unit branches
        assert!(is_package_manifest_path(
            "node_modules/a/node_modules/@s/b/package.json"
        ));
        assert!(!is_package_manifest_path("bad.json"));
        assert!(!is_package_manifest_path("a/package.json"));
        assert!(!is_package_manifest_path(
            "node_modules/../node_modules/b/package.json"
        ));
        assert!(!is_valid_package_name("@onlyscope"));
        assert!(!is_valid_bin_link_path("other"));
        assert!(resolve_exports_root(&json!("./x.js")).is_some());
        assert!(resolve_exports_root(&json!({})).is_none());
        assert!(resolve_exports_root(&json!(1)).is_none());
        assert!(relative_posix(&f.base, &f.base).is_none());

        // Runner error branches: disallowed exec args, missing tool, missing verification, rejecting verify, lying verify, crashed runner, retained tool mismatch
        let opts_main = SnapshotOptions {
            task_dir: f.task.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert!(run_pinned_pcr(&opts_main, &[], &env, "linux", &sys_runner, false).is_err());
        assert!(
            run_pinned_pcr(
                &opts_main,
                &s_args(&["guidance", "--library=/evil"]),
                &env,
                "linux",
                &sys_runner,
                false
            )
            .is_err()
        );
        let opts_no_tool = SnapshotOptions {
            task_dir: task_local.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert!(
            run_pinned_pcr(
                &opts_no_tool,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &sys_runner,
                false
            )
            .is_err()
        );
        let tool_sel = inspect_pcr_tool(f.tool.to_str().unwrap(), &home, None).unwrap();
        // bind_pcr_tool on missing snapshot fails
        let opts_missing = SnapshotOptions {
            task_dir: task_fresh.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert!(bind_pcr_tool(&opts_missing, &tool_sel, &env, "linux").is_err());
        let mut bad_tool_reader = tool_sel.clone();
        bad_tool_reader.reader.command_protocol = 2;
        assert!(bind_pcr_tool(&opts_main, &bad_tool_reader, &env, "linux").is_err());
        let mut mutated_tool = tool_sel.clone();
        mutated_tool.content_sha256 = "0".repeat(64);
        assert!(bind_pcr_tool(&opts_main, &mutated_tool, &env, "linux").is_err());

        // Corrupted verification receipt & missing verification receipt before consume
        fs::write(f.task.join(VERIFY_FILE), b"{}").unwrap();
        assert!(pcr_integrity_verified(&opts_main, &tool_sel, &env, "linux").is_err());
        fs::remove_file(f.task.join(VERIFY_FILE)).unwrap();
        assert!(
            run_pinned_pcr(
                &opts_main,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &sys_runner,
                false
            )
            .is_err()
        );

        // Mock runners for verify failure, lying verify, and abnormal termination
        let fail_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: Some(1),
            stdout: String::new(),
            stderr: "err".to_string(),
            failed: false,
        }));
        assert!(
            verify_pinned_pcr_integrity(&opts_main, &tool_sel, &env, "linux", &fail_runner)
                .is_err()
        );
        let lie_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: Some(0),
            stdout: r#"{"verified":false,"snapshot":{}}"#.to_string(),
            stderr: String::new(),
            failed: false,
        }));
        assert!(
            verify_pinned_pcr_integrity(&opts_main, &tool_sel, &env, "linux", &lie_runner).is_err()
        );
        let crash_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: None,
            stdout: String::new(),
            stderr: String::new(),
            failed: false,
        }));
        assert!(
            run_pinned_pcr(
                &opts_main,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &crash_runner,
                true
            )
            .is_err()
        );

        // Corrupted retained tool lock & conflicting explicit tool-root
        assert!(
            selected_pcr_tool(
                f.task.to_str().unwrap(),
                Some(f.local.to_str().unwrap()),
                &home
            )
            .is_err()
        );
        fs::write(f.task.join(TOOL_LOCK), b"{}").unwrap();
        assert!(selected_pcr_tool(f.task.to_str().unwrap(), None, &home).is_err());

        // Extra edge coverage: SystemPcrProcessRunner output limit, resolve_home_from None,
        // nonexistent home_dir canonicalize fallback, explicit --version ensure,
        // resolve_file_candidate dir index, resolve_node_module file .js, typings, bin string,
        // TIANGONG_LCA_NODE_BIN, unreadable file hash_runtime_file, incompatible snapshot in run_pinned_pcr
        assert_eq!(
            resolve_home_from(&BTreeMap::new(), None),
            PathBuf::from(".")
        );
        assert!(
            canonical_cache_root(f.task.to_str().unwrap(), &f.base.join("no-such-home")).is_ok()
        );
        let over_out = sys_runner.run_with_limit(
            "node",
            &s_args(&["-e", "console.log('1234567890')"]),
            &f.base,
            &build_child_env(&env),
            4,
        );
        assert!(over_out.failed);
        let mut env_node = env.clone();
        env_node.insert("TIANGONG_LCA_NODE_BIN".to_string(), "node".to_string());
        let task_exp_ver = f.base.join("task-exp-ver");
        let ctx_node = PcrCommandContext {
            env: &env_node,
            offline: false,
            emit_json_stdout: true,
            platform: std::env::consts::OS,
            http_transport: &http,
            process_runner: &sys_runner,
        };
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "ensure",
                    "--task-dir",
                    task_exp_ver.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                    "--version",
                    "0.4.1",
                    "--tool-root",
                    f.tool.to_str().unwrap(),
                    "--json",
                ]),
                &ctx_node,
            )
            .exit_code,
            0
        );
        // Resolution helpers: dir index.js, direct .js file, exports string, package fallback index.js, typings
        let res_dir = f.base.join("res-test");
        fs::create_dir_all(res_dir.join("node_modules/dirpkg/sub")).unwrap();
        fs::write(res_dir.join("node_modules/dirpkg/sub/index.js"), "1").unwrap();
        fs::write(
            res_dir.join("node_modules/dirpkg/package.json"),
            r#"{"name":"dirpkg","version":"1.0.0","main":"sub"}"#,
        )
        .unwrap();
        assert!(resolve_package_entry(&res_dir.join("node_modules/dirpkg")).is_some());
        fs::create_dir_all(res_dir.join("node_modules/idxpkg")).unwrap();
        fs::write(res_dir.join("node_modules/idxpkg/index.js"), "1").unwrap();
        assert!(resolve_package_entry(&res_dir.join("node_modules/idxpkg")).is_some());
        fs::write(res_dir.join("node_modules/direct.js"), "1").unwrap();
        assert!(
            resolve_node_module(&res_dir.join("package.json"), "direct")
                .0
                .is_some()
        );
        assert!(resolve_file_candidate(&res_dir.join("node_modules/nonexistent")).is_none());
        // String bin + typings + nested node_modules in tool tree
        let t3 = f.base.join("tool3");
        fs::create_dir_all(t3.join("node_modules/strdep")).unwrap();
        fs::create_dir_all(t3.join("node_modules/typ")).unwrap();
        fs::create_dir_all(t3.join("node_modules/.bin")).unwrap();
        fs::write(t3.join("entry.js"), "export {};").unwrap();
        fs::write(
            t3.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();
        fs::write(
            t3.join("node_modules/strdep/package.json"),
            r#"{"name":"strdep","version":"1.0.0","main":"bin.js","bin":"bin.js"}"#,
        )
        .unwrap();
        fs::write(t3.join("node_modules/strdep/bin.js"), "1").unwrap();
        fs::write(
            t3.join("node_modules/typ/package.json"),
            r#"{"name":"typ","version":"1.0.0","typings":"t.d.ts"}"#,
        )
        .unwrap();
        fs::write(t3.join("node_modules/typ/t.d.ts"), "export {};").unwrap();
        fs::write(
            t3.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": { "strdep": "1.0.0", "typ": "1.0.0" }
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../strdep/bin.js", t3.join("node_modules/.bin/strdep"))
                .unwrap();
        }
        assert!(inspect_pcr_tool(t3.to_str().unwrap(), &home, None).is_ok());

        // hash_runtime_file failure on unreadable file (unix)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let nr = f.base.join("nr.bin");
            fs::write(&nr, b"abc").unwrap();
            fs::set_permissions(&nr, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(hash_runtime_file(&nr, "nr.bin").is_err());
            fs::set_permissions(&nr, fs::Permissions::from_mode(0o600)).unwrap();
        }

        // Incompatible snapshot inside run_pinned_pcr
        let task_inc = f.base.join("task-inc");
        let opts_inc = SnapshotOptions {
            task_dir: task_inc.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(f.lib_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        let r_inc = ensure_pcr_snapshot(&opts_inc, &env, "linux", false, &http).unwrap();
        bind_pcr_tool(&opts_inc, &tool_sel, &env, "linux").unwrap();
        // Rewrite pin with incompatible commandProtocol=2 in both cache and task
        let mut bad_p = r_inc.pin.unwrap();
        let old_k = cache_key(&bad_p);
        bad_p.compatibility.command_protocol = 2;
        let new_k = cache_key(&bad_p);
        let old_d = f.cache.join("snapshots").join(&old_k);
        let new_d = f.cache.join("snapshots").join(&new_k);
        fs::create_dir_all(&new_d).unwrap();
        for name in ["library.sqlite", "library.sqlite.json", "release.json"] {
            fs::copy(old_d.join(name), new_d.join(name)).unwrap();
        }
        let bad_p_bytes = format!("{}\n", serde_json::to_string(&bad_p).unwrap());
        fs::write(new_d.join("pin.json"), &bad_p_bytes).unwrap();
        fs::write(task_inc.join(LOCK_FILE), &bad_p_bytes).unwrap();
        assert!(
            run_pinned_pcr(
                &opts_inc,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &sys_runner,
                false
            )
            .is_err()
        );
        // Remove snapshot lock -> missing snapshot in run_pinned_pcr
        fs::remove_file(task_inc.join(LOCK_FILE)).unwrap();
        assert!(
            run_pinned_pcr(
                &opts_inc,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &sys_runner,
                false
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&f.base);
    }

    #[test]
    fn pcr_remaining_error_and_branch_coverage() {
        let f = make_fixture("edges");
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let home = f.base.join("home");
        fs::create_dir_all(&home).unwrap();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert(
            "XDG_CACHE_HOME".to_string(),
            f.base.join("xdg").to_string_lossy().into_owned(),
        );

        // parse_* error edges
        assert!(parse_prefixed_sha(Some(&json!("sha256:short"))).is_err());
        assert!(parse_u64_exact(None).is_none());
        assert!(parse_u64_exact(Some(&json!("x"))).is_none());
        assert!(parse_proof(Some(&json!(1)), 10).is_err());
        assert!(parse_proof(Some(&json!({"bytes": 5, "sha256": "bad"})), 10).is_err());
        assert!(parse_snapshot_identity(&json!(1)).is_err());
        assert!(parse_snapshot_identity(&json!({"kind": "tiangong-pcr-library"})).is_err());
        let mut bad_sc = f.sidecar.clone();
        bad_sc["index_sha256"]["records"] = json!("bad");
        assert!(parse_snapshot_identity(&bad_sc).is_err());
        let mut bad_sc2 = f.sidecar.clone();
        bad_sc2["sha256"] = json!("bad");
        assert!(parse_snapshot_identity(&bad_sc2).is_err());
        let mut bad_sc3 = f.sidecar.clone();
        bad_sc3.as_object_mut().unwrap().remove("bytes");
        assert!(parse_snapshot_identity(&bad_sc3).is_err());
        let mut bad_sc4 = f.sidecar.clone();
        bad_sc4["snapshot"]["content_version"] = json!("bad");
        assert!(parse_snapshot_identity(&bad_sc4).is_err());
        let mut bad_sc5 = f.sidecar.clone();
        bad_sc5["snapshot"]["source_sha256"] = json!("bad");
        assert!(parse_snapshot_identity(&bad_sc5).is_err());
        assert!(
            parse_compatibility(Some(&json!({
                "schema": 1,
                "libraryFormat": 1,
                "projectionContracts": [],
                "minimumReaderVersion": "0.4.1",
                "commandProtocol": 1
            })))
            .is_err()
        );
        assert!(
            parse_compatibility(Some(&json!({
                "schema": 1,
                "libraryFormat": 1,
                "projectionContracts": ["1"],
                "minimumReaderVersion": "bad",
                "commandProtocol": 1
            })))
            .is_err()
        );
        assert!(parse_pin(&json!(1)).is_err());
        let base_pin = json!({
            "schema": PCR_PIN_SCHEMA,
            "version": "0.4.1",
            "source_commit": LEGACY_SOURCE,
            "source_sha256": format!("sha256:{}", "1".repeat(64)),
            "format_version": 1,
            "database": { "bytes": 1, "sha256": "a".repeat(64) },
            "sidecar": { "bytes": 1, "sha256": "b".repeat(64) },
            "release": {
                "url": release_url("0.4.1", "release.json"),
                "sha256": "c".repeat(64),
                "source_fingerprint": format!("sha256:{}", "d".repeat(64)),
            },
            "selection": "explicit-version",
            "compatibility": {
                "schema": 1,
                "libraryFormat": 1,
                "projectionContracts": ["1"],
                "minimumReaderVersion": "0.4.1",
                "commandProtocol": 1
            }
        });
        assert!(parse_pin(&base_pin).is_ok());
        for patch in [
            json!({"version": "bad"}),
            json!({"release": 1}),
            json!({"release": {"url": release_url("0.4.1", "release.json"), "sha256": "bad", "source_fingerprint": format!("sha256:{}", "d".repeat(64))}}),
            json!({"release": {"url": release_url("0.4.1", "release.json"), "sha256": "c".repeat(64), "source_fingerprint": "bad"}}),
            json!({"source_sha256": "bad"}),
            json!({"database": 1}),
            json!({"sidecar": 1}),
            json!({"compatibility": 1}),
        ] {
            let mut p = base_pin.clone();
            for (k, v) in patch.as_object().unwrap() {
                p[k] = v.clone();
            }
            assert!(parse_pin(&p).is_err());
        }

        // distribution_url non-github primary, finalize_write_once, mkdir_private, write_failed_err, is_valid_published_at
        assert!(distribution_url("https://nodejs.org/dist/v24.0.0/node.tar.gz", false).is_ok());
        let reg = f.base.join("reg.txt");
        fs::write(&reg, b"same").unwrap();
        assert!(mkdir_private(&reg.join("sub")).is_err());
        assert_eq!(
            write_failed_err(std::io::Error::other("x")).code,
            "RUNTIME_WRITE_FAILED"
        );
        assert!(
            finalize_write_once(
                Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
                &reg,
                b"same"
            )
            .is_ok()
        );
        assert!(
            finalize_write_once(
                Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)),
                &reg,
                b"diff"
            )
            .is_err()
        );
        assert!(finalize_write_once(Err(std::io::Error::other("io")), &reg, b"same").is_err());
        assert!(write_once(&f.base, "reg.txt/nested", b"x").is_err());
        assert!(write_once(&f.base, "bad\0file", b"x").is_err());
        assert!(!is_valid_published_at("2026-01-99"));
        assert!(!is_valid_published_at("2026-01-01T12:60:00Z"));
        assert!(is_valid_published_at("2026-01-01T12:00:00.123"));
        assert!(is_valid_published_at("2026-01-01T12:00:00.123Z"));

        // Release HTTP edges: metadata redirect to invalid host, published_version non-object,
        // published_versions bad explicit version / bad JSON / non-object item,
        // select_published_snapshot bad JSON / missing identity / bad compat / bad artifact / bad sidecar JSON / download bad URL & bad redirect origin
        let bad_redir_http = FnHttp(Box::new(|_, _, _, _, _| {
            Ok(RawHttpResponse {
                status: 302,
                headers: BTreeMap::from([(
                    "location".to_string(),
                    "https://evil.example/file".to_string(),
                )]),
                body: Vec::new(),
            })
        }));
        assert!(
            metadata_bytes(
                &release_url("0.4.1", "release.json"),
                &bad_redir_http,
                false
            )
            .is_err()
        );
        let proof_db = FileProof {
            bytes: f.database.len() as u64,
            sha256: sha256_hex(&f.database),
        };
        assert!(
            download_runtime_archive(
                "http://bad.example/file",
                &proof_db,
                &f.base.join("d1"),
                &bad_redir_http,
                false
            )
            .is_err()
        );
        assert!(
            download_runtime_archive(
                &release_url("0.4.1", "library.sqlite"),
                &proof_db,
                &f.base.join("d2"),
                &bad_redir_http,
                false
            )
            .is_err()
        );
        assert!(published_version(&json!(1)).is_err());
        let bad_json_http = FnHttp(Box::new(|_, _, _, _, _| ok_resp(b"{".to_vec())));
        assert!(published_versions(&bad_json_http, false, Some("bad")).is_err());
        assert!(published_versions(&bad_json_http, false, Some("0.4.1")).is_err());
        assert!(published_versions(&bad_json_http, false, None).is_err());
        let bad_item_http = FnHttp(Box::new(|_, _, _, _, _| ok_resp(b"[1]".to_vec())));
        assert!(published_versions(&bad_item_http, false, None).is_err());
        let non_obj_tag = FnHttp(Box::new(|_, _, _, _, _| ok_resp(b"1".to_vec())));
        assert!(published_versions(&non_obj_tag, false, Some("0.4.1")).is_err());
        let err_http = FnHttp(Box::new(|_, _, _, _, _| {
            Err(AppError::cli("NET", "fail", 1))
        }));
        assert!(published_versions(&err_http, false, Some("0.4.1")).is_err());
        assert!(published_versions(&err_http, false, None).is_err());

        let reader = baseline_reader();
        for rel_body in [
            b"{".to_vec(),
            b"1".to_vec(),
            serde_json::to_vec(&json!({"schema": 1, "kind": "pcr-product-release"})).unwrap(),
            serde_json::to_vec(&json!({
                "schema": 1, "kind": "pcr-product-release",
                "identity": {"schema": 1, "version": "0.4.1", "tag": "v0.4.1", "sourceCommit": LEGACY_SOURCE, "sourceFingerprint": "bad"}
            }))
            .unwrap(),
            serde_json::to_vec(&json!({
                "schema": 1, "kind": "pcr-product-release",
                "identity": f.release["identity"],
                "compatibility": 1
            }))
            .unwrap(),
            serde_json::to_vec(&json!({
                "schema": 1, "kind": "pcr-product-release",
                "identity": f.release["identity"],
                "compatibility": {"schema": 1, "libraryFormat": 1, "projectionContracts": ["x"], "minimumReaderVersion": "0.4.1", "commandProtocol": 1}
            }))
            .unwrap(),
            serde_json::to_vec(&json!({
                "schema": 1, "kind": "pcr-product-release",
                "identity": f.release["identity"],
                "artifacts": [1]
            }))
            .unwrap(),
            serde_json::to_vec(&json!({
                "schema": 1, "kind": "pcr-product-release",
                "identity": f.release["identity"],
                "artifacts": [f.release["artifacts"][0]]
            }))
            .unwrap(),
        ] {
            let h = FnHttp(Box::new(move |_, url, _, _, _| {
                if url.starts_with(PCR_API_URL) {
                    return ok_resp(
                        serde_json::to_vec(&json!({
                            "draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v0.4.1"
                        }))
                        .unwrap(),
                    );
                }
                ok_resp(rel_body.clone())
            }));
            assert!(select_published_snapshot(&h, false, Some("0.4.1"), &reader).is_err());
        }
        // Release.json HTTP fail, sidecar HTTP fail, sidecar bad JSON, sidecar non-obj, sidecar bad identity
        for fail_kind in [
            "rel_http",
            "side_http",
            "side_bad_json",
            "side_non_obj",
            "side_bad_ident",
        ] {
            let sb = match fail_kind {
                "side_bad_json" => b"{".to_vec(),
                "side_non_obj" => b"1".to_vec(),
                "side_bad_ident" => b"{\"format_version\":1}".to_vec(),
                _ => f.sidecar_bytes.clone(),
            };
            let mut rel = f.release.clone();
            rel["artifacts"][1] = json!({
                "filename": "library.sqlite.json",
                "bytes": sb.len(),
                "sha256": sha256_hex(&sb),
            });
            let rb = serde_json::to_vec(&rel).unwrap();
            let h = FnHttp(Box::new(move |_, url, _, _, _| {
                if url.starts_with(PCR_API_URL) {
                    return ok_resp(
                        serde_json::to_vec(&json!({
                            "draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v0.4.1"
                        }))
                        .unwrap(),
                    );
                }
                if url.ends_with("/release.json") {
                    if fail_kind == "rel_http" {
                        return Err(AppError::cli("NET", "fail", 1));
                    }
                    return ok_resp(rb.clone());
                }
                if fail_kind == "side_http" {
                    return Err(AppError::cli("NET", "fail", 1));
                }
                ok_resp(sb.clone())
            }));
            assert!(
                select_published_snapshot(&h, false, Some("0.4.1"), &reader).is_err(),
                "fail_kind={fail_kind}"
            );
        }

        // Cache / roots / local_selection / offline_selection edges
        assert!(read_bounded_bytes(&f.base, "../bad").is_err());
        assert!(match_file(&f.base, "../bad", &proof_db).is_err());
        assert!(open_cache(&f.base.join("nonexistent-cache"), false).is_ok());
        assert!(open_cache(&reg, false).is_err());
        assert!(list_sorted_names(&f.base.join("nonexistent-dir")).is_err());
        assert!(split_library_path("relative").is_err());
        assert!(split_library_path("/").is_err());
        let task_default_cache = f.base.join("task-def-cache");
        let opts_def = SnapshotOptions {
            task_dir: task_default_cache.to_str().unwrap(),
            cache_dir: None,
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert_eq!(
            inspect_pcr_snapshot(&opts_def, &env, "linux")
                .unwrap()
                .status,
            "missing"
        );
        // Invalid task_dir / cache_dir in resolve_roots
        let opts_bad_task = SnapshotOptions {
            task_dir: "relative",
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert!(inspect_pcr_snapshot(&opts_bad_task, &env, "linux").is_err());
        let opts_bad_cache = SnapshotOptions {
            task_dir: task_default_cache.to_str().unwrap(),
            cache_dir: Some("relative"),
            version: None,
            library: None,
            library_sha256: None,
            offline_flag: false,
            reader: None,
        };
        assert!(inspect_pcr_snapshot(&opts_bad_cache, &env, "linux").is_err());

        // Local selection audited historical 0.3.1 (hits historical_compatibility branch then match_file fails)
        let hist_dir = f.base.join("hist-local");
        fs::create_dir_all(&hist_dir).unwrap();
        let hist_side_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("test/fixtures/pcr-v0.3.1/library.sqlite.fixture");
        fs::copy(&hist_side_path, hist_dir.join("library.sqlite.json")).unwrap();
        fs::write(hist_dir.join("library.sqlite"), b"short").unwrap();
        let hist_lib = hist_dir.join("library.sqlite");
        let hist_sha = format!("sha256:{HISTORICAL_DB_SHA256}");
        let hist_opts = SnapshotOptions {
            task_dir: task_default_cache.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(hist_lib.to_str().unwrap()),
            library_sha256: Some(&hist_sha),
            offline_flag: false,
            reader: None,
        };
        assert!(local_selection(&hist_opts, &home).is_err());
        // Local selection with missing sidecar / bad sidecar JSON / bad path root
        let no_lib = f.base.join("no-lib.sqlite");
        let miss_opts = SnapshotOptions {
            task_dir: task_default_cache.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(no_lib.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        assert!(local_selection(&miss_opts, &home).is_err());
        let home_lib = home.join("lib.sqlite");
        assert!(
            local_selection(
                &SnapshotOptions {
                    library: Some(home_lib.to_str().unwrap()),
                    ..miss_opts
                },
                &home
            )
            .is_err()
        );
        // Retained pin corrupted JSON / assert_selection bad library
        fs::create_dir_all(&task_default_cache).unwrap();
        fs::write(task_default_cache.join(LOCK_FILE), b"{").unwrap();
        assert!(inspect_pcr_snapshot(&opts_def, &env, "linux").is_err());
        assert!(ensure_pcr_snapshot(&opts_def, &env, "linux", false, &err_http).is_err());
        fs::remove_file(task_default_cache.join(LOCK_FILE)).unwrap();

        // ensure_pcr_snapshot with failing download cleans staging & fails
        let fail_dl_cache = f.base.join("fail-dl-cache");
        let fail_dl_task = f.base.join("fail-dl-task");
        let rel_c = f.release.clone();
        let side_c = f.sidecar_bytes.clone();
        let fail_dl_http = FnHttp(Box::new(move |_, url, _, _, _| {
            if url.starts_with(PCR_API_URL) {
                return ok_resp(
                    serde_json::to_vec(&json!([{
                        "draft": false, "prerelease": false, "published_at": "2026-10-01", "tag_name": "v0.4.1"
                    }]))
                    .unwrap(),
                );
            }
            if url.ends_with("/release.json") {
                return ok_resp(serde_json::to_vec(&rel_c).unwrap());
            }
            if url.ends_with("/library.sqlite.json") {
                return ok_resp(side_c.clone());
            }
            Err(AppError::cli("NET", "dl fail", 1))
        }));
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: fail_dl_task.to_str().unwrap(),
                    cache_dir: Some(fail_dl_cache.to_str().unwrap()),
                    version: None,
                    library: None,
                    library_sha256: None,
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &fail_dl_http,
            )
            .is_err()
        );

        // assert_selection with bad --library path & mismatched sidecar/db on retained pin
        let pin_ok = parse_pin(&base_pin).unwrap();
        let home_x = home.join("x.sqlite");
        for bad_lib in [
            "relative",
            home_x.to_str().unwrap(),
            f.lib_path.to_str().unwrap(),
        ] {
            assert!(
                assert_selection(
                    &SnapshotOptions {
                        task_dir: task_default_cache.to_str().unwrap(),
                        cache_dir: None,
                        version: None,
                        library: Some(bad_lib),
                        library_sha256: None,
                        offline_flag: false,
                        reader: None,
                    },
                    &pin_ok,
                    &home
                )
                .is_err()
            );
        }

        // Tool edges: missing json, non-directory root, bad closure objects, missing from inventory, exports non-existent, bin null
        assert!(read_tool_json(&f.base, "../bad").is_err());
        assert!(read_tool_json(&f.base, "missing.json").is_err());
        assert!(walk_tool_tree(&reg, "", 0, &Map::new(), &mut Vec::new(), &mut 0).is_err());
        assert!(inspect_pcr_tool("relative", &home, None).is_err());
        assert!(
            inspect_pcr_tool(f.base.join("empty-tool").to_str().unwrap(), &home, None).is_err()
        );
        let bad_t = f.base.join("bad-tool");
        fs::create_dir_all(&bad_t).unwrap();
        fs::write(bad_t.join("package.json"), b"1").unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        fs::write(
            bad_t.join("package.json"),
            r#"{"name":"@tiangong-lca/pcr","version":"bad","type":"module"}"#,
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        fs::write(
            bad_t.join("package.json"),
            r#"{"name":"@tiangong-lca/pcr","version":"0.4.1","type":"module"}"#,
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        fs::write(bad_t.join("product-release.json"), b"1").unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        fs::write(
            bad_t.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();
        // Missing bin
        fs::write(
            bad_t.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        // Missing dependencies
        fs::write(
            bad_t.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE,
                "bin": {"tiangong-pcr": "entry.js"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        // Bad entry path traversal
        fs::write(
            bad_t.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE,
                "bin": {"tiangong-pcr": "../entry.js"}, "dependencies": {}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        // Bad reader-capabilities.json (bad JSON / non-object / empty arrays)
        fs::write(
            bad_t.join("package.json"),
            serde_json::to_string(&f.manifest).unwrap(),
        )
        .unwrap();
        for cap_bytes in [
            b"{".to_vec(),
            b"1".to_vec(),
            serde_json::to_vec(&json!({"schema":1,"kind":"pcr-reader-capabilities","libraryFormats":[],"projectionContracts":["1"],"commandProtocol":1})).unwrap(),
            serde_json::to_vec(&json!({"schema":1,"kind":"pcr-reader-capabilities","libraryFormats":[1],"projectionContracts":[],"commandProtocol":1})).unwrap(),
        ] {
            fs::write(bad_t.join("reader-capabilities.json"), cap_bytes).unwrap();
            assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        }
        fs::remove_file(bad_t.join("reader-capabilities.json")).unwrap();
        // Missing dep package.json & non-object dep package.json
        fs::write(
            bad_t.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr", "version": "0.4.1", "type": "module", "gitHead": LEGACY_SOURCE,
                "bin": {"tiangong-pcr": "entry.js"}, "dependencies": {"d": "1.0.0"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        fs::create_dir_all(bad_t.join("node_modules/d")).unwrap();
        fs::write(bad_t.join("node_modules/d/package.json"), b"1").unwrap();
        assert!(inspect_pcr_tool(bad_t.to_str().unwrap(), &home, None).is_err());
        // Direct unit tests of assert_declared_closure & is_declaration_only edges
        assert!(
            assert_declared_closure(
                &bad_t,
                &[RuntimeFileFact {
                    path: "package.json".to_string(),
                    bytes: 1,
                    sha256: "a".repeat(64),
                    link_target: None,
                }]
            )
            .is_err()
        );
        for bad_dep_field in [
            json!({"dependencies": 1}),
            json!({"optionalDependencies": 1}),
            json!({"peerDependencies": 1}),
            json!({"peerDependenciesMeta": 1}),
            json!({"peerDependencies": {"a": "*"}, "peerDependenciesMeta": {"a": 1}}),
            json!({"dependencies": {"a": "*"}, "peerDependencies": {"a": "*"}}),
        ] {
            fs::write(
                bad_t.join("package.json"),
                serde_json::to_string(&bad_dep_field).unwrap(),
            )
            .unwrap();
            assert!(
                assert_declared_closure(
                    &bad_t,
                    &[RuntimeFileFact {
                        path: "package.json".to_string(),
                        bytes: 1,
                        sha256: "a".repeat(64),
                        link_target: None,
                    }]
                )
                .is_err()
            );
        }
        // Entry resolved on disk but absent from inventory
        fs::write(
            bad_t.join("node_modules/d/package.json"),
            r#"{"name":"d","version":"1.0.0","main":"index.js"}"#,
        )
        .unwrap();
        fs::write(bad_t.join("node_modules/d/index.js"), "1").unwrap();
        fs::write(
            bad_t.join("package.json"),
            r#"{"dependencies":{"d":"1.0.0"}}"#,
        )
        .unwrap();
        let bad_t_canon = canonical_cache_root(bad_t.to_str().unwrap(), &home).unwrap();
        assert!(
            assert_declared_closure(
                &bad_t_canon,
                &[RuntimeFileFact {
                    path: "package.json".to_string(),
                    bytes: 1,
                    sha256: "a".repeat(64),
                    link_target: None,
                }]
            )
            .is_err()
        );
        // is_declaration_only with non-object package.json & missing types field
        fs::write(bad_t.join("node_modules/d/package.json"), b"1").unwrap();
        assert!(
            is_declaration_only(
                &bad_t_canon,
                &BTreeSet::new(),
                &bad_t.join("node_modules/d")
            )
            .is_err()
        );
        fs::write(bad_t.join("node_modules/d/package.json"), r#"{"name":"d"}"#).unwrap();
        assert!(
            !is_declaration_only(
                &bad_t_canon,
                &BTreeSet::new(),
                &bad_t.join("node_modules/d")
            )
            .unwrap()
        );
        assert!(resolve_package_entry(&bad_t.join("node_modules/no-exp-dir")).is_none());
        let bad_exp = bad_t.join("node_modules/badexp");
        fs::create_dir_all(&bad_exp).unwrap();
        fs::write(bad_exp.join("package.json"), r#"{"exports":{}}"#).unwrap();
        assert!(resolve_package_entry(&bad_exp).is_none());

        // Tool verify / run_pcr_command failure paths: bad verify JSON, non-obj verify, missing snapshot in verify,
        // run_pcr_command with failing verify_pinned_pcr_integrity & bad tool-root
        let fail_verify_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: Some(0),
            stdout: "{".to_string(),
            stderr: String::new(),
            failed: false,
        }));
        let non_obj_verify_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: Some(0),
            stdout: "1".to_string(),
            stderr: String::new(),
            failed: false,
        }));
        let no_snap_verify_runner = FnRunner(Box::new(|_, _, _, _| PcrProcessOutput {
            status: Some(0),
            stdout: r#"{"verified":true}"#.to_string(),
            stderr: String::new(),
            failed: false,
        }));
        let task_v = f.base.join("task-v");
        let opts_v = SnapshotOptions {
            task_dir: task_v.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(f.lib_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        ensure_pcr_snapshot(&opts_v, &env, "linux", false, &err_http).unwrap();
        let tool_sel = inspect_pcr_tool(f.tool.to_str().unwrap(), &home, None).unwrap();
        bind_pcr_tool(&opts_v, &tool_sel, &env, "linux").unwrap();
        assert!(
            verify_pinned_pcr_integrity(&opts_v, &tool_sel, &env, "linux", &fail_verify_runner)
                .is_err()
        );
        assert!(
            verify_pinned_pcr_integrity(&opts_v, &tool_sel, &env, "linux", &non_obj_verify_runner)
                .is_err()
        );
        assert!(
            verify_pinned_pcr_integrity(&opts_v, &tool_sel, &env, "linux", &no_snap_verify_runner)
                .is_err()
        );
        // run_pcr_command with failing verify & bad tool-root
        let ctx_fail = PcrCommandContext {
            env: &env,
            offline: false,
            emit_json_stdout: false,
            platform: "linux",
            http_transport: &err_http,
            process_runner: &fail_verify_runner,
        };
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "ensure",
                    "--task-dir",
                    task_v.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                    "--tool-root",
                    f.tool.to_str().unwrap(),
                ]),
                &ctx_fail
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "status",
                    "--task-dir",
                    f.base.join("t-bad-tool").to_str().unwrap(),
                    "--tool-root",
                    "relative",
                ]),
                &ctx_fail
            )
            .exit_code,
            69
        );
        // selected_pcr_tool & pcr_integrity_verified & bind_pcr_tool error paths
        assert!(selected_pcr_tool("relative", None, &home).is_err());
        assert!(pcr_integrity_verified(&opts_bad_task, &tool_sel, &env, "linux").is_err());
        assert!(bind_pcr_tool(&opts_bad_task, &tool_sel, &env, "linux").is_err());
        assert!(
            run_pinned_pcr(
                &opts_bad_task,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &fail_verify_runner,
                false
            )
            .is_err()
        );
        // Corrupted verification receipt during run_pcr_command ensure
        fs::write(task_v.join(VERIFY_FILE), b"{").unwrap();
        assert!(pcr_integrity_verified(&opts_v, &tool_sel, &env, "linux").is_err());
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "ensure",
                    "--task-dir",
                    task_v.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                    "--tool-root",
                    f.tool.to_str().unwrap(),
                ]),
                &ctx_fail
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "status",
                    "--task-dir",
                    task_v.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                ]),
                &ctx_fail
            )
            .exit_code,
            2
        );
        assert!(
            run_pinned_pcr(
                &opts_v,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &fail_verify_runner,
                false
            )
            .is_err()
        );
        // Retained tool lock with bad JSON / non-object / unreadable tool
        fs::write(task_v.join(TOOL_LOCK), b"1").unwrap();
        assert!(selected_pcr_tool(task_v.to_str().unwrap(), None, &home).is_err());
        fs::write(task_v.join(TOOL_LOCK), b"{").unwrap();
        assert!(selected_pcr_tool(task_v.to_str().unwrap(), None, &home).is_err());
        fs::write(
            task_v.join(TOOL_LOCK),
            serde_json::to_string(&tool_sel).unwrap(),
        )
        .unwrap();
        assert!(selected_pcr_tool(task_v.to_str().unwrap(), Some("relative"), &home).is_err());

        // Final micro-branch sweep
        assert_eq!(
            clean_lexical_path(Path::new("./a/../b")),
            PathBuf::from("b")
        );
        assert!(!is_valid_published_at("2026-1-001"));
        assert!(select_published_snapshot(&err_http, false, None, &reader).is_err());
        assert!(has_dts_suffix("a.d.cts"));
        assert!(has_dts_suffix("a.d.mts"));
        assert!(!is_valid_bin_link_path("node_modules/.bin/bad!name"));
        let empty_sub = f.base.join("empty-sub");
        fs::create_dir_all(&empty_sub).unwrap();
        assert!(resolve_file_candidate(&empty_sub).is_none());
        // dispatch_verified_pcr closure-changed branch
        assert!(
            dispatch_verified_pcr(
                &BoundDispatch {
                    tool_root: &f.tool,
                    task: &f.base,
                    bound_paths: &[f.base.join("missing-bound")],
                    closure: &[],
                    argv: &[],
                    executable: "node",
                    child_env: &BTreeMap::new(),
                },
                &fail_verify_runner,
            )
            .is_err()
        );
        // open_cache on existing empty dir + unwritable parent; offline_selection missing snapshots dir & snapshots-as-file
        let empty_existing = f.base.join("empty-existing-cache");
        fs::create_dir_all(&empty_existing).unwrap();
        open_cache(&empty_existing, true).unwrap();
        assert!(offline_selection(&empty_existing, None, &reader).is_err());
        fs::write(empty_existing.join("snapshots"), b"not-a-dir").unwrap();
        assert!(offline_selection(&empty_existing, None, &reader).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_parent = f.base.join("ro-parent");
            fs::create_dir_all(&ro_parent).unwrap();
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(open_cache(&ro_parent.join("sub-cache"), true).is_err());
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o700)).unwrap();
        }
        // is_declaration_only / assert_declared_closure bad JSON & non-object
        fs::write(bad_t.join("node_modules/d/package.json"), b"{").unwrap();
        assert!(
            is_declaration_only(
                &bad_t_canon,
                &BTreeSet::new(),
                &bad_t.join("node_modules/d")
            )
            .is_err()
        );
        fs::write(bad_t.join("package.json"), b"{").unwrap();
        assert!(
            assert_declared_closure(
                &bad_t_canon,
                &[RuntimeFileFact {
                    path: "package.json".to_string(),
                    bytes: 1,
                    sha256: "a".repeat(64),
                    link_target: None,
                }]
            )
            .is_err()
        );
        fs::write(bad_t.join("package.json"), b"1").unwrap();
        assert!(
            assert_declared_closure(
                &bad_t_canon,
                &[RuntimeFileFact {
                    path: "package.json".to_string(),
                    bytes: 1,
                    sha256: "a".repeat(64),
                    link_target: None,
                }]
            )
            .is_err()
        );
        // walk_tool_tree over-budget on regular file + symlink + invalid dep package.json
        let mut big_total = INVENTORY_MAX_BYTES;
        assert!(
            walk_tool_tree(&f.tool, "", 0, &Map::new(), &mut Vec::new(), &mut big_total).is_err()
        );
        #[cfg(unix)]
        {
            let t5 = f.base.join("tool5");
            fs::create_dir_all(t5.join("node_modules/d")).unwrap();
            fs::create_dir_all(t5.join("node_modules/.bin")).unwrap();
            fs::write(t5.join("node_modules/d/bin.js"), "1").unwrap();
            fs::write(t5.join("node_modules/d/package.json"), b"{").unwrap();
            std::os::unix::fs::symlink("../d/bin.js", t5.join("node_modules/.bin/d")).unwrap();
            let t5_canon = canonical_cache_root(t5.to_str().unwrap(), &home).unwrap();
            let mut deps = Map::new();
            deps.insert("d".to_string(), json!("1.0.0"));
            let mut files5 = Vec::new();
            let mut bytes5 = 0u64;
            assert!(walk_tool_tree(&t5_canon, "", 0, &deps, &mut files5, &mut bytes5).is_err());
            fs::write(
                t5.join("node_modules/d/package.json"),
                r#"{"name":"d","version":"1.0.0","bin":"bin.js"}"#,
            )
            .unwrap();
            let mut over5 = INVENTORY_MAX_BYTES;
            assert!(walk_tool_tree(&t5_canon, "", 0, &deps, &mut Vec::new(), &mut over5).is_err());
        }
        // record_inventory_file failure branch (nonexistent + over budget)
        let mut tmp_files = Vec::new();
        let mut tmp_bytes = 0u64;
        assert!(
            record_inventory_file(
                &mut tmp_files,
                &mut tmp_bytes,
                &f.base.join("nope"),
                "x",
                None
            )
            .is_err()
        );
        let mut huge_bytes = INVENTORY_MAX_BYTES;
        assert!(record_inventory_file(&mut tmp_files, &mut huge_bytes, &reg, "reg", None).is_err());
        // inspect_pcr_tool capture skipping symlink + bin non-string/object in walk_tool_tree
        let t4 = f.base.join("tool4");
        fs::create_dir_all(t4.join("node_modules/bdep")).unwrap();
        fs::create_dir_all(t4.join("node_modules/.bin")).unwrap();
        fs::write(t4.join("entry.js"), "export {};").unwrap();
        fs::write(
            t4.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();
        fs::write(
            t4.join("node_modules/bdep/package.json"),
            r#"{"name":"bdep","version":"1.0.0","main":"bin.js","bin":123}"#,
        )
        .unwrap();
        fs::write(t4.join("node_modules/bdep/bin.js"), "1").unwrap();
        fs::write(
            t4.join("package.json"),
            serde_json::to_string(&json!({
                "name": "@tiangong-lca/pcr",
                "version": "0.4.1",
                "type": "module",
                "gitHead": LEGACY_SOURCE,
                "bin": { "tiangong-pcr": "entry.js" },
                "dependencies": { "bdep": "1.0.0" }
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../bdep/bin.js", t4.join("node_modules/.bin/bdep"))
                .unwrap();
            assert!(inspect_pcr_tool(t4.to_str().unwrap(), &home, None).is_err());
            fs::write(
                t4.join("node_modules/bdep/package.json"),
                r#"{"name":"bdep","version":"1.0.0","main":"bin.js","bin":"bin.js"}"#,
            )
            .unwrap();
            let mut captured = Vec::new();
            assert!(inspect_pcr_tool(t4.to_str().unwrap(), &home, Some(&mut captured)).is_ok());
            assert!(!captured.iter().any(|c| c.path.contains(".bin")));
        }
        // verify_cached_snapshot / offline_selection / ensure_pcr_snapshot / local_selection error propagations
        let bad_cache = f.base.join("bad-cache-file");
        fs::write(&bad_cache, b"x").unwrap();
        assert!(verify_cached_snapshot(&bad_cache, &pin_ok).is_err());
        assert!(offline_selection(&bad_cache, None, &reader).is_err());
        let empty_cache = f.base.join("empty-cache");
        open_cache(&empty_cache, true).unwrap();
        assert!(verify_cached_snapshot(&empty_cache, &pin_ok).is_err());
        // Corrupt pin.json / sidecar / release in empty_cache
        let sdir = empty_cache.join("snapshots").join(cache_key(&pin_ok));
        fs::create_dir_all(&sdir).unwrap();
        for n in [
            "library.sqlite",
            "library.sqlite.json",
            "pin.json",
            "release.json",
        ] {
            fs::write(sdir.join(n), b"{").unwrap();
        }
        assert!(verify_cached_snapshot(&empty_cache, &pin_ok).is_err());
        assert!(offline_selection(&empty_cache, None, &reader).is_err());
        // Write valid pin.json + matching database + invalid sidecar JSON
        let mut p_local = parse_pin(&base_pin).unwrap();
        p_local.database = proof_db.clone();
        p_local.sidecar = FileProof {
            bytes: 1,
            sha256: sha256_hex(b"{"),
        };
        let sdir2 = empty_cache.join("snapshots").join(cache_key(&p_local));
        fs::create_dir_all(&sdir2).unwrap();
        fs::write(
            sdir2.join("pin.json"),
            serde_json::to_vec(&p_local).unwrap(),
        )
        .unwrap();
        fs::write(sdir2.join("library.sqlite"), &f.database).unwrap();
        fs::write(sdir2.join("library.sqlite.json"), b"{").unwrap();
        fs::write(sdir2.join("release.json"), b"null\n").unwrap();
        assert!(verify_cached_snapshot(&empty_cache, &p_local).is_err());
        fs::write(sdir2.join("library.sqlite.json"), b"wrong").unwrap();
        assert!(verify_cached_snapshot(&empty_cache, &p_local).is_err());
        let mut p_local2 = p_local.clone();
        p_local2.sidecar = FileProof {
            bytes: f.sidecar_bytes.len() as u64,
            sha256: sha256_hex(&f.sidecar_bytes),
        };
        let sdir3 = empty_cache.join("snapshots").join(cache_key(&p_local2));
        fs::create_dir_all(&sdir3).unwrap();
        fs::write(
            sdir3.join("pin.json"),
            serde_json::to_vec(&p_local2).unwrap(),
        )
        .unwrap();
        fs::write(sdir3.join("library.sqlite"), &f.database).unwrap();
        fs::write(sdir3.join("library.sqlite.json"), &f.sidecar_bytes).unwrap();
        fs::create_dir_all(sdir3.join("release.json")).unwrap();
        assert!(verify_cached_snapshot(&empty_cache, &p_local2).is_err());
        fs::remove_dir_all(&empty_cache).unwrap();

        // assert_selection with matching db but mismatched sidecar
        let mismatch_lib_dir = f.base.join("mis-sidecar");
        fs::create_dir_all(&mismatch_lib_dir).unwrap();
        let mis_lib = mismatch_lib_dir.join("library.sqlite");
        fs::write(&mis_lib, &f.database).unwrap();
        fs::write(mismatch_lib_dir.join("library.sqlite.json"), b"{").unwrap();
        let mut p_match_db = pin_ok.clone();
        p_match_db.database = proof_db.clone();
        assert!(
            assert_selection(
                &SnapshotOptions {
                    task_dir: task_v.to_str().unwrap(),
                    cache_dir: None,
                    version: None,
                    library: Some(mis_lib.to_str().unwrap()),
                    library_sha256: None,
                    offline_flag: false,
                    reader: None,
                },
                &p_match_db,
                &home
            )
            .is_err()
        );
        // local_selection with invalid sidecar JSON
        assert!(
            local_selection(
                &SnapshotOptions {
                    task_dir: task_v.to_str().unwrap(),
                    cache_dir: None,
                    version: None,
                    library: Some(mis_lib.to_str().unwrap()),
                    library_sha256: Some(&f.lib_sha),
                    offline_flag: false,
                    reader: None,
                },
                &home
            )
            .is_err()
        );

        // ensure_pcr_snapshot with retained pin + conflicting version, and retained pin + corrupt cache, and online fail, and unowned cache
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: task_v.to_str().unwrap(),
                    cache_dir: Some(f.cache.to_str().unwrap()),
                    version: Some("9.9.9"),
                    library: None,
                    library_sha256: None,
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &err_http
            )
            .is_err()
        );
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: task_v.to_str().unwrap(),
                    cache_dir: Some(bad_cache.to_str().unwrap()),
                    version: None,
                    library: None,
                    library_sha256: None,
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &err_http
            )
            .is_err()
        );
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: f.base.join("t-online-fail").to_str().unwrap(),
                    cache_dir: Some(f.cache.to_str().unwrap()),
                    version: None,
                    library: None,
                    library_sha256: None,
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &err_http
            )
            .is_err()
        );
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: f.base.join("t-unowned").to_str().unwrap(),
                    cache_dir: Some(bad_cache.to_str().unwrap()),
                    version: None,
                    library: Some(f.lib_path.to_str().unwrap()),
                    library_sha256: Some(&f.lib_sha),
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &err_http
            )
            .is_err()
        );
        // ensure_pcr_snapshot when target_dir exists in cache but is corrupted
        let c_corrupt = f.base.join("c-corrupt");
        let t_seed = f.base.join("t-seed");
        let r_seed = ensure_pcr_snapshot(
            &SnapshotOptions {
                task_dir: t_seed.to_str().unwrap(),
                cache_dir: Some(c_corrupt.to_str().unwrap()),
                version: None,
                library: Some(f.lib_path.to_str().unwrap()),
                library_sha256: Some(&f.lib_sha),
                offline_flag: false,
                reader: None,
            },
            &env,
            "linux",
            false,
            &err_http,
        )
        .unwrap();
        let seed_dir = r_seed.library.unwrap().parent().unwrap().to_path_buf();
        fs::write(seed_dir.join("library.sqlite"), b"corrupt").unwrap();
        assert!(
            ensure_pcr_snapshot(
                &SnapshotOptions {
                    task_dir: f.base.join("t-seed2").to_str().unwrap(),
                    cache_dir: Some(c_corrupt.to_str().unwrap()),
                    version: None,
                    library: Some(f.lib_path.to_str().unwrap()),
                    library_sha256: Some(&f.lib_sha),
                    offline_flag: false,
                    reader: None,
                },
                &env,
                "linux",
                false,
                &err_http
            )
            .is_err()
        );
        // offline_selection with corrupted cached snapshot
        assert!(offline_selection(&c_corrupt, None, &reader).is_err());

        // selected_pcr_tool with unreadable stored tool & bind_pcr_tool with unreadable selected tool
        let bad_tool_sel = ToolSelection {
            root: f
                .base
                .join("missing-tool-dir")
                .to_string_lossy()
                .into_owned(),
            ..tool_sel.clone()
        };
        let t_bad_stored = f.base.join("t-bad-stored");
        fs::create_dir_all(&t_bad_stored).unwrap();
        fs::write(
            t_bad_stored.join(TOOL_LOCK),
            serde_json::to_string(&bad_tool_sel).unwrap(),
        )
        .unwrap();
        assert!(selected_pcr_tool(t_bad_stored.to_str().unwrap(), None, &home).is_err());
        assert!(bind_pcr_tool(&opts_v, &bad_tool_sel, &env, "linux").is_err());
        // pcr_integrity_verified & run_pinned_pcr when snapshot cache is bad
        let opts_v_bad_cache = SnapshotOptions {
            cache_dir: Some(bad_cache.to_str().unwrap()),
            ..opts_v
        };
        assert!(pcr_integrity_verified(&opts_v_bad_cache, &tool_sel, &env, "linux").is_err());
        assert!(
            run_pinned_pcr(
                &opts_v_bad_cache,
                &s_args(&["guidance"]),
                &env,
                "linux",
                &fail_verify_runner,
                true
            )
            .is_err()
        );
        // verify_pinned_pcr_integrity when inspect_pcr_snapshot fails AND when run_pinned_pcr fails (no tool bound)
        assert!(
            verify_pinned_pcr_integrity(
                &opts_v_bad_cache,
                &tool_sel,
                &env,
                "linux",
                &fail_verify_runner
            )
            .is_err()
        );
        let t_no_tool = f.base.join("t-no-tool-verify");
        let opts_no_t = SnapshotOptions {
            task_dir: t_no_tool.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(f.lib_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        ensure_pcr_snapshot(&opts_no_t, &env, "linux", false, &err_http).unwrap();
        assert!(
            verify_pinned_pcr_integrity(&opts_no_t, &tool_sel, &env, "linux", &fail_verify_runner)
                .is_err()
        );
        // run_pcr_command ensure failing inside bind_pcr_tool (incompatible tool for retained pin)
        let t_incompat = f.base.join("t-incompat");
        let opts_t_inc = SnapshotOptions {
            task_dir: t_incompat.to_str().unwrap(),
            cache_dir: Some(f.cache.to_str().unwrap()),
            version: None,
            library: Some(f.lib_path.to_str().unwrap()),
            library_sha256: Some(&f.lib_sha),
            offline_flag: false,
            reader: None,
        };
        ensure_pcr_snapshot(&opts_t_inc, &env, "linux", false, &err_http).unwrap();
        let tool_incompat = f.base.join("tool-incompat");
        fs::create_dir_all(&tool_incompat).unwrap();
        fs::write(
            tool_incompat.join("package.json"),
            serde_json::to_string(&f.manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            tool_incompat.join("product-release.json"),
            serde_json::to_string(&f.release["identity"]).unwrap(),
        )
        .unwrap();
        fs::write(tool_incompat.join("entry.js"), "export {};").unwrap();
        fs::write(
            tool_incompat.join("reader-capabilities.json"),
            r#"{"schema":1,"kind":"pcr-reader-capabilities","libraryFormats":[2],"projectionContracts":["1"],"commandProtocol":1}"#,
        )
        .unwrap();
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "snapshot",
                    "ensure",
                    "--task-dir",
                    t_incompat.to_str().unwrap(),
                    "--cache-dir",
                    f.cache.to_str().unwrap(),
                    "--tool-root",
                    tool_incompat.to_str().unwrap(),
                ]),
                &ctx_fail
            )
            .exit_code,
            2
        );

        // Gate 3 Decision 3C: distribution_url nodejs.org / registry.npmjs.org + global offline routing to native offline cache
        assert!(
            distribution_url(
                "https://nodejs.org/dist/v24.19.0/node-v24.19.0-linux-x64.tar.gz",
                false
            )
            .is_ok()
        );
        assert!(distribution_url("https://nodejs.org/bad/path", false).is_err());
        assert!(
            distribution_url(
                "https://registry.npmjs.org/@tiangong-lca/cli/-/cli-0.5.0.tgz",
                false
            )
            .is_ok()
        );
        assert!(distribution_url("https://registry.npmjs.org/bad/pkg.tgz", false).is_err());
        let t_off_global = f.base.join("t-off-global");
        fs::create_dir_all(&t_off_global).unwrap();
        let ctx_global_off = PcrCommandContext {
            env: &env,
            offline: true,
            emit_json_stdout: true,
            platform: "linux",
            http_transport: &err_http,
            process_runner: &fail_verify_runner,
        };
        let off_global_res = run_pcr_command(
            &s_args(&[
                "snapshot",
                "ensure",
                "--task-dir",
                t_off_global.to_str().unwrap(),
                "--cache-dir",
                f.cache.to_str().unwrap(),
                "--json",
            ]),
            &ctx_global_off,
        );
        assert_eq!(off_global_res.exit_code, 0, "{}", off_global_res.stderr);
        assert!(off_global_res.stdout.contains("\"offline-cache\""));
        assert_eq!(
            run_pcr_command(
                &s_args(&[
                    "exec",
                    "--task-dir",
                    t_off_global.to_str().unwrap(),
                    "--",
                    "--version"
                ]),
                &ctx_global_off,
            )
            .exit_code,
            2
        );

        let _ = fs::remove_dir_all(&f.base);
    }
}
