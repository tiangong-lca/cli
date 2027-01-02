use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

use crate::envelope::{
    AppError, CommandErrorBody, CommandResult, WarningRecord, attach_reply_template,
    category_outcome, command_failure, content_digest, format_utc_iso8601, next_cursor,
    parse_strict_options, query_cursor, read_command_input_from, render_command_help,
    render_result, require_json_object, require_json_text, require_text, resolve_path,
    shell_argument, write_command_output_checked,
};
use crate::model_calc::{ModelCommandContext, run_dataset_model_action};
use crate::{CliResult, DATASET_TYPES, NextAction, dataset_actions_for, suggest_commands};

pub struct DatasetCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub is_windows: bool,
    pub package_root: Option<&'a Path>,
    pub stdin: &'a mut dyn Read,
    pub model_runner: &'a dyn crate::model_calc::ModelEngineRunner,
    pub tidas_runner: &'a dyn crate::tidas_exec::TidasRunner,
    pub http_transport: &'a dyn crate::supabase_http::HttpTransport,
}

fn dataset_wrapper(dataset_type: &str) -> &'static str {
    match dataset_type {
        "flow" => "flowDataSet",
        "process" => "processDataSet",
        "model" => "lifeCycleModelDataSet",
        "source" => "sourceDataSet",
        "contact" => "contactDataSet",
        "flowproperty" => "flowPropertyDataSet",
        "unitgroup" => "unitGroupDataSet",
        _ => "LCIAMethodDataSet",
    }
}

fn common_for(action: Option<&str>) -> &'static [&'static str] {
    match action {
        Some("calculate" | "preflight" | "download-attachments") => &["help", "json"],
        _ => &["help", "json", "output", "force"],
    }
}

const ALL_ACTIONS: &[&str] = &[
    "get",
    "list",
    "versions",
    "search",
    "contract",
    "list-references",
    "validate",
    "admit",
    "triage",
    "check-elementary-directions",
    "diff",
    "patch",
    "translations extract",
    "translations apply",
    "graph",
    "prepare",
    "calculate",
    "preflight",
    "build-resulting-process",
    "result-group",
    "create",
    "save",
    "delete",
    "results",
    "get-result",
    "statistics",
    "download-attachments",
    "upload-attachments",
    "compare",
    "identity-preflight",
    "identity-verdict",
];

fn action_flags(dataset_type: &str, action: &str) -> Vec<&'static str> {
    let mut base: Vec<&'static str> = match action {
        "get" => vec!["id", "version", "fields"],
        "list" => vec!["owner", "state", "limit", "cursor", "fields"],
        "versions" => vec!["id", "limit", "cursor", "fields"],
        "search" => vec!["query", "state", "scope", "limit"],
        "contract" => vec!["include"],
        "list-references" => vec!["id", "version", "input", "limit", "cursor"],
        "validate" => vec![
            "input",
            "checks",
            "reference-documents",
            "inventory-triage",
            "inventory-triage-input",
            "elementary-directions",
            "elementary-direction-scope",
            "elementary-direction-bindings",
        ],
        "admit" => vec!["input", "reference-documents", "allow-unknown-annual"],
        "triage" => vec!["input", "apply"],
        "calculate" => vec![
            "file",
            "batch",
            "engine",
            "static-cache",
            "output-dir",
            "timeout-ms",
            "jobs",
            "threads",
        ],
        "preflight" => vec![
            "input",
            "engine",
            "static-cache",
            "timeout-ms",
            "max-input-bytes",
        ],
        "create" | "save" | "delete" | "upload-attachments" => vec!["input", "dry-run"],
        "results" => vec!["id", "version"],
        "get-result" => vec!["id", "version", "result-id", "kind", "max-items"],
        "statistics" => vec!["input", "scope", "owner", "state", "group-by", "max-rows"],
        "download-attachments" => vec!["id", "version", "output"],
        _ => vec!["input"],
    };
    if action == "create" && matches!(dataset_type, "flow" | "process") {
        base.push("require-identity-verdict");
    }
    base
}

fn request_shape_for(dataset_type: &str, action: &str) -> Value {
    match action {
        "download-attachments" => json!({
            "id": "Source UUID",
            "version": "exact 00.00.000",
            "output": "new directory in an existing parent"
        }),
        "compare" => json!({
            "proposed": "canonical proposed Source document ({ sourceDataSet: { sourceInformation: { dataSetInformation: ... } } }) with at least one bibliographic or identity field",
            "candidates": "array of mutually exclusive entries: (a) direct canonical Source document ({ sourceDataSet }) with exact UUID and 00.00.000 version; (b) successful descriptor ({ readStatus?: \"ok\", content, id?, version?, stateCode?, availableVersions? }); or (c) failed-read descriptor ({ readStatus: \"failed\", readError: \"<required>\", id?, version?, availableVersions? }) without content",
            "coverage": "optional bounded discovery metadata ({ scope?, source?, query?, returned?: >=0, total?: >=returned|null, truncated?: boolean, candidateBudget?: >=1|null, readStatus?: \"ok\"|\"failed\", readError?: \"<required when readStatus is failed, forbidden when ok>\" })"
        }),
        "upload-attachments" => json!({
            "content": "canonical Source with referenceToDigitalFile entries",
            "bucket": "explicit storage bucket",
            "attachments": [{
                "name": "filename used by the Source reference",
                "path": "path relative to request file (absolute for stdin)",
                "size": "exact byte length",
                "sha256": "exact SHA-256"
            }]
        }),
        "validate" => json!({
            "content": "canonical dataset JSON in --input",
            "referenceDocuments": "optional --reference-documents JSON object {documents: [...]} of exact Flow documents for exchange-name and allocation semantic checks, FlowProperty/UnitGroup documents for annual evidence, and optional inventory-triage context when --inventory-triage is set",
            "inventoryTriage": "optional --inventory-triage flag (process/flow; requires schema or business in --checks) attaching read-only inventory_triage.v1 from @tiangong-lca/tidas-sdk without altering schema/business status",
            "inventoryTriageInput": "optional --inventory-triage-input JSON file ({ normalized: InventoryTriageInput }) binding normalized SDK triage evidence to the canonical candidate type, UUID, and version (requires --inventory-triage)",
            "elementaryDirections": "optional --elementary-directions flag (process business validation) attaching deterministic elementary-flow role & direction conflict checks (tiangong.cli.elementary-flow-direction.v1)",
            "elementaryDirectionScope": "optional --elementary-direction-scope JSON file declaring a frozen editor or public_release scope manifest (requires --elementary-directions)",
            "elementaryDirectionBindings": "optional --elementary-direction-bindings JSON file supplying candidate-hash-bound intendedRoles, reviewedDecisions, expectedSha256, rule/contract expectations, or priorReport freshness check (requires --elementary-directions)"
        }),
        "check-elementary-directions" => json!({
            "candidates": "non-empty array of canonical processDataSet payloads or { payload, source?, expectedSha256?, intendedRoles?, reviewedDecisions? } entries",
            "flowDocuments": "optional array of exact Flow documents or { payload, stateCode?, ownerUserId?, expectedSha256? } entries",
            "referenceDocuments": "optional array of exact Flow, FlowProperty, and UnitGroup documents",
            "scope": "optional frozen scope manifest ({ scopeKind: \"editor\"|\"public_release\", projectRef, actorUserId?, manifestId, manifestSha256?, expectedBaselineSha256?, scanComplete, incompletenessReasons?, entries: [...] })",
            "priorReport": "optional prior tiangong.cli.elementary-flow-direction.v1 report for freshness verification against current candidate, reference, rule, and scope hashes"
        }),
        "admit" => json!({
            "input": "single Process JSON/JSONL file or directory of Process JSON/JSONL files",
            "referenceDocuments": "optional --reference-documents JSON file or directory of exact Flow, FlowProperty, and UnitGroup documents",
            "allowUnknownAnnual": "optional --allow-unknown-annual opt-in for process-metadata-unknown-annual.v1 (annualSupplyOrProductionVolume: [], emits ruleVerification: false without fabricating quantities)"
        }),
        "triage" => json!({
            "normalized": "normalized InventoryTriageInput matching @tiangong-lca/tidas-sdk analyzeInventoryTriage (read-only; mutually exclusive with document)",
            "document": "raw canonical TIDAS Process or Flow JSON document with optional referenceDocuments, activity, boundary, numberOfItemsReference, standardAirFlowDocuments, characterizedDirections, and otherFlowUses",
            "report": "optional prior inventory_triage.v1 report (accepted only with --apply and document); reverified against fresh SDK analysis of current document and reference evidence before applying",
            "apply": "optional --apply flag (requires document) to apply deterministic_fix_hint operations locally after atomic report-wide preimage and duplicate-target verification; never saves remotely"
        }),
        "create" => {
            let mut map = Map::new();
            map.insert("id".to_string(), json!("UUID"));
            map.insert("version".to_string(), json!("00.00.000"));
            map.insert(
                "content".to_string(),
                json!("canonical content with same identity"),
            );
            map.insert(
                "requestId".to_string(),
                json!("stable caller request identity"),
            );
            map.insert("expectedActor".to_string(), json!("online user UUID"));
            map.insert(
                "expectedEnvironment".to_string(),
                json!("exact project origin"),
            );
            if matches!(dataset_type, "flow" | "process") {
                map.insert(
                    "identityPreflight".to_string(),
                    json!("optional tiangong-lca.identity-preflight.v1 artifact (Product/Waste Flow and Process create only)"),
                );
                map.insert(
                    "identityVerdict".to_string(),
                    json!("optional tiangong-lca.identity-verdict.v1 receipt (Product/Waste Flow and Process create only; required for manual_review or --require-identity-verdict)"),
                );
                map.insert(
                    "allowPreauthorizedAgentProfile".to_string(),
                    json!("optional boolean opt-in for preauthorized_agent reviewer provenance on Product/Waste Flow create only; default false"),
                );
            }
            Value::Object(map)
        }
        "identity-preflight" => json!({
            "target": "canonical Product flow, Waste flow, or Process dataset ({ flowDataSet } or { processDataSet }); Elementary flow is excluded",
            "expectedActor": "exact actor UUID",
            "expectedEnvironment": "exact https: or loopback http: project origin",
            "candidates": "array of candidate entries ({ id, version, stateCode, summary, contentDigest or content })",
            "searchCoverage": "{ scope: \"current-user\"|\"public\"|\"combined\", queries: [...], returned, total, truncated, candidateBudget, sufficientForAdmission, unsearchedNote }",
            "issuedAt": "optional ISO-8601 UTC timestamp (default now, not future)",
            "expiresAt": "optional ISO-8601 UTC expiry (max 86400s after issuedAt; mutually exclusive with freshnessWindowSeconds)",
            "freshnessWindowSeconds": "optional integer 1..86400 (default 3600)"
        }),
        "identity-verdict" => json!({
            "preflight": "verified tiangong-lca.identity-preflight.v1 artifact",
            "decision": "distinct | reuse",
            "reusedTarget": "required { id, version, contentDigest } matching a preflight candidate when decision is reuse; omitted/null when distinct",
            "reviewer": "{ kind: \"human\", reviewerId, reviewedAt } (default) or { kind: \"preauthorized_agent\", reviewerId, reviewedAt, agentId, authorizationRef, hostContractPin } (Product/Waste Flow explicit opt-in only)",
            "candidateDispositions": "exhaustive 1-to-1 array [{ id, version, disposition: \"distinct\"|\"reuse\", reason, evidenceRefs? }] covering every preflight candidate",
            "partialSearchAcknowledgment": "required non-empty acknowledgment disclosing that bounded search is not a full-catalogue proof of absence",
            "allowPreauthorizedAgentProfile": "optional boolean opt-in enabling preauthorized_agent provenance on Product/Waste Flow only; default false"
        }),
        "save" => json!({
            "id": "UUID",
            "version": "00.00.000",
            "content": "complete candidate content",
            "expectedContent": "complete previously read content; ordinary save uses server CAS, Model save uses a preflight check with transactional service update",
            "requestId": "stable caller request identity",
            "expectedActor": "online user UUID",
            "expectedEnvironment": "exact project origin"
        }),
        "delete" => json!({
            "id": "UUID",
            "version": "00.00.000",
            "expectedContent": "complete previously read draft content",
            "requestId": "stable caller request identity",
            "expectedActor": "online user UUID",
            "expectedEnvironment": "exact project origin"
        }),
        "diff" => json!({ "before": "canonical content", "after": "canonical content" }),
        "patch" => json!({
            "content": "canonical content",
            "expectedDigest": "SHA-256 of JSON.stringify(content)",
            "operations": [{
                "op": "test|add|replace|remove",
                "path": "/JSON/pointer",
                "value": "JSON value",
                "basis": "reason/evidence (required for changes)"
            }]
        }),
        "translations extract" => json!({
            "content": "canonical content",
            "sourceLanguage": "en",
            "targetLanguage": "zh"
        }),
        "translations apply" => json!({
            "content": "canonical content",
            "sourceDigest": "digest returned by extract",
            "sourceLanguage": "en",
            "targetLanguage": "zh",
            "translations": [{
                "path": "/field",
                "sourceText": "unchanged source text",
                "text": "given translation",
                "basis": "evidence"
            }]
        }),
        "statistics" => json!({
            "scope": "visible (default) or current-user",
            "owner": "optional exact visible owner",
            "stateCodes": "optional distinct integer states; omitted means all visible states",
            "groupBy": "state and/or classification; default [state]",
            "maxRows": "1..100000; default 10000; incomplete scans return partial"
        }),
        "prepare" => json!({
            "model": { "file": "canonical Model JSON path" },
            "datasets": [{ "file": "canonical supporting Dataset JSON path" }],
            "backgrounds": [{ "file": "complete Process get-result --kind lci artifact" }],
            "methods": [{ "id": "LCIA method UUID", "version": "exact version" }],
            "amount": "positive functional amount; default 1",
            "cutoffs": "explicit declared unconnected ports; default []",
            "limits": "optional native resource budgets",
            "allowRemoteLookup": "false by default; true fetches missing exact numerical dependencies only"
        }),
        "calculate" => json!({
            "file": "complete lca.model-input.v1 JSON from prepare",
            "engine": "native executable; or TIANGONG_LCA_MODEL_ENGINE",
            "staticCache": "LCIA factor directory; environment or saved setup configuration",
            "outputDir": "new local Run directory",
            "timeoutMs": "whole-process deadline; default 120000"
        }),
        "preflight" => json!({
            "input": "complete lca.model-input.v1 JSON path",
            "engine": "native executable; or TIANGONG_LCA_MODEL_ENGINE",
            "staticCache": "LCIA factor directory; environment or saved setup configuration",
            "timeoutMs": "whole-process deadline; default 120000",
            "maxInputBytes": "maximum input byte budget; default 4194304"
        }),
        "graph" => json!({ "content": "canonical Model content" }),
        "build-resulting-process" => json!({
            "source_model": "explicit model content or json_ordered_path",
            "projection": "explicit reference output/projection/allocation",
            "process_sources": "exact Process JSON files/catalog; allow_remote_lookup enables exact Process and Flow reads",
            "semantic_context": "{flow_documents: [...]} of exact Flow documents for canonical exchange descriptions in local builds"
        }),
        "result-group" => json!({
            "action": "inspect | save | recover",
            "modelId": "exact Model UUID",
            "version": "exact Model version",
            "save": {
                "baseline": "path to an inspect artifact for editing, or null for creation",
                "generation": "build-resulting-process request with the edited Model and exact source inputs"
            },
            "recover": "Pass the original recovery input file returned by save."
        }),
        _ => Value::Null,
    }
}

fn action_example(dataset_type: &str, action: &str) -> String {
    let command = format!("tiangong-lca dataset {dataset_type} {action}");
    let id = "00000000-0000-4000-8000-000000000001";
    match action {
        "download-attachments" => {
            format!("{command} --id {id} --version 01.00.000 --output ./attachments --json")
        }
        "prepare" => format!("{command} --input request.json --output input.json --json"),
        "calculate" => format!(
            "{command} --file input.json --engine model_calculate --static-cache ./lcia-cache --output-dir ./run-1 --json"
        ),
        "preflight" => {
            format!("{command} --input input.json --static-cache ./lcia-cache --json")
        }
        "results" | "get-result" | "get" => {
            format!("{command} --id {id} --version 01.00.000 --json")
        }
        "versions" => format!("{command} --id {id} --limit 20 --json"),
        "list" => format!("{command} --limit 20 --json"),
        "search" => format!("{command} --query electricity --limit 20 --json"),
        "contract" | "statistics" => format!("{command} --json"),
        "validate" | "list-references" => format!("{command} --input content.json --json"),
        "admit" => {
            format!("{command} --input ./processes --reference-documents ./references.json --json")
        }
        "check-elementary-directions" => {
            format!("{command} --input direction-check-request.json --json")
        }
        "compare" => format!("{command} --input comparison-request.json --json"),
        "triage" => format!("{command} --input triage-request.json --json"),
        "identity-preflight" => {
            format!("{command} --input preflight-request.json --output preflight.json --json")
        }
        "identity-verdict" => {
            format!("{command} --input verdict-request.json --output verdict.json --json")
        }
        "create" | "save" | "delete" | "upload-attachments" => {
            format!("{command} --input request.json --dry-run --json")
        }
        _ => format!("{command} --input request.json --json"),
    }
}

