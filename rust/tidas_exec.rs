use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::CliResult;
use crate::envelope::{
    AppError, format_utc_iso8601, parse_strict_options, resolve_path, stringify_json,
};

pub const OPERATION_REPORT_SCHEMA: &str = "tidas.operation-report.v1";
pub const INVOCATION_CONTEXT_SCHEMA: &str = "tidas.invocation-context.v1";
pub const IMPORT_REPORT_SCHEMA: &str = "tidas.import-execution-report.v1";
pub const DOCUMENT_ANALYSIS_PROTOCOL: &str = "document-analysis.v1";

const SOURCE_FORMATS: &[&str] = &[
    "ecospold1",
    "ecospold2",
    "simapro-csv",
    "openlca-jsonld",
    "openlca-process-xlsx",
    "ilcd",
];

#[derive(Debug, Clone)]
pub struct TidasProcessOutput {
    pub status: Option<i32>,
    pub signal: Option<String>,
    pub stdout: String,
    pub stderr: String,
}

pub trait TidasRunner {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<TidasProcessOutput, AppError>;

    fn run_with_stdin(
        &self,
        executable: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        stdin_bytes: &[u8],
    ) -> Result<TidasProcessOutput, AppError>;
}

pub struct SystemTidasRunner;

impl TidasRunner for SystemTidasRunner {
    fn run(
        &self,
        executable: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<TidasProcessOutput, AppError> {
        let mut cmd = Command::new(executable);
        cmd.args(args).current_dir(cwd).env_clear().envs(env);
        let output = cmd.output().map_err(|err| {
            AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED",
                format!("Could not execute the Rust tidas binary: {err}"),
                69,
            )
        })?;
        Ok(TidasProcessOutput {
            status: output.status.code(),
            signal: None,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn run_with_stdin(
        &self,
        executable: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        stdin_bytes: &[u8],
    ) -> Result<TidasProcessOutput, AppError> {
        let mut cmd = Command::new(executable);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|err| {
            AppError::cli(
                "TIDAS_ANALYSIS_EXEC_FAILED",
                format!("Could not execute the Rust tidas binary: {err}"),
                69,
            )
        })?;
        let mut handle = child.stdin.take().unwrap();
        let output = std::thread::scope(|scope| {
            scope.spawn(move || {
                let _ = handle.write_all(stdin_bytes);
            });
            child.wait_with_output()
        })
        .unwrap();
        Ok(TidasProcessOutput {
            status: output.status.code(),
            signal: None,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

pub fn run_document_analysis(
    request: &Value,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    tidas_bin: Option<&str>,
) -> Result<Value, AppError> {
    let executable = resolve_tidas_binary(tidas_bin, env, cwd)?;
    let args = vec![
        "validate".to_string(),
        "-".to_string(),
        "--protocol".to_string(),
        DOCUMENT_ANALYSIS_PROTOCOL.to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--progress".to_string(),
        "never".to_string(),
    ];
    let payload = serde_json::to_vec(request).unwrap();
    let run = runner.run_with_stdin(&executable, &args, cwd, env, &payload)?;
    let report = parse_operation_report(&read_process_report(&run, None)?, "validate")?;
    let _ = assert_exit_contract(&run, &report)?;
    if report["status"].as_str() != Some("succeeded") {
        let diag = report["diagnostics"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|d| d.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("tidas document-analysis.v1 request failed.");
        return Err(AppError::cli("TIDAS_ANALYSIS_FAILED", diag.to_string(), 70));
    }
    let analysis = report["summary"]
        .get("analysis")
        .filter(|val| {
            val.get("protocol").and_then(Value::as_str) == Some(DOCUMENT_ANALYSIS_PROTOCOL)
        })
        .ok_or_else(|| {
            AppError::cli(
                "TIDAS_ANALYSIS_CONTRACT_INCOMPATIBLE",
                format!(
                    "Incompatible tidas validate analysis payload; expected {DOCUMENT_ANALYSIS_PROTOCOL}."
                ),
                69,
            )
        })?;
    Ok(analysis.clone())
}

#[derive(Debug, Clone)]
pub struct DatasetImportLcaOptions {
    pub input_path: String,
    pub output_dir: String,
    pub from_format: Option<String>,
    pub target: Option<String>,
    pub report_path: Option<String>,
    pub write_mapping: bool,
    pub process_bundles: bool,
    pub fail_on_warning: bool,
    pub max_entry_mib: Option<i64>,
    pub memory_budget_mib: Option<i64>,
    pub queue_capacity: Option<i64>,
    pub tidas_bin: Option<String>,
    pub tidas_config: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatasetImportLcaTidasInfo {
    pub executable: String,
    pub version: String,
    pub operation_report_schema: &'static str,
    pub import_report_schema: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatasetImportLcaFiles {
    pub report: Option<String>,
    pub native_import_report: String,
    pub issues: String,
    pub tidas_dir: Option<String>,
    pub ilcd_dir: Option<String>,
    pub mapping_csv: Option<String>,
    pub process_bundles_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatasetImportLcaCommandInfo {
    pub args: Vec<String>,
    pub cwd: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DatasetImportLcaReport {
    pub schema_version: &'static str,
    pub status: String,
    pub exit_class: String,
    pub exit_code: u8,
    pub generated_at_utc: String,
    pub input_path: String,
    pub output_dir: String,
    pub from_format: String,
    pub target: String,
    pub tidas: DatasetImportLcaTidasInfo,
    pub command: DatasetImportLcaCommandInfo,
    pub operation_report: Value,
    pub files: DatasetImportLcaFiles,
}

fn exit_code_for_class(class: &str) -> Option<u8> {
    match class {
        "success" => Some(0),
        "data-issues" => Some(2),
        "usage" => Some(64),
        "unavailable" => Some(69),
        "internal" => Some(70),
        "io" => Some(74),
        "cancelled" => Some(130),
        _ => None,
    }
}

fn is_supported_tidas_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let Some("0") = parts.next() else {
        return false;
    };
    let Some("2" | "3") = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none() && !patch.is_empty() && patch.bytes().all(|b| b.is_ascii_digit())
}

fn normalize_source_format(value: Option<&str>) -> Result<String, AppError> {
    let format = value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    if format == "auto" || SOURCE_FORMATS.contains(&format) {
        Ok(format.to_string())
    } else {
        Err(AppError::cli(
            "DATASET_IMPORT_LCA_SOURCE_FORMAT_INVALID",
            format!(
                "--from-format must be auto or one of: {}.",
                SOURCE_FORMATS.join(", ")
            ),
            2,
        ))
    }
}

fn normalize_target(value: Option<&str>) -> Result<String, AppError> {
    let target = value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tidas");
    if matches!(target, "tidas" | "ilcd" | "both") {
        Ok(target.to_string())
    } else {
        Err(AppError::cli(
            "DATASET_IMPORT_LCA_TARGET_INVALID",
            "--target must be 'tidas', 'ilcd', or 'both'.",
            2,
        ))
    }
}

fn require_positive_int(flag: &str, value: Option<i64>) -> Result<(), AppError> {
    if let Some(v) = value
        && v <= 0
    {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID",
            format!("{flag} must be a positive integer."),
            2,
        ));
    }
    Ok(())
}

fn resolve_tidas_binary(
    explicit: Option<&str>,
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<String, AppError> {
    let candidate = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.get("TIDAS_BIN")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("tidas");
    if Path::new(candidate).is_absolute() || candidate.contains('/') || candidate.contains('\\') {
        let resolved = resolve_path(cwd, candidate);
        if !resolved.exists() {
            return Err(AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_NOT_FOUND",
                format!("Rust tidas binary not found: {}", resolved.display()),
                69,
            ));
        }
        return Ok(resolved.to_string_lossy().into_owned());
    }
    Ok(candidate.to_string())
}

fn read_process_report(
    run: &TidasProcessOutput,
    report_path: Option<&Path>,
) -> Result<String, AppError> {
    let cancelled = run.status == Some(130) || run.signal.as_deref() == Some("SIGINT");
    if let Some(path) = report_path {
        if !path.exists() {
            if cancelled {
                return Err(AppError::cli(
                    "DATASET_IMPORT_LCA_CANCELLED",
                    "tidas import was cancelled before a complete machine report was available.",
                    130,
                ));
            }
            return Err(AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING",
                format!(
                    "tidas did not write the requested machine report: {}",
                    path.display()
                ),
                70,
            ));
        }
        return std::fs::read_to_string(path).map_err(|_| {
            AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING",
                format!(
                    "tidas did not write the requested machine report: {}",
                    path.display()
                ),
                70,
            )
        });
    }
    if run.stdout.trim().is_empty() {
        return Err(if cancelled {
            AppError::cli(
                "DATASET_IMPORT_LCA_CANCELLED",
                "tidas import was cancelled before a complete machine report was available.",
                130,
            )
        } else {
            AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING",
                "tidas did not emit a machine-readable operation report.",
                70,
            )
        });
    }
    Ok(run.stdout.clone())
}

fn parse_operation_report(text: &str, expected_command: &str) -> Result<Value, AppError> {
    let value: Value = serde_json::from_str(text).map_err(|_| {
        AppError::cli(
            "DATASET_IMPORT_LCA_TIDAS_REPORT_INVALID",
            "tidas emitted invalid JSON instead of its machine operation report.",
            70,
        )
    })?;
    let valid = value.is_object()
        && value.get("schema_version").and_then(Value::as_str) == Some(OPERATION_REPORT_SCHEMA)
        && value.get("command").and_then(Value::as_str) == Some(expected_command)
        && value
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| {
                matches!(
                    s,
                    "succeeded" | "completed-with-issues" | "failed" | "cancelled"
                )
            })
        && value
            .get("exit_class")
            .and_then(Value::as_str)
            .and_then(exit_code_for_class)
            .is_some()
        && value
            .get("completeness")
            .and_then(Value::as_str)
            .is_some_and(|c| matches!(c, "complete" | "partial" | "not-started"))
        && value
            .get("invocation")
            .and_then(Value::as_object)
            .is_some_and(|inv| {
                inv.get("schema_version").and_then(Value::as_str) == Some(INVOCATION_CONTEXT_SCHEMA)
                    && inv.get("input_policy").and_then(Value::as_str)
                        == Some("explicit-path-or-dash")
                    && inv
                        .get("report_destination")
                        .and_then(Value::as_str)
                        .is_some_and(|d| matches!(d, "stdout" | "file"))
                    && inv.get("diagnostic_destination").and_then(Value::as_str) == Some("stderr")
            })
        && value.get("summary").is_some_and(Value::is_object)
        && value.get("diagnostics").is_some_and(Value::is_array)
        && value.get("artifacts").is_some_and(Value::is_array)
        && value.get("next_actions").is_some_and(Value::is_array);
    if !valid {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_TIDAS_CONTRACT_INCOMPATIBLE",
            format!(
                "Incompatible tidas {expected_command} machine contract; expected {OPERATION_REPORT_SCHEMA}."
            ),
            69,
        ));
    }
    Ok(value)
}

fn assert_exit_contract(run: &TidasProcessOutput, report: &Value) -> Result<u8, AppError> {
    let class = report["exit_class"].as_str().unwrap();
    let expected = exit_code_for_class(class).unwrap();
    if run.status != Some(i32::from(expected)) {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH",
            format!(
                "tidas exit status {:?} disagrees with report exit class {class} ({expected}).",
                run.status
            ),
            70,
        ));
    }
    Ok(expected)
}

