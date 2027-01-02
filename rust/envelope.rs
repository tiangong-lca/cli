use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{CliResult, NextAction};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandErrorCategory {
    Input,
    Conflict,
    CapabilityUnsupported,
    Authentication,
    Authorization,
    Precondition,
    Service,
    NotFoundOrNotVisible,
    Environment,
}

impl CommandErrorCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Conflict => "conflict",
            Self::CapabilityUnsupported => "capability_unsupported",
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::Precondition => "precondition",
            Self::Service => "service",
            Self::NotFoundOrNotVisible => "not_found_or_not_visible",
            Self::Environment => "environment",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub category: Option<CommandErrorCategory>,
    pub exit_code: Option<u8>,
    pub is_input: bool,
    pub details: Option<Box<Value>>,
}

impl AppError {
    pub fn input(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            category: Some(command_error_category(code).unwrap_or(CommandErrorCategory::Input)),
            exit_code: None,
            is_input: true,
            details: None,
        }
    }

    pub fn input_cat(
        code: &str,
        message: impl Into<String>,
        category: CommandErrorCategory,
    ) -> Self {
        Self {
            category: Some(category),
            ..Self::input(code, message)
        }
    }

    pub fn input_with_details(code: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            details: Some(Box::new(details)),
            ..Self::input(code, message)
        }
    }

    pub fn cli(code: &str, message: impl Into<String>, exit_code: u8) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            category: None,
            exit_code: Some(exit_code),
            is_input: false,
            details: None,
        }
    }

    pub fn cli_with_details(
        code: &str,
        message: impl Into<String>,
        exit_code: u8,
        details: Value,
    ) -> Self {
        Self {
            details: Some(Box::new(details)),
            ..Self::cli(code, message, exit_code)
        }
    }

    pub fn mapped_store(self) -> Self {
        if !self.is_input && self.code != "CLI_OFFLINE_NETWORK_BLOCKED" {
            Self {
                details: self.details,
                ..Self::input(&self.code, self.message)
            }
        } else {
            self
        }
    }
}