fn dataset_help_manifest(dataset_type: &str, action: Option<&str>) -> Map<String, Value> {
    let implemented = dataset_actions_for(dataset_type);
    let mut unavailable = Map::new();
    for &name in ALL_ACTIONS {
        if !implemented.contains(&name) {
            unavailable.insert(
                name.to_string(),
                json!("Not exposed for this type by the current service interface."),
            );
        }
    }
    let mut options: Vec<String> = common_for(action)
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Some(act) = action {
        options.extend(
            action_flags(dataset_type, act)
                .into_iter()
                .map(ToString::to_string),
        );
    }
    let effects = match action {
        Some("download-attachments") => {
            "Read one visible Source version and its authorized ../external_docs/ files. Create a new directory only on complete success. data.files lists source_uri, path, bytes, sha256 and content_type. External links and redirects are refused."
        }
        Some("compare") => {
            "Strictly offline and read-only. Compares a proposed canonical Source against supplied candidate versions, reporting normalized identifier equivalence, own vs cited vs ambiguous roles, edition differences, bibliographic conflicts, attachment diffs, and bounded coverage without selecting a winner or mutating datasets."
        }
        Some("triage") => {
            "Strictly local inventory_triage.v1 diagnostics powered by @tiangong-lca/tidas-sdk. Default mode is read-only and performs no save. Explicit --apply mutates only a local candidate copy after all preimages verify atomically and never saves remotely."
        }
        Some("check-elementary-directions") => {
            "Strictly offline and read-only. Validates elementary-flow canonical roles, Worker-aligned single-direction consistency across exact Flow UUIDs, and frozen editor/public scope manifests without mutating payloads or reversing signs/directions."
        }
        Some("identity-preflight") => {
            "Strictly read-only. Emits a deterministic content-bound tiangong-lca.identity-preflight.v1 snapshot binding target content, actor, environment, canonical candidate set, bounded search coverage, and freshness window without mutating datasets."
        }
        Some("identity-verdict") => {
            "Strictly read-only. Emits a deterministic content-bound tiangong-lca.identity-verdict.v1 receipt binding reviewer provenance, exhaustive per-candidate dispositions, partial-search acknowledgment, and distinct/reuse decision without mutating datasets."
        }
        Some("result-group") => {
            "Inspect and recover are read-only. Save computes and persists one exact Model and its complete result group using the guarded service."
        }
        _ => {
            "Reads and local processing do not save, review or publish datasets. Mutations are explicit."
        }
    };
    let defaults = match action {
        Some("validate") => json!({
            "checks": if dataset_type == "lciamethod" { vec!["schema"] } else { vec!["schema", "business"] }
        }),
        Some("admit") => json!({ "allowUnknownAnnual": false }),
        Some("triage") => json!({ "apply": false }),
        Some("search") => json!({ "limit": 20, "scope": "current-user" }),
        Some("list" | "versions" | "list-references") => json!({ "limit": 20 }),
        Some("statistics") => json!({ "scope": "visible", "groupBy": ["state"], "maxRows": 10000 }),
        Some("create") if matches!(dataset_type, "flow" | "process") => {
            json!({ "dryRun": false, "requireIdentityVerdict": false })
        }
        Some("create" | "save" | "delete" | "upload-attachments") => json!({ "dryRun": false }),
        _ => json!({}),
    };
    let limitations: Vec<&'static str> = match action {
        Some("calculate") => vec![
            "Local complete inputs only; no login, network lookup, upload or retry. Use setup model-calculation to verify and save installed engine/cache paths. Explicit flags override environment then saved configuration. Source input is copied into the new Run. timeout-ms is a whole-process deadline; limits.timeoutMs bounds numerical preparation/execution.",
        ],
        Some("preflight") => vec![
            "Local preflight only; invokes model_calculate --preflight without creating any Run directory or performing network access. Reports readiness, blockers, and per-method unmatched elementary flows; returns non-zero when blocked.",
        ],
        Some("prepare") => vec![
            "Requires --output. File selections are relative to the request file. Preparation resolves numerical dependencies, without calculating or selecting providers. Methods/factors are checked by the explicitly configured engine at calculation time. Backgrounds replace original Process inventories.",
        ],
        Some("get-result") => vec![
            "Read overview (default), lci or lcia. LCI requires --output and reads all pages; --max-items defaults to 100000. Use --result-id only to disambiguate results. Service bindings and one bounded whole-read restart are automatic.",
        ],
        Some("results") => vec![
            "List published direct results for one exact Process version. No calculation is started.",
        ],
        Some("search") => vec![
            "Search scope: current-user (default) or public (state 100). Flow/Process search matches exact versions; other types use the service candidate version policy. Cursors are not supported; narrow the query.",
        ],
        Some("validate") => {
            vec!["Remote reference relationship checks require independently selected evidence."]
        }
        Some("admit") => vec![
            "Strictly offline with zero network calls. Evaluates schema, content hygiene, flow-name admission (against --reference-documents), batch duplicate/version collisions, and annualSupplyOrProductionVolume. --allow-unknown-annual enables process-metadata-unknown-annual.v1 only for explicit [] and emits ruleVerification: false.",
        ],
        Some("compare") => vec![
            "Operates only on supplied canonical Source documents and declared bounded coverage metadata. Matches apply only to the exact compared candidate version and never transfer silently to other versions. Never claims absence outside the checked scope, selects a winner, merges records, or changes create semantics.",
        ],
        Some("triage") => vec![
            "Delegates directly to @tiangong-lca/tidas-sdk inventory_triage.v1 so normalized inputs yield identical rule, state, evidence, and pointers across SDK and CLI. Explicit --apply requires raw document input and rejects stale references, missing paths, or preimage drift with zero writes.",
        ],
        Some("check-elementary-directions") => vec![
            "Requires explicit exact Flow evidence and a frozen editor or public_release scope manifest to certify readiness; never defaults to newest/public-only rows, reads foreign drafts, or flips directions/signs. Direction QA passing never proves publication reference closure.",
        ],
        Some("identity-preflight") => vec![
            "Supports Product flow, Waste flow, and Process only; Elementary flow is explicitly excluded. Bounded search coverage always declares completeCatalogueSearched: false and globalAbsenceProven: false. Validity windows are capped at 86400 seconds.",
        ],
        Some("identity-verdict") => vec![
            "Supports Product flow, Waste flow, and Process only; Elementary flow is explicitly excluded. Fails closed on insufficient search coverage. Requires human provenance by default; preauthorized_agent requires explicit Product/Waste Flow opt-in with authorizationRef, agentId, and hostContractPin and never masquerades as human. reuse verdicts never authorize create.",
        ],
        Some("create" | "save" | "delete") => {
            vec!["Unavailable server protections fail explicitly before mutation."]
        }
        _ => vec![],
    };
    let examples = match action {
        Some(act) => vec![action_example(dataset_type, act)],
        None => vec![
            format!("tiangong-lca dataset {dataset_type} contract --json"),
            format!("tiangong-lca dataset {dataset_type} validate --input content.json --json"),
        ],
    };
    let command = match action {
        Some(act) => format!("dataset {dataset_type} {act}"),
        None => format!("dataset {dataset_type}"),
    };
    let aliases = if dataset_type == "model" {
        json!({ "aggregate": "build-resulting-process" })
    } else {
        json!({})
    };
    let mut map = Map::new();
    map.insert("schemaVersion".to_string(), json!(1));
    map.insert("command".to_string(), json!(command));
    map.insert("implementedActions".to_string(), json!(implemented));
    map.insert("unavailableActions".to_string(), Value::Object(unavailable));
    map.insert("aliases".to_string(), aliases);
    map.insert("options".to_string(), json!(options));
    map.insert(
        "request".to_string(),
        action.map_or(Value::Null, |act| request_shape_for(dataset_type, act)),
    );
    map.insert(
        "result".to_string(),
        json!({
            "schemaVersion": 1,
            "fields": [
                "operation",
                "status",
                "outcome",
                "summary",
                "data",
                "context",
                "completeness",
                "artifacts",
                "warnings",
                "error",
                "nextActions",
                "replyTemplate"
            ]
        }),
    );
    map.insert("effects".to_string(), json!(effects));
    map.insert("defaults".to_string(), defaults);
    map.insert("limitations".to_string(), json!(limitations));
    map.insert(
        "errors".to_string(),
        json!({
            "0": "completed or accepted",
            "1": "business failure, partial/incomplete or unknown result",
            "2": "invalid input or unsupported capability"
        }),
    );
    map.insert("examples".to_string(), json!(examples));
    map
}

pub fn run_dataset_group_help(args: &[String], package_root: Option<&Path>) -> CliResult {
    let parsed = parse_strict_options(
        args,
        &["help", "json"],
        &["help", "json"],
        &[],
        "Dataset group help accepts --help and --json. Select an object type to execute an action.",
    );
    match parsed {
        Ok(p) => {
            let mut types_map = Map::new();
            for &t in DATASET_TYPES {
                types_map.insert(t.to_string(), json!(dataset_actions_for(t)));
            }
            let manifest = json!({
                "schemaVersion": 1,
                "command": "dataset",
                "types": Value::Object(types_map.clone()),
                "sharedDiscovery": ["classification children", "classification path"],
                "packageTools": ["import-lca convert"],
                "maintenance": ["plan", "apply", "verify", "clear-account"],
                "batchApply": ["dataset batch-apply --manifest <path>"],
                "effects": "Help is read-only. Inspect an action help for exact inputs, service semantics and recovery.",
            });
            if p.flags.contains("json") {
                CliResult {
                    exit_code: 0,
                    stdout: format!("{}\n", serde_json::to_string(&manifest).unwrap()),
                    stderr: String::new(),
                }
            } else {
                let type_lines = types_map
                    .iter()
                    .map(|(t, acts)| {
                        let joined = acts
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap())
                            .collect::<Vec<_>>()
                            .join(" | ");
                        format!("{t}: {joined}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                CliResult {
                    exit_code: 0,
                    stdout: format!(
                        "Usage: tiangong-lca dataset <type> <action> [options]\n\n{type_lines}\n\nShared discovery: dataset classification children | path\nBatch writes: dataset batch-apply --manifest <path> [--concurrency 1..8] [--checkpoint <path>] [--dry-run] [--readback]\nPackage tools: dataset import-lca convert\nMaintenance: dataset maintenance plan | apply | verify | clear-account\n\nUse dataset <type> <action> --help --json for inputs, effects, outputs and limits.\n"
                    ),
                    stderr: String::new(),
                }
            }
        }
        Err(_) => {
            let mut value = CommandResult::new("dataset");
            value.status = "failed".to_string();
            value.outcome = "invalid_input".to_string();
            value.summary = "Dataset group help accepts --help and --json. Select an object type to execute an action.".to_string();
            value.error = Some(CommandErrorBody {
                category: crate::envelope::CommandErrorCategory::Input,
                code: "ARGUMENTS_INVALID".to_string(),
                message: value.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, args.iter().any(|a| a == "--json"), 2)
        }
    }
}

pub(crate) fn require_content<'a>(
    dataset_type: &str,
    value: Option<&'a Value>,
) -> Result<&'a Value, AppError> {
    let wrapper = dataset_wrapper(dataset_type);
    require_json_object(value, "content")
        .and_then(|obj| require_json_object(obj.get(wrapper), wrapper))
        .map(|_| value.unwrap())
}

pub(crate) fn json_deep_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| json_deep_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| json_deep_equal(v, bv)))
        }
        _ => false,
    }
}

fn escape_pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub fn diff_content(
    before: Option<&Value>,
    after: Option<&Value>,
    path: &str,
    out: &mut Vec<Value>,
) {
    match (before, after) {
        (Some(b), Some(a)) if json_deep_equal(b, a) => {}
        (Some(Value::Object(bm)), Some(Value::Object(am))) => {
            let mut keys: BTreeSet<&str> = BTreeSet::new();
            for k in bm.keys() {
                keys.insert(k.as_str());
            }
            for k in am.keys() {
                keys.insert(k.as_str());
            }
            for k in keys {
                let next_path = format!("{path}/{}", escape_pointer(k));
                diff_content(bm.get(k), am.get(k), &next_path, out);
            }
        }
        _ => {
            out.push(json!({
                "path": path,
                "before": before.cloned().unwrap_or(Value::Null),
                "after": after.cloned().unwrap_or(Value::Null),
                "beforePresent": before.is_some(),
                "afterPresent": after.is_some(),
            }));
        }
    }
}

fn parse_pointer(raw: Option<&Value>) -> Result<Vec<String>, AppError> {
    let val = match raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => v,
        None => {
            return Err(AppError::input(
                "VALUE_REQUIRED",
                "operation.path must be a non-empty string.",
            ));
        }
    };
    let Some(rest) = val.strip_prefix('/') else {
        return Err(AppError::input(
            "POINTER_INVALID",
            "Patch path must be a non-root JSON pointer.",
        ));
    };
    let bytes = rest.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'~' && !matches!(bytes.get(i + 1), Some(b'0' | b'1')) {
            return Err(AppError::input(
                "POINTER_INVALID",
                "Patch path must be a non-root JSON pointer.",
            ));
        }
    }
    let parts: Vec<String> = rest
        .split('/')
        .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
        .collect();
    if parts
        .iter()
        .any(|p| matches!(p.as_str(), "__proto__" | "prototype" | "constructor"))
    {
        return Err(AppError::input(
            "POINTER_INVALID",
            "Unsafe pointer segment.",
        ));
    }
    Ok(parts)
}

fn is_valid_array_index_token(key: &str) -> bool {
    if key == "-" || key == "0" {
        return true;
    }
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes[1..].iter().all(u8::is_ascii_digit)
}

pub fn patch_content(request: &Map<String, Value>) -> Result<Value, AppError> {
    let _ = require_json_object(request.get("content"), "content")?;
    let original = request.get("content").unwrap();
    let expected = content_digest(original);
    if request.get("expectedDigest").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(AppError::input(
            "CONTENT_CONFLICT",
            "expectedDigest must match the source content.",
        ));
    }
    let ops = request
        .get("operations")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            AppError::input("PATCH_REQUIRED", "operations must be a non-empty array.")
        })?;
    let mut content = original.clone();
    for entry in ops {
        let op_obj = require_json_object(Some(entry), "operation")?;
        let mut parts = parse_pointer(op_obj.get("path"))?;
        let key = parts.pop().unwrap();
        let mut parent = &mut content;
        for part in &parts {
            parent = match parent {
                Value::Object(map) => map.get_mut(part).ok_or_else(|| {
                    AppError::input("PATCH_PATH_MISSING", "Patch parent does not exist.")
                })?,
                Value::Array(arr) => {
                    let idx = part
                        .parse::<usize>()
                        .ok()
                        .filter(|_| is_valid_array_index_token(part) && part != "-");
                    let Some(i) = idx else {
                        return Err(AppError::input(
                            "PATCH_PATH_MISSING",
                            "Patch parent does not exist.",
                        ));
                    };
                    arr.get_mut(i).ok_or_else(|| {
                        AppError::input("PATCH_PATH_MISSING", "Patch parent does not exist.")
                    })?
                }
                _ => {
                    return Err(AppError::input(
                        "PATCH_PATH_MISSING",
                        "Patch parent does not exist.",
                    ));
                }
            };
        }
        if !parent.is_object() && !parent.is_array() {
            return Err(AppError::input(
                "PATCH_PATH_MISSING",
                "Patch parent is not a container.",
            ));
        }
        let op_name = op_obj.get("op").and_then(Value::as_str).unwrap_or("");
        if !matches!(op_name, "add" | "replace" | "remove" | "test") {
            return Err(AppError::input(
                "PATCH_OP_INVALID",
                "Supported patch operations: test, add, replace, remove.",
            ));
        }
        let (exists, current_opt): (bool, Option<&Value>) = if let Value::Object(map) = &*parent {
            (map.contains_key(&key), map.get(&key))
        } else {
            let arr = parent.as_array().unwrap();
            let idx = key
                .parse::<usize>()
                .ok()
                .filter(|_| is_valid_array_index_token(&key) && key != "-");
            match idx.and_then(|i| arr.get(i)) {
                Some(v) => (true, Some(v)),
                None => (false, None),
            }
        };
        if op_name != "add" && !exists {
            return Err(AppError::input(
                "PATCH_PATH_MISSING",
                "Patch target does not exist.",
            ));
        }
        if op_name == "test" {
            let expected_val = op_obj
                .get("value")
                .ok_or_else(|| AppError::input("PATCH_TEST_FAILED", "Patch test failed."))?;
            if !current_opt.is_some_and(|cur| json_deep_equal(cur, expected_val)) {
                return Err(AppError::input("PATCH_TEST_FAILED", "Patch test failed."));
            }
            continue;
        }
        let _ = require_json_text(op_obj.get("basis"), "operation.basis")?;
        if op_name != "remove" && !op_obj.contains_key("value") {
            return Err(AppError::input(
                "PATCH_VALUE_REQUIRED",
                "Patch value is required.",
            ));
        }
        if let Value::Array(arr) = parent {
            if !is_valid_array_index_token(&key) {
                return Err(AppError::input(
                    "PATCH_INDEX_INVALID",
                    "Invalid array index.",
                ));
            }
            let index = if key == "-" && op_name == "add" {
                arr.len()
            } else {
                key.parse::<usize>()
                    .map_err(|_| AppError::input("PATCH_INDEX_INVALID", "Invalid array index."))?
            };
            if index > arr.len() || (op_name != "add" && index == arr.len()) {
                return Err(AppError::input(
                    "PATCH_INDEX_INVALID",
                    "Invalid array index.",
                ));
            }
            match op_name {
                "add" => arr.insert(index, op_obj["value"].clone()),
                "remove" => {
                    arr.remove(index);
                }
                _ => arr[index] = op_obj["value"].clone(),
            }
        } else {
            let map = parent.as_object_mut().unwrap();
            if op_name == "remove" {
                map.shift_remove(&key);
            } else {
                map.insert(key, op_obj["value"].clone());
            }
        }
    }
    let mut changes = Vec::new();
    diff_content(Some(original), Some(&content), "", &mut changes);
    Ok(json!({
        "content": content,
        "changes": changes,
    }))
}

