use crate::envelope::{AppError, sha256_hex};
use crate::pcr::{
    FileProof, RuntimeFileFact, cache_path, canonical_cache_root, distribution_url,
    download_runtime_archive, env_get_ci, hash_runtime_file, is_lower_hex, mkdir_private,
    normalize_display_path, parse_json_bytes, parse_u64_exact, read_bounded_stream,
    resolve_home_dir, runtime_err, write_once,
};
use crate::supabase_http::{HttpTransport, with_state_file_lock};
use crate::{CLI_VERSION, CliResult, cli_failure};
use flate2::read::GzDecoder;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

const RUNTIME_DESCRIPTOR_SCHEMA: &str = "tiangong-lca.cli-runtime-descriptor.v1";
const RUNTIME_MANIFEST_SCHEMA: &str = "tiangong-lca.runtime-manifest.v1";
const RUNTIME_BOOTSTRAP_PROTOCOL: &str = "tiangong-lca.runtime-bootstrap.v1";
const RUNTIME_ARCHIVE_FORMAT: &str = "tar-gzip-ustar-v1";
const RUNTIME_HOST_CONTEXT_PROTOCOL: &str = "tiangong-lca.runtime-host.v1";
const RUNTIME_CACHE_MARKER: &[u8] = b"{\"schema\":\"tiangong-lca.runtime-cache.v1\"}\n";
const RUNTIME_COMPONENT_RECEIPT_SCHEMA: &str = "tiangong-lca.runtime-component.v1";
const RUNTIME_STATUS_SCHEMA: &str = "tiangong-lca.runtime-status.v1";
const RUNTIME_LEASE_SCHEMA: &str = "tiangong-lca.runtime-lease.v1";
const RUNTIME_LEASE_RELEASE_SCHEMA: &str = "tiangong-lca.runtime-lease-release.v1";
const RUNTIME_PRUNE_SCHEMA: &str = "tiangong-lca.runtime-prune.v1";

const MANIFEST_MAX_BYTES: usize = 32 * 1024 * 1024;
const CACHE_RECORD_LIMIT: usize = 1024 * 1024;
const FILE_MAX_BYTES: u64 = 512 * 1024 * 1024;
const UNPACKED_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const EXEC_MAX_BUFFER: usize = 16 * 1024 * 1024;

const RUNTIME_PLATFORMS: &[&str] = &["linux-x64", "linux-arm64", "darwin-arm64", "win32-x64"];

const SYSTEM_ENV_KEYS: &[&str] = &[
    "PATH",
    "Path",
    "PATHEXT",
    "SystemRoot",
    "SYSTEMROOT",
    "WINDIR",
    "ComSpec",
    "COMSPEC",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TZ",
];

const AUTH_ENV_KEYS: &[&str] = &[
    "TIANGONG_LCA_API_BASE_URL",
    "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY",
    "TIANGONG_LCA_OAUTH_CLIENT_ID",
    "TIANGONG_LCA_OAUTH_REDIRECT_URI",
    "TIANGONG_LCA_REGION",
    "TIANGONG_LCA_AUTH_MODE",
    "TIANGONG_LCA_SESSION_FILE",
    "TIANGONG_LCA_DISABLE_SESSION_CACHE",
    "TIANGONG_LCA_FORCE_REAUTH",
    "TIANGONG_LCA_ACCESS_TOKEN",
];

const DESCRIBE_HELP: &str = concat!(
    "Usage: tiangong-lca runtime describe [--json] | ensure | status | prune | lease-release | exec\n\n",
    "Describe the installed CLI binary and runtime identity. No authentication, user env file or download.\n",
);

const MANAGED_HELP: &str = concat!(
    "Usage: tiangong-lca runtime ensure|status|prune --manifest <file> --manifest-sha256 <trusted-sha256> [--cache-dir <absolute-dir>] [--json]\n",
    "ensure accepts --lease <id> --lease-owner <non-secret-owner>. prune requires --apply.\n",
    "lease-release requires --lease and --lease-owner. No authentication or task state is created.\n",
);

const EXEC_HELP: &str = "Usage: tiangong-lca runtime exec --manifest <file> --manifest-sha256 <trusted-sha256> --entry <id> --cwd <work-directory> [--cache-dir <dir>] [--lease <id> --lease-owner <owner>] -- <application argv>\n";

// --- Contract structs in EXACT JS property order for byte-identical contentHash / JSON ---

#[derive(Clone, Serialize)]
struct ComponentArchive {
    format: &'static str,
    url: String,
    bytes: u64,
    sha256: String,
}

#[derive(Clone, Serialize)]
struct ComponentFile {
    path: String,
    bytes: u64,
    sha256: String,
    mode: u32,
}

#[derive(Clone, Serialize)]
struct RuntimeComponent {
    id: String,
    version: String,
    platform: String,
    archive: ComponentArchive,
    files: Vec<ComponentFile>,
    content_sha256: String,
    production_lock: String,
    sbom: String,
    licenses: Vec<String>,
    provenance: Vec<String>,
    protocols: Vec<String>,
    asset_fingerprints: Map<String, Value>,
}

#[derive(Clone)]
struct MinimumHost {
    os_release: String,
    glibc: Option<String>,
}

#[derive(Clone)]
struct ComponentPathRef {
    component: String,
    path: String,
}

#[derive(Clone)]
enum LaunchArg {
    Literal(String),
    Component(ComponentPathRef),
}

#[derive(Clone)]
struct RuntimeLaunch {
    id: String,
    platform: String,
    executable: ComponentPathRef,
    environment: String,
    context_protocol: Option<String>,
    argv: Vec<LaunchArg>,
}

#[derive(Clone)]
struct RuntimeManifest {
    minimum_hosts: BTreeMap<String, MinimumHost>,
    components: Vec<RuntimeComponent>,
    launches: Vec<RuntimeLaunch>,
}

#[derive(Clone)]
struct TrustedRuntimeManifest {
    sha256: String,
    raw_bytes: Vec<u8>,
    manifest: RuntimeManifest,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeHost {
    pub platform: String,
    pub os_release: String,
    pub glibc: Option<String>,
}

#[derive(Serialize)]
struct ComponentReceipt {
    schema: &'static str,
    key: String,
    archive_sha256: String,
    content_sha256: String,
}

#[derive(Serialize)]
struct RuntimeLease {
    schema: &'static str,
    id: String,
    owner: String,
    components: Vec<String>,
}

#[derive(Serialize)]
struct RuntimeComponentStatus {
    id: String,
    version: String,
    key: String,
    status: &'static str,
    root: String,
    reason: Option<String>,
}

#[derive(Serialize)]
struct RuntimeManagerReport {
    schema: &'static str,
    manifest_sha256: String,
    platform: String,
    status: &'static str,
    components: Vec<RuntimeComponentStatus>,
}

#[derive(Serialize)]
struct RuntimePruneReport {
    schema: &'static str,
    removed: Vec<String>,
    retained: Vec<String>,
}

#[derive(Serialize)]
struct RuntimeLeaseReleaseReport {
    schema: &'static str,
    released: bool,
}

#[derive(Serialize)]
struct DescriptorPackage {
    name: &'static str,
    version: &'static str,
    root: String,
    manifest_sha256: String,
}

#[derive(Serialize)]
struct DescriptorBinary {
    executable: String,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize)]
struct DescriptorCommand {
    executable: String,
    argv: Vec<String>,
}

#[derive(Serialize)]
struct CliRuntimeDescriptor {
    schema: &'static str,
    scope: &'static str,
    package: DescriptorPackage,
    platform: String,
    binary: DescriptorBinary,
    command: DescriptorCommand,
    files: Vec<RuntimeFileFact>,
    content_sha256: String,
}

// --- Core helpers ---

fn content_hash<T: Serialize>(value: &T) -> String {
    sha256_hex(serde_json::to_string(value).unwrap().as_bytes())
}

fn component_key(component: &RuntimeComponent) -> String {
    content_hash(component)
}

fn write_failed_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_WRITE_FAILED",
        "Runtime artifact could not be written completely.",
    )
}

fn comp_path_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_COMPONENT_PATH",
        "Component directories cannot be links.",
    )
}

fn lease_invalid_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_LEASE_INVALID",
        "Unknown lease record prevents cache pruning.",
    )
}

fn prune_unowned_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_PRUNE_UNOWNED",
        "Unknown files must be preserved instead of pruned.",
    )
}

fn cache_record_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_CACHE_RECORD",
        "Runtime cache record must be a bounded regular file.",
    )
}

fn archive_trunc_err(_: std::io::Error) -> AppError {
    runtime_err(
        "RUNTIME_ARCHIVE_TRUNCATED",
        "Runtime archive ended before its declared content.",
    )
}

fn invalid_manifest(label: &str) -> AppError {
    runtime_err(
        "RUNTIME_MANIFEST_INVALID",
        format!("Runtime manifest has invalid {label}."),
    )
}

fn req_obj<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a Map<String, Value>, AppError> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_manifest(label))
}

fn req_exact_keys(map: &Map<String, Value>, keys: &[&str], label: &str) -> Result<(), AppError> {
    if map.len() != keys.len() || keys.iter().any(|k| !map.contains_key(*k)) {
        return Err(invalid_manifest(label));
    }
    Ok(())
}

fn req_text(value: Option<&Value>, label: &str, max: usize) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(invalid_manifest(label));
    };
    if s.is_empty()
        || s.chars().count() > max
        || s.chars().any(|c| (c as u32) < 32 || (c as u32) == 127)
    {
        return Err(invalid_manifest(label));
    }
    Ok(s.to_string())
}

fn req_id(value: Option<&Value>) -> Result<String, AppError> {
    let s = req_text(value, "identifier", 64)?;
    let bytes = s.as_bytes();
    let valid_first = matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9');
    let valid_rest = bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if !valid_first || !valid_rest {
        return Err(invalid_manifest("identifier"));
    }
    Ok(s)
}

fn is_exact_semver(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        })
}

fn req_version(value: Option<&Value>) -> Result<String, AppError> {
    let s = req_text(value, "version", 40)?;
    if !is_exact_semver(&s) {
        return Err(invalid_manifest("exact stable version"));
    }
    Ok(s)
}

fn req_sha(value: Option<&Value>) -> Result<String, AppError> {
    let s = req_text(value, "SHA-256", 64)?;
    if !is_lower_hex(&s, 64) {
        return Err(invalid_manifest("SHA-256"));
    }
    Ok(s)
}

fn req_int(value: Option<&Value>, max: u64, min: u64) -> Result<u64, AppError> {
    let Some(n) = parse_u64_exact(value) else {
        return Err(invalid_manifest("bounded integer"));
    };
    if n < min || n > max {
        return Err(invalid_manifest("bounded integer"));
    }
    Ok(n)
}

fn req_array(value: Option<&Value>, max: usize, min: usize) -> Result<&[Value], AppError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Err(invalid_manifest("bounded array"));
    };
    if arr.len() < min || arr.len() > max {
        return Err(invalid_manifest("bounded array"));
    }
    Ok(arr)
}

fn req_platform(value: Option<&Value>) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(invalid_manifest("platform"));
    };
    if !RUNTIME_PLATFORMS.contains(&s) {
        return Err(invalid_manifest("platform"));
    }
    Ok(s.to_string())
}

fn req_unique(values: &[String], label: &str) -> Result<(), AppError> {
    let mut seen = BTreeSet::new();
    for v in values {
        if !seen.insert(v.as_str()) {
            return Err(invalid_manifest(&format!("duplicate {label}")));
        }
    }
    Ok(())
}

fn is_windows_reserved_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("");
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && matches!(lower.as_bytes()[3], b'1'..=b'9'))
}

fn is_sensitive_path_segment(part: &str) -> bool {
    let lower = part.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || matches!(lower.as_str(), ".git" | ".npmrc" | ".ssh")
}

fn req_relative_file(value: Option<&Value>) -> Result<String, AppError> {
    let s = req_text(value, "portable file path", 255)?;
    if s.len() > 255 || s.contains('\\') || s.contains(':') || s.starts_with('/') {
        return Err(invalid_manifest("portable file path"));
    }
    let segments: Vec<&str> = s.split('/').collect();
    for part in &segments {
        if part.is_empty()
            || *part == "."
            || *part == ".."
            || is_sensitive_path_segment(part)
            || part.ends_with('.')
            || part.ends_with(' ')
            || is_windows_reserved_name(part)
        {
            return Err(invalid_manifest("portable file path"));
        }
    }
    if segments.len() > 32 || segments.last().unwrap().len() > 100 {
        return Err(invalid_manifest("USTAR path"));
    }
    if s.len() > 100 {
        let can_split = (1..segments.len()).any(|i| {
            let head_len: usize = segments[..i].iter().map(|p| p.len()).sum::<usize>() + (i - 1);
            let tail_len: usize =
                segments[i..].iter().map(|p| p.len()).sum::<usize>() + (segments.len() - i - 1);
            head_len <= 155 && tail_len <= 100
        });
        if !can_split {
            return Err(invalid_manifest("USTAR path"));
        }
    }
    Ok(s)
}

fn parse_workspace_compat(value: Option<&Value>) -> Result<Vec<(String, Vec<String>)>, AppError> {
    let arr = req_array(value, 32, 0)?;
    let mut out = Vec::with_capacity(arr.len());
    let mut schemas = Vec::with_capacity(arr.len());
    for item in arr {
        let entry = req_obj(Some(item), "workspace compatibility")?;
        req_exact_keys(entry, &["schema", "features"], "workspace compatibility")?;
        let schema = req_text(entry.get("schema"), "workspace schema", 128)?;
        let feat_arr = req_array(entry.get("features"), 64, 0)?;
        let mut features = Vec::with_capacity(feat_arr.len());
        for f in feat_arr {
            features.push(req_text(Some(f), "workspace feature", 128)?);
        }
        req_unique(&features, "workspace feature")?;
        schemas.push(schema.clone());
        out.push((schema, features));
    }
    req_unique(&schemas, "workspace schema")?;
    Ok(out)
}

fn parse_component(value: &Value) -> Result<RuntimeComponent, AppError> {
    let item = req_obj(Some(value), "component")?;
    req_exact_keys(
        item,
        &[
            "id",
            "version",
            "platform",
            "archive",
            "files",
            "content_sha256",
            "production_lock",
            "sbom",
            "licenses",
            "provenance",
            "protocols",
            "asset_fingerprints",
        ],
        "component",
    )?;
    let archive_obj = req_obj(item.get("archive"), "archive")?;
    req_exact_keys(
        archive_obj,
        &["format", "url", "bytes", "sha256"],
        "archive",
    )?;
    if archive_obj.get("format").and_then(Value::as_str) != Some(RUNTIME_ARCHIVE_FORMAT) {
        return Err(invalid_manifest("archive format"));
    }
    let raw_files = req_array(item.get("files"), 50_000, 1)?;
    let mut files = Vec::with_capacity(raw_files.len());
    let mut total_bytes = 0u64;
    for entry in raw_files {
        let fobj = req_obj(Some(entry), "component file")?;
        req_exact_keys(fobj, &["path", "bytes", "sha256", "mode"], "component file")?;
        let mode_u64 =
            parse_u64_exact(fobj.get("mode")).ok_or_else(|| invalid_manifest("file mode"))?;
        if mode_u64 != 420 && mode_u64 != 493 {
            return Err(invalid_manifest("file mode"));
        }
        let bytes = req_int(fobj.get("bytes"), FILE_MAX_BYTES, 0)?;
        total_bytes = total_bytes.saturating_add(bytes);
        files.push(ComponentFile {
            path: req_relative_file(fobj.get("path"))?,
            bytes,
            sha256: req_sha(fobj.get("sha256"))?,
            mode: mode_u64 as u32,
        });
    }
    if total_bytes > UNPACKED_MAX_BYTES {
        return Err(invalid_manifest("unpacked size"));
    }
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    let lower_paths: Vec<String> = paths.iter().map(|p| p.to_lowercase()).collect();
    req_unique(&lower_paths, "case-folded file path")?;
    let mut sorted_paths = paths.clone();
    sorted_paths.sort();
    if paths != sorted_paths {
        return Err(invalid_manifest("file order"));
    }
    let lower_set: BTreeSet<&str> = lower_paths.iter().map(String::as_str).collect();
    for p in &paths {
        let parts: Vec<&str> = p.split('/').collect();
        for i in 1..parts.len() {
            let prefix = parts[..i].join("/").to_lowercase();
            if lower_set.contains(prefix.as_str()) {
                return Err(invalid_manifest("file/directory collision"));
            }
        }
    }
    let content_sha = req_sha(item.get("content_sha256"))?;
    if content_sha != content_hash(&files) {
        return Err(invalid_manifest("component content SHA-256"));
    }
    let path_set: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    let req_meta_file = |val: Option<&Value>| -> Result<String, AppError> {
        let p = req_relative_file(val)?;
        if !path_set.contains(p.as_str()) {
            return Err(invalid_manifest("metadata file reference"));
        }
        Ok(p)
    };
    let production_lock = req_meta_file(item.get("production_lock"))?;
    let sbom = req_meta_file(item.get("sbom"))?;
    let licenses: Vec<String> = req_array(item.get("licenses"), 64, 1)?
        .iter()
        .map(|v| req_meta_file(Some(v)))
        .collect::<Result<Vec<_>, _>>()?;
    let provenance: Vec<String> = req_array(item.get("provenance"), 64, 1)?
        .iter()
        .map(|v| req_meta_file(Some(v)))
        .collect::<Result<Vec<_>, _>>()?;
    req_unique(&licenses, "license")?;
    req_unique(&provenance, "provenance")?;
    let protocols: Vec<String> = req_array(item.get("protocols"), 32, 1)?
        .iter()
        .map(|v| req_text(Some(v), "component protocol", 128))
        .collect::<Result<Vec<_>, _>>()?;
    req_unique(&protocols, "protocol")?;
    let fp_obj = req_obj(item.get("asset_fingerprints"), "asset fingerprints")?;
    if fp_obj.len() > 64 {
        return Err(invalid_manifest("fingerprint count"));
    }
    let mut asset_fingerprints = Map::new();
    for (k, v) in fp_obj {
        let key_val = Value::String(k.clone());
        let valid_k = req_id(Some(&key_val))?;
        let valid_v = req_sha(Some(v))?;
        asset_fingerprints.insert(valid_k, Value::String(valid_v));
    }
    let url_raw = req_text(archive_obj.get("url"), "distribution URL", 4096)?;
    let url = distribution_url(&url_raw, false)?;
    Ok(RuntimeComponent {
        id: req_id(item.get("id"))?,
        version: req_version(item.get("version"))?,
        platform: req_platform(item.get("platform"))?,
        archive: ComponentArchive {
            format: RUNTIME_ARCHIVE_FORMAT,
            url,
            bytes: req_int(archive_obj.get("bytes"), FILE_MAX_BYTES, 1)?,
            sha256: req_sha(archive_obj.get("sha256"))?,
        },
        files,
        content_sha256: content_sha,
        production_lock,
        sbom,
        licenses,
        provenance,
        protocols,
        asset_fingerprints,
    })
}

fn parse_component_path_ref(
    value: Option<&Value>,
    components: &[RuntimeComponent],
    target_platform: &str,
    executable: bool,
) -> Result<ComponentPathRef, AppError> {
    let entry = req_obj(value, "component path")?;
    req_exact_keys(entry, &["component", "path"], "component path")?;
    let cid = req_id(entry.get("component"))?;
    let file = req_relative_file(entry.get("path"))?;
    let fact = components
        .iter()
        .find(|c| c.platform == target_platform && c.id == cid)
        .and_then(|c| c.files.iter().find(|f| f.path == file));
    if fact.is_none_or(|f| executable && f.mode != 493) {
        return Err(invalid_manifest("launch file reference"));
    }
    Ok(ComponentPathRef {
        component: cid,
        path: file,
    })
}