pub fn command_error_category(code: &str) -> Option<CommandErrorCategory> {
    match code {
        "ADMIT_INPUT_EMPTY"
        | "AUTH_EXPECTATION_INVALID"
        | "BATCH_CHECKPOINT_INVALID"
        | "BATCH_CONCURRENCY_INVALID"
        | "BATCH_MANIFEST_INVALID"
        | "CAS_EXPECTED_CONTENT_REQUIRED"
        | "IDENTITY_INPUT_INVALID"
        | "LIBRARY_IMPORT_EMPTY"
        | "LIBRARY_PROCESS_INVALID"
        | "LIFECYCLEMODEL_CONNECTION_VERSION_MISMATCH"
        | "LIFECYCLEMODEL_PROCESS_IDENTITY_MISMATCH"
        | "LIFECYCLEMODEL_QUANTITY_BASIS_CONFLICT" => Some(CommandErrorCategory::Input),
        "DATASET_NOT_FOUND"
        | "LIBRARY_NOT_FOUND"
        | "LIBRARY_PROCESS_NOT_FOUND"
        | "REVIEW_MATERIALS_UNAVAILABLE"
        | "REVIEW_NOT_FOUND" => Some(CommandErrorCategory::NotFoundOrNotVisible),
        "LIBRARY_EXPORT_FORBIDDEN" => Some(CommandErrorCategory::Authorization),
        "BATCH_RUN_LOCK_TIMEOUT"
        | "IDENTITY_SEARCH_INSUFFICIENT"
        | "IDENTITY_VERDICT_HUMAN_REQUIRED"
        | "IDENTITY_VERDICT_REQUIRED"
        | "IDENTITY_VERDICT_REUSE_REQUIRED"
        | "LIBRARY_IMPORT_INCOMPLETE"
        | "LIBRARY_LCI_INCOMPLETE_EXCHANGES"
        | "LIBRARY_REFERENCE_EXCHANGE_INVALID"
        | "LIBRARY_UPR_REQUIRES_SOLVE"
        | "PROCESS_FLOW_NAME_ADMISSION_BLOCKED"
        | "REFERENCE_CHECK_FAILED"
        | "VALIDATION_REQUIRED" => Some(CommandErrorCategory::Precondition),
        "CLI_OFFLINE_NETWORK_BLOCKED" => Some(CommandErrorCategory::Environment),
        "CAPABILITY_UNSUPPORTED"
        | "CHECKS_UNSUPPORTED"
        | "CLASSIFICATION_AUDIT_TYPE_UNSUPPORTED"
        | "CLASSIFICATION_TYPE_UNSUPPORTED"
        | "CURSOR_UNSUPPORTED"
        | "DATASET_IMPORT_LCA_PLATFORM_UNSUPPORTED"
        | "DATASET_MAINTENANCE_ACTION_UNSUPPORTED"
        | "DATASET_MAINTENANCE_OPERATION_UNSUPPORTED"
        | "IDENTITY_ADMISSION_TYPE_EXCLUDED"
        | "IDENTITY_ADMISSION_TYPE_UNSUPPORTED"
        | "LCA_RELEASE_ACTION_UNSUPPORTED"
        | "LIFECYCLEMODEL_ALLOCATION_TRANSFORMATION_UNSUPPORTED"
        | "LIFECYCLEMODEL_CONNECTION_MAPPING_UNSUPPORTED"
        | "LIFECYCLEMODEL_PROJECTION_MODE_UNSUPPORTED"
        | "LIFECYCLEMODEL_VARIABLE_INVENTORY_UNSUPPORTED"
        | "OAUTH_BROWSER_UNSUPPORTED"
        | "PUBLISH_UNSUPPORTED"
        | "REQUEST_FIELD_UNSUPPORTED"
        | "REVIEW_SELECTION_UNSUPPORTED"
        | "REVIEW_STATE_UNSUPPORTED"
        | "REVIEW_TYPE_UNSUPPORTED"
        | "RUNTIME_HOST_UNSUPPORTED"
        | "RUNTIME_NODE_UNSUPPORTED"
        | "RUNTIME_PLATFORM_UNSUPPORTED"
        | "TYPE_UNSUPPORTED"
        | "UNSUPPORTED_REMOTE_COMMAND"
        | "UNSUPPORTED_SCHEMA"
        | "WORKFLOW_INPUT_UNSUPPORTED" => Some(CommandErrorCategory::CapabilityUnsupported),
        "AUTH_CHECK_FAILED"
        | "AUTH_IDENTITY_CAPTURE_TIME_INVALID"
        | "AUTH_IDENTITY_EXPECTATION_INVALID"
        | "AUTH_IDENTITY_PROJECT_INVALID"
        | "AUTH_IDENTITY_RECEIPT_INVALID"
        | "AUTH_IDENTITY_REMOTE_INVALID_JSON"
        | "AUTH_IDENTITY_REMOTE_REJECTED"
        | "AUTH_IDENTITY_REMOTE_REQUEST_FAILED"
        | "AUTH_IDENTITY_RESPONSE_INVALID"
        | "AUTH_IDENTITY_RESPONSE_TOO_LARGE"
        | "AUTH_IDENTITY_SESSION_FAILED"
        | "AUTH_IDENTITY_TIMEOUT_INVALID"
        | "AUTH_IDENTITY_VERSION_INVALID"
        | "AUTH_LOOPBACK_CALLBACK_REQUIRED"
        | "AUTH_LOOPBACK_DIAGNOSTIC_FAILED"
        | "AUTH_OPERATION_FAILED"
        | "AUTH_REQUIRED"
        | "OAUTH_ACCESS_TOKEN_REQUIRED"
        | "OAUTH_AUTHORIZATION_CODE_INVALID"
        | "OAUTH_AUTHORIZATION_DENIED"
        | "OAUTH_AUTHORIZATION_START_FAILED"
        | "OAUTH_BROWSER_OPEN_FAILED"
        | "OAUTH_CLIENT_ID_INVALID"
        | "OAUTH_LOGIN_TIMEOUT"
        | "OAUTH_LOGIN_TIMEOUT_INVALID"
        | "OAUTH_LOOPBACK_BIND_FAILED"
        | "OAUTH_PKCE_CHALLENGE_INVALID"
        | "OAUTH_PKCE_VERIFIER_INVALID"
        | "OAUTH_PROJECT_URL_INVALID"
        | "OAUTH_RANDOMNESS_INVALID"
        | "OAUTH_REDIRECT_URI_INVALID"
        | "OAUTH_REFRESH_TOKEN_REQUIRED"
        | "OAUTH_REQUEST_FAILED"
        | "OAUTH_RESPONSE_INVALID"
        | "OAUTH_RESPONSE_TOO_LARGE"
        | "OAUTH_STATE_INVALID"
        | "OAUTH_TOKEN_RESPONSE_INVALID"
        | "OAUTH_USERINFO_INVALID"
        | "STUDY_SESSION_BINDING_INVALID"
        | "SUPABASE_ACCESS_TOKEN_INVALID"
        | "SUPABASE_AUTH_MODE_INVALID"
        | "SUPABASE_AUTH_SESSION_INVALID"
        | "SUPABASE_OAUTH_CLIENT_ID_REQUIRED"
        | "SUPABASE_OAUTH_LOGIN_REQUIRED"
        | "SUPABASE_OAUTH_REFRESH_UNAVAILABLE"
        | "SUPABASE_OAUTH_RUNTIME_REQUIRED"
        | "SUPABASE_OAUTH_SESSION_CACHE_REQUIRED"
        | "SUPABASE_OAUTH_SESSION_CHANGED"
        | "UNEXPECTED_SESSION_FAILURE" => Some(CommandErrorCategory::Authentication),
        "ATTACHMENT_SCOPE_MISMATCH"
        | "AUTH_ACCOUNT_MISMATCH"
        | "AUTH_IDENTITY_PROJECT_MISMATCH"
        | "AUTH_IDENTITY_SESSION_MISMATCH"
        | "AUTH_IDENTITY_USER_MISMATCH"
        | "BATCH_CHECKPOINT_CONFLICT"
        | "BATCH_RUN_LOCK_IDENTITY_CONFLICT"
        | "CONTENT_CONFLICT"
        | "CREATE_CONFLICT"
        | "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH"
        | "DATASET_MAINTENANCE_ACCOUNT_EMAIL_MISMATCH"
        | "DATASET_MAINTENANCE_ACCOUNT_MISMATCH"
        | "DATASET_MAINTENANCE_APPLY_MODE_CONFLICT"
        | "DATASET_MAINTENANCE_APPROVAL_RECORD_MISMATCH"
        | "DATASET_MAINTENANCE_CLEAR_ACCOUNT_MODE_CONFLICT"
        | "DATASET_MAINTENANCE_DERIVATIVE_PRIMARY_MISMATCH"
        | "DATASET_MAINTENANCE_DERIVATIVE_REPLAY_MISMATCH"
        | "DATASET_MAINTENANCE_DESIRED_PAYLOAD_HASH_MISMATCH"
        | "DATASET_MAINTENANCE_OPERATION_ACTION_MISMATCH"
        | "DATASET_MAINTENANCE_OPERATION_MISMATCH"
        | "DATASET_MAINTENANCE_PLAN_HASH_MISMATCH"
        | "DATASET_MAINTENANCE_SCOPE_OWNER_MISMATCH"
        | "DATASET_REFERENCE_INTENT_IDENTITY_MISMATCH"
        | "DELETE_CONFLICT"
        | "DERIVATIVE_ADMISSION_REPLAY_MISMATCH"
        | "DERIVATIVE_COMPLETION_PROOF_MISMATCH"
        | "DESIRED_PAYLOAD_IDENTITY_MISMATCH"
        | "EXPECTED_BEFORE_HASH_MISMATCH"
        | "IDEMPOTENCY_CONFLICT"
        | "IDENTITY_BINDING_MISMATCH"
        | "IDENTITY_MISMATCH"
        | "IDENTITY_PREFLIGHT_DIGEST_MISMATCH"
        | "IDENTITY_VERDICT_CANDIDATE_DRIFT"
        | "IDENTITY_VERDICT_CONTEXT_DRIFT"
        | "IDENTITY_VERDICT_DIGEST_MISMATCH"
        | "IDENTITY_VERDICT_EXPIRED"
        | "IDENTITY_VERDICT_IDENTITY_DRIFT"
        | "IDENTITY_VERDICT_TARGET_DRIFT"
        | "IDENTITY_VERDICT_TYPE_DRIFT"
        | "LCA_RELEASE_DOWNLOAD_HASH_MISMATCH"
        | "LCA_RELEASE_DOWNLOAD_SIZE_MISMATCH"
        | "LCA_RELEASE_UPLOAD_HASH_MISMATCH"
        | "LCA_RELEASE_UPLOAD_SIZE_MISMATCH"
        | "LCA_RELEASE_UPLOAD_URL_METADATA_MISMATCH"
        | "LIBRARY_PROCESS_AMBIGUOUS"
        | "LIFECYCLEMODEL_ALLOCATION_QUANTITY_BASIS_CONFLICT"
        | "OAUTH_STATE_MISMATCH"
        | "OWNER_CONFLICT"
        | "PIN_CONFLICT"
        | "PROCESS_ALLOCATION_WRITE_EVIDENCE_STALE"
        | "PROCESS_CONTENT_CONFLICT"
        | "PROJECTED_REFERENCE_CLOSURE_MISMATCH"
        | "REFERENCE_MISMATCH"
        | "REQUEST_CONFLICT"
        | "REVIEW_STATE_CONFLICT"
        | "REVIEW_TARGET_CONFLICT"
        | "RUNTIME_CACHE_CONFLICT"
        | "RUNTIME_IDENTITY_MISMATCH"
        | "RUNTIME_INSTALL_CONFLICT"
        | "RUNTIME_LEASE_CONFLICT"
        | "SAVE_CONFLICT"
        | "SAVE_DRAFT_READBACK_MISMATCH"
        | "STUDY_EXPORT_RENDERER_MISMATCH"
        | "STUDY_OPERATION_MISMATCH"
        | "STUDY_RECOVERY_BINDING_MISMATCH"
        | "SUPABASE_RUNTIME_PROFILE_MISMATCH"
        | "TARGET_OWNER_MISMATCH"
        | "TRANSLATION_STALE"
        | "VERSION_CONFLICT" => Some(CommandErrorCategory::Conflict),
        _ => None,
    }
}

pub struct FailureInfo {
    pub code: String,
    pub category: CommandErrorCategory,
    pub message: String,
    pub exit_code: u8,
}

fn is_model_input_diagnostic(code: &str) -> bool {
    matches!(
        code,
        "CLI_OFFLINE_NETWORK_BLOCKED"
            | "LIFECYCLEMODEL_PROCESS_IDENTITY_MISMATCH"
            | "LIFECYCLEMODEL_CONNECTION_MAPPING_UNSUPPORTED"
            | "LIFECYCLEMODEL_CONNECTION_VERSION_MISMATCH"
            | "LIFECYCLEMODEL_VARIABLE_INVENTORY_UNSUPPORTED"
            | "LIFECYCLEMODEL_QUANTITY_BASIS_CONFLICT"
            | "LIFECYCLEMODEL_ALLOCATION_QUANTITY_BASIS_CONFLICT"
            | "TRIAGE_INPUT_INVALID"
            | "TRIAGE_APPLY_DOCUMENT_REQUIRED"
            | "ELEMENTARY_DIRECTION_INPUT_INVALID"
    )
}