fn reference_type_for(declared: &str) -> Option<&'static str> {
    match declared.trim().to_lowercase().as_str() {
        "flow data set" | "flow" => Some("flow"),
        "process data set" | "process" => Some("process"),
        "life cycle model data set" | "model" => Some("model"),
        "source data set" | "source" => Some("source"),
        "contact data set" | "contact" => Some("contact"),
        "flow property data set" | "flowproperty" => Some("flowproperty"),
        "unit group data set" | "unitgroup" => Some("unitgroup"),
        "lcia method data set" | "lciamethod" => Some("lciamethod"),
        _ => None,
    }
}

fn ends_with_reference_to(path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(_, tail)| {
        tail.starts_with("referenceTo") && tail.len() > "referenceTo".len()
    })
}

pub fn list_content_references(content: &Value) -> Vec<Value> {
    fn visit(value: &Value, path: &str, out: &mut Vec<Value>) {
        match value {
            Value::Array(items) => {
                for (i, entry) in items.iter().enumerate() {
                    visit(entry, &format!("{path}/{i}"), out);
                }
            }
            Value::Object(map) => {
                if map.contains_key("@refObjectId")
                    || map.contains_key("@flowUUID")
                    || ends_with_reference_to(path)
                {
                    let declared_type = map.get("@type").and_then(Value::as_str);
                    let resolved_type = declared_type.and_then(reference_type_for);
                    let id = map
                        .get("@refObjectId")
                        .or_else(|| map.get("@flowUUID"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let version = map.get("@version").cloned().unwrap_or(Value::Null);
                    let is_truthy = |v: &Value| match v {
                        Value::Null => false,
                        Value::Bool(b) => *b,
                        Value::String(s) => !s.is_empty(),
                        Value::Number(n) => n.as_f64() != Some(0.0),
                        _ => true,
                    };
                    let mut missing = Vec::new();
                    if declared_type.is_none_or(str::is_empty) {
                        missing.push("type");
                    }
                    if !is_truthy(&id) {
                        missing.push("id");
                    }
                    if !is_truthy(&version) {
                        missing.push("version");
                    }
                    out.push(json!({
                        "type": resolved_type,
                        "declaredType": declared_type,
                        "unresolvedType": declared_type.is_some() && resolved_type.is_none(),
                        "id": id,
                        "version": version,
                        "path": path,
                        "missing": missing,
                    }));
                }
                for (key, entry) in map {
                    let local_name = key.rsplit(':').next().unwrap_or(key.as_str());
                    if local_name != "referenceToDigitalFile" {
                        visit(entry, &format!("{path}/{}", escape_pointer(key)), out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut refs = Vec::new();
    visit(content, "", &mut refs);
    refs
}

pub fn extract_translations(request: &Map<String, Value>) -> Result<Value, AppError> {
    let _ = require_json_object(request.get("content"), "content")?;
    let content = request.get("content").unwrap();
    let source_language = require_json_text(request.get("sourceLanguage"), "sourceLanguage")?;
    let target_language = require_json_text(request.get("targetLanguage"), "targetLanguage")?;
    if source_language == target_language {
        return Err(AppError::input(
            "LANGUAGE_INVALID",
            "Source and target languages must differ.",
        ));
    }
    fn visit(value: &Value, path: &str, src_lang: &str, tgt_lang: &str, units: &mut Vec<Value>) {
        if let Value::Array(items) = value {
            if !items.is_empty()
                && items.iter().all(|e| {
                    e.as_object()
                        .and_then(|o| o.get("@xml:lang"))
                        .is_some_and(Value::is_string)
                })
            {
                if let Some(src_txt) = items
                    .iter()
                    .find(|e| e["@xml:lang"].as_str() == Some(src_lang))
                    .and_then(|e| e.get("#text"))
                    .and_then(Value::as_str)
                {
                    let target_text = items
                        .iter()
                        .find(|e| e["@xml:lang"].as_str() == Some(tgt_lang))
                        .and_then(|e| e.get("#text"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    units.push(json!({
                        "path": path,
                        "sourceLanguage": src_lang,
                        "targetLanguage": tgt_lang,
                        "sourceText": src_txt,
                        "targetText": target_text,
                    }));
                }
            } else {
                for (i, entry) in items.iter().enumerate() {
                    visit(entry, &format!("{path}/{i}"), src_lang, tgt_lang, units);
                }
            }
        } else if let Value::Object(map) = value {
            for (key, entry) in map {
                visit(
                    entry,
                    &format!("{path}/{}", escape_pointer(key)),
                    src_lang,
                    tgt_lang,
                    units,
                );
            }
        }
    }
    let mut units = Vec::new();
    visit(content, "", source_language, target_language, &mut units);
    Ok(json!({
        "sourceDigest": content_digest(content),
        "sourceLanguage": source_language,
        "targetLanguage": target_language,
        "units": units,
    }))
}

pub fn apply_translations(request: &Map<String, Value>) -> Result<Value, AppError> {
    let _ = require_json_object(request.get("content"), "content")?;
    let content = request.get("content").unwrap();
    let extraction = extract_translations(request)?;
    let source_digest = extraction["sourceDigest"].as_str().unwrap();
    if request.get("sourceDigest").and_then(Value::as_str) != Some(source_digest) {
        return Err(AppError::input(
            "CONTENT_CONFLICT",
            "Translation source content changed.",
        ));
    }
    let translations = request
        .get("translations")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AppError::input("TRANSLATIONS_REQUIRED", "translations must be an array.")
        })?;
    let units = extraction["units"].as_array().unwrap();
    let target_language = extraction["targetLanguage"].as_str().unwrap();
    let mut operations = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in translations {
        let tr = require_json_object(Some(entry), "translation")?;
        let tr_path = tr.get("path").and_then(Value::as_str);
        let unit = tr_path.and_then(|p| units.iter().find(|u| u["path"].as_str() == Some(p)));
        let Some(unit) = unit else {
            return Err(AppError::input(
                "TRANSLATION_STALE",
                "Translation position or source text is stale or repeated.",
            ));
        };
        let unit_path = unit["path"].as_str().unwrap();
        if !seen.insert(unit_path.to_string())
            || tr.get("sourceText").and_then(Value::as_str) != unit["sourceText"].as_str()
        {
            return Err(AppError::input(
                "TRANSLATION_STALE",
                "Translation position or source text is stale or repeated.",
            ));
        }
        let translated_text = require_json_text(tr.get("text"), "translation.text")?;
        let basis = require_json_text(tr.get("basis"), "translation.basis")?;
        let parts: Vec<String> = unit_path[1..]
            .split('/')
            .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
            .collect();
        let mut cursor = content;
        for part in &parts {
            cursor = if let Value::Object(m) = cursor {
                &m[part]
            } else {
                &cursor.as_array().unwrap()[part.parse::<usize>().unwrap()]
            };
        }
        let values = cursor.as_array().unwrap();
        let target_idx = values
            .iter()
            .position(|v| v["@xml:lang"].as_str() == Some(target_language));
        let mut next_obj = match target_idx {
            Some(i) => values[i].as_object().unwrap().clone(),
            None => Map::new(),
        };
        next_obj.insert("@xml:lang".to_string(), json!(target_language));
        next_obj.insert("#text".to_string(), json!(translated_text));
        let (op_name, idx_seg) = match target_idx {
            Some(i) => ("replace", i.to_string()),
            None => ("add", "-".to_string()),
        };
        operations.push(json!({
            "op": op_name,
            "path": format!("{unit_path}/{idx_seg}"),
            "value": Value::Object(next_obj),
            "basis": basis,
        }));
    }
    if operations.is_empty() {
        return Ok(json!({
            "content": content.clone(),
            "changes": [],
        }));
    }
    let mut patch_req = Map::new();
    patch_req.insert("content".to_string(), content.clone());
    patch_req.insert("expectedDigest".to_string(), json!(source_digest));
    patch_req.insert("operations".to_string(), Value::Array(operations));
    patch_content(&patch_req)
}

fn ensure_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn derive_lifecyclemodel_json_tg(payload: &Value) -> Value {
    let root = payload
        .get("lifeCycleModelDataSet")
        .filter(|v| v.is_object())
        .unwrap_or(payload);
    let instances: Vec<&Map<String, Value>> = ensure_list(
        root.get("lifeCycleModelInformation")
            .and_then(|i| i.get("technology"))
            .and_then(|t| t.get("processes"))
            .and_then(|p| p.get("processInstance")),
    )
    .into_iter()
    .filter_map(Value::as_object)
    .collect();
    let col_count = ((instances.len().max(1) as f64).sqrt().ceil() as usize).max(1);
    let mut nodes = Vec::with_capacity(instances.len());
    let mut node_meta: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    for (index, instance) in instances.iter().enumerate() {
        let reference = instance
            .get("referenceToProcess")
            .and_then(Value::as_object);
        let internal_id = non_empty_str(instance.get("@dataSetInternalID"))
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("node-{}", index + 1));
        let process_id = non_empty_str(reference.and_then(|r| r.get("@refObjectId")))
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("process-{}", index + 1));
        let version =
            non_empty_str(reference.and_then(|r| r.get("@version"))).map(ToString::to_string);
        node_meta.insert(internal_id.clone(), (process_id.clone(), version.clone()));
        let label = reference
            .and_then(|r| r.get("name").or_else(|| r.get("common:shortDescription")))
            .cloned()
            .unwrap_or_else(|| json!(process_id));
        let short_desc = reference
            .and_then(|r| r.get("common:shortDescription"))
            .cloned()
            .unwrap_or_else(|| json!([]));
        let mut data = Map::new();
        data.insert("id".to_string(), json!(process_id));
        if let Some(v) = version {
            data.insert("version".to_string(), json!(v));
        }
        data.insert("label".to_string(), label);
        data.insert("shortDescription".to_string(), short_desc);
        nodes.push(json!({
            "id": internal_id,
            "x": (index % col_count) * 420,
            "y": (index / col_count) * 180,
            "width": 350,
            "height": 120,
            "data": Value::Object(data),
        }));
    }
    let mut edges = Vec::new();
    let mut edge_index = 0usize;
    for (index, instance) in instances.iter().enumerate() {
        let source_cell = non_empty_str(instance.get("@dataSetInternalID"))
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("node-{}", index + 1));
        let (src_pid, src_ver) = node_meta.get(&source_cell).unwrap();
        let outputs: Vec<&Map<String, Value>> = ensure_list(
            instance
                .get("connections")
                .and_then(|c| c.get("outputExchange")),
        )
        .into_iter()
        .filter_map(Value::as_object)
        .collect();
        for out_ex in outputs {
            let flow_uuid = non_empty_str(out_ex.get("@flowUUID"));
            let downstreams: Vec<&Map<String, Value>> =
                ensure_list(out_ex.get("downstreamProcess"))
                    .into_iter()
                    .filter_map(Value::as_object)
                    .collect();
            for ds in downstreams {
                let Some(target_cell) = non_empty_str(ds.get("@id")) else {
                    continue;
                };
                edge_index += 1;
                let edge_id = format!(
                    "{source_cell}:{target_cell}:{}",
                    flow_uuid
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("edge-{edge_index}"))
                );
                let mut out_ex_obj = Map::new();
                if let Some(fu) = flow_uuid {
                    out_ex_obj.insert("@flowUUID".to_string(), json!(fu));
                }
                out_ex_obj.insert("downstreamProcess".to_string(), Value::Object(ds.clone()));
                let mut node_obj = Map::new();
                node_obj.insert("sourceNodeID".to_string(), json!(source_cell));
                node_obj.insert("targetNodeID".to_string(), json!(target_cell));
                node_obj.insert("sourceProcessId".to_string(), json!(src_pid));
                if let Some(v) = src_ver {
                    node_obj.insert("sourceProcessVersion".to_string(), json!(v));
                }
                if let Some((t_pid, t_ver)) = node_meta.get(target_cell) {
                    node_obj.insert("targetProcessId".to_string(), json!(t_pid));
                    if let Some(v) = t_ver {
                        node_obj.insert("targetProcessVersion".to_string(), json!(v));
                    }
                }
                edges.push(json!({
                    "id": edge_id,
                    "source": { "cell": source_cell },
                    "target": { "cell": target_cell },
                    "labels": [],
                    "data": {
                        "connection": { "outputExchange": Value::Object(out_ex_obj) },
                        "node": Value::Object(node_obj),
                    },
                }));
            }
        }
    }
    json!({
        "xflow": {
            "nodes": nodes,
            "edges": edges,
        },
        "submodels": [],
    })
}

fn run_local_model_graph(
    request: &Map<String, Value>,
    input_path: &str,
    ctx: &DatasetCommandContext<'_>,
) -> Result<Value, AppError> {
    let cwd = ctx.cwd;
    let selected_count = usize::from(request.contains_key("content"))
        + usize::from(request.contains_key("file"))
        + usize::from(request.contains_key("remote"));
    if selected_count != 1 {
        return Err(AppError::input(
            "MODEL_INPUT_AMBIGUOUS",
            "Choose exactly one Model content, file or explicit remote identity.",
        ));
    }
    let (content, source_context) = if let Some(c) = request.get("content") {
        let _ = require_content("model", Some(c))?;
        (c.clone(), json!({ "observationSource": "local_content" }))
    } else if let Some(file_val) = request.get("file") {
        let raw_file = non_empty_str(Some(file_val)).ok_or_else(|| {
            AppError::input(
                "VALUE_REQUIRED",
                "file reference must be a non-empty string.",
            )
        })?;
        let target_path = if input_path == "-" {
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
            let parent = base.parent().unwrap_or(cwd);
            resolve_path(parent, raw_file)
        };
        let text = std::fs::read_to_string(&target_path).map_err(|_| {
            AppError::input("INPUT_READ_FAILED", "Could not read the model input file.")
        })?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| AppError::input("INPUT_INVALID_JSON", "Input must contain valid JSON."))?;
        let _ = require_content("model", Some(&parsed))?;
        (parsed, json!({ "observationSource": "local_file" }))
    } else {
        let remote = require_json_object(request.get("remote"), "remote")?;
        let id = require_json_text(remote.get("id"), "remote.id")?;
        let ver = require_json_text(remote.get("version"), "remote.version")?;
        if ver == "latest" {
            return Err(AppError::input(
                "EXACT_VERSION_REQUIRED",
                "Model operations require an exact version.",
            ));
        }
        let (doc_opt, environment) = crate::dataset_remote::load_remote_dataset_exact(
            "model",
            id,
            ver,
            ctx.cwd,
            ctx.env,
            ctx.offline,
            ctx.http_transport,
        )?;
        let selected = doc_opt.ok_or_else(|| {
            AppError::input(
                "MODEL_NOT_FOUND",
                "Exact Model identity not found or not visible.",
            )
        })?;
        (
            selected,
            json!({
                "environment": environment,
                "subjects": [{ "type": "model", "id": id, "version": ver }],
                "observationSource": "remote_exact_input",
            }),
        )
    };

    let model_id = non_empty_str(
        content
            .get("lifeCycleModelDataSet")
            .and_then(|r| r.get("lifeCycleModelInformation"))
            .and_then(|i| i.get("dataSetInformation"))
            .and_then(|d| d.get("common:UUID")),
    )
    .map(ToString::to_string);
    let graph = derive_lifecyclemodel_json_tg(&content);
    let nodes = graph["xflow"]["nodes"].as_array().unwrap();
    let edges = graph["xflow"]["edges"].as_array().unwrap();
    let node_ids: BTreeSet<&str> = nodes
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_str))
        .collect();
    let mut findings = Vec::new();
    for (idx, edge) in edges.iter().enumerate() {
        let eid = edge["id"].as_str().unwrap_or("");
        let target = edge["target"]["cell"].as_str().unwrap_or("");
        if !node_ids.contains(target) {
            findings.push(json!({
                "severity": "error",
                "code": "missing_target_process_instance",
                "model_index": 0,
                "model_id": model_id,
                "path": format!("xflow.edges.{idx}.target.cell"),
                "message": format!("Edge {eid} references missing target process instance {target}."),
            }));
        }
    }
    let status = if findings.is_empty() {
        "completed"
    } else {
        "completed_with_findings"
    };
    Ok(json!({
        "status": status,
        "sourceContext": source_context,
        "counts": {
            "models": 1,
            "nodes": nodes.len(),
            "edges": edges.len(),
            "findings": findings.len(),
        },
        "findings": findings,
        "graphs": [graph],
    }))
}

pub(crate) fn artifact_summary(data: &Value) -> Value {
    let mut summary = data.as_object().cloned().unwrap_or_default();
    for name in ["content", "document", "bundle", "projection", "graphs"] {
        if let Some(val) = summary.shift_remove(name) {
            summary.insert(format!("{name}Digest"), json!(content_digest(&val)));
        }
    }
    for name in [
        "changes",
        "units",
        "references",
        "files",
        "inputBindings",
        "findings",
        "groups",
    ] {
        if let Some(Value::Array(entries)) = summary.get(name)
            && entries.len() > 5
        {
            let count = entries.len();
            let head: Vec<Value> = entries.iter().take(5).cloned().collect();
            summary.insert(format!("{name}Count"), json!(count));
            summary.insert(name.to_string(), Value::Array(head));
        }
    }
    Value::Object(summary)
}

fn positive_limit(raw: Option<&String>) -> Result<usize, AppError> {
    match raw {
        None => Ok(20),
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| (1..=100).contains(&n))
            .ok_or_else(|| {
                AppError::input("LIMIT_INVALID", "--limit must be an integer from 1 to 100.")
            }),
    }
}

