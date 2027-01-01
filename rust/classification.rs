use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, WarningRecord,
    attach_reply_template, command_failure, content_digest, format_utc_iso8601, next_cursor,
    optional_text, parse_strict_options, query_cursor, render_result, require_text, resolve_path,
    shell_argument, stringify_json, write_command_output, write_json_artifact,
    write_json_lines_artifact,
};
use crate::{CliResult, NextAction};

const STREAM_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassificationTarget {
    Class,
    Category,
    Location,
}

#[derive(Clone, Copy)]
struct CategoryConfig {
    type_name: &'static str,
    schema_file: &'static str,
    default_value_key: &'static str,
    target: ClassificationTarget,
    singleton_class: bool,
}

const CATEGORY_CONFIGS: &[CategoryConfig] = &[
    CategoryConfig {
        type_name: "contact",
        schema_file: "tidas_contacts_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "flow-elementary",
        schema_file: "tidas_flows_elementary_category.json",
        default_value_key: "@catId",
        target: ClassificationTarget::Category,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "flow-product",
        schema_file: "tidas_flows_product_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "flowproperty",
        schema_file: "tidas_flowproperties_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: true,
    },
    CategoryConfig {
        type_name: "lciamethod",
        schema_file: "tidas_lciamethods_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "location",
        schema_file: "tidas_locations_category.json",
        default_value_key: "@code",
        target: ClassificationTarget::Location,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "process",
        schema_file: "tidas_processes_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: false,
    },
    CategoryConfig {
        type_name: "source",
        schema_file: "tidas_sources_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: true,
    },
    CategoryConfig {
        type_name: "unitgroup",
        schema_file: "tidas_unitgroups_category.json",
        default_value_key: "@classId",
        target: ClassificationTarget::Class,
        singleton_class: true,
    },
];

const DATASET_ROOTS: &[(&str, &str)] = &[
    ("contactDataSet", "contactInformation"),
    ("flowDataSet", "flowInformation"),
    ("flowPropertyDataSet", "flowPropertiesInformation"),
    ("LCIAMethodDataSet", "LCIAMethodInformation"),
    ("lifeCycleModelDataSet", "lifeCycleModelInformation"),
    ("processDataSet", "processInformation"),
    ("sourceDataSet", "sourceInformation"),
    ("unitGroupDataSet", "unitGroupInformation"),
];

const FALLBACK_LOCATION_KEYS: &[&str] = &[
    "@location",
    "@subLocation",
    "impactLocation",
    "impactSubLocation",
    "interventionLocation",
    "interventionSubLocation",
    "intervensionSubLocation",
    "location",
    "locationOfSupply",
    "subLocation",
];

fn normalize_type(raw: &str) -> Result<CategoryConfig, AppError> {
    let trimmed = raw.trim();
    let mut dashed = String::with_capacity(trimmed.len());
    let mut prev_sep = false;
    for ch in trimmed.chars() {
        if ch == '_' || ch.is_whitespace() {
            if !prev_sep {
                dashed.push('-');
                prev_sep = true;
            }
        } else {
            dashed.extend(ch.to_lowercase());
            prev_sep = false;
        }
    }
    let compact = dashed.replace('-', "");
    let canonical = match dashed.as_str() {
        "contact" | "contacts" => Some("contact"),
        "elementary" | "elementary-flow" | "elementary-flows" | "flow-elementary" => {
            Some("flow-elementary")
        }
        "flow-product" | "flow-products" | "flows" | "product" | "product-flow"
        | "product-flows" => Some("flow-product"),
        "flowproperty" | "flowproperties" => Some("flowproperty"),
        "lcia" | "lciamethod" | "lciamethods" => Some("lciamethod"),
        "location" | "locations" => Some("location"),
        "process" | "processes" => Some("process"),
        "source" | "sources" => Some("source"),
        "unitgroup" | "unitgroups" => Some("unitgroup"),
        _ => match compact.as_str() {
            "elementaryflow" | "elementaryflows" | "flowelementary" => Some("flow-elementary"),
            "flowproduct" | "flowproducts" | "productflow" | "productflows" => Some("flow-product"),
            _ => None,
        },
    };
    let Some(name) = canonical else {
        return Err(AppError::cli(
            "CLASSIFICATION_TYPE_UNSUPPORTED",
            format!("Unsupported classification type: {raw}"),
            2,
        ));
    };
    Ok(*CATEGORY_CONFIGS
        .iter()
        .find(|cfg| cfg.type_name == name)
        .unwrap())
}

fn find_schemas_dir(cwd: &Path, package_root: Option<&Path>) -> Result<PathBuf, AppError> {
    if let Some(root) = package_root {
        let candidate = root.join("assets").join("tidas-schemas");
        if candidate.is_dir() {
            return Ok(candidate);
        }
    }
    let local = cwd.join("assets").join("tidas-schemas");
    if local.is_dir() {
        return Ok(local);
    }
    Err(AppError::cli(
        "TIDAS_SCHEMAS_NOT_FOUND",
        "Bundled TIDAS schemas were not found under assets/tidas-schemas.",
        2,
    ))
}

fn trim_token(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn first_non_empty(values: &[Option<&Value>]) -> Option<String> {
    for val in values {
        if let Some(found) = trim_token(*val) {
            return Some(found);
        }
    }
    None
}

fn const_text(value: Option<&Value>) -> Option<String> {
    trim_token(value?.as_object()?.get("const"))
}

fn json_scalar_to_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[derive(Clone)]
struct ClassificationEntry {
    level: i64,
    code: String,
    text: String,
    value_key: &'static str,
}

struct ClassificationNavigator {
    entries: Vec<ClassificationEntry>,
    index_by_code: HashMap<String, usize>,
    child_map: HashMap<String, Vec<usize>>,
    parent_map: HashMap<String, Option<usize>>,
}

fn collect_entries_from_node(
    node: &Value,
    default_value_key: &'static str,
    entries: &mut Vec<ClassificationEntry>,
) {
    if let Value::Array(items) = node {
        for item in items {
            collect_entries_from_node(item, default_value_key, entries);
        }
    } else if let Value::Object(map) = node {
        if let Some(props) = map.get("properties").and_then(Value::as_object) {
            let level_str = const_text(props.get("@level")).unwrap_or_else(|| "0".to_string());
            let value_key = ["@classId", "@catId", "@code"]
                .into_iter()
                .find(|k| const_text(props.get(*k)).is_some())
                .unwrap_or(default_value_key);
            if let (Ok(level), Some(code), Some(text)) = (
                level_str.parse::<i64>(),
                const_text(props.get(value_key)),
                const_text(props.get("#text")),
            ) {
                entries.push(ClassificationEntry {
                    level,
                    code,
                    text,
                    value_key,
                });
            }
        } else if let Some(c) = map.get("const").filter(|v| !v.is_null())
            && let Some(desc) = map.get("description").and_then(Value::as_str)
        {
            entries.push(ClassificationEntry {
                level: 0,
                code: json_scalar_to_string(c),
                text: desc.to_string(),
                value_key: "@code",
            });
        }
        for child in map.values() {
            if child.is_object() || child.is_array() {
                collect_entries_from_node(child, default_value_key, entries);
            }
        }
    }
}

fn load_navigator(
    schemas_dir: &Path,
    config: CategoryConfig,
) -> Result<ClassificationNavigator, AppError> {
    let schema_path = schemas_dir.join(config.schema_file);
    let raw = fs::read_to_string(&schema_path)
        .map_err(|_| AppError::cli("TIDAS_SCHEMAS_NOT_FOUND", "Could not read schema file.", 2))?;
    let document: Value = serde_json::from_str(&raw)
        .map_err(|_| AppError::cli("TIDAS_SCHEMAS_NOT_FOUND", "Schema file is invalid JSON.", 2))?;
    let mut entries = Vec::new();
    collect_entries_from_node(&document, config.default_value_key, &mut entries);

    let mut index_by_code = HashMap::with_capacity(entries.len());
    let mut child_map: HashMap<String, Vec<usize>> = HashMap::new();
    let mut parent_map: HashMap<String, Option<usize>> = HashMap::with_capacity(entries.len());
    let mut last_per_level: BTreeMap<i64, usize> = BTreeMap::new();

    for (idx, entry) in entries.iter().enumerate() {
        index_by_code.insert(entry.code.clone(), idx);
        if entry.level == 0 {
            child_map.entry(String::new()).or_default().push(idx);
            parent_map.insert(entry.code.clone(), None);
        } else {
            let parent_idx = (0..entry.level)
                .rev()
                .find_map(|lvl| last_per_level.get(&lvl).copied());
            if let Some(p_idx) = parent_idx {
                let p_code = entries[p_idx].code.clone();
                child_map.entry(p_code).or_default().push(idx);
                parent_map.insert(entry.code.clone(), Some(p_idx));
            }
        }
        last_per_level.insert(entry.level, idx);
    }

    Ok(ClassificationNavigator {
        entries,
        index_by_code,
        child_map,
        parent_map,
    })
}

fn path_for_code(nav: &ClassificationNavigator, code: &str) -> Vec<ClassificationEntry> {
    let Some(&start_idx) = nav.index_by_code.get(code) else {
        return Vec::new();
    };
    let mut chain = vec![nav.entries[start_idx].clone()];
    let mut current_code = nav.entries[start_idx].code.as_str();
    while let Some(Some(parent_idx)) = nav.parent_map.get(current_code) {
        let parent = &nav.entries[*parent_idx];
        chain.push(parent.clone());
        current_code = parent.code.as_str();
    }
    chain.reverse();
    chain
}

fn to_path_entry_json(entry: &ClassificationEntry) -> Value {
    let mut map = Map::new();
    map.insert("@level".to_string(), Value::String(entry.level.to_string()));
    map.insert(
        entry.value_key.to_string(),
        Value::String(entry.code.clone()),
    );
    map.insert("#text".to_string(), Value::String(entry.text.clone()));
    Value::Object(map)
}

fn class_code(value: &Value) -> Option<String> {
    let obj = value.as_object()?;
    first_non_empty(&[
        obj.get("@classId"),
        obj.get("@catId"),
        obj.get("@code"),
        obj.get("class_id"),
        obj.get("classId"),
        obj.get("cat_id"),
        obj.get("catId"),
        obj.get("code"),
    ])
}

fn collect_location_ref_keys_from_schema(
    value: &Value,
    segments: &mut Vec<String>,
    keys: &mut BTreeSet<String>,
) {
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                segments.push(i.to_string());
                collect_location_ref_keys_from_schema(item, segments, keys);
                segments.pop();
            }
        }
        Value::Object(map) => {
            if map.get("$ref").and_then(Value::as_str) == Some("tidas_locations_category.json") {
                let mut prop: Option<&str> = None;
                for i in 0..segments.len().saturating_sub(1) {
                    if segments[i] == "properties" {
                        prop = Some(&segments[i + 1]);
                    }
                }
                if let Some(p) = prop {
                    keys.insert(p.to_string());
                }
            }
            for (k, child) in map {
                segments.push(k.clone());
                collect_location_ref_keys_from_schema(child, segments, keys);
                segments.pop();
            }
        }
        _ => {}
    }
}