fn read_compatible_version(report: &Value) -> Result<String, AppError> {
    let version = report["summary"]
        .get("binary_version")
        .and_then(Value::as_str);
    if report["status"].as_str() != Some("succeeded")
        || report["exit_class"].as_str() != Some("success")
        || report["completeness"].as_str() != Some("complete")
        || report["summary"]
            .get("operation_report_schema")
            .and_then(Value::as_str)
            != Some(OPERATION_REPORT_SCHEMA)
        || version.is_none_or(|v| !is_supported_tidas_version(v))
    {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_TIDAS_VERSION_INCOMPATIBLE",
            "Incompatible tidas binary: dataset import requires a stable contract-compatible 0.2.x or 0.3.x release.",
            69,
        ));
    }
    Ok(version.unwrap().to_string())
}

fn assert_import_contract(report: &Value) -> Result<(), AppError> {
    if matches!(
        report["status"].as_str(),
        Some("succeeded" | "completed-with-issues")
    ) {
        let valid = report["summary"]
            .get("import")
            .and_then(Value::as_object)
            .and_then(|imp| imp.get("schema_version"))
            .and_then(Value::as_str)
            == Some(IMPORT_REPORT_SCHEMA);
        if !valid {
            return Err(AppError::cli(
                "DATASET_IMPORT_LCA_TIDAS_IMPORT_CONTRACT_INCOMPATIBLE",
                format!("Incompatible tidas import summary; expected {IMPORT_REPORT_SCHEMA}."),
                69,
            ));
        }
    }
    Ok(())
}

