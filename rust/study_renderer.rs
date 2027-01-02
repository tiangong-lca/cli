use crate::envelope::AppError;
use crate::study_contract::{
    base64_std_encode, is_canonical_decimal, parse_rfc3339_ms, validate_method_view,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(crate) const STUDY_RENDERER_V1_ARCHIVE_SHA256: &str =
    "0eeb0ff800efed0936c221c5d68603c46d5362ff3aa1b36051c4308610a1f885";
pub(crate) const STUDY_RENDERER_V2_ARCHIVE_SHA256: &str =
    "dfbc7aa817996457b2d9a1c5c9d511f39c132e1523f9d1421a3ff1d74c7805fe";
pub(crate) const STUDY_RENDERER_V3_ARCHIVE_SHA256: &str =
    "3f195573d530d0342815114fb3e14a4856930270df2874883b364f1ea5bc9c58";

const STYLES_V1: &str = include_str!("../assets/study-renderer/v1/package/styles.css");
const BROWSER_V1: &str = include_str!("../assets/study-renderer/v1/package/browser-runtime.js");
const STYLES_V2: &str = include_str!("../assets/study-renderer/v2/package/styles.css");
const BROWSER_V2: &str = include_str!("../assets/study-renderer/v2/package/browser-runtime.js");
const STYLES_V3: &str = include_str!("../assets/study-renderer/v3/package/styles.css");
const BROWSER_V3: &str = include_str!("../assets/study-renderer/v3/package/browser-runtime.js");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StudyRendererVersion {
    V1,
    V2,
    V3,
}

impl StudyRendererVersion {
    pub(crate) fn artifact_hash(self) -> &'static str {
        match self {
            Self::V1 => STUDY_RENDERER_V1_ARCHIVE_SHA256,
            Self::V2 => STUDY_RENDERER_V2_ARCHIVE_SHA256,
            Self::V3 => STUDY_RENDERER_V3_ARCHIVE_SHA256,
        }
    }

    pub(crate) fn renderer_version(self) -> &'static str {
        match self {
            Self::V1 => "1.0.0",
            Self::V2 => "2.0.0",
            Self::V3 => "3.0.0",
        }
    }

    pub(crate) fn view_schema(self) -> &'static str {
        match self {
            Self::V1 => "lca.study-report-view.v1",
            Self::V2 => "lca.study-report-view.v2",
            Self::V3 => "lca.study-report-view.v3",
        }
    }

    fn styles(self) -> &'static str {
        match self {
            Self::V1 => STYLES_V1,
            Self::V2 => STYLES_V2,
            Self::V3 => STYLES_V3,
        }
    }

    fn browser_script(self) -> &'static str {
        match self {
            Self::V1 => BROWSER_V1,
            Self::V2 => BROWSER_V2,
            Self::V3 => BROWSER_V3,
        }
    }
}

fn view_err(path: &str) -> AppError {
    AppError::cli(
        "STUDY_EXPORT_RENDERER_MISMATCH",
        format!("Invalid report view at {path}"),
        1,
    )
}

fn req(cond: bool, path: &str) -> Result<(), AppError> {
    if cond { Ok(()) } else { Err(view_err(path)) }
}

fn req_record<'a>(
    value: &'a Value,
    keys: &[&str],
    path: &str,
) -> Result<&'a serde_json::Map<String, Value>, AppError> {
    let map = value.as_object().ok_or_else(|| view_err(path))?;
    req(
        map.len() == keys.len() && keys.iter().all(|k| map.contains_key(*k)),
        path,
    )?;
    Ok(map)
}

fn has_disallowed_control(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        (u <= 0x08) || u == 0x0b || u == 0x0c || (0x0e..=0x1f).contains(&u) || u == 0x7f
    })
}

fn req_text<'a>(
    value: &'a Value,
    path: &str,
    max: usize,
    unicode_chars: bool,
) -> Result<&'a str, AppError> {
    let s = value.as_str().ok_or_else(|| view_err(path))?;
    let len = if unicode_chars {
        s.chars().count()
    } else {
        s.encode_utf16().count()
    };
    req(len > 0 && len <= max && !has_disallowed_control(s), path)?;
    Ok(s)
}

pub(crate) fn is_study_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

fn req_id<'a>(value: &'a Value, path: &str) -> Result<&'a str, AppError> {
    let s = value.as_str().ok_or_else(|| view_err(path))?;
    req(is_study_id(s), path)?;
    Ok(s)
}

fn req_hash<'a>(value: &'a Value, path: &str) -> Result<&'a str, AppError> {
    let s = value.as_str().ok_or_else(|| view_err(path))?;
    req(
        s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
        path,
    )?;
    Ok(s)
}

fn is_dataset_version(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 9
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b'.'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[5] == b'.'
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
}

fn req_timestamp<'a>(value: &'a Value, path: &str) -> Result<&'a str, AppError> {
    let s = value.as_str().ok_or_else(|| view_err(path))?;
    req(parse_rfc3339_ms(s).is_some(), path)?;
    Ok(s)
}

fn req_choice<'a>(value: &'a Value, choices: &[&str], path: &str) -> Result<&'a str, AppError> {
    let s = value.as_str().ok_or_else(|| view_err(path))?;
    req(choices.contains(&s), path)?;
    Ok(s)
}

fn req_array<'a>(
    value: &'a Value,
    path: &str,
    max: usize,
    min: usize,
) -> Result<&'a [Value], AppError> {
    let arr = value.as_array().ok_or_else(|| view_err(path))?;
    req(arr.len() >= min && arr.len() <= max, path)?;
    Ok(arr)
}

fn req_texts(
    value: &Value,
    path: &str,
    max: usize,
    item_max: usize,
    unicode_chars: bool,
) -> Result<(), AppError> {
    for (i, item) in req_array(value, path, max, 0)?.iter().enumerate() {
        req_text(item, &format!("{path}/{i}"), item_max, unicode_chars)?;
    }
    Ok(())
}

fn req_unique_ids<'a>(
    value: &'a Value,
    path: &str,
    max: usize,
    min: usize,
) -> Result<Vec<&'a str>, AppError> {
    let arr = req_array(value, path, max, min)?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for (i, item) in arr.iter().enumerate() {
        let id = req_id(item, &format!("{path}/{i}"))?;
        req(seen.insert(id), path)?;
        out.push(id);
    }
    Ok(out)
}

fn req_method<'a>(
    value: &'a Value,
    path: &str,
    expanded: bool,
    unicode_chars: bool,
) -> Result<(&'a str, &'a str), AppError> {
    let keys: &[&str] = if expanded {
        &["id", "version", "name", "unit"]
    } else {
        &["id", "version"]
    };
    let map = req_record(value, keys, path)?;
    let id = req_id(&map["id"], &format!("{path}/id"))?;
    let ver = map["version"].as_str().ok_or_else(|| view_err(path))?;
    req(is_dataset_version(ver), path)?;
    if expanded {
        req_text(&map["name"], &format!("{path}/name"), 256, unicode_chars)?;
        req_text(&map["unit"], &format!("{path}/unit"), 128, unicode_chars)?;
    }
    Ok((id, ver))
}

fn is_positive_amount(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let (int_part, frac_part) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if int_part == "0" {
        frac_part.is_some_and(|f| {
            !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) && f.bytes().any(|b| b != b'0')
        })
    } else {
        !int_part.starts_with('0')
            && frac_part.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
    }
}