fn location_target_keys(schemas_dir: &Path) -> BTreeSet<String> {
    let mut keys: BTreeSet<String> = FALLBACK_LOCATION_KEYS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Ok(entries) = fs::read_dir(schemas_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(text) = fs::read_to_string(&path)
                && let Ok(doc) = serde_json::from_str::<Value>(&text)
            {
                let mut segments = Vec::new();
                collect_location_ref_keys_from_schema(&doc, &mut segments, &mut keys);
            }
        }
    }
    keys
}

pub fn unwrap_dataset_payload(row: &Value) -> &Value {
    let Some(obj) = row.as_object() else {
        return row;
    };
    for key in [
        "json_ordered",
        "jsonOrdered",
        "json",
        "payload",
        "flow",
        "process",
        "lifecyclemodel",
        "contact",
        "source",
        "unitgroup",
        "flowproperty",
    ] {
        if let Some(child) = obj.get(key)
            && child.is_object()
        {
            return child;
        }
    }
    row
}

fn unwrap_dataset_payload_mut(row: &mut Value) -> &mut Value {
    let selected = row.as_object().and_then(|obj| {
        [
            "json_ordered",
            "jsonOrdered",
            "json",
            "payload",
            "flow",
            "process",
            "lifecyclemodel",
            "contact",
            "source",
            "unitgroup",
            "flowproperty",
        ]
        .into_iter()
        .find(|k| obj.get(*k).is_some_and(Value::is_object))
    });
    if let Some(key) = selected {
        return row.as_object_mut().unwrap().get_mut(key).unwrap();
    }
    row
}

fn extract_row_meta(
    row: &Value,
) -> (
    Option<&'static str>,
    Option<&'static str>,
    Option<String>,
    Option<String>,
) {
    let payload = unwrap_dataset_payload(row);
    let descriptor = payload.as_object().and_then(|p| {
        DATASET_ROOTS
            .iter()
            .copied()
            .find(|(rk, _)| p.get(*rk).is_some_and(Value::is_object))
    });
    let (root_key, info_key) = match descriptor {
        Some((rk, ik)) => (Some(rk), Some(ik)),
        None => (None, None),
    };
    let root = root_key
        .and_then(|rk| payload.get(rk))
        .and_then(Value::as_object);
    let dsi = root
        .and_then(|r| info_key.and_then(|ik| r.get(ik)))
        .and_then(Value::as_object)
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(Value::as_object);
    let pub_own = root
        .and_then(|r| r.get("administrativeInformation"))
        .and_then(Value::as_object)
        .and_then(|a| a.get("publicationAndOwnership"))
        .and_then(Value::as_object);
    let row_obj = row.as_object();
    let id = first_non_empty(&[
        row_obj.and_then(|r| r.get("id")),
        dsi.and_then(|d| d.get("common:UUID")),
    ]);
    let version = first_non_empty(&[
        row_obj.and_then(|r| r.get("version")),
        pub_own.and_then(|p| p.get("common:dataSetVersion")),
    ]);
    (root_key, info_key, id, version)
}

pub fn for_each_dataset_row_input(
    cwd: &Path,
    input_path: &str,
    on_row: &mut dyn FnMut(Value, usize),
) -> Result<usize, AppError> {
    if input_path.trim().is_empty() {
        return Err(AppError::cli(
            "DATASET_INPUT_REQUIRED",
            "Missing required --input value.",
            2,
        ));
    }
    let resolved = resolve_path(cwd, input_path);
    let lower = resolved.to_string_lossy().to_lowercase();
    if lower.ends_with(".jsonl") {
        let file = File::open(&resolved).map_err(|_| {
            AppError::cli(
                "INPUT_NOT_FOUND",
                format!("Input file not found: {}", resolved.display()),
                2,
            )
        })?;
        let mut reader = BufReader::with_capacity(STREAM_BUFFER_BYTES, file);
        let mut line = String::new();
        let mut row_index = 0usize;
        loop {
            line.clear();
            let bytes = reader.read_line(&mut line).map_err(|err| {
                AppError::cli(
                    "INPUT_INVALID_JSONL",
                    format!(
                        "Input file contains invalid JSONL at line {}: {} ({err})",
                        row_index + 1,
                        resolved.display()
                    ),
                    2,
                )
            })?;
            if bytes == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
                AppError::cli(
                    "INPUT_INVALID_JSONL",
                    format!(
                        "Input file contains invalid JSONL at line {}: {}",
                        row_index + 1,
                        resolved.display()
                    ),
                    2,
                )
            })?;
            if !parsed.is_object() {
                return Err(AppError::cli(
                    "INPUT_INVALID_JSONL_ROW",
                    format!(
                        "Expected JSON object rows in JSONL input: {} (line {})",
                        resolved.display(),
                        row_index + 1
                    ),
                    2,
                ));
            }
            on_row(parsed, row_index);
            row_index += 1;
        }
        return Ok(row_index);
    }

    let text = fs::read_to_string(&resolved).map_err(|_| {
        AppError::cli(
            "INPUT_NOT_FOUND",
            format!("Input file not found: {}", resolved.display()),
            2,
        )
    })?;
    let parsed: Value = serde_json::from_str(&text).map_err(|_| {
        AppError::cli(
            "INPUT_INVALID_JSON",
            format!("Input file is not valid JSON: {}", resolved.display()),
            2,
        )
    })?;
    let rows: Vec<Value> = match parsed {
        Value::Object(mut map) => match map.remove("rows") {
            Some(Value::Array(items)) => items,
            other => {
                if let Some(v) = other {
                    map.insert("rows".to_string(), v);
                }
                vec![Value::Object(map)]
            }
        },
        Value::Array(items) => items,
        other => vec![other],
    };
    let count = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        if !row.is_object() {
            return Err(AppError::cli(
                "DATASET_INPUT_INVALID_ROW",
                format!(
                    "Expected JSON object rows in dataset input: {} (index {idx})",
                    resolved.display()
                ),
                2,
            ));
        }
        on_row(row, idx);
    }
    Ok(count)
}

#[derive(Clone)]
struct LocationTargetInfo {
    path: String,
    parent_path: String,
    segments: Vec<String>,
    value: String,
}

fn collect_location_targets(
    value: &Value,
    loc_keys: &BTreeSet<String>,
    segments: &mut Vec<String>,
    out: &mut Vec<LocationTargetInfo>,
) {
    match value {
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                segments.push(idx.to_string());
                collect_location_targets(item, loc_keys, segments, out);
                segments.pop();
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                segments.push(key.clone());
                if loc_keys.contains(key) {
                    if let Some(s) = child.as_str() {
                        let parent_path = segments[..segments.len() - 1].join(".");
                        out.push(LocationTargetInfo {
                            path: segments.join("."),
                            parent_path,
                            segments: segments.clone(),
                            value: s.trim().to_string(),
                        });
                    } else if let Some(text) = child
                        .as_object()
                        .and_then(|o| o.get("#text"))
                        .and_then(Value::as_str)
                    {
                        let parent_path = segments.join(".");
                        let mut leaf_segs = segments.clone();
                        leaf_segs.push("#text".to_string());
                        out.push(LocationTargetInfo {
                            path: leaf_segs.join("."),
                            parent_path,
                            segments: leaf_segs,
                            value: text.trim().to_string(),
                        });
                    }
                }
                collect_location_targets(child, loc_keys, segments, out);
                segments.pop();
            }
        }
        _ => {}
    }
}

fn set_value_at_segments(root: &mut Value, segments: &[String], new_val: Value) -> bool {
    let mut cursor = root;
    for seg in &segments[..segments.len() - 1] {
        if let Value::Array(arr) = cursor {
            let Ok(idx) = seg.parse::<usize>() else {
                return false;
            };
            let Some(next) = arr.get_mut(idx) else {
                return false;
            };
            cursor = next;
        } else if let Value::Object(map) = cursor {
            let Some(next) = map.get_mut(seg) else {
                return false;
            };
            cursor = next;
        } else {
            return false;
        }
    }
    let last = &segments[segments.len() - 1];
    if let Value::Object(map) = cursor {
        map.insert(last.clone(), new_val);
        true
    } else {
        false
    }
}

fn create_missing_location_target(
    payload: &mut Value,
    target_path: &str,
    loc_keys: &BTreeSet<String>,
) -> Option<LocationTargetInfo> {
    let segments: Vec<String> = target_path
        .split('.')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let last = segments.last()?;
    if !loc_keys.contains(last) {
        return None;
    }
    let mut cursor = payload;
    for seg in &segments[..segments.len() - 1] {
        let map = cursor.as_object_mut()?;
        if matches!(map.get(seg), None | Some(Value::Null)) {
            map.insert(seg.clone(), json!({}));
        }
        cursor = map.get_mut(seg).unwrap();
        if !cursor.is_object() {
            return None;
        }
    }
    let map = cursor.as_object()?;
    let existing = map.get(last);
    if !matches!(existing, None | Some(Value::Null)) && existing.and_then(Value::as_str) != Some("")
    {
        return None;
    }
    Some(LocationTargetInfo {
        path: target_path.to_string(),
        parent_path: segments[..segments.len() - 1].join("."),
        segments,
        value: String::new(),
    })
}

fn normalize_target_path(value: Option<&Value>) -> Option<String> {
    let raw = trim_token(value)?;
    if let Some(stripped) = raw.strip_prefix('/') {
        Some(
            stripped
                .split('/')
                .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
                .collect::<Vec<_>>()
                .join("."),
        )
    } else {
        Some(raw)
    }
}

fn normalize_path_from_classes(
    schemas_dir: &Path,
    config: CategoryConfig,
    classes: &Value,
) -> Result<Vec<Value>, AppError> {
    let raw_classes: Vec<&Value> = match classes {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![classes],
        _ => return Ok(Vec::new()),
    };
    if raw_classes.is_empty() {
        return Ok(Vec::new());
    }
    let Some(leaf_code) = class_code(raw_classes[raw_classes.len() - 1]) else {
        return Ok(Vec::new());
    };
    let nav = load_navigator(schemas_dir, config)?;
    let canonical = path_for_code(&nav, &leaf_code);
    let raw_codes: Vec<String> = raw_classes.iter().filter_map(|v| class_code(v)).collect();
    let canonical_codes: Vec<&str> = canonical.iter().map(|e| e.code.as_str()).collect();
    let raw_joined = raw_codes.join("/");
    let prefix_len = raw_codes.len().min(canonical_codes.len());
    let canon_joined = canonical_codes[..prefix_len].join("/");
    if raw_joined != canon_joined {
        return Ok(Vec::new());
    }
    Ok(canonical.iter().map(to_path_entry_json).collect())
}