pub fn run_dataset_import_lca_convert(
    options: &DatasetImportLcaOptions,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
) -> Result<DatasetImportLcaReport, AppError> {
    if options.input_path.trim().is_empty() {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_INPUT_REQUIRED",
            "Missing required --input value.",
            2,
        ));
    }
    let input_resolved = resolve_path(cwd, &options.input_path);
    if !input_resolved.exists() {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_INPUT_NOT_FOUND",
            format!("Input path not found: {}", input_resolved.display()),
            2,
        ));
    }
    if options.output_dir.trim().is_empty() {
        return Err(AppError::cli(
            "DATASET_IMPORT_LCA_OUTPUT_DIR_REQUIRED",
            "Missing required --output-dir value.",
            2,
        ));
    }
    let output_resolved = resolve_path(cwd, &options.output_dir);
    let from_format = normalize_source_format(options.from_format.as_deref())?;
    let target = normalize_target(options.target.as_deref())?;
    let executable = resolve_tidas_binary(options.tidas_bin.as_deref(), env, cwd)?;
    let report_path: Option<PathBuf> = options
        .report_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(cwd, p));
    let config_path: Option<PathBuf> = options
        .tidas_config
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(cwd, p));

    require_positive_int("--max-entry-mib", options.max_entry_mib)?;
    require_positive_int("--memory-budget-mib", options.memory_budget_mib)?;
    require_positive_int("--queue-capacity", options.queue_capacity)?;

    let version_args = vec![
        "version".to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--progress".to_string(),
        "never".to_string(),
    ];
    let version_run = runner.run(&executable, &version_args, cwd, env)?;
    let version_report =
        parse_operation_report(&read_process_report(&version_run, None)?, "version")?;
    let _ = assert_exit_contract(&version_run, &version_report)?;
    let version = read_compatible_version(&version_report)?;

    let mut import_args = vec![
        "import".to_string(),
        input_resolved.to_string_lossy().into_owned(),
        "--output".to_string(),
        output_resolved.to_string_lossy().into_owned(),
        "--target".to_string(),
        target.clone(),
        "--format".to_string(),
        "json".to_string(),
        "--progress".to_string(),
        "never".to_string(),
    ];
    if from_format != "auto" {
        import_args.push("--from-format".to_string());
        import_args.push(from_format.clone());
    }
    if let Some(rp) = &report_path {
        import_args.push("--report".to_string());
        import_args.push(rp.to_string_lossy().into_owned());
    }
    if let Some(cp) = &config_path {
        import_args.push("--config".to_string());
        import_args.push(cp.to_string_lossy().into_owned());
    }
    if options.write_mapping {
        import_args.push("--write-mapping".to_string());
    }
    if !options.process_bundles {
        import_args.push("--no-process-bundles".to_string());
    }
    if options.fail_on_warning {
        import_args.push("--fail-on-warning".to_string());
    }
    if let Some(v) = options.max_entry_mib {
        import_args.push("--max-entry-mib".to_string());
        import_args.push(v.to_string());
    }
    if let Some(v) = options.memory_budget_mib {
        import_args.push("--memory-budget-mib".to_string());
        import_args.push(v.to_string());
    }
    if let Some(v) = options.queue_capacity {
        import_args.push("--queue-capacity".to_string());
        import_args.push(v.to_string());
    }

    let import_run = runner.run(&executable, &import_args, cwd, env)?;
    let operation_report = parse_operation_report(
        &read_process_report(&import_run, report_path.as_deref())?,
        "import",
    )?;
    let exit_code = assert_exit_contract(&import_run, &operation_report)?;
    assert_import_contract(&operation_report)?;

    let complete = operation_report["completeness"].as_str() == Some("complete");
    let status = operation_report["status"].as_str().unwrap().to_string();
    let exit_class = operation_report["exit_class"].as_str().unwrap().to_string();

    Ok(DatasetImportLcaReport {
        schema_version: "tiangong-lca.dataset-import-lca-report.v2",
        status,
        exit_class,
        exit_code,
        generated_at_utc: format_utc_iso8601(SystemTime::now()),
        input_path: input_resolved.to_string_lossy().into_owned(),
        output_dir: output_resolved.to_string_lossy().into_owned(),
        from_format,
        target: target.clone(),
        tidas: DatasetImportLcaTidasInfo {
            executable,
            version,
            operation_report_schema: OPERATION_REPORT_SCHEMA,
            import_report_schema: IMPORT_REPORT_SCHEMA,
        },
        command: DatasetImportLcaCommandInfo {
            args: import_args,
            cwd: cwd.to_string_lossy().into_owned(),
            stderr: import_run.stderr,
        },
        operation_report,
        files: DatasetImportLcaFiles {
            report: report_path.map(|p| p.to_string_lossy().into_owned()),
            native_import_report: output_resolved
                .join("import-report.json")
                .to_string_lossy()
                .into_owned(),
            issues: output_resolved
                .join("issues.jsonl")
                .to_string_lossy()
                .into_owned(),
            tidas_dir: (complete && matches!(target.as_str(), "tidas" | "both"))
                .then(|| output_resolved.join("tidas").to_string_lossy().into_owned()),
            ilcd_dir: (complete && matches!(target.as_str(), "ilcd" | "both"))
                .then(|| output_resolved.join("ilcd").to_string_lossy().into_owned()),
            mapping_csv: (complete && options.write_mapping).then(|| {
                output_resolved
                    .join("mapping.csv.gz")
                    .to_string_lossy()
                    .into_owned()
            }),
            process_bundles_dir: (complete && options.process_bundles).then(|| {
                output_resolved
                    .join("process-bundles")
                    .to_string_lossy()
                    .into_owned()
            }),
        },
    })
}

