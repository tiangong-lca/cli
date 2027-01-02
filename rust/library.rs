use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, attach_reply_template,
    category_outcome, command_failure, format_utc_iso8601, json_f64, optional_text,
    parse_strict_options, render_command_help, render_result, require_text, resolve_path,
    shell_argument, write_command_output, write_private_file_atomic,
};
use crate::supabase_http::{
    HttpTransport, PublicDatasetLookup, assert_online, read_public_dataset_exact_or_latest,
    require_supabase_rest_runtime, resolve_access_token,
};
use crate::tidas_exec::{DatasetImportLcaOptions, TidasRunner, run_dataset_import_lca_convert};
use crate::{CliResult, LIBRARY_ACTIONS, NextAction, suggest_commands};

pub const UNRESOLVED_FLOW_TYPE: &str = "Unresolved";

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS libraries (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  source_format TEXT NOT NULL,
  license TEXT NOT NULL,
  allow_export INTEGER NOT NULL DEFAULT 0,
  process_count INTEGER NOT NULL DEFAULT 0,
  imported_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS processes (
  rowid INTEGER PRIMARY KEY AUTOINCREMENT,
  process_id TEXT NOT NULL,
  version TEXT NOT NULL,
  library_id TEXT NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  name_zh TEXT NOT NULL DEFAULT '',
  location TEXT NOT NULL DEFAULT '',
  reference_year INTEGER,
  reference_flow_id TEXT NOT NULL DEFAULT '',
  reference_flow_version TEXT NOT NULL DEFAULT '',
  reference_flow_name TEXT NOT NULL DEFAULT '',
  reference_direction TEXT NOT NULL DEFAULT '',
  reference_amount REAL,
  reference_unit TEXT NOT NULL DEFAULT '',
  reference_flow_property_id TEXT NOT NULL DEFAULT '',
  reference_flow_property_version TEXT NOT NULL DEFAULT '',
  reference_unit_group_id TEXT NOT NULL DEFAULT '',
  reference_unit_group_version TEXT NOT NULL DEFAULT '',
  reference_unit_internal_id TEXT NOT NULL DEFAULT '0',
  type_of_dataset TEXT NOT NULL DEFAULT '',
  classification TEXT NOT NULL DEFAULT '',
  general_comment TEXT NOT NULL DEFAULT '',
  UNIQUE(library_id, process_id, version)
);

CREATE TABLE IF NOT EXISTS exchanges (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  process_rowid INTEGER NOT NULL REFERENCES processes(rowid) ON DELETE CASCADE,
  internal_id TEXT NOT NULL,
  flow_id TEXT NOT NULL,
  flow_version TEXT NOT NULL,
  flow_name TEXT NOT NULL DEFAULT '',
  flow_type TEXT NOT NULL DEFAULT 'Unresolved',
  direction TEXT NOT NULL,
  mean_amount REAL,
  resulting_amount REAL,
  unit_name TEXT NOT NULL DEFAULT '',
  flow_property_id TEXT NOT NULL DEFAULT '',
  flow_property_version TEXT NOT NULL DEFAULT '',
  unit_group_id TEXT NOT NULL DEFAULT '',
  unit_group_version TEXT NOT NULL DEFAULT '',
  unit_internal_id TEXT NOT NULL DEFAULT '0',
  location TEXT NOT NULL DEFAULT '',
  is_reference INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_processes_id_version ON processes(process_id, version);
CREATE INDEX IF NOT EXISTS idx_processes_location ON processes(location);
CREATE INDEX IF NOT EXISTS idx_exchanges_process_rowid ON exchanges(process_rowid);

CREATE VIRTUAL TABLE IF NOT EXISTS processes_fts USING fts5(
  name,
  name_zh,
  location,
  reference_flow_name,
  classification,
  general_comment,
  content='processes',
  content_rowid='rowid',
  tokenize='unicode61'
);

CREATE VIRTUAL TABLE IF NOT EXISTS processes_trigram USING fts5(
  name,
  name_zh,
  location,
  reference_flow_name,
  classification,
  general_comment,
  content='processes',
  content_rowid='rowid',
  tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS processes_ai AFTER INSERT ON processes BEGIN
  INSERT INTO processes_fts(rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES (new.rowid, new.name, new.name_zh, new.location, new.reference_flow_name, new.classification, new.general_comment);
  INSERT INTO processes_trigram(rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES (new.rowid, new.name, new.name_zh, new.location, new.reference_flow_name, new.classification, new.general_comment);
END;

CREATE TRIGGER IF NOT EXISTS processes_ad AFTER DELETE ON processes BEGIN
  INSERT INTO processes_fts(processes_fts, rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES ('delete', old.rowid, old.name, old.name_zh, old.location, old.reference_flow_name, old.classification, old.general_comment);
  INSERT INTO processes_trigram(processes_trigram, rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES ('delete', old.rowid, old.name, old.name_zh, old.location, old.reference_flow_name, old.classification, old.general_comment);
END;
"#;

#[derive(Debug, Clone)]
pub struct FlowUnitContext {
    pub flow_type: String,
    pub flow_property_id: String,
    pub flow_property_version: String,
    pub unit_group_id: String,
    pub unit_group_version: String,
    pub unit_internal_id: String,
    pub unit_name: String,
}

#[derive(Debug, Clone)]
pub struct IndexedExchange {
    pub internal_id: String,
    pub flow_id: String,
    pub flow_version: String,
    pub flow_name: String,
    pub flow_type: String,
    pub direction: String,
    pub mean_amount: Option<f64>,
    pub resulting_amount: Option<f64>,
    pub unit_name: String,
    pub flow_property_id: String,
    pub flow_property_version: String,
    pub unit_group_id: String,
    pub unit_group_version: String,
    pub unit_internal_id: String,
    pub location: String,
    pub is_reference: bool,
}

#[derive(Debug, Clone)]
pub struct IndexedProcess {
    pub process_id: String,
    pub version: String,
    pub name: String,
    pub name_zh: String,
    pub location: String,
    pub reference_year: Option<i64>,
    pub reference_flow_id: String,
    pub reference_flow_version: String,
    pub reference_flow_name: String,
    pub reference_direction: String,
    pub reference_amount: Option<f64>,
    pub reference_unit: String,
    pub reference_flow_property_id: String,
    pub reference_flow_property_version: String,
    pub reference_unit_group_id: String,
    pub reference_unit_group_version: String,
    pub reference_unit_internal_id: String,
    pub type_of_dataset: String,
    pub classification: String,
    pub general_comment: String,
    pub exchanges: Vec<IndexedExchange>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryRecordSummary {
    pub id: String,
    pub name: String,
    #[serde(rename = "sourceFormat")]
    pub source_format: String,
    pub license: String,
    #[serde(rename = "allowExport")]
    pub allow_export: bool,
    #[serde(rename = "processCount")]
    pub process_count: usize,
    #[serde(rename = "importedAt")]
    pub imported_at: String,
}

pub struct LibraryMetadataInput {
    pub name: String,
    pub source_format: String,
    pub license: String,
    pub allow_export: bool,
    pub imported_at: Option<String>,
}

fn to_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn field<'a>(value: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let mut cursor = value?;
    for key in keys {
        cursor = cursor.as_object()?.get(*key)?;
    }
    Some(cursor)
}

fn trim_str(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn scalar_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn parse_finite_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

fn extract_localized(value: Option<&Value>) -> (String, String) {
    let mut fallback = String::new();
    let mut en = String::new();
    let mut zh = String::new();
    for item in to_list(value) {
        if let Some(s) = item.as_str() {
            let t = s.trim();
            if !t.is_empty() && fallback.is_empty() {
                fallback = t.to_string();
            }
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let t = trim_str(obj.get("#text"));
        if t.is_empty() {
            continue;
        }
        if fallback.is_empty() {
            fallback = t.clone();
        }
        let lang = trim_str(obj.get("@xml:lang")).to_ascii_lowercase();
        if lang.starts_with("en") && en.is_empty() {
            en = t.clone();
        }
        if lang.starts_with("zh") && zh.is_empty() {
            zh = t;
        }
    }
    let resolved_en = if en.is_empty() { fallback } else { en };
    (resolved_en, zh)
}

fn sqlite_write_err(err: rusqlite::Error) -> AppError {
    AppError::cli("LIBRARY_WRITE_FAILED", format!("SQLite error: {err}"), 1)
}

fn sqlite_read_err(err: rusqlite::Error) -> AppError {
    AppError::cli(
        "LIBRARY_OPERATION_FAILED",
        format!("SQLite error: {err}"),
        1,
    )
}

fn io_write_err(err: std::io::Error) -> AppError {
    AppError::cli(
        "LIBRARY_WRITE_FAILED",
        format!("Library I/O error: {err}"),
        1,
    )
}

fn read_json_dir(directory: &Path) -> Result<Vec<Map<String, Value>>, AppError> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<String> = fs::read_dir(directory)
        .map_err(|_| {
            AppError::cli(
                "LIBRARY_PROCESS_INVALID",
                format!("Could not read TIDAS directory: {}", directory.display()),
                2,
            )
        })?
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.ends_with(".json"))
        .collect();
    entries.sort();

    let mut docs = Vec::with_capacity(entries.len());
    for entry in entries {
        let full_path = directory.join(&entry);
        let raw = fs::read_to_string(&full_path).ok().unwrap_or_default();
        let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
            AppError::cli(
                "LIBRARY_PROCESS_INVALID",
                format!("Invalid JSON file in TIDAS directory: {entry}"),
                2,
            )
        })?;
        let obj = parsed.as_object().cloned().ok_or_else(|| {
            AppError::cli(
                "LIBRARY_PROCESS_INVALID",
                format!("Expected JSON object in TIDAS file: {entry}"),
                2,
            )
        })?;
        docs.push(obj);
    }
    Ok(docs)
}

pub fn extract_flow_property_unit_group_ref(doc: &Map<String, Value>) -> Option<(String, String)> {
    let ref_val = field(
        doc.get("flowPropertyDataSet"),
        &[
            "flowPropertiesInformation",
            "quantitativeReference",
            "referenceToReferenceUnitGroup",
        ],
    );
    let id = trim_str(field(ref_val, &["@refObjectId"]));
    let version = trim_str(field(ref_val, &["@version"]));
    if !id.is_empty() && !version.is_empty() {
        Some((id, version))
    } else {
        None
    }
}

pub fn build_tidas_flow_context(
    flows: &[Map<String, Value>],
    flow_properties: &[Map<String, Value>],
    unit_groups: &[Map<String, Value>],
) -> HashMap<String, FlowUnitContext> {
    let mut ug_map: HashMap<String, (String, String)> = HashMap::new();
    for doc in unit_groups {
        let root = doc.get("unitGroupDataSet");
        let id = trim_str(field(
            root,
            &["unitGroupInformation", "dataSetInformation", "common:UUID"],
        ));
        let version = trim_str(field(
            root,
            &[
                "administrativeInformation",
                "publicationAndOwnership",
                "common:dataSetVersion",
            ],
        ));
        let ref_id = scalar_str(field(
            root,
            &[
                "unitGroupInformation",
                "quantitativeReference",
                "referenceToReferenceUnit",
            ],
        ));
        let unit_name = to_list(field(root, &["units", "unit"]))
            .into_iter()
            .find_map(|unit| {
                let obj = unit.as_object()?;
                if scalar_str(obj.get("@dataSetInternalID")) == ref_id {
                    Some(trim_str(obj.get("name")))
                } else {
                    None
                }
            })
            .unwrap_or_default();
        if !id.is_empty() && !version.is_empty() && !unit_name.is_empty() {
            ug_map.insert(format!("{id}@{version}"), (ref_id, unit_name));
        }
    }

    let mut fp_map: HashMap<String, (String, String)> = HashMap::new();
    for doc in flow_properties {
        let root = doc.get("flowPropertyDataSet");
        let id = trim_str(field(
            root,
            &[
                "flowPropertiesInformation",
                "dataSetInformation",
                "common:UUID",
            ],
        ));
        let version = trim_str(field(
            root,
            &[
                "administrativeInformation",
                "publicationAndOwnership",
                "common:dataSetVersion",
            ],
        ));
        if let Some(ug_ref) = extract_flow_property_unit_group_ref(doc)
            && !id.is_empty()
            && !version.is_empty()
        {
            fp_map.insert(format!("{id}@{version}"), ug_ref);
        }
    }

    let mut flow_map = HashMap::new();
    for doc in flows {
        let root = doc.get("flowDataSet");
        let id = trim_str(field(
            root,
            &["flowInformation", "dataSetInformation", "common:UUID"],
        ));
        let version = trim_str(field(
            root,
            &[
                "administrativeInformation",
                "publicationAndOwnership",
                "common:dataSetVersion",
            ],
        ));
        if id.is_empty() || version.is_empty() {
            continue;
        }
        let raw_flow_type = trim_str(field(
            root,
            &["modellingAndValidation", "LCIMethod", "typeOfDataSet"],
        ));
        let flow_type = if raw_flow_type.is_empty() {
            UNRESOLVED_FLOW_TYPE.to_string()
        } else {
            raw_flow_type
        };
        let ref_fp_id = scalar_str(field(
            root,
            &[
                "flowInformation",
                "quantitativeReference",
                "referenceToReferenceFlowProperty",
            ],
        ));
        let fp_ref = to_list(field(root, &["flowProperties", "flowProperty"]))
            .into_iter()
            .find_map(|entry| {
                let obj = entry.as_object()?;
                if scalar_str(obj.get("@dataSetInternalID")) == ref_fp_id {
                    obj.get("referenceToFlowPropertyDataSet")
                } else {
                    None
                }
            });
        let fp_id = trim_str(field(fp_ref, &["@refObjectId"]));
        let fp_version = trim_str(field(fp_ref, &["@version"]));
        let (ug_id, ug_version) = fp_map
            .get(&format!("{fp_id}@{fp_version}"))
            .cloned()
            .unwrap_or_default();
        let (unit_internal_id, unit_name) = ug_map
            .get(&format!("{ug_id}@{ug_version}"))
            .cloned()
            .unwrap_or_else(|| ("0".to_string(), String::new()));
        flow_map.insert(
            format!("{id}@{version}"),
            FlowUnitContext {
                flow_type,
                flow_property_id: fp_id,
                flow_property_version: fp_version,
                unit_group_id: ug_id,
                unit_group_version: ug_version,
                unit_internal_id,
                unit_name,
            },
        );
    }
    flow_map
}

pub fn parse_tidas_process_document(
    document: &Map<String, Value>,
    flow_context: Option<&HashMap<String, FlowUnitContext>>,
) -> Result<IndexedProcess, AppError> {
    let root = document.get("processDataSet");
    if !root.is_some_and(Value::is_object) {
        return Err(AppError::cli(
            "LIBRARY_PROCESS_INVALID",
            "Document is missing canonical processDataSet.",
            2,
        ));
    }
    let info = field(root, &["processInformation"]);
    let data_info = field(info, &["dataSetInformation"]);
    let process_id = trim_str(field(data_info, &["common:UUID"]));
    let version = trim_str(field(
        root,
        &[
            "administrativeInformation",
            "publicationAndOwnership",
            "common:dataSetVersion",
        ],
    ));
    if process_id.is_empty() || version.is_empty() {
        return Err(AppError::cli(
            "LIBRARY_PROCESS_INVALID",
            "Process dataset is missing UUID or version.",
            2,
        ));
    }

    let name_parts: Vec<(String, String)> = [
        "baseName",
        "treatmentStandardsRoutes",
        "mixAndLocationTypes",
    ]
    .iter()
    .map(|part| extract_localized(field(data_info, &["name", part])))
    .collect();
    let name = name_parts
        .iter()
        .map(|(en, _)| en.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    let name_zh = name_parts
        .iter()
        .map(|(_, zh)| zh.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("；");
    let functional_unit_text =
        extract_localized(field(data_info, &["name", "functionalUnitFlowProperties"])).0;
    let location = trim_str(field(
        info,
        &[
            "geography",
            "locationOfOperationSupplyOrProduction",
            "@location",
        ],
    ));
    let reference_year = parse_finite_number(field(info, &["time", "common:referenceYear"]))
        .map(|n| n.trunc() as i64);
    let type_of_dataset = trim_str(field(
        root,
        &[
            "modellingAndValidation",
            "LCIMethodAndAllocation",
            "typeOfDataSet",
        ],
    ));
    let classification = to_list(field(
        data_info,
        &[
            "classificationInformation",
            "common:classification",
            "common:class",
        ],
    ))
    .into_iter()
    .filter_map(|item| {
        let t = trim_str(item.as_object()?.get("#text"));
        (!t.is_empty()).then_some(t)
    })
    .next_back()
    .unwrap_or_default();
    let general_comment = extract_localized(field(data_info, &["common:generalComment"])).0;

    let ref_flow_internal_ids: HashSet<String> = to_list(field(
        info,
        &["quantitativeReference", "referenceToReferenceFlow"],
    ))
    .into_iter()
    .map(|v| scalar_str(Some(v)))
    .collect();

    let mut exchanges = Vec::new();
    for raw in to_list(field(root, &["exchanges", "exchange"])) {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let internal_id = scalar_str(obj.get("@dataSetInternalID"));
        let flow_ref = obj.get("referenceToFlowDataSet");
        let flow_id = trim_str(field(flow_ref, &["@refObjectId"]));
        let flow_version = trim_str(field(flow_ref, &["@version"]));
        let flow_name = extract_localized(field(flow_ref, &["common:shortDescription"])).0;
        let direction = trim_str(obj.get("exchangeDirection"));
        let mean_amount = parse_finite_number(obj.get("meanAmount"));
        let resulting_amount = parse_finite_number(obj.get("resultingAmount"));
        let is_reference = ref_flow_internal_ids.contains(&internal_id)
            || obj.get("quantitativeReference").and_then(Value::as_bool) == Some(true);
        let resolved = flow_context.and_then(|ctx| ctx.get(&format!("{flow_id}@{flow_version}")));
        let ex_location = trim_str(obj.get("location"));
        let effective_location = if ex_location.is_empty() {
            location.clone()
        } else {
            ex_location
        };
        let unit_name = match resolved {
            Some(r) => r.unit_name.clone(),
            None if is_reference => functional_unit_text.clone(),
            None => String::new(),
        };
        exchanges.push(IndexedExchange {
            internal_id,
            flow_id,
            flow_version,
            flow_name,
            flow_type: resolved
                .filter(|r| !r.flow_type.is_empty())
                .map(|r| r.flow_type.clone())
                .unwrap_or_else(|| UNRESOLVED_FLOW_TYPE.to_string()),
            direction,
            mean_amount,
            resulting_amount,
            unit_name,
            flow_property_id: resolved
                .map(|r| r.flow_property_id.clone())
                .unwrap_or_default(),
            flow_property_version: resolved
                .map(|r| r.flow_property_version.clone())
                .unwrap_or_default(),
            unit_group_id: resolved
                .map(|r| r.unit_group_id.clone())
                .unwrap_or_default(),
            unit_group_version: resolved
                .map(|r| r.unit_group_version.clone())
                .unwrap_or_default(),
            unit_internal_id: resolved
                .map(|r| r.unit_internal_id.clone())
                .unwrap_or_else(|| "0".to_string()),
            location: effective_location,
            is_reference,
        });
    }

    let ref_ex = exchanges.iter().find(|ex| ex.is_reference);
    Ok(IndexedProcess {
        process_id: process_id.clone(),
        version,
        name: if name.is_empty() { process_id } else { name },
        name_zh,
        location,
        reference_year,
        reference_flow_id: ref_ex.map(|e| e.flow_id.clone()).unwrap_or_default(),
        reference_flow_version: ref_ex.map(|e| e.flow_version.clone()).unwrap_or_default(),
        reference_flow_name: ref_ex.map(|e| e.flow_name.clone()).unwrap_or_default(),
        reference_direction: ref_ex.map(|e| e.direction.clone()).unwrap_or_default(),
        reference_amount: ref_ex.and_then(|e| e.resulting_amount.or(e.mean_amount)),
        reference_unit: ref_ex
            .map(|e| e.unit_name.clone())
            .unwrap_or(functional_unit_text),
        reference_flow_property_id: ref_ex
            .map(|e| e.flow_property_id.clone())
            .unwrap_or_default(),
        reference_flow_property_version: ref_ex
            .map(|e| e.flow_property_version.clone())
            .unwrap_or_default(),
        reference_unit_group_id: ref_ex.map(|e| e.unit_group_id.clone()).unwrap_or_default(),
        reference_unit_group_version: ref_ex
            .map(|e| e.unit_group_version.clone())
            .unwrap_or_default(),
        reference_unit_internal_id: ref_ex
            .map(|e| e.unit_internal_id.clone())
            .unwrap_or_else(|| "0".to_string()),
        type_of_dataset,
        classification,
        general_comment,
        exchanges,
    })
}

pub fn load_tidas_processes_from_dir(tidas_dir: &Path) -> Result<Vec<IndexedProcess>, AppError> {
    let process_dir = tidas_dir.join("processes");
    let process_docs = read_json_dir(&process_dir)?;
    if process_docs.is_empty() {
        return Err(AppError::cli(
            "LIBRARY_IMPORT_EMPTY",
            format!(
                "No TIDAS process JSON files found under {}.",
                process_dir.display()
            ),
            2,
        ));
    }
    let unit_groups = read_json_dir(&tidas_dir.join("unitgroups"))?;
    let flow_properties = read_json_dir(&tidas_dir.join("flowproperties"))?;
    let flows = read_json_dir(&tidas_dir.join("flows"))?;
    let flow_context = build_tidas_flow_context(&flows, &flow_properties, &unit_groups);
    process_docs
        .iter()
        .map(|doc| parse_tidas_process_document(doc, Some(&flow_context)))
        .collect()
}

fn compute_library_id(name: &str, source_format: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    hasher.update(b"\0");
    hasher.update(source_format.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn opt_json_f64(value: Option<f64>) -> Value {
    match value {
        Some(v) => json_f64(v),
        None => Value::Null,
    }
}

fn col_str(row: &rusqlite::Row<'_>, idx: usize) -> String {
    match row.get_ref_unwrap(idx) {
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    }
}

fn col_i64(row: &rusqlite::Row<'_>, idx: usize) -> i64 {
    match row.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => i,
        _ => 0,
    }
}

fn col_opt_i64(row: &rusqlite::Row<'_>, idx: usize) -> Option<i64> {
    match row.get_ref_unwrap(idx) {
        ValueRef::Integer(i) => Some(i),
        _ => None,
    }
}

fn sql_opt_f64(row: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match row.get_ref_unwrap(idx) {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Real(f) => f.is_finite().then_some(f),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|f| f.is_finite()),
        ValueRef::Blob(_) => None,
    }
}

fn write_manifest_atomic(
    library_dir: &Path,
    libraries: &[LibraryRecordSummary],
    updated_at: &str,
) -> Result<PathBuf, AppError> {
    let manifest_path = library_dir.join("manifest.json");
    let payload = json!({
        "schemaVersion": 1,
        "database": "library.sqlite",
        "updatedAt": updated_at,
        "libraries": libraries,
    });
    let text = format!("{}\n", serde_json::to_string_pretty(&payload).unwrap());
    write_private_file_atomic(&manifest_path, &text, true).map_err(io_write_err)?;
    Ok(manifest_path)
}

pub struct UpsertResult {
    pub library_dir: String,
    pub database_path: String,
    pub manifest_path: String,
    pub library: Value,
    pub process_count: usize,
    pub exchange_count: usize,
    pub library_name: String,
}

pub fn upsert_library_processes(
    cwd: &Path,
    library_dir_input: &str,
    metadata: &LibraryMetadataInput,
    processes: &[IndexedProcess],
) -> Result<UpsertResult, AppError> {
    let library_dir = resolve_path(cwd, library_dir_input);
    fs::create_dir_all(&library_dir).map_err(io_write_err)?;
    let database_path = library_dir.join("library.sqlite");
    let imported_at = metadata
        .imported_at
        .clone()
        .unwrap_or_else(|| format_utc_iso8601(SystemTime::now()));
    let library_id = compute_library_id(&metadata.name, &metadata.source_format);

    let db = Connection::open(&database_path)
        .and_then(|conn| conn.execute_batch(SCHEMA_SQL).map(|()| conn))
        .map_err(sqlite_write_err)?;

    let mut exchange_count = 0usize;
    let tx_result = db.execute_batch("BEGIN").and_then(|()| {
        db.execute("DELETE FROM processes WHERE library_id = ?1", [&library_id])
            .and_then(|_| db.execute("DELETE FROM libraries WHERE id = ?1", [&library_id]))
            .and_then(|_| {
                db.execute(
                    "INSERT INTO libraries (id, name, source_format, license, allow_export, process_count, imported_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        &library_id,
                        &metadata.name,
                        &metadata.source_format,
                        &metadata.license,
                        i64::from(metadata.allow_export),
                        processes.len() as i64,
                        &imported_at,
                    ],
                )
            })
            .and_then(|_| {
                db.prepare(
                    "INSERT INTO processes (
                        process_id, version, library_id, name, name_zh, location, reference_year,
                        reference_flow_id, reference_flow_version, reference_flow_name, reference_direction,
                        reference_amount, reference_unit, reference_flow_property_id, reference_flow_property_version,
                        reference_unit_group_id, reference_unit_group_version, reference_unit_internal_id,
                        type_of_dataset, classification, general_comment
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                )
                .and_then(|mut insert_process| {
                    db.prepare(
                        "INSERT INTO exchanges (
                            process_rowid, internal_id, flow_id, flow_version, flow_name, flow_type,
                            direction, mean_amount, resulting_amount, unit_name, flow_property_id,
                            flow_property_version, unit_group_id, unit_group_version, unit_internal_id,
                            location, is_reference
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                    )
                    .and_then(|mut insert_exchange| {
                        for proc in processes {
                            insert_process.execute(rusqlite::params![
                                &proc.process_id,
                                &proc.version,
                                &library_id,
                                &proc.name,
                                &proc.name_zh,
                                &proc.location,
                                proc.reference_year,
                                &proc.reference_flow_id,
                                &proc.reference_flow_version,
                                &proc.reference_flow_name,
                                &proc.reference_direction,
                                proc.reference_amount,
                                &proc.reference_unit,
                                &proc.reference_flow_property_id,
                                &proc.reference_flow_property_version,
                                &proc.reference_unit_group_id,
                                &proc.reference_unit_group_version,
                                &proc.reference_unit_internal_id,
                                &proc.type_of_dataset,
                                &proc.classification,
                                &proc.general_comment,
                            ])?;
                            let rowid = db.last_insert_rowid();
                            for ex in &proc.exchanges {
                                insert_exchange
                                    .execute(rusqlite::params![
                                        rowid,
                                        &ex.internal_id,
                                        &ex.flow_id,
                                        &ex.flow_version,
                                        &ex.flow_name,
                                        &ex.flow_type,
                                        &ex.direction,
                                        ex.mean_amount,
                                        ex.resulting_amount,
                                        &ex.unit_name,
                                        &ex.flow_property_id,
                                        &ex.flow_property_version,
                                        &ex.unit_group_id,
                                        &ex.unit_group_version,
                                        &ex.unit_internal_id,
                                        &ex.location,
                                        i64::from(ex.is_reference),
                                    ])
                                    .unwrap();
                                exchange_count += 1;
                            }
                        }
                        Ok(())
                    })
                })
            })
    });
    if let Err(err) = tx_result {
        let _ = db.execute_batch("ROLLBACK");
        return Err(sqlite_write_err(err));
    }

    let all_libraries = db
        .execute_batch("COMMIT")
        .and_then(|()| {
            db.prepare(
                "SELECT id, name, source_format, license, allow_export, process_count, imported_at
                 FROM libraries ORDER BY imported_at ASC, id ASC",
            )
            .and_then(|mut stmt| {
                stmt.query_map([], |row| {
                    Ok(LibraryRecordSummary {
                        id: col_str(row, 0),
                        name: col_str(row, 1),
                        source_format: col_str(row, 2),
                        license: col_str(row, 3),
                        allow_export: col_i64(row, 4) == 1,
                        process_count: col_i64(row, 5) as usize,
                        imported_at: col_str(row, 6),
                    })
                })
                .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
            })
            .and_then(|list| {
                db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                    .map(|()| list)
            })
        })
        .unwrap();
    drop(db);

    let manifest_path = write_manifest_atomic(&library_dir, &all_libraries, &imported_at)?;
    let library_json = json!({
        "id": library_id,
        "name": metadata.name,
        "sourceFormat": metadata.source_format,
        "license": metadata.license,
        "allowExport": metadata.allow_export,
        "processCount": processes.len(),
        "exchangeCount": exchange_count,
        "importedAt": imported_at,
    });
    Ok(UpsertResult {
        library_dir: library_dir.to_string_lossy().into_owned(),
        database_path: database_path.to_string_lossy().into_owned(),
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        library: library_json,
        process_count: processes.len(),
        exchange_count,
        library_name: metadata.name.clone(),
    })
}

fn open_read_only_library_db(cwd: &Path, library_dir_input: &str) -> Result<Connection, AppError> {
    let db_path = resolve_path(cwd, library_dir_input).join("library.sqlite");
    if !db_path.exists() {
        return Err(AppError::cli(
            "LIBRARY_NOT_FOUND",
            format!("Library database not found: {}", db_path.display()),
            1,
        ));
    }
    Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sqlite_read_err)
}

fn quote_fts_token(token: &str) -> String {
    format!("\"{}\"", token.replace('"', "\"\""))
}

fn is_cjk_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
            | 0x20000..=0x3FFFF
    )
}

fn row_to_search_hit(row: &rusqlite::Row<'_>, match_source: &str) -> (i64, Value) {
    let row_id = col_i64(row, 0);
    let hit = json!({
        "processId": col_str(row, 1),
        "version": col_str(row, 2),
        "libraryId": col_str(row, 3),
        "libraryName": col_str(row, 4),
        "license": col_str(row, 5),
        "allowExport": col_i64(row, 6) == 1,
        "name": col_str(row, 7),
        "nameZh": col_str(row, 8),
        "location": col_str(row, 9),
        "referenceYear": col_opt_i64(row, 10),
        "referenceFlowName": col_str(row, 11),
        "referenceAmount": opt_json_f64(sql_opt_f64(row, 12)),
        "referenceUnit": col_str(row, 13),
        "typeOfDataset": col_str(row, 14),
        "matchSource": match_source,
    });
    (row_id, hit)
}

pub fn search_library_processes(
    cwd: &Path,
    library_dir_input: &str,
    query: &str,
    location: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, AppError> {
    let trimmed = query.trim();
    let loc = location.map(str::trim).unwrap_or("");
    let db = open_read_only_library_db(cwd, library_dir_input)?;
    let location_clause = if loc.is_empty() {
        ""
    } else {
        " AND lower(p.location) = lower(?)"
    };
    let base_select = "SELECT p.rowid AS row_id, p.process_id, p.version, p.library_id, l.name AS library_name, \
         l.license, l.allow_export, p.name, p.name_zh, p.location, p.reference_year, \
         p.reference_flow_name, p.reference_amount, p.reference_unit, p.type_of_dataset \
         FROM processes p \
         JOIN libraries l ON l.id = p.library_id";

    let mut seen = BTreeSet::new();
    let mut results = Vec::new();
    let run_query = |sql: &str,
                     first_param: &str,
                     match_source: &str,
                     seen: &mut BTreeSet<i64>,
                     results: &mut Vec<Value>|
     -> Result<(), AppError> {
        let mut params: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Text(first_param.to_string())];
        if !loc.is_empty() {
            params.push(rusqlite::types::Value::Text(loc.to_string()));
        }
        params.push(rusqlite::types::Value::Integer(limit as i64));
        let rows = db
            .prepare(sql)
            .and_then(|mut stmt| {
                stmt.query_map(params_from_iter(params), |row| {
                    Ok(row_to_search_hit(row, match_source))
                })
                .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
            })
            .map_err(sqlite_read_err)?;
        for (row_id, hit) in rows {
            if seen.insert(row_id) {
                results.push(hit);
                if results.len() >= limit {
                    break;
                }
            }
        }
        Ok(())
    };

    let fts_query = trimmed
        .split_whitespace()
        .map(quote_fts_token)
        .collect::<Vec<_>>()
        .join(" ");
    let fts_sql = format!(
        "{base_select} JOIN processes_fts ON processes_fts.rowid = p.rowid \
         WHERE processes_fts MATCH ?{location_clause} \
         ORDER BY bm25(processes_fts) ASC, p.process_id ASC LIMIT ?"
    );
    run_query(&fts_sql, &fts_query, "fts", &mut seen, &mut results)?;

    let char_len = trimmed.chars().count();
    if results.len() < limit && char_len >= 3 {
        let trigram_sql = format!(
            "{base_select} JOIN processes_trigram ON processes_trigram.rowid = p.rowid \
             WHERE processes_trigram MATCH ?{location_clause} \
             ORDER BY bm25(processes_trigram) ASC, p.process_id ASC LIMIT ?"
        );
        run_query(
            &trigram_sql,
            &quote_fts_token(trimmed),
            "trigram",
            &mut seen,
            &mut results,
        )?;
    }

    let needs_cjk_fallback = trimmed.chars().any(is_cjk_char) && char_len < 3;
    if results.len() < limit && (needs_cjk_fallback || results.is_empty()) {
        let sub_sql = format!(
            "{base_select} WHERE INSTR(\
             lower(p.name || ' ' || p.name_zh || ' ' || p.reference_flow_name || ' ' || p.classification || ' ' || p.general_comment), \
             lower(?)) > 0{location_clause} \
             ORDER BY p.process_id ASC, p.version ASC LIMIT ?"
        );
        run_query(&sub_sql, trimmed, "substring", &mut seen, &mut results)?;
    }

    Ok(results)
}

struct InspectedProcessData {
    library: LibraryRecordSummary,
    process: IndexedProcess,
}

fn inspect_library_process_internal(
    cwd: &Path,
    library_dir_input: &str,
    process_id: &str,
    version: Option<&str>,
) -> Result<InspectedProcessData, AppError> {
    let db = open_read_only_library_db(cwd, library_dir_input)?;
    let (sql, params): (&str, Vec<rusqlite::types::Value>) = match version {
        Some(ver) => (
            "SELECT p.rowid, p.process_id, p.version, p.library_id, p.name, p.name_zh, p.location, \
             p.reference_year, p.reference_flow_id, p.reference_flow_version, p.reference_flow_name, \
             p.reference_direction, p.reference_amount, p.reference_unit, p.reference_flow_property_id, \
             p.reference_flow_property_version, p.reference_unit_group_id, p.reference_unit_group_version, \
             p.reference_unit_internal_id, p.type_of_dataset, p.classification, p.general_comment, \
             l.name, l.source_format, l.license, l.allow_export, l.process_count, l.imported_at \
             FROM processes p JOIN libraries l ON l.id = p.library_id \
             WHERE p.process_id = ? AND p.version = ?",
            vec![
                rusqlite::types::Value::Text(process_id.to_string()),
                rusqlite::types::Value::Text(ver.to_string()),
            ],
        ),
        None => (
            "SELECT p.rowid, p.process_id, p.version, p.library_id, p.name, p.name_zh, p.location, \
             p.reference_year, p.reference_flow_id, p.reference_flow_version, p.reference_flow_name, \
             p.reference_direction, p.reference_amount, p.reference_unit, p.reference_flow_property_id, \
             p.reference_flow_property_version, p.reference_unit_group_id, p.reference_unit_group_version, \
             p.reference_unit_internal_id, p.type_of_dataset, p.classification, p.general_comment, \
             l.name, l.source_format, l.license, l.allow_export, l.process_count, l.imported_at \
             FROM processes p JOIN libraries l ON l.id = p.library_id \
             WHERE p.process_id = ?",
            vec![rusqlite::types::Value::Text(process_id.to_string())],
        ),
    };

    let mut matched = db
        .prepare(sql)
        .and_then(|mut stmt| {
            stmt.query_map(params_from_iter(params), |row| {
                let row_id = col_i64(row, 0);
                let lib = LibraryRecordSummary {
                    id: col_str(row, 3),
                    name: col_str(row, 22),
                    source_format: col_str(row, 23),
                    license: col_str(row, 24),
                    allow_export: col_i64(row, 25) == 1,
                    process_count: col_i64(row, 26) as usize,
                    imported_at: col_str(row, 27),
                };
                let proc = IndexedProcess {
                    process_id: col_str(row, 1),
                    version: col_str(row, 2),
                    name: col_str(row, 4),
                    name_zh: col_str(row, 5),
                    location: col_str(row, 6),
                    reference_year: col_opt_i64(row, 7),
                    reference_flow_id: col_str(row, 8),
                    reference_flow_version: col_str(row, 9),
                    reference_flow_name: col_str(row, 10),
                    reference_direction: col_str(row, 11),
                    reference_amount: sql_opt_f64(row, 12),
                    reference_unit: col_str(row, 13),
                    reference_flow_property_id: col_str(row, 14),
                    reference_flow_property_version: col_str(row, 15),
                    reference_unit_group_id: col_str(row, 16),
                    reference_unit_group_version: col_str(row, 17),
                    reference_unit_internal_id: col_str(row, 18),
                    type_of_dataset: col_str(row, 19),
                    classification: col_str(row, 20),
                    general_comment: col_str(row, 21),
                    exchanges: Vec::new(),
                };
                Ok((row_id, lib, proc))
            })
            .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
        })
        .map_err(sqlite_read_err)?;

    if matched.is_empty() {
        return Err(AppError::cli(
            "LIBRARY_PROCESS_NOT_FOUND",
            format!("Process {process_id} was not found in the local library."),
            1,
        ));
    }
    if matched.len() > 1 {
        return Err(AppError::cli(
            "LIBRARY_PROCESS_AMBIGUOUS",
            format!(
                "Multiple versions match process {process_id}. Specify --version to disambiguate."
            ),
            1,
        ));
    }
    let (row_id, library, mut process) = matched.pop().unwrap();

    process.exchanges = db
        .prepare(
            "SELECT internal_id, flow_id, flow_version, flow_name, flow_type, direction,
                    mean_amount, resulting_amount, unit_name, flow_property_id,
                    flow_property_version, unit_group_id, unit_group_version,
                    unit_internal_id, location, is_reference
             FROM exchanges
             WHERE process_rowid = ?1
             ORDER BY is_reference DESC, id ASC",
        )
        .and_then(|mut ex_stmt| {
            ex_stmt
                .query_map([row_id], |row| {
                    let raw_flow_type = col_str(row, 4);
                    let trimmed_ft = raw_flow_type.trim();
                    Ok(IndexedExchange {
                        internal_id: col_str(row, 0),
                        flow_id: col_str(row, 1),
                        flow_version: col_str(row, 2),
                        flow_name: col_str(row, 3),
                        flow_type: if trimmed_ft.is_empty() {
                            UNRESOLVED_FLOW_TYPE.to_string()
                        } else {
                            raw_flow_type
                        },
                        direction: col_str(row, 5),
                        mean_amount: sql_opt_f64(row, 6),
                        resulting_amount: sql_opt_f64(row, 7),
                        unit_name: col_str(row, 8),
                        flow_property_id: col_str(row, 9),
                        flow_property_version: col_str(row, 10),
                        unit_group_id: col_str(row, 11),
                        unit_group_version: col_str(row, 12),
                        unit_internal_id: col_str(row, 13),
                        location: col_str(row, 14),
                        is_reference: col_i64(row, 15) == 1,
                    })
                })
                .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
        })
        .map_err(sqlite_read_err)?;

    Ok(InspectedProcessData { library, process })
}

fn process_to_json(proc: &IndexedProcess) -> Value {
    json!({
        "processId": proc.process_id,
        "version": proc.version,
        "name": proc.name,
        "nameZh": proc.name_zh,
        "location": proc.location,
        "referenceYear": proc.reference_year,
        "referenceFlowId": proc.reference_flow_id,
        "referenceFlowVersion": proc.reference_flow_version,
        "referenceFlowName": proc.reference_flow_name,
        "referenceDirection": proc.reference_direction,
        "referenceAmount": opt_json_f64(proc.reference_amount),
        "referenceUnit": proc.reference_unit,
        "referenceFlowPropertyId": proc.reference_flow_property_id,
        "referenceFlowPropertyVersion": proc.reference_flow_property_version,
        "referenceUnitGroupId": proc.reference_unit_group_id,
        "referenceUnitGroupVersion": proc.reference_unit_group_version,
        "referenceUnitInternalId": proc.reference_unit_internal_id,
        "typeOfDataset": proc.type_of_dataset,
        "classification": proc.classification,
        "generalComment": proc.general_comment,
    })
}

fn exchange_to_json(ex: &IndexedExchange) -> Value {
    json!({
        "internalId": ex.internal_id,
        "flowId": ex.flow_id,
        "flowVersion": ex.flow_version,
        "flowName": ex.flow_name,
        "flowType": ex.flow_type,
        "direction": ex.direction,
        "meanAmount": opt_json_f64(ex.mean_amount),
        "resultingAmount": opt_json_f64(ex.resulting_amount),
        "unitName": ex.unit_name,
        "flowPropertyId": ex.flow_property_id,
        "flowPropertyVersion": ex.flow_property_version,
        "unitGroupId": ex.unit_group_id,
        "unitGroupVersion": ex.unit_group_version,
        "unitInternalId": ex.unit_internal_id,
        "location": ex.location,
        "isReference": ex.is_reference,
    })
}

fn has_complete_unit_identity(ex: &IndexedExchange) -> bool {
    !ex.unit_name.is_empty()
        && !ex.flow_property_id.is_empty()
        && !ex.flow_property_version.is_empty()
        && !ex.unit_group_id.is_empty()
        && !ex.unit_group_version.is_empty()
}

fn exchange_unit_object(ex: &IndexedExchange) -> Value {
    json!({
        "flowPropertyId": ex.flow_property_id,
        "flowPropertyVersion": ex.flow_property_version,
        "unitGroupId": ex.unit_group_id,
        "unitGroupVersion": ex.unit_group_version,
        "internalId": ex.unit_internal_id,
        "name": ex.unit_name,
    })
}

struct LciArtifactSummary {
    process_id: String,
    version: String,
    library_id: String,
    license: String,
    reference_flow_id: String,
    reference_amount: f64,
    reference_unit: String,
    nonzero_count: usize,
    skipped_non_elementary_count: usize,
}

fn build_library_lci_artifact(
    cwd: &Path,
    library_dir_input: &str,
    process_id: &str,
    version: Option<&str>,
) -> Result<(Value, LciArtifactSummary), AppError> {
    let inspected = inspect_library_process_internal(cwd, library_dir_input, process_id, version)?;
    if !inspected.library.allow_export {
        return Err(AppError::cli(
            "LIBRARY_EXPORT_FORBIDDEN",
            format!(
                "Library '{}' ({}) does not allow LCI export. Re-import with --allow-export if permitted by its license.",
                inspected.library.name, inspected.library.license
            ),
            1,
        ));
    }

    let process_label = format!(
        "{}@{}",
        inspected.process.process_id, inspected.process.version
    );
    let references: Vec<&IndexedExchange> = inspected
        .process
        .exchanges
        .iter()
        .filter(|ex| ex.is_reference)
        .collect();
    let reference = if references.len() == 1 {
        Some(references[0])
    } else {
        None
    };
    let ref_amount = reference.and_then(|r| r.resulting_amount.or(r.mean_amount));
    let Some(reference) = reference else {
        return Err(AppError::cli(
            "LIBRARY_REFERENCE_EXCHANGE_INVALID",
            format!("Process {process_label} lacks a single valid non-zero reference exchange."),
            1,
        ));
    };
    let Some(ref_amount) = ref_amount else {
        return Err(AppError::cli(
            "LIBRARY_REFERENCE_EXCHANGE_INVALID",
            format!("Process {process_label} lacks a single valid non-zero reference exchange."),
            1,
        ));
    };
    if reference.flow_id.is_empty()
        || reference.flow_version.is_empty()
        || !matches!(reference.direction.as_str(), "Input" | "Output")
        || ref_amount == 0.0
    {
        return Err(AppError::cli(
            "LIBRARY_REFERENCE_EXCHANGE_INVALID",
            format!("Process {process_label} lacks a single valid non-zero reference exchange."),
            1,
        ));
    }

    let non_ref_exchanges: Vec<&IndexedExchange> = inspected
        .process
        .exchanges
        .iter()
        .filter(|ex| !ex.is_reference)
        .collect();
    let is_qualified_aggregate = matches!(
        inspected.process.type_of_dataset.trim(),
        "LCI result" | "LCI"
    );
    if !is_qualified_aggregate
        && non_ref_exchanges
            .iter()
            .any(|ex| matches!(ex.flow_type.as_str(), "Product flow" | "Waste flow"))
    {
        return Err(AppError::cli(
            "LIBRARY_UPR_REQUIRES_SOLVE",
            format!(
                "Process {process_label} is not a qualified LCI result (typeOfDataset='{}') and contains unexpanded technosphere exchanges. Compile and solve the UPR library with model_calculate --library-compile / --library-export-lci first.",
                inspected.process.type_of_dataset
            ),
            1,
        ));
    }

    if !has_complete_unit_identity(reference) {
        return Err(AppError::cli(
            "LIBRARY_LCI_INCOMPLETE_EXCHANGES",
            format!(
                "Process {process_label} reference exchange {} ({}) is missing complete unit identity.",
                reference.internal_id, reference.flow_id
            ),
            1,
        ));
    }

    let mut skipped_non_elementary_count = 0usize;
    let mut aggregated_index: HashMap<String, usize> = HashMap::new();
    let mut aggregated_entries: Vec<(Value, f64)> = Vec::new();

    for ex in non_ref_exchanges {
        if matches!(ex.flow_type.as_str(), "Product flow" | "Waste flow") {
            skipped_non_elementary_count += 1;
            continue;
        }
        if ex.flow_type != "Elementary flow" {
            return Err(AppError::cli(
                "LIBRARY_LCI_INCOMPLETE_EXCHANGES",
                format!(
                    "Process {process_label} exchange {} ({}) has unresolved or non-elementary flowType '{}'. Resolve Flow datasets or solve the UPR library with model_calculate --library-compile / --library-export-lci first.",
                    ex.internal_id, ex.flow_id, ex.flow_type
                ),
                1,
            ));
        }
        let amount = ex.resulting_amount.or(ex.mean_amount);
        let Some(amount) = amount else {
            return Err(AppError::cli(
                "LIBRARY_LCI_INCOMPLETE_EXCHANGES",
                format!(
                    "Process {process_label} elementary exchange {} ({}) is incomplete (missing finite amount, flow identity, valid direction, or unit identity).",
                    ex.internal_id, ex.flow_id
                ),
                1,
            ));
        };
        if ex.flow_id.is_empty()
            || ex.flow_version.is_empty()
            || !matches!(ex.direction.as_str(), "Input" | "Output")
            || !has_complete_unit_identity(ex)
        {
            return Err(AppError::cli(
                "LIBRARY_LCI_INCOMPLETE_EXCHANGES",
                format!(
                    "Process {process_label} elementary exchange {} ({}) is incomplete (missing finite amount, flow identity, valid direction, or unit identity).",
                    ex.internal_id, ex.flow_id
                ),
                1,
            ));
        }

        let loc_value = if !ex.location.is_empty() {
            Value::String(ex.location.clone())
        } else if !inspected.process.location.is_empty() {
            Value::String(inspected.process.location.clone())
        } else {
            Value::Null
        };
        let key = json!({
            "flowId": ex.flow_id,
            "flowVersion": ex.flow_version,
            "direction": ex.direction,
            "location": loc_value,
            "functionType": Value::Null,
            "unit": exchange_unit_object(ex),
        });
        let sig = serde_json::to_string(&key).unwrap();
        if let Some(&idx) = aggregated_index.get(&sig) {
            aggregated_entries[idx].1 += amount;
        } else {
            aggregated_index.insert(sig, aggregated_entries.len());
            aggregated_entries.push((key, amount));
        }
    }

    let items: Vec<Value> = aggregated_entries
        .into_iter()
        .filter(|(_, amount)| *amount != 0.0)
        .map(|(key, amount)| {
            json!({
                "key": key,
                "amount": json_f64(amount),
            })
        })
        .collect();

    let result_header = json!({
        "uuid": inspected.process.process_id,
        "version": inspected.process.version,
        "relationKind": "direct",
        "quantitativeReference": {
            "flowId": reference.flow_id,
            "flowVersion": reference.flow_version,
            "direction": reference.direction,
            "value": json_f64(ref_amount),
            "amountField": "resultingAmount",
            "unit": exchange_unit_object(reference),
        },
    });
    let artifact = json!({
        "schemaVersion": 1,
        "kind": "lci",
        "complete": true,
        "source": {
            "id": inspected.process.process_id,
            "version": inspected.process.version,
        },
        "result": result_header,
        "data": {
            "result": result_header,
            "nonzeroCount": items.len(),
            "items": items,
        },
    });

    Ok((
        artifact,
        LciArtifactSummary {
            process_id: inspected.process.process_id,
            version: inspected.process.version,
            library_id: inspected.library.id,
            license: inspected.library.license,
            reference_flow_id: reference.flow_id.clone(),
            reference_amount: ref_amount,
            reference_unit: reference.unit_name.clone(),
            nonzero_count: items.len(),
            skipped_non_elementary_count,
        },
    ))
}

fn action_options(action: &str) -> &'static [&'static str] {
    match action {
        "import" => &[
            "input",
            "library-dir",
            "name",
            "license",
            "allow-export",
            "from-format",
            "tidas-bin",
        ],
        "search" => &["library-dir", "query", "location", "limit"],
        "inspect" => &["library-dir", "process-id", "version"],
        "export-lci" => &["library-dir", "process-id", "version", "output", "force"],
        _ => &["output-dir", "process-id", "version", "name"],
    }
}

fn help_manifest(action: Option<&str>) -> Map<String, Value> {
    let example_for = |act: &str| match act {
        "import" => {
            "tiangong-lca library import --input ./source.zip --library-dir ./lib --name my-lib --license CC-BY-4.0 --allow-export --json"
        }
        "search" => {
            "tiangong-lca library search --library-dir ./lib --query electricity --limit 20 --json"
        }
        "inspect" => "tiangong-lca library inspect --library-dir ./lib --process-id <uuid> --json",
        "export-lci" => {
            "tiangong-lca library export-lci --library-dir ./lib --process-id <uuid> --output ./bg.json --json"
        }
        _ => "tiangong-lca library pull-tiangong --output-dir ./lib --process-id <uuid> --json",
    };
    let mut options: Vec<Value> = vec![json!("help"), json!("json")];
    if let Some(act) = action {
        for opt in action_options(act) {
            options.push(json!(opt));
        }
    }
    let effects = match action {
        Some("pull-tiangong") => {
            "Reads explicit public TianGong Process snapshots (state 100) and indexes them into <output-dir>/library.sqlite. Fails closed under --offline."
        }
        Some("import") => {
            "Converts external LCA sources via native tidas and indexes TIDAS processes into <library-dir>/library.sqlite and manifest.json."
        }
        Some("export-lci") => {
            "Reads one indexed process from <library-dir>/library.sqlite and writes a complete schemaVersion: 1 LCI artifact for local model_calculate backgrounds; requires allowExport, LCI qualification (or no unexpanded technosphere exchanges), and complete resolved elementary flow types, finite amounts, and unit identities."
        }
        _ => "Strictly offline local SQLite library query over <library-dir>/library.sqlite.",
    };
    let examples: Vec<Value> = match action {
        Some(act) => vec![json!(example_for(act))],
        None => LIBRARY_ACTIONS
            .iter()
            .map(|act| json!(example_for(act)))
            .collect(),
    };
    let mut map = Map::new();
    map.insert("schemaVersion".to_string(), json!(1));
    map.insert(
        "command".to_string(),
        json!(match action {
            Some(act) => format!("library {act}"),
            None => "library".to_string(),
        }),
    );
    map.insert("implementedActions".to_string(), json!(LIBRARY_ACTIONS));
    map.insert("options".to_string(), Value::Array(options));
    map.insert("effects".to_string(), json!(effects));
    map.insert("examples".to_string(), Value::Array(examples));
    map
}

fn parse_limit(raw: Option<&String>) -> Result<usize, AppError> {
    let Some(text) = raw else {
        return Ok(20);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AppError::input(
            "LIMIT_INVALID",
            "--limit must be an integer from 1 to 100.",
        ));
    }
    match trimmed.parse::<i64>() {
        Ok(v) if (1..=100).contains(&v) => Ok(v as usize),
        _ => Err(AppError::input(
            "LIMIT_INVALID",
            "--limit must be an integer from 1 to 100.",
        )),
    }
}

fn parse_process_ids(entries: Option<&Vec<String>>) -> Result<Vec<String>, AppError> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    if let Some(list) = entries {
        for entry in list {
            for part in entry.split(',') {
                let t = part.trim();
                if !t.is_empty() && seen.insert(t.to_string()) {
                    ids.push(t.to_string());
                }
            }
        }
    }
    if ids.is_empty() {
        return Err(AppError::input(
            "VALUE_REQUIRED",
            "--process-id must specify at least one non-empty process ID.",
        ));
    }
    Ok(ids)
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create_in(base: &Path, prefix: &str) -> Result<Self, AppError> {
        let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("{prefix}{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).map_err(io_write_err)?;
        Ok(Self(dir))
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct LibraryCommandContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub offline: bool,
    pub is_windows: bool,
    pub package_root: Option<&'a Path>,
    pub tidas_runner: &'a dyn TidasRunner,
    pub http_transport: &'a dyn HttpTransport,
}

pub fn run_library_command(args: &[String], ctx: &LibraryCommandContext<'_>) -> CliResult {
    let cwd = ctx.cwd;
    let env = ctx.env;
    let offline = ctx.offline;
    let is_windows = ctx.is_windows;
    let package_root = ctx.package_root;
    let tidas_runner = ctx.tidas_runner;
    let http_transport = ctx.http_transport;
    let raw_action = args.first().map(String::as_str);
    let group = raw_action.is_none_or(|a| a.starts_with('-'));
    let action = if group { None } else { raw_action };
    let json_mode = args.iter().any(|a| a == "--json");
    let operation = match action {
        Some(act) => format!("library {act}"),
        None => "library".to_string(),
    };

    let outcome: Result<CliResult, AppError> = (|| {
        if let Some(act) = action
            && !LIBRARY_ACTIONS.contains(&act)
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                format!("Unknown library subcommand '{act}'. Inspect library --help --json."),
            ));
        }

        let mut allowed = vec!["help", "json"];
        if let Some(act) = action {
            allowed.extend_from_slice(action_options(act));
        }
        let multi: &[&str] = if action == Some("pull-tiangong") {
            &["process-id"]
        } else {
            &[]
        };
        let option_args = if group { args } else { &args[1..] };
        let parsed = parse_strict_options(
            option_args,
            &allowed,
            &["help", "json", "allow-export", "force"],
            multi,
            "Unknown, repeated or malformed library option. Inspect library --help.",
        )?;

        if group || parsed.flags.contains("help") {
            let manifest = help_manifest(action);
            let stdout = if json_mode {
                format!(
                    "{}\n",
                    serde_json::to_string(&Value::Object(manifest)).unwrap()
                )
            } else {
                render_command_help(&manifest)
            };
            return Ok(CliResult {
                exit_code: 0,
                stdout,
                stderr: String::new(),
            });
        }

        let mut value = CommandResult::new(operation.clone());
        match action.unwrap() {
            "import" => {
                let input_path = require_text(parsed.singles.get("input"), "--input")?;
                let library_dir = require_text(parsed.singles.get("library-dir"), "--library-dir")?;
                let name_opt = optional_text(parsed.singles.get("name"), "--name")?;
                let license_opt = optional_text(parsed.singles.get("license"), "--license")?;
                let from_format =
                    optional_text(parsed.singles.get("from-format"), "--from-format")?;
                let tidas_bin = optional_text(parsed.singles.get("tidas-bin"), "--tidas-bin")?;
                let allow_export = parsed.flags.contains("allow-export");

                let staging =
                    TempDirGuard::create_in(&std::env::temp_dir(), "tiangong-library-import-")
                        .unwrap();
                let convert_out = staging.0.join("converted");
                let report = run_dataset_import_lca_convert(
                    &DatasetImportLcaOptions {
                        input_path: input_path.clone(),
                        output_dir: convert_out.to_string_lossy().into_owned(),
                        from_format,
                        target: Some("tidas".to_string()),
                        report_path: None,
                        write_mapping: false,
                        process_bundles: false,
                        fail_on_warning: false,
                        max_entry_mib: None,
                        memory_budget_mib: None,
                        queue_capacity: None,
                        tidas_bin,
                        tidas_config: None,
                    },
                    cwd,
                    env,
                    tidas_runner,
                )
                .map_err(AppError::mapped_store)?;
                let Some(tidas_dir_str) = report.files.tidas_dir else {
                    return Err(AppError::input(
                        "LIBRARY_IMPORT_INCOMPLETE",
                        format!(
                            "TIDAS import finished with status '{}' without a complete tidas output directory.",
                            report.status
                        ),
                    ));
                };
                let default_name = resolve_path(cwd, &input_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("imported-library")
                    .to_string();
                let processes = load_tidas_processes_from_dir(Path::new(&tidas_dir_str))
                    .map_err(AppError::mapped_store)?;
                let indexed = upsert_library_processes(
                    cwd,
                    &library_dir,
                    &LibraryMetadataInput {
                        name: name_opt.unwrap_or(default_name),
                        source_format: report.from_format,
                        license: license_opt.unwrap_or_else(|| "unspecified".to_string()),
                        allow_export,
                        imported_at: None,
                    },
                    &processes,
                )
                .map_err(AppError::mapped_store)?;

                value.outcome = "library_imported".to_string();
                value.summary = format!(
                    "Indexed {} process(es) and {} exchange(s) into local library '{}'.",
                    indexed.process_count, indexed.exchange_count, indexed.library_name
                );
                value.data = json!({
                    "libraryDir": indexed.library_dir,
                    "databasePath": indexed.database_path,
                    "manifestPath": indexed.manifest_path,
                    "library": indexed.library,
                    "tidasVersion": report.tidas.version,
                    "importStatus": report.status,
                });
                value.context = json!({
                    "execution": "local",
                    "libraryDir": indexed.library_dir,
                });
                value.completeness = json!({
                    "scope": "local_library_import",
                    "networkUsed": false,
                });
                value.next_actions.push(NextAction {
                    description: "Search indexed processes offline.".to_string(),
                    command: format!(
                        "tiangong-lca library search --library-dir {} --query electricity --json",
                        shell_argument(&indexed.library_dir, is_windows)
                    ),
                });
                attach_reply_template(&mut value, "operation-completed", package_root);
                Ok(render_result(&value, json_mode, 0))
            }
            "search" => {
                let library_dir = require_text(parsed.singles.get("library-dir"), "--library-dir")?;
                let query = require_text(parsed.singles.get("query"), "--query")?;
                let location = optional_text(parsed.singles.get("location"), "--location")?;
                let limit = parse_limit(parsed.singles.get("limit"))?;
                let items =
                    search_library_processes(cwd, &library_dir, &query, location.as_deref(), limit)
                        .map_err(AppError::mapped_store)?;
                let count = items.len();
                value.outcome = "library_search_completed".to_string();
                value.summary =
                    format!("Found {count} local library process(es) matching '{query}'.");
                value.data = json!({
                    "query": query,
                    "location": location,
                    "limit": limit,
                    "count": count,
                    "items": items,
                });
                value.context = json!({
                    "execution": "local",
                    "libraryDir": library_dir,
                });
                value.completeness = json!({
                    "scope": "local_library_sqlite",
                    "returned": count,
                    "networkUsed": false,
                });
                value.next_actions.push(NextAction {
                    description: "Inspect one process and its full exchange list before linking."
                        .to_string(),
                    command: format!(
                        "tiangong-lca library inspect --library-dir {} --process-id <process-id> --json",
                        shell_argument(&library_dir, is_windows)
                    ),
                });
                attach_reply_template(&mut value, "query-result", package_root);
                Ok(render_result(&value, json_mode, 0))
            }
            "inspect" => {
                let library_dir = require_text(parsed.singles.get("library-dir"), "--library-dir")?;
                let process_id = require_text(parsed.singles.get("process-id"), "--process-id")?;
                let version = optional_text(parsed.singles.get("version"), "--version")?;
                let inspected = inspect_library_process_internal(
                    cwd,
                    &library_dir,
                    &process_id,
                    version.as_deref(),
                )
                .map_err(AppError::mapped_store)?;
                let exchanges_json: Vec<Value> = inspected
                    .process
                    .exchanges
                    .iter()
                    .map(exchange_to_json)
                    .collect();
                let ex_count = exchanges_json.len();
                value.outcome = "library_process_inspected".to_string();
                value.summary = format!(
                    "Inspected process {}@{} ({ex_count} exchange(s)).",
                    inspected.process.process_id, inspected.process.version
                );
                value.data = json!({
                    "library": inspected.library,
                    "process": process_to_json(&inspected.process),
                    "exchanges": exchanges_json,
                });
                value.context = json!({
                    "execution": "local",
                    "libraryDir": library_dir,
                });
                value.completeness = json!({
                    "scope": "local_library_process",
                    "exchangeCount": ex_count,
                    "networkUsed": false,
                });
                value.next_actions.push(NextAction {
                    description:
                        "Export an LCI background artifact if library license allows export."
                            .to_string(),
                    command: format!(
                        "tiangong-lca library export-lci --library-dir {} --process-id {} --output background-lci.json --json",
                        shell_argument(&library_dir, is_windows),
                        shell_argument(&inspected.process.process_id, is_windows)
                    ),
                });
                attach_reply_template(&mut value, "query-result", package_root);
                Ok(render_result(&value, json_mode, 0))
            }
            "export-lci" => {
                let library_dir = require_text(parsed.singles.get("library-dir"), "--library-dir")?;
                let process_id = require_text(parsed.singles.get("process-id"), "--process-id")?;
                let version = optional_text(parsed.singles.get("version"), "--version")?;
                let output_path = require_text(parsed.singles.get("output"), "--output")?;
                let force = parsed.flags.contains("force");

                let (artifact_json, summary) =
                    build_library_lci_artifact(cwd, &library_dir, &process_id, version.as_deref())
                        .map_err(AppError::mapped_store)?;
                let artifact = write_command_output(cwd, &output_path, &artifact_json, force)?;

                value.outcome = "library_lci_exported".to_string();
                value.summary = format!(
                    "Exported complete LCI artifact for {}@{} ({} nonzero inventory item(s)).",
                    summary.process_id, summary.version, summary.nonzero_count
                );
                value.data = json!({
                    "outputPath": artifact.path,
                    "processId": summary.process_id,
                    "version": summary.version,
                    "libraryId": summary.library_id,
                    "license": summary.license,
                    "referenceFlowId": summary.reference_flow_id,
                    "referenceAmount": json_f64(summary.reference_amount),
                    "referenceUnit": summary.reference_unit,
                    "nonzeroCount": summary.nonzero_count,
                    "skippedNonElementaryCount": summary.skipped_non_elementary_count,
                });
                value.artifacts.push(artifact);
                value.context = json!({
                    "execution": "local",
                    "libraryDir": library_dir,
                });
                value.completeness = json!({
                    "scope": "local_library_lci_export",
                    "unitResolutionComplete": true,
                    "networkUsed": false,
                });
                if summary.skipped_non_elementary_count > 0 {
                    value.warnings.push(crate::envelope::WarningRecord {
                        code: "NON_ELEMENTARY_EXCHANGES_SKIPPED".to_string(),
                        message: format!(
                            "Skipped {} non-reference Product/Waste exchange(s) when exporting elementary LCI inventory.",
                            summary.skipped_non_elementary_count
                        ),
                    });
                }
                value.next_actions.push(NextAction {
                    description:
                        "Use the exported LCI artifact as a local Model prepare background input."
                            .to_string(),
                    command: "tiangong-lca dataset model prepare --help --json".to_string(),
                });
                attach_reply_template(&mut value, "operation-completed", package_root);
                Ok(render_result(&value, json_mode, 0))
            }
            _ => {
                let output_dir = require_text(parsed.singles.get("output-dir"), "--output-dir")?;
                let process_ids = parse_process_ids(parsed.multiples.get("process-id"))?;
                let version = optional_text(parsed.singles.get("version"), "--version")?;
                let name_opt = optional_text(parsed.singles.get("name"), "--name")?;
                if process_ids.len() > 1 && version.is_some() {
                    return Err(AppError::input(
                        "ARGUMENTS_INVALID",
                        "--version can only be specified when pulling a single --process-id.",
                    ));
                }

                assert_online(offline)?;
                let runtime = require_supabase_rest_runtime(env, cwd)?;
                let mut access_token = resolve_access_token(&runtime, http_transport, false)?;

                let mut fetched_contents: Vec<Map<String, Value>> = Vec::new();
                let mut fetched_processes: Vec<(String, String)> = Vec::new();
                let mut environment = String::new();

                for pid in &process_ids {
                    let page = read_public_dataset_exact_or_latest(
                        &runtime,
                        http_transport,
                        &mut access_token,
                        &PublicDatasetLookup {
                            table: "processes",
                            wrapper: "processDataSet",
                            id: pid,
                            version: version.as_deref().unwrap_or("latest"),
                            include_model_links: true,
                        },
                    )?;
                    environment = page.environment;
                    if page.records.len() != 1 {
                        return Err(AppError::input(
                            "LIBRARY_PROCESS_NOT_FOUND",
                            format!("Public TianGong process {pid} was not found."),
                        ));
                    }
                    let rec = page.records.into_iter().next().unwrap();
                    fetched_processes.push((rec.id, rec.version));
                    fetched_contents.push(rec.content);
                }

                let mut fetch_exact_refs =
                    |table: &str,
                     wrapper: &str,
                     refs: Vec<(String, String)>|
                     -> Result<Vec<Map<String, Value>>, AppError> {
                        let mut docs = Vec::new();
                        let mut seen = HashSet::new();
                        for (rid, rver) in refs {
                            if rid.is_empty() || rver.is_empty() {
                                continue;
                            }
                            if !seen.insert(format!("{rid}@{rver}")) {
                                continue;
                            }
                            let page = read_public_dataset_exact_or_latest(
                                &runtime,
                                http_transport,
                                &mut access_token,
                                &PublicDatasetLookup {
                                    table,
                                    wrapper,
                                    id: &rid,
                                    version: &rver,
                                    include_model_links: false,
                                },
                            )?;
                            if page.records.len() == 1 {
                                docs.push(page.records.into_iter().next().unwrap().content);
                            }
                        }
                        Ok(docs)
                    };

                let mut flow_refs = Vec::new();
                for content in &fetched_contents {
                    let parsed_proc = parse_tidas_process_document(content, None)
                        .map_err(AppError::mapped_store)?;
                    for ex in parsed_proc.exchanges {
                        flow_refs.push((ex.flow_id, ex.flow_version));
                    }
                }
                let flows = fetch_exact_refs("flows", "flowDataSet", flow_refs)?;
                let fp_refs: Vec<(String, String)> = build_tidas_flow_context(&flows, &[], &[])
                    .into_values()
                    .map(|ctx| (ctx.flow_property_id, ctx.flow_property_version))
                    .collect();
                let flow_properties =
                    fetch_exact_refs("flowproperties", "flowPropertyDataSet", fp_refs)?;
                let ug_refs: Vec<(String, String)> = flow_properties
                    .iter()
                    .filter_map(extract_flow_property_unit_group_ref)
                    .collect();
                let unit_groups = fetch_exact_refs("unitgroups", "unitGroupDataSet", ug_refs)?;
                let flow_ctx = build_tidas_flow_context(&flows, &flow_properties, &unit_groups);
                let parsed_processes: Vec<IndexedProcess> = fetched_contents
                    .iter()
                    .map(|doc| parse_tidas_process_document(doc, Some(&flow_ctx)).unwrap())
                    .collect();

                let indexed = upsert_library_processes(
                    cwd,
                    &output_dir,
                    &LibraryMetadataInput {
                        name: name_opt.unwrap_or_else(|| "tiangong-public".to_string()),
                        source_format: "tiangong-public".to_string(),
                        license: "public-tiangong".to_string(),
                        allow_export: true,
                        imported_at: None,
                    },
                    &parsed_processes,
                )
                .map_err(AppError::mapped_store)?;

                let first_id = fetched_processes[0].0.clone();
                let fetched_json: Vec<Value> = fetched_processes
                    .iter()
                    .map(|(id, ver)| json!({ "id": id, "version": ver }))
                    .collect();
                let fetched_len = fetched_json.len();

                value.outcome = "library_tiangong_pulled".to_string();
                value.summary = format!(
                    "Pulled and indexed {fetched_len} public TianGong process(es) into {}.",
                    indexed.library_dir
                );
                value.data = json!({
                    "outputDir": indexed.library_dir,
                    "databasePath": indexed.database_path,
                    "manifestPath": indexed.manifest_path,
                    "environment": environment,
                    "library": indexed.library,
                    "fetchedProcesses": fetched_json,
                });
                value.context = json!({
                    "execution": "remote",
                    "environment": environment,
                    "outputDir": indexed.library_dir,
                });
                value.completeness = json!({
                    "scope": "public_tiangong_processes",
                    "returned": fetched_len,
                    "networkUsed": true,
                });
                value.next_actions.push(NextAction {
                    description: "Search pulled processes offline.".to_string(),
                    command: format!(
                        "tiangong-lca library search --library-dir {} --query {} --json",
                        shell_argument(&indexed.library_dir, is_windows),
                        shell_argument(&first_id, is_windows)
                    ),
                });
                attach_reply_template(&mut value, "operation-completed", package_root);
                Ok(render_result(&value, json_mode, 0))
            }
        }
    })();

    match outcome {
        Ok(res) => res,
        Err(err) => {
            let mut value = CommandResult::new(operation);
            let failure = command_failure(&err);
            value.status = "failed".to_string();
            value.outcome = if failure.category == CommandErrorCategory::Input {
                "invalid_input".to_string()
            } else {
                category_outcome(failure.category).to_string()
            };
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
                && !LIBRARY_ACTIONS.contains(&act)
            {
                for candidate in suggest_commands(act, LIBRARY_ACTIONS, 3) {
                    value.next_actions.push(NextAction {
                        description: format!("Did you mean '{candidate}'?"),
                        command: format!("tiangong-lca library {candidate} --help --json"),
                    });
                }
            }
            value.next_actions.push(NextAction {
                description: "Inspect library commands and options.".to_string(),
                command: "tiangong-lca library --help --json".to_string(),
            });
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_mode, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supabase_http::{HttpRequestOptions, RawHttpResponse};
    struct HttpResponse {
        status: u16,
        body: String,
    }
    use crate::tidas_exec::{
        IMPORT_REPORT_SCHEMA, INVOCATION_CONTEXT_SCHEMA, OPERATION_REPORT_SCHEMA,
        TidasProcessOutput,
    };
    use std::cell::RefCell;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-lib-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    struct StubTidas {
        complete: bool,
        src_tidas_dir: Option<PathBuf>,
    }

    impl TidasRunner for StubTidas {
        fn run(
            &self,
            _executable: &str,
            args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
        ) -> Result<TidasProcessOutput, AppError> {
            if args.first().map(String::as_str) == Some("version") {
                return Ok(TidasProcessOutput {
                    status: Some(0),
                    signal: None,
                    stdout: json!({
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
                            "binary_version": "0.3.10"
                        },
                        "diagnostics": [],
                        "artifacts": [],
                        "next_actions": []
                    })
                    .to_string(),
                    stderr: String::new(),
                });
            }
            if self.complete {
                let out_idx = args.iter().position(|a| a == "--output").unwrap();
                let out_dir = PathBuf::from(&args[out_idx + 1]).join("tidas");
                copy_dir_all(self.src_tidas_dir.as_deref().unwrap(), &out_dir);
            }
            Ok(TidasProcessOutput {
                status: Some(if self.complete { 0 } else { 2 }),
                signal: None,
                stderr: String::new(),
                stdout: json!({
                    "schema_version": OPERATION_REPORT_SCHEMA,
                    "command": "import",
                    "status": if self.complete { "succeeded" } else { "failed" },
                    "exit_class": if self.complete { "success" } else { "data-issues" },
                    "completeness": if self.complete { "complete" } else { "partial" },
                    "invocation": {
                        "schema_version": INVOCATION_CONTEXT_SCHEMA,
                        "input_policy": "explicit-path-or-dash",
                        "report_destination": "stdout",
                        "diagnostic_destination": "stderr"
                    },
                    "summary": if self.complete {
                        json!({"import": {"schema_version": IMPORT_REPORT_SCHEMA}})
                    } else {
                        json!({})
                    },
                    "diagnostics": [],
                    "artifacts": [],
                    "next_actions": []
                })
                .to_string(),
            })
        }

        fn run_with_stdin(
            &self,
            _executable: &str,
            _args: &[String],
            _cwd: &Path,
            _env: &BTreeMap<String, String>,
            _stdin_bytes: &[u8],
        ) -> Result<TidasProcessOutput, AppError> {
            Err(AppError::cli("UNUSED", "unused", 1))
        }
    }

    fn copy_dir_all(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let ty = entry.file_type().unwrap();
            if ty.is_dir() {
                copy_dir_all(&entry.path(), &dst.join(entry.file_name()));
            } else {
                fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
            }
        }
    }

    type HttpHandler = Box<dyn FnMut(&str) -> HttpResponse>;

    struct StubHttp {
        handler: RefCell<HttpHandler>,
    }

    impl HttpTransport for StubHttp {
        fn request_raw(
            &self,
            _method: &str,
            url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
            _options: HttpRequestOptions,
        ) -> Result<RawHttpResponse, AppError> {
            let r = (self.handler.borrow_mut())(url);
            Ok(RawHttpResponse {
                status: r.status,
                headers: BTreeMap::new(),
                body: r.body.into_bytes(),
            })
        }
    }

    fn sample_process_doc(
        id: &str,
        version: &str,
        dataset_type: &str,
        exchanges: Value,
    ) -> Map<String, Value> {
        json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": {
                        "common:UUID": id,
                        "name": {
                            "baseName": [
                                { "@xml:lang": "de", "#text": "" },
                                { "@xml:lang": "en", "#text": "Electricity, high voltage" },
                                { "@xml:lang": "zh", "#text": "高压电力" },
                                "Fallback",
                                null
                            ],
                            "functionalUnitFlowProperties": { "@xml:lang": "en", "#text": "kWh" }
                        },
                        "classificationInformation": {
                            "common:classification": {
                                "common:class": [{ "@level": "0", "#text": "Energy" }, "skip-non-obj"]
                            }
                        },
                        "common:generalComment": { "@xml:lang": "en", "#text": "Grid mix" }
                    },
                    "quantitativeReference": { "referenceToReferenceFlow": 1 },
                    "time": { "common:referenceYear": 2025 },
                    "geography": { "locationOfOperationSupplyOrProduction": { "@location": "CN" } }
                },
                "modellingAndValidation": { "LCIMethodAndAllocation": { "typeOfDataSet": dataset_type } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": version } },
                "exchanges": { "exchange": exchanges }
            }
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn tidas_parsing_store_lci_gates_and_all_five_commands() {
        let dir = temp_dir("full");
        let tidas_dir = dir.join("tidas");
        for sub in ["unitgroups", "flowproperties", "flows", "processes"] {
            fs::create_dir_all(tidas_dir.join(sub)).unwrap();
        }
        let ug_doc = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": {
                    "dataSetInformation": { "common:UUID": "ug-1" },
                    "quantitativeReference": { "referenceToReferenceUnit": 0 }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "units": { "unit": ["skip", { "@dataSetInternalID": 1, "name": "g" }, { "@dataSetInternalID": 0, "name": "kg" }] }
            }
        });
        let fp_doc = json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": "fp-1" },
                    "quantitativeReference": {
                        "referenceToReferenceUnitGroup": { "@refObjectId": "ug-1", "@version": "01.00.000" }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let flow_prod = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": "f-prod" },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": 0 }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Product flow" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": {
                    "flowProperty": [
                        "skip",
                        { "@dataSetInternalID": 1, "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-x", "@version": "01.00.000" } },
                        { "@dataSetInternalID": 0, "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-1", "@version": "01.00.000" } }
                    ]
                }
            }
        });
        let flow_co2 = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": "f-co2" },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Elementary flow" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": {
                    "flowProperty": { "@dataSetInternalID": "0", "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-1", "@version": "01.00.000" } }
                }
            }
        });
        let flow_waste = json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": { "common:UUID": "f-waste" },
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": "Waste flow" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                "flowProperties": {
                    "flowProperty": { "@dataSetInternalID": "0", "referenceToFlowPropertyDataSet": { "@refObjectId": "fp-1", "@version": "01.00.000" } }
                }
            }
        });
        fs::write(tidas_dir.join("unitgroups/ug.json"), ug_doc.to_string()).unwrap();
        fs::write(
            tidas_dir.join("unitgroups/empty.json"),
            r#"{"unitGroupDataSet":{}}"#,
        )
        .unwrap();
        fs::write(tidas_dir.join("flowproperties/fp.json"), fp_doc.to_string()).unwrap();
        fs::write(
            tidas_dir.join("flowproperties/empty.json"),
            r#"{"flowPropertyDataSet":{}}"#,
        )
        .unwrap();
        fs::write(tidas_dir.join("flows/prod.json"), flow_prod.to_string()).unwrap();
        fs::write(tidas_dir.join("flows/co2.json"), flow_co2.to_string()).unwrap();
        fs::write(tidas_dir.join("flows/waste.json"), flow_waste.to_string()).unwrap();
        fs::write(tidas_dir.join("flows/empty.json"), r#"{"flowDataSet":{}}"#).unwrap();
        fs::write(
            tidas_dir.join("flows/notype.json"),
            json!({
                "flowDataSet": {
                    "flowInformation": { "dataSetInformation": { "common:UUID": "f-notype" } },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
                }
            })
            .to_string(),
        )
        .unwrap();

        let p_lci = sample_process_doc(
            "p-lci",
            "01.00.000",
            "LCI result",
            json!([
                "skip-non-obj",
                {
                    "@dataSetInternalID": 1,
                    "referenceToFlowDataSet": { "@refObjectId": "f-prod", "@version": "01.00.000", "common:shortDescription": "Elec" },
                    "exchangeDirection": "Output",
                    "meanAmount": 1,
                    "resultingAmount": "1",
                    "quantitativeReference": true
                },
                {
                    "@dataSetInternalID": 2,
                    "referenceToFlowDataSet": { "@refObjectId": "f-co2", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": "0.4",
                    "resultingAmount": "0.4",
                    "location": "CN"
                },
                {
                    "@dataSetInternalID": 3,
                    "referenceToFlowDataSet": { "@refObjectId": "f-co2", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": "0.25",
                    "resultingAmount": "0.25"
                },
                {
                    "@dataSetInternalID": 4,
                    "referenceToFlowDataSet": { "@refObjectId": "f-waste", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": "0.1"
                }
            ]),
        );
        fs::write(
            tidas_dir.join("processes/01-lci.json"),
            Value::Object(p_lci.clone()).to_string(),
        )
        .unwrap();

        // Parse edge cases.
        assert!(field(Some(&json!(42)), &["a"]).is_none());
        assert_eq!(scalar_str(Some(&Value::Bool(true))), "true");
        assert_eq!(parse_finite_number(Some(&json!(""))), None);
        assert_eq!(parse_finite_number(Some(&json!("nan"))), None);
        assert!(parse_tidas_process_document(&Map::new(), None).is_err());
        assert!(
            parse_tidas_process_document(json!({"processDataSet":{}}).as_object().unwrap(), None)
                .is_err()
        );
        let nameless = parse_tidas_process_document(
            json!({
                "processDataSet": {
                    "processInformation": { "dataSetInformation": { "common:UUID": "p-bare" } },
                    "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } },
                    "exchanges": { "exchange": [{ "@dataSetInternalID": "1" }] }
                }
            })
            .as_object()
            .unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(nameless.name, "p-bare");
        assert_eq!(nameless.reference_unit_internal_id, "0");

        // Exercise sql_opt_f64 across all SQLite value types and error mappers.
        let mem_db = Connection::open_in_memory().unwrap();
        let types_ok = mem_db
            .query_row("SELECT NULL, 7, 3.5, '2.5', X'01'", [], |row| {
                Ok((
                    sql_opt_f64(row, 0),
                    sql_opt_f64(row, 1),
                    sql_opt_f64(row, 2),
                    sql_opt_f64(row, 3),
                    sql_opt_f64(row, 4),
                    col_str(row, 0),
                    col_i64(row, 0),
                    col_opt_i64(row, 0),
                    col_opt_i64(row, 1),
                ))
            })
            .unwrap();
        assert_eq!(
            types_ok,
            (
                None,
                Some(7.0),
                Some(3.5),
                Some(2.5),
                None,
                String::new(),
                0,
                None,
                Some(7)
            )
        );
        assert_eq!(
            sqlite_read_err(rusqlite::Error::InvalidQuery).code,
            "LIBRARY_OPERATION_FAILED"
        );
        assert_eq!(
            sqlite_write_err(rusqlite::Error::InvalidQuery).code,
            "LIBRARY_WRITE_FAILED"
        );
        assert_eq!(
            io_write_err(std::io::Error::other("disk")).code,
            "LIBRARY_WRITE_FAILED"
        );

        // read_json_dir on regular file fails cleanly, plus invalid unitgroups/flowproperties/flows during load.
        let not_dir_file = dir.join("not-a-dir-file");
        fs::write(&not_dir_file, "x").unwrap();
        assert_eq!(
            read_json_dir(&not_dir_file).err().unwrap().code,
            "LIBRARY_PROCESS_INVALID"
        );
        assert_eq!(
            TempDirGuard::create_in(&not_dir_file, "x")
                .err()
                .unwrap()
                .code,
            "LIBRARY_WRITE_FAILED"
        );
        for sub in ["unitgroups", "flowproperties", "flows"] {
            let broken_dir = dir.join(format!("broken-{sub}"));
            fs::create_dir_all(broken_dir.join("processes")).unwrap();
            fs::write(
                broken_dir.join("processes/p.json"),
                Value::Object(p_lci.clone()).to_string(),
            )
            .unwrap();
            fs::create_dir_all(broken_dir.join(sub)).unwrap();
            fs::write(broken_dir.join(sub).join("bad.json"), "{").unwrap();
            assert_eq!(
                load_tidas_processes_from_dir(&broken_dir)
                    .err()
                    .unwrap()
                    .code,
                "LIBRARY_PROCESS_INVALID"
            );
        }

        // read_json_dir edge cases.
        assert!(read_json_dir(&dir.join("absent-dir")).unwrap().is_empty());
        let empty_tidas = dir.join("empty-tidas");
        fs::create_dir_all(empty_tidas.join("processes")).unwrap();
        assert_eq!(
            load_tidas_processes_from_dir(&empty_tidas)
                .unwrap_err()
                .code,
            "LIBRARY_IMPORT_EMPTY"
        );
        let bad_json_dir = dir.join("bad-json");
        fs::create_dir_all(bad_json_dir.join("processes")).unwrap();
        fs::write(bad_json_dir.join("processes/a.json"), "{").unwrap();
        assert_eq!(
            load_tidas_processes_from_dir(&bad_json_dir)
                .unwrap_err()
                .code,
            "LIBRARY_PROCESS_INVALID"
        );
        let arr_json_dir = dir.join("arr-json");
        fs::create_dir_all(arr_json_dir.join("processes")).unwrap();
        fs::write(arr_json_dir.join("processes/a.json"), "[]").unwrap();
        assert_eq!(
            load_tidas_processes_from_dir(&arr_json_dir)
                .unwrap_err()
                .code,
            "LIBRARY_PROCESS_INVALID"
        );

        // Library commands via run_library_command: import, search, inspect, export-lci, pull-tiangong.
        let src_zip = dir.join("demo.zip");
        fs::write(&src_zip, "zip").unwrap();
        let lib_dir = dir.join("lib");
        let env = BTreeMap::new();
        let ok_tidas = StubTidas {
            complete: true,
            src_tidas_dir: Some(tidas_dir.clone()),
        };
        let fail_tidas = StubTidas {
            complete: false,
            src_tidas_dir: None,
        };
        let shared_stub_http = StubHttp {
            handler: RefCell::new(Box::new(|_| HttpResponse {
                status: 500,
                body: "{}".to_string(),
            })),
        };
        let _ = shared_stub_http.request_raw(
            "GET",
            "http://127.0.0.1",
            &[],
            None,
            HttpRequestOptions::default(),
        );
        let ctx_ok = LibraryCommandContext {
            cwd: &dir,
            env: &env,
            offline: false,
            is_windows: false,
            package_root: None,
            tidas_runner: &ok_tidas,
            http_transport: &shared_stub_http,
        };

        // Import restricted (no --allow-export) -> export-lci forbidden.
        let r_imp = run_library_command(
            &s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--json",
            ]),
            &ctx_ok,
        );
        assert_eq!(r_imp.exit_code, 0, "{}", r_imp.stdout);

        let r_forbid = run_library_command(
            &s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--output",
                dir.join("forbid.json").to_str().unwrap(),
                "--json",
            ]),
            &ctx_ok,
        );
        assert_eq!(r_forbid.exit_code, 1);
        assert!(r_forbid.stdout.contains("LIBRARY_EXPORT_FORBIDDEN"));

        // Incomplete import.
        let ctx_fail = LibraryCommandContext {
            tidas_runner: &fail_tidas,
            ..ctx_ok
        };
        let r_inc = run_library_command(
            &s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                dir.join("bad-lib").to_str().unwrap(),
                "--json",
            ]),
            &ctx_fail,
        );
        assert_eq!(r_inc.exit_code, 1);
        assert!(r_inc.stdout.contains("LIBRARY_IMPORT_INCOMPLETE"));

        // Re-import with --allow-export.
        let r_imp2 = run_library_command(
            &s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--allow-export",
                "--json",
            ]),
            &ctx_ok,
        );
        assert_eq!(r_imp2.exit_code, 0);

        // Search (EN, trigram, CJK short, location, limit, bad limits).
        assert_eq!(
            run_library_command(
                &s(&[
                    "search",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--query",
                    "electricity",
                    "--location",
                    "cn",
                    "--limit",
                    "5",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "search",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--query",
                    "电力",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "search",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--query",
                    "electr",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "search",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--query",
                    "a",
                    "--limit",
                    " ",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "search",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--query",
                    "a",
                    "--limit",
                    "0",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            2
        );

        // Inspect + Export LCI.
        assert_eq!(
            run_library_command(
                &s(&[
                    "inspect",
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--process-id",
                    "p-lci",
                    "--version",
                    "01.00.000",
                    "--json"
                ]),
                &ctx_ok
            )
            .exit_code,
            0
        );
        let lci_out = dir.join("lci.json");
        let r_exp = run_library_command(
            &s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--output",
                lci_out.to_str().unwrap(),
                "--json",
            ]),
            &ctx_ok,
        );
        assert_eq!(r_exp.exit_code, 0);
        assert!(r_exp.stdout.contains("NON_ELEMENTARY_EXCHANGES_SKIPPED"));

        // Export gate edge cases: no ref, null amount, zero ref, UPR, ref missing unit, unresolved flowType, elem missing amount, elem missing unit, no-loc elem, legacy blank flowType, multi-version ambiguous.
        let gate_dir = dir.join("gate-lib");
        let make_ex =
            |internal_id: &str, flow_type: &str, amount: Option<f64>, unit: &str, is_ref: bool| {
                IndexedExchange {
                    internal_id: internal_id.to_string(),
                    flow_id: "f1".to_string(),
                    flow_version: "01.00.000".to_string(),
                    flow_name: "Flow".to_string(),
                    flow_type: flow_type.to_string(),
                    direction: "Output".to_string(),
                    mean_amount: amount,
                    resulting_amount: amount,
                    unit_name: unit.to_string(),
                    flow_property_id: if unit.is_empty() {
                        String::new()
                    } else {
                        "fp1".to_string()
                    },
                    flow_property_version: if unit.is_empty() {
                        String::new()
                    } else {
                        "01.00.000".to_string()
                    },
                    unit_group_id: if unit.is_empty() {
                        String::new()
                    } else {
                        "ug1".to_string()
                    },
                    unit_group_version: if unit.is_empty() {
                        String::new()
                    } else {
                        "01.00.000".to_string()
                    },
                    unit_internal_id: "0".to_string(),
                    location: String::new(),
                    is_reference: is_ref,
                }
            };
        let make_p =
            |id: &str, ver: &str, dtype: &str, loc: &str, exchanges: Vec<IndexedExchange>| {
                IndexedProcess {
                    process_id: id.to_string(),
                    version: ver.to_string(),
                    name: id.to_string(),
                    name_zh: String::new(),
                    location: loc.to_string(),
                    reference_year: None,
                    reference_flow_id: String::new(),
                    reference_flow_version: String::new(),
                    reference_flow_name: String::new(),
                    reference_direction: String::new(),
                    reference_amount: None,
                    reference_unit: String::new(),
                    reference_flow_property_id: String::new(),
                    reference_flow_property_version: String::new(),
                    reference_unit_group_id: String::new(),
                    reference_unit_group_version: String::new(),
                    reference_unit_internal_id: "0".to_string(),
                    type_of_dataset: dtype.to_string(),
                    classification: String::new(),
                    general_comment: String::new(),
                    exchanges,
                }
            };
        upsert_library_processes(
            &dir,
            gate_dir.to_str().unwrap(),
            &LibraryMetadataInput {
                name: "gates".to_string(),
                source_format: "tidas".to_string(),
                license: "MIT".to_string(),
                allow_export: true,
                imported_at: Some("2026-12-30T00:00:00.000Z".to_string()),
            },
            &[
                make_p("no-ref", "01.00.000", "LCI", "CN", vec![]),
                make_p(
                    "null-ref",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![make_ex("1", "Product flow", None, "kg", true)],
                ),
                make_p(
                    "zero-ref",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![make_ex("1", "Product flow", Some(0.0), "kg", true)],
                ),
                make_p(
                    "upr",
                    "01.00.000",
                    "Unit process",
                    "CN",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "Product flow", Some(0.2), "kg", false),
                    ],
                ),
                make_p(
                    "ref-no-unit",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![make_ex("1", "Product flow", Some(1.0), "", true)],
                ),
                make_p(
                    "unres-ft",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "", Some(0.2), "kg", false),
                    ],
                ),
                make_p(
                    "elem-no-amt",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "Elementary flow", None, "kg", false),
                    ],
                ),
                make_p(
                    "elem-no-unit",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "Elementary flow", Some(0.5), "", false),
                    ],
                ),
                make_p(
                    "no-loc-ok",
                    "01.00.000",
                    "LCI",
                    "",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "Elementary flow", Some(0.5), "kg", false),
                    ],
                ),
                make_p(
                    "proc-loc-fallback",
                    "01.00.000",
                    "LCI",
                    "CN",
                    vec![
                        make_ex("1", "Product flow", Some(1.0), "kg", true),
                        make_ex("2", "Elementary flow", Some(0.5), "kg", false),
                    ],
                ),
                make_p("multi", "01.00.000", "LCI", "CN", vec![]),
                make_p("multi", "01.00.001", "LCI", "CN", vec![]),
            ],
        )
        .unwrap();
        // Exercise dynamic SQLite cell types (integer, text, blob) via sql_opt_f64.
        let raw_db = Connection::open(gate_dir.join("library.sqlite")).unwrap();
        raw_db
            .execute(
                "UPDATE processes SET reference_amount = '3.5' WHERE process_id = 'no-loc-ok'",
                [],
            )
            .unwrap();
        raw_db
            .execute(
                "UPDATE processes SET reference_amount = X'01' WHERE process_id = 'no-ref'",
                [],
            )
            .unwrap();
        raw_db
            .execute(
                "UPDATE processes SET reference_amount = 7 WHERE process_id = 'upr'",
                [],
            )
            .unwrap();
        drop(raw_db);
        assert!(
            search_library_processes(&dir, gate_dir.to_str().unwrap(), "no", None, 10)
                .unwrap()
                .len()
                >= 2
        );
        assert_eq!(
            inspect_library_process_internal(&dir, gate_dir.to_str().unwrap(), "upr", None)
                .unwrap()
                .process
                .reference_amount,
            Some(7.0)
        );
        assert_eq!(
            inspect_library_process_internal(&dir, gate_dir.to_str().unwrap(), "no-ref", None)
                .unwrap()
                .process
                .reference_amount,
            None
        );
        assert_eq!(
            inspect_library_process_internal(&dir, gate_dir.to_str().unwrap(), "no-loc-ok", None)
                .unwrap()
                .process
                .reference_amount,
            Some(3.5)
        );

        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "no-ref", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_REFERENCE_EXCHANGE_INVALID"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "null-ref", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_REFERENCE_EXCHANGE_INVALID"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "zero-ref", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_REFERENCE_EXCHANGE_INVALID"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "upr", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_UPR_REQUIRES_SOLVE"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "ref-no-unit", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_LCI_INCOMPLETE_EXCHANGES"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "unres-ft", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_LCI_INCOMPLETE_EXCHANGES"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "elem-no-amt", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_LCI_INCOMPLETE_EXCHANGES"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "elem-no-unit", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_LCI_INCOMPLETE_EXCHANGES"
        );
        assert!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "no-loc-ok", None).is_ok()
        );
        assert!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "proc-loc-fallback", None)
                .is_ok()
        );
        // Search hitting exact limit triggers early break.
        assert_eq!(
            search_library_processes(&dir, gate_dir.to_str().unwrap(), "multi", None, 1)
                .unwrap()
                .len(),
            1
        );
        // Duplicate process in same upsert triggers SQLite UNIQUE rollback branch.
        assert_eq!(
            upsert_library_processes(
                &dir,
                dir.join("dup-lib").to_str().unwrap(),
                &LibraryMetadataInput {
                    name: "dup".to_string(),
                    source_format: "tidas".to_string(),
                    license: "MIT".to_string(),
                    allow_export: true,
                    imported_at: None,
                },
                &[
                    make_p("dup-id", "01.00.000", "LCI", "CN", vec![]),
                    make_p("dup-id", "01.00.000", "LCI", "CN", vec![]),
                ],
            )
            .err()
            .unwrap()
            .code,
            "LIBRARY_WRITE_FAILED"
        );
        assert_eq!(
            inspect_library_process_internal(&dir, gate_dir.to_str().unwrap(), "multi", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_PROCESS_AMBIGUOUS"
        );
        assert_eq!(
            inspect_library_process_internal(&dir, gate_dir.to_str().unwrap(), "absent", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_PROCESS_NOT_FOUND"
        );
        assert_eq!(
            build_library_lci_artifact(&dir, gate_dir.to_str().unwrap(), "absent", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_PROCESS_NOT_FOUND"
        );
        assert_eq!(
            open_read_only_library_db(&dir, dir.join("missing").to_str().unwrap())
                .err()
                .unwrap()
                .code,
            "LIBRARY_NOT_FOUND"
        );

        // SQLite open failure (directory as db path), manifest write failure (directory as manifest.json), and schema error paths in search/inspect.
        let dir_as_db = dir.join("dir-as-db");
        fs::create_dir_all(dir_as_db.join("library.sqlite")).unwrap();
        assert_eq!(
            upsert_library_processes(
                &dir,
                dir_as_db.to_str().unwrap(),
                &LibraryMetadataInput {
                    name: "x".to_string(),
                    source_format: "tidas".to_string(),
                    license: "MIT".to_string(),
                    allow_export: true,
                    imported_at: None,
                },
                &[],
            )
            .err()
            .unwrap()
            .code,
            "LIBRARY_WRITE_FAILED"
        );
        let dir_as_manifest = dir.join("dir-as-manifest");
        fs::create_dir_all(dir_as_manifest.join("manifest.json")).unwrap();
        assert_eq!(
            upsert_library_processes(
                &dir,
                dir_as_manifest.to_str().unwrap(),
                &LibraryMetadataInput {
                    name: "x".to_string(),
                    source_format: "tidas".to_string(),
                    license: "MIT".to_string(),
                    allow_export: true,
                    imported_at: None,
                },
                &[],
            )
            .err()
            .unwrap()
            .code,
            "LIBRARY_WRITE_FAILED"
        );
        // Partial-schema DBs to exercise real SQLite query failure paths for fts, trigram, substring, inspect processes, and inspect exchanges.
        let corrupt_fts = dir.join("corrupt-fts");
        fs::create_dir_all(&corrupt_fts).unwrap();
        let c1 = Connection::open(corrupt_fts.join("library.sqlite")).unwrap();
        c1.execute_batch("CREATE TABLE dummy (x INT);").unwrap();
        drop(c1);
        assert_eq!(
            search_library_processes(&dir, corrupt_fts.to_str().unwrap(), "abc", None, 10)
                .err()
                .unwrap()
                .code,
            "LIBRARY_OPERATION_FAILED"
        );
        assert_eq!(
            inspect_library_process_internal(&dir, corrupt_fts.to_str().unwrap(), "x", None)
                .err()
                .unwrap()
                .code,
            "LIBRARY_OPERATION_FAILED"
        );

        let drop_trigram = dir.join("drop-trigram");
        copy_dir_all(&gate_dir, &drop_trigram);
        let c2 = Connection::open(drop_trigram.join("library.sqlite")).unwrap();
        c2.execute_batch("DROP TABLE processes_trigram;").unwrap();
        drop(c2);
        assert_eq!(
            search_library_processes(&dir, drop_trigram.to_str().unwrap(), "zzz", None, 10)
                .err()
                .unwrap()
                .code,
            "LIBRARY_OPERATION_FAILED"
        );

        let drop_exchanges = dir.join("drop-exchanges");
        copy_dir_all(&gate_dir, &drop_exchanges);
        let c3 = Connection::open(drop_exchanges.join("library.sqlite")).unwrap();
        c3.execute_batch("DROP TABLE exchanges;").unwrap();
        drop(c3);
        assert_eq!(
            inspect_library_process_internal(
                &dir,
                drop_exchanges.to_str().unwrap(),
                "no-ref",
                None
            )
            .err()
            .unwrap()
            .code,
            "LIBRARY_OPERATION_FAILED"
        );

        let drop_sub = dir.join("drop-sub");
        fs::create_dir_all(&drop_sub).unwrap();
        let c4 = Connection::open(drop_sub.join("library.sqlite")).unwrap();
        c4.execute_batch(SCHEMA_SQL).unwrap();
        c4.execute_batch("DROP TABLE processes; CREATE TABLE processes (rowid INTEGER PRIMARY KEY, process_id TEXT, version TEXT, library_id TEXT, name TEXT, name_zh TEXT, location TEXT, reference_year INT, reference_flow_name TEXT, reference_amount REAL, reference_unit TEXT, type_of_dataset TEXT);").unwrap();
        drop(c4);
        assert_eq!(
            search_library_processes(&dir, drop_sub.to_str().unwrap(), "a", None, 10)
                .err()
                .unwrap()
                .code,
            "LIBRARY_OPERATION_FAILED"
        );

        // Help, unknown subcommand suggestion (with & without matches), and missing/bad CLI options across all 5 actions.
        for args in [
            s(&[]),
            s(&["--help", "--json"]),
            s(&["import", "--help"]),
            s(&["search", "--help"]),
            s(&["inspect", "--help"]),
            s(&["export-lci", "--help"]),
            s(&["pull-tiangong", "--help"]),
            s(&["serch", "--json"]),
            s(&["zzzzz", "--json"]),
            s(&["search", "--bad-flag", "--json"]),
            s(&["import", "--json"]),
            s(&["import", "--input", src_zip.to_str().unwrap(), "--json"]),
            s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--name",
                " ",
                "--json",
            ]),
            s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--license",
                " ",
                "--json",
            ]),
            s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--from-format",
                " ",
                "--json",
            ]),
            s(&[
                "import",
                "--input",
                src_zip.to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--tidas-bin",
                " ",
                "--json",
            ]),
            s(&[
                "import",
                "--input",
                dir.join("missing.zip").to_str().unwrap(),
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--json",
            ]),
            s(&["search", "--json"]),
            s(&[
                "search",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--json",
            ]),
            s(&[
                "search",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--query",
                "a",
                "--location",
                " ",
                "--json",
            ]),
            s(&[
                "search",
                "--library-dir",
                dir.join("absent").to_str().unwrap(),
                "--query",
                "a",
                "--json",
            ]),
            s(&["inspect", "--json"]),
            s(&[
                "inspect",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--json",
            ]),
            s(&[
                "inspect",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--version",
                " ",
                "--json",
            ]),
            s(&[
                "inspect",
                "--library-dir",
                dir.join("absent").to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--json",
            ]),
            s(&["export-lci", "--json"]),
            s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--json",
            ]),
            s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--version",
                " ",
                "--json",
            ]),
            s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--json",
            ]),
            s(&[
                "export-lci",
                "--library-dir",
                lib_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--output",
                lci_out.to_str().unwrap(),
                "--json",
            ]),
            s(&[
                "export-lci",
                "--library-dir",
                gate_dir.to_str().unwrap(),
                "--process-id",
                "no-loc-ok",
                "--output",
                dir.join("no-skip.json").to_str().unwrap(),
                "--json",
            ]),
            s(&["pull-tiangong", "--json"]),
            s(&[
                "pull-tiangong",
                "--output-dir",
                dir.to_str().unwrap(),
                "--json",
            ]),
            s(&[
                "pull-tiangong",
                "--output-dir",
                dir.to_str().unwrap(),
                "--process-id",
                "p",
                "--version",
                " ",
                "--json",
            ]),
            s(&[
                "pull-tiangong",
                "--output-dir",
                dir.to_str().unwrap(),
                "--process-id",
                "p",
                "--name",
                " ",
                "--json",
            ]),
            s(&[
                "pull-tiangong",
                "--output-dir",
                dir.to_str().unwrap(),
                "--process-id",
                "p",
                "--json",
            ]),
        ] {
            let _ = run_library_command(&args, &ctx_ok);
        }
        // Import with empty tidas dir fails load_tidas_processes_from_dir; upsert into file blocker fails upsert_library_processes.
        let empty_stub = StubTidas {
            complete: true,
            src_tidas_dir: Some(empty_tidas.clone()),
        };
        let ctx_empty = LibraryCommandContext {
            tidas_runner: &empty_stub,
            ..ctx_ok
        };
        assert_eq!(
            run_library_command(
                &s(&[
                    "import",
                    "--input",
                    src_zip.to_str().unwrap(),
                    "--library-dir",
                    lib_dir.to_str().unwrap(),
                    "--json"
                ]),
                &ctx_empty,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "import",
                    "--input",
                    src_zip.to_str().unwrap(),
                    "--library-dir",
                    not_dir_file.join("sub").to_str().unwrap(),
                    "--json"
                ]),
                &ctx_ok,
            )
            .exit_code,
            2
        );

        let pull_env = BTreeMap::from([
            (
                "TIANGONG_LCA_API_BASE_URL".to_string(),
                "http://127.0.0.1:9999/functions/v1".to_string(),
            ),
            (
                "TIANGONG_LCA_AUTH_MODE".to_string(),
                "access-token".to_string(),
            ),
            ("TIANGONG_LCA_ACCESS_TOKEN".to_string(), "tok".to_string()),
            (
                "TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY".to_string(),
                "pk".to_string(),
            ),
        ]);
        let p_doc_clone = sample_process_doc(
            "p-lci",
            "01.00.000",
            "LCI result",
            json!([
                {
                    "@dataSetInternalID": 1,
                    "referenceToFlowDataSet": { "@refObjectId": "f-prod", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": 1
                },
                {
                    "@dataSetInternalID": 2,
                    "referenceToFlowDataSet": { "@refObjectId": "", "@version": "" },
                    "exchangeDirection": "Output",
                    "meanAmount": 1
                },
                {
                    "@dataSetInternalID": 3,
                    "referenceToFlowDataSet": { "@refObjectId": "f-prod", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": 1
                },
                {
                    "@dataSetInternalID": 4,
                    "referenceToFlowDataSet": { "@refObjectId": "f-missing", "@version": "01.00.000" },
                    "exchangeDirection": "Output",
                    "meanAmount": 1
                }
            ]),
        );
        let flow_prod_pull = flow_prod.clone();
        let fp_doc_pull = fp_doc.clone();
        let pull_http = StubHttp {
            handler: RefCell::new(Box::new(move |url: &str| {
                if url.contains("/auth/v1/user") {
                    return HttpResponse {
                        status: 200,
                        body: json!({"id": "u1", "role": "authenticated", "email": "a@b.c"})
                            .to_string(),
                    };
                }
                if url.contains("/processes") && url.contains("p-lci") {
                    return HttpResponse {
                        status: 200,
                        body: json!([{"id": "p-lci", "version": "01.00.000", "json": p_doc_clone}])
                            .to_string(),
                    };
                }
                if url.contains("/flows") && url.contains("f-prod") {
                    return HttpResponse {
                        status: 200,
                        body: json!([{"id": "f-prod", "version": "01.00.000", "json": flow_prod_pull}]).to_string(),
                    };
                }
                if url.contains("/flowproperties") && url.contains("fp-1") {
                    return HttpResponse {
                        status: 200,
                        body: json!([{"id": "fp-1", "version": "01.00.000", "json": fp_doc_pull}])
                            .to_string(),
                    };
                }
                if url.contains("/unitgroups") && url.contains("ug-1") {
                    return HttpResponse {
                        status: 200,
                        body: json!([{"id": "ug-1", "version": "01.00.000", "json": ug_doc}])
                            .to_string(),
                    };
                }
                HttpResponse {
                    status: 200,
                    body: "[]".to_string(),
                }
            })),
        };
        let ctx_pull = LibraryCommandContext {
            cwd: &dir,
            env: &pull_env,
            offline: false,
            is_windows: false,
            package_root: None,
            tidas_runner: &ok_tidas,
            http_transport: &pull_http,
        };
        let pull_dir = dir.join("pulled");
        let r_pull = run_library_command(
            &s(&[
                "pull-tiangong",
                "--output-dir",
                pull_dir.to_str().unwrap(),
                "--process-id",
                "p-lci",
                "--process-id",
                "p-lci",
                "--json",
            ]),
            &ctx_pull,
        );
        assert_eq!(r_pull.exit_code, 0, "{}", r_pull.stdout);
        // Not found process, multi-id + version rejected, empty process-id rejected, offline rejected.
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    "missing",
                    "--json"
                ]),
                &ctx_pull
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    "a,b",
                    "--version",
                    "01.00.000",
                    "--json"
                ]),
                &ctx_pull
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    " , ",
                    "--json"
                ]),
                &ctx_pull
            )
            .exit_code,
            2
        );
        let ctx_offline = LibraryCommandContext {
            offline: true,
            ..ctx_pull
        };
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    "p-lci",
                    "--json"
                ]),
                &ctx_offline
            )
            .exit_code,
            69
        );
        // pull-tiangong with unwritable output-dir fails upsert cleanly.
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    not_dir_file.join("sub").to_str().unwrap(),
                    "--process-id",
                    "p-lci",
                    "--json"
                ]),
                &ctx_pull
            )
            .exit_code,
            2
        );
        // pull-tiangong with invalid Supabase env fails runtime resolution cleanly.
        let bad_supa_env =
            BTreeMap::from([("TIANGONG_LCA_AUTH_MODE".to_string(), "bad".to_string())]);
        let ctx_bad_env = LibraryCommandContext {
            env: &bad_supa_env,
            ..ctx_pull
        };
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    "p-lci",
                    "--json"
                ]),
                &ctx_bad_env
            )
            .exit_code,
            1
        );
        // pull-tiangong failure branches on processes, invalid fetched process doc, flows, flowproperties, and unitgroups.
        for fail_path in ["/processes", "/flows", "/flowproperties", "/unitgroups"] {
            let p_c = p_lci.clone();
            let f_c = flow_prod.clone();
            let fp_c = fp_doc.clone();
            let fail_http = StubHttp {
                handler: RefCell::new(Box::new(move |url: &str| {
                    if url.contains("/auth/v1/user") {
                        return HttpResponse {
                            status: 200,
                            body: json!({"id": "u1", "role": "authenticated", "email": "a@b.c"})
                                .to_string(),
                        };
                    }
                    if url.contains(fail_path) {
                        return HttpResponse {
                            status: 500,
                            body: "{}".to_string(),
                        };
                    }
                    if url.contains("/processes") {
                        return HttpResponse {
                            status: 200,
                            body: json!([{"id": "p-lci", "version": "01.00.000", "json": p_c}])
                                .to_string(),
                        };
                    }
                    if url.contains("/flows") {
                        return HttpResponse {
                            status: 200,
                            body: if url.contains("f-prod") {
                                json!([{"id": "f-prod", "version": "01.00.000", "json": f_c}])
                                    .to_string()
                            } else {
                                "[]".to_string()
                            },
                        };
                    }
                    HttpResponse {
                        status: 200,
                        body: json!([{"id": "fp-1", "version": "01.00.000", "json": fp_c}])
                            .to_string(),
                    }
                })),
            };
            let ctx_f = LibraryCommandContext {
                http_transport: &fail_http,
                ..ctx_pull
            };
            assert_eq!(
                run_library_command(
                    &s(&[
                        "pull-tiangong",
                        "--output-dir",
                        pull_dir.to_str().unwrap(),
                        "--process-id",
                        "p-lci",
                        "--json"
                    ]),
                    &ctx_f,
                )
                .exit_code,
                1
            );
        }
        let bad_proc_http = StubHttp {
            handler: RefCell::new(Box::new(|url: &str| {
                if url.contains("/auth/v1/user") {
                    HttpResponse {
                        status: 200,
                        body: json!({"id": "u1", "role": "authenticated", "email": "a@b.c"})
                            .to_string(),
                    }
                } else {
                    HttpResponse {
                        status: 200,
                        body: json!([{"id": "p-lci", "version": "01.00.000", "json": {"processDataSet": {}}}]).to_string(),
                    }
                }
            })),
        };
        let ctx_bad_proc = LibraryCommandContext {
            http_transport: &bad_proc_http,
            ..ctx_pull
        };
        assert_eq!(
            run_library_command(
                &s(&[
                    "pull-tiangong",
                    "--output-dir",
                    pull_dir.to_str().unwrap(),
                    "--process-id",
                    "p-lci",
                    "--json"
                ]),
                &ctx_bad_proc,
            )
            .exit_code,
            2
        );

        assert!(
            StubTidas {
                complete: true,
                src_tidas_dir: None
            }
            .run_with_stdin("tidas", &[], &dir, &env, b"{}")
            .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