pub(crate) fn validate_report_view(
    version: StudyRendererVersion,
    input: &Value,
) -> Result<(), AppError> {
    let uc = version == StudyRendererVersion::V3;
    let top_keys: &[&str] = if version == StudyRendererVersion::V3 {
        &[
            "schemaVersion",
            "rendererVersion",
            "report",
            "definition",
            "runs",
            "facts",
            "sections",
            "tables",
            "charts",
            "citations",
            "assumptions",
            "cutoffs",
            "limitations",
            "snapshot",
            "methodAssessment",
        ]
    } else {
        &[
            "schemaVersion",
            "rendererVersion",
            "report",
            "definition",
            "runs",
            "facts",
            "sections",
            "tables",
            "charts",
            "citations",
            "assumptions",
            "cutoffs",
            "limitations",
            "snapshot",
        ]
    };
    let v = req_record(input, top_keys, "/")?;
    req(
        v["schemaVersion"].as_str() == Some(version.view_schema())
            && v["rendererVersion"].as_str() == Some(version.renderer_version()),
        "/version",
    )?;

    let report = req_record(
        &v["report"],
        &[
            "studyId",
            "reportRevisionId",
            "contentHash",
            "title",
            "generatedAt",
        ],
        "/report",
    )?;
    req_id(&report["studyId"], "/report/studyId")?;
    req_id(&report["reportRevisionId"], "/report/reportRevisionId")?;
    req_hash(&report["contentHash"], "/report/contentHash")?;
    req_text(&report["title"], "/report/title", 256, uc)?;
    req_timestamp(&report["generatedAt"], "/report/generatedAt")?;

    let def = req_record(
        &v["definition"],
        &["goal", "functionalUnit", "boundary", "methodRefs"],
        "/definition",
    )?;
    req_text(&def["goal"], "/definition/goal", 4096, uc)?;
    req_text(&def["boundary"], "/definition/boundary", 4096, uc)?;
    let fu = req_record(
        &def["functionalUnit"],
        &["amount", "unit", "referenceFlowId"],
        "/definition/functionalUnit",
    )?;
    req(
        fu["amount"].as_str().is_some_and(is_positive_amount),
        "/definition/functionalUnit/amount",
    )?;
    req_text(&fu["unit"], "/definition/functionalUnit/unit", 128, uc)?;
    req_id(
        &fu["referenceFlowId"],
        "/definition/functionalUnit/referenceFlowId",
    )?;

    let method_arr = req_array(&def["methodRefs"], "/definition/methodRefs", 32, 1)?;
    let mut methods: Vec<(&str, &str)> = Vec::with_capacity(method_arr.len());
    let mut method_ids = BTreeSet::new();
    for (i, m) in method_arr.iter().enumerate() {
        let pair = req_method(m, &format!("/definition/methodRefs/{i}"), true, uc)?;
        req(method_ids.insert(pair.0), "/definition/methodRefs")?;
        methods.push(pair);
    }

    let runs_arr = req_array(&v["runs"], "/runs", 32, 1)?;
    let mut run_ids = BTreeSet::new();
    for (i, item) in runs_arr.iter().enumerate() {
        let p = format!("/runs/{i}");
        let run = req_record(
            item,
            &[
                "runId",
                "scenarioRevisionId",
                "label",
                "inputHash",
                "profileId",
                "calculationContractRef",
            ],
            &p,
        )?;
        let rid = req_id(&run["runId"], &format!("{p}/runId"))?;
        req_id(
            &run["scenarioRevisionId"],
            &format!("{p}/scenarioRevisionId"),
        )?;
        req_id(&run["profileId"], &format!("{p}/profileId"))?;
        req_text(&run["label"], &format!("{p}/label"), 256, uc)?;
        req_hash(&run["inputHash"], &format!("{p}/inputHash"))?;
        let calc = req_record(
            &run["calculationContractRef"],
            &["kind", "schema", "sha256"],
            &format!("{p}/calculationContractRef"),
        )?;
        req(
            calc["kind"].as_str() == Some("calculation_contract")
                && calc["schema"].as_str() == Some("lca.calculation-contract.v1"),
            &format!("{p}/calculationContractRef"),
        )?;
        req_hash(
            &calc["sha256"],
            &format!("{p}/calculationContractRef/sha256"),
        )?;
        req(run_ids.insert(rid), "/runs")?;
    }

    struct FactMeta<'a> {
        id: &'a str,
        unit: &'a str,
        method: Option<(&'a str, &'a str)>,
    }
    let facts_arr = req_array(&v["facts"], "/facts", 2048, 1)?;
    let mut facts_meta: Vec<FactMeta<'_>> = Vec::with_capacity(facts_arr.len());
    let mut fact_ids = BTreeSet::new();
    for (i, item) in facts_arr.iter().enumerate() {
        let p = format!("/facts/{i}");
        let fact_keys: &[&str] = if version == StudyRendererVersion::V1 {
            &[
                "factId",
                "label",
                "runIds",
                "methodRef",
                "canonicalValue",
                "unit",
                "coverage",
                "provenance",
            ]
        } else {
            &[
                "factId",
                "label",
                "runIds",
                "methodRef",
                "canonicalValue",
                "unit",
                "coverage",
                "reasonCodes",
                "provenance",
            ]
        };
        let fact = req_record(item, fact_keys, &p)?;
        let fid = req_id(&fact["factId"], &format!("{p}/factId"))?;
        req_text(&fact["label"], &format!("{p}/label"), 1024, uc)?;
        let f_runs = req_unique_ids(&fact["runIds"], &format!("{p}/runIds"), 32, 1)?;
        req(
            f_runs.iter().all(|r| run_ids.contains(r)),
            &format!("{p}/runIds"),
        )?;
        let unit = req_text(&fact["unit"], &format!("{p}/unit"), 128, uc)?;
        let mref = if fact["methodRef"].is_null() {
            None
        } else {
            let sel = req_method(&fact["methodRef"], &format!("{p}/methodRef"), false, uc)?;
            req(methods.contains(&sel), &format!("{p}/methodRef"))?;
            Some(sel)
        };
        let is_null_val = fact["canonicalValue"].is_null();
        req(
            is_null_val
                || fact["canonicalValue"]
                    .as_str()
                    .is_some_and(is_canonical_decimal),
            &format!("{p}/canonicalValue"),
        )?;
        let cov = req_choice(
            &fact["coverage"],
            &["complete", "partial", "unknown"],
            &format!("{p}/coverage"),
        )?;
        if version == StudyRendererVersion::V1 {
            req(is_null_val == (cov == "unknown"), &format!("{p}/coverage"))?;
        } else {
            req(cov != "unknown" || is_null_val, &format!("{p}/coverage"))?;
            req_texts(
                &fact["reasonCodes"],
                &format!("{p}/reasonCodes"),
                32,
                128,
                uc,
            )?;
        }
        let method_source = version == StudyRendererVersion::V3
            && fact["provenance"]
                .as_object()
                .and_then(|m| m.get("type"))
                .and_then(Value::as_str)
                == Some("methodAssessmentFacts");
        let prov_keys: &[&str] = if method_source {
            &["type", "id", "contentHash", "sourceFactId"]
        } else {
            &["type", "id", "contentHash"]
        };
        let prov = req_record(&fact["provenance"], prov_keys, &format!("{p}/provenance"))?;
        let allowed_types: &[&str] = if method_source {
            &["methodAssessmentFacts"]
        } else {
            &["runResult", "analysisFacts"]
        };
        req_choice(
            &prov["type"],
            allowed_types,
            &format!("{p}/provenance/type"),
        )?;
        if method_source {
            req_id(
                &prov["sourceFactId"],
                &format!("{p}/provenance/sourceFactId"),
            )?;
        }
        req_id(&prov["id"], &format!("{p}/provenance/id"))?;
        req_hash(&prov["contentHash"], &format!("{p}/provenance/contentHash"))?;
        req(fact_ids.insert(fid), "/facts")?;
        facts_meta.push(FactMeta {
            id: fid,
            unit,
            method: mref,
        });
    }

    let citations_arr = req_array(&v["citations"], "/citations", 2048, 0)?;
    let mut citation_ids = BTreeSet::new();
    for (i, item) in citations_arr.iter().enumerate() {
        let p = format!("/citations/{i}");
        let c = req_record(
            item,
            &[
                "citationId",
                "label",
                "sourceType",
                "identity",
                "version",
                "contentHash",
            ],
            &p,
        )?;
        let cid = req_id(&c["citationId"], &format!("{p}/citationId"))?;
        req_text(&c["label"], &format!("{p}/label"), 256, uc)?;
        let st = req_choice(
            &c["sourceType"],
            &["datasetRevision", "releaseFinalResult", "document"],
            &format!("{p}/sourceType"),
        )?;
        req_id(&c["identity"], &format!("{p}/identity"))?;
        let ver = req_text(&c["version"], &format!("{p}/version"), 128, uc)?;
        if st == "datasetRevision" {
            req(is_dataset_version(ver), &format!("{p}/version"))?;
        }
        if !c["contentHash"].is_null() {
            req_hash(&c["contentHash"], &format!("{p}/contentHash"))?;
        }
        req(citation_ids.insert(cid), "/citations")?;
    }

    let sections_arr = req_array(&v["sections"], "/sections", 32, 0)?;
    let mut section_ids = BTreeSet::new();
    for (i, item) in sections_arr.iter().enumerate() {
        let p = format!("/sections/{i}");
        let sec = req_record(
            item,
            &["sectionId", "title", "paragraphs", "factIds", "citationIds"],
            &p,
        )?;
        let sid = req_id(&sec["sectionId"], &format!("{p}/sectionId"))?;
        req_text(&sec["title"], &format!("{p}/title"), 256, uc)?;
        req_texts(&sec["paragraphs"], &format!("{p}/paragraphs"), 32, 2048, uc)?;
        let fids = req_unique_ids(&sec["factIds"], &format!("{p}/factIds"), 256, 0)?;
        req(
            fids.iter().all(|f| fact_ids.contains(f)),
            &format!("{p}/factIds"),
        )?;
        let cids = req_unique_ids(&sec["citationIds"], &format!("{p}/citationIds"), 64, 0)?;
        req(
            cids.iter().all(|c| citation_ids.contains(c)),
            &format!("{p}/citationIds"),
        )?;
        req(section_ids.insert(sid), "/sections")?;
    }

    for (kind, id_key, max_facts) in [("tables", "tableId", 2048usize), ("charts", "chartId", 64)] {
        let arr = req_array(&v[kind], &format!("/{kind}"), 32, 0)?;
        let mut seen = BTreeSet::new();
        for (i, item) in arr.iter().enumerate() {
            let p = format!("/{kind}/{i}");
            let entry = req_record(item, &[id_key, "title", "factIds"], &p)?;
            let eid = req_id(&entry[id_key], &format!("{p}/{id_key}"))?;
            req_text(&entry["title"], &format!("{p}/title"), 256, uc)?;
            let selected =
                req_unique_ids(&entry["factIds"], &format!("{p}/factIds"), max_facts, 1)?;
            req(
                selected.iter().all(|f| fact_ids.contains(f)),
                &format!("{p}/factIds"),
            )?;
            if kind == "charts" {
                let first = facts_meta.iter().find(|f| f.id == selected[0]).unwrap();
                for fid in &selected {
                    let f = facts_meta.iter().find(|m| m.id == *fid).unwrap();
                    req(
                        f.unit == first.unit && f.method == first.method,
                        &format!("{p}/methodRef"),
                    )?;
                }
            }
            req(seen.insert(eid), &format!("/{kind}"))?;
        }
    }

    req_texts(&v["assumptions"], "/assumptions", 128, 8192, uc)?;
    req_texts(&v["cutoffs"], "/cutoffs", 512, 2048, uc)?;
    req_texts(&v["limitations"], "/limitations", 64, 2048, uc)?;
    req(
        !v["limitations"].as_array().unwrap().is_empty(),
        "/limitations",
    )?;

    let snap = req_record(
        &v["snapshot"],
        &[
            "validity",
            "checkedAt",
            "review",
            "reviewIds",
            "finalization",
        ],
        "/snapshot",
    )?;
    req_choice(
        &snap["validity"],
        &["current", "superseded", "withdrawn", "unknown"],
        "/snapshot/validity",
    )?;
    req_timestamp(&snap["checkedAt"], "/snapshot/checkedAt")?;
    let rev = req_choice(
        &snap["review"],
        &["unreviewed", "reviewed"],
        "/snapshot/review",
    )?;
    let rev_ids = req_unique_ids(&snap["reviewIds"], "/snapshot/reviewIds", 64, 0)?;
    req(
        (rev == "reviewed") == !rev_ids.is_empty(),
        "/snapshot/reviewIds",
    )?;
    req_choice(
        &snap["finalization"],
        &["not_finalized", "finalized"],
        "/snapshot/finalization",
    )?;

    if version == StudyRendererVersion::V3 {
        validate_method_view(input).map_err(|_| view_err("/methodAssessment"))?;
    }

    req(
        serde_json::to_string(input).unwrap().len() <= 2_000_000,
        "/size",
    )?;
    Ok(())
}

