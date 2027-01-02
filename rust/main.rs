mod auth;
mod classification;
mod dataset_local;
mod dataset_remote;
mod dataset_write;
mod doctor;
mod elementary_directions;
mod envelope;
mod identity;
mod library;
mod maintenance;
mod model_calc;
mod model_result;
mod pcr;
mod release;
mod report;
mod review;
mod runtime;
mod source_compare;
mod study;
mod study_contract;
mod study_renderer;
mod supabase_http;
mod tidas_exec;
mod validation;

use serde::Serialize;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

const ROOT_COMMANDS: &[&str] = &[
    "setup",
    "calculation",
    "library",
    "report",
    "doctor",
    "auth",
    "dataset",
    "review",
    "study",
    "release",
    "runtime",
    "pcr",
    "validation",
    "admin",
];

const CORE_HELP_COMMANDS: &[&str] = &[
    "setup",
    "calculation",
    "library",
    "report",
    "doctor",
    "auth",
    "dataset",
    "review",
];

pub(crate) const DATASET_TYPES: &[&str] = &[
    "flow",
    "process",
    "model",
    "source",
    "contact",
    "flowproperty",
    "unitgroup",
    "lciamethod",
];

const DATASET_SUBCOMMANDS: &[&str] = &[
    "flow",
    "process",
    "model",
    "source",
    "contact",
    "flowproperty",
    "unitgroup",
    "lciamethod",
    "classification",
    "maintenance",
    "import-lca",
    "batch-apply",
];

pub(crate) const LIBRARY_ACTIONS: &[&str] =
    &["import", "search", "inspect", "export-lci", "pull-tiangong"];

const REVIEW_ACTIONS: &[&str] = &[
    "submit",
    "resubmit",
    "get",
    "list",
    "opinions",
    "materials",
    "comment",
    "decide",
    "capabilities",
    "package",
    "workload",
    "draft save",
];

const RETIRED_ROOT_COMMANDS: &[&str] = &[
    "search",
    "flow",
    "process",
    "lifecyclemodel",
    "qa",
    "publish",
];