fn render_dataset_import_lca_help() -> &'static str {
    "Usage:
  tiangong-lca dataset import-lca convert --input <path> --output-dir <dir> [options]

Options:
  --input <path>          Source file, directory, or package to import
  --output-dir <dir>      Output directory atomically published by tidas
  --from-format <format>  auto, ecospold1, ecospold2, openlca-jsonld, openlca-process-xlsx, simapro-csv, ilcd
  --target <target>       tidas | ilcd | both (default: tidas)
  --report <file>         Persist the native operation report atomically instead of using tidas stdout
  --write-mapping         Write deterministic mapping.csv.gz
  --no-process-bundles    Disable per-process dependency bundle generation
  --fail-on-warning       Return non-zero when converter warnings are present
  --max-entry-mib <n>     Maximum source-entry size in MiB (tidas default: 128)
  --memory-budget-mib <n> Maximum accounted in-flight memory in MiB (tidas default: 512)
  --queue-capacity <n>    Maximum items in each bounded queue (tidas default: 256)
  --tidas-bin <path>      Rust tidas executable (default: TIDAS_BIN, then tidas on PATH)
  --tidas-config <path>   Explicit tidas config file (otherwise TIDAS_CONFIG is honored)
  --json                  Print compact JSON
  -h, --help

Outputs written under --output-dir:
  - import-report.json and issues.jsonl
  - tidas/ when target includes TIDAS
  - ilcd/ when target includes ILCD
  - process-bundles/ by default
  - mapping.csv.gz when --write-mapping is used

Runtime contract:
  - Linux x86_64/ARM64, macOS Apple Silicon (arm64), and Windows x86_64 are supported.
  - Windows ARM64 is unsupported.
  - The binary must report tidas.operation-report.v1 and a stable 0.2.x or 0.3.x version.
  - Import publication, cancellation cleanup, and domain validation remain owned by Rust tidas."
}

fn parse_positive_int_flag(value: Option<&String>, flag: &str) -> Result<Option<i64>, AppError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let parsed = raw.trim().parse::<i64>().ok().filter(|&n| n > 0);
    parsed.map(Some).ok_or_else(|| {
        AppError::cli(
            "DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID",
            format!("{flag} must be a positive integer."),
            2,
        )
    })
}