fn normalize_path_from_decision(
    schemas_dir: &Path,
    config: CategoryConfig,
    decision: &Map<String, Value>,
) -> Result<Vec<Value>, AppError> {
    let explicit = decision
        .get("classes")
        .or_else(|| decision.get("classification_classes"))
        .or_else(|| {
            decision
                .get("classification")
                .and_then(Value::as_object)
                .and_then(|c| {
                    c.get("common:class")
                        .or_else(|| c.get("common:category"))
                        .or_else(|| c.get("classes"))
                })
        });
    if let Some(exp) = explicit {
        let path = normalize_path_from_classes(schemas_dir, config, exp)?;
        if !path.is_empty() {
            return Ok(path);
        }
    }
    if let Some(direct) = first_non_empty(&[
        decision.get("code"),
        decision.get("class_id"),
        decision.get("classId"),
        decision.get("cat_id"),
        decision.get("catId"),
        decision.get("leaf_code"),
        decision.get("leafCode"),
    ]) {
        let nav = load_navigator(schemas_dir, config)?;
        return Ok(path_for_code(&nav, &direct)
            .iter()
            .map(to_path_entry_json)
            .collect());
    }
    let labels = decision
        .get("classification_path")
        .or_else(|| decision.get("classificationPath"))
        .and_then(Value::as_array);
    let ids = decision
        .get("class_ids")
        .or_else(|| decision.get("classIds"))
        .and_then(Value::as_array);
    if let (Some(labels), Some(ids)) = (labels, ids)
        && !labels.is_empty()
        && labels.len() == ids.len()
    {
        let assembled = Value::Array(
            labels
                .iter()
                .zip(ids.iter())
                .enumerate()
                .map(|(i, (lbl, id))| {
                    json!({
                        "@level": i.to_string(),
                        "@classId": id,
                        "#text": lbl,
                    })
                })
                .collect(),
        );
        return normalize_path_from_classes(schemas_dir, config, &assembled);
    }
    Ok(Vec::new())
}

fn read_decisions(cwd: &Path, path_value: &str) -> Result<Vec<Map<String, Value>>, AppError> {
    if path_value.trim().is_empty() {
        return Err(AppError::cli(
            "CLASSIFICATION_DECISIONS_REQUIRED",
            "Missing required --decisions value.",
            2,
        ));
    }
    let resolved = resolve_path(cwd, path_value);
    if !resolved.exists() {
        return Err(AppError::cli(
            "CLASSIFICATION_DECISIONS_NOT_FOUND",
            format!(
                "Classification decisions file not found: {}",
                resolved.display()
            ),
            2,
        ));
    }
    let text = fs::read_to_string(&resolved).map_err(|_| {
        AppError::cli(
            "CLASSIFICATION_DECISIONS_NOT_FOUND",
            format!(
                "Classification decisions file not found: {}",
                resolved.display()
            ),
            2,
        )
    })?;
    if resolved
        .to_string_lossy()
        .to_lowercase()
        .ends_with(".jsonl")
    {
        let mut out = Vec::new();
        for (idx, line) in text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .enumerate()
        {
            let parsed: Value = serde_json::from_str(line).map_err(|_| {
                AppError::cli(
                    "CLASSIFICATION_DECISION_INVALID",
                    format!("Classification decision line {} is not an object.", idx + 1),
                    2,
                )
            })?;
            let Value::Object(obj) = parsed else {
                return Err(AppError::cli(
                    "CLASSIFICATION_DECISION_INVALID",
                    format!("Classification decision line {} is not an object.", idx + 1),
                    2,
                ));
            };
            out.push(obj);
        }
        return Ok(out);
    }
    let parsed: Value = serde_json::from_str(&text).map_err(|_| {
        AppError::cli(
            "INPUT_INVALID_JSON",
            format!("Input file is not valid JSON: {}", resolved.display()),
            2,
        )
    })?;
    let list = match parsed {
        Value::Array(items) => items,
        Value::Object(mut map) => {
            if let Some(Value::Array(items)) = map.remove("decisions") {
                items
            } else if let Some(Value::Array(items)) = map.remove("rows") {
                items
            } else {
                vec![Value::Object(map)]
            }
        }
        _ => Vec::new(),
    };
    Ok(list
        .into_iter()
        .filter_map(|v| match v {
            Value::Object(o) => Some(o),
            _ => None,
        })
        .collect())
}

fn blocker_json(
    code: &str,
    message: &str,
    decision_index: Option<usize>,
    row_index: Option<usize>,
    dataset_id: Option<&str>,
    dataset_version: Option<&str>,
) -> Value {
    let mut map = Map::new();
    map.insert("code".to_string(), json!(code));
    map.insert("message".to_string(), json!(message));
    if let Some(d) = decision_index {
        map.insert("decision_index".to_string(), json!(d));
    }
    if let Some(r) = row_index {
        map.insert("row_index".to_string(), json!(r));
    }
    if let Some(id) = dataset_id {
        map.insert("dataset_id".to_string(), json!(id));
    } else if row_index.is_some() || code != "classification_decision_target_missing" {
        map.insert("dataset_id".to_string(), Value::Null);
    }
    if let Some(ver) = dataset_version {
        map.insert("dataset_version".to_string(), json!(ver));
    } else if row_index.is_some() || code != "classification_decision_target_missing" {
        map.insert("dataset_version".to_string(), Value::Null);
    }
    Value::Object(map)
}

fn ensure_child_object<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    if !map.get(key).is_some_and(Value::is_object) {
        map.insert(key.to_string(), json!({}));
    }
    map.get_mut(key).unwrap().as_object_mut().unwrap()
}

fn get_or_create_classification_container<'a>(
    payload: &'a mut Value,
    root_key: &str,
    info_key: &str,
    config: CategoryConfig,
) -> Option<(&'a mut Map<String, Value>, &'static str, bool)> {
    let root = payload
        .as_object_mut()?
        .get_mut(root_key)?
        .as_object_mut()?;
    let info = root.get_mut(info_key)?.as_object_mut()?;
    let dsi = ensure_child_object(info, "dataSetInformation");
    let ci = ensure_child_object(dsi, "classificationInformation");
    if config.target == ClassificationTarget::Category {
        return Some((
            ensure_child_object(ci, "common:elementaryFlowCategorization"),
            "common:category",
            false,
        ));
    }
    if config.singleton_class && ci.get("common:classification").is_some_and(Value::is_array) {
        let arr = ci
            .get_mut("common:classification")
            .unwrap()
            .as_array_mut()
            .unwrap();
        if arr.len() != 1 || !arr[0].is_object() {
            return None;
        }
        return Some((arr[0].as_object_mut().unwrap(), "common:class", false));
    }
    Some((
        ensure_child_object(ci, "common:classification"),
        "common:class",
        config.singleton_class,
    ))
}

fn render_classification_maintenance_help() -> &'static str {
    "Usage:
  tiangong-lca dataset classification children --type <type> [options]
  tiangong-lca dataset classification path --type <type> --code <code> [options]
  tiangong-lca dataset classification audit --type location --input <file> [options]
  tiangong-lca dataset classification apply --input <file> --decisions <file> --out <file> [options]

Classification types:
  process, flow-product, flow-elementary, source, contact, unitgroup, flowproperty, lciamethod, location

Actions:
  children   List the next selectable children for a parent code. Omit --parent for top level.
  path       Resolve one schema code into the full root-to-leaf classification path.
  audit      Scan local rows for schema-derived location fields that are not valid TIDAS location codes.
  apply      Apply AI/human classification decisions to local TIDAS rows deterministically.

Options for children:
  --type <type>     Classification schema type
  --parent <code>   Parent code to inspect
  --query <text>    Filter direct children by code or label
  --limit <n>       Page size 1..100, default 20
  --cursor <token>  Continue the same content-bound selection
  --output <file>   Complete selected report
  --json            Print compact JSON

Options for path:
  --type <type>     Classification schema type
  --code <code>     Leaf or intermediate classification code
  --output <file>   Complete selected report
  --json            Print compact JSON

Options for audit:
  --type location   Audit schema-derived location values against tidas_locations_category.json
  --input <file>    Local rows as JSON or JSONL
  --out-dir <dir>   Optional artifact directory
  --json            Print compact JSON

Options for apply:
  --input <file>     Local rows as JSON or JSONL
  --decisions <file> JSON/JSONL decisions with row_index or dataset_id plus code/classes
  --out <file>       Output JSONL path for classified rows
  --type <type>      Default classification type when decisions omit category_type
  --out-dir <dir>    Artifact directory; defaults to the output file directory
  --json             Print compact JSON
  -h, --help

Decision contract:
  Decisions may target row_index or dataset_id. They may provide code, leaf_code, class_id, cat_id,
  or a classes/common:class/common:category path. The CLI normalizes the path against the bundled
  TIDAS schema copied from tidas-tools before writing it back. Location decisions use location
  target fields derived from the bundled TIDAS schemas, plus TIDAS LCIA geography fields; use
  --type location and target_path when a row contains more than one location field.

Outputs:
  - complete children/path report at --output; terminal context remains bounded
  - outputs/location-audit-findings.jsonl for audit
  - outputs/location-audit-report.json for audit
  - classified rows at --out for apply
  - outputs/classification-apply-evidence.jsonl
  - outputs/classification-apply-report.json"
}