const RETIRED_DATASET_ACTIONS: &[&str] = &[
    "contract",
    "context-pack",
    "validate",
    "save-draft",
    "bilingual",
    "patch",
    "references",
    "verify-remote",
    "support-cache",
    "curation-queue",
    "evidence-search",
    "author",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DotEnvStatus {
    pub(crate) loaded: bool,
    pub(crate) path: PathBuf,
    pub(crate) count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CliResult {
    pub(crate) exit_code: u8,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NextAction {
    pub(crate) description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ErrorBody {
    code: String,
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ErrorEnvelope {
    error: ErrorBody,
    #[serde(rename = "nextActions", skip_serializing_if = "Option::is_none")]
    next_actions: Option<Vec<NextAction>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RootFlags {
    help: bool,
    version: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCommandLine {
    flags: RootFlags,
    command: Option<String>,
    subcommand: Option<String>,
}

fn check_supported_platform(os: &str, arch: &str) -> Result<(), CliResult> {
    let supported = matches!(
        (os, arch),
        ("linux", "x86_64") | ("linux", "aarch64") | ("macos", "aarch64") | ("windows", "x86_64")
    );
    if supported {
        return Ok(());
    }
    let payload = ErrorEnvelope {
        error: ErrorBody {
            code: "RUNTIME_PLATFORM_UNSUPPORTED".to_string(),
            message: format!(
                "Unsupported runtime platform {os}/{arch}. Supported platforms: linux-x64, linux-arm64, darwin-arm64, win32-x64."
            ),
        },
        next_actions: None,
    };
    Err(CliResult {
        exit_code: 69,
        stdout: String::new(),
        stderr: format!("{}\n", serde_json::to_string(&payload).unwrap()),
    })
}

fn extract_offline_flag(input: &[String]) -> (Vec<String>, bool) {
    let sep = input.iter().position(|arg| arg == "--");
    let (head, tail) = match sep {
        Some(idx) => (&input[..idx], &input[idx..]),
        None => (input, &[][..]),
    };
    if !head.iter().any(|arg| arg == "--offline") {
        return (input.to_vec(), false);
    }
    let mut argv = Vec::with_capacity(input.len());
    for arg in head {
        if arg != "--offline" {
            argv.push(arg.clone());
        }
    }
    argv.extend_from_slice(tail);
    (argv, true)
}

fn normalize_root_arguments(input: &[String]) -> Vec<String> {
    if input.first().map(String::as_str) == Some("--")
        && input.get(1).map(String::as_str) != Some("--")
    {
        return input[1..].to_vec();
    }
    if input.first().map(String::as_str) != Some("--json") || input.len() < 2 {
        return input.to_vec();
    }
    let body = &input[1..];
    let at = body
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(body.len());
    let mut out = Vec::with_capacity(input.len());
    out.extend_from_slice(&body[..at]);
    out.push("--json".to_string());
    out.extend_from_slice(&body[at..]);
    out
}

fn uses_task_environment(input: &[String]) -> bool {
    let (stripped, _) = extract_offline_flag(input);
    let args = normalize_root_arguments(&stripped);
    let mut index = 0;
    while matches!(
        args.get(index).map(String::as_str),
        Some("--help" | "-h" | "--version" | "-v")
    ) {
        index += 1;
    }
    if args.get(index).map(String::as_str) == Some("--") {
        index += 1;
    }
    !matches!(args.get(index).map(String::as_str), Some("runtime" | "pcr"))
}

fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn load_dotenv(cwd: &Path, env_map: &mut BTreeMap<String, String>) -> DotEnvStatus {
    let env_path = cwd.join(".env");
    let Ok(contents) = fs::read_to_string(&env_path) else {
        return DotEnvStatus {
            loaded: false,
            path: env_path,
            count: 0,
        };
    };

    let mut count = 0;
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(sep) = trimmed.find('=') else {
            continue;
        };
        if sep == 0 {
            continue;
        }
        let key = trimmed[..sep].trim();
        let raw_value = trimmed[sep + 1..].trim();
        if key.is_empty() || env_map.contains_key(key) {
            continue;
        }
        env_map.insert(key.to_string(), strip_quotes(raw_value).to_string());
        count += 1;
    }

    DotEnvStatus {
        loaded: true,
        path: env_path,
        count,
    }
}

fn has_json_flag_before_separator(argv: &[String]) -> bool {
    let slice = match argv.iter().position(|arg| arg == "--") {
        Some(idx) => &argv[..idx],
        None => argv,
    };
    slice.iter().any(|arg| arg == "--json")
}

pub(crate) fn cli_failure(
    code: &str,
    message: String,
    exit_code: u8,
    emit_json_stdout: bool,
    next_actions: Option<Vec<NextAction>>,
) -> CliResult {
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            code: code.to_string(),
            message,
        },
        next_actions: next_actions.filter(|items| !items.is_empty()),
    };
    let serialized = format!("{}\n", serde_json::to_string(&envelope).unwrap());
    CliResult {
        exit_code,
        stdout: if emit_json_stdout {
            serialized.clone()
        } else {
            String::new()
        },
        stderr: serialized,
    }
}

fn edit_distance(left: &str, right: &str) -> usize {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right_chars.len()).collect();
    for (i, lc) in left_chars.iter().enumerate() {
        let mut current = Vec::with_capacity(right_chars.len() + 1);
        current.push(i + 1);
        for (j, rc) in right_chars.iter().enumerate() {
            let cost = usize::from(lc != rc);
            let best = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
            current.push(best);
        }
        previous = current;
    }
    previous[right_chars.len()]
}

pub(crate) fn suggest_commands<'a>(
    query: &str,
    candidates: &[&'a str],
    limit: usize,
) -> Vec<&'a str> {
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    let max_distance = 2.max(normalized.chars().count() / 2);
    let mut scored: Vec<(&'a str, bool, usize)> = candidates
        .iter()
        .filter_map(|&candidate| {
            let target = candidate.to_lowercase();
            let prefix = target.starts_with(&normalized) || normalized.starts_with(&target);
            let distance = edit_distance(&normalized, &target);
            if prefix || distance <= max_distance {
                Some((candidate, prefix, distance))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.0.cmp(b.0))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(candidate, _, _)| candidate)
        .collect()
}

pub(crate) fn suggestion_next_actions(
    query: &str,
    candidates: &[&str],
    format_cmd: impl Fn(&str) -> String,
) -> Vec<NextAction> {
    suggest_commands(query, candidates, 3)
        .into_iter()
        .map(|candidate| NextAction {
            description: format!("Did you mean '{candidate}'?"),
            command: format_cmd(candidate),
        })
        .collect()
}

fn unknown_command(command: &str, subcommand: Option<&str>, emit_json_stdout: bool) -> CliResult {
    let selected = match subcommand {
        Some(sub) => format!("{command} {sub}"),
        None => command.to_string(),
    };
    let message = format!("Unknown command '{selected}'. Inspect tiangong-lca --help --json.");
    if RETIRED_ROOT_COMMANDS.contains(&command)
        || (command == "dataset"
            && subcommand.is_some_and(|sub| RETIRED_DATASET_ACTIONS.contains(&sub)))
    {
        return cli_failure("UNKNOWN_COMMAND", message, 2, false, None);
    }

    let mut next_actions: Vec<NextAction> = if command == "dataset" {
        if let Some(sub) = subcommand {
            suggest_commands(sub, DATASET_SUBCOMMANDS, 3)
                .into_iter()
                .map(|candidate| {
                    let suffix = if matches!(candidate, "maintenance" | "import-lca") {
                        ""
                    } else {
                        " --json"
                    };
                    NextAction {
                        description: format!("Did you mean '{candidate}'?"),
                        command: format!("tiangong-lca dataset {candidate} --help{suffix}"),
                    }
                })
                .collect()
        } else {
            Vec::new()
        }
    } else {
        suggest_commands(command, ROOT_COMMANDS, 3)
            .into_iter()
            .map(|candidate| {
                let suffix = if CORE_HELP_COMMANDS.contains(&candidate) {
                    " --json"
                } else {
                    ""
                };
                NextAction {
                    description: format!("Did you mean '{candidate}'?"),
                    command: format!("tiangong-lca {candidate} --help{suffix}"),
                }
            })
            .collect()
    };

    next_actions.push(NextAction {
        description: "Inspect available commands.".to_string(),
        command: "tiangong-lca --help --json".to_string(),
    });
    cli_failure(
        "UNKNOWN_COMMAND",
        message,
        2,
        emit_json_stdout,
        Some(next_actions),
    )
}

fn render_main_help(dotenv: &DotEnvStatus) -> String {
    let env_line = if dotenv.loaded {
        format!("yes ({}, {} keys)", dotenv.path.display(), dotenv.count)
    } else {
        "no".to_string()
    };
    format!(
        "TianGong LCA CLI

Unified TianGong command entrypoint.

Usage:
  tiangong-lca <command> [subcommand] [options]
  tiangong-lca --offline <command> [subcommand] [options]

Global Options:
  --offline  block all remote HTTP/Supabase requests (fail closed with CLI_OFFLINE_NETWORK_BLOCKED)

Implemented Commands:
  setup      model-calculation environment preparation
  calculation get | result | compare
  library    import | search | inspect | export-lci | pull-tiangong
  report     render (local JSON to interactive HTML; browser PDF printing)
  doctor     environment diagnostics
  auth       login | status | whoami | doctor-auth | logout | identity-receipt
  dataset    <flow|process|model|source|contact|flowproperty|unitgroup|lciamethod> <action>
  review     submit | resubmit | get | list | opinions | materials | comment | decide
             capabilities | package | workload | draft save
  study      LCA calculation: projects, models, runs, and results (see study --help)
  release    prepare | upload | finalize | approve | publish | readback-verify | unpublish | status | current | calculation-bundle | calculation-artifact | artifact-download

Dataset discovery and content:
  get | list | search | versions | contract | list-references | validate
  diff | patch | translations extract/apply
  create | save | delete (type-specific, existing service safeguards)
  model graph | model preflight | model build-resulting-process (alias aggregate)
  process admit | process/flow triage | process statistics | source compare | source upload-attachments | source download-attachments
  dataset batch-apply --manifest <path> [--concurrency 1..8] [--checkpoint <path>] [--dry-run] [--readback]
  Actions are type-specific. Use dataset <type> <action> --help --json.

Retained tools:
  dataset maintenance plan | apply | verify | clear-account
  dataset import-lca convert | validation run | admin embedding-run
  dataset classification audit | apply

Runtime support:
  runtime    describe | ensure | status | prune | lease-release | exec
  pcr        snapshot ensure | snapshot status | exec

Examples:
  tiangong-lca auth login --expect-email user@example.com --prompt-login --json
  tiangong-lca auth whoami --json
  tiangong-lca auth identity-receipt --json
  tiangong-lca dataset flow search --query electricity --json
  tiangong-lca dataset process get --id <id> --version <version> --output process.json --json
  tiangong-lca dataset process validate --input process.json --json
  tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json
  tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json
  tiangong-lca dataset maintenance plan --scope ./scope.json --operation delete_drafts --out-dir ./plan --json
  tiangong-lca dataset import-lca convert --input ./source.zip --output-dir ./imported --json
  tiangong-lca dataset model aggregate --help --json
  tiangong-lca dataset model preflight --input input.json --static-cache ./lcia-cache --json
  tiangong-lca library search --library-dir ./lib --query electricity --json
  tiangong-lca review --help --json

Use --json for one machine-readable result and --output for complete content/artifacts.
Inspect command help for input, effects, unsupported capabilities and recovery.

Environment:
  .env loaded: {env_line}"
    )
}

pub(crate) fn dataset_actions_for(dataset_type: &str) -> Vec<&'static str> {
    if dataset_type == "lciamethod" {
        return vec!["contract", "validate"];
    }
    let mut actions = vec![
        "get",
        "list",
        "versions",
        "contract",
        "list-references",
        "validate",
    ];
    if matches!(
        dataset_type,
        "flow" | "process" | "model" | "source" | "contact"
    ) {
        actions.extend([
            "search",
            "diff",
            "patch",
            "translations extract",
            "translations apply",
        ]);
    }
    actions.extend(["create", "save"]);
    if dataset_type != "model" {
        actions.push("delete");
    }
    if dataset_type == "model" {
        actions.extend([
            "graph",
            "build-resulting-process",
            "aggregate",
            "result-group",
            "prepare",
            "calculate",
            "preflight",
        ]);
    }
    if matches!(dataset_type, "flow" | "process") {
        actions.extend(["identity-preflight", "identity-verdict"]);
    }
    if dataset_type == "flow" {
        actions.push("triage");
    }
    if dataset_type == "process" {
        actions.extend([
            "admit",
            "triage",
            "check-elementary-directions",
            "statistics",
            "results",
            "get-result",
        ]);
    }
    if dataset_type == "source" {
        actions.extend(["compare", "upload-attachments", "download-attachments"]);
    }
    actions
}

#[derive(Serialize)]
struct CommandMetadataEntry {
    description: &'static str,
    subcommands: Vec<&'static str>,
    #[serde(rename = "machineHelp")]
    machine_help: bool,
    examples: Vec<&'static str>,
}

#[derive(Serialize)]
struct GlobalOptionsDoc {
    #[serde(rename = "--offline")]
    offline: &'static str,
}

#[derive(Serialize)]
struct DatasetCommandsDoc {
    flow: Vec<&'static str>,
    process: Vec<&'static str>,
    model: Vec<&'static str>,
    source: Vec<&'static str>,
    contact: Vec<&'static str>,
    flowproperty: Vec<&'static str>,
    unitgroup: Vec<&'static str>,
    lciamethod: Vec<&'static str>,
    classification: Vec<&'static str>,
    maintenance: Vec<&'static str>,
    #[serde(rename = "import-lca")]
    import_lca: Vec<&'static str>,
    #[serde(rename = "batch-apply")]
    batch_apply: Vec<&'static str>,
}

#[derive(Serialize)]
struct CommandsDoc {
    setup: Vec<&'static str>,
    calculation: Vec<&'static str>,
    library: Vec<&'static str>,
    report: Vec<&'static str>,
    doctor: Vec<&'static str>,
    auth: Vec<&'static str>,
    dataset: DatasetCommandsDoc,
    review: Vec<&'static str>,
    study: &'static str,
    release: &'static str,
}

#[derive(Serialize)]
struct CommandMetadataMap {
    setup: CommandMetadataEntry,
    calculation: CommandMetadataEntry,
    library: CommandMetadataEntry,
    report: CommandMetadataEntry,
    doctor: CommandMetadataEntry,
    auth: CommandMetadataEntry,
    dataset: CommandMetadataEntry,
    #[serde(rename = "dataset process admit")]
    dataset_process_admit: CommandMetadataEntry,
    #[serde(rename = "dataset batch-apply")]
    dataset_batch_apply: CommandMetadataEntry,
    #[serde(rename = "dataset maintenance")]
    dataset_maintenance: CommandMetadataEntry,
    #[serde(rename = "dataset import-lca")]
    dataset_import_lca: CommandMetadataEntry,
    #[serde(rename = "dataset classification")]
    dataset_classification: CommandMetadataEntry,
    review: CommandMetadataEntry,
    study: CommandMetadataEntry,
    release: CommandMetadataEntry,
    runtime: CommandMetadataEntry,
    pcr: CommandMetadataEntry,
    validation: CommandMetadataEntry,
    admin: CommandMetadataEntry,
}

#[derive(Serialize)]
struct CoreProtocolDoc {
    commands: Vec<&'static str>,
    #[serde(rename = "machineHelp")]
    machine_help: bool,
    results: &'static str,
}

#[derive(Serialize)]
struct SimpleProtocolDoc {
    #[serde(rename = "machineHelp")]
    machine_help: bool,
    results: &'static str,
}

#[derive(Serialize)]
struct SpecializedProtocolDoc {
    commands: Vec<&'static str>,
    #[serde(rename = "machineHelp")]
    machine_help: bool,
    results: &'static str,
}

#[derive(Serialize)]
struct OutputProtocolsDoc {
    core: CoreProtocolDoc,
    study: SimpleProtocolDoc,
    runtime: SimpleProtocolDoc,
    pcr: SimpleProtocolDoc,
    release: SimpleProtocolDoc,
    #[serde(rename = "specializedTools")]
    specialized_tools: SpecializedProtocolDoc,
}

#[derive(Serialize)]
struct RootHelpManifest {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    command: &'static str,
    #[serde(rename = "globalOptions")]
    global_options: GlobalOptionsDoc,
    commands: CommandsDoc,
    #[serde(rename = "commandMetadata")]
    command_metadata: CommandMetadataMap,
    examples: Vec<&'static str>,
    #[serde(rename = "runtimeSupport")]
    runtime_support: Vec<&'static str>,
    #[serde(rename = "packageTools")]
    package_tools: Vec<&'static str>,
    #[serde(rename = "outputProtocols")]
    output_protocols: OutputProtocolsDoc,
    discovery: &'static str,
    result: &'static str,
    usage: String,
}

fn root_help_json(usage: String) -> CliResult {
    let manifest = RootHelpManifest {
        schema_version: 1,
        command: "tiangong-lca",
        global_options: GlobalOptionsDoc {
            offline: "Block all remote HTTP/Supabase network requests and fail closed with CLI_OFFLINE_NETWORK_BLOCKED (exit code 69).",
        },
        commands: CommandsDoc {
            setup: vec!["model-calculation"],
            calculation: vec!["get", "result", "compare"],
            library: LIBRARY_ACTIONS.to_vec(),
            report: vec!["render"],
            doctor: vec!["local diagnostics", "--online selected Auth health"],
            auth: vec![
                "login",
                "status",
                "whoami",
                "doctor-auth",
                "logout",
                "identity-receipt",
            ],
            dataset: DatasetCommandsDoc {
                flow: dataset_actions_for("flow"),
                process: dataset_actions_for("process"),
                model: dataset_actions_for("model"),
                source: dataset_actions_for("source"),
                contact: dataset_actions_for("contact"),
                flowproperty: dataset_actions_for("flowproperty"),
                unitgroup: dataset_actions_for("unitgroup"),
                lciamethod: dataset_actions_for("lciamethod"),
                classification: vec!["children", "path", "audit", "apply"],
                maintenance: vec!["plan", "apply", "verify", "clear-account"],
                import_lca: vec!["convert"],
                batch_apply: vec![
                    "--manifest",
                    "--concurrency",
                    "--checkpoint",
                    "--dry-run",
                    "--readback",
                ],
            },
            review: REVIEW_ACTIONS.to_vec(),
            study: "Existing versioned Study protocol; inspect study --help",
            release: "Existing release command protocol; inspect release --help",
        },
        command_metadata: CommandMetadataMap {
            setup: CommandMetadataEntry {
                description: "Install or inspect local model-calculation engine and LCIA static cache.",
                subcommands: vec!["model-calculation"],
                machine_help: true,
                examples: vec!["tiangong-lca setup model-calculation --check --json"],
            },
            calculation: CommandMetadataEntry {
                description: "Inspect local calculation Runs, LCI/LCIA results, and scenario comparisons.",
                subcommands: vec!["get", "result", "compare"],
                machine_help: true,
                examples: vec!["tiangong-lca calculation result --dir ./run-1 --kind lcia --json"],
            },
            library: CommandMetadataEntry {
                description: "Stateless local SQLite background library indexing, offline EN/CJK search, inspection, LCI export, and public TianGong pull.",
                subcommands: LIBRARY_ACTIONS.to_vec(),
                machine_help: true,
                examples: vec![
                    "tiangong-lca library import --input ./source.zip --library-dir ./lib --json",
                    "tiangong-lca library search --library-dir ./lib --query electricity --json",
                    "tiangong-lca library inspect --library-dir ./lib --process-id <uuid> --json",
                    "tiangong-lca library export-lci --library-dir ./lib --process-id <uuid> --output ./bg.json --json",
                    "tiangong-lca library pull-tiangong --output-dir ./lib --process-id <uuid> --json",
                ],
            },
            report: CommandMetadataEntry {
                description: "Render explicit research JSON into an offline interactive HTML report.",
                subcommands: vec!["render"],
                machine_help: true,
                examples: vec![
                    "tiangong-lca report render --input report.json --output report.html --json",
                ],
            },
            doctor: CommandMetadataEntry {
                description: "Inspect local runtime/configuration and optional public Auth health.",
                subcommands: vec!["--online"],
                machine_help: true,
                examples: vec![
                    "tiangong-lca doctor --json",
                    "tiangong-lca doctor --online --json",
                ],
            },
            auth: CommandMetadataEntry {
                description: "Manage local OAuth PKCE sessions and live redacted identity proofs.",
                subcommands: vec![
                    "login",
                    "status",
                    "whoami",
                    "doctor-auth",
                    "logout",
                    "identity-receipt",
                ],
                machine_help: true,
                examples: vec![
                    "tiangong-lca auth login --expect-email user@example.com --prompt-login --json",
                    "tiangong-lca auth whoami --json",
                    "tiangong-lca auth identity-receipt --json",
                ],
            },
            dataset: CommandMetadataEntry {
                description: "Typed dataset discovery, offline admission, content editing, single-process batch writes, and guarded maintenance.",
                subcommands: DATASET_SUBCOMMANDS.to_vec(),
                machine_help: true,
                examples: vec![
                    "tiangong-lca dataset flow search --query electricity --json",
                    "tiangong-lca dataset process get --id <id> --version <version> --output process.json --json",
                    "tiangong-lca dataset process validate --input process.json --json",
                    "tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json",
                    "tiangong-lca dataset process triage --input triage-request.json --json",
                    "tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json",
                    "tiangong-lca dataset model aggregate --help --json",
                    "tiangong-lca dataset source compare --input comparison-request.json --json",
                    "tiangong-lca dataset source download-attachments --id <uuid> --version 01.00.000 --output ./attachments --json",
                ],
            },
            dataset_process_admit: CommandMetadataEntry {
                description: "Offline consolidated Process admission report (schema, hygiene, flow names, collisions, annual volume, and optional process-metadata-unknown-annual.v1).",
                subcommands: vec![],
                machine_help: true,
                examples: vec![
                    "tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json",
                    "tiangong-lca dataset process triage --input triage-request.json --json",
                    "tiangong-lca dataset process admit --input ./processes --allow-unknown-annual --json",
                ],
            },
            dataset_batch_apply: CommandMetadataEntry {
                description: "Single-process keep-alive batch create/save/delete from a JSON/JSONL manifest with resumable checkpointing, server CAS, and optional readback.",
                subcommands: vec![],
                machine_help: true,
                examples: vec![
                    "tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json",
                    "tiangong-lca dataset batch-apply --manifest ./manifest.jsonl --concurrency 4 --checkpoint ./checkpoint.jsonl --readback --json",
                ],
            },
            dataset_maintenance: CommandMetadataEntry {
                description: "Current-user RLS-scoped row maintenance planning, guarded apply, verification, and account clearing.",
                subcommands: vec!["plan", "apply", "verify", "clear-account"],
                machine_help: false,
                examples: vec![
                    "tiangong-lca dataset maintenance plan --scope ./scope.json --operation delete_drafts --out-dir ./plan --json",
                    "tiangong-lca dataset maintenance verify --plan ./plan/plan.json --json",
                ],
            },
            dataset_import_lca: CommandMetadataEntry {
                description: "Convert external LCA source packages through the native Rust tidas importer.",
                subcommands: vec!["convert"],
                machine_help: false,
                examples: vec![
                    "tiangong-lca dataset import-lca convert --input ./source.zip --output-dir ./imported --json",
                ],
            },
            dataset_classification: CommandMetadataEntry {
                description: "Browse classification trees locally and audit/apply classification maintenance.",
                subcommands: vec!["children", "path", "audit", "apply"],
                machine_help: true,
                examples: vec![
                    "tiangong-lca dataset classification children --type process --json",
                ],
            },
            review: CommandMetadataEntry {
                description: "Submit, inspect, comment on, and record decisions for dataset reviews.",
                subcommands: REVIEW_ACTIONS.to_vec(),
                machine_help: true,
                examples: vec![
                    "tiangong-lca review capabilities --json",
                    "tiangong-lca review list --role reviewer --queue pending --json",
                    "tiangong-lca review draft save --input draft.json --dry-run --json",
                    "tiangong-lca review list --role submitter --json",
                    "tiangong-lca review --help --json",
                ],
            },
            study: CommandMetadataEntry {
                description: "Versioned hosted LCA Study lifecycle, calculations, reporting, and exports.",
                subcommands: vec![
                    "capabilities",
                    "create",
                    "get",
                    "list",
                    "resources",
                    "archive",
                    "run",
                    "task",
                    "request",
                ],
                machine_help: false,
                examples: vec!["tiangong-lca study capabilities --json"],
            },
            release: CommandMetadataEntry {
                description: "Authenticated LCI/LCIA data-release preparation, upload, publication, and downloads.",
                subcommands: vec![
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
                ],
                machine_help: false,
                examples: vec!["tiangong-lca release current --json"],
            },
            runtime: CommandMetadataEntry {
                description: "Inspect and manage installed CLI/Node/runtime descriptors, leases, and host exec.",
                subcommands: vec![
                    "describe",
                    "ensure",
                    "status",
                    "prune",
                    "lease-release",
                    "exec",
                ],
                machine_help: false,
                examples: vec!["tiangong-lca runtime describe --json"],
            },
            pcr: CommandMetadataEntry {
                description: "Manage pinned task PCR content snapshots and shell-free PCR execution.",
                subcommands: vec!["snapshot", "exec"],
                machine_help: false,
                examples: vec![
                    "tiangong-lca pcr snapshot status --task-dir ./task --cache-dir ./cache --json",
                ],
            },
            validation: CommandMetadataEntry {
                description: "Validate a local TIDAS package directory.",
                subcommands: vec!["run"],
                machine_help: false,
                examples: vec!["tiangong-lca validation run --input-dir ./tidas-package --json"],
            },
            admin: CommandMetadataEntry {
                description: "Authorized administrative remote commands.",
                subcommands: vec!["embedding-run"],
                machine_help: false,
                examples: vec![
                    "tiangong-lca admin embedding-run --input ./job.json --dry-run --json",
                ],
            },
        },
        examples: vec![
            "tiangong-lca auth login --expect-email user@example.com --prompt-login --json",
            "tiangong-lca auth whoami --json",
            "tiangong-lca auth identity-receipt --json",
            "tiangong-lca dataset flow search --query electricity --json",
            "tiangong-lca dataset process get --id <id> --version <version> --output process.json --json",
            "tiangong-lca dataset process validate --input process.json --json",
            "tiangong-lca dataset process admit --input ./processes --reference-documents ./references.json --json",
            "tiangong-lca dataset batch-apply --manifest ./manifest.json --concurrency 4 --checkpoint ./checkpoint.json --dry-run --json",
            "tiangong-lca dataset maintenance plan --scope ./scope.json --operation delete_drafts --out-dir ./plan --json",
            "tiangong-lca dataset import-lca convert --input ./source.zip --output-dir ./imported --json",
            "tiangong-lca dataset model aggregate --help --json",
            "tiangong-lca dataset model preflight --input input.json --static-cache ./lcia-cache --json",
            "tiangong-lca library search --library-dir ./lib --query electricity --json",
            "tiangong-lca review --help --json",
        ],
        runtime_support: vec![
            "runtime describe|ensure|status|prune|lease-release|exec",
            "pcr snapshot ensure|status",
            "pcr exec",
        ],
        package_tools: vec!["dataset import-lca convert", "validation run"],
        output_protocols: OutputProtocolsDoc {
            core: CoreProtocolDoc {
                commands: CORE_HELP_COMMANDS.to_vec(),
                machine_help: true,
                results: "Shared result on stdout; stable structured errors.",
            },
            study: SimpleProtocolDoc {
                machine_help: false,
                results: "Versioned Study result on stdout; structured errors emitted on stdout when --json is passed (and preserved on stderr). Inspect study --help and the Study contract.",
            },
            runtime: SimpleProtocolDoc {
                machine_help: false,
                results: "Runtime descriptor/manager schemas; exec preserves child stdout/stderr.",
            },
            pcr: SimpleProtocolDoc {
                machine_help: false,
                results: "Pinned snapshot results; exec preserves child stdout/stderr.",
            },
            release: SimpleProtocolDoc {
                machine_help: false,
                results: "Existing Release result/error/recovery contract.",
            },
            specialized_tools: SpecializedProtocolDoc {
                commands: vec![
                    "dataset maintenance",
                    "dataset classification audit|apply",
                    "dataset import-lca",
                    "validation",
                    "admin",
                ],
                machine_help: false,
                results: "Existing specialized report/error contracts with --json stdout error parity.",
            },
        },
        discovery: "Use core <command> --help --json for inputs, effects, limits and recovery; retained protocols use their documented help modes. Help does not execute a business operation.",
        result: "Core results carry actual scope, context, nextActions and an installed Markdown replyTemplate; Release and child process protocols retain their existing contracts.",
        usage,
    };
    CliResult {
        exit_code: 0,
        stdout: format!("{}\n", serde_json::to_string(&manifest).unwrap()),
        stderr: String::new(),
    }
}

fn parse_command_line(args: &[String]) -> Result<ParsedCommandLine, String> {
    let mut flags = RootFlags {
        help: false,
        version: false,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            index += 1;
            break;
        }
        if arg == "--help" || arg == "-h" {
            flags.help = true;
            index += 1;
            continue;
        }
        if arg == "--version" || arg == "-v" {
            flags.version = true;
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(arg.clone());
        }
        break;
    }

    let Some(command) = args.get(index).cloned() else {
        return Ok(ParsedCommandLine {
            flags,
            command: None,
            subcommand: None,
        });
    };
    let maybe_sub = args.get(index + 1);
    let subcommand = maybe_sub.filter(|sub| !sub.starts_with('-')).cloned();
    Ok(ParsedCommandLine {
        flags,
        command: Some(command),
        subcommand,
    })
}

fn execute_cli(
    raw_argv: &[String],
    cwd: &Path,
    env_map: &mut BTreeMap<String, String>,
) -> CliResult {
    let dotenv = if uses_task_environment(raw_argv) {
        load_dotenv(cwd, env_map)
    } else {
        DotEnvStatus {
            loaded: false,
            path: cwd.join(".env"),
            count: 0,
        }
    };
    let (stripped, offline) = extract_offline_flag(raw_argv);
    let argv = normalize_root_arguments(&stripped);
    let emit_json_stdout = has_json_flag_before_separator(&argv);

    if argv.iter().any(|arg| arg == "--json")
        && argv
            .iter()
            .all(|arg| matches!(arg.as_str(), "help" | "--help" | "-h" | "--json"))
    {
        return root_help_json(render_main_help(&dotenv));
    }

    if let Some(first) = argv.first().map(String::as_str) {
        if first == "library" {
            let package_root = envelope::detect_package_root();
            let tidas_runner = tidas_exec::SystemTidasRunner;
            let http_transport = supabase_http::UreqTransport;
            let ctx = library::LibraryCommandContext {
                cwd,
                env: env_map,
                offline,
                is_windows: cfg!(windows),
                package_root: package_root.as_deref(),
                tidas_runner: &tidas_runner,
                http_transport: &http_transport,
            };
            return library::run_library_command(&argv[1..], &ctx);
        }
        if first == "setup" {
            let package_root = envelope::detect_package_root();
            let runner = model_calc::SystemModelEngineRunner;
            return model_calc::run_setup_command(
                &argv[1..],
                cwd,
                env_map,
                package_root.as_deref(),
                &runner,
            );
        }
        if first == "calculation" {
            let package_root = envelope::detect_package_root();
            return model_calc::run_calculation_command(
                &argv[1..],
                cwd,
                cfg!(windows),
                package_root.as_deref(),
            );
        }
        if first == "dataset" {
            let package_root = envelope::detect_package_root();
            match argv.get(1).map(String::as_str) {
                None => {
                    return dataset_local::run_dataset_group_help(
                        &argv[1..],
                        package_root.as_deref(),
                    );
                }
                Some(sub) if sub.starts_with('-') => {
                    return dataset_local::run_dataset_group_help(
                        &argv[1..],
                        package_root.as_deref(),
                    );
                }
                Some("import-lca") => {
                    let runner = tidas_exec::SystemTidasRunner;
                    return tidas_exec::run_dataset_import_lca_command(
                        &argv[2..],
                        cwd,
                        env_map,
                        &runner,
                        emit_json_stdout,
                    );
                }
                Some("classification") => {
                    return classification::run_classification_command(
                        &argv[2..],
                        cwd,
                        cfg!(windows),
                        package_root.as_deref(),
                        emit_json_stdout,
                    );
                }
                Some(sub) if DATASET_TYPES.contains(&sub) => {
                    let mut stdin = std::io::stdin();
                    let runner = model_calc::SystemModelEngineRunner;
                    let tidas_runner = tidas_exec::SystemTidasRunner;
                    let http_transport = supabase_http::UreqTransport;
                    let mut ctx = dataset_local::DatasetCommandContext {
                        cwd,
                        env: env_map,
                        offline,
                        is_windows: cfg!(windows),
                        package_root: package_root.as_deref(),
                        stdin: &mut stdin,
                        model_runner: &runner,
                        tidas_runner: &tidas_runner,
                        http_transport: &http_transport,
                    };
                    return dataset_local::run_dataset_command(&argv[1..], &mut ctx);
                }
                Some("batch-apply") => {
                    let http_transport = supabase_http::UreqTransport;
                    let tidas_runner = tidas_exec::SystemTidasRunner;
                    return dataset_write::run_dataset_batch_apply_command(
                        &argv[2..],
                        cwd,
                        env_map,
                        offline,
                        package_root.as_deref(),
                        &http_transport,
                        &tidas_runner,
                    );
                }
                Some("maintenance") => {
                    let http_transport = supabase_http::UreqTransport;
                    let tidas_runner = tidas_exec::SystemTidasRunner;
                    return maintenance::run_dataset_maintenance_command(
                        &argv[2..],
                        cwd,
                        env_map,
                        offline,
                        emit_json_stdout,
                        &http_transport,
                        &tidas_runner,
                    );
                }
                Some(sub) => return unknown_command("dataset", Some(sub), emit_json_stdout),
            }
        }
        if first == "validation" {
            let runner = tidas_exec::SystemTidasRunner;
            return validation::run_validation_command(
                &argv[1..],
                cwd,
                env_map,
                &runner,
                emit_json_stdout,
            );
        }
        if first == "doctor" {
            let package_root = envelope::detect_package_root();
            let http_transport = supabase_http::UreqTransport;
            let ctx = doctor::DoctorCommandContext {
                cwd,
                env: env_map,
                dotenv: &dotenv,
                offline,
                package_root: package_root.as_deref(),
                os: env::consts::OS,
                arch: env::consts::ARCH,
                http_transport: &http_transport,
            };
            return doctor::run_doctor_command(&argv[1..], &ctx);
        }
        if first == "auth" {
            let package_root = envelope::detect_package_root();
            let http_transport = supabase_http::UreqTransport;
            let browser_opener = auth::SystemBrowserOpener;
            let mut stderr_sink = std::io::stderr();
            let mut ctx = auth::AuthCommandContext {
                cwd,
                env: env_map,
                offline,
                package_root: package_root.as_deref(),
                http_transport: &http_transport,
                browser_opener: &browser_opener,
                stderr_sink: &mut stderr_sink,
            };
            return auth::run_auth_command(&argv[1..], &mut ctx);
        }
        if first == "admin" {
            let http_transport = supabase_http::UreqTransport;
            return dataset_write::run_admin_command(
                &argv[1..],
                cwd,
                env_map,
                offline,
                &http_transport,
            );
        }
        if first == "review" {
            let package_root = envelope::detect_package_root();
            let mut stdin = std::io::stdin();
            let http_transport = supabase_http::UreqTransport;
            let tidas_runner = tidas_exec::SystemTidasRunner;
            let mut ctx = review::ReviewCommandContext {
                cwd,
                env: env_map,
                offline,
                is_windows: cfg!(windows),
                package_root: package_root.as_deref(),
                journal_dir: None,
                stdin: &mut stdin,
                http_transport: &http_transport,
                tidas_runner: &tidas_runner,
            };
            return review::run_review_command(&argv[1..], &mut ctx);
        }
        if first == "report" {
            let package_root = envelope::detect_package_root();
            let mut stdin = std::io::stdin();
            return report::run_report_command(
                &argv[1..],
                cwd,
                package_root.as_deref(),
                &mut stdin,
            );
        }
        if first == "release" {
            let http_transport = supabase_http::UreqTransport;
            return release::run_release_command(
                &argv[1..],
                cwd,
                env_map,
                offline,
                emit_json_stdout,
                &http_transport,
            );
        }
        if first == "pcr" {
            let http_transport = supabase_http::UreqTransport;
            let process_runner = pcr::SystemPcrProcessRunner;
            let ctx = pcr::PcrCommandContext {
                env: env_map,
                offline,
                emit_json_stdout,
                platform: env::consts::OS,
                http_transport: &http_transport,
                process_runner: &process_runner,
            };
            return pcr::run_pcr_command(&argv[1..], &ctx);
        }
        if first == "runtime" {
            let http_transport = supabase_http::UreqTransport;
            let process_runner = runtime::SystemRuntimeProcessRunner;
            let ctx = runtime::RuntimeCommandContext {
                env: env_map,
                offline,
                emit_json_stdout,
                os: env::consts::OS,
                arch: env::consts::ARCH,
                current_exe: None,
                host_override: None,
                http_transport: &http_transport,
                process_runner: &process_runner,
            };
            return runtime::run_runtime_command(&argv[1..], &ctx);
        }
        if first == "study" {
            let http_transport = supabase_http::UreqTransport;
            let ctx = study::StudyCommandContext {
                env: env_map,
                cwd,
                offline,
                emit_json_stdout,
                http_transport: &http_transport,
                now: std::time::SystemTime::now(),
            };
            return study::run_study_command(&argv[1..], &ctx);
        }
    }

    let parsed = match parse_command_line(&argv) {
        Ok(parsed) => parsed,
        Err(flag) => {
            return cli_failure(
                "UNKNOWN_ROOT_OPTION",
                format!("Unknown root option: {flag}"),
                2,
                emit_json_stdout,
                None,
            );
        }
    };
    if parsed.flags.version {
        return CliResult {
            exit_code: 0,
            stdout: format!("{CLI_VERSION}\n"),
            stderr: String::new(),
        };
    }
    if parsed.command.is_none() || parsed.command.as_deref() == Some("help") || parsed.flags.help {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_main_help(&dotenv)),
            stderr: String::new(),
        };
    }

    let command = parsed.command.as_deref().unwrap_or("");
    unknown_command(command, parsed.subcommand.as_deref(), emit_json_stdout)
}