pub(crate) fn validate_render_context(input: &Value) -> Result<(), AppError> {
    let v = req_record(
        input,
        &["exportId", "projectionHash", "verificationAtGeneration"],
        "/context",
    )?;
    req_id(&v["exportId"], "/context/exportId")?;
    req_hash(&v["projectionHash"], "/context/projectionHash")?;
    req_choice(
        &v["verificationAtGeneration"],
        &["unverified", "verified_by_trusted_exporter"],
        "/context/verificationAtGeneration",
    )?;
    Ok(())
}

pub(crate) fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn evidence_disclosure(title: &str, escaped_evidence: &str) -> String {
    format!(
        "<div class=\"evidence-disclosure\"><details><summary>{}</summary>{escaped_evidence}</details><div class=\"print-evidence\">{escaped_evidence}</div></div>",
        escape_html(title)
    )
}

fn render_evidence_value(value: &Value) -> String {
    match value {
        Value::Null => "<span class=\"unavailable\">Not supplied (null)</span>".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => escape_html(&n.to_string()),
        Value::String(s) => escape_html(s),
        Value::Array(arr) => {
            if arr.is_empty() {
                "<span>None supplied (empty list)</span>".to_string()
            } else {
                let items: String = arr
                    .iter()
                    .map(|e| format!("<li>{}</li>", render_evidence_value(e)))
                    .collect();
                format!("<ol>{items}</ol>")
            }
        }
        Value::Object(map) => {
            let items: String = map
                .iter()
                .map(|(k, v)| {
                    format!(
                        "<dt>{}</dt><dd>{}</dd>",
                        escape_html(k),
                        render_evidence_value(v)
                    )
                })
                .collect();
            format!("<dl class=\"method-evidence\">{items}</dl>")
        }
    }
}

fn fact_value(fact: &Value, version: StudyRendererVersion) -> String {
    match fact["canonicalValue"].as_str() {
        None => match version {
            StudyRendererVersion::V1 => "Unknown".to_string(),
            StudyRendererVersion::V2 | StudyRendererVersion::V3 => "No numeric value".to_string(),
        },
        Some(s) => escape_html(s),
    }
}