pub fn command_failure(error: &AppError) -> FailureInfo {
    let invalid_input = error.is_input || error.exit_code == Some(2);
    let category = if error.is_input {
        error.category.unwrap_or(CommandErrorCategory::Input)
    } else {
        command_error_category(&error.code).unwrap_or(if invalid_input {
            CommandErrorCategory::Input
        } else {
            CommandErrorCategory::Service
        })
    };
    let message = if error.is_input || is_model_input_diagnostic(&error.code) {
        error.message.clone()
    } else if category == CommandErrorCategory::Authentication {
        "Authentication or identity verification failed. Inspect auth doctor-auth in the selected environment.".to_string()
    } else {
        "Operation failed. Inspect the command contract, target service and authentication."
            .to_string()
    };
    let exit_code = if error.code == "CLI_OFFLINE_NETWORK_BLOCKED" {
        69
    } else if matches!(
        category,
        CommandErrorCategory::Conflict
            | CommandErrorCategory::Authentication
            | CommandErrorCategory::Authorization
            | CommandErrorCategory::Precondition
            | CommandErrorCategory::NotFoundOrNotVisible
            | CommandErrorCategory::Environment
    ) {
        1
    } else if invalid_input {
        2
    } else {
        1
    };
    FailureInfo {
        code: error.code.clone(),
        category,
        message,
        exit_code,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtifactRecord {
    pub path: String,
    pub purpose: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WarningRecord {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandErrorBody {
    pub category: CommandErrorCategory,
    pub code: String,
    pub message: String,
    #[serde(rename = "httpStatus", skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(rename = "serviceCode", skip_serializing_if = "Option::is_none")]
    pub service_code: Option<String>,
    #[serde(rename = "timedOut", skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandResult {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u8,
    pub operation: String,
    pub status: String,
    pub outcome: String,
    pub summary: String,
    pub data: Value,
    pub context: Value,
    pub completeness: Value,
    pub artifacts: Vec<ArtifactRecord>,
    pub warnings: Vec<WarningRecord>,
    pub error: Option<CommandErrorBody>,
    #[serde(rename = "nextActions")]
    pub next_actions: Vec<NextAction>,
    #[serde(rename = "replyTemplate")]
    pub reply_template: Option<String>,
}

impl CommandResult {
    pub fn new(operation: impl Into<String>) -> Self {
        Self {
            schema_version: 1,
            operation: operation.into(),
            status: "completed".to_string(),
            outcome: "completed".to_string(),
            summary: String::new(),
            data: json!({}),
            context: json!({}),
            completeness: json!({}),
            artifacts: Vec::new(),
            warnings: Vec::new(),
            error: None,
            next_actions: Vec::new(),
            reply_template: None,
        }
    }
}

pub fn category_outcome(category: CommandErrorCategory) -> &'static str {
    match category {
        CommandErrorCategory::Input => "invalid_input",
        CommandErrorCategory::Conflict => "conflict",
        CommandErrorCategory::CapabilityUnsupported => "capability_unsupported",
        CommandErrorCategory::Authentication => "authentication",
        CommandErrorCategory::Authorization => "authorization",
        CommandErrorCategory::Precondition => "precondition",
        CommandErrorCategory::Service => "service",
        CommandErrorCategory::NotFoundOrNotVisible => "not_found_or_not_visible",
        CommandErrorCategory::Environment => "environment",
    }
}

pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path
    }
}

pub fn find_package_root_from(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    for _ in 0..6 {
        let dir = current?;
        if dir.join("assets/reply-templates/query-result.md").is_file() {
            let resolved = fs::canonicalize(dir).unwrap();
            return Some(strip_windows_verbatim_prefix(resolved));
        }
        current = dir.parent();
    }
    None
}

pub fn detect_package_root() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().and_then(find_package_root_from))
}

pub fn attach_reply_template(value: &mut CommandResult, name: &str, package_root: Option<&Path>) {
    let effective = if name == "command-failed"
        && value
            .error
            .as_ref()
            .is_some_and(|err| err.category == CommandErrorCategory::Conflict)
    {
        "conflict-result"
    } else {
        name
    };
    if let Some(root) = package_root {
        let file = root
            .join("assets")
            .join("reply-templates")
            .join(format!("{effective}.md"));
        if file.is_file() {
            value.reply_template = Some(file.to_string_lossy().into_owned());
            return;
        }
    }
    value.warnings.push(WarningRecord {
        code: "REPLY_TEMPLATE_UNAVAILABLE".to_string(),
        message: "Reply template unavailable; use the actual result.".to_string(),
    });
}

pub fn render_result(value: &CommandResult, json: bool, exit_code: u8) -> CliResult {
    if json {
        return CliResult {
            exit_code,
            stdout: format!("{}\n", serde_json::to_string(value).unwrap()),
            stderr: String::new(),
        };
    }
    let mut lines = vec![value.summary.clone()];
    if let Some(err) = &value.error
        && let Some(http_status) = err.http_status
    {
        let display_code = err.service_code.as_deref().unwrap_or(&err.code);
        lines.push(format!("HTTP {http_status} ({display_code})"));
        if err.message != value.summary {
            lines.push(err.message.clone());
        }
    }
    for artifact in &value.artifacts {
        lines.push(format!("{}: {}", artifact.purpose, artifact.path));
    }
    for warning in &value.warnings {
        lines.push(warning.message.clone());
    }
    for next in &value.next_actions {
        lines.push(format!("{}: {}", next.description, next.command));
    }
    if let Some(tpl) = &value.reply_template {
        lines.push(format!("Reply template: {tpl}"));
    }
    CliResult {
        exit_code,
        stdout: format!("{}\n", lines.join("\n")),
        stderr: String::new(),
    }
}