fn run_audit_command(
    args: &[String],
    cwd: &Path,
    package_root: Option<&Path>,
    emit_json_stdout: bool,
) -> CliResult {
    let parsed = match parse_strict_options(
        args,
        &["help", "json", "input", "type", "out-dir"],
        &["help", "json"],
        &[],
        "Invalid dataset classification audit arguments.",
    ) {
        Ok(p) => p,
        Err(err) => {
            return crate::cli_failure("INVALID_ARGS", err.message, 2, emit_json_stdout, None);
        }
    };
    if parsed.flags.contains("help") {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_classification_maintenance_help()),
            stderr: String::new(),
        };
    }
    let result = (|| -> Result<Value, AppError> {
        let input_path = parsed.singles.get("input").cloned().unwrap_or_default();
        if input_path.is_empty() {
            return Err(AppError::cli(
                "CLASSIFICATION_AUDIT_INPUT_REQUIRED",
                "Missing required --input value.",
                2,
            ));
        }
        let type_arg = parsed
            .singles
            .get("type")
            .map(String::as_str)
            .unwrap_or("location");
        let config = normalize_type(type_arg)?;
        if config.type_name != "location" {
            return Err(AppError::cli(
                "CLASSIFICATION_AUDIT_TYPE_UNSUPPORTED",
                "dataset classification audit currently supports only --type location.",
                2,
            ));
        }
        let schemas_dir = find_schemas_dir(cwd, package_root)?;
        let nav = load_navigator(&schemas_dir, config)?;
        let loc_keys = location_target_keys(&schemas_dir);
        let mut findings = Vec::new();
        let mut blockers = Vec::new();
        let mut invalid_count = 0usize;
        let row_count = for_each_dataset_row_input(cwd, &input_path, &mut |row, idx| {
            let (_, _, id, version) = extract_row_meta(&row);
            let payload = unwrap_dataset_payload(&row);
            let mut segments = Vec::new();
            let mut targets = Vec::new();
            collect_location_targets(payload, &loc_keys, &mut segments, &mut targets);
            for target in targets {
                let entry = nav
                    .index_by_code
                    .get(&target.value)
                    .map(|&i| &nav.entries[i]);
                let status = if entry.is_some() { "valid" } else { "invalid" };
                findings.push(json!({
                    "row_index": idx,
                    "dataset_id": id,
                    "dataset_version": version,
                    "path": target.path,
                    "value": target.value,
                    "status": status,
                    "description": entry.map(|e| e.text.as_str()),
                }));
                if entry.is_none() {
                    invalid_count += 1;
                    blockers.push(blocker_json(
                        "location_code_invalid",
                        "Location value is not a code from the bundled TIDAS location schema.",
                        None,
                        Some(idx),
                        id.as_deref(),
                        version.as_deref(),
                    ));
                }
            }
        })?;
        let out_dir = parsed.singles.get("out-dir").map(|d| resolve_path(cwd, d));
        let mut report = Map::new();
        report.insert("schema_version".to_string(), json!(1));
        report.insert(
            "generated_at_utc".to_string(),
            json!(format_utc_iso8601(SystemTime::now())),
        );
        report.insert(
            "status".to_string(),
            json!(if invalid_count > 0 {
                "blocked"
            } else {
                "completed"
            }),
        );
        report.insert("command".to_string(), json!("dataset classification audit"));
        report.insert("category_type".to_string(), json!(config.type_name));
        report.insert("schema_file".to_string(), json!(config.schema_file));
        report.insert(
            "input_path".to_string(),
            json!(
                resolve_path(cwd, &input_path)
                    .to_string_lossy()
                    .into_owned()
            ),
        );
        report.insert(
            "counts".to_string(),
            json!({
                "rows": row_count,
                "location_targets": findings.len(),
                "valid": findings.len() - invalid_count,
                "invalid": invalid_count,
            }),
        );
        report.insert("findings".to_string(), Value::Array(findings.clone()));
        report.insert("blockers".to_string(), Value::Array(blockers));
        if let Some(dir) = out_dir {
            let findings_path = dir.join("outputs").join("location-audit-findings.jsonl");
            let report_path = dir.join("outputs").join("location-audit-report.json");
            report.insert(
                "files".to_string(),
                json!({
                    "findings": findings_path.to_string_lossy().into_owned(),
                    "report": report_path.to_string_lossy().into_owned(),
                }),
            );
            let value = Value::Object(report);
            write_json_lines_artifact(&findings_path, &findings)
                .and_then(|()| write_json_artifact(&report_path, &value, false))
                .map_err(|_| {
                    AppError::cli(
                        "ARTIFACT_WRITE_FAILED",
                        "Could not write classification audit artifacts.",
                        1,
                    )
                })?;
            return Ok(value);
        }
        Ok(Value::Object(report))
    })();
    match result {
        Ok(report) => CliResult {
            exit_code: if report["status"].as_str() == Some("blocked") {
                1
            } else {
                0
            },
            stdout: stringify_json(&report, parsed.flags.contains("json")),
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

fn run_apply_command(
    args: &[String],
    cwd: &Path,
    package_root: Option<&Path>,
    emit_json_stdout: bool,
) -> CliResult {
    let parsed = match parse_strict_options(
        args,
        &[
            "help",
            "json",
            "input",
            "decisions",
            "out",
            "type",
            "out-dir",
        ],
        &["help", "json"],
        &[],
        "Invalid dataset classification apply arguments.",
    ) {
        Ok(p) => p,
        Err(err) => {
            return crate::cli_failure("INVALID_ARGS", err.message, 2, emit_json_stdout, None);
        }
    };
    if parsed.flags.contains("help") {
        return CliResult {
            exit_code: 0,
            stdout: format!("{}\n", render_classification_maintenance_help()),
            stderr: String::new(),
        };
    }
    let result = (|| -> Result<Value, AppError> {
        let input_path = parsed.singles.get("input").cloned().unwrap_or_default();
        let decisions_path = parsed.singles.get("decisions").cloned().unwrap_or_default();
        let out_path_raw = parsed.singles.get("out").cloned().unwrap_or_default();
        if input_path.is_empty() {
            return Err(AppError::cli(
                "CLASSIFICATION_INPUT_REQUIRED",
                "Missing required --input value.",
                2,
            ));
        }
        if out_path_raw.is_empty() {
            return Err(AppError::cli(
                "CLASSIFICATION_OUT_REQUIRED",
                "Missing required --out value.",
                2,
            ));
        }
        let fallback_type = match parsed.singles.get("type") {
            Some(t) => Some(normalize_type(t)?),
            None => None,
        };
        let schemas_dir = find_schemas_dir(cwd, package_root)?;
        let loc_keys = location_target_keys(&schemas_dir);

        struct PreparedRow {
            index: usize,
            row: Value,
            root_key: Option<&'static str>,
            info_key: Option<&'static str>,
            id: Option<String>,
            version: Option<String>,
        }
        let mut rows = Vec::new();
        for_each_dataset_row_input(cwd, &input_path, &mut |row, idx| {
            let (root_key, info_key, id, version) = extract_row_meta(&row);
            rows.push(PreparedRow {
                index: idx,
                row,
                root_key,
                info_key,
                id,
                version,
            });
        })?;
        let raw_decisions = read_decisions(cwd, &decisions_path)?;
        let total_decisions = raw_decisions.len();
        let mut blockers = Vec::new();
        let mut evidence = Vec::new();

        for (decision_index, decision) in raw_decisions.iter().enumerate() {
            let raw_row_idx = decision
                .get("row_index")
                .or_else(|| decision.get("rowIndex"));
            let valid_row_index: Option<usize> = match raw_row_idx {
                Some(Value::Number(n)) => n.as_u64().and_then(|v| usize::try_from(v).ok()),
                Some(Value::String(s)) => s.trim().parse::<usize>().ok(),
                _ => None,
            };
            let dataset_id = first_non_empty(&[
                decision.get("dataset_id"),
                decision.get("datasetId"),
                decision.get("id"),
                decision.get("uuid"),
            ]);
            let dataset_version = first_non_empty(&[
                decision.get("dataset_version"),
                decision.get("datasetVersion"),
                decision.get("version"),
            ]);
            let raw_type = first_non_empty(&[
                decision.get("category_type"),
                decision.get("categoryType"),
                decision.get("classification_type"),
                decision.get("classificationType"),
                decision.get("type"),
            ]);
            let category_config = match raw_type {
                Some(t) => Some(normalize_type(&t)?),
                None => fallback_type,
            };
            if valid_row_index.is_none() && dataset_id.is_none() {
                blockers.push(blocker_json(
                    "classification_decision_target_missing",
                    "Classification decision must target row_index or dataset_id.",
                    Some(decision_index),
                    None,
                    None,
                    None,
                ));
                continue;
            }
            let Some(cfg) = category_config else {
                blockers.push(blocker_json(
                    "classification_decision_type_missing",
                    "Classification decision must provide a category_type or the command must pass --type.",
                    Some(decision_index),
                    valid_row_index,
                    dataset_id.as_deref(),
                    dataset_version.as_deref(),
                ));
                continue;
            };
            let path_entries = normalize_path_from_decision(&schemas_dir, cfg, decision)?;
            if path_entries.is_empty() {
                blockers.push(blocker_json(
                    "classification_decision_path_invalid",
                    "Classification decision must resolve to a valid path in the bundled TIDAS category schema.",
                    Some(decision_index),
                    valid_row_index,
                    dataset_id.as_deref(),
                    dataset_version.as_deref(),
                ));
                continue;
            }
            let target_path = normalize_target_path(
                decision
                    .get("target_path")
                    .or_else(|| decision.get("targetPath"))
                    .or_else(|| decision.get("field_path"))
                    .or_else(|| decision.get("fieldPath"))
                    .or_else(|| decision.get("location_path"))
                    .or_else(|| decision.get("locationPath"))
                    .or_else(|| decision.get("json_pointer"))
                    .or_else(|| decision.get("jsonPointer")),
            );
            let basis = trim_token(decision.get("basis"));
            let ev = decision.get("evidence").cloned().unwrap_or(Value::Null);

            let matched_indices: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    if let Some(ri) = valid_row_index {
                        return r.index == ri;
                    }
                    if dataset_id.is_none() || r.id != dataset_id {
                        return false;
                    }
                    dataset_version.is_none() || r.version == dataset_version
                })
                .map(|(i, _)| i)
                .collect();
            if matched_indices.len() != 1 {
                blockers.push(blocker_json(
                    if matched_indices.is_empty() {
                        "classification_target_not_found"
                    } else {
                        "classification_target_ambiguous"
                    },
                    if matched_indices.is_empty() {
                        "Classification decision did not match an input row."
                    } else {
                        "Classification decision matched more than one input row."
                    },
                    Some(decision_index),
                    valid_row_index,
                    dataset_id.as_deref(),
                    dataset_version.as_deref(),
                ));
                continue;
            }
            let row = &mut rows[matched_indices[0]];
            if cfg.target == ClassificationTarget::Location {
                let code = path_entries.last().and_then(class_code);
                let payload = unwrap_dataset_payload_mut(&mut row.row);
                let mut segs = Vec::new();
                let mut all_targets = Vec::new();
                collect_location_targets(payload, &loc_keys, &mut segs, &mut all_targets);
                let mut matched_targets: Vec<LocationTargetInfo> =
                    if let Some(tp) = target_path.as_deref() {
                        let matching: Vec<_> = all_targets
                            .into_iter()
                            .filter(|t| t.path == tp || t.parent_path == tp)
                            .collect();
                        if !matching.is_empty() {
                            matching
                        } else {
                            create_missing_location_target(payload, tp, &loc_keys)
                                .into_iter()
                                .collect()
                        }
                    } else {
                        all_targets
                    };
                let Some(loc_code) = code.filter(|_| matched_targets.len() == 1) else {
                    blockers.push(blocker_json(
                        if matched_targets.is_empty() {
                            "location_target_not_found"
                        } else {
                            "location_target_ambiguous"
                        },
                        if matched_targets.is_empty() {
                            "Location decision did not match a location field in the input row."
                        } else {
                            "Location decision matched more than one location field; provide target_path."
                        },
                        Some(decision_index),
                        Some(row.index),
                        row.id.as_deref(),
                        row.version.as_deref(),
                    ));
                    continue;
                };
                let target = matched_targets.remove(0);
                let previous = target.value.clone();
                let _ = set_value_at_segments(
                    payload,
                    &target.segments,
                    Value::String(loc_code.clone()),
                );
                evidence.push(json!({
                    "decision_index": decision_index,
                    "row_index": row.index,
                    "dataset_id": row.id,
                    "dataset_version": row.version,
                    "category_type": cfg.type_name,
                    "target_path": target.path,
                    "previous_location": previous,
                    "applied_location": loc_code,
                    "applied_location_path": path_entries,
                    "basis": basis,
                    "evidence": ev,
                }));
                continue;
            }

            let payload = unwrap_dataset_payload_mut(&mut row.row);
            let applied_prev = if let (Some(rk), Some(ik)) = (row.root_key, row.info_key)
                && let Some((container, val_key, singleton)) =
                    get_or_create_classification_container(payload, rk, ik, cfg)
                && (!singleton || path_entries.len() == 1)
            {
                let prev = container.get(val_key).cloned().unwrap_or(Value::Null);
                let next_val = if singleton {
                    path_entries[0].clone()
                } else {
                    Value::Array(path_entries.clone())
                };
                container.insert(val_key.to_string(), next_val);
                Some(prev)
            } else {
                None
            };
            let Some(previous) = applied_prev else {
                let msg = if cfg.singleton_class {
                    format!(
                        "{} classification requires an object with a single-node path or a single-entry array container; multiple named classifications are not selected automatically.",
                        cfg.type_name
                    )
                } else {
                    "Input row does not contain a supported classification container for this type."
                        .to_string()
                };
                blockers.push(blocker_json(
                    "classification_container_missing",
                    &msg,
                    Some(decision_index),
                    Some(row.index),
                    row.id.as_deref(),
                    row.version.as_deref(),
                ));
                continue;
            };
            evidence.push(json!({
                "decision_index": decision_index,
                "row_index": row.index,
                "dataset_id": row.id,
                "dataset_version": row.version,
                "category_type": cfg.type_name,
                "previous_classification": previous,
                "applied_classification": path_entries,
                "basis": basis,
                "evidence": ev,
            }));
        }

        let resolved_out = resolve_path(cwd, &out_path_raw);
        let out_dir = match parsed.singles.get("out-dir") {
            Some(d) => resolve_path(cwd, d),
            None => resolved_out.parent().unwrap_or(cwd).to_path_buf(),
        };
        let evidence_path = out_dir
            .join("outputs")
            .join("classification-apply-evidence.jsonl");
        let report_path = out_dir
            .join("outputs")
            .join("classification-apply-report.json");
        let payloads: Vec<Value> = rows
            .iter()
            .map(|r| unwrap_dataset_payload(&r.row).clone())
            .collect();
        let report = json!({
            "schema_version": 1,
            "generated_at_utc": format_utc_iso8601(SystemTime::now()),
            "status": if blockers.is_empty() { "completed" } else { "blocked" },
            "command": "dataset classification apply",
            "input_path": resolve_path(cwd, &input_path).to_string_lossy().into_owned(),
            "decisions_path": resolve_path(cwd, &decisions_path).to_string_lossy().into_owned(),
            "out_path": resolved_out.to_string_lossy().into_owned(),
            "default_category_type": fallback_type.map(|c| c.type_name),
            "counts": {
                "rows": rows.len(),
                "decisions": total_decisions,
                "applied": evidence.len(),
                "blockers": blockers.len(),
            },
            "blockers": blockers,
            "files": {
                "classified_rows": resolved_out.to_string_lossy().into_owned(),
                "evidence": evidence_path.to_string_lossy().into_owned(),
                "report": report_path.to_string_lossy().into_owned(),
            },
        });
        write_json_lines_artifact(&resolved_out, &payloads)
            .and_then(|()| write_json_lines_artifact(&evidence_path, &evidence))
            .and_then(|()| write_json_artifact(&report_path, &report, false))
            .map_err(|_| {
                AppError::cli(
                    "ARTIFACT_WRITE_FAILED",
                    "Could not write classification apply artifacts.",
                    1,
                )
            })?;
        Ok(report)
    })();
    match result {
        Ok(report) => CliResult {
            exit_code: if report["status"].as_str() == Some("blocked") {
                1
            } else {
                0
            },
            stdout: stringify_json(&report, parsed.flags.contains("json")),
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

pub fn run_classification_command(
    args: &[String],
    cwd: &Path,
    is_windows: bool,
    package_root: Option<&Path>,
    emit_json_stdout: bool,
) -> CliResult {
    let action = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str);
    if action == Some("audit") {
        return run_audit_command(&args[1..], cwd, package_root, emit_json_stdout);
    }
    if action == Some("apply") {
        return run_apply_command(&args[1..], cwd, package_root, emit_json_stdout);
    }

    let json_flag = args.iter().any(|a| a == "--json");
    let operation = match action {
        Some(act) => format!("dataset classification {act}"),
        None => "dataset classification".to_string(),
    };
    let mut value = CommandResult::new(&operation);

    let outcome = (|| -> Result<CliResult, AppError> {
        if let Some(act) = action
            && !matches!(act, "children" | "path")
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Select classification children or path.",
            ));
        }
        let mut allowed = vec!["help", "json"];
        if action.is_some() {
            allowed.extend(["type", "output", "force"]);
        }
        if action == Some("children") {
            allowed.extend(["parent", "query", "limit", "cursor"]);
        } else if action == Some("path") {
            allowed.push("code");
        }
        let parsed = parse_strict_options(
            if action.is_some() { &args[1..] } else { args },
            &allowed,
            &["help", "json", "force"],
            &[],
            "Unknown, duplicated or malformed classification option. Inspect --help.",
        )?;
        let help_manifest = json!({
            "schemaVersion": 1,
            "command": operation,
            "actions": ["children", "path"],
            "input": {
                "type": "TIDAS classification directory, including location",
                "children": "--parent, --query, --limit 1..100 (default 20), --cursor",
                "path": "--code",
            },
            "output": "Shared query result. --output writes the complete selected report; --force only replaces a separate local file.",
            "effects": "Read bundled classification assets only; no network or dataset mutation.",
            "scope": "Direct children or the exact selected code path, bound to local directory content. No class is automatically assigned.",
        });
        if action.is_none() || parsed.flags.contains("help") {
            return Ok(CliResult {
                exit_code: 0,
                stdout: if json_flag {
                    format!("{}\n", serde_json::to_string(&help_manifest).unwrap())
                } else {
                    "Usage:\n  tiangong-lca dataset classification children --type <type> [--parent <code>] [--query <text>] [--limit 1..100] [--cursor <opaque>]\n  tiangong-lca dataset classification path --type <type> --code <code>\n\nRead bundled classification directories, including location. No network or dataset mutation.\nUse --json for context and pagination; --output <file> saves the complete report.\n".to_string()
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
        let type_arg = require_text(parsed.singles.get("type"), "--type")?;
        let limit: usize = match parsed.singles.get("limit") {
            None => 20,
            Some(raw) => raw
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|&n| (1..=100).contains(&n))
                .ok_or_else(|| {
                    AppError::input("LIMIT_INVALID", "--limit must be an integer from 1 to 100.")
                })?,
        };
        let config = normalize_type(&type_arg)?;
        let schemas_dir = find_schemas_dir(cwd, package_root)?;
        let nav = load_navigator(&schemas_dir, config)?;
        let generated_at = format_utc_iso8601(SystemTime::now());

        let (report, selection_val, effective_input, is_blocked) = if action == Some("children") {
            let parent = optional_text(parsed.singles.get("parent"), "--parent")?;
            let query_raw = optional_text(parsed.singles.get("query"), "--query")?;
            let query_lower = query_raw.as_deref().map(str::to_lowercase);
            let parent_key = parent.as_deref().unwrap_or("");
            let parent_known = parent.is_none() || nav.index_by_code.contains_key(parent_key);
            let raw_children: Vec<&ClassificationEntry> = nav
                .child_map
                .get(parent_key)
                .map(|idxs| idxs.iter().map(|&i| &nav.entries[i]).collect())
                .unwrap_or_default();
            let filtered: Vec<&ClassificationEntry> = match query_lower.as_deref() {
                Some(q) => raw_children
                    .iter()
                    .copied()
                    .filter(|e| {
                        e.code.to_lowercase().contains(q) || e.text.to_lowercase().contains(q)
                    })
                    .collect(),
                None => raw_children.clone(),
            };
            let children_json: Vec<Value> = filtered
                .iter()
                .map(|entry| {
                    let path_json: Vec<Value> = path_for_code(&nav, &entry.code)
                        .iter()
                        .map(to_path_entry_json)
                        .collect();
                    json!({
                        "level": entry.level,
                        "code": entry.code,
                        "text": entry.text,
                        "value_key": entry.value_key,
                        "path": path_json,
                    })
                })
                .collect();
            let blockers = if parent_known {
                json!([])
            } else {
                json!([{
                    "code": "classification_parent_unknown",
                    "message": format!("Unknown parent code: {}", parent.as_deref().unwrap_or("")),
                }])
            };
            let rep = json!({
                "schema_version": 1,
                "generated_at_utc": generated_at,
                "status": if parent_known { "completed" } else { "blocked" },
                "command": "dataset classification children",
                "category_type": config.type_name,
                "schema_file": config.schema_file,
                "parent_code": parent,
                "query": query_lower,
                "counts": {
                    "children": raw_children.len(),
                    "returned": children_json.len(),
                },
                "children": children_json,
                "blockers": blockers,
            });
            let eff = json!({
                "type": type_arg,
                "parent": parsed.singles.get("parent").cloned(),
                "query": parsed.singles.get("query").cloned(),
            });
            (rep.clone(), rep["children"].clone(), eff, !parent_known)
        } else {
            let code = require_text(parsed.singles.get("code"), "--code")?;
            let path_json: Vec<Value> = path_for_code(&nav, &code)
                .iter()
                .map(to_path_entry_json)
                .collect();
            let found = !path_json.is_empty();
            let blockers = if found {
                json!([])
            } else {
                json!([{
                    "code": "classification_code_unknown",
                    "message": format!("Unknown classification code: {code}"),
                }])
            };
            let rep = json!({
                "schema_version": 1,
                "generated_at_utc": generated_at,
                "status": if found { "completed" } else { "blocked" },
                "command": "dataset classification path",
                "category_type": config.type_name,
                "schema_file": config.schema_file,
                "code": code,
                "path": path_json,
                "blockers": blockers,
            });
            let eff = json!({
                "type": type_arg,
                "code": parsed.singles.get("code").cloned(),
            });
            (rep.clone(), rep["path"].clone(), eff, !found)
        };

        let mut context = json!({
            "actor": { "status": "not_required" },
            "environment": "local",
            "observation": {
                "source": "bundled_classification",
                "time": report["generated_at_utc"],
            },
            "effectiveInput": effective_input,
            "directory": {
                "type": report["category_type"],
                "schemaFile": report["schema_file"],
                "selectionDigest": content_digest(&selection_val),
            },
        });
        value.data = report.clone();
        value.status = if is_blocked { "failed" } else { "completed" }.to_string();
        value.outcome = if is_blocked {
            "classification_not_found"
        } else {
            "classification_read"
        }
        .to_string();
        value.summary = if is_blocked {
            "Selected local classification code or parent was not found.".to_string()
        } else {
            "Selected local classification entries read; no dataset fields were assigned."
                .to_string()
        };
        if is_blocked {
            value.error = Some(CommandErrorBody {
                category: CommandErrorCategory::NotFoundOrNotVisible,
                code: "CLASSIFICATION_NOT_FOUND".to_string(),
                message: value.summary.clone(),
                http_status: None,
                service_code: None,
                timed_out: None,
            });
        }
        if action == Some("children") {
            let rows = report["children"].as_array().unwrap();
            let binding = json!({
                "type": type_arg,
                "parent": parsed.singles.get("parent").cloned(),
                "query": parsed.singles.get("query").cloned(),
                "limit": limit,
                "digest": content_digest(&report["children"]),
            });
            let offset = query_cursor(parsed.singles.get("cursor").map(String::as_str), &binding)?;
            let page: Vec<Value> = rows.iter().skip(offset).take(limit).cloned().collect();
            let has_more = offset + page.len() < rows.len();
            let next_cur = if has_more {
                Some(next_cursor(offset + page.len(), &binding))
            } else {
                None
            };
            let mut data_obj = report.as_object().unwrap().clone();
            let mut counts_obj = data_obj["counts"].as_object().unwrap().clone();
            counts_obj.insert("returned".to_string(), json!(page.len()));
            data_obj.insert("children".to_string(), Value::Array(page.clone()));
            data_obj.insert("counts".to_string(), Value::Object(counts_obj));
            value.data = Value::Object(data_obj);
            value.completeness = json!({
                "scope": "filtered_direct_children",
                "total": rows.len(),
                "returned": page.len(),
                "allDirectChildren": report["counts"]["children"],
                "hasMore": has_more,
                "nextCursor": next_cur,
                "snapshot": false,
                "contentBinding": binding["digest"],
            });
            context.as_object_mut().unwrap().insert(
                "defaultedInputs".to_string(),
                if parsed.singles.contains_key("limit") {
                    json!({})
                } else {
                    json!({ "limit": 20 })
                },
            );
            if let Some(cur) = next_cur {
                let mut cmd = format!(
                    "tiangong-lca dataset classification children --type {}",
                    shell_argument(&type_arg, is_windows)
                );
                if let Some(p) = parsed.singles.get("parent") {
                    cmd.push_str(&format!(" --parent {}", shell_argument(p, is_windows)));
                }
                if let Some(q) = parsed.singles.get("query") {
                    cmd.push_str(&format!(" --query {}", shell_argument(q, is_windows)));
                }
                cmd.push_str(&format!(
                    " --limit {limit} --cursor {} --json",
                    shell_argument(&cur, is_windows)
                ));
                value.next_actions.push(NextAction {
                    description: "Read the next page of this unchanged directory selection."
                        .to_string(),
                    command: cmd,
                });
            }
        } else {
            value.completeness = json!({
                "scope": "selected_code_path",
                "hasMore": false,
                "nextCursor": Value::Null,
            });
        }
        value.context = context;
        if let Some(out_file) = parsed.singles.get("output") {
            match write_command_output(cwd, out_file, &report, parsed.flags.contains("force")) {
                Ok(art) => value.artifacts.push(art),
                Err(_) => {
                    if value.status == "completed" {
                        value.status = "partial".to_string();
                    }
                    value.warnings.push(WarningRecord {
                        code: "OUTPUT_UNAVAILABLE".to_string(),
                        message:
                            "Classification facts preserved; complete report could not be written."
                                .to_string(),
                    });
                }
            }
        }
        let template = if value.status == "failed" {
            "command-failed"
        } else if value.status == "partial" {
            "partial-result"
        } else {
            "query-result"
        };
        attach_reply_template(&mut value, template, package_root);
        let code = if value.status == "completed" { 0 } else { 1 };
        Ok(render_result(&value, json_flag, code))
    })();

    match outcome {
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
                description: "Inspect local directory query options.".to_string(),
                command: "tiangong-lca dataset classification --help --json".to_string(),
            }];
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tg-cli-class-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    fn make_test_schemas(root: &Path) {
        let schemas = root.join("assets/tidas-schemas");
        fs::create_dir_all(&schemas).unwrap();
        fs::create_dir_all(root.join("assets/reply-templates")).unwrap();
        for tpl in ["query-result", "command-failed", "partial-result"] {
            fs::write(root.join(format!("assets/reply-templates/{tpl}.md")), "ok").unwrap();
        }
        fs::write(
            schemas.join("tidas_processes_category.json"),
            json!({
                "oneOf": [
                    { "properties": { "@level": { "const": "0" }, "@classId": { "const": "A" }, "#text": { "const": "Agriculture" } } },
                    { "properties": { "@level": { "const": "1" }, "@classId": { "const": "A1" }, "#text": { "const": "Crops" } } },
                    { "properties": { "@level": { "const": "1" }, "@classId": { "const": "A2" }, "#text": { "const": "Forestry" } } },
                    { "properties": { "@level": { "const": "0" }, "@classId": { "const": "B" }, "#text": { "const": "Mining" } } }
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            schemas.join("tidas_flows_elementary_category.json"),
            json!({
                "oneOf": [
                    { "properties": { "@level": { "const": "0" }, "@catId": { "const": "E0" }, "#text": { "const": "Emissions" } } },
                    { "properties": { "@level": { "const": "1" }, "@catId": { "const": "E1" }, "#text": { "const": "Air" } } }
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            schemas.join("tidas_sources_category.json"),
            json!({
                "oneOf": [
                    { "properties": { "@level": { "const": "0" }, "@classId": { "const": "S0" }, "#text": { "const": "Articles" } } },
                    { "properties": { "@level": { "const": "1" }, "@classId": { "const": "S1" }, "#text": { "const": "Journals" } } }
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            schemas.join("tidas_locations_category.json"),
            json!({
                "oneOf": [
                    { "const": "CN", "description": "China" },
                    { "const": "GLO", "description": "Global" },
                    { "const": 100, "description": "Numeric" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            schemas.join("tidas_processes.json"),
            json!({
                "properties": {
                    "customLoc": { "$ref": "tidas_locations_category.json" },
                    "arr": [{ "properties": { "nestedLoc": { "$ref": "tidas_locations_category.json" } } }]
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn classification_types_helpers_and_query_commands() {
        let dir = temp_dir("query");
        make_test_schemas(&dir);

        // All type aliases & unsupported.
        for (raw, expected) in [
            ("contacts", "contact"),
            ("elementary_flow", "flow-elementary"),
            ("elementaryflow", "flow-elementary"),
            ("product_flows", "flow-product"),
            ("productflow", "flow-product"),
            ("flowproperties", "flowproperty"),
            ("lcia", "lciamethod"),
            ("locations", "location"),
            ("processes", "process"),
            ("sources", "source"),
            ("unitgroups", "unitgroup"),
        ] {
            assert_eq!(normalize_type(raw).unwrap().type_name, expected);
        }
        assert_eq!(
            normalize_type("bogus").err().unwrap().code,
            "CLASSIFICATION_TYPE_UNSUPPORTED"
        );
        assert_eq!(
            normalize_type("  ").err().unwrap().code,
            "CLASSIFICATION_TYPE_UNSUPPORTED"
        );

        // Schema dir lookup: package_root, cwd fallback, missing.
        assert!(find_schemas_dir(&dir, Some(&dir)).is_ok());
        assert!(find_schemas_dir(&dir, None).is_ok());
        let empty = temp_dir("empty-schemas");
        assert_eq!(
            find_schemas_dir(&empty, Some(&empty)).unwrap_err().code,
            "TIDAS_SCHEMAS_NOT_FOUND"
        );

        // Broken schema file errors.
        let bad_dir = temp_dir("bad-schema");
        fs::create_dir_all(bad_dir.join("assets/tidas-schemas")).unwrap();
        assert_eq!(
            load_navigator(
                &bad_dir.join("assets/tidas-schemas"),
                normalize_type("process").unwrap()
            )
            .err()
            .unwrap()
            .code,
            "TIDAS_SCHEMAS_NOT_FOUND"
        );
        fs::write(
            bad_dir.join("assets/tidas-schemas/tidas_processes_category.json"),
            "{",
        )
        .unwrap();
        assert_eq!(
            load_navigator(
                &bad_dir.join("assets/tidas-schemas"),
                normalize_type("process").unwrap()
            )
            .err()
            .unwrap()
            .code,
            "TIDAS_SCHEMAS_NOT_FOUND"
        );

        // Help (text & json) + bad action + bad flags + force without output + bad limit.
        let h_txt = run_classification_command(&s(&["--help"]), &dir, false, Some(&dir), false);
        assert_eq!(h_txt.exit_code, 0);
        assert!(h_txt.stdout.contains("dataset classification children"));
        let h_json = run_classification_command(
            &s(&["children", "--help", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(h_json.exit_code, 0);
        assert!(
            h_json
                .stdout
                .contains("\"dataset classification children\"")
        );
        let bad_act =
            run_classification_command(&s(&["bogus", "--json"]), &dir, false, Some(&dir), true);
        assert_eq!(bad_act.exit_code, 2);
        let bad_opt = run_classification_command(
            &s(&["children", "--nope", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(bad_opt.exit_code, 2);
        let force_no_out = run_classification_command(
            &s(&["children", "--type", "process", "--force", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(force_no_out.exit_code, 2);
        let bad_lim = run_classification_command(
            &s(&["children", "--type", "process", "--limit", "101", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(bad_lim.exit_code, 2);

        // Children pagination with cursor + query + parent + output + output failure.
        let page1 = run_classification_command(
            &s(&[
                "children", "--type", "process", "--parent", "A", "--query", "r", "--limit", "1",
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(page1.exit_code, 0);
        let p1: Value = serde_json::from_str(&page1.stdout).unwrap();
        assert_eq!(p1["completeness"]["hasMore"], json!(true));
        let cur = p1["completeness"]["nextCursor"].as_str().unwrap();
        let page2 = run_classification_command(
            &s(&[
                "children", "--type", "process", "--parent", "A", "--query", "r", "--limit", "1",
                "--cursor", cur, "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(page2.exit_code, 0);
        let p2: Value = serde_json::from_str(&page2.stdout).unwrap();
        assert_eq!(p2["completeness"]["hasMore"], json!(false));

        // Top-level children without limit (default 20), output file write & conflict partial.
        let out_file = dir.join("children.json");
        let top = run_classification_command(
            &s(&[
                "children",
                "--type",
                "process",
                "--output",
                out_file.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(top.exit_code, 0);
        let partial = run_classification_command(
            &s(&[
                "children",
                "--type",
                "process",
                "--output",
                out_file.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(partial.exit_code, 1);
        assert!(partial.stdout.contains("\"partial\""));

        // Unknown parent -> blocked/failed (exit 1).
        let blocked_parent = run_classification_command(
            &s(&["children", "--type", "process", "--parent", "ZZZ", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(blocked_parent.exit_code, 1);
        assert!(blocked_parent.stdout.contains("CLASSIFICATION_NOT_FOUND"));

        // Path found + path not found + location numeric const.
        let p_ok = run_classification_command(
            &s(&["path", "--type", "process", "--code", "A1", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(p_ok.exit_code, 0);
        let p_ok_v: Value = serde_json::from_str(&p_ok.stdout).unwrap();
        assert_eq!(p_ok_v["data"]["path"].as_array().unwrap().len(), 2);

        let p_loc = run_classification_command(
            &s(&["path", "--type", "location", "--code", "100", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(p_loc.exit_code, 0);

        let p_miss = run_classification_command(
            &s(&["path", "--type", "process", "--code", "NOPE", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(p_miss.exit_code, 1);

        // Clean up.
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&empty);
        let _ = fs::remove_dir_all(&bad_dir);
    }

    #[test]
    fn classification_audit_apply_and_streaming_jsonl_cover_all_paths() {
        let dir = temp_dir("audit-apply");
        make_test_schemas(&dir);

        // Audit & apply help + arg errors.
        let ah =
            run_classification_command(&s(&["audit", "--help"]), &dir, false, Some(&dir), false);
        assert_eq!(ah.exit_code, 0);
        let ph =
            run_classification_command(&s(&["apply", "--help"]), &dir, false, Some(&dir), false);
        assert_eq!(ph.exit_code, 0);
        assert_eq!(
            run_classification_command(&s(&["audit", "--bad"]), &dir, false, Some(&dir), true)
                .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(&s(&["audit"]), &dir, false, Some(&dir), true).exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["audit", "--type", "process", "--input", "x.json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(&s(&["apply", "--bad"]), &dir, false, Some(&dir), true)
                .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(&s(&["apply"]), &dir, false, Some(&dir), true).exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["apply", "--input", "x.json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );

        // Streaming JSONL error cases + JSON structured inputs.
        let mut noop_row = |_: Value, _: usize| {};
        assert_eq!(
            for_each_dataset_row_input(&dir, " ", &mut noop_row)
                .unwrap_err()
                .code,
            "DATASET_INPUT_REQUIRED"
        );
        assert_eq!(
            for_each_dataset_row_input(&dir, "missing.jsonl", &mut noop_row)
                .unwrap_err()
                .code,
            "INPUT_NOT_FOUND"
        );
        let bad_jsonl = dir.join("bad.jsonl");
        fs::write(&bad_jsonl, "\n{bad\n").unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, bad_jsonl.to_str().unwrap(), &mut noop_row)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSONL"
        );
        let arr_jsonl = dir.join("arr.jsonl");
        fs::write(&arr_jsonl, "[1]\n").unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, arr_jsonl.to_str().unwrap(), &mut noop_row)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSONL_ROW"
        );
        let dir_jsonl = dir.join("dir.jsonl");
        fs::create_dir_all(&dir_jsonl).unwrap();
        assert!(
            for_each_dataset_row_input(&dir, dir_jsonl.to_str().unwrap(), &mut noop_row).is_err()
        );
        let bad_json = dir.join("bad.json");
        fs::write(&bad_json, "{").unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, bad_json.to_str().unwrap(), &mut noop_row)
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        let bad_json_row = dir.join("bad-row.json");
        fs::write(&bad_json_row, r#"{"rows":[1]}"#).unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, bad_json_row.to_str().unwrap(), &mut noop_row)
                .unwrap_err()
                .code,
            "DATASET_INPUT_INVALID_ROW"
        );
        let dir_json = dir.join("dir.json");
        fs::create_dir_all(&dir_json).unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, dir_json.to_str().unwrap(), &mut noop_row)
                .unwrap_err()
                .code,
            "INPUT_NOT_FOUND"
        );
        let arr_json = dir.join("arr.json");
        fs::write(&arr_json, r#"[{"a":1}]"#).unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, arr_json.to_str().unwrap(), &mut noop_row).unwrap(),
            1
        );
        assert_eq!(unwrap_dataset_payload(&json!(1)), &json!(1));
        let mut scalar = json!(1);
        assert_eq!(unwrap_dataset_payload_mut(&mut scalar), &json!(1));

        // Audit on JSONL with valid + invalid + #text + array location targets, with and without --out-dir.
        let rows_jsonl = dir.join("rows.jsonl");
        let row0 = json!({
            "json_ordered": {
                "processDataSet": {
                    "processInformation": {
                        "dataSetInformation": { "common:UUID": "u-1" },
                        "geography": {
                            "locationOfOperationSupplyOrProduction": { "@location": "CN" },
                            "subLocation": { "#text": "BAD_LOC" },
                            "list": [{ "customLoc": "GLO" }]
                        }
                    },
                    "administrativeInformation": {
                        "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                    }
                }
            }
        });
        let row1 = json!({
            "flowDataSet": {
                "flowInformation": { "dataSetInformation": { "common:UUID": "u-2" } },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let row2 = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": "u-3",
                        "classificationInformation": {
                            "common:classification": [{}]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let row3 = json!({
            "sourceDataSet": {
                "sourceInformation": {
                    "dataSetInformation": {
                        "common:UUID": "u-4",
                        "classificationInformation": {
                            "common:classification": [{}, {}]
                        }
                    }
                },
                "administrativeInformation": { "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" } }
            }
        });
        let row4 = json!({ "id": "u-dup", "version": "01.00.000", "other": {} });
        let row5 = json!({ "id": "u-dup", "version": "01.00.000", "other": {} });
        let all_rows = [&row0, &row1, &row2, &row3, &row4, &row5];
        fs::write(
            &rows_jsonl,
            all_rows
                .iter()
                .map(|r| serde_json::to_string(r).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();

        let audit_out = dir.join("audit-out");
        let a_blocked = run_classification_command(
            &s(&[
                "audit",
                "--type",
                "location",
                "--input",
                rows_jsonl.to_str().unwrap(),
                "--out-dir",
                audit_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(a_blocked.exit_code, 1);
        let a_val: Value = serde_json::from_str(&a_blocked.stdout).unwrap();
        assert_eq!(a_val["counts"]["rows"], json!(6));
        assert_eq!(a_val["counts"]["invalid"], json!(1));
        assert!(
            audit_out
                .join("outputs/location-audit-findings.jsonl")
                .is_file()
        );

        // Audit clean row (status completed -> exit 0, no out-dir).
        let clean_json = dir.join("clean.json");
        fs::write(
            &clean_json,
            json!({ "processDataSet": { "processInformation": { "geography": { "location": "CN" } } } })
                .to_string(),
        )
        .unwrap();
        let a_ok = run_classification_command(
            &s(&["audit", "--input", clean_json.to_str().unwrap(), "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(a_ok.exit_code, 0);

        // Audit artifact write failure (out-dir points to a regular file).
        let bad_out = dir.join("not-a-dir");
        fs::write(&bad_out, "x").unwrap();
        let a_werr = run_classification_command(
            &s(&[
                "audit",
                "--input",
                clean_json.to_str().unwrap(),
                "--out-dir",
                bad_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(a_werr.exit_code, 1);

        // read_decisions edge cases.
        assert_eq!(
            read_decisions(&dir, "").unwrap_err().code,
            "CLASSIFICATION_DECISIONS_REQUIRED"
        );
        assert_eq!(
            read_decisions(&dir, "missing-dec.json").unwrap_err().code,
            "CLASSIFICATION_DECISIONS_NOT_FOUND"
        );
        let dir_dec = dir.join("dir-dec.json");
        fs::create_dir_all(&dir_dec).unwrap();
        assert_eq!(
            read_decisions(&dir, dir_dec.to_str().unwrap())
                .unwrap_err()
                .code,
            "CLASSIFICATION_DECISIONS_NOT_FOUND"
        );
        let bad_dec_jsonl = dir.join("bad-dec.jsonl");
        fs::write(&bad_dec_jsonl, "{\n").unwrap();
        assert_eq!(
            read_decisions(&dir, bad_dec_jsonl.to_str().unwrap())
                .unwrap_err()
                .code,
            "CLASSIFICATION_DECISION_INVALID"
        );
        let arr_dec_jsonl = dir.join("arr-dec.jsonl");
        fs::write(&arr_dec_jsonl, "1\n").unwrap();
        assert_eq!(
            read_decisions(&dir, arr_dec_jsonl.to_str().unwrap())
                .unwrap_err()
                .code,
            "CLASSIFICATION_DECISION_INVALID"
        );
        let ok_dec_jsonl = dir.join("ok-dec.jsonl");
        fs::write(&ok_dec_jsonl, "{\"row_index\":0}\n").unwrap();
        assert_eq!(
            read_decisions(&dir, ok_dec_jsonl.to_str().unwrap())
                .unwrap()
                .len(),
            1
        );
        let bad_dec_json = dir.join("bad-dec.json");
        fs::write(&bad_dec_json, "{").unwrap();
        assert_eq!(
            read_decisions(&dir, bad_dec_json.to_str().unwrap())
                .unwrap_err()
                .code,
            "INPUT_INVALID_JSON"
        );
        for (name, body, expected) in [
            ("d1.json", r#"{"decisions":[{"a":1}]}"#, 1),
            ("d2.json", r#"{"rows":[{"a":1}]}"#, 1),
            ("d3.json", r#"{"a":1}"#, 1),
            ("d4.json", r#"123"#, 0),
        ] {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            assert_eq!(
                read_decisions(&dir, p.to_str().unwrap()).unwrap().len(),
                expected
            );
        }

        // Apply covering every decision shape & blocker branch.
        let decisions_file = dir.join("decisions.json");
        fs::write(
            &decisions_file,
            json!([
                // 0: valid process class via classification_path + class_ids
                { "row_index": 0, "category_type": "process", "classification_path": ["Agriculture", "Crops"], "class_ids": ["A", "A1"], "basis": "exact" },
                // 1: valid flow-elementary via classification.common:category
                { "dataset_id": "u-2", "dataset_version": "01.00.000", "category_type": "flow-elementary", "classification": { "common:category": [{ "@catId": "E0" }, { "@catId": "E1" }] } },
                // 2: valid singleton source array container (1 element)
                { "row_index": "2", "category_type": "source", "classes": { "@classId": "S0" } },
                // 3: singleton container failure (2-element array)
                { "row_index": 3, "category_type": "source", "code": "S0" },
                // 4: missing container (row 4 has no dataset root)
                { "row_index": 4, "category_type": "process", "code": "A" },
                // 5: target missing
                { "code": "A" },
                // 6: type missing (no fallback)
                { "row_index": 0, "code": "A" },
                // 7: invalid path (mismatched prefix)
                { "row_index": 0, "category_type": "process", "classes": [{ "@classId": "B" }, { "@classId": "A1" }] },
                // 8: invalid path (empty classes)
                { "row_index": 0, "category_type": "process", "classes": [] },
                // 9: invalid path (leaf without code)
                { "row_index": 0, "category_type": "process", "classes": [{}] },
                // 10: row not found
                { "dataset_id": "missing", "category_type": "process", "code": "A" },
                // 11: row ambiguous (u-dup matches rows 4 & 5)
                { "dataset_id": "u-dup", "category_type": "process", "code": "A" },
                // 12: location ambiguous (row 0 has 3 location fields)
                { "row_index": 0, "category_type": "location", "code": "CN" },
                // 13: location exact target_path via JSON pointer
                { "row_index": 0, "category_type": "location", "code": "GLO", "json_pointer": "/processDataSet/processInformation/geography/subLocation/#text" },
                // 14: location create missing target_path
                { "row_index": 1, "category_type": "location", "code": "CN", "target_path": "flowDataSet.geo.location" },
                // 15: location not found (non-location key)
                { "row_index": 1, "category_type": "location", "code": "CN", "target_path": "flowDataSet.geo.notALocKey" }
            ])
            .to_string(),
        )
        .unwrap();
        let out_applied = dir.join("applied.jsonl");
        let apply_res = run_classification_command(
            &s(&[
                "apply",
                "--input",
                rows_jsonl.to_str().unwrap(),
                "--decisions",
                decisions_file.to_str().unwrap(),
                "--out",
                out_applied.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(apply_res.exit_code, 1);
        let apply_val: Value = serde_json::from_str(&apply_res.stdout).unwrap();
        assert_eq!(apply_val["counts"]["applied"], json!(5));
        assert_eq!(apply_val["counts"]["blockers"], json!(11));

        // Clean apply with --type fallback + --out-dir (exit 0) + write error.
        let ok_dec = dir.join("ok-apply-dec.json");
        fs::write(
            &ok_dec,
            json!([{ "row_index": 0, "code": "A" }]).to_string(),
        )
        .unwrap();
        let ok_out = dir.join("ok-applied.jsonl");
        let ok_out_dir = dir.join("ok-apply-dir");
        let ok_apply = run_classification_command(
            &s(&[
                "apply",
                "--input",
                rows_jsonl.to_str().unwrap(),
                "--decisions",
                ok_dec.to_str().unwrap(),
                "--out",
                ok_out.to_str().unwrap(),
                "--type",
                "process",
                "--out-dir",
                ok_out_dir.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(ok_apply.exit_code, 0);

        let werr_apply = run_classification_command(
            &s(&[
                "apply",
                "--input",
                rows_jsonl.to_str().unwrap(),
                "--decisions",
                ok_dec.to_str().unwrap(),
                "--out",
                ok_out.to_str().unwrap(),
                "--type",
                "process",
                "--out-dir",
                bad_out.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(werr_apply.exit_code, 1);

        // Cover helper edge branches in set_value_at_segments and create_missing_location_target.
        let loc_keys = location_target_keys(&dir.join("assets/tidas-schemas"));
        let mut arr_root = json!([{"location": "X"}]);
        assert!(set_value_at_segments(
            &mut arr_root,
            &["0".to_string(), "location".to_string()],
            json!("CN")
        ));
        assert!(!set_value_at_segments(
            &mut arr_root,
            &["bad".to_string(), "location".to_string()],
            json!("CN")
        ));
        assert!(!set_value_at_segments(
            &mut arr_root,
            &["9".to_string(), "location".to_string()],
            json!("CN")
        ));
        let mut obj_root = json!({"a": 1, "existing": {"location": "CN"}});
        assert!(!set_value_at_segments(
            &mut obj_root,
            &["missing".to_string(), "x".to_string()],
            json!("CN")
        ));
        assert!(!set_value_at_segments(
            &mut obj_root,
            &["a".to_string(), "x".to_string()],
            json!("CN")
        ));
        assert!(!set_value_at_segments(
            &mut json!(1),
            &["x".to_string()],
            json!("CN")
        ));
        assert!(create_missing_location_target(&mut obj_root, "a.location", &loc_keys).is_none());
        assert!(
            create_missing_location_target(&mut obj_root, "existing.location", &loc_keys).is_none()
        );
        assert!(create_missing_location_target(&mut obj_root, "", &loc_keys).is_none());
        assert!(create_missing_location_target(&mut json!(1), "a.location", &loc_keys).is_none());
        assert!(create_missing_location_target(&mut json!(1), "location", &loc_keys).is_none());

        // Cover remaining edge branches across helpers, audit, apply, children, and path.
        assert_eq!(
            normalize_type("flow__product").unwrap().type_name,
            "flow-product"
        );
        assert!(const_text(Some(&json!(123))).is_none());
        assert!(class_code(&json!(123)).is_none());
        let mut odd_entries = Vec::new();
        collect_entries_from_node(&json!(1), "@classId", &mut odd_entries);
        collect_entries_from_node(
            &json!([
                {"properties": {"@classId": {"const": "X"}, "#text": {"const": "NoLevel"}}},
                {"properties": {"@level": {"const": "bad"}}},
                {"other": true}
            ]),
            "@classId",
            &mut odd_entries,
        );
        assert_eq!(odd_entries.len(), 1);
        let scalar_in = dir.join("scalar-in.json");
        fs::write(&scalar_in, "123").unwrap();
        let mut seen = 0usize;
        let mut count_row = |r: Value, _idx: usize| {
            let mut segs = Vec::new();
            let mut out = Vec::new();
            collect_location_targets(&r, &loc_keys, &mut segs, &mut out);
            seen += 1;
        };
        assert!(
            for_each_dataset_row_input(&dir, scalar_in.to_str().unwrap(), &mut count_row).is_err()
        );
        assert!(!set_value_at_segments(
            &mut json!(1),
            &["a".to_string(), "b".to_string()],
            json!(2)
        ));
        let odd_schema_dir = dir.join("odd-schemas");
        fs::create_dir_all(&odd_schema_dir).unwrap();
        fs::write(odd_schema_dir.join("notes.txt"), "skip").unwrap();
        fs::write(
            odd_schema_dir.join("orphan.json"),
            json!({
                "$ref": "tidas_locations_category.json",
                "items": [{"properties": {"@level": {"const": "2"}, "@classId": {"const": "O2"}, "#text": {"const": "Orphan"}}}]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            odd_schema_dir.join("tidas_processes_category.json"),
            json!([{"properties": {"@level": {"const": "2"}, "@classId": {"const": "O2"}, "#text": {"const": "Orphan"}}}]).to_string(),
        )
        .unwrap();
        assert!(load_navigator(&odd_schema_dir, normalize_type("process").unwrap()).is_ok());
        assert!(!location_target_keys(&odd_schema_dir).is_empty());
        assert!(!location_target_keys(&dir.join("no-such-schemas")).is_empty());

        // Non-array "rows" preserved in JSON input + non-string location value + scalar segment error.
        let non_arr_rows = dir.join("non-arr-rows.json");
        fs::write(
            &non_arr_rows,
            json!({"rows": 123, "location": 456}).to_string(),
        )
        .unwrap();
        assert_eq!(
            for_each_dataset_row_input(&dir, non_arr_rows.to_str().unwrap(), &mut count_row)
                .unwrap(),
            1
        );
        assert_eq!(seen, 1);

        // normalize_path_from_classes / normalize_path_from_decision / read_decisions / container edges.
        let proc_cfg = normalize_type("process").unwrap();
        let contact_cfg = normalize_type("contact").unwrap();
        let schemas_dir = dir.join("assets/tidas-schemas");
        assert!(
            normalize_path_from_classes(&schemas_dir, proc_cfg, &json!(123))
                .unwrap()
                .is_empty()
        );
        assert!(
            normalize_path_from_classes(&dir.join("missing"), proc_cfg, &json!({"@classId": "A"}))
                .is_err()
        );
        assert!(
            normalize_path_from_decision(
                &dir.join("missing"),
                proc_cfg,
                json!({"classification": {"classes": [{"@classId": "A"}]}})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            normalize_path_from_decision(
                &dir.join("missing"),
                proc_cfg,
                json!({"code": "A"}).as_object().unwrap()
            )
            .is_err()
        );
        let mixed_dec = dir.join("mixed-dec.json");
        fs::write(&mixed_dec, json!([123, {"code": "A"}]).to_string()).unwrap();
        assert_eq!(
            read_decisions(&dir, mixed_dec.to_str().unwrap())
                .unwrap()
                .len(),
            1
        );
        assert!(
            get_or_create_classification_container(
                &mut json!(1),
                "processDataSet",
                "processInformation",
                proc_cfg
            )
            .is_none()
        );
        assert!(
            get_or_create_classification_container(
                &mut json!({}),
                "processDataSet",
                "processInformation",
                proc_cfg
            )
            .is_none()
        );
        assert!(
            get_or_create_classification_container(
                &mut json!({"processDataSet": 1}),
                "processDataSet",
                "processInformation",
                proc_cfg
            )
            .is_none()
        );
        assert!(
            get_or_create_classification_container(
                &mut json!({"processDataSet": {}}),
                "processDataSet",
                "processInformation",
                proc_cfg
            )
            .is_none()
        );
        assert!(
            get_or_create_classification_container(
                &mut json!({"processDataSet": {"processInformation": 1}}),
                "processDataSet",
                "processInformation",
                proc_cfg
            )
            .is_none()
        );
        let mut missing_dsi =
            json!({"contactDataSet": {"contactInformation": {"dataSetInformation": "bad"}}});
        assert!(
            get_or_create_classification_container(
                &mut missing_dsi,
                "contactDataSet",
                "contactInformation",
                contact_cfg
            )
            .is_some()
        );
        let mut arr_singleton = json!({"contactDataSet": {"contactInformation": {"dataSetInformation": {"classificationInformation": {"common:classification": [{}]}}}}});
        assert!(
            get_or_create_classification_container(
                &mut arr_singleton,
                "contactDataSet",
                "contactInformation",
                contact_cfg
            )
            .is_some()
        );

        // Audit error paths: invalid type, missing schemas, invalid location schema, missing input file.
        let no_schemas = dir.join("empty-pkg");
        fs::create_dir_all(&no_schemas).unwrap();
        assert_eq!(
            run_classification_command(
                &s(&[
                    "audit",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--type",
                    "nope",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["audit", "--input", rows_jsonl.to_str().unwrap(), "--json"]),
                &no_schemas,
                false,
                Some(&no_schemas),
                true
            )
            .exit_code,
            2
        );
        let bad_schema_pkg = dir.join("bad-schema-pkg");
        fs::create_dir_all(bad_schema_pkg.join("assets/tidas-schemas")).unwrap();
        fs::write(
            bad_schema_pkg.join("assets/tidas-schemas/tidas_locations_category.json"),
            "{",
        )
        .unwrap();
        assert_eq!(
            run_classification_command(
                &s(&["audit", "--input", rows_jsonl.to_str().unwrap(), "--json"]),
                &bad_schema_pkg,
                false,
                Some(&bad_schema_pkg),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["audit", "--input", "missing-audit.json", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );

        // Apply error & singleton paths.
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--decisions",
                    ok_dec.to_str().unwrap(),
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--type",
                    "nope",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--decisions",
                    ok_dec.to_str().unwrap(),
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--json"
                ]),
                &no_schemas,
                false,
                Some(&no_schemas),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    "missing-in.json",
                    "--decisions",
                    ok_dec.to_str().unwrap(),
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--decisions",
                    "missing-dec.json",
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        let bad_type_dec = dir.join("bad-type-dec.json");
        fs::write(
            &bad_type_dec,
            json!([{"row_index": 0, "category_type": "nope", "code": "A"}]).to_string(),
        )
        .unwrap();
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--decisions",
                    bad_type_dec.to_str().unwrap(),
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        let bad_schema_dec = dir.join("bad-schema-dec.json");
        fs::write(
            &bad_schema_dec,
            json!([{"row_index": 0, "category_type": "location", "code": "CN"}]).to_string(),
        )
        .unwrap();
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    rows_jsonl.to_str().unwrap(),
                    "--decisions",
                    bad_schema_dec.to_str().unwrap(),
                    "--out",
                    ok_out.to_str().unwrap(),
                    "--json"
                ]),
                &bad_schema_pkg,
                false,
                Some(&bad_schema_pkg),
                true
            )
            .exit_code,
            2
        );
        // Source singleton single-node + multi-node (blocked) + out="/" fallback parent.
        let src_in = dir.join("source-in.json");
        fs::write(&src_in, json!({"sourceDataSet": {"sourceInformation": {"dataSetInformation": {"common:UUID": "s1"}}}}).to_string()).unwrap();
        let src_dec = dir.join("source-dec.json");
        fs::write(&src_dec, json!([{"row_index": 0, "category_type": "source", "code": "S0"}, {"row_index": 0, "category_type": "source", "code": "S1"}]).to_string()).unwrap();
        let src_out = dir.join("source-out.json");
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    src_in.to_str().unwrap(),
                    "--decisions",
                    src_dec.to_str().unwrap(),
                    "--out",
                    src_out.to_str().unwrap(),
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_classification_command(
                &s(&[
                    "apply",
                    "--input",
                    src_in.to_str().unwrap(),
                    "--decisions",
                    src_dec.to_str().unwrap(),
                    "--out",
                    "/",
                    "--json"
                ]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            1
        );

        // Children/path error paths + pagination with --parent and --query + failed path with failing --output.
        assert_eq!(
            run_classification_command(&s(&["children", "--json"]), &dir, false, Some(&dir), true)
                .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "nope", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "process", "--json"]),
                &no_schemas,
                false,
                Some(&no_schemas),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "location", "--json"]),
                &bad_schema_pkg,
                false,
                Some(&bad_schema_pkg),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "process", "--parent", " ", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "process", "--query", " ", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["path", "--type", "process", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_classification_command(
                &s(&["children", "--type", "process", "--cursor", "bad", "--json"]),
                &dir,
                false,
                Some(&dir),
                true
            )
            .exit_code,
            2
        );
        let pq = run_classification_command(
            &s(&[
                "children", "--type", "process", "--parent", "A", "--query", "a", "--limit", "1",
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(pq.exit_code, 0);
        let pq_plain = run_classification_command(
            &s(&["children", "--type", "process", "--limit", "1", "--json"]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(pq_plain.exit_code, 0);
        let failed_out = run_classification_command(
            &s(&[
                "path",
                "--type",
                "process",
                "--code",
                "NOPE",
                "--output",
                src_in.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            false,
            Some(&dir),
            true,
        );
        assert_eq!(failed_out.exit_code, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