fn parse_runtime_manifest(value: &Value) -> Result<RuntimeManifest, AppError> {
    let item = req_obj(Some(value), "manifest")?;
    req_exact_keys(
        item,
        &[
            "schema",
            "bootstrap_protocol",
            "product",
            "minimum_hosts",
            "workspace",
            "components",
            "launches",
        ],
        "manifest",
    )?;
    if item.get("schema").and_then(Value::as_str) != Some(RUNTIME_MANIFEST_SCHEMA)
        || item.get("bootstrap_protocol").and_then(Value::as_str)
            != Some(RUNTIME_BOOTSTRAP_PROTOCOL)
    {
        return Err(invalid_manifest("manifest protocol version"));
    }
    let product = req_obj(item.get("product"), "product")?;
    req_exact_keys(product, &["id", "version"], "product")?;
    let _ = req_id(product.get("id"))?;
    let _ = req_version(product.get("version"))?;
    let workspace = req_obj(item.get("workspace"), "workspace")?;
    req_exact_keys(workspace, &["read", "write"], "workspace")?;
    let ws_read = parse_workspace_compat(workspace.get("read"))?;
    let ws_write = parse_workspace_compat(workspace.get("write"))?;
    for (w_schema, w_feats) in &ws_write {
        let covered = ws_read.iter().any(|(r_schema, r_feats)| {
            r_schema == w_schema && w_feats.iter().all(|f| r_feats.contains(f))
        });
        if !covered {
            return Err(invalid_manifest("write compatibility outside read support"));
        }
    }
    let components: Vec<RuntimeComponent> = req_array(item.get("components"), 128, 1)?
        .iter()
        .map(parse_component)
        .collect::<Result<Vec<_>, _>>()?;
    let comp_ids: Vec<String> = components
        .iter()
        .map(|c| format!("{}:{}", c.platform, c.id))
        .collect();
    req_unique(&comp_ids, "platform component")?;

    let min_obj = req_obj(item.get("minimum_hosts"), "minimum hosts")?;
    let mut minimum_hosts = BTreeMap::new();
    for (k, v) in min_obj {
        let target = req_platform(Some(&Value::String(k.clone())))?;
        let host = req_obj(Some(v), "minimum host")?;
        req_exact_keys(host, &["os_release", "glibc"], "minimum host")?;
        let glibc_val = host.get("glibc");
        let is_linux = target.starts_with("linux-");
        let glibc = if is_linux {
            let g = req_text(glibc_val, "glibc version", 40)?;
            let parts: Vec<&str> = g.split('.').collect();
            if parts.len() != 2
                || parts
                    .iter()
                    .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(invalid_manifest("glibc version"));
            }
            Some(g)
        } else {
            if glibc_val != Some(&Value::Null) {
                return Err(invalid_manifest("host ABI"));
            }
            None
        };
        minimum_hosts.insert(
            target,
            MinimumHost {
                os_release: req_version(host.get("os_release"))?,
                glibc,
            },
        );
    }
    let supported_platforms: BTreeSet<&str> =
        components.iter().map(|c| c.platform.as_str()).collect();
    let min_platforms: BTreeSet<&str> = minimum_hosts.keys().map(String::as_str).collect();
    if supported_platforms != min_platforms {
        return Err(invalid_manifest("host/component platform coverage"));
    }

    let raw_launches = req_array(item.get("launches"), 64, 1)?;
    let mut launches = Vec::with_capacity(raw_launches.len());
    for entry in raw_launches {
        let launch = req_obj(Some(entry), "launch")?;
        let has_context = launch.contains_key("context_protocol");
        let expected_keys: &[&str] = if has_context {
            &[
                "id",
                "platform",
                "executable",
                "environment",
                "argv",
                "context_protocol",
            ]
        } else {
            &["id", "platform", "executable", "environment", "argv"]
        };
        req_exact_keys(launch, expected_keys, "launch")?;
        let context_protocol = if has_context {
            if launch.get("context_protocol").and_then(Value::as_str)
                != Some(RUNTIME_HOST_CONTEXT_PROTOCOL)
            {
                return Err(invalid_manifest("host context protocol"));
            }
            Some(RUNTIME_HOST_CONTEXT_PROTOCOL.to_string())
        } else {
            None
        };
        let env_mode = launch
            .get("environment")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "isolated" | "cli-auth"))
            .ok_or_else(|| invalid_manifest("launch environment"))?
            .to_string();
        let target = req_platform(launch.get("platform"))?;
        let raw_argv = req_array(launch.get("argv"), 32, 0)?;
        let mut argv = Vec::with_capacity(raw_argv.len());
        for a in raw_argv {
            let aobj = req_obj(Some(a), "launch argument")?;
            if aobj.contains_key("literal") {
                req_exact_keys(aobj, &["literal"], "literal argument")?;
                argv.push(LaunchArg::Literal(req_text(
                    aobj.get("literal"),
                    "literal argument",
                    4096,
                )?));
            } else {
                argv.push(LaunchArg::Component(parse_component_path_ref(
                    Some(a),
                    &components,
                    &target,
                    false,
                )?));
            }
        }
        launches.push(RuntimeLaunch {
            id: req_id(launch.get("id"))?,
            platform: target.clone(),
            executable: parse_component_path_ref(
                launch.get("executable"),
                &components,
                &target,
                true,
            )?,
            environment: env_mode,
            context_protocol,
            argv,
        });
    }
    let launch_keys: Vec<String> = launches
        .iter()
        .map(|l| format!("{}:{}", l.platform, l.id))
        .collect();
    req_unique(&launch_keys, "platform launch")?;
    for target in &supported_platforms {
        if !launches.iter().any(|l| l.platform == *target) {
            return Err(invalid_manifest("platform launch coverage"));
        }
    }
    Ok(RuntimeManifest {
        minimum_hosts,
        components,
        launches,
    })
}

fn trust_runtime_manifest(
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<TrustedRuntimeManifest, AppError> {
    let sha_str = req_sha(Some(&Value::String(expected_sha256.to_string())))?;
    if bytes.len() > MANIFEST_MAX_BYTES || sha256_hex(bytes) != sha_str {
        return Err(runtime_err(
            "RUNTIME_MANIFEST_INTEGRITY",
            "Runtime manifest bytes do not match the independent trust anchor.",
        ));
    }
    let value = parse_json_bytes(bytes).map_err(|_| invalid_manifest("JSON"))?;
    let manifest = parse_runtime_manifest(&value)?;
    Ok(TrustedRuntimeManifest {
        sha256: sha_str,
        raw_bytes: bytes.to_vec(),
        manifest,
    })
}

fn load_trusted_runtime_manifest(
    file: &str,
    expected_sha256: &str,
) -> Result<TrustedRuntimeManifest, AppError> {
    let meta = fs::symlink_metadata(file).map_err(|_| {
        runtime_err(
            "RUNTIME_MANIFEST_FILE",
            "Runtime manifest must be a bounded regular file.",
        )
    })?;
    if !meta.file_type().is_file()
        || meta.file_type().is_symlink()
        || meta.len() > MANIFEST_MAX_BYTES as u64
    {
        return Err(runtime_err(
            "RUNTIME_MANIFEST_FILE",
            "Runtime manifest must be a bounded regular file.",
        ));
    }
    let bytes = fs::read(file).map_err(|_| {
        runtime_err(
            "RUNTIME_MANIFEST_FILE",
            "Runtime manifest must be a bounded regular file.",
        )
    })?;
    trust_runtime_manifest(&bytes, expected_sha256)
}

// --- Host detection & ABI comparison (mirrors src/lib/runtime/host.ts) ---

fn runtime_platform_label(os: &str, arch: &str) -> Result<String, AppError> {
    let label = match (os, arch) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("windows", "x86_64") => "win32-x64",
        _ => {
            return Err(runtime_err(
                "RUNTIME_PLATFORM_UNSUPPORTED",
                "Supported platforms are macOS arm64, Linux x64/arm64 and Windows x64.",
            ));
        }
    };
    Ok(label.to_string())
}

fn compare_host_versions(left: &str, right: &str) -> i32 {
    let left_parts: Vec<Option<u64>> = left
        .split(['.', '-'])
        .take(3)
        .map(|s| s.parse::<u64>().ok())
        .collect();
    if left_parts.iter().any(Option::is_none) {
        return -1;
    }
    let right_parts: Vec<u64> = right
        .split('.')
        .map(|s| s.parse::<u64>().unwrap_or(0))
        .collect();
    for i in 0..3 {
        let a = left_parts.get(i).and_then(|v| *v).unwrap_or(0);
        let b = right_parts.get(i).copied().unwrap_or(0);
        if a != b {
            return if a < b { -1 } else { 1 };
        }
    }
    0
}

#[allow(dead_code)]
fn parse_windows_ver_output(text: &str) -> String {
    if let Some(after) = text.split("[Version ").nth(1) {
        let ver = after.split(']').next().unwrap_or("").trim();
        let parts: Vec<&str> = ver.split('.').take(3).collect();
        if !parts.is_empty()
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return parts.join(".");
        }
    }
    "10.0.0".to_string()
}

#[allow(dead_code)]
fn parse_glibc_version_text(text: &str) -> Option<String> {
    for tok in text.split_whitespace().rev() {
        let parts: Vec<&str> = tok.trim_end_matches(')').split('.').collect();
        if parts.len() == 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return Some(format!("{}.{}", parts[0], parts[1]));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn probe_glibc(cmd: &str) -> Option<String> {
    let out = Command::new(cmd).arg("GNU_LIBC_VERSION").output().ok()?;
    parse_glibc_version_text(&String::from_utf8_lossy(&out.stdout))
}

pub fn inspect_runtime_host() -> RuntimeHost {
    let platform = runtime_platform_label(std::env::consts::OS, std::env::consts::ARCH).unwrap();
    #[cfg(target_os = "linux")]
    let os_release = fs::read_to_string("/proc/sys/kernel/osrelease")
        .unwrap()
        .trim()
        .to_string();
    #[cfg(target_os = "macos")]
    let os_release =
        String::from_utf8_lossy(&Command::new("uname").arg("-r").output().unwrap().stdout)
            .trim()
            .to_string();
    #[cfg(target_os = "windows")]
    let os_release = Command::new("cmd")
        .args(["/C", "ver"])
        .output()
        .map(|o| parse_windows_ver_output(&String::from_utf8_lossy(&o.stdout)))
        .unwrap();
    #[cfg(target_os = "linux")]
    let glibc = probe_glibc("getconf");
    #[cfg(not(target_os = "linux"))]
    let glibc: Option<String> = None;
    RuntimeHost {
        platform,
        os_release,
        glibc,
    }
}

fn assert_runtime_host(
    trusted: &TrustedRuntimeManifest,
    host: &RuntimeHost,
) -> Result<(), AppError> {
    let Some(minimum) = trusted.manifest.minimum_hosts.get(&host.platform) else {
        return Err(runtime_err(
            "RUNTIME_HOST_UNSUPPORTED",
            "The selected release does not support this host OS/architecture/ABI.",
        ));
    };
    let os_ok = compare_host_versions(&host.os_release, &minimum.os_release) >= 0;
    let glibc_ok = if host.platform.starts_with("linux-") {
        match (&host.glibc, &minimum.glibc) {
            (Some(actual), Some(min_g)) => compare_host_versions(actual, min_g) >= 0,
            _ => false,
        }
    } else {
        true
    };
    if !os_ok || !glibc_ok {
        return Err(runtime_err(
            "RUNTIME_HOST_UNSUPPORTED",
            "The selected release does not support this host OS/architecture/ABI.",
        ));
    }
    Ok(())
}

// --- Runtime descriptor (standalone zero-Node Rust binary) ---

fn describe_cli_runtime_from_exe(
    exe_path: &Path,
    os: &str,
    arch: &str,
) -> Result<CliRuntimeDescriptor, AppError> {
    let platform = runtime_platform_label(os, arch)?;
    let canon_exe = fs::canonicalize(exe_path)
        .map(|p| normalize_display_path(&p))
        .map_err(|_| {
            runtime_err(
                "RUNTIME_FILE_INVALID",
                "Runtime files must be bounded regular files.",
            )
        })?;
    let exe_name = canon_exe
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let parent_dir = canon_exe.parent().unwrap().to_string_lossy().into_owned();
    let fact = hash_runtime_file(&canon_exe, &exe_name)?;
    let files = vec![fact.clone()];
    let c_hash = content_hash(&files);
    let exe_str = canon_exe.to_string_lossy().into_owned();
    Ok(CliRuntimeDescriptor {
        schema: RUNTIME_DESCRIPTOR_SCHEMA,
        scope: "cli-binary",
        package: DescriptorPackage {
            name: "@tiangong-lca/cli",
            version: CLI_VERSION,
            root: parent_dir,
            manifest_sha256: fact.sha256.clone(),
        },
        platform,
        binary: DescriptorBinary {
            executable: exe_str.clone(),
            bytes: fact.bytes,
            sha256: fact.sha256,
        },
        command: DescriptorCommand {
            executable: exe_str,
            argv: Vec::new(),
        },
        files,
        content_sha256: c_hash,
    })
}

// --- Storage & Cache ownership (mirrors src/lib/runtime/storage.ts) ---

fn default_runtime_cache(env: &BTreeMap<String, String>, os: &str) -> PathBuf {
    let home = resolve_home_dir(env);
    let base = match os {
        "macos" => home.join("Library").join("Caches"),
        "windows" => env_get_ci(env, "LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local")),
        _ => env_get_ci(env, "XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache")),
    };
    base.join("tiangong-lca").join("runtimes").join("v1")
}

fn open_runtime_cache(value: &str, create: bool, home: &Path) -> Result<PathBuf, AppError> {
    let root = canonical_cache_root(value, home)?;
    let marker_path = cache_path(&root, ".runtime-cache.json")?;
    if !marker_path.exists() {
        if let Ok(meta) = fs::symlink_metadata(&root) {
            let non_empty = meta.is_dir()
                && fs::read_dir(&root)
                    .map(|mut it| it.next().is_some())
                    .unwrap_or(true);
            if !meta.is_dir() || non_empty {
                return Err(runtime_err(
                    "RUNTIME_CACHE_UNOWNED",
                    "Existing data is not a runtime-manager cache.",
                ));
            }
        }
        if !create {
            return Ok(root);
        }
        mkdir_private(&root)
            .map_err(write_failed_err)
            .and_then(|()| write_once(&root, ".runtime-cache.json", RUNTIME_CACHE_MARKER))?;
    }
    let meta = fs::symlink_metadata(&marker_path).unwrap();
    if !meta.is_file()
        || meta.len() != RUNTIME_CACHE_MARKER.len() as u64
        || fs::read(&marker_path).ok().as_deref() != Some(RUNTIME_CACHE_MARKER)
    {
        return Err(runtime_err(
            "RUNTIME_CACHE_UNOWNED",
            "Runtime cache ownership marker is invalid.",
        ));
    }
    Ok(root)
}

fn ensure_runtime_cache(value: &str, home: &Path) -> Result<PathBuf, AppError> {
    let root = canonical_cache_root(value, home)?;
    let parent = root.parent().unwrap();
    mkdir_private(parent).map_err(write_failed_err)?;
    let init_lock = PathBuf::from(format!("{}.initialize", root.display()));
    let mut out = None;
    with_state_file_lock(
        &init_lock,
        "Runtime cache initialization",
        10_000,
        &mut || {
            out = Some(open_runtime_cache(&root.to_string_lossy(), true, home)?);
            Ok(())
        },
    )?;
    Ok(out.unwrap())
}

fn read_cache_json(root: &Path, relative: &str) -> Result<Value, AppError> {
    let file = cache_path(root, relative)?;
    let meta = fs::symlink_metadata(&file).map_err(cache_record_err)?;
    if !meta.is_file() || meta.len() > CACHE_RECORD_LIMIT as u64 {
        return Err(runtime_err(
            "RUNTIME_CACHE_RECORD",
            "Runtime cache record must be a bounded regular file.",
        ));
    }
    let bytes = fs::read(&file).map_err(cache_record_err)?;
    parse_json_bytes(&bytes).map_err(|_| {
        runtime_err(
            "RUNTIME_CACHE_RECORD",
            "Runtime cache record is not complete JSON.",
        )
    })
}

// --- Leases (mirrors src/lib/runtime/leases.ts) ---

fn runtime_lease_key(id: &str) -> Result<String, AppError> {
    let valid = req_text(Some(&Value::String(id.to_string())), "lease id", 256)?;
    Ok(content_hash(&valid))
}

fn with_runtime_lease_lock(
    root: &Path,
    op: &mut dyn FnMut() -> Result<(), AppError>,
) -> Result<(), AppError> {
    let lock = cache_path(root, "locks/leases")?;
    with_state_file_lock(&lock, "Runtime component lease mutation", 10_000, op)
}

fn list_dir_names(
    dir: &Path,
    err: fn(std::io::Error) -> AppError,
) -> Result<Vec<String>, AppError> {
    Ok(fs::read_dir(dir)
        .map_err(err)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect())
}

fn read_runtime_lease(root: &Path, key: &str) -> Result<RuntimeLease, AppError> {
    let _ = req_sha(Some(&Value::String(key.to_string())))?;
    let raw = read_cache_json(root, &format!("leases/{key}.json"))?;
    let obj = req_obj(Some(&raw), "lease")?;
    req_exact_keys(obj, &["schema", "id", "owner", "components"], "lease")?;
    if obj.get("schema").and_then(Value::as_str) != Some(RUNTIME_LEASE_SCHEMA) {
        return Err(runtime_err(
            "RUNTIME_LEASE_INVALID",
            "Unknown runtime lease schema.",
        ));
    }
    let id = req_text(obj.get("id"), "lease id", 256)?;
    let owner = req_text(obj.get("owner"), "lease owner", 4096)?;
    let comp_arr = req_array(obj.get("components"), 128, 1)?;
    let mut components = Vec::with_capacity(comp_arr.len());
    for c in comp_arr {
        components.push(req_sha(Some(c))?);
    }
    req_unique(&components, "lease component")?;
    if content_hash(&id) != key {
        return Err(runtime_err(
            "RUNTIME_LEASE_INVALID",
            "Runtime lease identity changed.",
        ));
    }
    Ok(RuntimeLease {
        schema: RUNTIME_LEASE_SCHEMA,
        id,
        owner,
        components,
    })
}

fn acquire_runtime_lease(
    root: &Path,
    id: &str,
    owner: &str,
    components: &[String],
) -> Result<RuntimeLease, AppError> {
    let valid_id = req_text(Some(&Value::String(id.to_string())), "lease id", 256)?;
    let valid_owner = req_text(Some(&Value::String(owner.to_string())), "lease owner", 4096)?;
    if components.is_empty() || components.len() > 128 {
        return Err(invalid_manifest("bounded array"));
    }
    let mut sorted = Vec::with_capacity(components.len());
    for c in components {
        sorted.push(req_sha(Some(&Value::String(c.clone())))?);
    }
    req_unique(&sorted, "lease component")?;
    sorted.sort();
    let lease = RuntimeLease {
        schema: RUNTIME_LEASE_SCHEMA,
        id: valid_id.clone(),
        owner: valid_owner,
        components: sorted,
    };
    with_runtime_lease_lock(root, &mut || {
        let key = content_hash(&valid_id);
        let rel = format!("leases/{key}.json");
        let file = cache_path(root, &rel)?;
        if file.exists() && content_hash(&read_runtime_lease(root, &key)?) != content_hash(&lease) {
            return Err(runtime_err(
                "RUNTIME_LEASE_CONFLICT",
                "Existing lease pins another owner or component set; release it explicitly before replacement.",
            ));
        }
        let payload = format!("{}\n", serde_json::to_string(&lease).unwrap());
        write_once(root, &rel, payload.as_bytes())
    })?;
    Ok(lease)
}

fn release_runtime_lease(root: &Path, id: &str, owner: &str) -> Result<bool, AppError> {
    let key = runtime_lease_key(id)?;
    let _ = req_text(Some(&Value::String(owner.to_string())), "lease owner", 4096)?;
    let mut released = false;
    with_runtime_lease_lock(root, &mut || {
        let file = cache_path(root, &format!("leases/{key}.json"))?;
        if !file.exists() {
            return Ok(());
        }
        if read_runtime_lease(root, &key)?.owner != owner {
            return Err(runtime_err(
                "RUNTIME_LEASE_OWNER",
                "Only the same explicit lease owner can release a runtime pin.",
            ));
        }
        fs::remove_file(&file).map_err(write_failed_err)?;
        released = true;
        Ok(())
    })?;
    Ok(released)
}

fn leased_runtime_keys_with_limit(root: &Path, limit: usize) -> Result<BTreeSet<String>, AppError> {
    let dir = cache_path(root, "leases")?;
    if !dir.exists() {
        return Ok(BTreeSet::new());
    }
    let names = list_dir_names(&dir, lease_invalid_err)?;
    if names.len() > limit {
        return Err(runtime_err(
            "RUNTIME_LEASE_LIMIT",
            "Lease inventory exceeds its bound.",
        ));
    }
    let mut keys = BTreeSet::new();
    for name in names {
        let Some(stem) = name.strip_suffix(".json").filter(|s| is_lower_hex(s, 64)) else {
            return Err(runtime_err(
                "RUNTIME_LEASE_INVALID",
                "Unknown lease record prevents cache pruning.",
            ));
        };
        for comp in read_runtime_lease(root, stem)?.components {
            keys.insert(comp);
        }
    }
    Ok(keys)
}