pub fn run_dataset_import_lca_command(
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn TidasRunner,
    emit_json_stdout: bool,
) -> CliResult {
    let action = args.first().map(String::as_str).unwrap_or("");
    if action.is_empty() || action == "--help" || action == "-h" {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_dataset_import_lca_help()),
            stderr: String::new(),
        };
    }
    if action != "convert" {
        return crate::cli_failure(
            "DATASET_IMPORT_LCA_ACTION_INVALID",
            "dataset import-lca action must be 'convert'.".to_string(),
            2,
            emit_json_stdout,
            None,
        );
    }
    let parsed = match parse_strict_options(
        &args[1..],
        &[
            "help",
            "json",
            "input",
            "output-dir",
            "from-format",
            "target",
            "report",
            "write-mapping",
            "no-process-bundles",
            "fail-on-warning",
            "max-entry-mib",
            "memory-budget-mib",
            "queue-capacity",
            "tidas-bin",
            "tidas-config",
        ],
        &[
            "help",
            "json",
            "write-mapping",
            "no-process-bundles",
            "fail-on-warning",
        ],
        &[],
        "Invalid dataset import-lca convert arguments.",
    ) {
        Ok(p) => p,
        Err(err) => {
            return crate::cli_failure("INVALID_ARGS", err.message, 2, emit_json_stdout, None);
        }
    };
    if parsed.flags.contains("help") {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_dataset_import_lca_help()),
            stderr: String::new(),
        };
    }
    let run_result = (|| -> Result<DatasetImportLcaReport, AppError> {
        let options = DatasetImportLcaOptions {
            input_path: parsed.singles.get("input").cloned().unwrap_or_default(),
            output_dir: parsed
                .singles
                .get("output-dir")
                .cloned()
                .unwrap_or_default(),
            from_format: parsed.singles.get("from-format").cloned(),
            target: parsed.singles.get("target").cloned(),
            report_path: parsed.singles.get("report").cloned(),
            write_mapping: parsed.flags.contains("write-mapping"),
            process_bundles: !parsed.flags.contains("no-process-bundles"),
            fail_on_warning: parsed.flags.contains("fail-on-warning"),
            max_entry_mib: parse_positive_int_flag(
                parsed.singles.get("max-entry-mib"),
                "--max-entry-mib",
            )?,
            memory_budget_mib: parse_positive_int_flag(
                parsed.singles.get("memory-budget-mib"),
                "--memory-budget-mib",
            )?,
            queue_capacity: parse_positive_int_flag(
                parsed.singles.get("queue-capacity"),
                "--queue-capacity",
            )?,
            tidas_bin: parsed.singles.get("tidas-bin").cloned(),
            tidas_config: parsed.singles.get("tidas-config").cloned(),
        };
        run_dataset_import_lca_convert(&options, cwd, env, runner)
    })();
    match run_result {
        Ok(report) => CliResult {
            exit_code: report.exit_code,
            stdout: stringify_json(
                &serde_json::to_value(&report).unwrap(),
                parsed.flags.contains("json"),
            ),
            stderr: String::new(),
        },
        Err(err) => crate::cli_failure(
            &err.code,
            err.message,
            err.exit_code.unwrap_or(1),
            emit_json_stdout,
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-tidas-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockRunner {
        outputs: RefCell<Vec<Result<TidasProcessOutput, AppError>>>,
        seen: RefCell<Vec<Vec<String>>>,
    }

    impl MockRunner {
        fn new(outputs: Vec<Result<TidasProcessOutput, AppError>>) -> Self {
            Self {
                outputs: RefCell::new(outputs),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl TidasRunner for MockRunner {
        fn run(
            &self,
            _executable: &str,
            args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            self.seen.borrow_mut().push(args.to_vec());
            self.outputs.borrow_mut().remove(0)
        }

        fn run_with_stdin(
            &self,
            _executable: &str,
            args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            _stdin_bytes: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            self.seen.borrow_mut().push(args.to_vec());
            self.outputs.borrow_mut().remove(0)
        }
    }

    fn valid_version_json(ver: &str) -> String {
        json!({
            "schema_version": OPERATION_REPORT_SCHEMA,
            "command": "version",
            "status": "succeeded",
            "exit_class": "success",
            "completeness": "complete",
            "invocation": {
                "schema_version": INVOCATION_CONTEXT_SCHEMA,
                "input_policy": "explicit-path-or-dash",
                "report_destination": "stdout",
                "diagnostic_destination": "stderr"
            },
            "summary": {
                "operation_report_schema": OPERATION_REPORT_SCHEMA,
                "binary_version": ver
            },
            "diagnostics": [],
            "artifacts": [],
            "next_actions": []
        })
        .to_string()
    }

    fn valid_import_json(
        status: &str,
        exit_class: &str,
        completeness: &str,
        with_summary: bool,
    ) -> String {
        let summary = if with_summary {
            json!({ "import": { "schema_version": IMPORT_REPORT_SCHEMA } })
        } else {
            json!({})
        };
        json!({
            "schema_version": OPERATION_REPORT_SCHEMA,
            "command": "import",
            "status": status,
            "exit_class": exit_class,
            "completeness": completeness,
            "invocation": {
                "schema_version": INVOCATION_CONTEXT_SCHEMA,
                "input_policy": "explicit-path-or-dash",
                "report_destination": "stdout",
                "diagnostic_destination": "stderr"
            },
            "summary": summary,
            "diagnostics": [],
            "artifacts": [],
            "next_actions": []
        })
        .to_string()
    }

    fn out(status: Option<i32>, signal: Option<&str>, stdout: String) -> TidasProcessOutput {
        TidasProcessOutput {
            status,
            signal: signal.map(ToString::to_string),
            stdout,
            stderr: String::new(),
        }
    }

    #[test]
    fn tidas_exec_covers_system_runner_validation_and_all_contracts() {
        let dir = temp_dir("all");
        let input = dir.join("src.zip");
        fs::write(&input, "x").unwrap();
        let cfg = dir.join("tidas.toml");
        fs::write(&cfg, "").unwrap();
        let env = BTreeMap::new();

        // SystemTidasRunner: missing binary fails, current_exe runs cleanly.
        let sys = SystemTidasRunner;
        assert_eq!(
            sys.run("/nonexistent/tidas-bin-xyz", &[], &dir, &env)
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED"
        );
        let self_exe = std::env::current_exe().unwrap();
        let ran = sys
            .run(
                self_exe.to_str().unwrap(),
                &["--version".to_string()],
                &dir,
                &env,
            )
            .unwrap();
        assert!(ran.status.is_some());

        // Exit code classes & version checks.
        for (cls, code) in [
            ("success", Some(0)),
            ("data-issues", Some(2)),
            ("usage", Some(64)),
            ("unavailable", Some(69)),
            ("internal", Some(70)),
            ("io", Some(74)),
            ("cancelled", Some(130)),
            ("other", None),
        ] {
            assert_eq!(exit_code_for_class(cls), code);
        }
        assert!(is_supported_tidas_version("0.2.0"));
        assert!(is_supported_tidas_version("0.3.10"));
        assert!(!is_supported_tidas_version("1.0.0"));
        assert!(!is_supported_tidas_version("0.1.0"));
        assert!(!is_supported_tidas_version("0.2"));
        assert!(!is_supported_tidas_version("0.2.x"));

        // Input validation errors.
        let base_opts = DatasetImportLcaOptions {
            input_path: input.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            from_format: Some("ecospold2".to_string()),
            target: Some("both".to_string()),
            report_path: None,
            write_mapping: true,
            process_bundles: true,
            fail_on_warning: true,
            max_entry_mib: Some(64),
            memory_budget_mib: Some(256),
            queue_capacity: Some(128),
            tidas_bin: None,
            tidas_config: Some(cfg.to_string_lossy().into_owned()),
        };

        let mut bad = base_opts.clone();
        bad.input_path = " ".to_string();
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_INPUT_REQUIRED"
        );
        let mut bad = base_opts.clone();
        bad.input_path = dir.join("missing.zip").to_string_lossy().into_owned();
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_INPUT_NOT_FOUND"
        );
        let mut bad = base_opts.clone();
        bad.output_dir = "".to_string();
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_OUTPUT_DIR_REQUIRED"
        );
        let mut bad = base_opts.clone();
        bad.from_format = Some("unknown".to_string());
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_SOURCE_FORMAT_INVALID"
        );
        let mut bad = base_opts.clone();
        bad.target = Some("invalid".to_string());
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TARGET_INVALID"
        );
        let mut bad = base_opts.clone();
        bad.tidas_bin = Some(dir.join("missing-tidas").to_string_lossy().into_owned());
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_NOT_FOUND"
        );
        let mut bad = base_opts.clone();
        bad.max_entry_mib = Some(0);
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID"
        );
        let mut bad = base_opts.clone();
        bad.memory_budget_mib = Some(0);
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID"
        );
        let mut bad = base_opts.clone();
        bad.queue_capacity = Some(0);
        assert_eq!(
            run_dataset_import_lca_convert(&bad, &dir, &env, &MockRunner::new(vec![]))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID"
        );

        // Error propagation through run_dataset_import_lca_convert for both version & import steps.
        assert_eq!(
            run_dataset_import_lca_convert(
                &base_opts,
                &dir,
                &env,
                &MockRunner::new(vec![Err(AppError::cli(
                    "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED",
                    "fail",
                    69
                ))])
            )
            .unwrap_err()
            .code,
            "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED"
        );
        for (ver_out, imp_out_opt, expected_code) in [
            (
                out(Some(0), None, String::new()),
                None,
                "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING",
            ),
            (
                out(Some(0), None, "{".to_string()),
                None,
                "DATASET_IMPORT_LCA_TIDAS_REPORT_INVALID",
            ),
            (
                out(Some(1), None, valid_version_json("0.3.10")),
                None,
                "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH",
            ),
            (
                out(Some(0), None, valid_version_json("0.1.0")),
                None,
                "DATASET_IMPORT_LCA_TIDAS_VERSION_INCOMPATIBLE",
            ),
            (
                out(Some(0), None, valid_version_json("0.3.10")),
                Some(Err(AppError::cli(
                    "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED",
                    "imp fail",
                    69,
                ))),
                "DATASET_IMPORT_LCA_TIDAS_EXEC_FAILED",
            ),
            (
                out(Some(0), None, valid_version_json("0.3.10")),
                Some(Ok(out(Some(0), None, String::new()))),
                "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING",
            ),
            (
                out(Some(0), None, valid_version_json("0.3.10")),
                Some(Ok(out(Some(0), None, "{".to_string()))),
                "DATASET_IMPORT_LCA_TIDAS_REPORT_INVALID",
            ),
            (
                out(Some(0), None, valid_version_json("0.3.10")),
                Some(Ok(out(
                    Some(1),
                    None,
                    valid_import_json("succeeded", "success", "complete", true),
                ))),
                "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH",
            ),
            (
                out(Some(0), None, valid_version_json("0.3.10")),
                Some(Ok(out(
                    Some(0),
                    None,
                    valid_import_json("succeeded", "success", "complete", false),
                ))),
                "DATASET_IMPORT_LCA_TIDAS_IMPORT_CONTRACT_INCOMPATIBLE",
            ),
        ] {
            let mut outputs = vec![Ok(ver_out)];
            if let Some(imp) = imp_out_opt {
                outputs.push(imp);
            }
            assert_eq!(
                run_dataset_import_lca_convert(&base_opts, &dir, &env, &MockRunner::new(outputs))
                    .unwrap_err()
                    .code,
                expected_code
            );
        }

        // Full happy path with all optional args + TIDAS_BIN env resolution.
        let mut env_with_bin = BTreeMap::new();
        env_with_bin.insert(
            "TIDAS_BIN".to_string(),
            self_exe.to_string_lossy().into_owned(),
        );
        let runner = MockRunner::new(vec![
            Ok(out(Some(0), None, valid_version_json("0.3.10"))),
            Ok(out(
                Some(0),
                None,
                valid_import_json("succeeded", "success", "complete", true),
            )),
        ]);
        let report =
            run_dataset_import_lca_convert(&base_opts, &dir, &env_with_bin, &runner).unwrap();
        assert!(report.files.tidas_dir.is_some());
        assert!(report.files.ilcd_dir.is_some());
        assert!(report.files.mapping_csv.is_some());
        assert!(report.files.process_bundles_dir.is_some());
        assert!(runner.seen.borrow()[1].contains(&"--fail-on-warning".to_string()));

        // Report file reading, missing report, cancelled, invalid JSON, bad contract, exit mismatch, incompatible version/import.
        let report_file = dir.join("rep.json");
        fs::write(
            &report_file,
            valid_import_json("failed", "data-issues", "partial", false),
        )
        .unwrap();
        let mut file_opts = base_opts.clone();
        file_opts.report_path = Some(report_file.to_string_lossy().into_owned());
        file_opts.process_bundles = false;
        let runner = MockRunner::new(vec![
            Ok(out(Some(0), None, valid_version_json("0.3.10"))),
            Ok(out(Some(2), None, String::new())),
        ]);
        let rep2 = run_dataset_import_lca_convert(&file_opts, &dir, &env, &runner).unwrap();
        assert!(rep2.files.tidas_dir.is_none());

        let missing_rep = dir.join("no-rep.json");
        assert_eq!(
            read_process_report(&out(Some(130), None, String::new()), Some(&missing_rep))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_CANCELLED"
        );
        assert_eq!(
            read_process_report(&out(Some(1), None, String::new()), Some(&missing_rep))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING"
        );
        // Unreadable directory passed as report_path triggers read_to_string error.
        assert_eq!(
            read_process_report(&out(Some(0), None, String::new()), Some(&dir))
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING"
        );
        assert_eq!(
            read_process_report(&out(None, Some("SIGINT"), String::new()), None)
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_CANCELLED"
        );
        assert_eq!(
            read_process_report(&out(Some(0), None, "  ".to_string()), None)
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING"
        );
        assert_eq!(
            parse_operation_report("{bad", "version").unwrap_err().code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_INVALID"
        );
        assert_eq!(
            parse_operation_report("{}", "version").unwrap_err().code,
            "DATASET_IMPORT_LCA_TIDAS_CONTRACT_INCOMPATIBLE"
        );
        let parsed_ver = parse_operation_report(&valid_version_json("0.1.0"), "version").unwrap();
        assert_eq!(
            assert_exit_contract(&out(Some(1), None, String::new()), &parsed_ver)
                .unwrap_err()
                .code,
            "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH"
        );
        assert_eq!(
            read_compatible_version(&parsed_ver).unwrap_err().code,
            "DATASET_IMPORT_LCA_TIDAS_VERSION_INCOMPATIBLE"
        );
        let bad_imp = parse_operation_report(
            &valid_import_json("succeeded", "success", "complete", false),
            "import",
        )
        .unwrap();
        assert_eq!(
            assert_import_contract(&bad_imp).unwrap_err().code,
            "DATASET_IMPORT_LCA_TIDAS_IMPORT_CONTRACT_INCOMPATIBLE"
        );

        // CLI command wrapper coverage: help, invalid action, bad options, bad bounds, success & error.
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        let help1 =
            run_dataset_import_lca_command(&[], &dir, &env, &MockRunner::new(vec![]), false);
        assert_eq!(help1.exit_code, 0);
        assert!(help1.stdout.contains("dataset import-lca convert"));
        let help2 = run_dataset_import_lca_command(
            &s(&["convert", "--help"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            false,
        );
        assert_eq!(help2.exit_code, 0);
        let bad_act = run_dataset_import_lca_command(
            &s(&["bogus"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            true,
        );
        assert_eq!(bad_act.exit_code, 2);
        assert!(bad_act.stderr.contains("DATASET_IMPORT_LCA_ACTION_INVALID"));
        let bad_opt = run_dataset_import_lca_command(
            &s(&["convert", "--nope"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            true,
        );
        assert_eq!(bad_opt.exit_code, 2);
        assert!(bad_opt.stderr.contains("INVALID_ARGS"));
        let bad_bound = run_dataset_import_lca_command(
            &s(&["convert", "--max-entry-mib", "0"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            true,
        );
        assert_eq!(bad_bound.exit_code, 2);
        assert!(
            bad_bound
                .stderr
                .contains("DATASET_IMPORT_LCA_RUNTIME_BOUND_INVALID")
        );
        let bad_bound2 = run_dataset_import_lca_command(
            &s(&["convert", "--memory-budget-mib", "abc"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            true,
        );
        assert_eq!(bad_bound2.exit_code, 2);
        let bad_bound3 = run_dataset_import_lca_command(
            &s(&["convert", "--queue-capacity", "-1"]),
            &dir,
            &env,
            &MockRunner::new(vec![]),
            true,
        );
        assert_eq!(bad_bound3.exit_code, 2);
        let cmd_runner = MockRunner::new(vec![
            Ok(out(Some(0), None, valid_version_json("0.3.10"))),
            Ok(out(
                Some(0),
                None,
                valid_import_json("succeeded", "success", "complete", true),
            )),
        ]);
        let ok_cmd = run_dataset_import_lca_command(
            &s(&[
                "convert",
                "--input",
                input.to_str().unwrap(),
                "--output-dir",
                dir.join("out-cmd").to_str().unwrap(),
                "--max-entry-mib",
                "32",
                "--memory-budget-mib",
                "128",
                "--queue-capacity",
                "64",
                "--json",
            ]),
            &dir,
            &env,
            &cmd_runner,
            true,
        );
        assert_eq!(ok_cmd.exit_code, 0);
        let ok_val: Value = serde_json::from_str(&ok_cmd.stdout).unwrap();
        assert_eq!(
            ok_val["schema_version"],
            json!("tiangong-lca.dataset-import-lca-report.v2")
        );
        assert_eq!(ok_val["command"]["stderr"], json!(""));
        assert_eq!(ok_val["operation_report"]["command"], json!("import"));

        // SystemTidasRunner::run_with_stdin + run_document_analysis coverage.
        assert_eq!(
            sys.run_with_stdin("/nonexistent/tidas-bin-xyz", &[], &dir, &env, b"{}")
                .unwrap_err()
                .code,
            "TIDAS_ANALYSIS_EXEC_FAILED"
        );
        let ran_stdin = sys
            .run_with_stdin(
                self_exe.to_str().unwrap(),
                &["--version".to_string()],
                &dir,
                &env,
                b"{}",
            )
            .unwrap();
        assert!(ran_stdin.status.is_some());

        let valid_validate_report =
            |status: &str, exit_class: &str, summary: Value, diags: Value| {
                json!({
                    "schema_version": OPERATION_REPORT_SCHEMA,
                    "command": "validate",
                    "status": status,
                    "exit_class": exit_class,
                    "completeness": "complete",
                    "invocation": {
                        "schema_version": INVOCATION_CONTEXT_SCHEMA,
                        "input_policy": "explicit-path-or-dash",
                        "report_destination": "stdout",
                        "diagnostic_destination": "stderr"
                    },
                    "summary": summary,
                    "diagnostics": diags,
                    "artifacts": [],
                    "next_actions": []
                })
                .to_string()
            };
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![]),
                Some(dir.join("missing-tidas").to_str().unwrap()),
            )
            .unwrap_err()
            .code,
            "DATASET_IMPORT_LCA_TIDAS_NOT_FOUND"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Err(AppError::cli(
                    "TIDAS_ANALYSIS_EXEC_FAILED",
                    "e",
                    69
                ))]),
                None,
            )
            .unwrap_err()
            .code,
            "TIDAS_ANALYSIS_EXEC_FAILED"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(Some(0), None, String::new()))]),
                None,
            )
            .unwrap_err()
            .code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_MISSING"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(Some(0), None, "{".to_string()))]),
                None,
            )
            .unwrap_err()
            .code,
            "DATASET_IMPORT_LCA_TIDAS_REPORT_INVALID"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(
                    Some(1),
                    None,
                    valid_validate_report("succeeded", "success", json!({}), json!([])),
                ))]),
                None,
            )
            .unwrap_err()
            .code,
            "DATASET_IMPORT_LCA_TIDAS_EXIT_MISMATCH"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(
                    Some(2),
                    None,
                    valid_validate_report(
                        "failed",
                        "data-issues",
                        json!({}),
                        json!([{"message": "bad req"}]),
                    ),
                ))]),
                None,
            )
            .unwrap_err()
            .code,
            "TIDAS_ANALYSIS_FAILED"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(
                    Some(2),
                    None,
                    valid_validate_report("failed", "data-issues", json!({}), json!([])),
                ))]),
                None,
            )
            .unwrap_err()
            .code,
            "TIDAS_ANALYSIS_FAILED"
        );
        assert_eq!(
            run_document_analysis(
                &json!({"operation": "validate_schema"}),
                &dir,
                &env,
                &MockRunner::new(vec![Ok(out(
                    Some(0),
                    None,
                    valid_validate_report(
                        "succeeded",
                        "success",
                        json!({"analysis": {"protocol": "other"}}),
                        json!([])
                    ),
                ))]),
                None,
            )
            .unwrap_err()
            .code,
            "TIDAS_ANALYSIS_CONTRACT_INCOMPATIBLE"
        );
        let ok_analysis = run_document_analysis(
            &json!({"operation": "validate_schema"}),
            &dir,
            &env,
            &MockRunner::new(vec![Ok(out(
                Some(0),
                None,
                valid_validate_report(
                    "succeeded",
                    "success",
                    json!({"analysis": {"protocol": DOCUMENT_ANALYSIS_PROTOCOL, "ok": true}}),
                    json!([]),
                ),
            ))]),
            None,
        )
        .unwrap();
        assert_eq!(ok_analysis["ok"], json!(true));

        let _ = fs::remove_dir_all(&dir);
    }
}