pub fn shell_argument(value: &str, is_windows: bool) -> String {
    if is_windows {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

pub fn resolve_path(cwd: &Path, input: &str) -> PathBuf {
    let raw = Path::new(input);
    let combined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    let mut normalized = PathBuf::new();
    for component in combined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    strip_windows_verbatim_prefix(normalized)
}

pub fn write_private_file_atomic(
    path: &Path,
    content: &str,
    overwrite: bool,
) -> std::io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = PathBuf::from(format!(
        "{}.{}.{}.tmp",
        path.to_string_lossy(),
        std::process::id(),
        seq
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = opts
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(content.as_bytes())
                .and_then(|()| file.sync_all())
        })
        .and_then(|()| {
            if overwrite {
                fs::rename(&temp, path)
            } else {
                fs::hard_link(&temp, path)
            }
        });
    let _ = fs::remove_file(&temp);
    result
}

pub fn write_command_output(
    cwd: &Path,
    file: &str,
    value: &Value,
    force: bool,
) -> Result<ArtifactRecord, AppError> {
    write_command_output_checked(cwd, file, value, force, None)
}

pub fn assert_separate_command_files(
    cwd: &Path,
    file: &str,
    input: Option<&str>,
) -> Result<(), AppError> {
    let output = resolve_path(cwd, file);
    if let Some(inp) = input
        && inp != "-"
    {
        let resolved_in = resolve_path(cwd, inp);
        let source = fs::canonicalize(&resolved_in)
            .map(strip_windows_verbatim_prefix)
            .unwrap_or(resolved_in);
        let mut same = source == output;
        if let Ok(canon_out) = fs::canonicalize(&output).map(strip_windows_verbatim_prefix) {
            same |= source == canon_out;
        }
        #[cfg(unix)]
        if !same && let (Ok(a), Ok(b)) = (fs::metadata(&source), fs::metadata(&output)) {
            use std::os::unix::fs::MetadataExt;
            same |= a.dev() == b.dev() && a.ino() == b.ino();
        }
        if same {
            return Err(AppError::input(
                "OUTPUT_IS_INPUT",
                "Output must not replace the input file.",
            ));
        }
    }
    Ok(())
}

pub fn write_command_output_checked(
    cwd: &Path,
    file: &str,
    value: &Value,
    force: bool,
    input: Option<&str>,
) -> Result<ArtifactRecord, AppError> {
    assert_separate_command_files(cwd, file, input)?;
    let output = resolve_path(cwd, file);
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    write_private_file_atomic(&output, &text, force).map_err(|_| {
        AppError::input(
            "OUTPUT_UNAVAILABLE",
            "Could not write output; choose a writable new path or use --force to replace a separate output.",
        )
    })?;
    Ok(ArtifactRecord {
        path: output.to_string_lossy().into_owned(),
        purpose: "complete_result".to_string(),
        bytes: text.len(),
    })
}

pub fn stringify_json(value: &Value, compact: bool) -> String {
    let body = if compact {
        serde_json::to_string(value).unwrap()
    } else {
        serde_json::to_string_pretty(value).unwrap()
    };
    format!("{body}\n")
}

pub fn write_text_artifact(path: &Path, text: &str) -> std::io::Result<()> {
    write_private_file_atomic(path, text, true)
}

pub fn write_json_artifact(path: &Path, value: &Value, compact: bool) -> std::io::Result<()> {
    write_text_artifact(path, &stringify_json(value, compact))
}

pub fn require_json_object<'a>(
    value: Option<&'a Value>,
    label: &str,
) -> Result<&'a Map<String, Value>, AppError> {
    value.and_then(Value::as_object).ok_or_else(|| {
        AppError::input("OBJECT_REQUIRED", format!("{label} must be a JSON object."))
    })
}

pub fn require_json_text<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a str, AppError> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::input(
                "VALUE_REQUIRED",
                format!("{label} must be a non-empty string."),
            )
        })
}

pub fn write_json_lines_artifact(path: &Path, rows: &[Value]) -> std::io::Result<()> {
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row).unwrap());
        text.push('\n');
    }
    write_text_artifact(path, &text)
}

pub fn read_command_input_from(
    cwd: &Path,
    file: &str,
    stdin: &mut dyn Read,
) -> Result<Value, AppError> {
    let bytes = if file == "-" {
        let mut buf = Vec::new();
        stdin.read_to_end(&mut buf).map_err(|_| {
            AppError::input(
                "INPUT_READ_FAILED",
                "Could not read the input file or stdin.",
            )
        })?;
        buf
    } else {
        fs::read(resolve_path(cwd, file)).map_err(|_| {
            AppError::input(
                "INPUT_READ_FAILED",
                "Could not read the input file or stdin.",
            )
        })?
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| AppError::input("INPUT_INVALID_JSON", "Input must contain valid JSON."))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| AppError::input("INPUT_INVALID_JSON", "Input must contain valid JSON."))?;
    if !parsed.is_object() {
        return Err(AppError::input(
            "INPUT_OBJECT_REQUIRED",
            "Input must be one JSON object.",
        ));
    }
    Ok(parsed)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn format_ecma_f64(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let negative = value.is_sign_negative();
    let abs = value.abs();
    // `serde_json` formats finite floats via `zmij` (Schubfach), matching ECMA-262
    // shortest round-trip decimal digits with even-digit midpoint tie-breaking.
    let raw = serde_json::to_string(&abs).unwrap();
    let (mantissa, raw_exp) = match raw.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().unwrap()),
        None => (raw.as_str(), 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    let combined = format!("{int_part}{frac_part}");
    let trimmed_leading = combined.trim_start_matches('0');
    let leading_zeros = (combined.len() - trimmed_leading.len()) as i32;
    let digits = trimmed_leading.trim_end_matches('0');
    let k = digits.len() as i32;
    let n = raw_exp + (int_part.len() as i32) - leading_zeros;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if k <= n && n <= 21 {
        out.push_str(digits);
        for _ in 0..(n - k) {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        let split = n as usize;
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..(-n) {
            out.push('0');
        }
        out.push_str(digits);
    } else {
        let e = n - 1;
        if k == 1 {
            out.push_str(digits);
        } else {
            out.push_str(&digits[..1]);
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if e >= 0 {
            out.push('+');
        }
        out.push_str(&e.to_string());
    }
    out
}

fn write_js_json(value: &Value, sort_keys: bool, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            out.push_str(&format_ecma_f64(n.as_f64().unwrap()));
        }
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap()),
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_js_json(item, sort_keys, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            if sort_keys {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for (idx, key) in keys.into_iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).unwrap());
                    out.push(':');
                    write_js_json(&map[key], true, out);
                }
            } else {
                for (idx, (key, val)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).unwrap());
                    out.push(':');
                    write_js_json(val, false, out);
                }
            }
            out.push('}');
        }
    }
}

pub fn content_digest(value: &Value) -> String {
    let mut buf = String::new();
    write_js_json(value, false, &mut buf);
    sha256_hex(buf.as_bytes())
}

pub fn stable_json_text(value: &Value) -> String {
    let mut buf = String::new();
    write_js_json(value, true, &mut buf);
    buf
}

pub fn sha256_json(value: &Value) -> String {
    sha256_hex(stable_json_text(value).as_bytes())
}

pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

pub fn base64url_decode(input: &str) -> Result<Vec<u8>, ()> {
    let bytes = input.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(());
    }
    let mut vals = Vec::with_capacity(bytes.len());
    for &b in bytes {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return Err(()),
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    for chunk in vals.chunks(4) {
        let n0 = u32::from(chunk[0]);
        let n1 = u32::from(chunk[1]);
        out.push(((n0 << 2) | (n1 >> 4)) as u8);
        if chunk.len() > 2 {
            let n2 = u32::from(chunk[2]);
            out.push((((n1 & 0x0f) << 4) | (n2 >> 2)) as u8);
            if chunk.len() > 3 {
                let n3 = u32::from(chunk[3]);
                out.push((((n2 & 0x03) << 6) | n3) as u8);
            }
        }
    }
    Ok(out)
}

pub fn next_cursor(offset: usize, binding: &Value) -> String {
    let payload = json!({
        "offset": offset,
        "binding": content_digest(binding),
    });
    base64url_encode(serde_json::to_string(&payload).unwrap().as_bytes())
}

pub fn query_cursor(cursor: Option<&str>, binding: &Value) -> Result<usize, AppError> {
    let Some(raw) = cursor else {
        return Ok(0);
    };
    let invalid = || {
        AppError::input(
            "CURSOR_INVALID",
            "Cursor does not match this query. Keep all filters and page size unchanged.",
        )
    };
    let decoded = base64url_decode(raw).map_err(|()| invalid())?;
    let text = String::from_utf8(decoded).map_err(|_| invalid())?;
    let parsed: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    let expected = content_digest(binding);
    let offset = parsed
        .get("offset")
        .and_then(Value::as_u64)
        .filter(|&v| v <= 9_007_199_254_740_991);
    if parsed.get("binding").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(invalid());
    }
    offset
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(invalid)
}

pub fn resolve_cli_state_directory_with(
    env: &BTreeMap<String, String>,
    cwd: &Path,
    platform: &str,
    home_dir: Option<&str>,
) -> PathBuf {
    if let Some(xdg) = env
        .get("XDG_STATE_HOME")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return resolve_path(cwd, xdg).join("tiangong-lca-cli");
    }
    if platform == "win32"
        && let Some(local) = env
            .get("LOCALAPPDATA")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    {
        return resolve_path(cwd, local).join("tiangong-lca-cli");
    }
    if let Some(home) = home_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_path(cwd, home)
            .join(".local")
            .join("state")
            .join("tiangong-lca-cli");
    }
    resolve_path(cwd, ".tiangong-lca-cli-state")
}