fn fact_reasons(fact: &Value) -> String {
    let arr = fact["reasonCodes"].as_array().unwrap();
    if arr.is_empty() {
        return String::new();
    }
    let joined = arr
        .iter()
        .map(|v| escape_html(v.as_str().unwrap()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("<br><span class=\"reference\">Reason codes: {joined}</span>")
}

fn fact_details(fact: &Value, version: StudyRendererVersion) -> String {
    let runs = fact["runIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| escape_html(r.as_str().unwrap()))
        .collect::<Vec<_>>()
        .join(", ");
    let method_str = if fact["methodRef"].is_null() {
        if version == StudyRendererVersion::V1 {
            "No LCIA method (activity or inventory fact)".to_string()
        } else {
            "No LCIA method".to_string()
        }
    } else {
        format!(
            "Method {} @ {}",
            escape_html(fact["methodRef"]["id"].as_str().unwrap()),
            escape_html(fact["methodRef"]["version"].as_str().unwrap())
        )
    };
    let prov = &fact["provenance"];
    let source_fact_html = if version == StudyRendererVersion::V3 {
        prov.get("sourceFactId")
            .and_then(Value::as_str)
            .map(|sf| format!("<br>Source fact {}", escape_html(sf)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let body = format!(
        "<p>Fact {}<br>Runs {runs}<br>{method_str}<br>Source {} {}<br>SHA-256 {}{source_fact_html}</p>",
        escape_html(fact["factId"].as_str().unwrap()),
        escape_html(prov["type"].as_str().unwrap()),
        escape_html(prov["id"].as_str().unwrap()),
        escape_html(prov["contentHash"].as_str().unwrap()),
    );
    if version == StudyRendererVersion::V3 {
        evidence_disclosure("Evidence", &body)
    } else {
        format!("<details><summary>Evidence</summary>{body}</details>")
    }
}

fn fact_table(
    facts_all: &[Value],
    title: &str,
    fact_ids: &[&str],
    dom_key: &str,
    version: StudyRendererVersion,
) -> String {
    let facts: Vec<&Value> = fact_ids
        .iter()
        .map(|id| {
            facts_all
                .iter()
                .find(|f| f["factId"].as_str() == Some(*id))
                .unwrap()
        })
        .collect();
    let e_dom = escape_html(dom_key);
    let e_title = escape_html(title);
    let rows: String = facts
        .iter()
        .map(|fact| {
            let label = escape_html(fact["label"].as_str().unwrap());
            let unit = escape_html(fact["unit"].as_str().unwrap());
            let cov = fact["coverage"].as_str().unwrap();
            let cov_text = match cov {
                "partial" => "Characterized subtotal · incomplete coverage",
                "unknown" => "Unknown · no numeric claim",
                _ => "Complete coverage",
            };
            let fv = fact_value(fact, version);
            let fr = if version == StudyRendererVersion::V1 {
                String::new()
            } else {
                fact_reasons(fact)
            };
            let fd = fact_details(fact, version);
            if version == StudyRendererVersion::V3 {
                format!(
                    "<tr data-label=\"{label}\"><th scope=\"row\">{label}</th><td class=\"value\" data-print-label=\"Value and unit\">{fv}<br>{unit}{fr}</td><td data-print-label=\"Coverage\"><span class=\"coverage {cov}\">{cov_text}</span></td><td data-print-label=\"Provenance\">{fd}</td></tr>"
                )
            } else {
                format!(
                    "<tr data-label=\"{label}\"><th scope=\"row\">{label}</th><td class=\"value\">{fv}<br>{unit}{fr}</td><td><span class=\"coverage {cov}\">{cov_text}</span></td><td>{fd}</td></tr>"
                )
            }
        })
        .collect();
    format!(
        "<section id=\"table-{e_dom}\" data-report-table><h2>{e_title}</h2><div class=\"controls\"><label>Filter facts<input type=\"search\" placeholder=\"Label, value, unit or source\" aria-controls=\"rows-{e_dom}\"></label><label>Order<select aria-label=\"Order\" aria-controls=\"rows-{e_dom}\"><option value=\"original\">Report order</option><option value=\"ascending\">Label A to Z</option><option value=\"descending\">Label Z to A</option></select></label><span role=\"status\" aria-live=\"polite\">{} of {} facts shown</span></div><div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"{e_title}\"><table><caption>Supplied result facts; values are preserved without rounding</caption><thead><tr><th scope=\"col\">Fact</th><th scope=\"col\">Value and unit</th><th scope=\"col\">Coverage</th><th scope=\"col\">Provenance</th></tr></thead><tbody id=\"rows-{e_dom}\">{rows}</tbody></table></div></section>",
        facts.len(),
        facts.len()
    )
}

fn format_js_number(n: f64) -> String {
    crate::envelope::format_ecma_f64(n)
}

fn render_chart(facts_all: &[Value], spec: &Value, version: StudyRendererVersion) -> String {
    let fids: Vec<&str> = spec["factIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let facts: Vec<&Value> = fids
        .iter()
        .map(|id| {
            facts_all
                .iter()
                .find(|f| f["factId"].as_str() == Some(*id))
                .unwrap()
        })
        .collect();
    let values: Vec<Option<f64>> = facts
        .iter()
        .map(|fact| {
            let s = fact["canonicalValue"].as_str()?;
            let n = s.parse::<f64>().unwrap();
            if n.is_finite() && (n != 0.0 || s == "0") {
                Some(n)
            } else {
                None
            }
        })
        .collect();
    let maximum = values
        .iter()
        .map(|v| v.unwrap_or(0.0).abs())
        .fold(0.0f64, f64::max);
    let rows: String = facts
        .iter()
        .enumerate()
        .map(|(i, fact)| {
            let val = values[i];
            let width = match val {
                None => 0.0,
                Some(_) if maximum == 0.0 => 0.0,
                Some(v) => (v.abs() / maximum) * 144.0,
            };
            let label = escape_html(fact["label"].as_str().unwrap());
            let unit = escape_html(fact["unit"].as_str().unwrap());
            let cov = escape_html(fact["coverage"].as_str().unwrap());
            let fv = fact_value(fact, version);
            let shape = match val {
                None => "<span>Not plottable at this display range</span>".to_string(),
                Some(v) if v != 0.0 && width < 0.5 => {
                    "<span>Not plottable at this display range</span>".to_string()
                }
                Some(v) => {
                    let x = if v < 0.0 { 150.0 - width } else { 150.0 };
                    let fill = if v < 0.0 { "#8b4b06" } else { "#126c68" };
                    format!(
                        "<svg viewBox=\"0 0 300 24\" role=\"img\" aria-label=\"{label}: {fv} {unit}\"><path d=\"M150 0V24\" stroke=\"#829ba8\"/><rect x=\"{}\" y=\"4\" width=\"{}\" height=\"16\" rx=\"2\" fill=\"{fill}\"/></svg>",
                        format_js_number(x),
                        format_js_number(width),
                    )
                }
            };
            format!(
                "<div class=\"chart-row\"><span>{label}</span>{shape}<span class=\"chart-value\">{fv} {unit} · {cov}</span></div>"
            )
        })
        .collect();
    format!(
        "<section class=\"chart\" id=\"chart-{}\"><h2>{}</h2><p class=\"chart-note\">Supplied fact selection with a shared method and unit. Bars do not establish scientific comparability or rank alternatives. Exact values remain below each bar.</p>{rows}</section>",
        escape_html(spec["chartId"].as_str().unwrap()),
        escape_html(spec["title"].as_str().unwrap()),
    )
}

fn render_list(title: &str, values: &[Value]) -> String {
    let body = if values.is_empty() {
        "<p>None declared.</p>".to_string()
    } else {
        let items: String = values
            .iter()
            .map(|v| format!("<li>{}</li>", escape_html(v.as_str().unwrap())))
            .collect();
        format!("<ul>{items}</ul>")
    };
    format!("<section><h3>{title}</h3>{body}</section>")
}

fn table_region(title: &str, columns: &[&str], rows: &str, id: &str) -> String {
    let e_title = escape_html(title);
    let cols: String = columns
        .iter()
        .map(|c| format!("<th scope=\"col\">{}</th>", escape_html(c)))
        .collect();
    format!(
        "<div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"{e_title}\"><table><caption>{e_title}</caption><thead><tr>{cols}</tr></thead><tbody id=\"{}\">{rows}</tbody></table></div>",
        escape_html(id)
    )
}

fn render_method_assessment(summary: &Value) -> String {
    let reqs = summary["requirements"].as_array().unwrap();
    let cats = summary["categories"].as_array().unwrap();
    let catalog = summary["factCatalog"].as_array().unwrap();
    let mut source_evidence_map = serde_json::Map::new();
    for (k, v) in summary.as_object().unwrap() {
        if !matches!(k.as_str(), "requirements" | "categories" | "factCatalog") {
            source_evidence_map.insert(k.clone(), v.clone());
        }
    }
    let source_evidence = Value::Object(source_evidence_map);

    let req_rows: String = reqs
        .iter()
        .map(|r| {
            let rid = escape_html(r["requirementId"].as_str().unwrap());
            let checks: String = r["machine"]["checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    format!(
                        "<li><strong>{}</strong><br>{}<br>{}</li>",
                        escape_html(c["predicateId"].as_str().unwrap()),
                        escape_html(c["status"].as_str().unwrap()),
                        render_evidence_value(&c["reasonCodes"]),
                    )
                })
                .collect();
            format!(
                "<tr data-requirement-id=\"{rid}\"><th scope=\"row\">{rid}</th><td data-print-label=\"Machine state and scope\">{}<br>{}<ul class=\"machine-checks\">{checks}</ul></td><td data-print-label=\"Professional and declaration state\">{}<br>{}<br>{}</td><td data-print-label=\"Source and professional evidence\">{}</td></tr>",
                escape_html(r["machine"]["status"].as_str().unwrap()),
                escape_html(r["machine"]["scope"].as_str().unwrap()),
                escape_html(r["professional"]["status"].as_str().unwrap()),
                escape_html(r["declarationState"].as_str().unwrap()),
                render_evidence_value(&r["professional"]["reasonCodes"]),
                evidence_disclosure("Source and professional evidence", &render_evidence_value(r)),
            )
        })
        .collect();

    let cat_rows: String = cats
        .iter()
        .map(|c| {
            let mid = escape_html(c["methodRef"]["id"].as_str().unwrap());
            let mver = escape_html(c["methodRef"]["version"].as_str().unwrap());
            let parent = match c["parentMethodId"].as_str() {
                None => "None (null)".to_string(),
                Some(p) => escape_html(p),
            };
            let val = match c["canonicalCharacterisedValue"].as_str() {
                None => "No numeric value (null)".to_string(),
                Some(s) => escape_html(s),
            };
            format!(
                "<tr data-category-id=\"{mid}\"><th scope=\"row\">{}<br>{mid} @ {mver}</th><td data-print-label=\"Role and parent\">{}<br>Parent: {parent}</td><td data-print-label=\"Supplied value, unit and coverage\">{val}<br>{}<br>{}</td><td data-print-label=\"Category evidence\">Selected: {}<br>Source compatible: {}<br>N/W included: {}{}</td></tr>",
                escape_html(c["name"].as_str().unwrap()),
                escape_html(c["role"].as_str().unwrap()),
                escape_html(c["unit"].as_str().unwrap()),
                escape_html(c["coverage"].as_str().unwrap()),
                c["selected"].as_bool().unwrap(),
                c["sourceCompatible"].as_bool().unwrap(),
                c["normalisationWeightingIncluded"].as_bool().unwrap(),
                evidence_disclosure("Category evidence", &render_evidence_value(c)),
            )
        })
        .collect();

    let facts_ref = &summary["factsRef"];
    let fr_type = escape_html(facts_ref["type"].as_str().unwrap());
    let fr_id = escape_html(facts_ref["id"].as_str().unwrap());
    let fr_hash = escape_html(facts_ref["contentHash"].as_str().unwrap());
    let cat_fact_rows: String = catalog
        .iter()
        .map(|f| {
            let fid = escape_html(f["factId"].as_str().unwrap());
            let val = match f["canonicalValue"].as_str() {
                None => "No numeric value (null)".to_string(),
                Some(s) => escape_html(s),
            };
            let reasons_arr = f["reasonCodes"].as_array().unwrap();
            let reasons_str = if reasons_arr.is_empty() {
                "None supplied".to_string()
            } else {
                reasons_arr
                    .iter()
                    .map(|r| escape_html(r.as_str().unwrap()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let ev_html = format!(
                "{}<p>Source {fr_type} {fr_id}<br>SHA-256 {fr_hash}<br>Source fact {fid}</p>",
                render_evidence_value(f)
            );
            format!(
                "<tr data-label=\"{fid}\" data-catalog-id=\"{fid}\"><th scope=\"row\">{fid}</th><td class=\"value\" data-print-label=\"Exact value and unit\">{val}<br>{}</td><td data-print-label=\"Coverage and reasons\">{}<br>Reason codes: {reasons_str}</td><td data-print-label=\"Provenance and unit identity\">{}</td></tr>",
                escape_html(f["unit"].as_str().unwrap()),
                escape_html(f["coverage"].as_str().unwrap()),
                evidence_disclosure("Evidence", &ev_html),
            )
        })
        .collect();

    let selected_count =
        summary["methodSourceEvidence"]["selectedFactorEvidence"]["selectedFactorRecordCount"]
            .as_u64()
            .unwrap();

    format!(
        "<section id=\"method-assessment\"><h2>Method assessment and qualification boundaries</h2><p class=\"warning\">This is a supplied candidate method assessment. Machine predicate checks, recorded evidence, source adoption, software qualification and internal report review are separate from professional approval. Rendering performs no LCA or normalisation/weighting calculation and grants no source permission.</p><dl><dt>PEF conformity qualified</dt><dd>{}</dd><dt>Scientific ranking qualified</dt><dd>{}</dd><dt>Business pilot qualified</dt><dd>{}</dd><dt>Outcome</dt><dd>{}</dd></dl></section><section id=\"method-requirements\"><h2>All 20 method requirements</h2><p>Every supplied machine state, predicate check, declaration, source citation and professional state is disclosed below. Pending or recorded evidence is not an approval.</p>{}</section><section id=\"method-categories\"><h2>All 25 category roles</h2><p>Sixteen primary categories and nine decomposition subcategories retain their supplied roles. A subcategory is not an additional primary category. Missing values and coverage are preserved.</p>{}</section><section id=\"method-catalog\" data-report-table><h2>All 58 supplied method facts</h2><p>The mandatory catalog is independent of author-selected claims. Values, units, coverage, reasons and unit identities are supplied by the facts producer without browser recomputation.</p><div class=\"controls\"><label>Filter method facts<input type=\"search\" aria-controls=\"method-catalog-rows\" placeholder=\"Fact, value, unit or evidence\"></label><label>Method fact order<select aria-label=\"Method fact order\" aria-controls=\"method-catalog-rows\"><option value=\"original\">Report order</option><option value=\"ascending\">Label A to Z</option><option value=\"descending\">Label Z to A</option></select></label><span role=\"status\" aria-live=\"polite\">{} of {} facts shown</span></div>{}</section><section id=\"method-sources\"><h2>Exact method sources, configuration and frozen evidence</h2><p>Selected factor records: {selected_count}. Full selected-factor records are not embedded (embedded: false). They remain in the exact authorized method facts artifact referenced below; this summary does not claim to include that full artifact.</p>{}</section>",
        summary["pefConformityQualified"].as_bool().unwrap(),
        summary["scientificRankingQualified"].as_bool().unwrap(),
        summary["businessPilotQualified"].as_bool().unwrap(),
        escape_html(summary["outcome"].as_str().unwrap()),
        table_region(
            "Method requirements: machine and professional states",
            &[
                "Requirement",
                "Machine state and scope",
                "Professional and declaration state",
                "All supplied checks and evidence",
            ],
            &req_rows,
            "method-requirement-rows",
        ),
        table_region(
            "Method category roles and characterised values",
            &[
                "Method category",
                "Role and parent",
                "Supplied value, unit and coverage",
                "All supplied category evidence",
            ],
            &cat_rows,
            "method-category-rows",
        ),
        catalog.len(),
        catalog.len(),
        table_region(
            "Complete supplied method fact catalog",
            &[
                "Source fact",
                "Exact value and unit",
                "Coverage and reasons",
                "Provenance and unit identity",
            ],
            &cat_fact_rows,
            "method-catalog-rows",
        ),
        render_evidence_value(&source_evidence),
    )
}

fn render_report_body(version: StudyRendererVersion, view: &Value, context: &Value) -> String {
    let report = &view["report"];
    let def = &view["definition"];
    let snap = &view["snapshot"];
    let facts_all = view["facts"].as_array().unwrap();
    let tables_arr = view["tables"].as_array().unwrap();
    let mut shown = BTreeSet::new();
    let mut tables_html = String::new();
    for table in tables_arr {
        let fids: Vec<&str> = table["factIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for fid in &fids {
            shown.insert(*fid);
        }
        let dom_key = format!("supplied-{}", table["tableId"].as_str().unwrap());
        tables_html.push_str(&fact_table(
            facts_all,
            table["title"].as_str().unwrap(),
            &fids,
            &dom_key,
            version,
        ));
    }
    let remaining: Vec<&str> = facts_all
        .iter()
        .map(|f| f["factId"].as_str().unwrap())
        .filter(|id| !shown.contains(id))
        .collect();
    let remaining_html = if remaining.is_empty() {
        String::new()
    } else {
        fact_table(
            facts_all,
            "Additional result facts",
            &remaining,
            "remaining",
            version,
        )
    };

    let methods_html: String = def["methodRefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            format!(
                "<li><strong>{}</strong> <span class=\"reference\">{}</span><br><span class=\"identity\">{} @ {}</span></li>",
                escape_html(m["name"].as_str().unwrap()),
                escape_html(m["unit"].as_str().unwrap()),
                escape_html(m["id"].as_str().unwrap()),
                escape_html(m["version"].as_str().unwrap()),
            )
        })
        .collect();

    let incomplete_warn = if facts_all
        .iter()
        .any(|f| f["coverage"].as_str() != Some("complete"))
    {
        "<p class=\"warning\">Some facts have incomplete or unknown coverage. A characterized subtotal is not a complete LCIA category score. Unknown values are never replaced with zero.</p>"
    } else {
        ""
    };

    let sections_html: String = view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sec| {
            let paras: String = sec["paragraphs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| format!("<p>{}</p>", escape_html(p.as_str().unwrap())))
                .collect();
            let fids = sec["factIds"].as_array().unwrap();
            let facts_ref = if fids.is_empty() {
                String::new()
            } else {
                format!(
                    "<p class=\"reference\">Facts: {}</p>",
                    fids.iter()
                        .map(|f| escape_html(f.as_str().unwrap()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let cids = sec["citationIds"].as_array().unwrap();
            let cites_ref = if cids.is_empty() {
                String::new()
            } else {
                format!(
                    "<p class=\"reference\">Sources: {}</p>",
                    cids.iter()
                        .map(|c| escape_html(c.as_str().unwrap()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            format!(
                "<section id=\"section-{}\"><h3>{}</h3>{paras}{facts_ref}{cites_ref}</section>",
                escape_html(sec["sectionId"].as_str().unwrap()),
                escape_html(sec["title"].as_str().unwrap()),
            )
        })
        .collect();

    let charts_html: String = view["charts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| render_chart(facts_all, c, version))
        .collect();

    let citations_html: String = view["citations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let hash_html = c["contentHash"]
                .as_str()
                .map(|h| format!("<br><span class=\"identity\">SHA-256 {}</span>", escape_html(h)))
                .unwrap_or_default();
            format!(
                "<li id=\"citation-{}\"><strong>{}</strong><br><span class=\"reference\">{} · {} @ {}</span>{hash_html}</li>",
                escape_html(c["citationId"].as_str().unwrap()),
                escape_html(c["label"].as_str().unwrap()),
                escape_html(c["sourceType"].as_str().unwrap()),
                escape_html(c["identity"].as_str().unwrap()),
                escape_html(c["version"].as_str().unwrap()),
            )
        })
        .collect();

    let runs_html: String = view["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let summary_title = format!(
                "{} · {}",
                r["label"].as_str().unwrap(),
                r["runId"].as_str().unwrap()
            );
            let inner = format!(
                "<p>Scenario revision {}<br>Input SHA-256 {}<br>Profile {}<br>Calculation contract {}<br>SHA-256 {}</p>",
                escape_html(r["scenarioRevisionId"].as_str().unwrap()),
                escape_html(r["inputHash"].as_str().unwrap()),
                escape_html(r["profileId"].as_str().unwrap()),
                escape_html(r["calculationContractRef"]["schema"].as_str().unwrap()),
                escape_html(r["calculationContractRef"]["sha256"].as_str().unwrap()),
            );
            if version == StudyRendererVersion::V3 {
                evidence_disclosure(&summary_title, &inner)
            } else {
                format!(
                    "<details><summary>{}</summary>{inner}</details>",
                    escape_html(&summary_title)
                )
            }
        })
        .collect();

    let rev_ids_arr = snap["reviewIds"].as_array().unwrap();
    let rev_ids_str = if rev_ids_arr.is_empty() {
        "None · unreviewed".to_string()
    } else {
        rev_ids_arr
            .iter()
            .map(|r| escape_html(r.as_str().unwrap()))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let (v3_prefix, nav_html, method_html) = if version == StudyRendererVersion::V3 {
        (
            "<noscript><p class=\"trust\">Read-only reading copy: all supplied facts remain available. Filtering and ordering require JavaScript. Printing includes all supplied facts and expanded evidence.</p></noscript><p class=\"print-only print-notice\">Printed reading copy: all supplied facts and expanded evidence are included; interactive filters are ignored. The current fact order is retained. This printout cannot authenticate itself.</p>",
            "<nav aria-label=\"Report contents\"><a href=\"#scope\">Goal and scope</a><a href=\"#method-assessment\">Method assessment</a><a href=\"#method-requirements\">All requirements</a><a href=\"#method-categories\">Category roles</a><a href=\"#method-catalog\">Method fact catalog</a><a href=\"#method-sources\">Method source evidence</a><a href=\"#results\">Results</a><a href=\"#evidence\">Sources and limitations</a><a href=\"#identity\">Frozen identities</a></nav>",
            render_method_assessment(&view["methodAssessment"]),
        )
    } else {
        (
            "",
            "<nav aria-label=\"Report contents\"><a href=\"#scope\">Goal and scope</a><a href=\"#results\">Results</a><a href=\"#evidence\">Sources and limitations</a><a href=\"#identity\">Frozen identities</a></nav>",
            String::new(),
        )
    };

    let review_badge = if snap["review"].as_str() == Some("unreviewed") {
        "Unreviewed"
    } else {
        "Reviewed at generation"
    };
    let final_badge = if snap["finalization"].as_str() == Some("finalized") {
        "Finalized report revision"
    } else {
        "Not finalized"
    };
    let verif_text =
        if context["verificationAtGeneration"].as_str() == Some("verified_by_trusted_exporter") {
            "The exporter recorded verification at generation."
        } else {
            "This export has no recorded verification at generation."
        };

    format!(
        "<main><header><p class=\"subtitle\">LCA study report · frozen reading copy</p><h1>{}</h1><span class=\"state\">{review_badge}</span><span class=\"state\">{final_badge}</span><p class=\"summary\">{}</p><p class=\"identity\">Study {}<br>Report revision {}<br>Generated {}</p></header><aside class=\"trust\" aria-label=\"Snapshot and verification limits\"><p>{verif_text} This file cannot authenticate itself. Use an independently trusted CLI or official viewer to verify its detached receipt and exact bytes.</p><p>Validity was {} at {}. Later withdrawals, permission changes or review decisions are not available offline. Downloaded copies cannot be recalled.</p></aside>{v3_prefix}{nav_html}<section id=\"scope\"><h2>Goal and scope</h2><dl><dt>Functional unit</dt><dd>{} {}</dd><dt>Reference flow</dt><dd>{}</dd><dt>System boundary</dt><dd>{}</dd></dl><ul class=\"methods\">{methods_html}</ul></section>{method_html}<section id=\"results\"><h2>Results and interpretation</h2>{incomplete_warn}{sections_html}</section>{tables_html}{remaining_html}{charts_html}<section id=\"evidence\"><h2>Sources and limitations</h2><ol class=\"evidence-list\">{citations_html}</ol><div class=\"columns\">{}{}</div>{}</section><section id=\"identity\"><h2>Frozen identities</h2>{runs_html}<p class=\"identity\">Report content SHA-256 {}<br>Review decision IDs: {rev_ids_str}</p></section><footer>Export {}<br>Projection SHA-256 {}<br>View {} · Renderer {}<br>This reading copy does not grant data access, certify a study or publish a dataset.</footer></main>",
        escape_html(report["title"].as_str().unwrap()),
        escape_html(def["goal"].as_str().unwrap()),
        escape_html(report["studyId"].as_str().unwrap()),
        escape_html(report["reportRevisionId"].as_str().unwrap()),
        escape_html(report["generatedAt"].as_str().unwrap()),
        escape_html(snap["validity"].as_str().unwrap()),
        escape_html(snap["checkedAt"].as_str().unwrap()),
        escape_html(def["functionalUnit"]["amount"].as_str().unwrap()),
        escape_html(def["functionalUnit"]["unit"].as_str().unwrap()),
        escape_html(def["functionalUnit"]["referenceFlowId"].as_str().unwrap()),
        escape_html(def["boundary"].as_str().unwrap()),
        render_list("Assumptions", view["assumptions"].as_array().unwrap()),
        render_list("Declared cutoffs", view["cutoffs"].as_array().unwrap()),
        render_list("Limitations", view["limitations"].as_array().unwrap()),
        escape_html(report["contentHash"].as_str().unwrap()),
        escape_html(context["exportId"].as_str().unwrap()),
        escape_html(context["projectionHash"].as_str().unwrap()),
        escape_html(view["schemaVersion"].as_str().unwrap()),
        version.renderer_version(),
    )
}

fn base64_sha256(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    base64_std_encode(&digest)
}

pub(crate) fn render_report(
    version: StudyRendererVersion,
    view: &Value,
    context: &Value,
) -> Result<String, AppError> {
    validate_report_view(version, view)?;
    validate_render_context(context)?;
    let body = render_report_body(version, view, context);
    let styles = version.styles();
    let script = version.browser_script();
    let script_hash = base64_sha256(script);
    let style_hash = base64_sha256(styles);
    let policy = format!(
        "default-src 'none'; script-src 'sha256-{script_hash}'; style-src 'sha256-{style_hash}'; connect-src 'none'; img-src 'none'; font-src 'none'; object-src 'none'; frame-src 'none'; worker-src 'none'; base-uri 'none'; form-action 'none'"
    );
    let title = escape_html(view["report"]["title"].as_str().unwrap());
    Ok(format!(
        "<!doctype html>\n<html lang=\"en-US\" dir=\"ltr\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"referrer\" content=\"no-referrer\"><meta name=\"format-detection\" content=\"telephone=no,email=no,address=no\"><meta name=\"robots\" content=\"noindex\"><title>{title}</title><style>{styles}</style></head><body>{body}<script>{script}</script></body></html>\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const V3_FIXTURE_RAW: &str =
        include_str!("../assets/study-renderer/v3/package/methodProtocol.fixture.json");

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn base_v1_view() -> Value {
        json!({
            "schemaVersion": "lca.study-report-view.v1",
            "rendererVersion": "1.0.0",
            "report": {
                "studyId": "study-1",
                "reportRevisionId": "rep-1",
                "contentHash": hex64('a'),
                "title": "Test <&> \"Report\" '1'",
                "generatedAt": "2026-11-03T00:00:00Z"
            },
            "definition": {
                "goal": "Goal text",
                "functionalUnit": { "amount": "1.000", "unit": "kg", "referenceFlowId": "flow-1" },
                "boundary": "Gate to gate",
                "methodRefs": [
                    { "id": "method-1", "version": "01.00.000", "name": "Climate", "unit": "kg CO2 eq" }
                ]
            },
            "runs": [
                {
                    "runId": "run-1",
                    "scenarioRevisionId": "scen-1",
                    "label": "Baseline",
                    "inputHash": hex64('b'),
                    "profileId": "lca.study-explicit-v1",
                    "calculationContractRef": {
                        "kind": "calculation_contract",
                        "schema": "lca.calculation-contract.v1",
                        "sha256": hex64('c')
                    }
                }
            ],
            "facts": [
                {
                    "factId": "fact-pos",
                    "label": "Positive",
                    "runIds": ["run-1"],
                    "methodRef": { "id": "method-1", "version": "01.00.000" },
                    "canonicalValue": "10",
                    "unit": "kg CO2 eq",
                    "coverage": "complete",
                    "provenance": { "type": "analysisFacts", "id": "af-1", "contentHash": hex64('d') }
                },
                {
                    "factId": "fact-neg",
                    "label": "Negative",
                    "runIds": ["run-1"],
                    "methodRef": { "id": "method-1", "version": "01.00.000" },
                    "canonicalValue": "-5",
                    "unit": "kg CO2 eq",
                    "coverage": "partial",
                    "provenance": { "type": "runResult", "id": "rr-1", "contentHash": hex64('e') }
                },
                {
                    "factId": "fact-tiny",
                    "label": "Tiny",
                    "runIds": ["run-1"],
                    "methodRef": { "id": "method-1", "version": "01.00.000" },
                    "canonicalValue": "0.0001",
                    "unit": "kg CO2 eq",
                    "coverage": "complete",
                    "provenance": { "type": "runResult", "id": "rr-2", "contentHash": hex64('f') }
                },
                {
                    "factId": "fact-unk",
                    "label": "Unknown",
                    "runIds": ["run-1"],
                    "methodRef": { "id": "method-1", "version": "01.00.000" },
                    "canonicalValue": null,
                    "unit": "kg CO2 eq",
                    "coverage": "unknown",
                    "provenance": { "type": "runResult", "id": "rr-3", "contentHash": hex64('1') }
                },
                {
                    "factId": "fact-inv",
                    "label": "Inventory",
                    "runIds": ["run-1"],
                    "methodRef": null,
                    "canonicalValue": "0",
                    "unit": "kg",
                    "coverage": "complete",
                    "provenance": { "type": "runResult", "id": "rr-4", "contentHash": hex64('2') }
                }
            ],
            "sections": [
                {
                    "sectionId": "sec-1",
                    "title": "Overview",
                    "paragraphs": ["Para 1"],
                    "factIds": ["fact-pos"],
                    "citationIds": ["cit-1"]
                },
                {
                    "sectionId": "sec-2",
                    "title": "Empty Refs",
                    "paragraphs": [],
                    "factIds": [],
                    "citationIds": []
                }
            ],
            "tables": [
                { "tableId": "tbl-1", "title": "Main", "factIds": ["fact-pos", "fact-neg", "fact-unk"] }
            ],
            "charts": [
                { "chartId": "ch-1", "title": "Mixed", "factIds": ["fact-pos", "fact-neg", "fact-tiny", "fact-unk"] },
                { "chartId": "ch-zero", "title": "Zero", "factIds": ["fact-inv"] }
            ],
            "citations": [
                {
                    "citationId": "cit-1",
                    "label": "DS Cit",
                    "sourceType": "datasetRevision",
                    "identity": "ds-1",
                    "version": "01.00.000",
                    "contentHash": hex64('3')
                },
                {
                    "citationId": "cit-2",
                    "label": "Doc Cit",
                    "sourceType": "document",
                    "identity": "doc-1",
                    "version": "v1",
                    "contentHash": null
                }
            ],
            "assumptions": ["Assume 1"],
            "cutoffs": [],
            "limitations": ["Limit 1"],
            "snapshot": {
                "validity": "current",
                "checkedAt": "2026-11-03T00:00:00Z",
                "review": "unreviewed",
                "reviewIds": [],
                "finalization": "not_finalized"
            }
        })
    }

    fn base_ctx() -> Value {
        json!({
            "exportId": "exp-1",
            "projectionHash": hex64('9'),
            "verificationAtGeneration": "verified_by_trusted_exporter"
        })
    }

    #[test]
    fn study_renderer_v1_v2_v3_rendering_and_validation_cover_all_branches() {
        // Version metadata helpers
        assert_eq!(
            StudyRendererVersion::V1.artifact_hash(),
            STUDY_RENDERER_V1_ARCHIVE_SHA256
        );
        assert_eq!(
            StudyRendererVersion::V2.artifact_hash(),
            STUDY_RENDERER_V2_ARCHIVE_SHA256
        );
        assert_eq!(
            StudyRendererVersion::V3.artifact_hash(),
            STUDY_RENDERER_V3_ARCHIVE_SHA256
        );

        // Positive amount helper edge cases
        assert!(is_positive_amount("0.5"));
        assert!(is_positive_amount("10"));
        assert!(!is_positive_amount(""));
        assert!(!is_positive_amount("abc"));
        assert!(!is_positive_amount("0"));
        assert!(!is_positive_amount("0.000"));
        assert!(!is_positive_amount("01"));
        assert!(!is_positive_amount("1."));
        assert!(has_disallowed_control("a\x07b"));
        assert!(has_disallowed_control("a\x0bb"));
        assert!(has_disallowed_control("a\x0cb"));
        assert!(has_disallowed_control("a\x1fb"));
        assert!(has_disallowed_control("a\x7fb"));
        assert!(!has_disallowed_control("ok\t\n\r"));
        assert_eq!(escape_html("&<>\"'x"), "&amp;&lt;&gt;&quot;&#39;x");
        assert!(render_evidence_value(&json!(null)).contains("Not supplied"));
        assert_eq!(render_evidence_value(&json!(true)), "true");
        assert_eq!(render_evidence_value(&json!(42)), "42");
        assert!(render_evidence_value(&json!([])).contains("empty list"));
        assert!(render_evidence_value(&json!(["a"])).contains("<li>a</li>"));
        assert!(render_evidence_value(&json!({"k": "v"})).contains("<dt>k</dt><dd>v</dd>"));

        // V1 full render (includes remaining facts, mixed chart, zero chart, unreviewed, not_finalized, verified)
        let v1 = base_v1_view();
        let ctx = base_ctx();
        let html_v1 = render_report(StudyRendererVersion::V1, &v1, &ctx).unwrap();
        assert!(html_v1.contains("Additional result facts"));
        assert!(html_v1.contains("Not plottable at this display range"));
        assert!(html_v1.contains("#8b4b06"));
        assert!(html_v1.contains("#126c68"));
        assert!(html_v1.contains("No LCIA method (activity or inventory fact)"));
        assert!(html_v1.contains("Unreviewed"));
        assert!(html_v1.contains("Not finalized"));

        // V1 with all facts complete, all facts in tables (no remaining), unverified, reviewed, finalized, huge float overflow -> Not plottable
        let mut v1_b = base_v1_view();
        v1_b["facts"] = json!([{
            "factId": "fact-big",
            "label": "Big",
            "runIds": ["run-1"],
            "methodRef": { "id": "method-1", "version": "01.00.000" },
            "canonicalValue": "1e320",
            "unit": "kg CO2 eq",
            "coverage": "complete",
            "provenance": { "type": "runResult", "id": "rr-1", "contentHash": hex64('e') }
        }]);
        v1_b["sections"] = json!([]);
        v1_b["tables"] = json!([{ "tableId": "t1", "title": "All", "factIds": ["fact-big"] }]);
        v1_b["charts"] = json!([{ "chartId": "c1", "title": "Big", "factIds": ["fact-big"] }]);
        v1_b["snapshot"]["review"] = json!("reviewed");
        v1_b["snapshot"]["reviewIds"] = json!(["rev-1"]);
        v1_b["snapshot"]["finalization"] = json!("finalized");
        let mut ctx_unv = base_ctx();
        ctx_unv["verificationAtGeneration"] = json!("unverified");
        let html_v1_b = render_report(StudyRendererVersion::V1, &v1_b, &ctx_unv).unwrap();
        assert!(!html_v1_b.contains("Additional result facts"));
        assert!(!html_v1_b.contains("incomplete or unknown coverage"));
        assert!(html_v1_b.contains("Reviewed at generation"));
        assert!(html_v1_b.contains("Finalized report revision"));
        assert!(html_v1_b.contains("no recorded verification at generation"));
        assert!(html_v1_b.contains("Not plottable at this display range"));

        // V2 render with reasonCodes (empty & non-empty), null canonicalValue, null methodRef
        let mut v2 = base_v1_view();
        v2["schemaVersion"] = json!("lca.study-report-view.v2");
        v2["rendererVersion"] = json!("2.0.0");
        for (i, f) in v2["facts"].as_array_mut().unwrap().iter_mut().enumerate() {
            f["reasonCodes"] = if i == 0 { json!(["rc_1"]) } else { json!([]) };
        }
        let html_v2 = render_report(StudyRendererVersion::V2, &v2, &ctx).unwrap();
        assert!(html_v2.contains("Reason codes: rc_1"));
        assert!(html_v2.contains("No numeric value"));
        assert!(html_v2.contains("No LCIA method<"));

        // V3 render using official methodProtocol.fixture.json
        let fx: Value = serde_json::from_str(V3_FIXTURE_RAW).unwrap();
        let v3 = fx["view"].clone();
        let html_v3 = render_report(StudyRendererVersion::V3, &v3, &ctx).unwrap();
        assert!(html_v3.contains("All 20 method requirements"));
        assert!(html_v3.contains("All 25 category roles"));
        assert!(html_v3.contains("All 58 supplied method facts"));
        assert!(html_v3.contains("Source fact "));
        // Also exercise render_method_assessment with numeric category/catalog values and empty reasonCodes
        let mut ma_num = v3["methodAssessment"].clone();
        ma_num["categories"][0]["canonicalCharacterisedValue"] = json!("12.5");
        ma_num["factCatalog"][0]["canonicalValue"] = json!("12.5");
        ma_num["factCatalog"][0]["reasonCodes"] = json!([]);
        let ma_html = render_method_assessment(&ma_num);
        assert!(ma_html.contains("12.5"));
        assert!(ma_html.contains("None supplied"));

        // V3 with a regular runResult fact (not methodAssessmentFacts) to cover both provenance shapes in V3
        let mut v3_mix = fx["view"].clone();
        let run_id = v3_mix["runs"][0]["runId"].clone();
        v3_mix["facts"].as_array_mut().unwrap().push(json!({
            "factId": "extra-run-fact",
            "label": "Extra",
            "runIds": [run_id],
            "methodRef": null,
            "canonicalValue": "1",
            "unit": "kg",
            "coverage": "complete",
            "reasonCodes": [],
            "provenance": { "type": "runResult", "id": "rr-extra", "contentHash": hex64('a') }
        }));
        assert!(validate_report_view(StudyRendererVersion::V3, &v3_mix).is_ok());

        // Validation error branches across V1/V2/V3 & context
        assert!(render_report(StudyRendererVersion::V1, &json!(1), &ctx).is_err());
        assert!(render_report(StudyRendererVersion::V1, &v1, &json!(1)).is_err());
        assert!(validate_render_context(&json!({})).is_err());
        assert!(
            validate_render_context(&json!({"exportId": "a", "projectionHash": "b", "wrong": "c"}))
                .is_err()
        );
        let mut bad_ctx = base_ctx();
        bad_ctx["exportId"] = json!(1);
        assert!(validate_render_context(&bad_ctx).is_err());
        bad_ctx = base_ctx();
        bad_ctx["projectionHash"] = json!(1);
        assert!(validate_render_context(&bad_ctx).is_err());
        bad_ctx = base_ctx();
        bad_ctx["verificationAtGeneration"] = json!(1);
        assert!(validate_render_context(&bad_ctx).is_err());

        let mut_err = |f: &dyn Fn(&mut Value)| {
            let mut copy = base_v1_view();
            f(&mut copy);
            assert!(validate_report_view(StudyRendererVersion::V1, &copy).is_err());
        };
        mut_err(&|v| v["schemaVersion"] = json!("wrong"));
        mut_err(&|v| v["report"] = json!(1));
        mut_err(&|v| v["report"]["studyId"] = json!("bad id"));
        mut_err(&|v| v["report"]["reportRevisionId"] = json!(""));
        mut_err(&|v| v["report"]["contentHash"] = json!("short"));
        mut_err(&|v| v["report"]["title"] = json!(1));
        mut_err(&|v| v["report"]["generatedAt"] = json!(1));
        mut_err(&|v| v["report"]["generatedAt"] = json!("not-a-date"));
        mut_err(&|v| v["definition"] = json!(1));
        mut_err(&|v| v["definition"]["goal"] = json!(""));
        mut_err(&|v| v["definition"]["boundary"] = json!(""));
        mut_err(&|v| v["definition"]["functionalUnit"] = json!(1));
        mut_err(&|v| v["definition"]["functionalUnit"]["amount"] = json!("0"));
        mut_err(&|v| v["definition"]["functionalUnit"]["unit"] = json!(""));
        mut_err(&|v| v["definition"]["functionalUnit"]["referenceFlowId"] = json!(""));
        mut_err(&|v| v["definition"]["methodRefs"] = json!(1));
        mut_err(&|v| v["definition"]["methodRefs"] = json!([]));
        mut_err(&|v| v["definition"]["methodRefs"][0]["id"] = json!(""));
        mut_err(&|v| v["definition"]["methodRefs"][0]["version"] = json!(1));
        mut_err(&|v| v["definition"]["methodRefs"][0]["version"] = json!("bad"));
        mut_err(&|v| v["definition"]["methodRefs"][0]["name"] = json!(""));
        mut_err(&|v| v["definition"]["methodRefs"][0]["unit"] = json!(""));
        mut_err(&|v| {
            let m = v["definition"]["methodRefs"][0].clone();
            v["definition"]["methodRefs"]
                .as_array_mut()
                .unwrap()
                .push(m);
        });
        mut_err(&|v| v["runs"] = json!([]));
        mut_err(&|v| v["runs"][0] = json!(1));
        mut_err(&|v| v["runs"][0]["runId"] = json!(""));
        mut_err(&|v| v["runs"][0]["scenarioRevisionId"] = json!(""));
        mut_err(&|v| v["runs"][0]["profileId"] = json!(""));
        mut_err(&|v| v["runs"][0]["label"] = json!(""));
        mut_err(&|v| v["runs"][0]["inputHash"] = json!("bad"));
        mut_err(&|v| v["runs"][0]["calculationContractRef"] = json!(1));
        mut_err(&|v| v["runs"][0]["calculationContractRef"]["kind"] = json!("bad"));
        mut_err(&|v| v["runs"][0]["calculationContractRef"]["sha256"] = json!("bad"));
        mut_err(&|v| {
            let r = v["runs"][0].clone();
            v["runs"].as_array_mut().unwrap().push(r);
        });
        mut_err(&|v| v["facts"] = json!([]));
        mut_err(&|v| v["facts"][0] = json!(1));
        mut_err(&|v| v["facts"][0]["factId"] = json!(""));
        mut_err(&|v| v["facts"][0]["label"] = json!(""));
        mut_err(&|v| v["facts"][0]["runIds"] = json!([]));
        mut_err(&|v| v["facts"][0]["runIds"] = json!(["run-1", "run-1"]));
        mut_err(&|v| v["facts"][0]["runIds"] = json!(["missing-run"]));
        mut_err(&|v| v["facts"][0]["unit"] = json!(""));
        mut_err(&|v| v["facts"][0]["methodRef"] = json!(1));
        mut_err(&|v| v["facts"][0]["methodRef"]["id"] = json!("other-m"));
        mut_err(&|v| v["facts"][0]["canonicalValue"] = json!("bad"));
        mut_err(&|v| v["facts"][0]["coverage"] = json!("bad"));
        mut_err(&|v| v["facts"][0]["coverage"] = json!("unknown"));
        mut_err(&|v| v["facts"][0]["provenance"] = json!(1));
        mut_err(&|v| v["facts"][0]["provenance"]["type"] = json!("bad"));
        mut_err(&|v| v["facts"][0]["provenance"]["id"] = json!(""));
        mut_err(&|v| v["facts"][0]["provenance"]["contentHash"] = json!("bad"));
        mut_err(&|v| {
            let f = v["facts"][0].clone();
            v["facts"].as_array_mut().unwrap().push(f);
        });
        mut_err(&|v| v["citations"] = json!(1));
        mut_err(&|v| v["citations"][0] = json!(1));
        mut_err(&|v| v["citations"][0]["citationId"] = json!(""));
        mut_err(&|v| v["citations"][0]["label"] = json!(""));
        mut_err(&|v| v["citations"][0]["sourceType"] = json!("bad"));
        mut_err(&|v| v["citations"][0]["identity"] = json!(""));
        mut_err(&|v| v["citations"][0]["version"] = json!(""));
        mut_err(&|v| v["citations"][0]["version"] = json!("bad-ver"));
        mut_err(&|v| v["citations"][0]["contentHash"] = json!("bad"));
        mut_err(&|v| {
            let c = v["citations"][0].clone();
            v["citations"].as_array_mut().unwrap().push(c);
        });
        mut_err(&|v| v["sections"] = json!(1));
        mut_err(&|v| v["sections"][0] = json!(1));
        mut_err(&|v| v["sections"][0]["sectionId"] = json!(""));
        mut_err(&|v| v["sections"][0]["title"] = json!(""));
        mut_err(&|v| v["sections"][0]["paragraphs"] = json!([""]));
        mut_err(&|v| v["sections"][0]["factIds"] = json!(["missing"]));
        mut_err(&|v| v["sections"][0]["citationIds"] = json!(["missing"]));
        mut_err(&|v| {
            let s = v["sections"][0].clone();
            v["sections"].as_array_mut().unwrap().push(s);
        });
        mut_err(&|v| v["tables"] = json!(1));
        mut_err(&|v| v["tables"][0] = json!(1));
        mut_err(&|v| v["tables"][0]["tableId"] = json!(""));
        mut_err(&|v| v["tables"][0]["title"] = json!(""));
        mut_err(&|v| v["tables"][0]["factIds"] = json!(["missing"]));
        mut_err(&|v| {
            let t = v["tables"][0].clone();
            v["tables"].as_array_mut().unwrap().push(t);
        });
        mut_err(&|v| v["charts"][0]["factIds"] = json!(["fact-pos", "fact-inv"]));
        mut_err(&|v| v["assumptions"] = json!(1));
        mut_err(&|v| v["cutoffs"] = json!(1));
        mut_err(&|v| v["limitations"] = json!(1));
        mut_err(&|v| v["limitations"] = json!([]));
        mut_err(&|v| v["snapshot"] = json!(1));
        mut_err(&|v| v["snapshot"]["validity"] = json!("bad"));
        mut_err(&|v| v["snapshot"]["checkedAt"] = json!("bad"));
        mut_err(&|v| v["snapshot"]["review"] = json!("bad"));
        mut_err(&|v| v["snapshot"]["reviewIds"] = json!(["r1", "r1"]));
        mut_err(&|v| v["snapshot"]["review"] = json!("reviewed"));
        mut_err(&|v| v["snapshot"]["finalization"] = json!("bad"));
        mut_err(&|v| v["snapshot"]["finalization"] = json!(1));

        // V2 & V3 specific error branches
        let mut bad_v2 = v2.clone();
        bad_v2["facts"][0]["coverage"] = json!("unknown");
        assert!(validate_report_view(StudyRendererVersion::V2, &bad_v2).is_err());
        let mut bad_v2_rc = v2.clone();
        bad_v2_rc["facts"][0]["reasonCodes"] = json!([""]);
        assert!(validate_report_view(StudyRendererVersion::V2, &bad_v2_rc).is_err());
        let mut bad_v3 = v3.clone();
        bad_v3["facts"][0]["provenance"]["sourceFactId"] = json!("");
        assert!(validate_report_view(StudyRendererVersion::V3, &bad_v3).is_err());
        let mut bad_v3_ma = v3.clone();
        bad_v3_ma["methodAssessment"] = json!({});
        assert!(validate_report_view(StudyRendererVersion::V3, &bad_v3_ma).is_err());
        let mut bad_v1_id = base_v1_view();
        bad_v1_id["sections"][0]["factIds"] = json!([1]);
        assert!(validate_report_view(StudyRendererVersion::V1, &bad_v1_id).is_err());
        let mut bad_v1_c = base_v1_view();
        bad_v1_c["sections"][0]["citationIds"] = json!([1]);
        assert!(validate_report_view(StudyRendererVersion::V1, &bad_v1_c).is_err());
        let mut bad_v1_f = base_v1_view();
        bad_v1_f["tables"][0]["factIds"] = json!([1]);
        assert!(validate_report_view(StudyRendererVersion::V1, &bad_v1_f).is_err());
        let mut huge_v1 = base_v1_view();
        huge_v1["assumptions"] = json!(vec!["a".repeat(8192); 128]);
        huge_v1["cutoffs"] = json!(vec!["c".repeat(2048); 512]);
        assert!(validate_report_view(StudyRendererVersion::V1, &huge_v1).is_err());
    }
}