fn run_with_io(
    args: &[String],
    cwd: &Path,
    env_map: &mut BTreeMap<String, String>,
    os: &str,
    arch: &str,
    mut stdout: impl Write,
    mut stderr: impl Write,
) -> u8 {
    let result = match check_supported_platform(os, arch) {
        Ok(()) => execute_cli(args, cwd, env_map),
        Err(err) => err,
    };
    if !result.stdout.is_empty() {
        let _ = stdout.write_all(result.stdout.as_bytes());
    }
    if !result.stderr.is_empty() {
        let _ = stderr.write_all(result.stderr.as_bytes());
    }
    result.exit_code
}

#[cfg(not(test))]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut env_map: BTreeMap<String, String> = env::vars().collect();
    let code = run_with_io(
        &args,
        &cwd,
        &mut env_map,
        env::consts::OS,
        env::consts::ARCH,
        std::io::stdout(),
        std::io::stderr(),
    );
    std::process::ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("tg-cli-rust-{label}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn platform_gate_matches_supported_tuples() {
        assert!(check_supported_platform("linux", "x86_64").is_ok());
        assert!(check_supported_platform("linux", "aarch64").is_ok());
        assert!(check_supported_platform("macos", "aarch64").is_ok());
        assert!(check_supported_platform("windows", "x86_64").is_ok());

        let err = check_supported_platform("macos", "x86_64").unwrap_err();
        assert_eq!(err.exit_code, 69);
        assert!(err.stdout.is_empty());
        let parsed: Value = serde_json::from_str(&err.stderr).unwrap();
        assert_eq!(
            parsed["error"]["code"],
            json!("RUNTIME_PLATFORM_UNSUPPORTED")
        );
    }

    #[test]
    fn root_argument_helpers_match_ts_contract() {
        assert_eq!(
            extract_offline_flag(&s(&["--offline", "library", "search", "--", "--offline"])),
            (s(&["library", "search", "--", "--offline"]), true)
        );
        assert_eq!(
            extract_offline_flag(&s(&["library", "search"])),
            (s(&["library", "search"]), false)
        );
        assert_eq!(
            normalize_root_arguments(&s(&["--", "runtime", "describe"])),
            s(&["runtime", "describe"])
        );
        assert_eq!(
            normalize_root_arguments(&s(&["--", "--", "auth"])),
            s(&["--", "--", "auth"])
        );
        assert_eq!(
            normalize_root_arguments(&s(&["--json", "runtime", "exec", "--", "child"])),
            s(&["runtime", "exec", "--json", "--", "child"])
        );
        assert_eq!(normalize_root_arguments(&s(&["--json"])), s(&["--json"]));
        assert!(!uses_task_environment(&s(&["--help", "--", "runtime"])));
        assert!(!uses_task_environment(&s(&["--version", "pcr"])));
        assert!(uses_task_environment(&s(&["--json", "doctor"])));
        assert!(has_json_flag_before_separator(&s(&[
            "foo", "--json", "--", "bar"
        ])));
        assert!(!has_json_flag_before_separator(&s(&[
            "foo", "--", "--json"
        ])));
    }

    #[test]
    fn dotenv_loading_handles_comments_quotes_and_existing_keys() {
        let dir = temp_dir("dotenv");
        let empty = load_dotenv(&dir, &mut BTreeMap::new());
        assert!(!empty.loaded);
        assert_eq!(empty.count, 0);

        fs::write(
            dir.join(".env"),
            "# comment\n\nBADLINE\n=emptykey\n =blank\nEXISTING=new\nA=\"quoted\"\nB='single'\nC=plain\n",
        )
        .unwrap();
        let mut env_map = BTreeMap::from([("EXISTING".to_string(), "keep".to_string())]);
        let loaded = load_dotenv(&dir, &mut env_map);
        assert!(loaded.loaded);
        assert_eq!(loaded.count, 3);
        assert_eq!(env_map.get("EXISTING").map(String::as_str), Some("keep"));
        assert_eq!(env_map.get("A").map(String::as_str), Some("quoted"));
        assert_eq!(env_map.get("B").map(String::as_str), Some("single"));
        assert_eq!(env_map.get("C").map(String::as_str), Some("plain"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_help_and_help_json_match_contract() {
        let dir = temp_dir("help");
        let mut env_map = BTreeMap::new();

        let ver = execute_cli(&s(&["--version"]), &dir, &mut env_map);
        assert_eq!(ver.exit_code, 0);
        assert_eq!(ver.stdout, format!("{CLI_VERSION}\n"));
        assert!(ver.stderr.is_empty());

        let short_ver = execute_cli(&s(&["-v"]), &dir, &mut env_map);
        assert_eq!(short_ver.stdout, format!("{CLI_VERSION}\n"));

        let help = execute_cli(&s(&["--help"]), &dir, &mut env_map);
        assert_eq!(help.exit_code, 0);
        assert!(help.stdout.contains("TianGong LCA CLI"));
        assert!(help.stdout.contains(".env loaded: no"));

        fs::write(dir.join(".env"), "FOO=bar\n").unwrap();
        let help_env = execute_cli(&s(&[]), &dir, &mut BTreeMap::new());
        assert!(help_env.stdout.contains(".env loaded: yes ("));
        assert!(help_env.stdout.contains(", 1 keys)"));

        let json_help = execute_cli(&s(&["--help", "--json"]), &dir, &mut BTreeMap::new());
        assert_eq!(json_help.exit_code, 0);
        let manifest: Value = serde_json::from_str(&json_help.stdout).unwrap();
        assert_eq!(manifest["schemaVersion"], json!(1));
        assert_eq!(manifest["command"], json!("tiangong-lca"));
        assert_eq!(
            manifest["commands"]["dataset"]["lciamethod"],
            json!(["contract", "validate"])
        );
        assert!(
            manifest["commandMetadata"]["library"]["machineHelp"]
                .as_bool()
                .unwrap()
        );

        let help_sub = execute_cli(&s(&["-h", "--", "ignored"]), &dir, &mut BTreeMap::new());
        assert_eq!(help_sub.exit_code, 0);

        let lib_help = execute_cli(
            &s(&["library", "--help", "--json"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(lib_help.exit_code, 0);
        assert!(lib_help.stdout.contains("\"library\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_retired_and_unimplemented_commands_fail_cleanly() {
        let dir = temp_dir("errors");
        let mut env_map = BTreeMap::new();

        let bad_opt = execute_cli(&s(&["--bogus", "--json"]), &dir, &mut env_map);
        assert_eq!(bad_opt.exit_code, 2);
        assert_eq!(bad_opt.stdout, bad_opt.stderr);
        assert!(bad_opt.stderr.contains("UNKNOWN_ROOT_OPTION"));

        let retired = execute_cli(&s(&["search", "--json"]), &dir, &mut env_map);
        assert_eq!(retired.exit_code, 2);
        assert!(retired.stdout.is_empty());
        assert!(retired.stderr.contains("UNKNOWN_COMMAND"));

        let retired_ds = execute_cli(&s(&["dataset", "validate", "--json"]), &dir, &mut env_map);
        assert_eq!(retired_ds.exit_code, 2);
        assert!(retired_ds.stdout.is_empty());

        let typo = execute_cli(&s(&["datset", "--json"]), &dir, &mut env_map);
        assert_eq!(typo.exit_code, 2);
        assert!(typo.stdout.contains("tiangong-lca dataset --help --json"));

        let study_typo = execute_cli(&s(&["stud", "--json"]), &dir, &mut env_map);
        assert!(study_typo.stdout.contains("tiangong-lca study --help"));

        let ds_maint_typo =
            execute_cli(&s(&["dataset", "maintenanc", "--json"]), &dir, &mut env_map);
        assert!(
            ds_maint_typo
                .stdout
                .contains("tiangong-lca dataset maintenance --help")
        );

        let ds_proc_typo = execute_cli(&s(&["dataset", "proces", "--json"]), &dir, &mut env_map);
        assert!(
            ds_proc_typo
                .stdout
                .contains("tiangong-lca dataset process --help --json")
        );

        let unknown_sub = execute_cli(&s(&["foo", "bar"]), &dir, &mut env_map);
        assert_eq!(unknown_sub.exit_code, 2);
        assert!(unknown_sub.stdout.is_empty());

        assert!(suggest_commands("   ", ROOT_COMMANDS, 3).is_empty());
        assert_eq!(
            suggest_commands("ab", &["ba", "ac", "ad"], 3),
            vec!["ac", "ad", "ba"]
        );
        let ds_no_sub = unknown_command("dataset", None, false);
        assert_eq!(ds_no_sub.exit_code, 2);

        let ds_group = execute_cli(&s(&["dataset"]), &dir, &mut BTreeMap::new());
        assert_eq!(ds_group.exit_code, 0);
        let ds_help = execute_cli(&s(&["dataset", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(ds_help.exit_code, 0);
        let ds_imp_help = execute_cli(
            &s(&["dataset", "import-lca", "--help"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(ds_imp_help.exit_code, 0);
        let ds_cls_help = execute_cli(
            &s(&["dataset", "classification", "--help"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(ds_cls_help.exit_code, 0);
        let setup_help = execute_cli(&s(&["setup", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(setup_help.exit_code, 0);
        let calc_help = execute_cli(&s(&["calculation", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(calc_help.exit_code, 0);
        let val_help = execute_cli(&s(&["validation", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(val_help.exit_code, 0);

        let doctor_help = execute_cli(&s(&["doctor", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(doctor_help.exit_code, 0);
        let auth_help = execute_cli(&s(&["auth", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(auth_help.exit_code, 0);
        let batch_help = execute_cli(
            &s(&["dataset", "batch-apply", "--help"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(batch_help.exit_code, 0);
        let admin_help = execute_cli(&s(&["admin", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(admin_help.exit_code, 0);
        let review_help = execute_cli(&s(&["review", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(review_help.exit_code, 0);
        let maint_help = execute_cli(
            &s(&["dataset", "maintenance", "--help"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(maint_help.exit_code, 0);
        let model_help = execute_cli(
            &s(&["dataset", "model", "--help"]),
            &dir,
            &mut BTreeMap::new(),
        );
        assert_eq!(model_help.exit_code, 0);
        let report_help = execute_cli(&s(&["report", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(report_help.exit_code, 0);
        let release_help = execute_cli(&s(&["release", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(release_help.exit_code, 0);
        let pcr_help = execute_cli(&s(&["pcr", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(pcr_help.exit_code, 0);
        let runtime_help = execute_cli(&s(&["runtime", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(runtime_help.exit_code, 0);

        let study_help = execute_cli(&s(&["--", "study", "--help"]), &dir, &mut BTreeMap::new());
        assert_eq!(study_help.exit_code, 0);
        assert!(study_help.stdout.contains("Usage: tiangong-lca study"));

        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run_with_io(
                &s(&["--version"]),
                &dir,
                &mut BTreeMap::new(),
                "linux",
                "x86_64",
                &mut out,
                &mut err
            ),
            0
        );
        assert_eq!(String::from_utf8(out).unwrap(), format!("{CLI_VERSION}\n"));
        assert!(err.is_empty());

        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        assert_eq!(
            run_with_io(
                &s(&["--version"]),
                &dir,
                &mut BTreeMap::new(),
                "macos",
                "x86_64",
                &mut out2,
                &mut err2
            ),
            69
        );
        assert!(out2.is_empty());
        assert!(
            String::from_utf8(err2)
                .unwrap()
                .contains("RUNTIME_PLATFORM_UNSUPPORTED")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