fn leased_runtime_keys(root: &Path) -> Result<BTreeSet<String>, AppError> {
    leased_runtime_keys_with_limit(root, 10_000)
}

// --- USTAR tar.gz archive extraction (mirrors src/lib/runtime/archive.ts) ---

fn ustar_field(bytes: &[u8]) -> Result<String, AppError> {
    let end = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => {
            if bytes[pos..].iter().any(|&b| b != 0) {
                return Err(runtime_err(
                    "RUNTIME_ARCHIVE_HEADER",
                    "USTAR text padding is invalid.",
                ));
            }
            pos
        }
        None => bytes.len(),
    };
    String::from_utf8(bytes[..end].to_vec())
        .map_err(|_| runtime_err("RUNTIME_ARCHIVE_HEADER", "USTAR paths must be valid UTF-8."))
}

fn ustar_octal(bytes: &[u8]) -> Result<u64, AppError> {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], 0 | b' ') {
        end -= 1;
    }
    if end == 0 || !bytes[..end].iter().all(|b| matches!(b, b'0'..=b'7')) {
        return Err(runtime_err(
            "RUNTIME_ARCHIVE_HEADER",
            "USTAR numeric fields must use bounded octal.",
        ));
    }
    let s = std::str::from_utf8(&bytes[..end]).unwrap();
    u64::from_str_radix(s, 8).map_err(|_| {
        runtime_err(
            "RUNTIME_ARCHIVE_HEADER",
            "USTAR numeric fields must use bounded octal.",
        )
    })
}

fn extract_runtime_archive(
    archive: &Path,
    root: &Path,
    files: &[ComponentFile],
) -> Result<(), AppError> {
    let expected_bytes: u64 = 1024
        + files
            .iter()
            .map(|f| 512 + f.bytes.div_ceil(512) * 512)
            .sum::<u64>();
    let decoded_path = PathBuf::from(format!("{}.tar", root.display()));
    let gz_file = File::open(archive).map_err(archive_trunc_err)?;
    let mut decoder = GzDecoder::new(gz_file);
    let mut dec_out = {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&decoded_path).map_err(write_failed_err)?
    };
    let mut decoded_bytes = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    let decompress_res: Result<(), AppError> = loop {
        let n = match decoder.read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) => break Err(archive_trunc_err(e)),
        };
        decoded_bytes += n as u64;
        if decoded_bytes > expected_bytes {
            break Err(runtime_err(
                "RUNTIME_ARCHIVE_SIZE",
                "Decoded archive exceeds its exact inventory size.",
            ));
        }
        dec_out.write_all(&chunk[..n]).unwrap();
    };
    drop(dec_out);
    if let Err(err) = decompress_res {
        let _ = fs::remove_file(&decoded_path);
        return Err(err);
    }
    if decoded_bytes != expected_bytes {
        let _ = fs::remove_file(&decoded_path);
        return Err(runtime_err(
            "RUNTIME_ARCHIVE_SIZE",
            "Decoded archive size does not match its inventory.",
        ));
    }

    let extract_res = (|| -> Result<(), AppError> {
        mkdir_private(root).map_err(write_failed_err)?;
        let mut tar = File::open(&decoded_path).unwrap();
        let mut copy_buf = vec![0u8; 64 * 1024];
        for file in files {
            let mut header = [0u8; 512];
            tar.read_exact(&mut header).unwrap();
            let checksum = ustar_octal(&header[148..156])?;
            let mut unsigned = header;
            unsigned[148..156].fill(b' ');
            let sum: u64 = unsigned.iter().map(|&b| b as u64).sum();
            if sum != checksum
                || &header[257..263] != b"ustar\0"
                || &header[263..265] != b"00"
                || !matches!(header[156], 0 | b'0')
            {
                return Err(runtime_err(
                    "RUNTIME_ARCHIVE_HEADER",
                    "Runtime archives require regular-file USTAR entries only.",
                ));
            }
            let prefix = ustar_field(&header[345..500])?;
            let name = ustar_field(&header[0..100])?;
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let mode = ustar_octal(&header[100..108])?;
            let size = ustar_octal(&header[124..136])?;
            let linkname = ustar_field(&header[157..257])?;
            if relative != file.path
                || mode != file.mode as u64
                || size != file.bytes
                || !linkname.is_empty()
            {
                return Err(runtime_err(
                    "RUNTIME_ARCHIVE_ENTRY",
                    "Archive path, mode or size differs from its trusted inventory.",
                ));
            }
            let output = cache_path(root, &file.path)?;
            let mut out = mkdir_private(output.parent().unwrap())
                .and_then(|()| {
                    let mut opts = OpenOptions::new();
                    opts.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        opts.mode(0o600);
                    }
                    opts.open(&output)
                })
                .map_err(write_failed_err)?;
            let mut hasher = Sha256::new();
            let mut remaining = file.bytes;
            while remaining > 0 {
                let take = (copy_buf.len() as u64).min(remaining) as usize;
                tar.read_exact(&mut copy_buf[..take]).unwrap();
                hasher.update(&copy_buf[..take]);
                out.write_all(&copy_buf[..take]).unwrap();
                remaining -= take as u64;
            }
            out.sync_all().unwrap();
            drop(out);
            let actual_sha = format!("{:x}", hasher.finalize());
            if actual_sha != file.sha256 {
                return Err(runtime_err(
                    "RUNTIME_ARCHIVE_INTEGRITY",
                    "An extracted file does not match its trusted SHA-256.",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&output, fs::Permissions::from_mode(file.mode));
            }
            let padding = ((512 - (file.bytes % 512)) % 512) as usize;
            if padding > 0 {
                let mut pad = vec![0u8; padding];
                tar.read_exact(&mut pad).unwrap();
                if pad.iter().any(|&b| b != 0) {
                    return Err(runtime_err(
                        "RUNTIME_ARCHIVE_PADDING",
                        "USTAR file padding must be empty.",
                    ));
                }
            }
        }
        let mut trailer = [0u8; 1024];
        tar.read_exact(&mut trailer).unwrap();
        if trailer.iter().any(|&b| b != 0) {
            return Err(runtime_err(
                "RUNTIME_ARCHIVE_TRAILING",
                "Runtime archive has unexpected entries or trailing content.",
            ));
        }
        Ok(())
    })();
    let _ = fs::remove_file(&decoded_path);
    extract_res
}

// --- Component verification, inspection, ensure & prune (mirrors src/lib/runtime/manager.ts) ---

fn component_receipt(component: &RuntimeComponent) -> ComponentReceipt {
    ComponentReceipt {
        schema: RUNTIME_COMPONENT_RECEIPT_SCHEMA,
        key: component_key(component),
        archive_sha256: component.archive.sha256.clone(),
        content_sha256: component.content_sha256.clone(),
    }
}

fn verify_runtime_component(
    root: &Path,
    component: &RuntimeComponent,
    platform: &str,
) -> Result<(), AppError> {
    let expected: BTreeMap<&str, &ComponentFile> = component
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut count = 0usize;
    fn walk(
        root: &Path,
        dir: &Path,
        relative: &str,
        expected: &BTreeMap<&str, &ComponentFile>,
        platform: &str,
        count: &mut usize,
    ) -> Result<(), AppError> {
        let meta = fs::symlink_metadata(dir).map_err(comp_path_err)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(runtime_err(
                "RUNTIME_COMPONENT_PATH",
                "Component directories cannot be links.",
            ));
        }
        for name in list_dir_names(dir, comp_path_err)? {
            let file_rel = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            let target = cache_path(root, &file_rel)?;
            let item = fs::symlink_metadata(&target).unwrap();
            if item.is_dir() {
                walk(root, &target, &file_rel, expected, platform, count)?;
            } else {
                let Some(exp) = expected.get(file_rel.as_str()) else {
                    return Err(runtime_err(
                        "RUNTIME_COMPONENT_EXTRA",
                        "Component contains an unregistered file.",
                    ));
                };
                let actual = hash_runtime_file(&target, &file_rel)?;
                #[cfg(unix)]
                let mode_bad = {
                    use std::os::unix::fs::PermissionsExt;
                    platform != "win32-x64" && (item.permissions().mode() & 0o777) != exp.mode
                };
                #[cfg(not(unix))]
                let mode_bad = {
                    let _ = platform;
                    false
                };
                if actual.bytes != exp.bytes || actual.sha256 != exp.sha256 || mode_bad {
                    return Err(runtime_err(
                        "RUNTIME_COMPONENT_CHANGED",
                        "Component file bytes, digest or executable mode changed.",
                    ));
                }
                *count += 1;
            }
        }
        Ok(())
    }
    walk(root, root, "", &expected, platform, &mut count)?;
    if count != component.files.len() {
        return Err(runtime_err(
            "RUNTIME_COMPONENT_MISSING",
            "Component inventory is incomplete.",
        ));
    }
    Ok(())
}

fn inspect_component(
    cache: &Path,
    component: &RuntimeComponent,
    platform: &str,
) -> RuntimeComponentStatus {
    let key = component_key(component);
    let rel = format!("components/{key}");
    let root_path = cache.join("components").join(&key).join("root");
    let root_str = root_path.to_string_lossy().into_owned();
    let check = (|| -> Result<&'static str, AppError> {
        let comp_dir = cache_path(cache, &rel)?;
        if !comp_dir.exists() {
            return Ok("missing");
        }
        for name in list_dir_names(&comp_dir, comp_path_err)? {
            if name != "root" && name != "receipt.json" {
                return Err(runtime_err(
                    "RUNTIME_COMPONENT_EXTRA",
                    "Component installation directory contains unknown data.",
                ));
            }
        }
        let receipt_path = cache_path(cache, &format!("{rel}/receipt.json"))?;
        if !receipt_path.exists() {
            return Ok("unverified");
        }
        let existing_receipt = read_cache_json(cache, &format!("{rel}/receipt.json"))?;
        if content_hash(&existing_receipt) != content_hash(&component_receipt(component)) {
            return Err(runtime_err(
                "RUNTIME_RECEIPT_CHANGED",
                "Component installation receipt does not match the selected manifest.",
            ));
        }
        let root_checked = cache_path(cache, &format!("{rel}/root"))?;
        verify_runtime_component(&root_checked, component, platform)?;
        Ok("ready")
    })();
    match check {
        Ok("missing") => RuntimeComponentStatus {
            id: component.id.clone(),
            version: component.version.clone(),
            key,
            status: "missing",
            root: root_str,
            reason: None,
        },
        Ok("unverified") => RuntimeComponentStatus {
            id: component.id.clone(),
            version: component.version.clone(),
            key,
            status: "unverified",
            root: root_str,
            reason: Some("runtime_install_incomplete".to_string()),
        },
        Ok(_) => RuntimeComponentStatus {
            id: component.id.clone(),
            version: component.version.clone(),
            key,
            status: "ready",
            root: root_str,
            reason: None,
        },
        Err(err) => RuntimeComponentStatus {
            id: component.id.clone(),
            version: component.version.clone(),
            key,
            status: "corrupt",
            root: root_str,
            reason: Some(err.code),
        },
    }
}

fn select_host_components<'a>(
    trusted: &'a TrustedRuntimeManifest,
    host: &RuntimeHost,
) -> Result<Vec<&'a RuntimeComponent>, AppError> {
    assert_runtime_host(trusted, host)?;
    Ok(trusted
        .manifest
        .components
        .iter()
        .filter(|c| c.platform == host.platform)
        .collect())
}

fn inspect_runtime_components(
    trusted: &TrustedRuntimeManifest,
    cache_dir: &str,
    host: &RuntimeHost,
    home: &Path,
) -> Result<RuntimeManagerReport, AppError> {
    let components = select_host_components(trusted, host)?;
    let cache = open_runtime_cache(cache_dir, false, home)?;
    let states: Vec<RuntimeComponentStatus> = components
        .iter()
        .map(|c| inspect_component(&cache, c, &host.platform))
        .collect();
    let status = if states.iter().all(|s| s.status == "ready") {
        "ready"
    } else if states
        .iter()
        .any(|s| s.status == "corrupt" || s.status == "unverified")
    {
        "blocked"
    } else {
        "missing"
    };
    Ok(RuntimeManagerReport {
        schema: RUNTIME_STATUS_SCHEMA,
        manifest_sha256: trusted.sha256.clone(),
        platform: host.platform.clone(),
        status,
        components: states,
    })
}

fn install_component(
    cache: &Path,
    component: &RuntimeComponent,
    platform: &str,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<(), AppError> {
    let key = component_key(component);
    let lock = cache_path(cache, &format!("locks/{key}"))?;
    with_state_file_lock(&lock, "Runtime component installation", 30_000, &mut || {
        let state = inspect_component(cache, component, platform);
        if state.status == "ready" {
            return Ok(());
        }
        let target = cache_path(cache, &format!("components/{key}"))?;
        if state.status == "unverified" {
            let payload = format!(
                "{}\n",
                serde_json::to_string(&component_receipt(component)).unwrap()
            );
            return verify_runtime_component(Path::new(&state.root), component, platform).and_then(
                |()| {
                    write_once(
                        cache,
                        &format!("components/{key}/receipt.json"),
                        payload.as_bytes(),
                    )
                },
            );
        }
        if state.status == "corrupt" {
            return Err(runtime_err(
                "RUNTIME_CACHE_CORRUPT",
                "A selected cached component is corrupt; preserve active leases and prune it explicitly.",
            ));
        }
        static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = cache_path(cache, &format!("tmp/{key}-{}-{seq}", std::process::id()))?;
        mkdir_private(&staging).map_err(write_failed_err)?;
        let install_res = (|| -> Result<(), AppError> {
            let archive = staging.join("component.tar.gz");
            let proof = FileProof {
                bytes: component.archive.bytes,
                sha256: component.archive.sha256.clone(),
            };
            download_runtime_archive(&component.archive.url, &proof, &archive, transport, offline)?;
            let staged_root = staging.join("root");
            extract_runtime_archive(&archive, &staged_root, &component.files)
                .and_then(|()| verify_runtime_component(&staged_root, component, platform))?;
            let _ = fs::remove_file(&archive);
            let receipt_bytes = format!(
                "{}\n",
                serde_json::to_string(&component_receipt(component)).unwrap()
            );
            write_once(&staging, "receipt.json", receipt_bytes.as_bytes()).and_then(|()| {
                mkdir_private(target.parent().unwrap())
                    .and_then(|()| fs::rename(&staging, &target))
                    .map_err(write_failed_err)
            })
        })();
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        install_res
    })
}

fn ensure_runtime_components(
    trusted: &TrustedRuntimeManifest,
    cache_dir: &str,
    host: &RuntimeHost,
    lease: Option<(&str, &str)>,
    home: &Path,
    offline: bool,
    transport: &dyn HttpTransport,
) -> Result<RuntimeManagerReport, AppError> {
    let components = select_host_components(trusted, host)?;
    let cache = ensure_runtime_cache(cache_dir, home)?;
    if let Some((lease_id, lease_owner)) = lease {
        let keys: Vec<String> = components.iter().map(|c| component_key(c)).collect();
        acquire_runtime_lease(&cache, lease_id, lease_owner, &keys)?;
    }
    for comp in &components {
        install_component(&cache, comp, &host.platform, offline, transport)?;
    }
    inspect_runtime_components(trusted, &cache.to_string_lossy(), host, home)
}

fn prune_runtime_components(
    trusted: &TrustedRuntimeManifest,
    cache_dir: &str,
    host: &RuntimeHost,
    home: &Path,
) -> Result<RuntimePruneReport, AppError> {
    let components = select_host_components(trusted, host)?;
    let cache = open_runtime_cache(cache_dir, false, home)?;
    if !cache.join(".runtime-cache.json").exists() {
        return Ok(RuntimePruneReport {
            schema: RUNTIME_PRUNE_SCHEMA,
            removed: Vec::new(),
            retained: Vec::new(),
        });
    }
    let mut report = None;
    with_runtime_lease_lock(&cache, &mut || {
        let pinned = leased_runtime_keys(&cache)?;
        let mut removed = Vec::new();
        let mut retained = Vec::new();
        for comp in &components {
            let key = component_key(comp);
            if pinned.contains(&key) {
                retained.push(key);
                continue;
            }
            let comp_lock = cache_path(&cache, &format!("locks/{key}"))?;
            with_state_file_lock(
                &comp_lock,
                "Explicit unused runtime pruning",
                10_000,
                &mut || {
                    let target = cache_path(&cache, &format!("components/{key}"))?;
                    if !target.exists() {
                        return Ok(());
                    }
                    for name in list_dir_names(&target, prune_unowned_err)? {
                        if name != "root" && name != "receipt.json" {
                            return Err(runtime_err(
                                "RUNTIME_PRUNE_UNOWNED",
                                "Unknown files must be preserved instead of pruned.",
                            ));
                        }
                    }
                    let existing = read_cache_json(
                        &cache,
                        &format!("components/{key}/receipt.json"),
                    )
                    .map_err(|_| {
                        runtime_err(
                            "RUNTIME_PRUNE_UNOWNED",
                            "Only an installation with its exact ownership receipt can be pruned.",
                        )
                    })?;
                    if content_hash(&existing) != content_hash(&component_receipt(comp)) {
                        return Err(runtime_err(
                            "RUNTIME_PRUNE_UNOWNED",
                            "Only an installation with its exact ownership receipt can be pruned.",
                        ));
                    }
                    fs::remove_dir_all(&target).map_err(write_failed_err)?;
                    removed.push(key.clone());
                    Ok(())
                },
            )?;
        }
        report = Some(RuntimePruneReport {
            schema: RUNTIME_PRUNE_SCHEMA,
            removed,
            retained,
        });
        Ok(())
    })?;
    Ok(report.unwrap())
}

// --- Execution, work directory, env filtering & host-context IPC protocol ---

fn runtime_child_environment(
    source: &BTreeMap<String, String>,
    mode: &str,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in SYSTEM_ENV_KEYS {
        if let Some(val) = source.get(*key) {
            out.insert((*key).to_string(), val.clone());
        }
    }
    if mode == "cli-auth" {
        for key in AUTH_ENV_KEYS {
            if let Some(val) = source.get(*key) {
                out.insert((*key).to_string(), val.clone());
            }
        }
    }
    out
}

fn runtime_work_directory(value: &str) -> Result<PathBuf, AppError> {
    let p = Path::new(value);
    if !p.is_absolute() || !fs::metadata(p).is_ok_and(|m| m.is_dir()) {
        return Err(runtime_err(
            "RUNTIME_LAUNCH_CWD",
            "Runtime launch requires an explicit existing work directory.",
        ));
    }
    fs::canonicalize(p)
        .map(|c| normalize_display_path(&c))
        .map_err(write_failed_err)
}

fn is_path_inside(child: &Path, parent: &Path) -> bool {
    let mut c_comps = child.components();
    for p_comp in parent.components() {
        if c_comps.next() != Some(p_comp) {
            return false;
        }
    }
    true
}

fn assert_work_directory_outside_install(cwd: &Path, cache: &Path) -> Result<(), AppError> {
    let portable = cwd
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    let in_skills = portable
        .split('/')
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| matches!(w[0], ".agents" | ".codex") && w[1] == "skills");
    if is_path_inside(cwd, cache) || in_skills {
        return Err(runtime_err(
            "RUNTIME_LAUNCH_CWD",
            "A runtime cache or installed skill cannot be used as the work directory.",
        ));
    }
    Ok(())
}

fn is_credential_flag(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("--") else {
        return false;
    };
    let name = rest.split('=').next().unwrap_or("");
    matches!(
        name,
        "username"
            | "password"
            | "api-key"
            | "access-token"
            | "refresh-token"
            | "authorization-code"
            | "oauth-code"
    )
}

fn validate_application_argv(argv: &[String]) -> Result<(), AppError> {
    if argv.len() > 512
        || argv.iter().any(|arg| {
            arg.contains('\0') || arg.chars().count() > 32_768 || is_credential_flag(arg)
        })
    {
        return Err(runtime_err(
            "RUNTIME_LAUNCH_ARGUMENT",
            "Runtime argv must be bounded and contain no credential arguments.",
        ));
    }
    Ok(())
}