#[cfg(windows)]
const CURRENT_PLATFORM: &str = "win32";
#[cfg(target_os = "macos")]
const CURRENT_PLATFORM: &str = "darwin";
#[cfg(not(any(windows, target_os = "macos")))]
const CURRENT_PLATFORM: &str = "linux";

pub fn resolve_cli_state_directory(env: &BTreeMap<String, String>, cwd: &Path) -> PathBuf {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(String::as_str);
    resolve_cli_state_directory_with(env, cwd, CURRENT_PLATFORM, home)
}

pub fn json_f64(value: f64) -> Value {
    if value == 0.0 {
        return Value::from(0_i64);
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

pub fn format_utc_iso8601_ms(ms: i64) -> String {
    let total_secs = ms.div_euclid(1_000);
    let millis = ms.rem_euclid(1_000) as u32;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u64;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil_from_days algorithm (exact Gregorian proleptic calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

pub fn format_utc_iso8601(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let ms = (dur.as_secs() as i64) * 1_000 + i64::from(dur.subsec_millis());
    format_utc_iso8601_ms(ms)
}

pub fn parse_strict_iso_utc_ms(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    if bytes.len() < 20 || bytes.last() != Some(&b'Z') {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let parse_u64 = |slice: &[u8]| -> Option<u64> {
        if slice.is_empty() || !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(std::str::from_utf8(slice).unwrap().parse::<u64>().unwrap())
    };
    let year = parse_u64(&bytes[0..4])? as i64;
    let month = parse_u64(&bytes[5..7])?;
    let day = parse_u64(&bytes[8..10])?;
    let hour = parse_u64(&bytes[11..13])?;
    let minute = parse_u64(&bytes[14..16])?;
    let second = parse_u64(&bytes[17..19])?;
    let millis: u64 = if bytes.len() == 20 {
        0
    } else if bytes[19] == b'.' && (22..=24).contains(&bytes.len()) {
        let frac = &bytes[20..bytes.len() - 1];
        let val = parse_u64(frac)?;
        match frac.len() {
            1 => val * 100,
            2 => val * 10,
            _ => val,
        }
    } else {
        return None;
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    let secs = days * 86_400 + (hour * 3_600 + minute * 60 + second) as i64;
    let ms = secs * 1_000 + (millis as i64);
    let formatted = format_utc_iso8601_ms(ms);
    if formatted.get(0..19) != raw.get(0..19) {
        return None;
    }
    Some(ms)
}

pub fn render_command_help(manifest: &Map<String, Value>) -> String {
    fn help_lines(value: &Value, prefix: &str) -> Vec<String> {
        match value {
            Value::Array(items) => items
                .iter()
                .flat_map(|item| help_lines(item, prefix))
                .collect(),
            Value::Object(map) => map
                .iter()
                .flat_map(|(key, item)| {
                    let next = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    help_lines(item, &next)
                })
                .collect(),
            Value::String(s) => vec![format!(
                "  {}{s}",
                if prefix.is_empty() {
                    String::new()
                } else {
                    format!("{prefix}: ")
                }
            )],
            other => vec![format!(
                "  {}{other}",
                if prefix.is_empty() {
                    String::new()
                } else {
                    format!("{prefix}: ")
                }
            )],
        }
    }

    let options_value = manifest.get("options").map(|opt| match opt {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|entry| match entry.as_str() {
                    Some(name) if name.starts_with('-') => Value::String(name.to_string()),
                    Some(name) => Value::String(format!("--{name}")),
                    None => entry.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    });

    let sections: [(&str, Option<&Value>); 11] = [
        (
            "Actions",
            manifest
                .get("implementedActions")
                .or_else(|| manifest.get("actions")),
        ),
        ("Unavailable actions", manifest.get("unavailableActions")),
        ("Options", options_value.as_ref()),
        (
            "Input",
            manifest.get("request").or_else(|| manifest.get("input")),
        ),
        ("Defaults", manifest.get("defaults")),
        ("Effects", manifest.get("effects")),
        ("Limits", manifest.get("limitations")),
        ("Results", manifest.get("result")),
        ("Errors", manifest.get("errors")),
        ("Recovery", manifest.get("recovery")),
        ("Examples", manifest.get("examples")),
    ];

    let body = sections
        .into_iter()
        .filter_map(|(title, value)| {
            let val = value?;
            if val.is_null() {
                return None;
            }
            if let Value::Array(items) = val
                && items.is_empty()
            {
                return None;
            }
            if let Value::Object(map) = val
                && map.is_empty()
            {
                return None;
            }
            Some(format!("{title}:\n{}", help_lines(val, "").join("\n")))
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let command = manifest
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("");
    format!("Usage: tiangong-lca {command} [options]\n\n{body}\n")
}

#[derive(Debug, Default)]
pub struct ParsedOptions {
    pub flags: BTreeSet<String>,
    pub singles: BTreeMap<String, String>,
    pub multiples: BTreeMap<String, Vec<String>>,
}

pub fn parse_strict_options(
    args: &[String],
    allowed_options: &[&str],
    boolean_options: &[&str],
    multi_options: &[&str],
    error_message: &str,
) -> Result<ParsedOptions, AppError> {
    let mut parsed = ParsedOptions::default();
    let mut seen_single = BTreeSet::new();
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            if index + 1 < args.len() {
                return Err(AppError::input("ARGUMENTS_INVALID", error_message));
            }
            break;
        }
        if arg == "-h" {
            if !allowed_options.contains(&"help") || !seen_single.insert("help".to_string()) {
                return Err(AppError::input("ARGUMENTS_INVALID", error_message));
            }
            parsed.flags.insert("help".to_string());
            index += 1;
            continue;
        }
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(AppError::input("ARGUMENTS_INVALID", error_message));
        };
        let (name, inline_value) = match rest.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (rest, None),
        };
        if !allowed_options.contains(&name) {
            return Err(AppError::input("ARGUMENTS_INVALID", error_message));
        }
        let is_bool = boolean_options.contains(&name);
        let is_multi = multi_options.contains(&name);
        if !is_multi && !seen_single.insert(name.to_string()) {
            return Err(AppError::input("ARGUMENTS_INVALID", error_message));
        }
        if is_bool {
            if inline_value.is_some() {
                return Err(AppError::input("ARGUMENTS_INVALID", error_message));
            }
            parsed.flags.insert(name.to_string());
            index += 1;
        } else {
            let value = match inline_value {
                Some(v) => {
                    index += 1;
                    v.to_string()
                }
                None => {
                    let Some(next) = args.get(index + 1) else {
                        return Err(AppError::input("ARGUMENTS_INVALID", error_message));
                    };
                    index += 2;
                    next.clone()
                }
            };
            if is_multi {
                parsed
                    .multiples
                    .entry(name.to_string())
                    .or_default()
                    .push(value);
            } else {
                parsed.singles.insert(name.to_string(), value);
            }
        }
    }

    Ok(parsed)
}

pub fn require_text(value: Option<&String>, label: &str) -> Result<String, AppError> {
    match value {
        Some(raw) if !raw.trim().is_empty() => Ok(raw.trim().to_string()),
        _ => Err(AppError::input(
            "VALUE_REQUIRED",
            format!("{label} must be a non-empty string."),
        )),
    }
}

pub fn optional_text(value: Option<&String>, label: &str) -> Result<Option<String>, AppError> {
    match value {
        None => Ok(None),
        Some(raw) => require_text(Some(raw), label).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-env-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn error_categories_and_failures_cover_all_variants() {
        assert_eq!(
            command_error_category("LIBRARY_IMPORT_EMPTY"),
            Some(CommandErrorCategory::Input)
        );
        assert_eq!(
            command_error_category("LIBRARY_NOT_FOUND"),
            Some(CommandErrorCategory::NotFoundOrNotVisible)
        );
        assert_eq!(
            command_error_category("LIBRARY_EXPORT_FORBIDDEN"),
            Some(CommandErrorCategory::Authorization)
        );
        assert_eq!(
            command_error_category("LIBRARY_UPR_REQUIRES_SOLVE"),
            Some(CommandErrorCategory::Precondition)
        );
        assert_eq!(
            command_error_category("CLI_OFFLINE_NETWORK_BLOCKED"),
            Some(CommandErrorCategory::Environment)
        );
        assert_eq!(
            command_error_category("CAPABILITY_UNSUPPORTED"),
            Some(CommandErrorCategory::CapabilityUnsupported)
        );
        assert_eq!(
            command_error_category("SUPABASE_OAUTH_LOGIN_REQUIRED"),
            Some(CommandErrorCategory::Authentication)
        );
        assert_eq!(
            command_error_category("LIBRARY_PROCESS_AMBIGUOUS"),
            Some(CommandErrorCategory::Conflict)
        );
        assert_eq!(command_error_category("UNKNOWN_CUSTOM_CODE"), None);

        for (cat, expected) in [
            (CommandErrorCategory::Input, "invalid_input"),
            (CommandErrorCategory::Conflict, "conflict"),
            (
                CommandErrorCategory::CapabilityUnsupported,
                "capability_unsupported",
            ),
            (CommandErrorCategory::Authentication, "authentication"),
            (CommandErrorCategory::Authorization, "authorization"),
            (CommandErrorCategory::Precondition, "precondition"),
            (CommandErrorCategory::Service, "service"),
            (
                CommandErrorCategory::NotFoundOrNotVisible,
                "not_found_or_not_visible",
            ),
            (CommandErrorCategory::Environment, "environment"),
        ] {
            assert_eq!(category_outcome(cat), expected);
        }

        let offline = AppError::cli("CLI_OFFLINE_NETWORK_BLOCKED", "blocked", 69);
        let offline_mapped = offline.clone().mapped_store();
        assert!(!offline_mapped.is_input);
        let f_off = command_failure(&offline);
        assert_eq!(f_off.exit_code, 69);
        assert_eq!(f_off.message, "blocked");

        let auth = AppError::cli("SUPABASE_OAUTH_LOGIN_REQUIRED", "secret details", 1);
        let f_auth = command_failure(&auth);
        assert_eq!(f_auth.exit_code, 1);
        assert!(
            f_auth
                .message
                .contains("Authentication or identity verification failed")
        );

        let srv = AppError::cli("SOMETHING_ELSE", "raw boom", 1);
        let f_srv = command_failure(&srv);
        assert_eq!(f_srv.category, CommandErrorCategory::Service);
        assert_eq!(f_srv.exit_code, 1);
        assert!(f_srv.message.contains("Operation failed."));

        let cli_input = AppError::cli("OTHER_INPUT", "bad", 2);
        let f_in = command_failure(&cli_input);
        assert_eq!(f_in.category, CommandErrorCategory::Input);
        assert_eq!(f_in.exit_code, 2);

        let inp = AppError::input("VALUE_REQUIRED", "missing");
        assert!(inp.clone().mapped_store().is_input);
        assert_eq!(command_failure(&inp).exit_code, 2);

        let mapped = AppError::cli("LIBRARY_NOT_FOUND", "not found", 1).mapped_store();
        assert!(mapped.is_input);
        assert_eq!(command_failure(&mapped).exit_code, 1);
    }

    #[test]
    fn presentation_paths_files_time_and_help_rendering() {
        let dir = temp_dir("pres");
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\C:\foo")),
            PathBuf::from(r"C:\foo")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from("/tmp/x")),
            PathBuf::from("/tmp/x")
        );
        assert!(find_package_root_from(&dir).is_none());
        assert!(find_package_root_from(Path::new("/")).is_none());
        let mut no_root_tpl = CommandResult::new("op");
        no_root_tpl.summary = "Plain ok".to_string();
        attach_reply_template(&mut no_root_tpl, "query-result", None);
        assert_eq!(no_root_tpl.warnings[0].code, "REPLY_TEMPLATE_UNAVAILABLE");
        let plain_text = render_result(&no_root_tpl, false, 0);
        assert!(plain_text.stdout.contains("Plain ok"));
        // Also cover write_private_file_atomic with no parent component (temp filename in cwd? use error path via empty path).
        assert!(write_private_file_atomic(Path::new(""), "x", true).is_err());
        fs::create_dir_all(dir.join("assets/reply-templates")).unwrap();
        fs::write(dir.join("assets/reply-templates/query-result.md"), "ok").unwrap();
        fs::write(dir.join("assets/reply-templates/conflict-result.md"), "ok").unwrap();
        let nested = dir.join("a/b");
        fs::create_dir_all(&nested).unwrap();
        assert!(find_package_root_from(&nested).is_some());
        let _ = detect_package_root();

        let mut res = CommandResult::new("library search");
        res.summary = "Summary line".to_string();
        res.artifacts.push(ArtifactRecord {
            path: "/tmp/out.json".to_string(),
            purpose: "complete_result".to_string(),
            bytes: 42,
        });
        res.warnings.push(WarningRecord {
            code: "W1".to_string(),
            message: "Warning text".to_string(),
        });
        res.next_actions.push(NextAction {
            description: "Next".to_string(),
            command: "tiangong-lca --help".to_string(),
        });
        res.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Conflict,
            code: "CONFLICT".to_string(),
            message: "Different detail".to_string(),
            http_status: Some(409),
            service_code: None,
            timed_out: None,
        });
        attach_reply_template(&mut res, "command-failed", Some(&dir));
        assert!(
            res.reply_template
                .as_deref()
                .unwrap()
                .ends_with("conflict-result.md")
        );
        let text_out = render_result(&res, false, 1);
        assert!(text_out.stdout.contains("HTTP 409 (CONFLICT)"));
        assert!(text_out.stdout.contains("Different detail"));
        assert!(text_out.stdout.contains("complete_result: /tmp/out.json"));
        assert!(text_out.stdout.contains("Warning text"));
        assert!(text_out.stdout.contains("Next: tiangong-lca --help"));
        assert!(text_out.stdout.contains("Reply template:"));

        let mut missing_tpl = CommandResult::new("op");
        attach_reply_template(&mut missing_tpl, "missing-template", Some(&dir));
        assert_eq!(missing_tpl.warnings[0].code, "REPLY_TEMPLATE_UNAVAILABLE");
        let json_out = render_result(&missing_tpl, true, 0);
        assert!(json_out.stdout.starts_with('{'));

        let mut same_summary_err = CommandResult::new("op");
        same_summary_err.summary = "Same".to_string();
        same_summary_err.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Service,
            code: "ERR".to_string(),
            message: "Same".to_string(),
            http_status: Some(500),
            service_code: Some("57014".to_string()),
            timed_out: Some(true),
        });
        let same_out = render_result(&same_summary_err, false, 1);
        assert!(same_out.stdout.contains("HTTP 500 (57014)"));

        assert_eq!(shell_argument("a'b", false), "'a'\\''b'");
        assert_eq!(shell_argument("a'b", true), "'a''b'");
        assert_eq!(
            resolve_path(&dir, "./sub/../file.json"),
            strip_windows_verbatim_prefix(dir.join("file.json"))
        );
        assert_eq!(
            resolve_path(Path::new("."), "x.json"),
            PathBuf::from("x.json")
        );
        assert_eq!(
            resolve_path(&dir, dir.to_str().unwrap()),
            strip_windows_verbatim_prefix(dir.clone())
        );

        let out_file = dir.join("nested/out.json");
        let art = write_command_output(&dir, out_file.to_str().unwrap(), &json!({"a": 1}), false)
            .unwrap();
        assert!(art.bytes > 0);
        assert!(
            write_command_output(&dir, out_file.to_str().unwrap(), &json!({"a": 2}), false)
                .is_err()
        );
        assert!(
            write_command_output(&dir, out_file.to_str().unwrap(), &json!({"a": 2}), true).is_ok()
        );

        assert_eq!(json_f64(-0.0), json!(0));
        assert_eq!(json_f64(2.0), json!(2));
        assert_eq!(json_f64(0.65), json!(0.65));
        assert_eq!(json_f64(f64::NAN), Value::Null);
        assert_eq!(format_utc_iso8601(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_utc_iso8601(UNIX_EPOCH + Duration::from_secs(1_767_225_600)),
            "2026-01-01T00:00:00.000Z"
        );
        assert_eq!(
            format_utc_iso8601(UNIX_EPOCH + Duration::from_secs(1_780_000_000)),
            "2026-05-28T20:26:40.000Z"
        );

        let mut manifest = Map::new();
        manifest.insert("command".to_string(), json!("demo"));
        manifest.insert("options".to_string(), json!(["help", "-x", 1]));
        manifest.insert(
            "defaults".to_string(),
            json!({"nested": {"limit": 10}, "k": "v"}),
        );
        manifest.insert("errors".to_string(), json!([]));
        manifest.insert("recovery".to_string(), json!({}));
        manifest.insert("result".to_string(), Value::Null);
        let help = render_command_help(&manifest);
        assert!(help.contains("--help"));
        assert!(help.contains("-x"));
        assert!(help.contains("nested.limit: 10"));
        assert!(help.contains("k: v"));

        let mut manifest2 = Map::new();
        manifest2.insert("command".to_string(), json!("demo2"));
        manifest2.insert("options".to_string(), json!("raw-opt"));
        let help2 = render_command_help(&manifest2);
        assert!(help2.contains("raw-opt"));

        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let p = parse_strict_options(
            &s(&[
                "-h",
                "--flag",
                "--name=val",
                "--multi",
                "a",
                "--multi=b",
                "--",
            ]),
            &["help", "flag", "name", "multi"],
            &["help", "flag"],
            &["multi"],
            "bad",
        )
        .unwrap();
        assert!(p.flags.contains("help"));
        assert!(p.flags.contains("flag"));
        assert_eq!(p.singles.get("name").map(String::as_str), Some("val"));
        assert_eq!(p.multiples.get("multi").unwrap(), &s(&["a", "b"]));

        for bad in [
            s(&["--", "pos"]),
            s(&["-h", "-h"]),
            s(&["pos"]),
            s(&["--unknown"]),
            s(&["--name", "a", "--name", "b"]),
            s(&["--flag=true"]),
            s(&["--name"]),
        ] {
            assert!(
                parse_strict_options(
                    &bad,
                    &["help", "flag", "name"],
                    &["help", "flag"],
                    &[],
                    "bad"
                )
                .is_err()
            );
        }
        assert!(require_text(None, "--x").is_err());
        assert!(require_text(Some(&"  ".to_string()), "--x").is_err());
        assert_eq!(
            require_text(Some(&" ok ".to_string()), "--x").unwrap(),
            "ok"
        );
        assert_eq!(optional_text(None, "--x").unwrap(), None);
        assert_eq!(
            optional_text(Some(&" ok ".to_string()), "--x").unwrap(),
            Some("ok".to_string())
        );

        // New shared helpers: stringify, artifacts, separate files, command input, base64url, cursors, state dir.
        assert_eq!(stringify_json(&json!({"a": 1}), true), "{\"a\":1}\n");
        assert!(stringify_json(&json!({"a": 1}), false).contains("\n  \"a\": 1\n"));
        assert!(require_json_object(Some(&json!({})), "x").is_ok());
        assert_eq!(
            require_json_object(Some(&json!(1)), "x").unwrap_err().code,
            "OBJECT_REQUIRED"
        );
        assert_eq!(require_json_text(Some(&json!(" hi ")), "x").unwrap(), "hi");
        assert_eq!(
            require_json_text(Some(&json!("  ")), "x").unwrap_err().code,
            "VALUE_REQUIRED"
        );

        let art_json = dir.join("art.json");
        write_json_artifact(&art_json, &json!({"k": "v"}), true).unwrap();
        assert_eq!(fs::read_to_string(&art_json).unwrap(), "{\"k\":\"v\"}\n");
        let art_jsonl = dir.join("art.jsonl");
        write_json_lines_artifact(&art_jsonl, &[json!({"i": 1}), json!({"i": 2})]).unwrap();
        assert_eq!(
            fs::read_to_string(&art_jsonl).unwrap(),
            "{\"i\":1}\n{\"i\":2}\n"
        );
        assert!(assert_separate_command_files(&dir, art_json.to_str().unwrap(), Some("-")).is_ok());
        assert_eq!(
            assert_separate_command_files(
                &dir,
                art_json.to_str().unwrap(),
                Some(art_json.to_str().unwrap())
            )
            .unwrap_err()
            .code,
            "OUTPUT_IS_INPUT"
        );
        assert_eq!(
            write_command_output_checked(
                &dir,
                art_json.to_str().unwrap(),
                &json!({}),
                true,
                Some(art_json.to_str().unwrap())
            )
            .unwrap_err()
            .code,
            "OUTPUT_IS_INPUT"
        );
        #[cfg(unix)]
        {
            let hard = dir.join("art-hard.json");
            fs::hard_link(&art_json, &hard).unwrap();
            assert_eq!(
                assert_separate_command_files(
                    &dir,
                    hard.to_str().unwrap(),
                    Some(art_json.to_str().unwrap())
                )
                .unwrap_err()
                .code,
                "OUTPUT_IS_INPUT"
            );
        }

        let mut empty_stdin = std::io::Cursor::new(Vec::<u8>::new());
        assert_eq!(
            read_command_input_from(&dir, art_json.to_str().unwrap(), &mut empty_stdin).unwrap(),
            json!({"k": "v"})
        );
        assert_eq!(
            read_command_input_from(&dir, "missing-file.json", &mut empty_stdin)
                .unwrap_err()
                .code,
            "INPUT_READ_FAILED"
        );
        let mut ok_stdin = std::io::Cursor::new(br#"{"from":"stdin"}"#.to_vec());
        assert_eq!(
            read_command_input_from(&dir, "-", &mut ok_stdin).unwrap(),
            json!({"from": "stdin"})
        );
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        assert_eq!(
            read_command_input_from(&dir, "-", &mut FailingReader)
                .unwrap_err()
                .code,
            "INPUT_READ_FAILED"
        );
        let mut bad_utf8 = std::io::Cursor::new(vec![0xff, 0xfe]);
        assert_eq!(
            read_command_input_from(&dir, "-", &mut bad_utf8)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        let mut bad_json = std::io::Cursor::new(b"{".to_vec());
        assert_eq!(
            read_command_input_from(&dir, "-", &mut bad_json)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        let mut arr_json = std::io::Cursor::new(b"[1,2]".to_vec());
        assert_eq!(
            read_command_input_from(&dir, "-", &mut arr_json)
                .unwrap_err()
                .code,
            "INPUT_OBJECT_REQUIRED"
        );

        for sample in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0xfb, 0xff, 0xbf]] {
            let enc = base64url_encode(sample);
            assert_eq!(base64url_decode(&enc).unwrap(), sample);
        }
        assert_eq!(base64url_decode("QUJD+/==").unwrap(), vec![65, 66, 67, 251]);
        assert!(base64url_decode("a").is_err());
        assert!(base64url_decode("!!!!").is_err());

        let binding = json!({"type": "process", "limit": 20});
        assert_eq!(query_cursor(None, &binding).unwrap(), 0);
        let cur = next_cursor(40, &binding);
        assert_eq!(query_cursor(Some(&cur), &binding).unwrap(), 40);
        assert_eq!(
            query_cursor(Some("!!!!"), &binding).unwrap_err().code,
            "CURSOR_INVALID"
        );
        let bad_utf8_cur = base64url_encode(&[0xff, 0xfe]);
        assert_eq!(
            query_cursor(Some(&bad_utf8_cur), &binding)
                .unwrap_err()
                .code,
            "CURSOR_INVALID"
        );
        let bad_json_cur = base64url_encode(b"{");
        assert_eq!(
            query_cursor(Some(&bad_json_cur), &binding)
                .unwrap_err()
                .code,
            "CURSOR_INVALID"
        );
        assert_eq!(
            query_cursor(Some(&cur), &json!({"other": 1}))
                .unwrap_err()
                .code,
            "CURSOR_INVALID"
        );
        let bad_off_cur = base64url_encode(
            json!({"offset": -1, "binding": content_digest(&binding)})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(
            query_cursor(Some(&bad_off_cur), &binding).unwrap_err().code,
            "CURSOR_INVALID"
        );

        let xdg_dir = dir.join("xdg");
        let localapp_dir = dir.join("localapp");
        let home_dir = dir.join("home");
        let mut env_xdg = BTreeMap::new();
        env_xdg.insert(
            "XDG_STATE_HOME".to_string(),
            xdg_dir.to_string_lossy().into_owned(),
        );
        assert_eq!(
            resolve_cli_state_directory_with(
                &env_xdg,
                &dir,
                "linux",
                Some(&home_dir.to_string_lossy())
            ),
            strip_windows_verbatim_prefix(xdg_dir.join("tiangong-lca-cli"))
        );
        let mut env_win = BTreeMap::new();
        env_win.insert(
            "LOCALAPPDATA".to_string(),
            localapp_dir.to_string_lossy().into_owned(),
        );
        assert_eq!(
            resolve_cli_state_directory_with(
                &env_win,
                &dir,
                "win32",
                Some(&home_dir.to_string_lossy())
            ),
            strip_windows_verbatim_prefix(localapp_dir.join("tiangong-lca-cli"))
        );
        let empty_env = BTreeMap::new();
        assert_eq!(
            resolve_cli_state_directory_with(
                &empty_env,
                &dir,
                "linux",
                Some(&home_dir.to_string_lossy())
            ),
            strip_windows_verbatim_prefix(
                home_dir
                    .join(".local")
                    .join("state")
                    .join("tiangong-lca-cli")
            )
        );
        assert_eq!(
            resolve_cli_state_directory_with(&empty_env, &dir, "darwin", None),
            strip_windows_verbatim_prefix(dir.join(".tiangong-lca-cli-state"))
        );
        let _ = resolve_cli_state_directory(&empty_env, &dir);

        let detailed =
            AppError::input_with_details("IDENTITY_SEARCH_INSUFFICIENT", "msg", json!({"a": 1}));
        assert_eq!(detailed.details.as_deref(), Some(&json!({"a": 1})));
        let stable_a = sha256_json(&json!({"b": [2, {"z": 1, "a": 2}], "a": 1}));
        let stable_b = sha256_json(&json!({"a": 1, "b": [2, {"a": 2, "z": 1}]}));
        assert_eq!(stable_a, stable_b);
        assert_eq!(
            content_digest(&json!({"year": 2025.0, "micro": 0.000001})),
            content_digest(&json!({"year": 2025, "micro": 0.000001}))
        );
        assert_eq!(format_ecma_f64(0.0), "0");
        assert_eq!(format_ecma_f64(-0.0), "0");
        assert_eq!(format_ecma_f64(-2025.0), "-2025");
        assert_eq!(format_ecma_f64(1e20), "100000000000000000000");
        assert_eq!(format_ecma_f64(12.5), "12.5");
        assert_eq!(format_ecma_f64(0.000001), "0.000001");
        assert_eq!(format_ecma_f64(1e-7), "1e-7");
        assert_eq!(format_ecma_f64(1.23e-7), "1.23e-7");
        assert_eq!(format_ecma_f64(1e21), "1e+21");
        assert_eq!(format_ecma_f64(1.23e21), "1.23e+21");
        assert_eq!(
            format_ecma_f64("1000000000000000.2".parse().unwrap()),
            "1000000000000000.2"
        );
        assert_eq!(
            format_ecma_f64("1000000000000000.25".parse().unwrap()),
            "1000000000000000.2"
        );
        assert_eq!(
            format_ecma_f64("1000000000000000.35".parse().unwrap()),
            "1000000000000000.4"
        );
        assert_eq!(
            content_digest(&json!([null, true, false, "hi", {"x": 1, "y": 2}])),
            sha256_hex(br#"[null,true,false,"hi",{"x":1,"y":2}]"#)
        );
        assert_eq!(parse_strict_iso_utc_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_strict_iso_utc_ms("2026-03-15T12:34:56.5Z"),
            Some(parse_strict_iso_utc_ms("2026-03-15T12:34:56.50Z").unwrap())
        );
        assert_eq!(
            parse_strict_iso_utc_ms("2026-03-15T12:34:56.500Z"),
            parse_strict_iso_utc_ms("2026-03-15T12:34:56.5Z")
        );
        assert_eq!(
            format_utc_iso8601_ms(parse_strict_iso_utc_ms("2024-02-29T23:59:59.007Z").unwrap()),
            "2024-02-29T23:59:59.007Z"
        );
        assert_eq!(parse_strict_iso_utc_ms("short"), None);
        assert_eq!(parse_strict_iso_utc_ms("2026/01/01T00:00:00Z"), None);
        assert_eq!(parse_strict_iso_utc_ms("2026-01-01T00:00:00.1234Z"), None);
        assert_eq!(parse_strict_iso_utc_ms("2026-01-01T00:00:00.aZ"), None);
        assert_eq!(parse_strict_iso_utc_ms("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_strict_iso_utc_ms("2026-02-30T00:00:00Z"), None);
        for bad in [
            "xxxx-01-01T00:00:00Z",
            "2026-xx-01T00:00:00Z",
            "2026-01-xxT00:00:00Z",
            "2026-01-01Txx:00:00Z",
            "2026-01-01T00:xx:00Z",
            "2026-01-01T00:00:xxZ",
            "2026-01-01T00:00:00.xxxZ",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:60:00Z",
            "2026-01-01T00:00:60Z",
        ] {
            assert_eq!(parse_strict_iso_utc_ms(bad), None);
        }

        for (cat, expected) in [
            (CommandErrorCategory::Input, "input"),
            (CommandErrorCategory::Conflict, "conflict"),
            (
                CommandErrorCategory::CapabilityUnsupported,
                "capability_unsupported",
            ),
            (CommandErrorCategory::Authentication, "authentication"),
            (CommandErrorCategory::Authorization, "authorization"),
            (CommandErrorCategory::Precondition, "precondition"),
            (CommandErrorCategory::Service, "service"),
            (
                CommandErrorCategory::NotFoundOrNotVisible,
                "not_found_or_not_visible",
            ),
            (CommandErrorCategory::Environment, "environment"),
        ] {
            assert_eq!(cat.as_str(), expected);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