pub fn run_dataset_command(args: &[String], ctx: &mut DatasetCommandContext<'_>) -> CliResult {
    let dataset_type = args.first().map(String::as_str).unwrap_or("");
    let raw_action = args.get(1).map(String::as_str);
    let translation_group =
        raw_action == Some("translations") && args.get(2).is_none_or(|a| a.starts_with('-'));
    let (action_owned, start) = if raw_action == Some("translations") && !translation_group {
        (Some(format!("translations {}", args[2])), 3usize)
    } else if raw_action == Some("aggregate") {
        (Some("build-resulting-process".to_string()), 2usize)
    } else {
        (raw_action.map(ToString::to_string), 2usize)
    };
    let action = action_owned.as_deref();
    let json_flag = args.iter().any(|a| a == "--json");
    let operation = match action {
        Some(act) if !act.starts_with("--") => format!("dataset {dataset_type} {act}"),
        _ => format!("dataset {dataset_type}"),
    };
    let mut parsed_owner: Option<String> = None;

    let outcome = (|| -> Result<CliResult, AppError> {
        if !DATASET_TYPES.contains(&dataset_type) {
            return Err(AppError::input(
                "TYPE_UNSUPPORTED",
                "Select a supported Dataset type.",
            ));
        }
        let supported = dataset_actions_for(dataset_type);
        if translation_group {
            if !supported.contains(&"translations extract") {
                return Err(AppError::input(
                    "CAPABILITY_UNSUPPORTED",
                    "Translations are not exposed for this Dataset type.",
                ));
            }
            let _ = parse_strict_options(
                &args[2..],
                &["help", "json"],
                &["help", "json"],
                &[],
                "Translations help accepts only --help and --json.",
            )?;
            let mut manifest = Map::new();
            manifest.insert("schemaVersion".to_string(), json!(1));
            manifest.insert(
                "command".to_string(),
                json!(format!("dataset {dataset_type} translations")),
            );
            manifest.insert(
                "implementedActions".to_string(),
                json!(["extract", "apply"]),
            );
            manifest.insert("options".to_string(), json!(["--help", "--json"]));
            manifest.insert(
                "effects".to_string(),
                json!("Extract translation positions or apply supplied translations to candidate content. Neither action saves the dataset."),
            );
            manifest.insert(
                "examples".to_string(),
                json!([
                    format!("tiangong-lca dataset {dataset_type} translations extract --help"),
                    format!("tiangong-lca dataset {dataset_type} translations apply --help --json"),
                ]),
            );
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!(
                        "{}\n",
                        serde_json::to_string(&Value::Object(manifest)).unwrap()
                    )
                } else {
                    render_command_help(&manifest)
                },
                stderr: String::new(),
            });
        }
        let group = action.is_none_or(|a| a.starts_with('-'));
        if !group && !supported.contains(&action.unwrap()) {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                format!("This type does not support {}.", action.unwrap()),
            ));
        }
        if !group
            && !(action == Some("create") && matches!(dataset_type, "flow" | "process"))
            && args.iter().any(|a| a == "--require-identity-verdict")
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "--require-identity-verdict is supported only for dataset flow create and dataset process create.",
            ));
        }
        let mut allowed: Vec<&str> = common_for(if group { None } else { action }).to_vec();
        if let Some(act) = action.filter(|_| !group) {
            allowed.extend(action_flags(dataset_type, act));
        }
        let parsed = parse_strict_options(
            if group { &args[1..] } else { &args[start..] },
            &allowed,
            &[
                "help",
                "json",
                "force",
                "dry-run",
                "allow-unknown-annual",
                "inventory-triage",
                "apply",
                "elementary-directions",
                "require-identity-verdict",
            ],
            &[],
            "Unknown, repeated or malformed option. Inspect command --help.",
        )?;
        if group || parsed.flags.contains("help") {
            let manifest = dataset_help_manifest(dataset_type, if group { None } else { action });
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!(
                        "{}\n",
                        serde_json::to_string(&Value::Object(manifest)).unwrap()
                    )
                } else {
                    render_command_help(&manifest)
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
        if parsed.singles.contains_key("output") {
            let _ = require_text(parsed.singles.get("output"), "--output")?;
        }
        let act = action.unwrap();
        let mut local = CommandResult::new(&operation);
        local.context = json!({
            "environment": Value::Null,
            "actor": Value::Null,
            "observation": { "source": "local", "time": format_utc_iso8601(SystemTime::now()) },
            "effectiveInput": {},
            "defaultedInputs": {},
        });

        let (mut value, artifact, input_for_output): (CommandResult, Value, Option<String>) = if act
            == "download-attachments"
        {
            crate::dataset_remote::apply_dataset_source_download_attachments_action(
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.http_transport,
                &mut local,
            )?;
            attach_reply_template(&mut local, "operation-completed", ctx.package_root);
            return Ok(render_result(&local, json_flag, 0));
        } else if matches!(act, "get" | "list" | "versions") {
            let art = crate::dataset_remote::apply_dataset_discover_action(
                dataset_type,
                act,
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.is_windows,
                ctx.http_transport,
                &mut local,
                &mut parsed_owner,
            )?;
            (local, art, None)
        } else if act == "search" {
            let art = crate::dataset_remote::apply_dataset_search_action(
                dataset_type,
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.http_transport,
                &mut local,
            )?;
            (local, art, None)
        } else if matches!(act, "results" | "get-result") {
            let art = crate::dataset_remote::apply_dataset_process_results_action(
                act,
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.http_transport,
                &mut local,
            )?;
            (local, art, None)
        } else if act == "statistics" {
            let (art, in_out) = crate::dataset_remote::apply_dataset_process_statistics_action(
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.stdin,
                ctx.http_transport,
                &mut local,
            )?;
            (local, art, in_out)
        } else if matches!(act, "prepare" | "calculate" | "preflight") {
            let mut mctx = ModelCommandContext {
                cwd: ctx.cwd,
                env: ctx.env,
                offline: ctx.offline,
                is_windows: ctx.is_windows,
                package_root: ctx.package_root,
                stdin: ctx.stdin,
                runner: ctx.model_runner,
                http_transport: ctx.http_transport,
            };
            match run_dataset_model_action(act, &parsed, local, json_flag, &mut mctx)? {
                crate::model_calc::ModelActionOutcome::Early(res) => return Ok(res),
                crate::model_calc::ModelActionOutcome::Continue {
                    value,
                    artifact,
                    input_path,
                } => (*value, artifact, input_path),
            }
        } else if act == "contract" {
            let art = crate::validation::apply_dataset_contract_action(
                dataset_type,
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.package_root,
                ctx.tidas_runner,
                &mut local,
            )?;
            (local, art, None)
        } else if act == "admit" {
            let input_raw = require_text(parsed.singles.get("input"), "--input")?;
            let art = crate::validation::apply_dataset_process_admit_action(
                &parsed,
                ctx.cwd,
                ctx.env,
                ctx.tidas_runner,
                &mut local,
            )?;
            (local, art, Some(input_raw))
        } else if act == "validate" {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let art = crate::validation::apply_dataset_validate_action_with_http(
                dataset_type,
                &parsed,
                &req_val,
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.stdin,
                ctx.tidas_runner,
                ctx.http_transport,
                &mut local,
            )?;
            (local, art, Some(input_path))
        } else if act == "triage" {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let art = crate::validation::apply_dataset_triage_action(
                dataset_type,
                req_obj,
                parsed.flags.contains("apply"),
                ctx.cwd,
                ctx.env,
                ctx.tidas_runner,
                &mut local,
            )?;
            (local, art, Some(input_path))
        } else if act == "list-references" {
            let has_input = parsed.singles.contains_key("input");
            let has_remote =
                parsed.singles.contains_key("id") || parsed.singles.contains_key("version");
            if has_input && has_remote {
                return Err(AppError::input(
                    "INPUT_AMBIGUOUS",
                    "Choose local --input or remote --id and --version.",
                ));
            }
            if !has_input {
                let art = crate::dataset_remote::apply_dataset_list_references_remote_action(
                    dataset_type,
                    &parsed,
                    ctx.cwd,
                    ctx.env,
                    ctx.offline,
                    ctx.is_windows,
                    ctx.http_transport,
                    &mut local,
                )?;
                if local.status == "failed" {
                    attach_reply_template(&mut local, "command-failed", ctx.package_root);
                    return Ok(render_result(&local, json_flag, 1));
                }
                (local, art, None)
            } else {
                let input_path = require_text(parsed.singles.get("input"), "--input")?;
                let raw = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
                let content = require_content(dataset_type, Some(&raw))?;
                let references = list_content_references(content);
                let limit = positive_limit(parsed.singles.get("limit"))?;
                let digest = content_digest(content);
                let binding = json!({
                    "type": dataset_type,
                    "action": "list-references",
                    "digest": digest,
                    "limit": limit,
                });
                let offset =
                    query_cursor(parsed.singles.get("cursor").map(String::as_str), &binding)?;
                let page: Vec<Value> = references
                    .iter()
                    .skip(offset)
                    .take(limit)
                    .cloned()
                    .collect();
                let has_more = offset + limit < references.len();
                let next_cur = if has_more {
                    Some(next_cursor(offset + limit, &binding))
                } else {
                    None
                };
                local.data = json!({
                    "contentDigest": digest,
                    "references": page,
                });
                let art = json!({
                    "contentDigest": digest,
                    "references": references,
                });
                local.completeness = json!({
                    "scope": "outgoing_references",
                    "total": references.len(),
                    "returned": page.len(),
                    "hasMore": has_more,
                    "nextCursor": next_cur,
                    "truncated": false,
                    "targetsChecked": false,
                });
                local.summary = format!(
                    "{} outgoing reference occurrence(s); targets were not checked.",
                    references.len()
                );
                local.outcome = "references_listed".to_string();
                if let Some(cur) = next_cur {
                    if input_path == "-" {
                        local.next_actions.push(NextAction {
                            description: "Save the unchanged stdin content to a file and continue reference discovery with that file and the returned cursor.".to_string(),
                            command: String::new(),
                        });
                    } else {
                        let resolved = resolve_path(ctx.cwd, &input_path);
                        let cmd = format!(
                            "tiangong-lca dataset {dataset_type} list-references --input {} --limit {limit} --cursor {} --json",
                            shell_argument(&resolved.to_string_lossy(), ctx.is_windows),
                            shell_argument(&cur, ctx.is_windows)
                        );
                        local.next_actions.push(NextAction {
                            description:
                                "Continue reference discovery using the same input and cursor."
                                    .to_string(),
                            command: cmd,
                        });
                    }
                }
                (local, art, Some(input_path))
            }
        } else if matches!(
            act,
            "compare" | "identity-preflight" | "identity-verdict" | "check-elementary-directions"
        ) {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let now_iso = format_utc_iso8601(SystemTime::now());
            let art = match act {
                "compare" => crate::source_compare::apply_source_compare_action(
                    req_obj,
                    &input_path,
                    &mut local,
                )?,
                "identity-preflight" => crate::identity::apply_identity_preflight_action(
                    dataset_type,
                    req_obj,
                    &input_path,
                    &now_iso,
                    &mut local,
                )?,
                "identity-verdict" => crate::identity::apply_identity_verdict_action(
                    dataset_type,
                    req_obj,
                    &input_path,
                    &now_iso,
                    ctx.is_windows,
                    &mut local,
                )?,
                _ => {
                    let report =
                        crate::elementary_directions::run_elementary_flow_direction_operation(
                            req_obj,
                        )?;
                    local.data = report.clone();
                    crate::elementary_directions::apply_elementary_direction_check_result(
                        &mut local,
                    );
                    report
                }
            };
            (local, art, Some(input_path))
        } else if matches!(
            act,
            "diff" | "patch" | "translations extract" | "translations apply" | "graph"
        ) {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let art = match act {
                "diff" => {
                    let before = require_content(dataset_type, req_obj.get("before"))?;
                    let after = require_content(dataset_type, req_obj.get("after"))?;
                    let mut changes = Vec::new();
                    diff_content(Some(before), Some(after), "", &mut changes);
                    local.data = json!({
                        "beforeDigest": content_digest(before),
                        "afterDigest": content_digest(after),
                        "changes": changes,
                    });
                    local.data.clone()
                }
                "patch" => {
                    let _ = require_content(dataset_type, req_obj.get("content"))?;
                    let patched = patch_content(req_obj)?;
                    let _ = require_content(dataset_type, patched.get("content"))?;
                    let content_art = patched["content"].clone();
                    local.data = patched;
                    content_art
                }
                "translations extract" => {
                    let _ = require_content(dataset_type, req_obj.get("content"))?;
                    local.data = extract_translations(req_obj)?;
                    local.data.clone()
                }
                "translations apply" => {
                    let _ = require_content(dataset_type, req_obj.get("content"))?;
                    local.data = apply_translations(req_obj)?;
                    local.data.clone()
                }
                _ => {
                    let graph_data = run_local_model_graph(req_obj, &input_path, ctx)?;
                    if graph_data["status"].as_str() == Some("completed_with_findings") {
                        local.status = "partial".to_string();
                    }
                    local.data = graph_data.clone();
                    graph_data
                }
            };
            local.summary =
                format!("{dataset_type} {act} completed; remote dataset content was not saved.");
            local.outcome = "content_processed".to_string();
            (local, art, Some(input_path))
        } else if matches!(act, "create" | "save" | "delete") {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let now_fn = || format_utc_iso8601(SystemTime::now());
            let mut_res = crate::dataset_write::apply_dataset_write_action(
                dataset_type,
                act,
                req_obj,
                parsed.flags.contains("dry-run"),
                parsed.flags.contains("require-identity-verdict"),
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.tidas_runner,
                ctx.http_transport,
                &now_fn,
            )?;
            let art = serde_json::to_value(&mut_res).unwrap();
            (mut_res, art, Some(input_path))
        } else if dataset_type == "source" && act == "upload-attachments" {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let art = crate::dataset_write::apply_dataset_source_upload_attachments_action(
                req_obj,
                &input_path,
                parsed.flags.contains("dry-run"),
                ctx.cwd,
                ctx.env,
                ctx.offline,
                ctx.http_transport,
                &mut local,
            )?;
            (local, art, Some(input_path))
        } else if act == "build-resulting-process" {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let art = crate::model_result::apply_dataset_model_build_resulting_process_action(
                req_obj,
                &input_path,
                ctx,
                &mut local,
            )?;
            (local, art, Some(input_path))
        } else {
            let input_path = require_text(parsed.singles.get("input"), "--input")?;
            let req_val = read_command_input_from(ctx.cwd, &input_path, ctx.stdin)?;
            let req_obj = req_val.as_object().unwrap();
            let art = crate::model_result::apply_dataset_model_result_group_action(
                req_obj,
                &input_path,
                ctx,
                &mut local,
            )?;
            (local, art, Some(input_path))
        };

        if let Some(out_file) = parsed.singles.get("output")
            && (matches!(
                value.status.as_str(),
                "completed" | "unknown" | "accepted" | "partial"
            ) || matches!(
                act,
                "admit" | "check-elementary-directions" | "compare" | "identity-preflight"
            ))
        {
            match write_command_output_checked(
                ctx.cwd,
                out_file,
                &artifact,
                parsed.flags.contains("force"),
                input_for_output.as_deref(),
            ) {
                Ok(art_rec) => value.artifacts.push(art_rec),
                Err(_) => {
                    value.warnings.push(WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message: "Output file could not be written; the business result and recovery identity are preserved.".to_string(),
                    });
                    if value.status == "completed" {
                        value.status = "partial".to_string();
                    }
                }
            }
            if !value.artifacts.is_empty() {
                if act == "prepare" {
                    value.data = json!({
                        "schemaVersion": value.data["schemaVersion"],
                        "datasetCount": value.data["datasets"].as_array().map_or(0, Vec::len),
                        "backgroundCount": value.data["backgrounds"].as_array().map_or(0, Vec::len),
                        "methods": value.data["methods"],
                        "amount": value.data["amount"],
                    });
                } else if act == "compare" {
                    value.data = crate::source_compare::comparison_summary(&value.data);
                    value
                        .completeness
                        .as_object_mut()
                        .unwrap()
                        .insert("stdoutProjection".to_string(), json!("artifact_summary"));
                } else if act == "identity-preflight" {
                    value.data = crate::identity::identity_preflight_summary(&value.data);
                    value
                        .completeness
                        .as_object_mut()
                        .unwrap()
                        .insert("stdoutProjection".to_string(), json!("artifact_summary"));
                } else if act == "identity-verdict" {
                    value.data = crate::identity::identity_verdict_summary(&value.data);
                    value
                        .completeness
                        .as_object_mut()
                        .unwrap()
                        .insert("stdoutProjection".to_string(), json!("artifact_summary"));
                } else if act == "triage" {
                    let full_str = serde_json::to_string(&value.data).unwrap();
                    value.data = crate::validation::triage_command_summary(&value.data);
                    let proj_str = serde_json::to_string(&value.data).unwrap();
                    let comp = value.completeness.as_object_mut().unwrap();
                    comp.insert("stdoutProjection".to_string(), json!("triage_summary"));
                    comp.insert("truncated".to_string(), json!(full_str != proj_str));
                } else if act == "check-elementary-directions" {
                    let full_str = serde_json::to_string(&value.data).unwrap();
                    value.data =
                        crate::elementary_directions::elementary_direction_summary(&value.data);
                    let proj_str = serde_json::to_string(&value.data).unwrap();
                    let comp = value.completeness.as_object_mut().unwrap();
                    comp.insert(
                        "stdoutProjection".to_string(),
                        json!("elementary_direction_summary"),
                    );
                    comp.insert("truncated".to_string(), json!(full_str != proj_str));
                } else if act == "get" {
                    value.data.as_object_mut().unwrap().shift_remove("content");
                } else if act == "get-result" {
                    let details = value.data["data"].as_object().unwrap().clone();
                    let mut projected = Map::new();
                    projected.insert(
                        "result".to_string(),
                        details.get("result").cloned().unwrap_or(Value::Null),
                    );
                    if let Some(arr) = details.get("items").and_then(Value::as_array) {
                        projected.insert("itemCount".to_string(), json!(arr.len()));
                    }
                    if let Some(arr) = details.get("impacts").and_then(Value::as_array) {
                        projected.insert("impactCount".to_string(), json!(arr.len()));
                    }
                    if let Some(lci) = details.get("lciAvailable") {
                        projected.insert("lciAvailable".to_string(), lci.clone());
                        projected.insert(
                            "lciaAvailable".to_string(),
                            details.get("lciaAvailable").cloned().unwrap_or(Value::Null),
                        );
                    }
                    value.data["data"] = Value::Object(projected);
                    value.data = artifact_summary(&value.data);
                    value
                        .completeness
                        .as_object_mut()
                        .unwrap()
                        .insert("stdoutProjection".to_string(), json!("artifact_summary"));
                } else if matches!(
                    act,
                    "diff"
                        | "patch"
                        | "translations extract"
                        | "translations apply"
                        | "graph"
                        | "build-resulting-process"
                        | "upload-attachments"
                ) {
                    value.data = artifact_summary(&value.data);
                    value
                        .completeness
                        .as_object_mut()
                        .unwrap()
                        .insert("stdoutProjection".to_string(), json!("artifact_summary"));
                }
            }
        }
        if act == "statistics"
            && value
                .data
                .get("groups")
                .and_then(Value::as_array)
                .is_some_and(|g| g.len() > 5)
        {
            value.data = artifact_summary(&value.data);
            value
                .completeness
                .as_object_mut()
                .unwrap()
                .insert("truncated".to_string(), json!(true));
            value.next_actions.push(NextAction {
                description: "Use --output to save every statistics group.".to_string(),
                command: String::new(),
            });
        }
        if act == "validate" {
            let full_val = value.data["validation"].clone();
            let full_str = serde_json::to_string(&full_val).unwrap();
            let proj_val = crate::validation::validation_summary(&full_val);
            let proj_str = serde_json::to_string(&proj_val).unwrap();
            let truncated = full_str != proj_str;
            value.data["validation"] = proj_val;
            value
                .completeness
                .as_object_mut()
                .unwrap()
                .insert("truncated".to_string(), json!(truncated));
            if truncated && !parsed.singles.contains_key("output") {
                value.next_actions.push(NextAction {
                    description: "Use --output to save the complete validation findings."
                        .to_string(),
                    command: String::new(),
                });
            }
        }
        let template = if value.status == "unknown" {
            "outcome-unknown"
        } else if value.status == "partial" {
            "partial-result"
        } else if value.outcome == "preview_completed" {
            "preview-result"
        } else if matches!(act, "create" | "save" | "delete") && value.status == "completed" {
            "operation-completed"
        } else if value.status == "failed" {
            "command-failed"
        } else if matches!(
            act,
            "validate" | "admit" | "triage" | "check-elementary-directions"
        ) {
            "validation-result"
        } else if matches!(
            act,
            "diff"
                | "patch"
                | "translations extract"
                | "translations apply"
                | "graph"
                | "build-resulting-process"
                | "upload-attachments"
                | "identity-verdict"
        ) {
            "operation-completed"
        } else if (act == "search"
            && value
                .data
                .get("candidates")
                .and_then(Value::as_array)
                .is_some_and(|c| c.len() > 1))
            || (act == "identity-preflight" && value.outcome == "identity_preflight_manual_review")
        {
            "decision-required"
        } else {
            "query-result"
        };
        attach_reply_template(&mut value, template, ctx.package_root);
        let code = if matches!(value.status.as_str(), "failed" | "partial" | "unknown")
            || (act == "validate" && value.data["validation"]["status"].as_str() != Some("passed"))
        {
            1
        } else {
            0
        };
        Ok(render_result(&value, json_flag, code))
    })();

    match outcome {
        Ok(res) => res,
        Err(err) => {
            let mut value = CommandResult::new(&operation);
            let failure = command_failure(&err);
            value.status = "failed".to_string();
            value.outcome = category_outcome(failure.category).to_string();
            value.summary = failure.message.clone();
            let mut err_body = CommandErrorBody {
                category: failure.category,
                code: failure.code,
                message: failure.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            };
            if err.code == "PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"
                && let Some(val_obj) = err.details.as_deref().and_then(|d| d.get("validation"))
            {
                value.summary = err.message.clone();
                err_body.message = err.message.clone();
                value.data["validation"] = crate::validation::validation_summary(val_obj);
            } else if err.code == "DATASET_READ_FAILED"
                && let Some(det) = err.details.as_deref()
            {
                err_body.http_status = det
                    .get("httpStatus")
                    .and_then(Value::as_u64)
                    .map(|v| v as u16);
                err_body.service_code = det
                    .get("serviceCode")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                if det.get("timedOut") == Some(&Value::Bool(true)) {
                    err_body.timed_out = Some(true);
                    if action == Some("list") {
                        value.summary = "Dataset list read timed out. Narrow the query with --owner, a smaller --limit, omitting --fields content, or switch to the public-only --state 100 scope.".to_string();
                        err_body.message = value.summary.clone();
                        let mut parts = vec![format!("tiangong-lca dataset {dataset_type} list")];
                        if let Some(ref own) = parsed_owner {
                            parts.push(format!("--owner {}", shell_argument(own, ctx.is_windows)));
                        }
                        parts.extend([
                            "--state 100".to_string(),
                            "--limit 20".to_string(),
                            "--json".to_string(),
                        ]);
                        value.next_actions.push(NextAction {
                            description: "Narrow the list query with --owner <uuid>, a smaller --limit, omitting --fields content, or switch to the public-only --state 100 scope.".to_string(),
                            command: parts.join(" "),
                        });
                    } else {
                        value.summary =
                            "Dataset read timed out before the remote service responded."
                                .to_string();
                        err_body.message = value.summary.clone();
                        value.next_actions.push(NextAction {
                            description: if action == Some("versions") {
                                "Retry with a smaller --limit or omit --fields content."
                            } else {
                                "Retry the read or verify remote service health with doctor."
                            }
                            .to_string(),
                            command: String::new(),
                        });
                    }
                }
            }
            value.error = Some(err_body);
            crate::identity::apply_identity_failure_disclosure(&mut value, &err);
            if let Some(act) = action.filter(|a| !a.starts_with('-'))
                && DATASET_TYPES.contains(&dataset_type)
            {
                let supported = dataset_actions_for(dataset_type);
                if !supported.contains(&act) {
                    for candidate in suggest_commands(act, &supported, 3) {
                        value.next_actions.push(NextAction {
                            description: format!("Did you mean '{candidate}'?"),
                            command: format!(
                                "tiangong-lca dataset {dataset_type} {candidate} --help --json"
                            ),
                        });
                    }
                }
            }
            value.next_actions.push(NextAction {
                description: "Inspect the command contract.".to_string(),
                command: format!("tiangong-lca dataset {dataset_type} --help --json"),
            });
            attach_reply_template(&mut value, "command-failed", ctx.package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_calc::SystemModelEngineRunner;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-dsloc-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(dir.join("assets/reply-templates")).unwrap();
        for tpl in [
            "query-result",
            "operation-completed",
            "command-failed",
            "partial-result",
        ] {
            fs::write(dir.join(format!("assets/reply-templates/{tpl}.md")), "ok").unwrap();
        }
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn run_ds(dir: &Path, args: &[&str], stdin_bytes: &[u8]) -> CliResult {
        let env = BTreeMap::new();
        let mut cursor = std::io::Cursor::new(stdin_bytes);
        let runner = SystemModelEngineRunner;
        let tidas_runner = crate::tidas_exec::SystemTidasRunner;
        let http_transport = crate::supabase_http::UreqTransport;
        let mut ctx = DatasetCommandContext {
            cwd: dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: Some(dir),
            stdin: &mut cursor,
            model_runner: &runner,
            tidas_runner: &tidas_runner,
            http_transport: &http_transport,
        };
        run_dataset_command(&s(args), &mut ctx)
    }

    #[test]
    fn dataset_help_group_and_all_types_actions_cover_contract() {
        let dir = temp_dir("help");

        let g_txt = run_dataset_group_help(&s(&["--help"]), Some(&dir));
        assert_eq!(g_txt.exit_code, 0);
        assert!(g_txt.stdout.contains("Usage: tiangong-lca dataset"));
        let g_json = run_dataset_group_help(&s(&["--help", "--json"]), Some(&dir));
        assert_eq!(g_json.exit_code, 0);
        assert!(g_json.stdout.contains("\"dataset\""));
        let g_bad = run_dataset_group_help(&s(&["--bad", "--json"]), Some(&dir));
        assert_eq!(g_bad.exit_code, 2);

        for &dt in DATASET_TYPES {
            let _ = dataset_wrapper(dt);
            let th = run_ds(&dir, &[dt, "--help", "--json"], &[]);
            assert_eq!(th.exit_code, 0);
            let th_txt = run_ds(&dir, &[dt, "--help"], &[]);
            assert_eq!(th_txt.exit_code, 0);
            for act in dataset_actions_for(dt) {
                let parts: Vec<&str> = act.split(' ').collect();
                let mut a_json = vec![dt];
                a_json.extend(parts.iter().copied());
                a_json.extend(["--help", "--json"]);
                assert_eq!(run_ds(&dir, &a_json, &[]).exit_code, 0);
            }
        }
        // Translations group help (supported, unsupported, bad flags, text vs json).
        assert_eq!(
            run_ds(&dir, &["process", "translations", "--help"], &[]).exit_code,
            0
        );
        assert_eq!(
            run_ds(&dir, &["process", "translations", "--help", "--json"], &[]).exit_code,
            0
        );
        assert_eq!(
            run_ds(
                &dir,
                &["lciamethod", "translations", "--help", "--json"],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(&dir, &["process", "translations", "--bad", "--json"], &[]).exit_code,
            2
        );

        // Errors: unsupported type, unsupported action with suggestion, --require-identity-verdict, force without output, bad option, not implemented.
        assert_eq!(run_ds(&dir, &["bogus", "get", "--json"], &[]).exit_code, 2);
        let bad_act = run_ds(&dir, &["process", "patc", "--json"], &[]);
        assert_eq!(bad_act.exit_code, 2);
        assert!(bad_act.stdout.contains("Did you mean 'patch'?"));
        assert_eq!(
            run_ds(
                &dir,
                &["source", "create", "--require-identity-verdict", "--json"],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(&dir, &["process", "diff", "--force", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(&dir, &["process", "diff", "--output", "  ", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(&dir, &["process", "diff", "--unknown", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["process", "create", "--input", "-", "--json"],
                b"{}"
            )
            .exit_code,
            2
        );

        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "content": {} }).to_string().as_bytes(),
            )
            .exit_code,
            2
        );
        let non_model = dir.join("non-model.json");
        fs::write(&non_model, "{}").unwrap();
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": non_model.to_str().unwrap() })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            2
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dataset_local_ops_cover_refs_diff_patch_translations_and_graph() {
        let dir = temp_dir("ops");

        // json_deep_equal all value kinds.
        assert!(json_deep_equal(&json!(null), &json!(null)));
        assert!(json_deep_equal(&json!(true), &json!(true)));
        assert!(json_deep_equal(&json!("a"), &json!("a")));
        assert!(json_deep_equal(&json!(1), &json!(1.0)));
        assert!(json_deep_equal(&json!([1, 2]), &json!([1.0, 2])));
        assert!(json_deep_equal(
            &json!({"a": 1, "b": 2}),
            &json!({"b": 2, "a": 1})
        ));
        assert!(!json_deep_equal(&json!(1), &json!("1")));

        // list-references (stdin + file + pagination + ambiguous + remote stub + digital file skip + unresolved type).
        let proc_doc = json!({
            "processDataSet": {
                "exchanges": {
                    "exchange": [
                        { "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": "f-1", "@version": "01.00.000" } },
                        { "referenceToFlowDataSet": { "@type": "unknown kind", "@flowUUID": "f-2", "@version": "01.00.000" } },
                        { "referenceToProcess": { "@type": "process data set" } },
                        { "referenceToModel": { "@type": "model", "@refObjectId": true, "@version": 0 } },
                        { "referenceToSource": { "@type": "source", "@refObjectId": "s-1", "@version": "01.00.000" } },
                        { "referenceToContact": { "@type": "contact", "@refObjectId": "c-1", "@version": "01.00.000" } },
                        { "referenceToFlowProperty": { "@type": "flowproperty", "@refObjectId": "fp-1", "@version": "01.00.000" } },
                        { "referenceToUnitGroup": { "@type": "unitgroup", "@refObjectId": "ug-1", "@version": "01.00.000" } },
                        { "referenceToLcia": { "@type": "lciamethod", "@refObjectId": "m-1", "@version": "01.00.000" } },
                        { "referenceToMissingType": { "@refObjectId": ["arr-id"], "@version": "01.00.000" } }
                    ]
                },
                "common:referenceToDigitalFile": { "@refObjectId": "ignored" }
            }
        });
        let proc_file = dir.join("proc.json");
        fs::write(&proc_file, serde_json::to_string(&proc_doc).unwrap()).unwrap();
        let lr_all = run_ds(
            &dir,
            &[
                "process",
                "list-references",
                "--input",
                proc_file.to_str().unwrap(),
                "--json",
            ],
            &[],
        );
        assert_eq!(lr_all.exit_code, 0);
        let lr1 = run_ds(
            &dir,
            &[
                "process",
                "list-references",
                "--input",
                proc_file.to_str().unwrap(),
                "--limit",
                "2",
                "--json",
            ],
            &[],
        );
        assert_eq!(lr1.exit_code, 0);
        let lr1_v: Value = serde_json::from_str(&lr1.stdout).unwrap();
        assert_eq!(lr1_v["completeness"]["total"], json!(10));
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "process",
                    "list-references",
                    "--input",
                    proc_file.to_str().unwrap(),
                    "--cursor",
                    "bad",
                    "--json"
                ],
                &[]
            )
            .exit_code,
            2
        );
        for err_args in [
            vec!["process", "list-references", "--input", " ", "--json"],
            vec![
                "process",
                "list-references",
                "--input",
                "missing.json",
                "--json",
            ],
            vec!["process", "diff", "--input", "missing.json", "--json"],
            vec!["process", "diff", "--json"],
        ] {
            assert_eq!(run_ds(&dir, &err_args, &[]).exit_code, 2);
        }
        for (act_args, body) in [
            (
                vec!["process", "list-references", "--input", "-", "--json"],
                "{}",
            ),
            (vec!["process", "diff", "--input", "-", "--json"], "{}"),
            (
                vec!["process", "diff", "--input", "-", "--json"],
                r#"{"before":{"processDataSet":{}}}"#,
            ),
            (vec!["process", "patch", "--input", "-", "--json"], "{}"),
            (
                vec![
                    "process",
                    "translations",
                    "extract",
                    "--input",
                    "-",
                    "--json",
                ],
                "{}",
            ),
            (
                vec![
                    "process",
                    "translations",
                    "extract",
                    "--input",
                    "-",
                    "--json",
                ],
                r#"{"content":{"processDataSet":{}}}"#,
            ),
            (
                vec!["process", "translations", "apply", "--input", "-", "--json"],
                "{}",
            ),
            (
                vec!["process", "translations", "apply", "--input", "-", "--json"],
                r#"{"content":{"processDataSet":{}}}"#,
            ),
        ] {
            assert_eq!(run_ds(&dir, &act_args, body.as_bytes()).exit_code, 2);
        }
        assert_eq!(
            run_ds(
                &dir,
                &["process", "patch", "--input", "-", "--json"],
                br#"{"content":{"processDataSet":{}},"expectedDigest":"x","operations":[]}"#,
            )
            .exit_code,
            1
        );
        let cur = lr1_v["completeness"]["nextCursor"].as_str().unwrap();
        let lr2 = run_ds(
            &dir,
            &[
                "process",
                "list-references",
                "--input",
                proc_file.to_str().unwrap(),
                "--limit",
                "2",
                "--cursor",
                cur,
                "--json",
            ],
            &[],
        );
        assert_eq!(lr2.exit_code, 0);
        // Stdin pagination nextAction without command.
        let lr_stdin = run_ds(
            &dir,
            &[
                "process",
                "list-references",
                "--input",
                "-",
                "--limit",
                "1",
                "--json",
            ],
            serde_json::to_string(&proc_doc).unwrap().as_bytes(),
        );
        assert_eq!(lr_stdin.exit_code, 0);
        // Ambiguous + remote stub + bad limit.
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "process",
                    "list-references",
                    "--input",
                    "x",
                    "--id",
                    "1",
                    "--json"
                ],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "process",
                    "list-references",
                    "--id",
                    "1",
                    "--version",
                    "01.00.000",
                    "--json"
                ],
                &[]
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "process",
                    "list-references",
                    "--input",
                    proc_file.to_str().unwrap(),
                    "--limit",
                    "0",
                    "--json"
                ],
                &[]
            )
            .exit_code,
            2
        );

        // diff + --output artifact_summary (>5 changes) + output failure (same file as input).
        let diff_req = json!({
            "before": { "processDataSet": { "a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": 6, "same": true } },
            "after": { "processDataSet": { "a": 10, "b": 20, "c": 30, "d": 40, "e": 50, "f": 60, "same": true } }
        });
        let diff_file = dir.join("diff.json");
        fs::write(&diff_file, serde_json::to_string(&diff_req).unwrap()).unwrap();
        let diff_out = dir.join("diff-out.json");
        let dr = run_ds(
            &dir,
            &[
                "process",
                "diff",
                "--input",
                diff_file.to_str().unwrap(),
                "--output",
                diff_out.to_str().unwrap(),
                "--json",
            ],
            &[],
        );
        assert_eq!(dr.exit_code, 0);
        let dr_v: Value = serde_json::from_str(&dr.stdout).unwrap();
        assert_eq!(dr_v["data"]["changesCount"], json!(6));
        assert_eq!(
            dr_v["completeness"]["stdoutProjection"],
            json!("artifact_summary")
        );
        let dr_same = run_ds(
            &dir,
            &[
                "process",
                "diff",
                "--input",
                diff_file.to_str().unwrap(),
                "--output",
                diff_file.to_str().unwrap(),
                "--force",
                "--json",
            ],
            &[],
        );
        assert_eq!(dr_same.exit_code, 1);
        assert!(dr_same.stdout.contains("OUTPUT_UNAVAILABLE"));

        // patch: test, add, replace, remove on objects & arrays + every error branch.
        let base_doc = json!({ "processDataSet": { "name": "old", "arr": [1, 2], "drop": true } });
        let digest = content_digest(&base_doc);
        let patch_req = json!({
            "content": base_doc,
            "expectedDigest": digest,
            "operations": [
                { "op": "test", "path": "/processDataSet/name", "value": "old" },
                { "op": "replace", "path": "/processDataSet/name", "value": "new", "basis": "fix" },
                { "op": "add", "path": "/processDataSet/arr/-", "value": 3, "basis": "append" },
                { "op": "replace", "path": "/processDataSet/arr/0", "value": 10, "basis": "edit" },
                { "op": "remove", "path": "/processDataSet/arr/1", "basis": "del" },
                { "op": "remove", "path": "/processDataSet/drop", "basis": "clean" }
            ]
        });
        let patch_out = dir.join("patch-out.json");
        let patch_res = run_ds(
            &dir,
            &[
                "process",
                "patch",
                "--input",
                "-",
                "--output",
                patch_out.to_str().unwrap(),
                "--json",
            ],
            serde_json::to_string(&patch_req).unwrap().as_bytes(),
        );
        assert_eq!(patch_res.exit_code, 0);
        let patch_v: Value = serde_json::from_str(&patch_res.stdout).unwrap();
        assert!(patch_v["data"].get("contentDigest").is_some());
        let saved_patch: Value =
            serde_json::from_str(&fs::read_to_string(&patch_out).unwrap()).unwrap();
        assert_eq!(saved_patch["processDataSet"]["arr"], json!([10, 3]));
        let rm_wrap_req = json!({
            "content": base_doc,
            "expectedDigest": digest,
            "operations": [{ "op": "remove", "path": "/processDataSet", "basis": "drop" }]
        });
        assert_eq!(
            run_ds(
                &dir,
                &["process", "patch", "--input", "-", "--json"],
                serde_json::to_string(&rm_wrap_req).unwrap().as_bytes()
            )
            .exit_code,
            2
        );
        let stub = json!({ "processDataSet": { "t": [{ "@xml:lang": "en", "#text": "hi" }, { "@xml:lang": "de" }] } });
        let stub_dig = content_digest(&stub);
        assert!(patch_content(json!({"content": 1}).as_object().unwrap()).is_err());
        assert!(
            patch_content(
                json!({"content": base_doc, "expectedDigest": digest, "operations": [1]})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(extract_translations(json!({"content": 1}).as_object().unwrap()).is_err());
        assert!(
            extract_translations(
                json!({"content": base_doc, "sourceLanguage": "en"})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(apply_translations(json!({"content": 1}).as_object().unwrap()).is_err());
        for bad_tr_entry in [
            json!({"content": stub, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": stub_dig, "translations": [1]}),
            json!({"content": stub, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": stub_dig, "translations": [{"path": "/processDataSet/t", "sourceText": "hi"}]}),
            json!({"content": stub, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": stub_dig, "translations": [{"path": "/processDataSet/t", "sourceText": "hi", "text": "x"}]}),
        ] {
            assert!(apply_translations(bad_tr_entry.as_object().unwrap()).is_err());
        }

        // Patch error cases.
        for bad_req in [
            json!({ "content": base_doc, "expectedDigest": "bad", "operations": [] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "no-slash", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/~2", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/__proto__/x", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/missing/x", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/arr/bad/x", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/arr/9/x", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/name/sub/x", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/name/sub", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "move", "path": "/processDataSet/name", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "remove", "path": "/processDataSet/nope", "basis": "b" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "remove", "path": "/processDataSet/arr/9", "basis": "b" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "test", "path": "/processDataSet/name" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "test", "path": "/processDataSet/name", "value": "wrong" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "replace", "path": "/processDataSet/name", "value": "x" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "replace", "path": "/processDataSet/name", "basis": "b" }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/arr/01", "basis": "b", "value": 1 }] }),
            json!({ "content": base_doc, "expectedDigest": digest, "operations": [{ "op": "add", "path": "/processDataSet/arr/99", "basis": "b", "value": 1 }] }),
        ] {
            assert!(patch_content(bad_req.as_object().unwrap()).is_err());
        }
        let arr_parent_doc = json!({ "processDataSet": { "arr": [{ "x": 1 }] } });
        let arr_p_dig = content_digest(&arr_parent_doc);
        assert!(
            patch_content(
                json!({
                    "content": arr_parent_doc,
                    "expectedDigest": arr_p_dig,
                    "operations": [{ "op": "replace", "path": "/processDataSet/arr/0/x", "value": 2, "basis": "b" }]
                })
                .as_object()
                .unwrap()
            )
            .is_ok()
        );
        // Very large index parse failure (> usize::MAX).
        let huge_idx_req = json!({
            "content": base_doc,
            "expectedDigest": digest,
            "operations": [{ "op": "add", "path": "/processDataSet/arr/999999999999999999999999999999", "basis": "b", "value": 1 }]
        });
        assert_eq!(
            patch_content(huge_idx_req.as_object().unwrap())
                .unwrap_err()
                .code,
            "PATCH_INDEX_INVALID"
        );

        // Translations extract + apply (add new lang, replace existing lang, empty translations, stale/conflict/same-lang errors).
        let tr_doc = json!({
            "processDataSet": {
                "titles": [
                    { "@xml:lang": "en", "#text": "Steel" },
                    { "@xml:lang": "zh", "#text": "旧钢" }
                ],
                "list": [
                    { "notes": [{ "@xml:lang": "en", "#text": "Note" }] }
                ]
            }
        });
        let ext_res = run_ds(
            &dir,
            &[
                "process",
                "translations",
                "extract",
                "--input",
                "-",
                "--json",
            ],
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "zh" })
                .to_string()
                .as_bytes(),
        );
        assert_eq!(ext_res.exit_code, 0);
        let ext_v: Value = serde_json::from_str(&ext_res.stdout).unwrap();
        let src_dig = ext_v["data"]["sourceDigest"].as_str().unwrap();
        assert_eq!(ext_v["data"]["units"].as_array().unwrap().len(), 2);

        let app_res = run_ds(
            &dir,
            &["process", "translations", "apply", "--input", "-", "--json"],
            json!({
                "content": tr_doc,
                "sourceDigest": src_dig,
                "sourceLanguage": "en",
                "targetLanguage": "zh",
                "translations": [
                    { "path": "/processDataSet/titles", "sourceText": "Steel", "text": "钢材", "basis": "tr" },
                    { "path": "/processDataSet/list/0/notes", "sourceText": "Note", "text": "注释", "basis": "tr" }
                ]
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(app_res.exit_code, 0);
        let app_empty = run_ds(
            &dir,
            &["process", "translations", "apply", "--input", "-", "--json"],
            json!({
                "content": tr_doc,
                "sourceDigest": src_dig,
                "sourceLanguage": "en",
                "targetLanguage": "zh",
                "translations": []
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(app_empty.exit_code, 0);
        for bad_tr in [
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "en", "sourceDigest": src_dig, "translations": [] }),
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": "wrong", "translations": [] }),
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": src_dig, "translations": "nope" }),
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": src_dig, "translations": [{ "path": "/missing", "sourceText": "Steel", "text": "x", "basis": "b" }] }),
            json!({ "content": tr_doc, "sourceLanguage": "en", "targetLanguage": "zh", "sourceDigest": src_dig, "translations": [{ "path": "/processDataSet/titles", "sourceText": "Wrong", "text": "x", "basis": "b" }] }),
            json!({ "content": tr_doc, "sourceLanguage": "", "targetLanguage": "zh", "sourceDigest": src_dig, "translations": [] }),
        ] {
            assert!(apply_translations(bad_tr.as_object().unwrap()).is_err());
        }

        // Model graph: inline content (with valid edge + missing target finding -> partial), file ref, stdin abs/rel error, ambiguous, remote stub.
        let model_doc = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": "m-1" },
                    "technology": {
                        "processes": {
                            "processInstance": [
                                {
                                    "@dataSetInternalID": "0",
                                    "referenceToProcess": {
                                        "@refObjectId": "p-1",
                                        "@version": "01.00.000",
                                        "common:shortDescription": [{ "@xml:lang": "en", "#text": "P1" }]
                                    },
                                    "connections": {
                                        "outputExchange": [
                                            {
                                                "@flowUUID": "f-1",
                                                "downstreamProcess": [
                                                    { "@id": "1" },
                                                    { "@id": "99" },
                                                    {}
                                                ]
                                            }
                                        ]
                                    }
                                },
                                {
                                    "@dataSetInternalID": "1",
                                    "referenceToProcess": { "@refObjectId": "p-2", "@version": "01.00.000" }
                                }
                            ]
                        }
                    }
                }
            }
        });
        let g_partial = run_ds(
            &dir,
            &["model", "graph", "--input", "-", "--json"],
            json!({ "content": model_doc }).to_string().as_bytes(),
        );
        assert_eq!(g_partial.exit_code, 1);
        let gv: Value = serde_json::from_str(&g_partial.stdout).unwrap();
        assert_eq!(gv["status"], json!("partial"));
        assert_eq!(gv["data"]["counts"]["findings"], json!(1));

        let clean_model = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": "m-2" },
                    "technology": {
                        "processes": {
                            "processInstance": [{
                                "referenceToProcess": {},
                                "connections": { "outputExchange": { "downstreamProcess": { "@id": "node-1" } } }
                            }]
                        }
                    }
                }
            }
        });
        let m_file = dir.join("model.json");
        fs::write(&m_file, serde_json::to_string(&clean_model).unwrap()).unwrap();
        let g_req = dir.join("graph-req.json");
        fs::write(&g_req, json!({ "file": "model.json" }).to_string()).unwrap();
        let g_ok = run_ds(
            &dir,
            &[
                "model",
                "graph",
                "--input",
                g_req.to_str().unwrap(),
                "--json",
            ],
            &[],
        );
        assert_eq!(g_ok.exit_code, 0);
        // Stdin absolute file ok, relative rejected, missing/invalid file, ambiguous, remote stub.
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": m_file.to_str().unwrap() })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": "rel.json" }).to_string().as_bytes(),
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": "" }).to_string().as_bytes(),
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": dir.join("missing.json").to_str().unwrap() })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            2
        );
        let bad_m = dir.join("bad-m.json");
        fs::write(&bad_m, "{").unwrap();
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": bad_m.to_str().unwrap() })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({}).to_string().as_bytes(),
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "remote": { "id": "1", "version": "01.00.000" } })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            1
        );

        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "content": {} }).to_string().as_bytes(),
            )
            .exit_code,
            2
        );
        let non_model = dir.join("non-model.json");
        fs::write(&non_model, "{}").unwrap();
        assert_eq!(
            run_ds(
                &dir,
                &["model", "graph", "--input", "-", "--json"],
                json!({ "file": non_model.to_str().unwrap() })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            2
        );

        // Multilingual array without sourceLanguage + scalar values inside objects.
        let tr_miss = run_ds(
            &dir,
            &[
                "process",
                "translations",
                "extract",
                "--input",
                "-",
                "--json",
            ],
            json!({
                "content": {
                    "processDataSet": {
                        "count": 42,
                        "onlyFr": [{"@xml:lang": "fr", "#text": "Bonjour"}]
                    }
                },
                "sourceLanguage": "en",
                "targetLanguage": "zh"
            })
            .to_string()
            .as_bytes(),
        );
        assert_eq!(tr_miss.exit_code, 0);

        // Partial status (graph findings) with failing --output keeps status partial without flipping.
        let existing_out = dir.join("already-exists.json");
        fs::write(&existing_out, "{}").unwrap();
        let partial_model = json!({
            "content": {
                "lifeCycleModelDataSet": {
                    "lifeCycleModelInformation": {
                        "dataSetInformation": { "common:UUID": "00000000-0000-4000-8000-000000000099" },
                        "quantitativeReference": { "referenceToReferenceProcess": "1" },
                        "technology": {
                            "processes": {
                                "processInstance": [{
                                    "@dataSetInternalID": "1",
                                    "referenceToProcess": {
                                        "@refObjectId": "00000000-0000-4000-8000-000000000011",
                                        "@version": "01.00.000"
                                    },
                                    "connections": {
                                        "outputExchange": {
                                            "@flowUUID": "00000000-0000-4000-8000-000000000022",
                                            "downstreamProcess": {
                                                "@id": "999",
                                                "@flowUUID": "00000000-0000-4000-8000-000000000022"
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    },
                    "administrativeInformation": {
                        "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                    }
                }
            }
        });
        let g_partial = run_ds(
            &dir,
            &[
                "model",
                "graph",
                "--input",
                "-",
                "--output",
                existing_out.to_str().unwrap(),
                "--json",
            ],
            partial_model.to_string().as_bytes(),
        );
        assert_eq!(g_partial.exit_code, 1);

        // Action outside prepare / diff|patch|translations|graph writing --output (list-references).
        let lr_out = dir.join("lr-out.json");
        let lr_res = run_ds(
            &dir,
            &[
                "process",
                "list-references",
                "--input",
                "-",
                "--output",
                lr_out.to_str().unwrap(),
                "--json",
            ],
            json!({ "processDataSet": {} }).to_string().as_bytes(),
        );
        assert_eq!(lr_res.exit_code, 0);
        assert!(lr_out.exists());

        // Cover B4 Part 2 dataset dispatch arms, output projections, and reply templates.
        struct AnalysisStubRunner {
            response: Value,
        }
        impl crate::tidas_exec::TidasRunner for AnalysisStubRunner {
            fn run(
                &self,
                _exe: &str,
                _args: &[String],
                _cwd: &Path,
                _env: &BTreeMap<String, String>,
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                Err(AppError::cli("UNUSED", "unused", 1))
            }
            fn run_with_stdin(
                &self,
                _exe: &str,
                _args: &[String],
                _cwd: &Path,
                _env: &BTreeMap<String, String>,
                _stdin: &[u8],
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                Ok(crate::tidas_exec::TidasProcessOutput {
                    status: Some(0),
                    signal: None,
                    stdout: json!({
                        "schema_version": crate::tidas_exec::OPERATION_REPORT_SCHEMA,
                        "command": "validate",
                        "status": "succeeded",
                        "exit_class": "success",
                        "completeness": "complete",
                        "invocation": {
                            "schema_version": crate::tidas_exec::INVOCATION_CONTEXT_SCHEMA,
                            "input_policy": "explicit-path-or-dash",
                            "report_destination": "stdout",
                            "diagnostic_destination": "stderr"
                        },
                        "summary": { "analysis": self.response },
                        "diagnostics": [],
                        "artifacts": [],
                        "next_actions": []
                    })
                    .to_string(),
                    stderr: String::new(),
                })
            }
        }
        let run_with_tidas = |args: &[&str], stdin_bytes: &[u8], resp: Value| -> CliResult {
            let env = BTreeMap::new();
            let mut cursor = std::io::Cursor::new(stdin_bytes);
            let mrunner = SystemModelEngineRunner;
            let trunner = AnalysisStubRunner { response: resp };
            assert!(
                crate::tidas_exec::TidasRunner::run(&trunner, "tidas", &[], &dir, &env).is_err()
            );
            let http_transport = crate::supabase_http::UreqTransport;
            let mut ctx = DatasetCommandContext {
                cwd: &dir,
                env: &env,
                offline: false,
                is_windows: false,
                package_root: Some(&dir),
                stdin: &mut cursor,
                model_runner: &mrunner,
                tidas_runner: &trunner,
                http_transport: &http_transport,
            };
            run_dataset_command(&s(args), &mut ctx)
        };

        // 1. contract + error
        assert_eq!(
            run_with_tidas(
                &["contact", "contract", "--include", "schema", "--json"],
                &[],
                json!({
                    "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                    "operation": "contract_pack",
                    "result": { "category": "contacts", "schemaText": "{}", "methodologyText": null }
                }),
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_ds(
                &dir,
                &["contact", "contract", "--include", "bad", "--json"],
                &[]
            )
            .exit_code,
            2
        );

        // 2. validate (failed -> truncated nextAction & exit 1; passed -> exit 0 + --output)
        let val_issues = json!([
            {"code":"e","path":["a"],"message":"m1"},
            {"code":"e","path":["b"],"message":"m2"},
            {"code":"e","path":["c"],"message":"m3"},
            {"code":"e","path":["d"],"message":"m4"},
            {"code":"e","path":["e"],"message":"m5"},
            {"code":"e","path":["f"],"message":"m6"}
        ]);
        let v_fail = run_with_tidas(
            &[
                "contact", "validate", "--input", "-", "--checks", "schema", "--json",
            ],
            br#"{"contactDataSet":{}}"#,
            json!({
                "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                "operation": "validate_document_bundle",
                "results": [{ "schema": { "ok": false, "issues": val_issues } }]
            }),
        );
        assert_eq!(v_fail.exit_code, 1);
        assert!(
            v_fail
                .stdout
                .contains("Use --output to save the complete validation findings.")
        );
        let v_out = dir.join("val-out.json");
        let v_ok = run_with_tidas(
            &[
                "contact",
                "validate",
                "--input",
                "-",
                "--checks",
                "schema",
                "--output",
                v_out.to_str().unwrap(),
                "--json",
            ],
            br#"{"contactDataSet":{}}"#,
            json!({
                "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                "operation": "validate_document_bundle",
                "results": [{ "schema": { "ok": true, "issues": [] } }]
            }),
        );
        assert_eq!(v_ok.exit_code, 0);
        assert_eq!(
            run_ds(&dir, &["contact", "validate", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["contact", "validate", "--input", "missing.json", "--json"],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["contact", "validate", "--input", "-", "--json"],
                b"{}"
            )
            .exit_code,
            2
        );

        // 3. admit (valid + error)
        let admit_in = dir.join("admit-one.json");
        fs::write(&admit_in, r#"{"flowDataSet":{}}"#).unwrap();
        let admit_out = dir.join("admit-out.json");
        let a_res = run_with_tidas(
            &[
                "process",
                "admit",
                "--input",
                admit_in.to_str().unwrap(),
                "--output",
                admit_out.to_str().unwrap(),
                "--json",
            ],
            &[],
            json!({
                "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                "operation": "validate_document_bundle",
                "results": []
            }),
        );
        assert_eq!(a_res.exit_code, 1);
        assert!(admit_out.exists());
        assert_eq!(
            run_ds(&dir, &["process", "admit", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["process", "admit", "--input", "missing.json", "--json"],
                &[]
            )
            .exit_code,
            2
        );

        // 4. triage + --output + errors
        let triage_out = dir.join("triage-out.json");
        let triage_req = json!({
            "normalized": {
                "subject": { "kind": "flow", "id": "11111111-1111-4111-8111-111111111111", "version": "01.00.000" },
                "flow": {
                    "subject": { "kind": "flow", "id": "11111111-1111-4111-8111-111111111111", "version": "01.00.000" },
                    "type": "Product",
                    "unit": "kg"
                }
            }
        });
        let tr_res = run_with_tidas(
            &[
                "flow",
                "triage",
                "--input",
                "-",
                "--output",
                triage_out.to_str().unwrap(),
                "--json",
            ],
            triage_req.to_string().as_bytes(),
            json!({
                "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                "operation": "inventory_triage",
                "mode": "normalized",
                "result": {
                    "contract": "inventory_triage.v1",
                    "subject": { "kind": "flow", "id": "11111111-1111-4111-8111-111111111111", "version": "01.00.000" },
                    "state": "pass",
                    "findings": []
                }
            }),
        );
        assert_eq!(tr_res.exit_code, 0);
        assert!(tr_res.stdout.contains("\"triage_summary\""));
        assert_eq!(
            run_ds(&dir, &["flow", "triage", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["flow", "triage", "--input", "missing.json", "--json"],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(&dir, &["flow", "triage", "--input", "-", "--json"], b"{}").exit_code,
            2
        );

        // 5. compare + identity-preflight + identity-verdict + check-elementary-directions + --output
        let src_a = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": "11111111-1111-4111-8111-111111111111",
                        "common:shortName": [{ "@xml:lang": "en", "#text": "ISO 14040" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let cmp_out = dir.join("cmp-out.json");
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "source",
                    "compare",
                    "--input",
                    "-",
                    "--output",
                    cmp_out.to_str().unwrap(),
                    "--json",
                ],
                json!({ "proposed": src_a, "candidates": [src_a] })
                    .to_string()
                    .as_bytes(),
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_ds(&dir, &["source", "compare", "--json"], &[]).exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["source", "compare", "--input", "missing.json", "--json"],
                &[]
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["source", "compare", "--input", "-", "--json"],
                b"{}"
            )
            .exit_code,
            2
        );

        let flow_target = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": "11111111-1111-4111-8111-111111111111",
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let flow_cand = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": {
                        "common:UUID": "22222222-2222-4222-8222-222222222222",
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let pf_out = dir.join("pf-out.json");
        let pf_req = json!({
            "target": flow_target,
            "expectedActor": "11111111-1111-4111-8111-111111111111",
            "expectedEnvironment": "https://lca.tiangong.earth",
            "candidates": [{
                "id": "22222222-2222-4222-8222-222222222222",
                "version": "01.00.000",
                "stateCode": 100,
                "summary": "s",
                "content": flow_cand
            }],
            "searchCoverage": {
                "scope": "combined",
                "queries": ["steel"],
                "returned": 1,
                "total": 1,
                "truncated": false,
                "candidateBudget": 10,
                "sufficientForAdmission": true,
                "unsearchedNote": "note"
            },
            "freshnessWindowSeconds": 3600
        });
        let pf_res = run_ds(
            &dir,
            &[
                "flow",
                "identity-preflight",
                "--input",
                "-",
                "--output",
                pf_out.to_str().unwrap(),
                "--json",
            ],
            pf_req.to_string().as_bytes(),
        );
        assert_eq!(pf_res.exit_code, 0);
        let saved_pf: Value = serde_json::from_str(&fs::read_to_string(&pf_out).unwrap()).unwrap();
        let vd_out = dir.join("vd-out.json");
        let vd_req = json!({
            "preflight": saved_pf,
            "decision": "distinct",
            "reviewer": {
                "kind": "human",
                "reviewerId": "rev-1",
                "reviewedAt": saved_pf["issuedAt"]
            },
            "candidateDispositions": [{
                "id": "22222222-2222-4222-8222-222222222222",
                "version": "01.00.000",
                "disposition": "distinct",
                "reason": "different"
            }],
            "partialSearchAcknowledgment": "bounded"
        });
        let vd_res = run_ds(
            &dir,
            &[
                "flow",
                "identity-verdict",
                "--input",
                "-",
                "--output",
                vd_out.to_str().unwrap(),
                "--json",
            ],
            vd_req.to_string().as_bytes(),
        );
        assert_eq!(vd_res.exit_code, 0);
        assert_eq!(
            run_ds(
                &dir,
                &["flow", "identity-preflight", "--input", "-", "--json"],
                b"{}"
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds(
                &dir,
                &["flow", "identity-verdict", "--input", "-", "--json"],
                b"{}"
            )
            .exit_code,
            2
        );

        let ed_out = dir.join("ed-out.json");
        let ed_req = json!({
            "candidates": [{
                "processDataSet": {
                    "processInformation": {
                        "dataSetInformation": { "common:UUID": "55555555-5555-4555-8555-555555555555" },
                        "quantitativeReference": { "@type": "Reference flow(s)", "referenceToReferenceFlow": "0" }
                    },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                    "exchanges": {
                        "exchange": [{
                            "@dataSetInternalID": "0",
                            "exchangeDirection": "Output",
                            "meanAmount": "1",
                            "referenceToFlowDataSet": {
                                "@type": "flow data set",
                                "@refObjectId": "11111111-1111-4111-8111-111111111111",
                                "@version": "01.00.000"
                            }
                        }]
                    }
                }
            }],
            "flowDocuments": [flow_target],
            "scope": {
                "scopeKind": "public_release",
                "projectRef": "p",
                "manifestId": "m",
                "scanComplete": true,
                "entries": []
            }
        });
        let ed_res = run_ds(
            &dir,
            &[
                "process",
                "check-elementary-directions",
                "--input",
                "-",
                "--output",
                ed_out.to_str().unwrap(),
                "--json",
            ],
            ed_req.to_string().as_bytes(),
        );
        assert_eq!(ed_res.exit_code, 1);
        assert!(ed_res.stdout.contains("\"elementary_direction_summary\""));
        assert_eq!(
            run_ds(
                &dir,
                &[
                    "process",
                    "check-elementary-directions",
                    "--input",
                    "-",
                    "--json"
                ],
                b"{}",
            )
            .exit_code,
            2
        );

        // Remote B5 dataset dispatch coverage through run_dataset_command:
        // model graph remote, get/list/versions/search/list-references/results/get-result/statistics/
        // download-attachments, --output projections, >5 statistics groups, and read/lookup errors.
        struct RemoteHttp(
            std::cell::RefCell<Vec<Result<crate::supabase_http::RawHttpResponse, AppError>>>,
        );
        impl crate::supabase_http::HttpTransport for RemoteHttp {
            fn request_raw(
                &self,
                _m: &str,
                _u: &str,
                _h: &[(String, String)],
                _b: Option<&[u8]>,
                _o: crate::supabase_http::HttpRequestOptions,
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
        let auth_ok = || {
            ok_json(json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "role": "authenticated",
                "email": "alice@example.com"
            }))
        };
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
        let run_ds_remote =
            |args: &[&str], stdin_bytes: &[u8], http: &dyn crate::supabase_http::HttpTransport| {
                let mut cur = std::io::Cursor::new(stdin_bytes);
                let mut ctx = DatasetCommandContext {
                    cwd: &dir,
                    env: &remote_env,
                    offline: false,
                    is_windows: false,
                    package_root: None,
                    stdin: &mut cur,
                    tidas_runner: &crate::tidas_exec::SystemTidasRunner,
                    model_runner: &SystemModelEngineRunner,
                    http_transport: http,
                };
                run_dataset_command(&s(args), &mut ctx)
            };

        let mid = "11111111-1111-4111-8111-111111111111";
        let pid = "22222222-2222-4222-8222-222222222222";
        let sid = "33333333-3333-4333-8333-333333333333";
        let remote_model = json!({
            "lifeCycleModelDataSet": {
                "lifeCycleModelInformation": {
                    "dataSetInformation": { "common:UUID": mid },
                    "technology": { "processes": { "processInstance": [] } }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let remote_proc = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": {
                        "common:UUID": pid,
                        "name": { "baseName": [{ "@xml:lang": "en", "#text": "Steel" }] }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let remote_src = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": sid,
                        "referenceToDigitalFile": { "@uri": "../external_docs/doc.pdf" }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let empty_http = RemoteHttp(std::cell::RefCell::new(vec![]));
        // model graph remote validation errors + not found + success.
        for bad_graph in [
            json!({ "remote": 1 }),
            json!({ "remote": { "id": mid, "version": " " } }),
            json!({ "remote": { "id": mid, "version": "latest" } }),
            json!({ "remote": { "id": " ", "version": "01.00.000" } }),
        ] {
            assert_eq!(
                run_ds_remote(
                    &["model", "graph", "--input", "-", "--json"],
                    bad_graph.to_string().as_bytes(),
                    &empty_http,
                )
                .exit_code,
                2
            );
        }
        let graph_http = RemoteHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            ok_json(json!([])),
            auth_ok(),
            ok_json(json!([{ "id": mid, "version": "01.00.000", "json": remote_model }])),
        ]));
        assert_eq!(
            run_ds_remote(
                &["model", "graph", "--input", "-", "--json"],
                json!({ "remote": { "id": mid, "version": "01.00.000" } })
                    .to_string()
                    .as_bytes(),
                &graph_http,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_ds_remote(
                &["model", "graph", "--input", "-", "--json"],
                json!({ "remote": { "id": mid, "version": "01.00.000" } })
                    .to_string()
                    .as_bytes(),
                &graph_http,
            )
            .exit_code,
            0
        );

        // get (--output strips content), list (timeout with --owner), versions (timeout),
        // get (timeout), search (>1 candidate decision-required), list-references remote (not found + ok).
        let get_out = dir.join("remote-get.json");
        let disc_http = RemoteHttp(std::cell::RefCell::new(vec![
            // get + --output
            auth_ok(),
            ok_json(json!([{
                "id": pid, "version": "01.00.000", "state_code": 100, "json": remote_proc
            }])),
            // list timeout with --owner
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 504,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            // versions timeout
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 504,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            // get timeout
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 408,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            // list timeout without --owner
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 504,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            // get non-timeout 500 error
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"PGRST116"}"#.as_bytes().to_vec(),
            }),
            // search >1 candidate -> decision-required
            auth_ok(),
            ok_json(json!({
                "data": [
                    { "id": pid, "version": "01.00.000", "name": "Steel A" },
                    { "id": mid, "version": "01.00.000", "name": "Steel B" }
                ]
            })),
            // list-references remote not found -> failed
            auth_ok(),
            ok_json(json!([])),
            // list-references remote ok
            auth_ok(),
            ok_json(json!([{ "id": pid, "version": "01.00.000", "json": remote_proc }])),
        ]));
        let get_r = run_ds_remote(
            &[
                "process",
                "get",
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--output",
                get_out.to_str().unwrap(),
                "--json",
            ],
            &[],
            &disc_http,
        );
        assert_eq!(get_r.exit_code, 0, "{}", get_r.stdout);
        let list_to = run_ds_remote(
            &["process", "list", "--owner", mid, "--json"],
            &[],
            &disc_http,
        );
        assert_eq!(list_to.exit_code, 1);
        assert!(list_to.stdout.contains("Narrow the list query"));
        let ver_to = run_ds_remote(
            &["process", "versions", "--id", pid, "--json"],
            &[],
            &disc_http,
        );
        assert_eq!(ver_to.exit_code, 1);
        assert!(ver_to.stdout.contains("smaller --limit"));
        let get_to = run_ds_remote(
            &[
                "process",
                "get",
                "--id",
                pid,
                "--version",
                "01.00.000",
                "--json",
            ],
            &[],
            &disc_http,
        );
        assert_eq!(get_to.exit_code, 1);
        assert!(get_to.stdout.contains("verify remote service health"));
        assert_eq!(
            run_ds_remote(&["process", "list", "--json"], &[], &disc_http).exit_code,
            1
        );
        assert_eq!(
            run_ds_remote(
                &[
                    "process",
                    "get",
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--json"
                ],
                &[],
                &disc_http,
            )
            .exit_code,
            1
        );
        // Remote action error propagation for download-attachments, search, results, statistics.
        for bad_remote in [
            vec!["source", "download-attachments", "--json"],
            vec!["process", "search", "--json"],
            vec!["process", "results", "--json"],
            vec!["process", "statistics", "--scope", "bad", "--json"],
        ] {
            assert_eq!(run_ds_remote(&bad_remote, &[], &empty_http).exit_code, 2);
        }
        let srch_r = run_ds_remote(
            &["process", "search", "--query", "steel", "--json"],
            &[],
            &disc_http,
        );
        assert_eq!(srch_r.exit_code, 0, "{}", srch_r.stdout);
        assert_eq!(
            run_ds_remote(
                &[
                    "process",
                    "list-references",
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--json"
                ],
                &[],
                &disc_http,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_ds_remote(
                &[
                    "process",
                    "list-references",
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--json"
                ],
                &[],
                &disc_http,
            )
            .exit_code,
            0
        );

        // process results + get-result (--output projection for overview/lcia/lci) + statistics (>5 groups) + source download-attachments.
        let gr_out1 = dir.join("gr-overview.json");
        let gr_out2 = dir.join("gr-lcia.json");
        let gr_out3 = dir.join("gr-lci.json");
        let stats_rows: Vec<Value> = (0..7)
            .map(|i| {
                json!({
                    "id": format!("00000000-0000-4000-8000-00000000000{i}"),
                    "version": "01.00.000",
                    "state_code": 100,
                    "user_id": mid,
                    "modified_at": Value::Null,
                    "json": {
                        "processDataSet": {
                            "processInformation": {
                                "dataSetInformation": {
                                    "name": { "baseName": [{ "@xml:lang": "en", "#text": format!("P{i}") }] },
                                    "classificationInformation": {
                                        "common:classification": {
                                            "common:class": [{ "@level": "0", "@classId": format!("c{i}"), "#text": format!("Cat{i}") }]
                                        }
                                    }
                                }
                            }
                        }
                    }
                })
            })
            .collect();
        let rid = "55555555-5555-4555-8555-555555555555";
        let pub_id = "66666666-6666-4666-8666-666666666666";
        let rev_id = "77777777-7777-4777-8777-777777777777";
        let qref = json!({
            "flowId": pid,
            "flowVersion": "01.00.000",
            "direction": "Output",
            "value": 1.0,
            "amountField": "resultingAmount",
            "unit": {
                "flowPropertyId": pid,
                "flowPropertyVersion": "01.00.000",
                "unitGroupId": pid,
                "unitGroupVersion": "01.00.000",
                "internalId": "0",
                "name": "kg"
            }
        });
        let direct_row = json!({
            "uuid": rid, "version": "01.00.000", "relationKind": "direct",
            "lciAvailable": true, "lciaAvailable": true,
            "quantitativeReference": qref
        });
        let pub_obj = json!({ "publicationId": pub_id });
        let env_wrap = |d: Value| {
            ok_json(json!({
                "ok": true,
                "data": {
                    "schemaVersion": "result.query.response.v2",
                    "publicationId": pub_id,
                    "runtimeRevision": rev_id,
                    "result": { "uuid": rid, "version": "01.00.000" },
                    "data": d
                }
            }))
        };
        let list_wrap = || {
            ok_json(json!({
                "ok": true,
                "data": { "publication": pub_obj, "results": [direct_row], "nextResultKey": null }
            }))
        };
        let dl_dir = dir.join("dl-attach");
        let extra_http = RemoteHttp(std::cell::RefCell::new(vec![
            // results
            auth_ok(),
            list_wrap(),
            // get-result overview + --output
            auth_ok(),
            list_wrap(),
            env_wrap(json!({"result": direct_row, "lciAvailable": true, "lciaAvailable": true})),
            // get-result lcia + --output
            auth_ok(),
            list_wrap(),
            env_wrap(
                json!({"result": direct_row, "impacts": [{"amount": 2.5, "method": {"id": pid, "version": "01.00.000", "unit": "kg CO2 eq"}}]}),
            ),
            // get-result lci + --output
            auth_ok(),
            list_wrap(),
            env_wrap(
                json!({"result": direct_row, "nonzeroCount": 1, "items": [{"key": qref, "amount": 1.0}], "nextCursor": null}),
            ),
            // statistics with >5 groups -> artifact_summary + truncated
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([
                    ("content-type".to_string(), "application/json".to_string()),
                    ("content-range".to_string(), "0-6/7".to_string()),
                ]),
                body: serde_json::to_vec(&Value::Array(stats_rows)).unwrap(),
            }),
            // source download-attachments
            auth_ok(),
            ok_json(json!([{ "id": sid, "version": "01.00.000", "json": remote_src }])),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/pdf".to_string(),
                )]),
                body: b"%PDF-1.4".to_vec(),
            }),
        ]));
        assert_eq!(
            run_ds_remote(
                &[
                    "process",
                    "results",
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--json"
                ],
                &[],
                &extra_http,
            )
            .exit_code,
            0
        );
        for (kind, outp) in [
            ("overview", gr_out1.to_str().unwrap()),
            ("lcia", gr_out2.to_str().unwrap()),
            ("lci", gr_out3.to_str().unwrap()),
        ] {
            let r = run_ds_remote(
                &[
                    "process",
                    "get-result",
                    "--id",
                    pid,
                    "--version",
                    "01.00.000",
                    "--result-id",
                    rid,
                    "--kind",
                    kind,
                    "--output",
                    outp,
                    "--json",
                ],
                &[],
                &extra_http,
            );
            assert_eq!(r.exit_code, 0, "kind={kind} out={}", r.stdout);
        }
        let st_r = run_ds_remote(
            &[
                "process",
                "statistics",
                "--group-by",
                "classification",
                "--json",
            ],
            &[],
            &extra_http,
        );
        assert_eq!(st_r.exit_code, 0, "{}", st_r.stdout);
        assert!(st_r.stdout.contains("\"groupsCount\":7"));
        let dl_r = run_ds_remote(
            &[
                "source",
                "download-attachments",
                "--id",
                sid,
                "--version",
                "01.00.000",
                "--output",
                dl_dir.to_str().unwrap(),
                "--json",
            ],
            &[],
            &extra_http,
        );
        assert_eq!(dl_r.exit_code, 0, "{}", dl_r.stdout);

        // PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED disclosure in run_dataset_command error handler.
        let proc_with_flow = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": pid },
                    "quantitativeReference": { "@type": "Reference flow(s)", "referenceToReferenceFlow": "0" }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "exchanges": {
                    "exchange": [{
                        "@dataSetInternalID": "0",
                        "exchangeDirection": "Output",
                        "meanAmount": "1",
                        "referenceToFlowDataSet": {
                            "@type": "flow data set",
                            "@refObjectId": "44444444-4444-4444-8444-444444444444",
                            "@version": "01.00.000"
                        }
                    }]
                }
            }
        });
        struct FailFlowRunner;
        impl crate::tidas_exec::TidasRunner for FailFlowRunner {
            fn run(
                &self,
                _e: &str,
                _a: &[String],
                _c: &Path,
                _env: &BTreeMap<String, String>,
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                Err(AppError::cli("UNUSED", "unused", 1))
            }
            fn run_with_stdin(
                &self,
                _e: &str,
                _a: &[String],
                _c: &Path,
                _env: &BTreeMap<String, String>,
                _stdin: &[u8],
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                Ok(crate::tidas_exec::TidasProcessOutput {
                    status: Some(0),
                    signal: None,
                    stdout: json!({
                        "schema_version": crate::tidas_exec::OPERATION_REPORT_SCHEMA,
                        "command": "validate",
                        "status": "succeeded",
                        "exit_class": "success",
                        "completeness": "complete",
                        "invocation": {
                            "schema_version": crate::tidas_exec::INVOCATION_CONTEXT_SCHEMA,
                            "input_policy": "explicit-path-or-dash",
                            "report_destination": "stdout",
                            "diagnostic_destination": "stderr"
                        },
                        "summary": {
                            "analysis": {
                                "protocol": crate::tidas_exec::DOCUMENT_ANALYSIS_PROTOCOL,
                                "operation": "process_flow_references",
                                "result": {
                                    "status": "unresolved",
                                    "issues": [{
                                        "code": "flow_reference_unresolved",
                                        "severity": "warning",
                                        "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                                        "params": { "uuid": "44444444-4444-4444-8444-444444444444", "version": "01.00.000" },
                                        "message": "unresolved"
                                    }],
                                    "coverage": [{
                                        "status": "unresolved",
                                        "uuid": "44444444-4444-4444-8444-444444444444",
                                        "version": "01.00.000",
                                        "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet"
                                    }]
                                }
                            }
                        },
                        "diagnostics": [],
                        "artifacts": [],
                        "next_actions": []
                    })
                    .to_string(),
                    stderr: String::new(),
                })
            }
        }
        let fail_flow_http = RemoteHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: r#"{"code":"57014"}"#.as_bytes().to_vec(),
            }),
        ]));
        let mut fake_env = remote_env.clone();
        let fake_tidas = dir.join("fake-tidas");
        fs::write(&fake_tidas, "").unwrap();
        fake_env.insert(
            "TIDAS_BIN".to_string(),
            fake_tidas.to_string_lossy().into_owned(),
        );
        let proc_bytes = proc_with_flow.to_string();
        let mut cur_val = std::io::Cursor::new(proc_bytes.as_bytes());
        let mut ctx_val = DatasetCommandContext {
            cwd: &dir,
            env: &fake_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut cur_val,
            tidas_runner: &FailFlowRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &fail_flow_http,
        };
        let fn_fail_res = run_dataset_command(
            &s(&[
                "process",
                "validate",
                "--checks",
                "references",
                "--input",
                "-",
                "--json",
            ]),
            &mut ctx_val,
        );
        assert_eq!(fn_fail_res.exit_code, 1);
        assert!(
            crate::tidas_exec::TidasRunner::run(&FailFlowRunner, "", &[], &dir, &fake_env).is_err()
        );
        assert!(
            fn_fail_res
                .stdout
                .contains("PROCESS_FLOW_NAME_EVIDENCE_LOOKUP_FAILED"),
            "fn_fail_res={}",
            fn_fail_res.stdout
        );

        // Cover dataset_local write wiring (`create` dry-run/live/unknown, `upload-attachments`,
        // and `PROCESS_FLOW_NAME_ADMISSION_BLOCKED` catch formatting).
        struct WriteOkRunner;
        impl crate::tidas_exec::TidasRunner for WriteOkRunner {
            fn run(
                &self,
                _bin: &str,
                _args: &[String],
                _cwd: &Path,
                _env: &BTreeMap<String, String>,
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                Err(AppError::cli("UNUSED", "unused", 1))
            }
            fn run_with_stdin(
                &self,
                _bin: &str,
                _args: &[String],
                _cwd: &Path,
                _env: &BTreeMap<String, String>,
                stdin: &[u8],
            ) -> Result<crate::tidas_exec::TidasProcessOutput, AppError> {
                let req: Value = serde_json::from_slice(stdin).unwrap();
                let op = req["operation"].as_str().unwrap_or("");
                let analysis = if op == "process_flow_references" {
                    json!({
                        "protocol": "document-analysis.v1",
                        "operation": "process_flow_references",
                        "result": {
                            "complete": false,
                            "coverage": [],
                            "validationIssues": [{
                                "code": "flow_reference_name_mismatch",
                                "severity": "error",
                                "path": "processDataSet.exchanges.exchange.0.referenceToFlowDataSet",
                                "message": "Mismatch"
                            }]
                        }
                    })
                } else {
                    json!({
                        "protocol": "document-analysis.v1",
                        "operation": "validate_document_bundle",
                        "results": [{ "schema": { "ok": true, "issues": [] } }]
                    })
                };
                Ok(crate::tidas_exec::TidasProcessOutput {
                    status: Some(0),
                    signal: None,
                    stdout: json!({
                        "schema_version": "tidas.operation-report.v1",
                        "command": "validate",
                        "status": "succeeded",
                        "exit_class": "success",
                        "completeness": "complete",
                        "invocation": {
                            "schema_version": "tidas.invocation-context.v1",
                            "input_policy": "explicit-path-or-dash",
                            "report_destination": "stdout",
                            "diagnostic_destination": "stderr"
                        },
                        "summary": { "analysis": analysis },
                        "diagnostics": [],
                        "artifacts": [],
                        "next_actions": []
                    })
                    .to_string(),
                    stderr: String::new(),
                })
            }
        }
        let cid = "11111111-1111-4111-8111-111111111111";
        let contact_doc = json!({
            "contactDataSet": {
                "contactInformation": {
                    "dataSetInformation": {
                        "common:UUID": cid,
                        "common:shortName": [{ "@xml:lang": "en", "#text": "C" }],
                        "common:name": [{ "@xml:lang": "en", "#text": "Contact C" }]
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let write_env = {
            let mut e = fake_env.clone();
            e.insert("HOME".to_string(), dir.to_string_lossy().into_owned());
            e.insert(
                "USERPROFILE".to_string(),
                dir.to_string_lossy().into_owned(),
            );
            e
        };
        let create_req = json!({
            "id": cid,
            "version": "01.00.000",
            "content": contact_doc,
            "requestId": "req-dl-1",
            "expectedActor": "11111111-1111-4111-8111-111111111111",
            "expectedEnvironment": "http://127.0.0.1:54321"
        })
        .to_string();
        let ok_json_r = |v: Value| {
            Ok(crate::supabase_http::RawHttpResponse {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_string(),
                    "application/json".to_string(),
                )]),
                body: v.to_string().into_bytes(),
            })
        };
        // 1. Dry-run preview-result
        let dry_http = RemoteHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            auth_ok(),
            auth_ok(),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
        ]));
        let mut c1 = std::io::Cursor::new(create_req.as_bytes());
        let mut ctx1 = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c1,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &dry_http,
        };
        let r1 = run_dataset_command(
            &s(&["contact", "create", "--input", "-", "--dry-run", "--json"]),
            &mut ctx1,
        );
        assert_eq!(r1.exit_code, 0, "r1={}", r1.stdout);
        // 2. Live create -> operation-completed
        let live_http = RemoteHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            auth_ok(),
            auth_ok(),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
            auth_ok(),
            ok_json_r(json!({"ok": true, "id": cid, "version": "01.00.000"})),
            ok_json_r(json!([{
                "id": cid, "version": "01.00.000",
                "user_id": "11111111-1111-4111-8111-111111111111",
                "state_code": 0, "json": contact_doc
            }])),
        ]));
        let mut c2 = std::io::Cursor::new(create_req.as_bytes());
        let mut ctx2 = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c2,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &live_http,
        };
        assert_eq!(
            run_dataset_command(
                &s(&["contact", "create", "--input", "-", "--json"]),
                &mut ctx2
            )
            .exit_code,
            0
        );
        // 3. Unknown outcome -> outcome-unknown
        let unk_req = json!({
            "id": cid,
            "version": "02.00.000",
            "content": {
                "contactDataSet": {
                    "contactInformation": {
                        "dataSetInformation": {
                            "common:UUID": cid,
                            "common:shortName": [{ "@xml:lang": "en", "#text": "C2" }],
                            "common:name": [{ "@xml:lang": "en", "#text": "Contact C2" }]
                        }
                    },
                    "administrativeInformation": {
                        "publicationAndOwnership": { "common:dataSetVersion": "02.00.000" }
                    }
                }
            },
            "requestId": "req-dl-unk",
            "expectedActor": "11111111-1111-4111-8111-111111111111",
            "expectedEnvironment": "http://127.0.0.1:54321"
        })
        .to_string();
        let unk_http = RemoteHttp(std::cell::RefCell::new(vec![
            auth_ok(),
            auth_ok(),
            auth_ok(),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
            ok_json_r(json!([])),
            auth_ok(),
            Ok(crate::supabase_http::RawHttpResponse {
                status: 500,
                headers: BTreeMap::new(),
                body: b"boom".to_vec(),
            }),
            ok_json_r(json!([])),
        ]));
        let mut c3 = std::io::Cursor::new(unk_req.as_bytes());
        let mut ctx3 = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c3,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &unk_http,
        };
        assert_eq!(
            run_dataset_command(
                &s(&["contact", "create", "--input", "-", "--json"]),
                &mut ctx3
            )
            .exit_code,
            1
        );
        // 4. source upload-attachments --dry-run
        let att_f = dir.join("doc.pdf");
        fs::write(&att_f, b"pdf").unwrap();
        let att_sha = crate::envelope::sha256_hex(b"pdf");
        let up_req_file = dir.join("up-req.json");
        fs::write(
            &up_req_file,
            json!({
                "content": {
                    "sourceDataSet": {
                        "sourceInformation": {
                            "dataSetInformation": {
                                "common:UUID": cid,
                                "referenceToDigitalFile": { "@uri": "doc.pdf" }
                            }
                        },
                        "administrativeInformation": {
                            "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                        }
                    }
                },
                "bucket": "external_docs",
                "attachments": [{ "name": "doc.pdf", "path": "doc.pdf", "size": 3, "sha256": att_sha }]
            })
            .to_string(),
        )
        .unwrap();
        let empty_http = RemoteHttp(std::cell::RefCell::new(vec![]));
        let mut c4 = std::io::Cursor::new(&[][..]);
        let mut ctx4 = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c4,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &empty_http,
        };
        assert_eq!(
            run_dataset_command(
                &s(&[
                    "source",
                    "upload-attachments",
                    "--input",
                    up_req_file.to_str().unwrap(),
                    "--dry-run",
                    "--json"
                ]),
                &mut ctx4
            )
            .exit_code,
            0
        );
        // 5. PROCESS_FLOW_NAME_ADMISSION_BLOCKED catch path in dataset_local
        let proc_bad_fn = json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": cid }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        });
        let proc_bad_req = json!({
            "id": cid,
            "version": "01.00.000",
            "content": proc_bad_fn,
            "requestId": "req-dl-pfn",
            "expectedActor": "11111111-1111-4111-8111-111111111111",
            "expectedEnvironment": "http://127.0.0.1:54321"
        })
        .to_string();
        let pfn_http = RemoteHttp(std::cell::RefCell::new(vec![auth_ok(), auth_ok()]));
        let mut c5 = std::io::Cursor::new(proc_bad_req.as_bytes());
        let mut ctx5 = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c5,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &pfn_http,
        };
        let pfn_res = run_dataset_command(
            &s(&["process", "create", "--input", "-", "--dry-run", "--json"]),
            &mut ctx5,
        );
        assert_eq!(pfn_res.exit_code, 1);
        assert!(
            pfn_res
                .stdout
                .contains("PROCESS_FLOW_NAME_ADMISSION_BLOCKED")
        );
        // Cover missing/bad --input on create & upload-attachments, invalid upload-attachments error,
        // and now_fn via flow create with identityPreflight.
        for bad_args in [
            vec!["contact", "create", "--json"],
            vec!["contact", "create", "--input", "missing.json", "--json"],
            vec!["source", "upload-attachments", "--json"],
            vec![
                "source",
                "upload-attachments",
                "--input",
                "missing.json",
                "--json",
            ],
        ] {
            let mut c = std::io::Cursor::new(&[][..]);
            let mut ctx = DatasetCommandContext {
                cwd: &dir,
                env: &write_env,
                offline: false,
                is_windows: false,
                package_root: None,
                stdin: &mut c,
                tidas_runner: &WriteOkRunner,
                model_runner: &SystemModelEngineRunner,
                http_transport: &empty_http,
            };
            assert_eq!(run_dataset_command(&s(&bad_args), &mut ctx).exit_code, 2);
        }
        let mut c_up_bad = std::io::Cursor::new(br#"{"content":{"sourceDataSet":{}}}"#.as_slice());
        let mut ctx_up_bad = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c_up_bad,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &empty_http,
        };
        assert_eq!(
            run_dataset_command(
                &s(&["source", "upload-attachments", "--input", "-", "--json"]),
                &mut ctx_up_bad
            )
            .exit_code,
            2
        );
        // Trigger now_fn via flow create with identityPreflight (fails on identity verification, exercising now_fn).
        let flow_pf_doc = json!({
            "flowDataSet": {
                "flowInformation": { "dataSetInformation": { "common:UUID": cid } },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let pf_art = crate::identity::build_identity_preflight(
            "flow",
            json!({
                "target": flow_pf_doc,
                "expectedActor": "11111111-1111-4111-8111-111111111111",
                "expectedEnvironment": "http://127.0.0.1:54321",
                "candidates": [],
                "searchCoverage": {
                    "scope": "combined", "queries": ["q"], "returned": 0, "total": 0,
                    "truncated": false, "candidateBudget": 10, "sufficientForAdmission": false, "unsearchedNote": "n"
                },
                "issuedAt": "2026-01-01T00:00:00.000Z",
                "freshnessWindowSeconds": 60
            })
            .as_object()
            .unwrap(),
            "2026-01-01T00:00:00.000Z",
        )
        .unwrap();
        let pf_create_req = json!({
            "id": cid, "version": "01.00.000", "content": flow_pf_doc,
            "requestId": "req-dl-pf", "expectedActor": "11111111-1111-4111-8111-111111111111",
            "expectedEnvironment": "http://127.0.0.1:54321", "identityPreflight": pf_art
        })
        .to_string();
        let pf_http = RemoteHttp(std::cell::RefCell::new(vec![auth_ok(), auth_ok()]));
        let mut c_pf = std::io::Cursor::new(pf_create_req.as_bytes());
        let mut ctx_pf = DatasetCommandContext {
            cwd: &dir,
            env: &write_env,
            offline: false,
            is_windows: false,
            package_root: None,
            stdin: &mut c_pf,
            tidas_runner: &WriteOkRunner,
            model_runner: &SystemModelEngineRunner,
            http_transport: &pf_http,
        };
        assert_eq!(
            run_dataset_command(
                &s(&["flow", "create", "--input", "-", "--dry-run", "--json"]),
                &mut ctx_pf
            )
            .exit_code,
            1
        );
        assert!(
            crate::tidas_exec::TidasRunner::run(&WriteOkRunner, "", &[], &dir, &write_env).is_err()
        );
        for action in ["build-resulting-process", "result-group"] {
            assert_eq!(
                run_dataset_command(&s(&["model", action, "--json"]), &mut ctx_pf).exit_code,
                2
            );
            assert_eq!(
                run_dataset_command(
                    &s(&["model", action, "--input", "missing-file.json", "--json"]),
                    &mut ctx_pf
                )
                .exit_code,
                2
            );
            let bad_in = dir.join(format!("bad-{action}.json"));
            fs::write(&bad_in, "{}").unwrap();
            assert_eq!(
                run_dataset_command(
                    &s(&[
                        "model",
                        action,
                        "--input",
                        bad_in.to_str().unwrap(),
                        "--json"
                    ]),
                    &mut ctx_pf
                )
                .exit_code,
                2
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