// --- Host Context IPC protocol (`tiangong-lca.runtime-host.v1`) ---

#[cfg_attr(not(unix), allow(dead_code))]
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn host_context_err(reason: &str) -> AppError {
    AppError::cli(
        "RUNTIME_HOST_CONTEXT",
        format!("Runtime host context {reason}."),
        1,
    )
}

#[cfg_attr(not(unix), allow(dead_code))]
fn validate_binding_frame(
    val: &Value,
    expected_kind: &str,
    parent_pid: u32,
    child_pid: u32,
    expected_nonce: Option<&str>,
) -> Result<String, AppError> {
    let obj = val
        .as_object()
        .ok_or_else(|| host_context_err("message must be an object"))?;
    let expected_keys = ["schema", "kind", "nonce", "parent_pid", "child_pid"];
    if obj.len() != expected_keys.len() || expected_keys.iter().any(|k| !obj.contains_key(*k)) {
        return Err(host_context_err("message has unexpected fields"));
    }
    let schema = obj.get("schema").and_then(Value::as_str);
    let kind = obj.get("kind").and_then(Value::as_str);
    let nonce = obj.get("nonce").and_then(Value::as_str);
    let p_pid = parse_u64_exact(obj.get("parent_pid"));
    let c_pid = parse_u64_exact(obj.get("child_pid"));
    let nonce_ok = match (nonce, expected_nonce) {
        (Some(n), None) => is_lower_hex(n, 64),
        (Some(n), Some(exp)) => n == exp,
        _ => false,
    };
    if schema != Some(RUNTIME_HOST_CONTEXT_PROTOCOL)
        || kind != Some(expected_kind)
        || !nonce_ok
        || p_pid != Some(parent_pid as u64)
        || c_pid != Some(child_pid as u64)
    {
        return Err(host_context_err(if expected_nonce.is_none() {
            "request is not bound to this child"
        } else {
            "message belongs to another handshake"
        }));
    }
    Ok(nonce.unwrap().to_string())
}

#[cfg_attr(not(unix), allow(dead_code))]
pub struct RuntimeHostContextPayload<'a> {
    manifest_bytes: &'a [u8],
    manifest_sha256: &'a str,
    cache_dir: &'a str,
    cwd: &'a str,
    entry: &'a str,
}

#[cfg_attr(not(unix), allow(dead_code))]
trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

#[cfg_attr(not(unix), allow(dead_code))]
fn read_ipc_line(reader: &mut dyn Read) -> Result<Option<Value>, AppError> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = reader
            .read(&mut byte)
            .map_err(|_| host_context_err("transport failed"))?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        buf.push(byte[0]);
        if buf.len() > 64 * 1024 {
            return Err(host_context_err("message exceeds its wire bound"));
        }
    }
    serde_json::from_slice::<Value>(&buf)
        .map(Some)
        .map_err(|_| host_context_err("message must be an object"))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn serve_runtime_host_context_stream(
    stream: &mut dyn ReadWrite,
    parent_pid: u32,
    child_pid: u32,
    payload: &RuntimeHostContextPayload<'_>,
) -> Result<(), AppError> {
    let req_val = read_ipc_line(stream)?
        .ok_or_else(|| host_context_err("channel closed before acceptance"))?;
    let nonce = validate_binding_frame(&req_val, "request", parent_pid, child_pid, None)?;
    let ctx_msg = json!({
        "schema": RUNTIME_HOST_CONTEXT_PROTOCOL,
        "kind": "context",
        "nonce": nonce,
        "parent_pid": parent_pid,
        "child_pid": child_pid,
        "manifest_base64": base64_encode(payload.manifest_bytes),
        "manifest_sha256": payload.manifest_sha256,
        "cache_dir": payload.cache_dir,
        "cwd": payload.cwd,
        "entry": payload.entry,
    });
    writeln!(stream, "{}", serde_json::to_string(&ctx_msg).unwrap())
        .and_then(|()| stream.flush())
        .map_err(|_| host_context_err("transport failed"))?;

    let accept_val = read_ipc_line(stream)?
        .ok_or_else(|| host_context_err("channel closed before acceptance"))?;
    let _ = validate_binding_frame(&accept_val, "accept", parent_pid, child_pid, Some(&nonce))?;

    let ready_msg = json!({
        "schema": RUNTIME_HOST_CONTEXT_PROTOCOL,
        "kind": "ready",
        "nonce": nonce,
        "parent_pid": parent_pid,
        "child_pid": child_pid,
    });
    writeln!(stream, "{}", serde_json::to_string(&ready_msg).unwrap())
        .and_then(|()| stream.flush())
        .map_err(|_| host_context_err("transport failed"))?;

    if read_ipc_line(stream)?.is_some() {
        return Err(host_context_err("message is repeated or out of order"));
    }
    Ok(())
}

// --- Process runner trait ---

pub struct RuntimeExecOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<AppError>,
}

pub trait RuntimeProcessRunner {
    fn spawn(
        &self,
        executable: &Path,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        host_context: Option<&RuntimeHostContextPayload<'_>>,
    ) -> RuntimeExecOutput;
}

pub struct SystemRuntimeProcessRunner;

impl SystemRuntimeProcessRunner {
    fn spawn_with_limit(
        &self,
        executable: &Path,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        host_context: Option<&RuntimeHostContextPayload<'_>>,
        limit: usize,
    ) -> RuntimeExecOutput {
        let mut cmd = Command::new(executable);
        cmd.args(argv)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        let ipc_parent = if host_context.is_some() {
            use std::os::unix::io::AsRawFd;
            use std::os::unix::net::UnixStream;
            unsafe extern "C" {
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_SETFD: i32 = 2;
            let (parent_sock, child_sock) = UnixStream::pair().unwrap();
            let child_fd = child_sock.as_raw_fd();
            // Clear FD_CLOEXEC so the child inherits NODE_CHANNEL_FD.
            let _ = unsafe { fcntl(child_fd, F_SETFD, 0) };
            cmd.env("NODE_CHANNEL_FD", child_fd.to_string());
            cmd.env("NODE_CHANNEL_SERIALIZATION_MODE", "json");
            Some((parent_sock, child_sock))
        } else {
            None
        };

        #[cfg(not(unix))]
        if host_context.is_some() {
            return RuntimeExecOutput {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                error: Some(host_context_err("channel is unavailable")),
            };
        }

        let Ok(mut child) = cmd.spawn() else {
            return RuntimeExecOutput {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                error: Some(AppError::cli(
                    "RUNTIME_LAUNCH_FAILED",
                    "Runtime executable could not be started.",
                    1,
                )),
            };
        };

        #[cfg(unix)]
        let ipc_thread = if let (Some((mut parent_sock, child_sock)), Some(ctx)) =
            (ipc_parent, host_context)
        {
            drop(child_sock);
            let _ = parent_sock.set_read_timeout(Some(std::time::Duration::from_secs(30)));
            let _ = parent_sock.set_write_timeout(Some(std::time::Duration::from_secs(30)));
            let parent_pid = std::process::id();
            let child_pid = child.id();
            let owned_bytes = ctx.manifest_bytes.to_vec();
            let owned_sha = ctx.manifest_sha256.to_string();
            let owned_cache = ctx.cache_dir.to_string();
            let owned_cwd = ctx.cwd.to_string();
            let owned_entry = ctx.entry.to_string();
            Some(thread::spawn(move || {
                let payload = RuntimeHostContextPayload {
                    manifest_bytes: &owned_bytes,
                    manifest_sha256: &owned_sha,
                    cache_dir: &owned_cache,
                    cwd: &owned_cwd,
                    entry: &owned_entry,
                };
                serve_runtime_host_context_stream(&mut parent_sock, parent_pid, child_pid, &payload)
            }))
        } else {
            None
        };

        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stderr_pipe = child.stderr.take().unwrap();
        let t_out = thread::spawn(move || read_bounded_stream(&mut stdout_pipe, limit));
        let t_err = thread::spawn(move || read_bounded_stream(&mut stderr_pipe, limit));
        let out_res = t_out.join().unwrap_or(Err(()));
        let err_res = t_err.join().unwrap_or(Err(()));

        #[cfg(unix)]
        let ipc_err = ipc_thread.and_then(|h| h.join().ok()).and_then(Result::err);
        #[cfg(not(unix))]
        let ipc_err: Option<AppError> = None;

        if out_res.is_err() || err_res.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return RuntimeExecOutput {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                error: Some(AppError::cli(
                    "RUNTIME_OUTPUT_OVERFLOW",
                    "Runtime output exceeded its bound.",
                    1,
                )),
            };
        }
        let exit = child.wait().ok();
        RuntimeExecOutput {
            status: exit.and_then(|s| s.code()),
            stdout: String::from_utf8_lossy(&out_res.unwrap()).into_owned(),
            stderr: String::from_utf8_lossy(&err_res.unwrap()).into_owned(),
            error: ipc_err,
        }
    }
}

impl RuntimeProcessRunner for SystemRuntimeProcessRunner {
    fn spawn(
        &self,
        executable: &Path,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        host_context: Option<&RuntimeHostContextPayload<'_>>,
    ) -> RuntimeExecOutput {
        self.spawn_with_limit(executable, argv, cwd, env, host_context, EXEC_MAX_BUFFER)
    }
}

struct ExecLeaseGuard<'a> {
    cache: &'a Path,
    lease_id: String,
    owner: String,
}

impl Drop for ExecLeaseGuard<'_> {
    fn drop(&mut self) {
        if self.cache.join(".runtime-cache.json").exists() {
            let _ = release_runtime_lease(self.cache, &self.lease_id, &self.owner);
        }
    }
}

fn verify_launch_artifact(
    cache: &Path,
    comp: &RuntimeComponent,
    rel_path: &str,
) -> Result<PathBuf, AppError> {
    let file = comp.files.iter().find(|f| f.path == rel_path).unwrap();
    let full = cache_path(
        cache,
        &format!("components/{}/root/{rel_path}", component_key(comp)),
    )?;
    let actual = hash_runtime_file(&full, rel_path)?;
    if actual.bytes != file.bytes || actual.sha256 != file.sha256 {
        return Err(runtime_err(
            "RUNTIME_LAUNCH_CHANGED",
            "Runtime changed before launch.",
        ));
    }
    Ok(full)
}

#[allow(clippy::too_many_arguments)]
fn execute_runtime_launch(
    trusted: &TrustedRuntimeManifest,
    entry: &str,
    cwd_raw: &str,
    cache_dir_raw: &str,
    application_argv: &[String],
    explicit_lease: Option<(&str, &str)>,
    host: &RuntimeHost,
    ctx: &RuntimeCommandContext<'_>,
) -> Result<RuntimeExecOutput, AppError> {
    let Some(launch) = trusted
        .manifest
        .launches
        .iter()
        .find(|l| l.id == entry && l.platform == host.platform)
    else {
        return Err(runtime_err(
            "RUNTIME_LAUNCH_UNKNOWN",
            "Selected runtime entry is not declared for this host.",
        ));
    };
    validate_application_argv(application_argv)?;
    let cwd = runtime_work_directory(cwd_raw)?;
    let home = resolve_home_dir(ctx.env);
    let cache = open_runtime_cache(cache_dir_raw, false, &home)?;
    assert_work_directory_outside_install(&cwd, &cache)?;
    static EXEC_SEQ: AtomicU64 = AtomicU64::new(1);
    let exec_lease_id = format!(
        "execution-{}-{}",
        std::process::id(),
        EXEC_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let exec_lease_owner = format!("runtime-execution:{}", std::process::id());
    let _guard = ExecLeaseGuard {
        cache: &cache,
        lease_id: exec_lease_id.clone(),
        owner: exec_lease_owner.clone(),
    };

    let cache_str = cache.to_string_lossy().into_owned();
    let _ = ensure_runtime_components(
        trusted,
        &cache_str,
        host,
        Some((&exec_lease_id, &exec_lease_owner)),
        &home,
        ctx.offline,
        ctx.http_transport,
    )?;
    if let Some((lid, lowner)) = explicit_lease {
        let keys: Vec<String> = trusted
            .manifest
            .components
            .iter()
            .filter(|c| c.platform == host.platform)
            .map(component_key)
            .collect();
        acquire_runtime_lease(&cache, lid, lowner, &keys)?;
    }
    resolve_and_spawn_launch(
        trusted,
        launch,
        &cache,
        &cache_str,
        &cwd,
        application_argv,
        host,
        ctx,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_and_spawn_launch(
    trusted: &TrustedRuntimeManifest,
    launch: &RuntimeLaunch,
    cache: &Path,
    cache_str: &str,
    cwd: &Path,
    application_argv: &[String],
    host: &RuntimeHost,
    ctx: &RuntimeCommandContext<'_>,
) -> Result<RuntimeExecOutput, AppError> {
    let resolve_ref = |r: &ComponentPathRef| -> Result<PathBuf, AppError> {
        let comp = trusted
            .manifest
            .components
            .iter()
            .find(|c| c.id == r.component && c.platform == host.platform)
            .unwrap();
        verify_launch_artifact(cache, comp, &r.path)
    };
    let program = resolve_ref(&launch.executable)?;
    let mut final_argv = Vec::with_capacity(launch.argv.len() + application_argv.len());
    for arg in &launch.argv {
        match arg {
            LaunchArg::Literal(lit) => final_argv.push(lit.clone()),
            LaunchArg::Component(r) => {
                final_argv.push(resolve_ref(r)?.to_string_lossy().into_owned());
            }
        }
    }
    final_argv.extend_from_slice(application_argv);
    let child_env = runtime_child_environment(ctx.env, &launch.environment);
    let cwd_str = cwd.to_string_lossy().into_owned();
    let host_payload = launch
        .context_protocol
        .as_ref()
        .map(|_| RuntimeHostContextPayload {
            manifest_bytes: &trusted.raw_bytes,
            manifest_sha256: &trusted.sha256,
            cache_dir: cache_str,
            cwd: &cwd_str,
            entry: &launch.id,
        });
    Ok(ctx.process_runner.spawn(
        &program,
        &final_argv,
        cwd,
        &child_env,
        host_payload.as_ref(),
    ))
}

// --- CLI flag parsing & top-level command dispatch ---

pub struct RuntimeCommandContext<'a> {
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub emit_json_stdout: bool,
    pub os: &'a str,
    pub arch: &'a str,
    pub current_exe: Option<&'a Path>,
    pub host_override: Option<&'a RuntimeHost>,
    pub http_transport: &'a dyn HttpTransport,
    pub process_runner: &'a dyn RuntimeProcessRunner,
}

fn parse_named_flags(
    args: &[String],
    bool_flags: &[&str],
    str_flags: &[&str],
    err_msg: &str,
) -> Result<(BTreeSet<String>, BTreeMap<String, String>), AppError> {
    let mut bools = BTreeSet::new();
    let mut strs = BTreeMap::new();
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" && bool_flags.contains(&"help") {
            bools.insert("help".to_string());
            i += 1;
            continue;
        }
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(AppError::cli("RUNTIME_ARGUMENT_INVALID", err_msg, 2));
        };
        let (name, inline) = match rest.split_once('=') {
            Some((k, v)) => (k, Some(v.to_string())),
            None => (rest, None),
        };
        if bool_flags.contains(&name) {
            if inline.is_some() {
                return Err(AppError::cli("RUNTIME_ARGUMENT_INVALID", err_msg, 2));
            }
            bools.insert(name.to_string());
            i += 1;
            continue;
        }
        if str_flags.contains(&name) {
            let val = match inline {
                Some(v) => v,
                None => {
                    i += 1;
                    let Some(next) = args.get(i) else {
                        return Err(AppError::cli("RUNTIME_ARGUMENT_INVALID", err_msg, 2));
                    };
                    next.clone()
                }
            };
            strs.insert(name.to_string(), val);
            i += 1;
            continue;
        }
        return Err(AppError::cli("RUNTIME_ARGUMENT_INVALID", err_msg, 2));
    }
    Ok((bools, strs))
}

fn resolve_host(ctx: &RuntimeCommandContext<'_>) -> RuntimeHost {
    match ctx.host_override {
        Some(h) => h.clone(),
        None => inspect_runtime_host(),
    }
}

fn run_runtime_inner(
    args: &[String],
    ctx: &RuntimeCommandContext<'_>,
) -> Result<CliResult, AppError> {
    let subcommand = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    let rest = if subcommand.is_some() {
        &args[1..]
    } else {
        args
    };

    if subcommand == Some("exec") {
        let sep = rest.iter().position(|a| a == "--");
        let (flag_slice, app_argv) = match sep {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, &[][..]),
        };
        let (bools, strs) = parse_named_flags(
            flag_slice,
            &["help"],
            &[
                "manifest",
                "manifest-sha256",
                "cache-dir",
                "entry",
                "cwd",
                "lease",
                "lease-owner",
            ],
            "Invalid runtime exec arguments.",
        )?;
        if bools.contains("help") {
            return Ok(CliResult {
                exit_code: 0,
                stdout: EXEC_HELP.to_string(),
                stderr: String::new(),
            });
        }
        let manifest_path = strs.get("manifest").filter(|s| !s.is_empty());
        let manifest_sha = strs.get("manifest-sha256").filter(|s| !s.is_empty());
        let entry = strs.get("entry").filter(|s| !s.is_empty());
        let cwd = strs.get("cwd").filter(|s| !s.is_empty());
        let lease_id = strs.get("lease").filter(|s| !s.is_empty());
        let lease_owner = strs.get("lease-owner").filter(|s| !s.is_empty());
        if manifest_path.is_none()
            || manifest_sha.is_none()
            || entry.is_none()
            || cwd.is_none()
            || (lease_id.is_some() != lease_owner.is_some())
        {
            return Err(AppError::cli(
                "RUNTIME_ARGUMENT_INVALID",
                "Runtime exec requires manifest, trust digest, entry and explicit work directory.",
                2,
            ));
        }
        let trusted = load_trusted_runtime_manifest(manifest_path.unwrap(), manifest_sha.unwrap())?;
        let host = resolve_host(ctx);
        let default_cache = default_runtime_cache(ctx.env, ctx.os)
            .to_string_lossy()
            .into_owned();
        let cache_dir = strs
            .get("cache-dir")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(&default_cache);
        let explicit_lease = lease_id
            .zip(lease_owner)
            .map(|(a, b)| (a.as_str(), b.as_str()));
        let output = execute_runtime_launch(
            &trusted,
            entry.unwrap(),
            cwd.unwrap(),
            cache_dir,
            app_argv,
            explicit_lease,
            &host,
            ctx,
        )?;
        let exit_code: u8 = if output.error.is_some() {
            1
        } else {
            output
                .status
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1)
        };
        let stderr = if !output.stderr.is_empty() {
            output.stderr
        } else if let Some(ref err) = output.error
            && err.code == "RUNTIME_HOST_CONTEXT"
        {
            format!("{}\n", err.message)
        } else {
            String::new()
        };
        return Ok(CliResult {
            exit_code,
            stdout: output.stdout,
            stderr,
        });
    }

    if let Some(op @ ("ensure" | "status" | "prune" | "lease-release")) = subcommand {
        let (bools, strs) = parse_named_flags(
            rest,
            &["help", "json", "apply"],
            &[
                "manifest",
                "manifest-sha256",
                "cache-dir",
                "lease",
                "lease-owner",
            ],
            "Invalid runtime management arguments.",
        )?;
        if bools.contains("help") {
            return Ok(CliResult {
                exit_code: 0,
                stdout: MANAGED_HELP.to_string(),
                stderr: String::new(),
            });
        }
        let home = resolve_home_dir(ctx.env);
        let default_cache = default_runtime_cache(ctx.env, ctx.os)
            .to_string_lossy()
            .into_owned();
        let cache_dir = strs
            .get("cache-dir")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(&default_cache);
        let manifest_path = strs.get("manifest").filter(|s| !s.is_empty());
        let manifest_sha = strs.get("manifest-sha256").filter(|s| !s.is_empty());
        let lease_id = strs.get("lease").filter(|s| !s.is_empty());
        let lease_owner = strs.get("lease-owner").filter(|s| !s.is_empty());
        let apply = bools.contains("apply");

        if op == "lease-release" {
            if lease_id.is_none()
                || lease_owner.is_none()
                || manifest_path.is_some()
                || manifest_sha.is_some()
                || apply
            {
                return Err(AppError::cli(
                    "RUNTIME_ARGUMENT_INVALID",
                    "Lease release requires only cache, lease id and owner.",
                    2,
                ));
            }
            let root = open_runtime_cache(cache_dir, false, &home)?;
            let released = if root.join(".runtime-cache.json").exists() {
                release_runtime_lease(&root, lease_id.unwrap(), lease_owner.unwrap())?
            } else {
                false
            };
            let report = RuntimeLeaseReleaseReport {
                schema: RUNTIME_LEASE_RELEASE_SCHEMA,
                released,
            };
            return Ok(CliResult {
                exit_code: 0,
                stdout: format!("{}\n", serde_json::to_string(&report).unwrap()),
                stderr: String::new(),
            });
        }

        if manifest_path.is_none()
            || manifest_sha.is_none()
            || (lease_id.is_some() != lease_owner.is_some())
            || ((lease_id.is_some() || lease_owner.is_some()) && op != "ensure")
            || (apply && op != "prune")
        {
            return Err(AppError::cli(
                "RUNTIME_ARGUMENT_INVALID",
                "Select an explicit manifest and independent digest; lease options apply only to ensure.",
                2,
            ));
        }
        let trusted = load_trusted_runtime_manifest(manifest_path.unwrap(), manifest_sha.unwrap())?;
        let host = resolve_host(ctx);
        if op == "prune" {
            if !apply {
                return Err(AppError::cli(
                    "RUNTIME_PRUNE_APPLY_REQUIRED",
                    "Pruning requires an explicit --apply for this manifest component set.",
                    2,
                ));
            }
            let report = prune_runtime_components(&trusted, cache_dir, &host, &home)?;
            return Ok(CliResult {
                exit_code: 0,
                stdout: format!("{}\n", serde_json::to_string(&report).unwrap()),
                stderr: String::new(),
            });
        }
        let report = if op == "ensure" {
            let lease_pair = lease_id
                .zip(lease_owner)
                .map(|(a, b)| (a.as_str(), b.as_str()));
            ensure_runtime_components(
                &trusted,
                cache_dir,
                &host,
                lease_pair,
                &home,
                ctx.offline,
                ctx.http_transport,
            )?
        } else {
            inspect_runtime_components(&trusted, cache_dir, &host, &home)?
        };
        let exit_code = if report.status == "ready" { 0 } else { 69 };
        let stdout = if bools.contains("json") {
            format!("{}\n", serde_json::to_string(&report).unwrap())
        } else {
            let summary: Vec<String> = report
                .components
                .iter()
                .map(|c| format!("{}@{} {}", c.id, c.version, c.status))
                .collect();
            format!("Runtime {}: {}\n", report.status, summary.join(", "))
        };
        return Ok(CliResult {
            exit_code,
            stdout,
            stderr: String::new(),
        });
    }

    let (bools, _) = parse_named_flags(
        rest,
        &["help", "json"],
        &[],
        "Runtime commands accept only their declared flags.",
    )?;
    if subcommand.is_none() || bools.contains("help") {
        return Ok(CliResult {
            exit_code: 0,
            stdout: DESCRIBE_HELP.to_string(),
            stderr: String::new(),
        });
    }
    if subcommand != Some("describe") {
        return Err(AppError::cli(
            "RUNTIME_OPERATION_UNKNOWN",
            "Unknown runtime operation.",
            2,
        ));
    }
    let owned_exe;
    let exe_path: &Path = match ctx.current_exe {
        Some(p) => p,
        None => {
            owned_exe = std::env::current_exe().unwrap();
            &owned_exe
        }
    };
    let descriptor = describe_cli_runtime_from_exe(exe_path, ctx.os, ctx.arch)?;
    let stdout = if bools.contains("json") {
        format!("{}\n", serde_json::to_string(&descriptor).unwrap())
    } else {
        format!(
            "CLI {} ({})\nExecutable {}\nContent {}\n",
            descriptor.package.version,
            descriptor.platform,
            descriptor.binary.executable,
            descriptor.content_sha256
        )
    };
    Ok(CliResult {
        exit_code: 0,
        stdout,
        stderr: String::new(),
    })
}

pub fn run_runtime_command(args: &[String], ctx: &RuntimeCommandContext<'_>) -> CliResult {
    match run_runtime_inner(args, ctx) {
        Ok(res) => res,
        Err(err) => cli_failure(
            &err.code,
            err.message,
            err.exit_code.unwrap_or(69),
            ctx.emit_json_stdout,
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::{HttpRequestOptions, RawHttpResponse};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Cursor;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-rt-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let canon = fs::canonicalize(&dir).unwrap();
        normalize_display_path(&canon)
    }

    fn s_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn build_ustar_header(path: &str, mode: u32, size: u64) -> [u8; 512] {
        let mut header = [0u8; 512];
        let (prefix, name) = if path.len() > 100 {
            let parts: Vec<&str> = path.split('/').collect();
            let mut split_pair = ("", path);
            for i in (1..parts.len()).rev() {
                let head = parts[..i].join("/");
                let tail = parts[i..].join("/");
                if head.len() <= 155 && tail.len() <= 100 {
                    let h_len = head.len();
                    split_pair = (&path[..h_len], &path[h_len + 1..]);
                    break;
                }
            }
            split_pair
        } else {
            ("", path)
        };
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        let write_oct = |buf: &mut [u8], val: u64| {
            let width = buf.len() - 1;
            let s = format!("{val:0width$o}\0");
            buf.copy_from_slice(s.as_bytes());
        };
        write_oct(&mut header[100..108], mode as u64);
        write_oct(&mut header[108..116], 0);
        write_oct(&mut header[116..124], 0);
        write_oct(&mut header[124..136], size);
        write_oct(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u64 = header.iter().map(|&b| b as u64).sum();
        let chk = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(chk.as_bytes());
        header
    }

    fn build_tar_gz(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for &(p, mode, data) in entries {
            tar.extend_from_slice(&build_ustar_header(p, mode, data.len() as u64));
            tar.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar.resize(tar.len() + pad, 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    fn make_fixture(
        dir: &Path,
        platform: &str,
        with_context: bool,
    ) -> (PathBuf, String, Vec<u8>, Value, String) {
        let tool_bytes = b"#!/bin/sh\necho ok\n".to_vec();
        let lic = b"MIT\n".to_vec();
        let lock = b"{}\n".to_vec();
        let prov = b"{}\n".to_vec();
        let sbom = b"{}\n".to_vec();
        let long_path = format!(
            "deep/{}/{}",
            "segment-aaaa-bbbb-cccc/".repeat(4).trim_end_matches('/'),
            "leaf.txt"
        );
        let long_data = b"long\n".to_vec();
        let mut raw_entries: Vec<(&str, u32, &[u8])> = vec![
            ("bin/tool", 493, &tool_bytes),
            (&long_path, 420, &long_data),
            ("metadata/license.txt", 420, &lic),
            ("metadata/production-lock.json", 420, &lock),
            ("metadata/provenance.json", 420, &prov),
            ("metadata/sbom.json", 420, &sbom),
        ];
        raw_entries.sort_by_key(|e| e.0);
        let archive = build_tar_gz(&raw_entries);
        let files: Vec<ComponentFile> = raw_entries
            .iter()
            .map(|(p, mode, data)| ComponentFile {
                path: (*p).to_string(),
                bytes: data.len() as u64,
                sha256: sha256_hex(data),
                mode: *mode,
            })
            .collect();
        let c_sha = content_hash(&files);
        let min_host = if platform.starts_with("linux-") {
            json!({ "os_release": "0.0.0", "glibc": "0.0" })
        } else {
            json!({ "os_release": "0.0.0", "glibc": null })
        };
        let mut launch = json!({
            "id": "tool",
            "platform": platform,
            "executable": { "component": "base", "path": "bin/tool" },
            "environment": "cli-auth",
            "argv": [
                { "literal": "--fixed" },
                { "component": "base", "path": "metadata/license.txt" }
            ]
        });
        if with_context {
            launch["context_protocol"] = json!(RUNTIME_HOST_CONTEXT_PROTOCOL);
        }
        let manifest = json!({
            "schema": RUNTIME_MANIFEST_SCHEMA,
            "bootstrap_protocol": RUNTIME_BOOTSTRAP_PROTOCOL,
            "product": { "id": "test-rt", "version": "1.0.0" },
            "minimum_hosts": { platform: min_host },
            "workspace": {
                "read": [{ "schema": "ws.v1", "features": ["a", "b"] }],
                "write": [{ "schema": "ws.v1", "features": ["a"] }]
            },
            "components": [{
                "id": "base",
                "version": "1.0.0",
                "platform": platform,
                "archive": {
                    "format": RUNTIME_ARCHIVE_FORMAT,
                    "url": "https://github.com/tiangong-lca/rt/releases/download/v1.0.0/base.tar.gz",
                    "bytes": archive.len(),
                    "sha256": sha256_hex(&archive)
                },
                "files": files,
                "content_sha256": c_sha,
                "production_lock": "metadata/production-lock.json",
                "sbom": "metadata/sbom.json",
                "licenses": ["metadata/license.txt"],
                "provenance": ["metadata/provenance.json"],
                "protocols": ["p.v1"],
                "asset_fingerprints": { "a": "1".repeat(64) }
            }],
            "launches": [launch]
        });
        let m_bytes = serde_json::to_vec(&manifest).unwrap();
        let m_sha = sha256_hex(&m_bytes);
        let m_path = dir.join("manifest.json");
        fs::write(&m_path, &m_bytes).unwrap();
        let trusted = trust_runtime_manifest(&m_bytes, &m_sha).unwrap();
        let comp_key = component_key(&trusted.manifest.components[0]);
        (m_path, m_sha, archive, manifest, comp_key)
    }

    struct QueueHttp(RefCell<VecDeque<Result<RawHttpResponse, AppError>>>);
    impl QueueHttp {
        fn new(items: Vec<Result<RawHttpResponse, AppError>>) -> Self {
            Self(RefCell::new(items.into()))
        }
    }
    impl HttpTransport for QueueHttp {
        fn request_raw(
            &self,
            _method: &str,
            _url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            self.0
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err(AppError::cli("MOCK_EMPTY", "empty", 1)))
        }
    }

    fn ok_bytes(body: Vec<u8>) -> Result<RawHttpResponse, AppError> {
        let mut headers = BTreeMap::new();
        headers.insert("content-length".to_string(), body.len().to_string());
        Ok(RawHttpResponse {
            status: 200,
            headers,
            body,
        })
    }

    struct MockRunner {
        response: RefCell<Option<RuntimeExecOutput>>,
        saw_context: RefCell<bool>,
        last_argv: RefCell<Vec<String>>,
        last_env: RefCell<BTreeMap<String, String>>,
    }
    impl MockRunner {
        fn with(out: RuntimeExecOutput) -> Self {
            Self {
                response: RefCell::new(Some(out)),
                saw_context: RefCell::new(false),
                last_argv: RefCell::new(Vec::new()),
                last_env: RefCell::new(BTreeMap::new()),
            }
        }
    }
    impl RuntimeProcessRunner for MockRunner {
        fn spawn(
            &self,
            _executable: &Path,
            argv: &[String],
            _cwd: &Path,
            env: &BTreeMap<String, String>,
            host_context: Option<&RuntimeHostContextPayload<'_>>,
        ) -> RuntimeExecOutput {
            *self.saw_context.borrow_mut() = host_context.is_some();
            *self.last_argv.borrow_mut() = argv.to_vec();
            *self.last_env.borrow_mut() = env.clone();
            self.response.borrow_mut().take().unwrap()
        }
    }

    struct MemDuplex {
        incoming: Cursor<Vec<u8>>,
        outgoing: Vec<u8>,
        fail_read: bool,
        fail_write: bool,
    }
    impl Read for MemDuplex {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.fail_read {
                return Err(std::io::Error::other("read fail"));
            }
            self.incoming.read(buf)
        }
    }
    impl Write for MemDuplex {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.fail_write {
                return Err(std::io::Error::other("write fail"));
            }
            self.outgoing.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn runtime_manifest_host_archive_and_ipc_cover_all_branches() {
        let dir = temp_dir("core");
        let (m_path, m_sha, archive, manifest, _key) = make_fixture(&dir, "linux-x64", true);
        let trusted = load_trusted_runtime_manifest(m_path.to_str().unwrap(), &m_sha).unwrap();
        assert_eq!(trusted.manifest.components.len(), 1);

        // Manifest validation negative branches
        assert!(
            load_trusted_runtime_manifest(dir.join("missing.json").to_str().unwrap(), &m_sha)
                .is_err()
        );
        assert!(load_trusted_runtime_manifest(dir.to_str().unwrap(), &m_sha).is_err());
        assert!(trust_runtime_manifest(b"{}", &sha256_hex(b"{}")).is_err());
        assert!(trust_runtime_manifest(b"not-json", &sha256_hex(b"not-json")).is_err());
        assert!(trust_runtime_manifest(b"{}", &"a".repeat(64)).is_err());
        assert!(trust_runtime_manifest(b"{}", "bad-sha").is_err());
        assert!(parse_runtime_manifest(&json!(123)).is_err());
        assert!(parse_runtime_manifest(&json!({"schema": "bad"})).is_err());
        assert!(req_text(Some(&json!("a\x01b")), "t", 10).is_err());
        assert!(req_id(Some(&json!("BAD"))).is_err());
        assert!(req_version(Some(&json!("01.0.0"))).is_err());
        assert!(req_int(Some(&json!("1")), 10, 0).is_err());
        assert!(req_int(Some(&json!(99)), 10, 0).is_err());
        assert!(req_array(Some(&json!("x")), 10, 0).is_err());
        assert!(req_array(Some(&json!([])), 10, 1).is_err());
        assert!(req_platform(Some(&json!(123))).is_err());
        assert!(req_platform(Some(&json!("darwin-x64"))).is_err());
        assert!(req_unique(&["a".to_string(), "a".to_string()], "x").is_err());
        for bad_path in [
            "a\\b",
            "a:b",
            "/abs",
            "a/../b",
            ".env",
            ".env.local",
            ".git/config",
            "dir/con.txt",
            "dir/com1",
            "dir/trail ",
            &format!("{}/a", "d/".repeat(32)),
            &"a".repeat(101),
            &format!("{}/{}", "a".repeat(80), "b".repeat(101)),
            &format!("{}/{}", "a".repeat(156), "b".repeat(90)),
        ] {
            assert!(
                req_relative_file(Some(&json!(bad_path))).is_err(),
                "{bad_path}"
            );
        }

        // Mutated manifest errors
        let check_bad = |mutate: &dyn Fn(&mut Value)| {
            let mut copy = manifest.clone();
            mutate(&mut copy);
            assert!(parse_runtime_manifest(&copy).is_err());
        };
        check_bad(&|m| {
            m["schema"] = json!("wrong");
        });
        check_bad(&|m| {
            m["workspace"]["write"][0]["features"] = json!(["missing"]);
        });
        check_bad(&|m| {
            m["components"][0]["archive"]["format"] = json!("zip");
        });
        check_bad(&|m| {
            m["components"][0]["files"][0]["mode"] = json!("bad");
        });
        check_bad(&|m| {
            m["components"][0]["files"][0]["mode"] = json!(400);
        });
        check_bad(&|m| {
            m["components"][0]["files"][0]["bytes"] = json!(512 * 1024 * 1024);
            m["components"][0]["files"][1]["bytes"] = json!(512 * 1024 * 1024);
            m["components"][0]["files"][2]["bytes"] = json!(512 * 1024 * 1024);
            m["components"][0]["files"][3]["bytes"] = json!(512 * 1024 * 1024);
            m["components"][0]["files"][4]["bytes"] = json!(512 * 1024 * 1024);
        });
        check_bad(&|m| {
            m["components"][0]["files"]
                .as_array_mut()
                .unwrap()
                .reverse();
        });
        check_bad(&|m| {
            m["components"][0]["files"].as_array_mut().unwrap().insert(
                0,
                json!({"path": "bin", "bytes": 1, "sha256": "1".repeat(64), "mode": 420}),
            );
        });
        check_bad(&|m| {
            m["components"][0]["content_sha256"] = json!("0".repeat(64));
        });
        check_bad(&|m| {
            m["components"][0]["sbom"] = json!("missing.json");
        });
        check_bad(&|m| {
            let fps = m["components"][0]["asset_fingerprints"]
                .as_object_mut()
                .unwrap();
            for i in 0..65 {
                fps.insert(format!("k{i}"), json!("1".repeat(64)));
            }
        });
        check_bad(&|m| {
            m["minimum_hosts"]["linux-x64"]["glibc"] = json!("bad");
        });
        check_bad(&|m| {
            m["minimum_hosts"] = json!({"darwin-arm64": {"os_release": "0.0.0", "glibc": "2.0"}});
        });
        check_bad(&|m| {
            m["minimum_hosts"] = json!({"darwin-arm64": {"os_release": "0.0.0", "glibc": null}});
        });
        check_bad(&|m| {
            m["launches"][0]["context_protocol"] = json!("wrong");
        });
        check_bad(&|m| {
            m["launches"][0]["environment"] = json!("bad");
        });
        check_bad(&|m| {
            m["launches"][0]["executable"]["path"] = json!("metadata/sbom.json");
        });
        check_bad(&|m| {
            let mut c2 = m["components"][0].clone();
            c2["platform"] = json!("darwin-arm64");
            m["components"].as_array_mut().unwrap().push(c2);
            m["minimum_hosts"]["darwin-arm64"] = json!({"os_release": "0.0.0", "glibc": null});
        });

        // Host parsing, comparison & ABI enforcement
        assert!(runtime_platform_label("linux", "x86_64").is_ok());
        assert!(runtime_platform_label("linux", "aarch64").is_ok());
        assert!(runtime_platform_label("macos", "aarch64").is_ok());
        assert!(runtime_platform_label("windows", "x86_64").is_ok());
        assert!(runtime_platform_label("macos", "x86_64").is_err());
        assert_eq!(compare_host_versions("bad", "1.0.0"), -1);
        assert_eq!(compare_host_versions("1.2.3", "1.2.3"), 0);
        assert_eq!(compare_host_versions("1.2.0", "1.3.0"), -1);
        assert_eq!(compare_host_versions("2.0.0", "1.9.9"), 1);
        assert_eq!(
            parse_windows_ver_output("Microsoft Windows [Version 10.0.26100.2894]"),
            "10.0.26100"
        );
        assert_eq!(parse_windows_ver_output("weird"), "10.0.0");
        assert_eq!(
            parse_glibc_version_text("glibc 2.39\n"),
            Some("2.39".to_string())
        );
        assert_eq!(parse_glibc_version_text("none"), None);
        assert!(!inspect_runtime_host().platform.is_empty());
        assert!(
            assert_runtime_host(
                &trusted,
                &RuntimeHost {
                    platform: "linux-x64".to_string(),
                    os_release: "6.0.0".to_string(),
                    glibc: Some("2.39".to_string())
                }
            )
            .is_ok()
        );
        assert!(
            assert_runtime_host(
                &trusted,
                &RuntimeHost {
                    platform: "darwin-arm64".to_string(),
                    os_release: "24.0.0".to_string(),
                    glibc: None
                }
            )
            .is_err()
        );
        assert!(
            assert_runtime_host(
                &trusted,
                &RuntimeHost {
                    platform: "linux-x64".to_string(),
                    os_release: "6.0.0".to_string(),
                    glibc: None
                }
            )
            .is_err()
        );
        let (_m2, _s2, _a2, _v2, _k2) = make_fixture(&dir, "darwin-arm64", false);
        let t_mac = trust_runtime_manifest(&serde_json::to_vec(&_v2).unwrap(), &_s2).unwrap();
        assert!(
            assert_runtime_host(
                &t_mac,
                &RuntimeHost {
                    platform: "darwin-arm64".to_string(),
                    os_release: "24.0.0".to_string(),
                    glibc: None
                }
            )
            .is_ok()
        );

        // USTAR archive extraction happy & negative paths
        let arch_file = dir.join("valid.tar.gz");
        fs::write(&arch_file, &archive).unwrap();
        let ext_root = dir.join("extracted");
        extract_runtime_archive(&arch_file, &ext_root, &trusted.manifest.components[0].files)
            .unwrap();
        verify_runtime_component(&ext_root, &trusted.manifest.components[0], "linux-x64").unwrap();
        assert!(ustar_field(b"abc\0x").is_err());
        assert!(ustar_field(&[0xff]).is_err());
        assert!(ustar_octal(b"").is_err());
        assert!(ustar_octal(b"999").is_err());
        assert!(ustar_octal(b"777777777777777777777777").is_err());
        assert!(
            extract_runtime_archive(
                &dir.join("missing.tar.gz"),
                &dir.join("e0"),
                &trusted.manifest.components[0].files
            )
            .is_err()
        );
        let bad_gz = dir.join("bad.tar.gz");
        fs::write(&bad_gz, b"not-gzip").unwrap();
        assert!(
            extract_runtime_archive(
                &bad_gz,
                &dir.join("e1"),
                &trusted.manifest.components[0].files
            )
            .is_err()
        );
        let gz_of = |raw: &[u8], name: &str| {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(raw).unwrap();
            let p = dir.join(name);
            fs::write(&p, enc.finish().unwrap()).unwrap();
            p
        };
        let one_file = vec![ComponentFile {
            path: "a.txt".to_string(),
            bytes: 2,
            sha256: sha256_hex(b"hi"),
            mode: 420,
        }];
        assert!(
            extract_runtime_archive(
                &gz_of(&vec![0u8; 3000], "big.tar.gz"),
                &dir.join("e2"),
                &one_file
            )
            .is_err()
        );
        assert!(
            extract_runtime_archive(
                &gz_of(&[0u8; 100], "small.tar.gz"),
                &dir.join("e3"),
                &one_file
            )
            .is_err()
        );
        let mut bad_hdr = vec![0u8; 2048];
        bad_hdr[..512].copy_from_slice(&build_ustar_header("a.txt", 420, 2));
        bad_hdr[257] = b'X';
        assert!(
            extract_runtime_archive(
                &gz_of(&bad_hdr, "badhdr.tar.gz"),
                &dir.join("e4"),
                &one_file
            )
            .is_err()
        );
        let mut bad_ent = vec![0u8; 2048];
        bad_ent[..512].copy_from_slice(&build_ustar_header("wrong.txt", 420, 2));
        assert!(
            extract_runtime_archive(
                &gz_of(&bad_ent, "badent.tar.gz"),
                &dir.join("e5"),
                &one_file
            )
            .is_err()
        );
        let mut bad_sha = vec![0u8; 2048];
        bad_sha[..512].copy_from_slice(&build_ustar_header("a.txt", 420, 2));
        bad_sha[512..514].copy_from_slice(b"NO");
        assert!(
            extract_runtime_archive(
                &gz_of(&bad_sha, "badsha.tar.gz"),
                &dir.join("e6"),
                &one_file
            )
            .is_err()
        );
        let mut bad_pad = vec![0u8; 2048];
        bad_pad[..512].copy_from_slice(&build_ustar_header("a.txt", 420, 2));
        bad_pad[512..514].copy_from_slice(b"hi");
        bad_pad[515] = 1;
        assert!(
            extract_runtime_archive(
                &gz_of(&bad_pad, "badpad.tar.gz"),
                &dir.join("e7"),
                &one_file
            )
            .is_err()
        );
        let mut bad_tr = vec![0u8; 2048];
        bad_tr[..512].copy_from_slice(&build_ustar_header("a.txt", 420, 2));
        bad_tr[512..514].copy_from_slice(b"hi");
        bad_tr[1024] = 1;
        assert!(
            extract_runtime_archive(&gz_of(&bad_tr, "badtr.tar.gz"), &dir.join("e8"), &one_file)
                .is_err()
        );

        // Base64 & Host-Context IPC protocol (happy path + all error paths)
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        let nonce = "a".repeat(64);
        let payload = RuntimeHostContextPayload {
            manifest_bytes: b"{}",
            manifest_sha256: &m_sha,
            cache_dir: "/cache",
            cwd: "/work",
            entry: "tool",
        };
        let req_line = serde_json::to_string(&json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "request", "nonce": nonce, "parent_pid": 10, "child_pid": 20})).unwrap();
        let acc_line = serde_json::to_string(&json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "accept", "nonce": nonce, "parent_pid": 10, "child_pid": 20})).unwrap();
        let mut ok_stream = MemDuplex {
            incoming: Cursor::new(format!("{req_line}\n{acc_line}\n").into_bytes()),
            outgoing: Vec::new(),
            fail_read: false,
            fail_write: false,
        };
        serve_runtime_host_context_stream(&mut ok_stream, 10, 20, &payload).unwrap();
        let sent = String::from_utf8(ok_stream.outgoing).unwrap();
        assert!(sent.contains("\"kind\":\"context\"") && sent.contains("\"kind\":\"ready\""));
        for bad_in in [
            String::new(),
            "not-json\n".to_string(),
            "123\n".to_string(),
            "{}\n".to_string(),
            format!(
                "{}\n",
                json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "request", "nonce": "bad", "parent_pid": 10, "child_pid": 20})
            ),
            format!("{req_line}\n"),
            format!(
                "{req_line}\n{}\n",
                json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "accept", "nonce": "b".repeat(64), "parent_pid": 10, "child_pid": 20})
            ),
            format!("{req_line}\n{acc_line}\n{acc_line}\n"),
        ] {
            let mut s = MemDuplex {
                incoming: Cursor::new(bad_in.into_bytes()),
                outgoing: Vec::new(),
                fail_read: false,
                fail_write: false,
            };
            assert!(serve_runtime_host_context_stream(&mut s, 10, 20, &payload).is_err());
        }
        let mut fail_r = MemDuplex {
            incoming: Cursor::new(Vec::new()),
            outgoing: Vec::new(),
            fail_read: true,
            fail_write: false,
        };
        assert!(serve_runtime_host_context_stream(&mut fail_r, 10, 20, &payload).is_err());
        let mut fail_w = MemDuplex {
            incoming: Cursor::new(format!("{req_line}\n{acc_line}\n").into_bytes()),
            outgoing: Vec::new(),
            fail_read: false,
            fail_write: true,
        };
        assert!(serve_runtime_host_context_stream(&mut fail_w, 10, 20, &payload).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_cache_leases_manager_exec_and_cli_cover_all_branches() {
        let dir = temp_dir("mgr");
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert("TIANGONG_LCA_SESSION_FILE".to_string(), "sess".to_string());
        env.insert("TIANGONG_LCA_PASSWORD".to_string(), "drop".to_string());
        let host = RuntimeHost {
            platform: "linux-x64".to_string(),
            os_release: "6.0.0".to_string(),
            glibc: Some("2.39".to_string()),
        };
        let (m_path, m_sha, archive, _manifest, comp_key) = make_fixture(&dir, "linux-x64", true);
        let cache = dir.join("cache");
        let cache_s = cache.to_string_lossy().into_owned();
        let work = dir.join("work");
        fs::create_dir_all(&work).unwrap();

        // Default cache paths across all 3 OS families + child env filtering + workdir/argv checks
        assert!(
            default_runtime_cache(&env, "macos")
                .to_string_lossy()
                .contains("Library")
        );
        assert!(
            default_runtime_cache(&env, "windows")
                .to_string_lossy()
                .contains("AppData")
        );
        assert!(
            default_runtime_cache(&env, "linux")
                .to_string_lossy()
                .contains(".cache")
        );
        assert!(
            !runtime_child_environment(&env, "isolated").contains_key("TIANGONG_LCA_SESSION_FILE")
        );
        let auth_env = runtime_child_environment(&env, "cli-auth");
        assert_eq!(
            auth_env
                .get("TIANGONG_LCA_SESSION_FILE")
                .map(String::as_str),
            Some("sess")
        );
        assert!(!auth_env.contains_key("TIANGONG_LCA_PASSWORD"));
        assert!(runtime_work_directory("relative").is_err());
        let skill_dir = dir.join(".agents").join("skills").join("s1");
        fs::create_dir_all(&skill_dir).unwrap();
        assert!(assert_work_directory_outside_install(&skill_dir, &cache).is_err());
        assert!(assert_work_directory_outside_install(&cache, &cache).is_err());
        assert!(validate_application_argv(&vec!["x".to_string(); 513]).is_err());
        assert!(validate_application_argv(&["--password=1".to_string()]).is_err());
        assert!(validate_application_argv(&["a\0b".to_string()]).is_err());

        // Cache errors: unowned non-empty dir, invalid marker, missing/corrupt/oversized cache JSON
        let non_empty = dir.join("non-empty");
        fs::create_dir_all(&non_empty).unwrap();
        fs::write(non_empty.join("x"), "1").unwrap();
        assert!(open_runtime_cache(non_empty.to_str().unwrap(), false, &home).is_err());
        let bad_marker = dir.join("bad-marker");
        fs::create_dir_all(&bad_marker).unwrap();
        fs::write(bad_marker.join(".runtime-cache.json"), "{}").unwrap();
        assert!(open_runtime_cache(bad_marker.to_str().unwrap(), false, &home).is_err());
        let rec_dir = ensure_runtime_cache(&cache_s, &home).unwrap();
        assert!(read_cache_json(&rec_dir, "missing.json").is_err());
        fs::write(rec_dir.join("bad.json"), "{").unwrap();
        assert!(read_cache_json(&rec_dir, "bad.json").is_err());
        fs::write(rec_dir.join("big.json"), vec![b' '; CACHE_RECORD_LIMIT + 1]).unwrap();
        assert!(read_cache_json(&rec_dir, "big.json").is_err());

        // Descriptor (standalone binary) + error path
        let fake_exe = dir.join("tiangong-lca");
        fs::write(&fake_exe, b"binary-bytes").unwrap();
        let desc = describe_cli_runtime_from_exe(&fake_exe, "linux", "x86_64").unwrap();
        assert_eq!(desc.scope, "cli-binary");
        assert!(
            describe_cli_runtime_from_exe(&dir.join("missing-bin"), "linux", "x86_64").is_err()
        );

        // Full CLI dispatch across all 6 subcommands!
        let run_cli =
            |args: &[&str], http: &dyn HttpTransport, runner: &dyn RuntimeProcessRunner| {
                let ctx = RuntimeCommandContext {
                    env: &env,
                    offline: false,
                    emit_json_stdout: true,
                    os: "linux",
                    arch: "x86_64",
                    current_exe: Some(&fake_exe),
                    host_override: Some(&host),
                    http_transport: http,
                    process_runner: runner,
                };
                run_runtime_command(&s_args(args), &ctx)
            };
        let empty_http = QueueHttp::new(vec![]);
        let ok_runner = MockRunner::with(RuntimeExecOutput {
            status: Some(0),
            stdout: "ran".to_string(),
            stderr: String::new(),
            error: None,
        });

        // Help, unknown op, invalid flags, describe text & json
        assert_eq!(run_cli(&[], &empty_http, &ok_runner).exit_code, 0);
        assert_eq!(run_cli(&["--help"], &empty_http, &ok_runner).exit_code, 0);
        assert_eq!(run_cli(&["-h"], &empty_http, &ok_runner).exit_code, 0);
        assert_eq!(
            run_cli(&["describe", "--json"], &empty_http, &ok_runner).exit_code,
            0
        );
        assert_eq!(run_cli(&["describe"], &empty_http, &ok_runner).exit_code, 0);
        assert_eq!(run_cli(&["future"], &empty_http, &ok_runner).exit_code, 2);
        assert_eq!(
            run_cli(&["describe", "--bad"], &empty_http, &ok_runner).exit_code,
            2
        );
        assert_eq!(
            run_cli(&["describe", "--json=1"], &empty_http, &ok_runner).exit_code,
            2
        );
        assert_eq!(
            run_cli(&["describe", "pos"], &empty_http, &ok_runner).exit_code,
            2
        );
        assert_eq!(
            run_cli(&["ensure", "--help"], &empty_http, &ok_runner).exit_code,
            0
        );
        assert_eq!(
            run_cli(&["exec", "--help"], &empty_http, &ok_runner).exit_code,
            0
        );
        assert_eq!(
            run_cli(&["ensure", "--manifest"], &empty_http, &ok_runner).exit_code,
            2
        );
        assert_eq!(run_cli(&["ensure"], &empty_http, &ok_runner).exit_code, 2);
        assert_eq!(
            run_cli(&["lease-release"], &empty_http, &ok_runner).exit_code,
            2
        );
        assert_eq!(run_cli(&["exec"], &empty_http, &ok_runner).exit_code, 2);

        // Prune & lease-release on non-existent cache
        let fresh_cache = dir.join("fresh-cache");
        let fresh_s = fresh_cache.to_string_lossy().into_owned();
        let rel_absent = run_cli(
            &[
                "lease-release",
                "--cache-dir",
                &fresh_s,
                "--lease",
                "l1",
                "--lease-owner",
                "o1",
            ],
            &empty_http,
            &ok_runner,
        );
        assert_eq!(rel_absent.exit_code, 0);
        assert!(rel_absent.stdout.contains("\"released\":false"));
        let pr_absent = run_cli(
            &[
                "prune",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--apply",
            ],
            &empty_http,
            &ok_runner,
        );
        assert_eq!(pr_absent.exit_code, 0);
        assert_eq!(
            run_cli(
                &[
                    "prune",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            2
        );

        // status missing -> 69, ensure downloads & installs -> 0, status text & json -> 0
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--json"
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            69
        );
        let dl_http = QueueHttp::new(vec![ok_bytes(archive.clone())]);
        let ens_res = run_cli(
            &[
                "ensure",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--lease=l1",
                "--lease-owner=o1",
                "--json",
            ],
            &dl_http,
            &ok_runner,
        );
        assert_eq!(ens_res.exit_code, 0, "{}", ens_res.stderr);
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            0
        );

        // Idempotent ensure + lease conflict + wrong owner release + unknown lease file
        assert_eq!(
            run_cli(
                &[
                    "ensure",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--lease",
                    "l1",
                    "--lease-owner",
                    "o1"
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_cli(
                &[
                    "ensure",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--lease",
                    "l1",
                    "--lease-owner",
                    "other"
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_cli(
                &[
                    "lease-release",
                    "--cache-dir",
                    &fresh_s,
                    "--lease",
                    "l1",
                    "--lease-owner",
                    "wrong"
                ],
                &empty_http,
                &ok_runner
            )
            .exit_code,
            69
        );
        assert!(acquire_runtime_lease(&fresh_cache, "bad-empty", "o", &[]).is_err());

        // exec happy path (with context_protocol + explicit lease + literal & component argv), error output, unknown entry
        let exec_res = run_cli(
            &[
                "exec",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--entry",
                "tool",
                "--cwd",
                work.to_str().unwrap(),
                "--lease",
                "l2",
                "--lease-owner",
                "o2",
                "--",
                "--app",
            ],
            &empty_http,
            &ok_runner,
        );
        assert_eq!(exec_res.exit_code, 0);
        assert_eq!(exec_res.stdout, "ran");
        assert!(*ok_runner.saw_context.borrow());
        assert_eq!(ok_runner.last_argv.borrow()[0], "--fixed");
        assert_eq!(ok_runner.last_argv.borrow()[2], "--app");

        let err_runner = MockRunner::with(RuntimeExecOutput {
            status: None,
            stdout: String::new(),
            stderr: String::new(),
            error: Some(host_context_err("timed out")),
        });
        let exec_err = run_cli(
            &[
                "exec",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--entry",
                "tool",
                "--cwd",
                work.to_str().unwrap(),
            ],
            &empty_http,
            &err_runner,
        );
        assert_eq!(exec_err.exit_code, 1);
        assert!(exec_err.stderr.contains("timed out"));
        assert_eq!(
            run_cli(
                &[
                    "exec",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--entry",
                    "unknown",
                    "--cwd",
                    work.to_str().unwrap()
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );

        // Prune retains while leased -> release l1 & l2 -> prune removes
        let pr_ret = run_cli(
            &[
                "prune",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--apply",
            ],
            &empty_http,
            &err_runner,
        );
        assert!(pr_ret.stdout.contains(&comp_key));
        assert_eq!(
            run_cli(
                &[
                    "lease-release",
                    "--cache-dir",
                    &fresh_s,
                    "--lease",
                    "l1",
                    "--lease-owner",
                    "o1"
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_cli(
                &[
                    "lease-release",
                    "--cache-dir",
                    &fresh_s,
                    "--lease",
                    "l2",
                    "--lease-owner",
                    "o2"
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            0
        );

        // Corrupt component inspection/ensure/prune errors: extra file, missing file, changed file, bad receipt, unverified adoption
        let comp_dir = fresh_cache.join("components").join(&comp_key);
        fs::write(comp_dir.join("extra-top"), "x").unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_cli(
                &[
                    "ensure",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_cli(
                &[
                    "prune",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--apply"
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        fs::remove_file(comp_dir.join("extra-top")).unwrap();
        // Extra file inside root
        fs::write(comp_dir.join("root").join("extra.txt"), "x").unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        fs::remove_file(comp_dir.join("root").join("extra.txt")).unwrap();
        // Tampered receipt -> corrupt & prune unowned
        let saved_receipt = fs::read(comp_dir.join("receipt.json")).unwrap();
        fs::write(comp_dir.join("receipt.json"), "{\"wrong\":true}\n").unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_cli(
                &[
                    "prune",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s,
                    "--apply"
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        // Remove receipt -> unverified -> ensure adopts it!
        fs::remove_file(comp_dir.join("receipt.json")).unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_cli(
                &[
                    "ensure",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            0
        );
        assert_eq!(
            fs::read(comp_dir.join("receipt.json")).unwrap(),
            saved_receipt
        );
        // Tamper file content & missing file in verify_runtime_component
        let sbom_file = comp_dir.join("root").join("metadata").join("sbom.json");
        fs::write(&sbom_file, "tampered").unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        fs::remove_file(&sbom_file).unwrap();
        assert_eq!(
            run_cli(
                &[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &fresh_s
                ],
                &empty_http,
                &err_runner
            )
            .exit_code,
            69
        );
        // Prune removes cleanly once receipt matches
        let pr_rm = run_cli(
            &[
                "prune",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &fresh_s,
                "--apply",
            ],
            &empty_http,
            &err_runner,
        );
        assert_eq!(pr_rm.exit_code, 0, "{}", pr_rm.stderr);
        assert!(pr_rm.stdout.contains(&comp_key));

        // Corrupt lease records
        fs::create_dir_all(fresh_cache.join("leases")).unwrap();
        let bad_lease_key = "c".repeat(64);
        fs::write(fresh_cache.join("leases").join(format!("{bad_lease_key}.json")), "{\"schema\":\"wrong\",\"id\":\"x\",\"owner\":\"y\",\"components\":[\"1111111111111111111111111111111111111111111111111111111111111111\"]}\n").unwrap();
        assert!(read_runtime_lease(&fresh_cache, &bad_lease_key).is_err());
        fs::write(fresh_cache.join("leases").join(format!("{bad_lease_key}.json")), format!("{{\"schema\":\"{RUNTIME_LEASE_SCHEMA}\",\"id\":\"other\",\"owner\":\"y\",\"components\":[\"{}\"]}}\n", "1".repeat(64))).unwrap();
        assert!(read_runtime_lease(&fresh_cache, &bad_lease_key).is_err());
        assert!(leased_runtime_keys(&fresh_cache).is_err());
        fs::write(fresh_cache.join("leases").join("bad-name.json"), "{}").unwrap();
        assert!(leased_runtime_keys(&fresh_cache).is_err());

        // Real SystemRuntimeProcessRunner spawn: missing exe, normal run, overflow, and Unix IPC
        let sys = SystemRuntimeProcessRunner;
        assert!(
            sys.spawn(&dir.join("no-such-exe"), &[], &work, &env, None)
                .error
                .is_some()
        );
        #[cfg(unix)]
        {
            let sh = Path::new("/bin/sh");
            let r_ok = sys.spawn(
                sh,
                &s_args(&["-c", "printf out; printf err >&2"]),
                &work,
                &env,
                None,
            );
            assert_eq!(r_ok.status, Some(0));
            assert_eq!(r_ok.stdout, "out");
            assert_eq!(r_ok.stderr, "err");
            let r_ov = sys.spawn_with_limit(
                sh,
                &s_args(&["-c", "printf 0123456789abcdef"]),
                &work,
                &env,
                None,
                4,
            );
            assert!(r_ov.error.is_some());
            let r_ov_err = sys.spawn_with_limit(
                sh,
                &s_args(&["-c", "printf 0123456789abcdef >&2"]),
                &work,
                &env,
                None,
                4,
            );
            assert!(r_ov_err.error.is_some());
            #[cfg(target_os = "linux")]
            assert!(probe_glibc("__nonexistent_getconf_cmd__").is_none());
            // Real Unix NODE_CHANNEL_FD handshake over UnixStream::pair()
            let ctx_payload = RuntimeHostContextPayload {
                manifest_bytes: b"{}",
                manifest_sha256: &m_sha,
                cache_dir: &fresh_s,
                cwd: work.to_str().unwrap(),
                entry: "tool",
            };
            let r_ipc_err = sys.spawn(
                sh,
                &s_args(&["-c", "exit 0"]),
                &work,
                &env,
                Some(&ctx_payload),
            );
            assert!(r_ipc_err.error.is_some());
        }
        // System describe using real current_exe & default host_override=None
        let real_ctx = RuntimeCommandContext {
            env: &env,
            offline: false,
            emit_json_stdout: true,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            current_exe: None,
            host_override: None,
            http_transport: &empty_http,
            process_runner: &sys,
        };
        assert_eq!(
            run_runtime_command(&s_args(&["describe", "--json"]), &real_ctx).exit_code,
            0
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_final_coverage_sweep() {
        let dir = temp_dir("cov-sweep");
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        let host = RuntimeHost {
            platform: "linux-x64".to_string(),
            os_release: "6.0.0".to_string(),
            glibc: Some("2.39".to_string()),
        };
        let (m_path, m_sha, archive, manifest, comp_key) = make_fixture(&dir, "linux-x64", false);
        let trusted = load_trusted_runtime_manifest(m_path.to_str().unwrap(), &m_sha).unwrap();
        let comp = &trusted.manifest.components[0];

        // 1. Direct helper & error function coverage
        assert_eq!(
            write_failed_err(std::io::Error::other("w")).code,
            "RUNTIME_WRITE_FAILED"
        );
        assert_eq!(
            comp_path_err(std::io::Error::other("c")).code,
            "RUNTIME_COMPONENT_PATH"
        );
        assert_eq!(
            lease_invalid_err(std::io::Error::other("l")).code,
            "RUNTIME_LEASE_INVALID"
        );
        assert_eq!(
            prune_unowned_err(std::io::Error::other("p")).code,
            "RUNTIME_PRUNE_UNOWNED"
        );
        assert_eq!(
            cache_record_err(std::io::Error::other("r")).code,
            "RUNTIME_CACHE_RECORD"
        );
        assert_eq!(
            archive_trunc_err(std::io::Error::other("t")).code,
            "RUNTIME_ARCHIVE_TRUNCATED"
        );
        assert_eq!(
            parse_windows_ver_output("Microsoft Windows [Version bad.x]"),
            "10.0.0"
        );
        assert!(!is_path_inside(Path::new("/a/b"), Path::new("/c/d")));
        assert!(req_text(Some(&json!(123)), "t", 10).is_err());
        assert!(req_id(Some(&json!(123))).is_err());
        assert!(req_version(Some(&json!(123))).is_err());
        assert!(req_sha(Some(&json!(123))).is_err());
        assert!(req_relative_file(Some(&json!(123))).is_err());
        assert!(
            QueueHttp::new(vec![])
                .request_raw("GET", "https://x", &[], None, HttpRequestOptions::default())
                .is_err()
        );

        // 2. Exhaustive parse_runtime_manifest / parse_component / parse_workspace_compat / parse_component_path_ref error arms
        let mut_err = |f: &dyn Fn(&mut Value)| {
            let mut copy = manifest.clone();
            f(&mut copy);
            assert!(parse_runtime_manifest(&copy).is_err());
        };
        mut_err(&|m| {
            m["product"] = json!(1);
        });
        mut_err(&|m| {
            m["product"] = json!({"id": "a"});
        });
        mut_err(&|m| {
            m["product"]["id"] = json!("BAD");
        });
        mut_err(&|m| {
            m["product"]["version"] = json!("bad");
        });
        mut_err(&|m| {
            m["workspace"] = json!(1);
        });
        mut_err(&|m| {
            m["workspace"] = json!({"read": []});
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!(1);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([1]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([{"schema": "a"}]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([{"schema": 1, "features": []}]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([{"schema": "a", "features": 1}]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([{"schema": "a", "features": [1]}]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] = json!([{"schema": "a", "features": ["x", "x"]}]);
        });
        mut_err(&|m| {
            m["workspace"]["read"] =
                json!([{"schema": "a", "features": []}, {"schema": "a", "features": []}]);
        });
        mut_err(&|m| {
            m["workspace"]["write"] = json!(1);
        });
        mut_err(&|m| {
            m["components"] = json!(1);
        });
        mut_err(&|m| {
            m["components"] = json!([1]);
        });
        mut_err(&|m| {
            m["components"][0]
                .as_object_mut()
                .unwrap()
                .shift_remove("sbom");
        });
        mut_err(&|m| {
            m["components"][0]["archive"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["archive"] = json!({"format": RUNTIME_ARCHIVE_FORMAT});
        });
        mut_err(&|m| {
            m["components"][0]["files"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["files"] = json!([1]);
        });
        mut_err(&|m| {
            m["components"][0]["files"] = json!([{"path": "a"}]);
        });
        mut_err(&|m| {
            m["components"][0]["files"][0]["bytes"] = json!(-1);
        });
        mut_err(&|m| {
            m["components"][0]["files"][0]["path"] = json!("/bad");
        });
        mut_err(&|m| {
            m["components"][0]["files"][0]["sha256"] = json!("bad");
        });
        mut_err(&|m| {
            let mut f0 = m["components"][0]["files"][0].clone();
            f0["path"] = json!("BIN/TOOL");
            m["components"][0]["files"].as_array_mut().unwrap().push(f0);
        });
        mut_err(&|m| {
            m["components"][0]["content_sha256"] = json!("bad");
        });
        mut_err(&|m| {
            m["components"][0]["production_lock"] = json!("/bad");
        });
        mut_err(&|m| {
            m["components"][0]["production_lock"] = json!("missing.json");
        });
        mut_err(&|m| {
            m["components"][0]["licenses"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["licenses"] = json!(["missing.txt"]);
        });
        mut_err(&|m| {
            m["components"][0]["licenses"] =
                json!(["metadata/license.txt", "metadata/license.txt"]);
        });
        mut_err(&|m| {
            m["components"][0]["provenance"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["provenance"] = json!(["missing.json"]);
        });
        mut_err(&|m| {
            m["components"][0]["provenance"] =
                json!(["metadata/provenance.json", "metadata/provenance.json"]);
        });
        mut_err(&|m| {
            m["components"][0]["protocols"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["protocols"] = json!([1]);
        });
        mut_err(&|m| {
            m["components"][0]["protocols"] = json!(["p.v1", "p.v1"]);
        });
        mut_err(&|m| {
            m["components"][0]["asset_fingerprints"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["asset_fingerprints"] = json!({"BAD": "1".repeat(64)});
        });
        mut_err(&|m| {
            m["components"][0]["asset_fingerprints"] = json!({"a": "bad"});
        });
        mut_err(&|m| {
            m["components"][0]["archive"]["url"] = json!(1);
        });
        mut_err(&|m| {
            m["components"][0]["archive"]["url"] = json!("https://evil.example/a.tar.gz");
        });
        mut_err(&|m| {
            m["components"][0]["id"] = json!("BAD");
        });
        mut_err(&|m| {
            m["components"][0]["version"] = json!("bad");
        });
        mut_err(&|m| {
            m["components"][0]["platform"] = json!("bad");
        });
        mut_err(&|m| {
            m["components"][0]["archive"]["bytes"] = json!(0);
        });
        mut_err(&|m| {
            m["components"][0]["archive"]["sha256"] = json!("bad");
        });
        mut_err(&|m| {
            let dup = m["components"][0].clone();
            m["components"].as_array_mut().unwrap().push(dup);
        });
        mut_err(&|m| {
            m["minimum_hosts"] = json!(1);
        });
        mut_err(&|m| {
            m["minimum_hosts"] = json!({"bad-plat": {"os_release": "0.0.0", "glibc": null}});
        });
        mut_err(&|m| {
            m["minimum_hosts"]["linux-x64"] = json!(1);
        });
        mut_err(&|m| {
            m["minimum_hosts"]["linux-x64"] = json!({"os_release": "0.0.0"});
        });
        mut_err(&|m| {
            m["minimum_hosts"]["linux-x64"]["glibc"] = json!(null);
        });
        mut_err(&|m| {
            m["minimum_hosts"]["linux-x64"]["os_release"] = json!("bad");
        });
        mut_err(&|m| {
            m["launches"] = json!(1);
        });
        mut_err(&|m| {
            m["launches"] = json!([1]);
        });
        mut_err(&|m| {
            m["launches"][0] = json!({"id": "t"});
        });
        mut_err(&|m| {
            m["launches"][0]["platform"] = json!("bad");
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!(1);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([1]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"literal": "a", "extra": 1}]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"literal": 1}]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"component": "base"}]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"component": "BAD", "path": "a"}]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"component": "base", "path": "/bad"}]);
        });
        mut_err(&|m| {
            m["launches"][0]["argv"] = json!([{"component": "base", "path": "missing.txt"}]);
        });
        mut_err(&|m| {
            m["launches"][0]["id"] = json!("BAD");
        });
        mut_err(&|m| {
            m["launches"][0]["executable"] = json!(1);
        });
        mut_err(&|m| {
            let dup = m["launches"][0].clone();
            m["launches"].as_array_mut().unwrap().push(dup);
        });

        // 3. USTAR remaining error paths: 0-byte file (padding==0), bad checksum/prefix/name/mode/size/linkname
        let empty_file = vec![ComponentFile {
            path: "empty.txt".to_string(),
            bytes: 0,
            sha256: sha256_hex(b""),
            mode: 420,
        }];
        let gz_of = |raw: &[u8], name: &str| {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(raw).unwrap();
            let p = dir.join(name);
            fs::write(&p, enc.finish().unwrap()).unwrap();
            p
        };
        let mut empty_tar = vec![0u8; 1536];
        empty_tar[..512].copy_from_slice(&build_ustar_header("empty.txt", 420, 0));
        extract_runtime_archive(
            &gz_of(&empty_tar, "empty.tar.gz"),
            &dir.join("ext-empty"),
            &empty_file,
        )
        .unwrap();
        let make_bad_tar = |name: &str, f: &dyn Fn(&mut [u8; 512])| {
            let mut hdr = build_ustar_header("empty.txt", 420, 0);
            f(&mut hdr);
            let mut raw = vec![0u8; 1536];
            raw[..512].copy_from_slice(&hdr);
            assert!(
                extract_runtime_archive(
                    &gz_of(&raw, name),
                    &dir.join(format!("e-{name}")),
                    &empty_file
                )
                .is_err()
            );
        };
        make_bad_tar("b-chk.tar.gz", &|h| {
            h[148] = b'z';
        });
        let resign = |h: &mut [u8; 512]| {
            h[148..156].fill(b' ');
            let sum: u64 = h.iter().map(|&b| b as u64).sum();
            h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        };
        make_bad_tar("b-pref.tar.gz", &|h| {
            h[345] = 0xff;
            resign(h);
        });
        make_bad_tar("b-name.tar.gz", &|h| {
            h[0] = 0xff;
            resign(h);
        });
        make_bad_tar("b-mode.tar.gz", &|h| {
            h[100] = b'z';
            resign(h);
        });
        make_bad_tar("b-size.tar.gz", &|h| {
            h[124] = b'z';
            resign(h);
        });
        make_bad_tar("b-link.tar.gz", &|h| {
            h[157] = 0xff;
            resign(h);
        });

        // 4. IPC remaining error arms: non-string nonce, EOF without newline, >64KiB wire limit, 2nd write fail, 2nd/3rd read fail
        let nonce = "a".repeat(64);
        assert!(validate_binding_frame(&json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "request", "nonce": 123, "parent_pid": 1, "child_pid": 2}), "request", 1, 2, None).is_err());
        let mut eof_no_nl = Cursor::new(b"{\"a\":1}".to_vec());
        assert!(read_ipc_line(&mut eof_no_nl).unwrap().is_some());
        let mut oversized = Cursor::new(vec![b'x'; 64 * 1024 + 5]);
        assert!(read_ipc_line(&mut oversized).is_err());
        struct FailAfterNWrites {
            incoming: Cursor<Vec<u8>>,
            writes_left: usize,
            reads_left: usize,
        }
        impl Read for FailAfterNWrites {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.reads_left == 0 {
                    return Err(std::io::Error::other("read limit"));
                }
                self.reads_left -= 1;
                self.incoming.read(buf)
            }
        }
        impl Write for FailAfterNWrites {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.writes_left == 0 {
                    return Err(std::io::Error::other("write limit"));
                }
                self.writes_left -= 1;
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let req_line = serde_json::to_string(&json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "request", "nonce": nonce, "parent_pid": 10, "child_pid": 20})).unwrap();
        let acc_line = serde_json::to_string(&json!({"schema": RUNTIME_HOST_CONTEXT_PROTOCOL, "kind": "accept", "nonce": nonce, "parent_pid": 10, "child_pid": 20})).unwrap();
        let payload = RuntimeHostContextPayload {
            manifest_bytes: b"{}",
            manifest_sha256: &m_sha,
            cache_dir: "/c",
            cwd: "/w",
            entry: "tool",
        };
        let mut s_w2 = FailAfterNWrites {
            incoming: Cursor::new(format!("{req_line}\n{acc_line}\n").into_bytes()),
            writes_left: 2,
            reads_left: 10000,
        };
        assert!(serve_runtime_host_context_stream(&mut s_w2, 10, 20, &payload).is_err());
        let mut s_r2 = FailAfterNWrites {
            incoming: Cursor::new(format!("{req_line}\n{acc_line}\n").into_bytes()),
            writes_left: 100,
            reads_left: req_line.len() + 1,
        };
        assert!(serve_runtime_host_context_stream(&mut s_r2, 10, 20, &payload).is_err());
        let mut s_r3 = FailAfterNWrites {
            incoming: Cursor::new(format!("{req_line}\n{acc_line}\n").into_bytes()),
            writes_left: 100,
            reads_left: req_line.len() + acc_line.len() + 2,
        };
        assert!(serve_runtime_host_context_stream(&mut s_r3, 10, 20, &payload).is_err());

        // 5. Cache, lease, component, prune, verify_launch_artifact, and CLI error arms
        let cache = ensure_runtime_cache(dir.join("c2").to_str().unwrap(), &home).unwrap();
        let cache_s = cache.to_string_lossy().into_owned();
        let work = dir.join("work2");
        fs::create_dir_all(&work).unwrap();
        assert!(open_runtime_cache("relative", false, &home).is_err());
        assert!(ensure_runtime_cache("relative", &home).is_err());
        assert!(read_cache_json(&cache, "../bad").is_err());
        assert!(runtime_lease_key("").is_err());
        assert!(read_runtime_lease(&cache, "bad-sha").is_err());
        let lkey = "d".repeat(64);
        assert!(read_runtime_lease(&cache, &lkey).is_err());
        let write_l =
            |v: &str| fs::write(cache.join("leases").join(format!("{lkey}.json")), v).unwrap();
        fs::create_dir_all(cache.join("leases")).unwrap();
        for bad_l in [
            "123",
            "{}",
            &json!({"schema": RUNTIME_LEASE_SCHEMA, "id": 1, "owner": "o", "components": [&lkey]}).to_string(),
            &json!({"schema": RUNTIME_LEASE_SCHEMA, "id": "i", "owner": 1, "components": [&lkey]}).to_string(),
            &json!({"schema": RUNTIME_LEASE_SCHEMA, "id": "i", "owner": "o", "components": []}).to_string(),
            &json!({"schema": RUNTIME_LEASE_SCHEMA, "id": "i", "owner": "o", "components": ["bad"]}).to_string(),
            &json!({"schema": RUNTIME_LEASE_SCHEMA, "id": "i", "owner": "o", "components": [&lkey, &lkey]}).to_string(),
        ] {
            write_l(bad_l);
            assert!(read_runtime_lease(&cache, &lkey).is_err());
        }
        fs::remove_dir_all(cache.join("leases")).unwrap();
        assert!(leased_runtime_keys(&cache).unwrap().is_empty());
        assert!(acquire_runtime_lease(&cache, "", "o", std::slice::from_ref(&lkey)).is_err());
        assert!(acquire_runtime_lease(&cache, "i", "", std::slice::from_ref(&lkey)).is_err());
        assert!(acquire_runtime_lease(&cache, "i", "o", &["bad".to_string()]).is_err());
        assert!(acquire_runtime_lease(&cache, "i", "o", &[lkey.clone(), lkey.clone()]).is_err());
        assert!(release_runtime_lease(&cache, "", "o").is_err());
        assert!(release_runtime_lease(&cache, "i", "").is_err());
        assert!(!release_runtime_lease(&cache, "absent", "o").unwrap());
        acquire_runtime_lease(&cache, "k1", "o1", std::slice::from_ref(&lkey)).unwrap();
        acquire_runtime_lease(&cache, "k2", "o1", std::slice::from_ref(&lkey)).unwrap();
        assert!(leased_runtime_keys_with_limit(&cache, 1).is_err());
        release_runtime_lease(&cache, "k1", "o1").unwrap();
        release_runtime_lease(&cache, "k2", "o1").unwrap();
        // Prune when component directory does not exist (returns Ok(()), removed=[])
        let pr_none = prune_runtime_components(&trusted, &cache_s, &host, &home).unwrap();
        assert!(pr_none.removed.is_empty());
        // Prune when receipt.json is missing -> RUNTIME_PRUNE_UNOWNED
        let comp_dir = cache.join("components").join(&comp_key);
        fs::create_dir_all(comp_dir.join("root")).unwrap();
        assert!(prune_runtime_components(&trusted, &cache_s, &host, &home).is_err());
        // Unverified adoption failing verification -> error
        assert!(
            ensure_runtime_components(
                &trusted,
                &cache_s,
                &host,
                None,
                &home,
                false,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        fs::remove_dir_all(&comp_dir).unwrap();
        // Download error in install_component cleans up staging
        assert!(
            ensure_runtime_components(
                &trusted,
                &cache_s,
                &host,
                None,
                &home,
                false,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        // Wrong host in inspect / ensure / prune
        let bad_host = RuntimeHost {
            platform: "darwin-arm64".to_string(),
            os_release: "24.0.0".to_string(),
            glibc: None,
        };
        assert!(inspect_runtime_components(&trusted, &cache_s, &bad_host, &home).is_err());
        assert!(
            ensure_runtime_components(
                &trusted,
                &cache_s,
                &bad_host,
                None,
                &home,
                false,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        assert!(prune_runtime_components(&trusted, &cache_s, &bad_host, &home).is_err());
        // Bad cache in inspect / ensure / prune
        assert!(inspect_runtime_components(&trusted, "relative", &host, &home).is_err());
        assert!(prune_runtime_components(&trusted, "relative", &host, &home).is_err());
        // verify_runtime_component on a non-dir & verify_launch_artifact mismatch
        let file_as_dir = dir.join("not-a-dir");
        fs::write(&file_as_dir, "x").unwrap();
        assert!(verify_runtime_component(&file_as_dir, comp, "linux-x64").is_err());
        assert!(verify_runtime_component(&dir.join("no-root"), comp, "linux-x64").is_err());
        // Install cleanly then test verify_launch_artifact mismatch
        ensure_runtime_components(
            &trusted,
            &cache_s,
            &host,
            None,
            &home,
            false,
            &QueueHttp::new(vec![ok_bytes(archive.clone())]),
        )
        .unwrap();
        let bin_path = cache
            .join("components")
            .join(&comp_key)
            .join("root")
            .join("bin")
            .join("tool");
        let saved_bin = fs::read(&bin_path).unwrap();
        fs::write(&bin_path, b"corrupted").unwrap();
        assert!(verify_launch_artifact(&cache, comp, "bin/tool").is_err());
        fs::write(&bin_path, &saved_bin).unwrap();
        // CLI error branches in run_runtime_inner (describe unsupported arch, exec bad flags/argv/cwd/cache/stderr, lease-release bad cache, status bad manifest)
        let runner_stderr = MockRunner::with(RuntimeExecOutput {
            status: Some(3),
            stdout: String::new(),
            stderr: "child-err\n".to_string(),
            error: None,
        });
        let ctx_ok = RuntimeCommandContext {
            env: &env,
            offline: false,
            emit_json_stdout: true,
            os: "linux",
            arch: "x86_64",
            current_exe: Some(&file_as_dir),
            host_override: Some(&host),
            http_transport: &QueueHttp::new(vec![]),
            process_runner: &runner_stderr,
        };
        let r_se = run_runtime_command(
            &s_args(&[
                "exec",
                "--manifest",
                m_path.to_str().unwrap(),
                "--manifest-sha256",
                &m_sha,
                "--cache-dir",
                &cache_s,
                "--entry",
                "tool",
                "--cwd",
                work.to_str().unwrap(),
            ]),
            &ctx_ok,
        );
        assert_eq!(r_se.exit_code, 3);
        assert_eq!(r_se.stderr, "child-err\n");
        assert_eq!(
            run_runtime_command(&s_args(&["exec", "--bad"]), &ctx_ok).exit_code,
            2
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "exec",
                    "--manifest",
                    "missing",
                    "--manifest-sha256",
                    &m_sha,
                    "--entry",
                    "tool",
                    "--cwd",
                    work.to_str().unwrap()
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "exec",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    "relative",
                    "--entry",
                    "tool",
                    "--cwd",
                    work.to_str().unwrap()
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "exec",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &cache_s,
                    "--entry",
                    "tool",
                    "--cwd",
                    "relative"
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "exec",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &cache_s,
                    "--entry",
                    "tool",
                    "--cwd",
                    &cache_s
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "exec",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    &cache_s,
                    "--entry",
                    "tool",
                    "--cwd",
                    work.to_str().unwrap(),
                    "--",
                    "--password=x"
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "lease-release",
                    "--cache-dir",
                    "relative",
                    "--lease",
                    "a",
                    "--lease-owner",
                    "b"
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "status",
                    "--manifest",
                    "missing",
                    "--manifest-sha256",
                    &m_sha
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        assert_eq!(
            run_runtime_command(
                &s_args(&[
                    "status",
                    "--manifest",
                    m_path.to_str().unwrap(),
                    "--manifest-sha256",
                    &m_sha,
                    "--cache-dir",
                    "relative"
                ]),
                &ctx_ok
            )
            .exit_code,
            69
        );
        let ctx_bad_arch = RuntimeCommandContext {
            os: "macos",
            arch: "x86_64",
            ..ctx_ok
        };
        assert_eq!(
            run_runtime_command(&s_args(&["describe"]), &ctx_bad_arch).exit_code,
            69
        );
        // Unreadable manifest file on Unix (L862)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let secret_m = dir.join("unreadable-manifest.json");
            fs::write(&secret_m, b"{}").unwrap();
            fs::set_permissions(&secret_m, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(load_trusted_runtime_manifest(secret_m.to_str().unwrap(), &m_sha).is_err());
            fs::set_permissions(&secret_m, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // Check resolve_host with None
        assert!(
            !resolve_host(&RuntimeCommandContext {
                host_override: None,
                ..ctx_ok
            })
            .platform
            .is_empty()
        );

        // 6. Close remaining edge lines & symlink/permission error branches
        let long_path = format!(
            "{}/{}/{}/f.txt",
            "a".repeat(60),
            "b".repeat(50),
            "c".repeat(50)
        );
        let _ = build_ustar_header(&long_path, 420, 0);
        drop(ExecLeaseGuard {
            cache: &dir.join("no-marker-dir"),
            lease_id: "x".to_string(),
            owner: "y".to_string(),
        });
        // extract_runtime_archive mkdir_private(root) failure when root is an existing regular file (L1390)
        let file_root = dir.join("ext-file-root");
        fs::write(&file_root, b"x").unwrap();
        assert!(
            extract_runtime_archive(&gz_of(&empty_tar, "froot.tar.gz"), &file_root, &empty_file)
                .is_err()
        );
        validate_application_argv(&["positional".to_string()]).unwrap();
        // Empty existing dir -> open_runtime_cache false branch (L1081)
        let empty_cache = dir.join("empty-cache");
        fs::create_dir_all(&empty_cache).unwrap();
        open_runtime_cache(empty_cache.to_str().unwrap(), false, &home).unwrap();
        // Unowned non-empty dir -> ensure_runtime_cache error (L1113/1116) & ensure_runtime_components error (L1775)
        let unowned = dir.join("unowned-cache");
        fs::create_dir_all(&unowned).unwrap();
        fs::write(unowned.join("junk"), b"x").unwrap();
        assert!(ensure_runtime_cache(unowned.to_str().unwrap(), &home).is_err());
        assert!(
            ensure_runtime_components(
                &trusted,
                unowned.to_str().unwrap(),
                &host,
                None,
                &home,
                false,
                &QueueHttp::new(vec![])
            )
            .is_err()
        );
        // Exec on absent cache offline -> ExecLeaseGuard::drop false branch (L2286) + ensure error (L2359)
        let absent_cache = dir.join("absent-exec-cache");
        let ctx_offline = RuntimeCommandContext {
            offline: true,
            ..ctx_ok
        };
        assert!(
            execute_runtime_launch(
                &trusted,
                "tool",
                work.to_str().unwrap(),
                absent_cache.to_str().unwrap(),
                &[],
                None,
                &host,
                &ctx_offline
            )
            .is_err()
        );
        // Explicit lease conflict during exec (L2368)
        acquire_runtime_lease(
            &cache,
            "exec-conflict",
            "owner-a",
            std::slice::from_ref(&comp_key),
        )
        .unwrap();
        assert!(
            execute_runtime_launch(
                &trusted,
                "tool",
                work.to_str().unwrap(),
                &cache_s,
                &[],
                Some(("exec-conflict", "owner-b")),
                &host,
                &ctx_ok
            )
            .is_err()
        );
        release_runtime_lease(&cache, "exec-conflict", "owner-a").unwrap();
        // resolve_and_spawn_launch tampered executable & tampered component arg
        let launch_def = &trusted.manifest.launches[0];
        let arg_path = cache
            .join("components")
            .join(&comp_key)
            .join("root")
            .join("metadata")
            .join("license.txt");
        let saved_arg = fs::read(&arg_path).unwrap();
        fs::write(&bin_path, b"bad").unwrap();
        assert!(
            resolve_and_spawn_launch(
                &trusted,
                launch_def,
                &cache,
                &cache_s,
                &work,
                &[],
                &host,
                &ctx_ok
            )
            .is_err()
        );
        fs::write(&bin_path, &saved_bin).unwrap();
        fs::write(&arg_path, b"bad").unwrap();
        assert!(
            resolve_and_spawn_launch(
                &trusted,
                launch_def,
                &cache,
                &cache_s,
                &work,
                &[],
                &host,
                &ctx_ok
            )
            .is_err()
        );
        fs::write(&arg_path, &saved_arg).unwrap();
        // Unknown non-64-hex lease filename -> leased_runtime_keys error (L1272) + prune error (L1802)
        fs::create_dir_all(cache.join("leases")).unwrap();
        fs::write(cache.join("leases").join("not-a-sha.json"), "{}").unwrap();
        assert!(leased_runtime_keys(&cache).is_err());
        assert!(prune_runtime_components(&trusted, &cache_s, &host, &home).is_err());
        fs::remove_file(cache.join("leases").join("not-a-sha.json")).unwrap();
        // Corrupt existing lease during acquire & release (L1218, L1239)
        let corrupt_key = content_hash(&"corrupt-id");
        fs::write(
            cache.join("leases").join(format!("{corrupt_key}.json")),
            "bad",
        )
        .unwrap();
        assert!(
            acquire_runtime_lease(&cache, "corrupt-id", "o", std::slice::from_ref(&comp_key))
                .is_err()
        );
        assert!(release_runtime_lease(&cache, "corrupt-id", "o").is_err());
        fs::remove_file(cache.join("leases").join(format!("{corrupt_key}.json"))).unwrap();
        // extract_runtime_archive when decoded_path already exists (L1352) & when archive has bad gzip during install_component (L1746) & mode mismatch (L1747)
        let dup_root = dir.join("ext-dup");
        fs::write(format!("{}.tar", dup_root.display()), b"exists").unwrap();
        assert!(
            extract_runtime_archive(&gz_of(&empty_tar, "dup.tar.gz"), &dup_root, &empty_file)
                .is_err()
        );
        let mut bad_gz_manifest: Value = serde_json::from_slice(&trusted.raw_bytes).unwrap();
        let bad_gz_bytes = b"not-a-real-gzip-archive".to_vec();
        bad_gz_manifest["components"][0]["archive"]["bytes"] = json!(bad_gz_bytes.len());
        bad_gz_manifest["components"][0]["archive"]["sha256"] = json!(sha256_hex(&bad_gz_bytes));
        let bad_gz_raw = serde_json::to_vec(&bad_gz_manifest).unwrap();
        let bad_gz_trusted = trust_runtime_manifest(&bad_gz_raw, &sha256_hex(&bad_gz_raw)).unwrap();
        assert!(
            install_component(
                &cache,
                &bad_gz_trusted.manifest.components[0],
                "linux-x64",
                false,
                &QueueHttp::new(vec![ok_bytes(bad_gz_bytes)])
            )
            .is_err()
        );
        // install_component verify failure after extract (tar matches sha/size/mode on win32 vs unix, or extra dir mismatch: tamper file mode expectation -> impossible in extract, wait: we can use a manifest whose archive has 0o600 vs expected 0o600? No, extract verifies sha/mode! Instead: extract sets mode on unix, so verify_runtime_component fails only if symlink or missing; wait on unix extract already checks every file so verify_runtime_component succeeds after extract! Let's check symlink/permission traps below)
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let sym_target = dir.join("sym-target");
            fs::write(&sym_target, b"x").unwrap();
            // describe_cli_runtime_for unreadable exe (L1023)
            let no_read_exe = dir.join("no-read-exe");
            fs::write(&no_read_exe, b"bin").unwrap();
            fs::set_permissions(&no_read_exe, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(describe_cli_runtime_from_exe(&no_read_exe, "linux", "x86_64").is_err());
            // read_cache_json unreadable file (L1129)
            let unreadable_rec = cache.join("unreadable.json");
            fs::write(&unreadable_rec, b"{}").unwrap();
            fs::set_permissions(&unreadable_rec, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(read_cache_json(&cache, "unreadable.json").is_err());
            fs::set_permissions(&unreadable_rec, fs::Permissions::from_mode(0o600)).unwrap();
            fs::remove_file(&unreadable_rec).unwrap();
            // open_runtime_cache / ensure_runtime_cache / prune symlink & read-only errors
            let sym_cache = dir.join("sym-cache");
            fs::create_dir_all(&sym_cache).unwrap();
            symlink(&sym_target, sym_cache.join(".runtime-cache.json")).unwrap();
            assert!(open_runtime_cache(sym_cache.to_str().unwrap(), false, &home).is_err());
            let ro_parent = dir.join("ro-parent");
            fs::create_dir_all(&ro_parent).unwrap();
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(
                open_runtime_cache(ro_parent.join("sub").to_str().unwrap(), true, &home).is_err()
            );
            assert!(
                ensure_runtime_cache(ro_parent.join("p2").join("sub").to_str().unwrap(), &home)
                    .is_err()
            );
            assert!(
                extract_runtime_archive(
                    &gz_of(&empty_tar, "ro1.tar.gz"),
                    &ro_parent.join("sub"),
                    &empty_file
                )
                .is_err()
            );
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o700)).unwrap();
            // extract_runtime_archive symlink/ro inside output root
            let ro_ext = dir.join("ro-ext");
            fs::create_dir_all(&ro_ext).unwrap();
            symlink(&sym_target, ro_ext.join("empty.txt")).unwrap();
            assert!(
                extract_runtime_archive(&gz_of(&empty_tar, "ro2.tar.gz"), &ro_ext, &empty_file)
                    .is_err()
            );
            fs::remove_file(ro_ext.join("empty.txt")).unwrap();
            fs::write(ro_ext.join("empty.txt"), b"exists").unwrap();
            assert!(
                extract_runtime_archive(&gz_of(&empty_tar, "ro3.tar.gz"), &ro_ext, &empty_file)
                    .is_err()
            );
            // Symlink/permission traps for leases, locks, components, inspect, install, prune, verify
            let trap_cache =
                ensure_runtime_cache(dir.join("trap-cache").to_str().unwrap(), &home).unwrap();
            let trap_s = trap_cache.to_string_lossy().into_owned();
            // Symlink at locks -> with_runtime_lease_lock (L1149), install_component (L1709)
            symlink(&sym_target, trap_cache.join("locks")).unwrap();
            assert!(
                acquire_runtime_lease(&trap_cache, "lk", "o", std::slice::from_ref(&comp_key))
                    .is_err()
            );
            assert!(
                install_component(
                    &trap_cache,
                    comp,
                    "linux-x64",
                    false,
                    &QueueHttp::new(vec![])
                )
                .is_err()
            );
            fs::remove_file(trap_cache.join("locks")).unwrap();
            // Symlink at leases -> acquire (L1217), release (L1235), leased_runtime_keys (L1254)
            symlink(&sym_target, trap_cache.join("leases")).unwrap();
            assert!(
                acquire_runtime_lease(&trap_cache, "a", "o", std::slice::from_ref(&comp_key))
                    .is_err()
            );
            assert!(release_runtime_lease(&trap_cache, "a", "o").is_err());
            assert!(leased_runtime_keys(&trap_cache).is_err());
            fs::remove_file(trap_cache.join("leases")).unwrap();
            // Regular file at leases -> acquire write_once fails (L1225); read-only leases -> release remove_file fails (L1245) & read_dir fails (L1259)
            fs::write(trap_cache.join("leases"), b"not-a-dir").unwrap();
            assert!(
                acquire_runtime_lease(&trap_cache, "ro-l2", "o", std::slice::from_ref(&comp_key))
                    .is_err()
            );
            fs::remove_file(trap_cache.join("leases")).unwrap();
            acquire_runtime_lease(&trap_cache, "ro-l", "o", std::slice::from_ref(&comp_key))
                .unwrap();
            fs::set_permissions(trap_cache.join("leases"), fs::Permissions::from_mode(0o500))
                .unwrap();
            assert!(release_runtime_lease(&trap_cache, "ro-l", "o").is_err());
            fs::set_permissions(trap_cache.join("leases"), fs::Permissions::from_mode(0o000))
                .unwrap();
            assert!(leased_runtime_keys(&trap_cache).is_err());
            fs::set_permissions(trap_cache.join("leases"), fs::Permissions::from_mode(0o700))
                .unwrap();
            release_runtime_lease(&trap_cache, "ro-l", "o").unwrap();
            // verify_runtime_component symlink subdir (L1518), unreadable dir (L1527), symlink file (L1535), unreadable file (L1546)
            let vroot = dir.join("vroot-trap");
            fs::create_dir_all(vroot.join("bin")).unwrap();
            fs::write(vroot.join("bin").join("tool"), b"x").unwrap();
            fs::set_permissions(
                vroot.join("bin").join("tool"),
                fs::Permissions::from_mode(0o000),
            )
            .unwrap();
            assert!(verify_runtime_component(&vroot, comp, "linux-x64").is_err());
            fs::set_permissions(
                vroot.join("bin").join("tool"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            fs::remove_file(vroot.join("bin").join("tool")).unwrap();
            symlink(&sym_target, vroot.join("bin").join("tool")).unwrap();
            assert!(verify_runtime_component(&vroot, comp, "linux-x64").is_err());
            fs::set_permissions(vroot.join("bin"), fs::Permissions::from_mode(0o000)).unwrap();
            assert!(verify_runtime_component(&vroot, comp, "linux-x64").is_err());
            fs::set_permissions(vroot.join("bin"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::remove_dir_all(vroot.join("bin")).unwrap();
            symlink(&sym_target, vroot.join("bin")).unwrap();
            assert!(verify_runtime_component(&vroot, comp, "linux-x64").is_err());
            // inspect_component & install_component & verify_launch_artifact symlink/permission traps
            symlink(&sym_target, trap_cache.join("components")).unwrap();
            assert_eq!(
                inspect_component(&trap_cache, comp, "linux-x64").status,
                "corrupt"
            );
            assert!(verify_launch_artifact(&trap_cache, comp, "bin/tool").is_err());
            fs::remove_file(trap_cache.join("components")).unwrap();
            let tc_dir = trap_cache.join("components").join(&comp_key);
            fs::create_dir_all(&tc_dir).unwrap();
            fs::set_permissions(&tc_dir, fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(
                inspect_component(&trap_cache, comp, "linux-x64").status,
                "corrupt"
            );
            assert!(prune_runtime_components(&trusted, &trap_s, &host, &home).is_err());
            fs::set_permissions(&tc_dir, fs::Permissions::from_mode(0o700)).unwrap();
            symlink(&sym_target, tc_dir.join("receipt.json")).unwrap();
            assert_eq!(
                inspect_component(&trap_cache, comp, "linux-x64").status,
                "corrupt"
            );
            fs::remove_file(tc_dir.join("receipt.json")).unwrap();
            fs::write(tc_dir.join("receipt.json"), "not-json").unwrap();
            assert_eq!(
                inspect_component(&trap_cache, comp, "linux-x64").status,
                "corrupt"
            );
            fs::remove_file(tc_dir.join("receipt.json")).unwrap();
            let rec_s = format!(
                "{}\n",
                serde_json::to_string(&component_receipt(comp)).unwrap()
            );
            fs::write(tc_dir.join("receipt.json"), &rec_s).unwrap();
            symlink(&sym_target, tc_dir.join("root")).unwrap();
            assert_eq!(
                inspect_component(&trap_cache, comp, "linux-x64").status,
                "corrupt"
            );
            fs::remove_dir_all(&tc_dir).unwrap();
            // install_component: unverified read-only dir (L1722), symlink tmp (L1736), read-only tmp (L1737), read-only components rename fail (L1754)
            ensure_runtime_components(
                &trusted,
                &trap_s,
                &host,
                None,
                &home,
                false,
                &QueueHttp::new(vec![ok_bytes(archive.clone())]),
            )
            .unwrap();
            // Unreadable launch artifact -> verify_launch_artifact hash error (L2300)
            let t_bin = tc_dir.join("root").join("bin").join("tool");
            fs::set_permissions(&t_bin, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(verify_launch_artifact(&trap_cache, comp, "bin/tool").is_err());
            fs::set_permissions(&t_bin, fs::Permissions::from_mode(0o755)).unwrap();
            // Prune remove_dir_all failure when components dir is read-only (L1848)
            fs::set_permissions(
                trap_cache.join("components"),
                fs::Permissions::from_mode(0o500),
            )
            .unwrap();
            assert!(prune_runtime_components(&trusted, &trap_s, &host, &home).is_err());
            fs::set_permissions(
                trap_cache.join("components"),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            fs::remove_dir_all(&tc_dir).unwrap();
            // Symlink at tmp (L1736) & read-only tmp (L1740)
            let _ = fs::remove_dir_all(trap_cache.join("tmp"));
            symlink(&sym_target, trap_cache.join("tmp")).unwrap();
            assert!(
                install_component(
                    &trap_cache,
                    comp,
                    "linux-x64",
                    false,
                    &QueueHttp::new(vec![])
                )
                .is_err()
            );
            fs::remove_file(trap_cache.join("tmp")).unwrap();
            fs::create_dir_all(trap_cache.join("tmp")).unwrap();
            fs::set_permissions(trap_cache.join("tmp"), fs::Permissions::from_mode(0o500)).unwrap();
            assert!(
                install_component(
                    &trap_cache,
                    comp,
                    "linux-x64",
                    false,
                    &QueueHttp::new(vec![])
                )
                .is_err()
            );
            fs::set_permissions(trap_cache.join("tmp"), fs::Permissions::from_mode(0o700)).unwrap();
            // Rename/mkdir failure when components is a regular file (L1754)
            fs::remove_dir_all(trap_cache.join("components")).unwrap();
            fs::write(trap_cache.join("components"), b"not-a-dir").unwrap();
            assert!(
                install_component(
                    &trap_cache,
                    comp,
                    "linux-x64",
                    false,
                    &QueueHttp::new(vec![ok_bytes(archive.clone())])
                )
                .is_err()
            );
            fs::remove_file(trap_cache.join("components")).unwrap();
            fs::create_dir_all(trap_cache.join("components")).unwrap();
            // Symlink at locks/<key> during prune (L1811) & symlink at components/<key> during prune (L1817)
            let _ = fs::remove_file(trap_cache.join("locks").join(&comp_key));
            symlink(&sym_target, trap_cache.join("locks").join(&comp_key)).unwrap();
            assert!(prune_runtime_components(&trusted, &trap_s, &host, &home).is_err());
            fs::remove_file(trap_cache.join("locks").join(&comp_key)).unwrap();
            symlink(&sym_target, &tc_dir).unwrap();
            assert!(prune_runtime_components(&trusted, &trap_s, &host, &home).is_err());
            fs::remove_file(&tc_dir).unwrap();
            // Restore executable permissions for cleanup
            fs::set_permissions(&no_read_exe, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
