use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::envelope::{
    AppError, CommandErrorBody, CommandErrorCategory, CommandResult, json_f64, sha256_json,
};

pub const ELEMENTARY_FLOW_DIRECTION_SCHEMA: &str = "tiangong.cli.elementary-flow-direction.v1";
pub const ELEMENTARY_FLOW_DIRECTION_RULE_VERSION: &str =
    "tiangong.elementary-flow-direction-rules.v1";
pub const WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION: &str =
    "tiangong.worker-elementary-direction-qa-policy.v1";
const ALLOCATION_SUM_TOLERANCE: f64 = 0.000_010_000_001;

const TRANSPORT_WRAPPER_KEYS: &[&str] = &[
    "payload",
    "json_ordered",
    "jsonOrdered",
    "json",
    "flow",
    "process",
    "lifecyclemodel",
    "contact",
    "source",
    "flowproperty",
    "unitgroup",
    "rows",
];
const DATASET_ROOT_KEYS: &[&str] = &[
    "processDataSet",
    "flowDataSet",
    "flowPropertyDataSet",
    "unitGroupDataSet",
    "lifeCycleModelDataSet",
    "contactDataSet",
    "sourceDataSet",
    "LCIAMethodDataSet",
];
const ENVELOPE_METADATA_KEYS: &[&str] = &[
    "stateCode",
    "state_code",
    "ownerUserId",
    "user_id",
    "owner",
    "expectedSha256",
];

const REQUEST_ALLOWED_KEYS: &[&str] = &[
    "candidates",
    "flowDocuments",
    "referenceDocuments",
    "scope",
    "expectedRuleVersion",
    "expectedWorkerContractVersion",
    "priorReport",
];
const CANDIDATE_ALLOWED_KEYS: &[&str] = &[
    "payload",
    "source",
    "expectedSha256",
    "stateCode",
    "ownerUserId",
    "intendedRoles",
    "reviewedDecisions",
];
const BINDING_ALLOWED_KEYS: &[&str] = &[
    "expectedSha256",
    "intendedRoles",
    "reviewedDecisions",
    "expectedRuleVersion",
    "expectedWorkerContractVersion",
    "priorReport",
];
const SCOPE_ALLOWED_KEYS: &[&str] = &[
    "scopeKind",
    "projectRef",
    "actorUserId",
    "manifestId",
    "manifestSha256",
    "expectedBaselineSha256",
    "scanComplete",
    "incompletenessReasons",
    "entries",
];
const SCOPE_ENTRY_ALLOWED_KEYS: &[&str] = &[
    "processId",
    "processVersion",
    "stateCode",
    "ownerUserId",
    "payloadSha256",
    "payload",
];

#[derive(Clone, Copy)]
struct CategoryRule {
    cat_id: &'static str,
    level: &'static str,
    label: &'static str,
    role: &'static str,
    expected_direction: Option<&'static str>,
}

const CATEGORY_RULES: &[CategoryRule] = &[
    CategoryRule {
        cat_id: "1",
        level: "0",
        label: "Emissions",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.1",
        level: "1",
        label: "Emissions to water",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.1.1",
        level: "2",
        label: "Emissions to fresh water",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.1.2",
        level: "2",
        label: "Emissions to sea water",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.1.3",
        level: "2",
        label: "Emissions to water, unspecified",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.1.4",
        level: "2",
        label: "Emissions to water, unspecified (long-term)",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.2",
        level: "1",
        label: "Emissions to soil",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.2.1",
        level: "2",
        label: "Emissions to agricultural soil",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.2.2",
        level: "2",
        label: "Emissions to non-agricultural soil",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.2.3",
        level: "2",
        label: "Emissions to soil, unspecified",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.2.4",
        level: "2",
        label: "Emissions to soil, unspecified (long-term)",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3",
        level: "1",
        label: "Emissions to air",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.1",
        level: "2",
        label: "Emissions to urban air close to ground",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.2",
        level: "2",
        label: "Emissions to non-urban air or from high stacks",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.3",
        level: "2",
        label: "Emissions to lower stratosphere and upper troposphere",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.4",
        level: "2",
        label: "Emissions to air, unspecified",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.5",
        level: "2",
        label: "Emissions to air, unspecified (long-term)",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.6",
        level: "2",
        label: "Emissions to air, indoor",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.7",
        level: "2",
        label: "Emissions to urban air low stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.8",
        level: "2",
        label: "Emissions to urban air high stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.9",
        level: "2",
        label: "Emissions to urban air very high stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.10",
        level: "2",
        label: "Emissions to non-urban air close to ground",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.11",
        level: "2",
        label: "Emissions to non-urban air low stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.12",
        level: "2",
        label: "Emissions to non-urban air high stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.3.13",
        level: "2",
        label: "Emissions to non-urban air very high stack",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.4",
        level: "1",
        label: "Emissions to industrial soil",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "1.4.1",
        level: "2",
        label: "Other emissions to industrial soil",
        role: "emission",
        expected_direction: Some("Output"),
    },
    CategoryRule {
        cat_id: "2",
        level: "0",
        label: "Resources",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1",
        level: "1",
        label: "Resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.1",
        level: "2",
        label: "Non-renewable material resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.2",
        level: "2",
        label: "Non-renewable element resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.3",
        level: "2",
        label: "Non-renewable energy resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.4",
        level: "2",
        label: "Renewable element resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.5",
        level: "2",
        label: "Renewable energy resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.6",
        level: "2",
        label: "Renewable material resources from ground",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.7",
        level: "2",
        label: "Renewable resources from ground, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.1.8",
        level: "2",
        label: "Non-renewable resources from ground, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2",
        level: "1",
        label: "Resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.1",
        level: "2",
        label: "Non-renewable material resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.2",
        level: "2",
        label: "Non-renewable element resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.3",
        level: "2",
        label: "Non-renewable energy resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.4",
        level: "2",
        label: "Renewable element resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.5",
        level: "2",
        label: "Renewable energy resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.6",
        level: "2",
        label: "Renewable material resources from water",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.7",
        level: "2",
        label: "Renewable resources from water, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.2.8",
        level: "2",
        label: "Non-renewable resources from water, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3",
        level: "1",
        label: "Resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.1",
        level: "2",
        label: "Non-renewable material resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.2",
        level: "2",
        label: "Non-renewable element resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.3",
        level: "2",
        label: "Non-renewable energy resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.4",
        level: "2",
        label: "Renewable element resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.5",
        level: "2",
        label: "Renewable energy resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.6",
        level: "2",
        label: "Renewable material resources from air",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.7",
        level: "2",
        label: "Renewable resources from air, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.3.8",
        level: "2",
        label: "Non-renewable resources from air, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4",
        level: "1",
        label: "Resources from biosphere",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4.1",
        level: "2",
        label: "Renewable element resources from biosphere",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4.2",
        level: "2",
        label: "Renewable energy resources from biosphere",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4.3",
        level: "2",
        label: "Renewable material resources from biosphere",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4.4",
        level: "2",
        label: "Renewable genetic resources from biosphere",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "2.4.5",
        level: "2",
        label: "Renewable resources from biosphere, unspecified",
        role: "resource_withdrawal",
        expected_direction: Some("Input"),
    },
    CategoryRule {
        cat_id: "3",
        level: "0",
        label: "Land use",
        role: "unresolved",
        expected_direction: None,
    },
    CategoryRule {
        cat_id: "3.1",
        level: "1",
        label: "Land occupation",
        role: "unresolved",
        expected_direction: None,
    },
    CategoryRule {
        cat_id: "3.2",
        level: "1",
        label: "Land transformation",
        role: "unresolved",
        expected_direction: None,
    },
    CategoryRule {
        cat_id: "4",
        level: "0",
        label: "Other elementary flows",
        role: "unresolved",
        expected_direction: None,
    },
];

fn lookup_category(cat_id: &str) -> Option<&'static CategoryRule> {
    CATEGORY_RULES.iter().find(|r| r.cat_id == cat_id)
}

fn as_vec(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn trimmed_str(value: Option<&Value>) -> Option<&str> {
    let s = value?.as_str()?.trim();
    if s.is_empty() { None } else { Some(s) }
}

fn exact_str(value: Option<&Value>) -> Option<&str> {
    let s = value?.as_str()?;
    if !s.is_empty() && s == s.trim() {
        Some(s)
    } else {
        None
    }
}

fn is_uuid_ci(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b[0..8].iter().all(u8::is_ascii_hexdigit)
        && b[9..13].iter().all(u8::is_ascii_hexdigit)
        && b[14..18].iter().all(u8::is_ascii_hexdigit)
        && b[19..23].iter().all(u8::is_ascii_hexdigit)
        && b[24..36].iter().all(u8::is_ascii_hexdigit)
}

fn is_version(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 9
        && b[2] == b'.'
        && b[5] == b'.'
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_int5(s: &str) -> bool {
    if s == "0" {
        return true;
    }
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 5
        && matches!(b[0], b'1'..=b'9')
        && b[1..].iter().all(u8::is_ascii_digit)
}

fn json_int(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    if let Some(i) = val.as_i64() {
        return Some(i);
    }
    val.as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0)
        .map(|f| f as i64)
}

// =========================================================================
// Flow reference properties & UnitGroup content validation (shared by B4p2)
// =========================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentIssue {
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactorKind {
    Invalid,
    One,
    Positive,
}

pub fn flow_property_factor(value: Option<&Value>) -> FactorKind {
    let token = match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return FactorKind::Invalid,
    };
    let s = token.strip_prefix('+').unwrap_or(&token);
    if s.is_empty() {
        return FactorKind::Invalid;
    }
    let (mantissa, exp_str) = match s.find(['e', 'E']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return FactorKind::Invalid;
    }
    let exp: i64 = match exp_str {
        None => 0,
        Some(es) => {
            let digits = es
                .strip_prefix('+')
                .or_else(|| es.strip_prefix('-'))
                .unwrap_or(es);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return FactorKind::Invalid;
            }
            let Ok(v) = es.parse::<i64>() else {
                return FactorKind::Invalid;
            };
            v
        }
    };
    let numeric = token.parse::<f64>().unwrap();
    if !numeric.is_finite() || numeric <= 0.0 {
        return FactorKind::Invalid;
    }
    let combined = format!("{int_part}{frac_part}");
    let digits = combined.trim_start_matches('0');
    let is_one = digits.starts_with('1')
        && digits[1..].bytes().all(|b| b == b'0')
        && exp == (frac_part.len() as i64) - (digits.len() as i64) + 1;
    if is_one {
        FactorKind::One
    } else {
        FactorKind::Positive
    }
}

pub fn collect_flow_reference_property_issues(payload: &Map<String, Value>) -> Vec<ContentIssue> {
    const PROPS_PATH: &str = "flowDataSet.flowProperties.flowProperty";
    const PTR_PATH: &str =
        "flowDataSet.flowInformation.quantitativeReference.referenceToReferenceFlowProperty";
    let root = payload
        .get("flowDataSet")
        .and_then(Value::as_object)
        .unwrap_or(payload);
    let raw = root
        .get("flowProperties")
        .and_then(Value::as_object)
        .and_then(|fp| fp.get("flowProperty"));
    let is_array = raw.is_some_and(Value::is_array);
    let entries = as_vec(raw);
    let ref_id = root
        .get("flowInformation")
        .and_then(Value::as_object)
        .and_then(|fi| fi.get("quantitativeReference"))
        .and_then(Value::as_object)
        .and_then(|qr| qr.get("referenceToReferenceFlowProperty"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let valid_ptr = is_int5(ref_id);
    let mut issues = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut matches: Vec<(FactorKind, String)> = Vec::new();

    if entries.is_empty() {
        issues.push(ContentIssue {
            code: "missing_flow_property",
            path: PROPS_PATH.to_string(),
            message: "No flowProperties.flowProperty entry found.".to_string(),
        });
    }
    if !valid_ptr {
        issues.push(ContentIssue {
            code: "missing_quantitative_reference",
            path: PTR_PATH.to_string(),
            message: "referenceToReferenceFlowProperty must contain a valid internal ID."
                .to_string(),
        });
    }
    for (idx, entry) in entries.iter().enumerate() {
        let entry_path = if is_array {
            format!("{PROPS_PATH}.{idx}")
        } else {
            PROPS_PATH.to_string()
        };
        let prop = entry.as_object();
        let id = prop
            .and_then(|p| p.get("@dataSetInternalID"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_int5(id) {
            issues.push(ContentIssue {
                code: "flow_property_invalid_internal_id",
                path: format!("{entry_path}.@dataSetInternalID"),
                message: "Flow property must have a valid internal ID.".to_string(),
            });
        } else {
            if !seen_ids.insert(id.to_string()) {
                issues.push(ContentIssue {
                    code: "flow_property_duplicate_internal_id",
                    path: format!("{entry_path}.@dataSetInternalID"),
                    message: format!("Flow property internal ID {id} occurs more than once."),
                });
            }
        }
        let factor = flow_property_factor(prop.and_then(|p| p.get("meanValue")));
        let factor_path = format!("{entry_path}.meanValue");
        if factor == FactorKind::Invalid {
            issues.push(ContentIssue {
                code: "flow_property_mean_value_not_positive",
                path: factor_path.clone(),
                message: "Flow property meanValue must be a finite positive decimal.".to_string(),
            });
        }
        if prop.is_some() && valid_ptr && id == ref_id {
            matches.push((factor, factor_path));
        }
    }
    if valid_ptr && matches.is_empty() {
        issues.push(ContentIssue {
            code: "methodology_quant_ref_missing_target",
            path: PTR_PATH.to_string(),
            message: format!(
                "referenceToReferenceFlowProperty points to missing internal ID {ref_id}."
            ),
        });
    }
    if matches.len() == 1 && matches[0].0 == FactorKind::Positive {
        issues.push(ContentIssue {
            code: "reference_property_not_one",
            path: matches[0].1.clone(),
            message: format!(
                "The reference flow property (internal ID {ref_id}) must have meanValue exactly 1."
            ),
        });
    }
    issues
}

pub fn collect_unitgroup_content_issues(payload: &Map<String, Value>) -> Vec<ContentIssue> {
    const PTR: &str =
        "unitGroupDataSet.unitGroupInformation.quantitativeReference.referenceToReferenceUnit";
    let root = payload
        .get("unitGroupDataSet")
        .and_then(Value::as_object)
        .unwrap_or(payload);
    let raw_units = root
        .get("units")
        .and_then(Value::as_object)
        .and_then(|u| u.get("unit"));
    let is_array = raw_units.is_some_and(Value::is_array);
    let entries = as_vec(raw_units);
    let reference = root
        .get("unitGroupInformation")
        .and_then(Value::as_object)
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(Value::as_object)
        .and_then(|q| q.get("referenceToReferenceUnit"))
        .and_then(Value::as_str);

    let mut issues = Vec::new();
    let mut ids = BTreeSet::new();
    if entries.is_empty() {
        issues.push(ContentIssue {
            code: "unitgroup_units_missing",
            path: "unitGroupDataSet.units.unit".to_string(),
            message: "At least one unit is required.".to_string(),
        });
    }
    for (idx, entry) in entries.iter().enumerate() {
        let path = if is_array {
            format!("unitGroupDataSet.units.unit.{idx}.@dataSetInternalID")
        } else {
            "unitGroupDataSet.units.unit.@dataSetInternalID".to_string()
        };
        let id = entry
            .as_object()
            .and_then(|o| o.get("@dataSetInternalID"))
            .and_then(Value::as_str);
        match id {
            Some(s) if is_int5(s) => {
                if !ids.insert(s.to_string()) {
                    issues.push(ContentIssue {
                        code: "unitgroup_unit_id_duplicate",
                        path,
                        message: format!("Unit internal ID {s} occurs more than once."),
                    });
                }
            }
            _ => issues.push(ContentIssue {
                code: "unitgroup_unit_id_invalid",
                path,
                message: "Unit internal ID must be an Int5 string.".to_string(),
            }),
        }
    }
    match reference {
        Some(r) if is_int5(r) => {
            if !ids.contains(r) {
                issues.push(ContentIssue {
                    code: "unitgroup_reference_missing_target",
                    path: PTR.to_string(),
                    message: format!("Reference unit {r} does not exist."),
                });
            }
        }
        _ => issues.push(ContentIssue {
            code: "unitgroup_reference_invalid",
            path: PTR.to_string(),
            message: "Reference unit must be an Int5 string.".to_string(),
        }),
    }
    issues
}

// =========================================================================
// Worker-aligned numeric / allocation / classification / unit helpers
// =========================================================================

fn parse_strict_finite_number(raw: Option<&Value>) -> Option<f64> {
    match raw? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let cleaned = s.replace(',', "");
            if !is_strict_numeric(&cleaned) {
                return None;
            }
            cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

fn is_strict_numeric(s: &str) -> bool {
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    if s.is_empty() {
        return false;
    }
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let (int_p, frac_p) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    if (int_p.is_empty() && frac_p.is_empty())
        || !int_p.bytes().all(|b| b.is_ascii_digit())
        || !frac_p.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    if let Some(es) = exp {
        let digits = es.strip_prefix(['+', '-']).unwrap_or(es);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

fn parse_tidas_perc(raw: Option<&Value>) -> Option<f64> {
    let numeric = match raw? {
        Value::String(s) => {
            let token = s.trim();
            if token.is_empty() || token.contains('%') || !is_strict_numeric(token) {
                return None;
            }
            token.parse::<f64>().unwrap()
        }
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => return None,
    };
    if !numeric.is_finite() || !(0.0..=100.0).contains(&numeric) {
        return None;
    }
    Some(numeric / 100.0)
}

fn parse_legacy_perc(raw: Option<&Value>) -> Option<f64> {
    if let Some(Value::String(s)) = raw {
        let token = s.trim();
        let stripped = token.strip_suffix('%').map_or(token, str::trim);
        return parse_tidas_perc(Some(&Value::String(stripped.to_string())));
    }
    parse_tidas_perc(raw)
}

fn parse_legacy_targetless_full_fraction(raw: Option<&Value>) -> Option<f64> {
    if let Some(Value::String(s)) = raw
        && s.trim() == "100%"
    {
        return Some(1.0);
    }
    parse_tidas_perc(raw).filter(|&v| v == 1.0)
}

fn parse_worker_exchange_direction(value: Option<&Value>) -> Option<&'static str> {
    match trimmed_str(value) {
        Some("Input") => Some("Input"),
        Some("Output") => Some("Output"),
        _ => None,
    }
}

struct ProcessAllocationContext {
    reference_internal_id: Option<String>,
    reference_exchange_count: usize,
    valid_exchange_ids: BTreeSet<String>,
    duplicate_exchange_ids: BTreeSet<String>,
    exchange_directions: BTreeMap<String, Option<&'static str>>,
    exchange_flow_types: BTreeMap<String, &'static str>,
    has_targeted: bool,
    has_legacy_targetless: bool,
    legacy_output_mode: &'static str,
    legacy_output_fraction: f64,
}

fn build_process_allocation_context(
    raw_exchanges: &[&Value],
    reference_internal_id: Option<String>,
    resolve_flow_type: &dyn Fn(&str, &str) -> &'static str,
) -> ProcessAllocationContext {
    let mut id_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut exchange_directions: BTreeMap<String, Option<&'static str>> = BTreeMap::new();
    let mut exchange_flow_types: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut reference_exchange_count = 0usize;
    let mut has_targeted = false;
    let mut has_legacy_targetless = false;
    let mut has_malformed = false;
    let mut legacy_entries: Vec<(Option<String>, Option<&'static str>, Option<&Value>)> =
        Vec::new();

    for item in raw_exchanges {
        let Some(exch) = item.as_object() else {
            continue;
        };
        let id = exact_str(exch.get("@dataSetInternalID")).map(ToString::to_string);
        let dir = parse_worker_exchange_direction(exch.get("exchangeDirection"));
        if let Some(ref id_str) = id {
            *id_counts.entry(id_str.clone()).or_insert(0) += 1;
            exchange_directions.insert(id_str.clone(), dir);
            let empty_ref = Map::new();
            let r = exch
                .get("referenceToFlowDataSet")
                .and_then(Value::as_object)
                .unwrap_or(&empty_ref);
            let fid = exact_str(r.get("@refObjectId"));
            let fver = exact_str(r.get("@version"));
            let ftype = exact_str(r.get("@type"));
            let ft = match (fid, fver, ftype) {
                (Some(i), Some(v), Some("flow data set")) => resolve_flow_type(i, v),
                _ => "unresolved",
            };
            exchange_flow_types.insert(id_str.clone(), ft);
            if reference_internal_id.as_deref() == Some(id_str.as_str()) {
                reference_exchange_count += 1;
            }
        }
        if let Some(allocs) = exch.get("allocations") {
            let Some(alloc_obj) = allocs.as_object() else {
                has_malformed = true;
                continue;
            };
            let Some(alloc) = alloc_obj.get("allocation") else {
                has_malformed = true;
                continue;
            };
            if alloc.as_object().is_some_and(Map::is_empty) {
                continue;
            }
            let entries: Option<Vec<&Value>> = match alloc {
                Value::Array(arr) => Some(arr.iter().collect()),
                Value::Object(_) => Some(vec![alloc]),
                _ => None,
            };
            let Some(entries) = entries.filter(|e| !e.is_empty()) else {
                has_malformed = true;
                continue;
            };
            if entries.len() == 1
                && let Some(first_obj) = entries[0].as_object()
                && !first_obj.contains_key("@internalReferenceToCoProduct")
            {
                has_legacy_targetless = true;
                legacy_entries.push((id, dir, first_obj.get("@allocatedFraction")));
            } else {
                has_targeted = true;
            }
        }
    }

    let mut valid_exchange_ids = BTreeSet::new();
    let mut duplicate_exchange_ids = BTreeSet::new();
    for (id, count) in id_counts {
        if count > 1 {
            duplicate_exchange_ids.insert(id);
        } else {
            valid_exchange_ids.insert(id);
        }
    }

    let mut legacy_output_mode = "none";
    let mut legacy_output_fraction = 1.0;
    if legacy_entries
        .iter()
        .any(|(_, dir, _)| *dir == Some("Output"))
    {
        let all_outputs = legacy_entries
            .iter()
            .all(|(_, dir, _)| *dir == Some("Output"));
        let all_unique = legacy_entries
            .iter()
            .all(|(id, _, _)| id.as_ref().is_some_and(|i| valid_exchange_ids.contains(i)));
        let parsed: Vec<Option<f64>> = legacy_entries
            .iter()
            .map(|(_, _, raw)| parse_legacy_perc(*raw))
            .collect();
        let all_valid = parsed.iter().all(Option::is_some);
        if !all_outputs || !all_unique || !all_valid || has_targeted || has_malformed {
            legacy_output_mode = "invalid";
        } else {
            let sum: f64 = parsed.iter().flatten().sum();
            if (sum - 1.0).abs() > ALLOCATION_SUM_TOLERANCE {
                legacy_output_mode = "invalid";
            } else {
                legacy_output_mode = "valid";
                if let Some(ref_idx) = legacy_entries.iter().position(|(id, _, _)| {
                    reference_internal_id.is_some() && *id == reference_internal_id
                }) {
                    legacy_output_fraction = parsed[ref_idx].unwrap();
                }
            }
        }
    }

    ProcessAllocationContext {
        reference_internal_id,
        reference_exchange_count,
        valid_exchange_ids,
        duplicate_exchange_ids,
        exchange_directions,
        exchange_flow_types,
        has_targeted,
        has_legacy_targetless,
        legacy_output_mode,
        legacy_output_fraction,
    }
}

enum AllocFactor {
    None,
    Valid(f64),
    Invalid,
}

fn resolve_explicit_allocation_factor(
    exchange: &Map<String, Value>,
    ctx: &ProcessAllocationContext,
) -> AllocFactor {
    let internal_id = exact_str(exchange.get("@dataSetInternalID"));
    let is_ref = ctx.reference_internal_id.as_deref() == internal_id
        && internal_id.is_some()
        && ctx.reference_exchange_count == 1;

    if ctx.legacy_output_mode == "invalid" {
        return AllocFactor::Invalid;
    }
    if ctx.legacy_output_mode == "valid" {
        return AllocFactor::Valid(if is_ref {
            1.0
        } else {
            ctx.legacy_output_fraction
        });
    }
    let Some(allocs) = exchange.get("allocations") else {
        return AllocFactor::None;
    };
    let Some(raw_alloc) = allocs.as_object().and_then(|o| o.get("allocation")) else {
        return AllocFactor::Invalid;
    };
    if raw_alloc.as_object().is_some_and(Map::is_empty) {
        return AllocFactor::None;
    }
    let entries: Vec<&Value> = match raw_alloc {
        Value::Array(arr) if !arr.is_empty() => arr.iter().collect(),
        Value::Object(_) => vec![raw_alloc],
        _ => return AllocFactor::Invalid,
    };
    let Some(ref_id) = ctx.reference_internal_id.as_deref() else {
        return AllocFactor::Invalid;
    };
    if ctx.reference_exchange_count != 1 || !ctx.valid_exchange_ids.contains(ref_id) {
        return AllocFactor::Invalid;
    }
    if ctx.has_targeted && ctx.has_legacy_targetless {
        return AllocFactor::Invalid;
    }
    if entries.len() == 1
        && let Some(first_obj) = entries[0].as_object()
        && !first_obj.contains_key("@internalReferenceToCoProduct")
    {
        return match parse_legacy_targetless_full_fraction(first_obj.get("@allocatedFraction")) {
            Some(f) => AllocFactor::Valid(f),
            None => AllocFactor::Invalid,
        };
    }

    let mut seen_targets = BTreeSet::new();
    let mut matched_fraction: Option<f64> = None;
    let mut fraction_sum = 0.0;
    for entry in entries {
        let Some(eobj) = entry.as_object() else {
            return AllocFactor::Invalid;
        };
        let Some(target_ref) = exact_str(eobj.get("@internalReferenceToCoProduct")) else {
            return AllocFactor::Invalid;
        };
        if !ctx.valid_exchange_ids.contains(target_ref)
            || ctx
                .exchange_directions
                .get(target_ref)
                .copied()
                .flatten()
                .is_none()
            || !seen_targets.insert(target_ref.to_string())
        {
            return AllocFactor::Invalid;
        }
        let target_ft = ctx.exchange_flow_types.get(target_ref).copied();
        if !matches!(target_ft, Some("Product flow" | "Waste flow")) {
            return AllocFactor::Invalid;
        }
        let Some(fraction) = parse_tidas_perc(eobj.get("@allocatedFraction")) else {
            return AllocFactor::Invalid;
        };
        fraction_sum += fraction;
        if target_ref == ref_id {
            matched_fraction = Some(fraction);
        }
    }
    if (fraction_sum - 1.0).abs() > ALLOCATION_SUM_TOLERANCE {
        return AllocFactor::Invalid;
    }
    if is_ref {
        return AllocFactor::Valid(1.0);
    }
    AllocFactor::Valid(matched_fraction.unwrap_or(0.0))
}

struct WorkerAmount {
    status: &'static str,
    value: Option<f64>,
    attributed_value: Option<f64>,
    allocation_zero: bool,
    is_negative: bool,
}

fn parse_worker_calculation_amount(
    exchange: &Map<String, Value>,
    ctx: &ProcessAllocationContext,
) -> WorkerAmount {
    let raw = if exchange.contains_key("resultingAmount") {
        exchange.get("resultingAmount")
    } else if exchange.contains_key("meanAmount") {
        exchange.get("meanAmount")
    } else {
        exchange.get("meanValue")
    };
    let Some(parsed) = parse_strict_finite_number(raw) else {
        return WorkerAmount {
            status: "invalid",
            value: None,
            attributed_value: None,
            allocation_zero: false,
            is_negative: false,
        };
    };
    let factor = match resolve_explicit_allocation_factor(exchange, ctx) {
        AllocFactor::Invalid => {
            return WorkerAmount {
                status: "invalid",
                value: None,
                attributed_value: None,
                allocation_zero: false,
                is_negative: false,
            };
        }
        AllocFactor::None => None,
        AllocFactor::Valid(f) => Some(f),
    };
    if parsed == 0.0 {
        return WorkerAmount {
            status: "exact_zero",
            value: Some(0.0),
            attributed_value: Some(0.0),
            allocation_zero: false,
            is_negative: false,
        };
    }
    let attributed = match factor {
        None => parsed,
        Some(f) => parsed * f,
    };
    if attributed == 0.0 {
        return WorkerAmount {
            status: "exact_zero",
            value: Some(parsed),
            attributed_value: Some(0.0),
            allocation_zero: true,
            is_negative: parsed < 0.0,
        };
    }
    WorkerAmount {
        status: "finite_nonzero",
        value: Some(parsed),
        attributed_value: Some(attributed),
        allocation_zero: false,
        is_negative: attributed < 0.0,
    }
}

#[derive(Clone)]
struct CategoryNode {
    level: &'static str,
    cat_id: &'static str,
    label: &'static str,
}

impl CategoryNode {
    fn to_json(&self) -> Value {
        json!({
            "level": self.level,
            "catId": self.cat_id,
            "label": self.label,
        })
    }
}

#[derive(Clone)]
struct FlowClassification {
    status: &'static str,
    flow_type: Option<String>,
    canonical_role: Option<&'static str>,
    expected_direction: Option<&'static str>,
    compartment_cat_id: Option<&'static str>,
    category_path: Vec<CategoryNode>,
    unresolved_reason: Option<&'static str>,
}

type SingleCatResult = Result<
    (CategoryRule, Option<&'static str>, Vec<CategoryNode>),
    (&'static str, Vec<CategoryNode>),
>;

fn evaluate_single_categorization(entry: &Value) -> SingleCatResult {
    let Some(obj) = entry.as_object() else {
        return Err(("elementary_classification_malformed", Vec::new()));
    };
    let categories = as_vec(obj.get("common:category"));
    if categories.is_empty() {
        return Err(("elementary_classification_missing", Vec::new()));
    }
    let mut path_nodes = Vec::new();
    let mut leaf_rule: Option<&CategoryRule> = None;
    let mut prev_cat_id: Option<&str> = None;
    for (idx, node) in categories.iter().enumerate() {
        let Some(nobj) = node.as_object() else {
            return Err(("elementary_classification_malformed", path_nodes));
        };
        let (Some(cat_id), Some(level)) =
            (exact_str(nobj.get("@catId")), exact_str(nobj.get("@level")))
        else {
            return Err(("elementary_classification_malformed", path_nodes));
        };
        let Some(rule) = lookup_category(cat_id) else {
            return Err(("elementary_category_unrecognized", path_nodes));
        };
        if level != idx.to_string() || level != rule.level {
            return Err(("elementary_classification_level_invalid", path_nodes));
        }
        if let Some(raw_text) = nobj.get("#text")
            && trimmed_str(Some(raw_text)) != Some(rule.label)
        {
            return Err(("elementary_classification_text_mismatch", path_nodes));
        }
        if let Some(prev) = prev_cat_id
            && !cat_id.starts_with(&format!("{prev}."))
        {
            return Err(("elementary_classification_hierarchy_invalid", path_nodes));
        }
        path_nodes.push(CategoryNode {
            level: rule.level,
            cat_id: rule.cat_id,
            label: rule.label,
        });
        leaf_rule = Some(rule);
        prev_cat_id = Some(rule.cat_id);
    }
    let resolved = *leaf_rule.unwrap();
    let compartment = path_nodes.get(1).map(|n| n.cat_id);
    Ok((resolved, compartment, path_nodes))
}

fn leaves_compatible(left: &str, right: &str) -> bool {
    left == right
        || left.starts_with(&format!("{right}."))
        || right.starts_with(&format!("{left}."))
}

fn resolve_canonical_elementary_classification(
    flow_doc: &Map<String, Value>,
) -> FlowClassification {
    let empty = Map::new();
    let root = flow_doc
        .get("flowDataSet")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let raw_type = root
        .get("modellingAndValidation")
        .and_then(Value::as_object)
        .and_then(|m| m.get("LCIMethod"))
        .and_then(Value::as_object)
        .and_then(|l| l.get("typeOfDataSet"));
    let flow_type_str = exact_str(raw_type);
    if matches!(flow_type_str, Some("Product flow" | "Waste flow")) {
        return FlowClassification {
            status: "non_elementary",
            flow_type: flow_type_str.map(ToString::to_string),
            canonical_role: None,
            expected_direction: None,
            compartment_cat_id: None,
            category_path: Vec::new(),
            unresolved_reason: None,
        };
    }
    if flow_type_str != Some("Elementary flow") {
        return FlowClassification {
            status: "unresolved",
            flow_type: flow_type_str.map(ToString::to_string),
            canonical_role: None,
            expected_direction: None,
            compartment_cat_id: None,
            category_path: Vec::new(),
            unresolved_reason: Some("flow_type_unrecognized"),
        };
    }
    let cats = as_vec(
        root.get("flowInformation")
            .and_then(Value::as_object)
            .and_then(|fi| fi.get("dataSetInformation"))
            .and_then(Value::as_object)
            .and_then(|dsi| dsi.get("classificationInformation"))
            .and_then(Value::as_object)
            .and_then(|ci| ci.get("common:elementaryFlowCategorization")),
    );
    if cats.is_empty() {
        return FlowClassification {
            status: "unresolved",
            flow_type: Some("Elementary flow".to_string()),
            canonical_role: None,
            expected_direction: None,
            compartment_cat_id: None,
            category_path: Vec::new(),
            unresolved_reason: Some("elementary_classification_missing"),
        };
    }
    let mut valid = Vec::new();
    for entry in cats {
        match evaluate_single_categorization(entry) {
            Ok(item) => valid.push(item),
            Err((reason, path)) => {
                return FlowClassification {
                    status: "unresolved",
                    flow_type: Some("Elementary flow".to_string()),
                    canonical_role: None,
                    expected_direction: None,
                    compartment_cat_id: None,
                    category_path: path,
                    unresolved_reason: Some(reason),
                };
            }
        }
    }
    for i in 0..valid.len() {
        for j in (i + 1)..valid.len() {
            if !leaves_compatible(valid[i].0.cat_id, valid[j].0.cat_id) {
                return FlowClassification {
                    status: "unresolved",
                    flow_type: Some("Elementary flow".to_string()),
                    canonical_role: None,
                    expected_direction: None,
                    compartment_cat_id: None,
                    category_path: valid[0].2.clone(),
                    unresolved_reason: Some("elementary_classification_conflicting"),
                };
            }
        }
    }
    valid.sort_by_key(|a| std::cmp::Reverse(a.2.len()));
    let (leaf, compartment, path) = valid.into_iter().next().unwrap();
    if leaf.role == "unresolved" || leaf.expected_direction.is_none() {
        return FlowClassification {
            status: "unresolved",
            flow_type: Some("Elementary flow".to_string()),
            canonical_role: None,
            expected_direction: None,
            compartment_cat_id: None,
            category_path: path,
            unresolved_reason: Some("canonical_category_direction_unmapped"),
        };
    }
    let Some(comp_id) = compartment else {
        return FlowClassification {
            status: "unresolved",
            flow_type: Some("Elementary flow".to_string()),
            canonical_role: None,
            expected_direction: None,
            compartment_cat_id: None,
            category_path: path,
            unresolved_reason: Some("elementary_classification_incomplete_compartment"),
        };
    };
    FlowClassification {
        status: "mapped",
        flow_type: Some("Elementary flow".to_string()),
        canonical_role: Some(leaf.role),
        expected_direction: leaf.expected_direction,
        compartment_cat_id: Some(comp_id),
        category_path: path,
        unresolved_reason: None,
    }
}

fn identity_key(id: &str, version: &str) -> String {
    format!("{}@{version}", id.to_ascii_lowercase())
}

fn exact_typed_reference(ref_val: Option<&Value>, expected_type: &str) -> Option<(String, String)> {
    let obj = ref_val?.as_object()?;
    if exact_str(obj.get("@type")) != Some(expected_type) {
        return None;
    }
    let id = exact_str(obj.get("@refObjectId"))?;
    let ver = exact_str(obj.get("@version"))?;
    if !is_uuid_ci(id) || !is_version(ver) {
        return None;
    }
    Some((id.to_string(), ver.to_string()))
}

fn unresolved_ref_prop(reason: &str, fp: Option<(&str, &str)>, ug: Option<(&str, &str)>) -> Value {
    json!({
        "status": "unresolved",
        "reason": reason,
        "flowPropertyId": fp.map(|(i, _)| i),
        "flowPropertyVersion": fp.map(|(_, v)| v),
        "unitGroupId": ug.map(|(i, _)| i),
        "unitGroupVersion": ug.map(|(_, v)| v),
        "referenceUnit": Value::Null,
    })
}

fn resolve_flow_reference_property_unit(
    flow_doc: &Map<String, Value>,
    flow_props_by_key: &BTreeMap<String, Value>,
    unit_groups_by_key: &BTreeMap<String, Value>,
    conflicting_fp: &BTreeSet<String>,
    conflicting_ug: &BTreeSet<String>,
) -> Value {
    if !collect_flow_reference_property_issues(flow_doc).is_empty() {
        return unresolved_ref_prop("flow_reference_property_invalid", None, None);
    }
    let root = flow_doc["flowDataSet"].as_object().unwrap();
    let ref_id =
        root["flowInformation"]["quantitativeReference"]["referenceToReferenceFlowProperty"]
            .as_str()
            .unwrap();
    let props = as_vec(root["flowProperties"].get("flowProperty"));
    let ref_prop = props
        .into_iter()
        .find(|p| p["@dataSetInternalID"].as_str() == Some(ref_id))
        .unwrap();
    let Some((fp_id, fp_ver)) = exact_typed_reference(
        ref_prop.get("referenceToFlowPropertyDataSet"),
        "flow property data set",
    ) else {
        return unresolved_ref_prop("flow_reference_property_ref_invalid", None, None);
    };
    let fp_key = identity_key(&fp_id, &fp_ver);
    if conflicting_fp.contains(&fp_key) {
        return unresolved_ref_prop(
            "flow_property_evidence_conflict",
            Some((&fp_id, &fp_ver)),
            None,
        );
    }
    let Some(fp_doc) = flow_props_by_key.get(&fp_key) else {
        return unresolved_ref_prop(
            "flow_property_document_missing",
            Some((&fp_id, &fp_ver)),
            None,
        );
    };
    let ug_ref_val = fp_doc
        .get("flowPropertyDataSet")
        .and_then(|r| r.get("flowPropertiesInformation"))
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(|q| q.get("referenceToReferenceUnitGroup"));
    let Some((ug_id, ug_ver)) = exact_typed_reference(ug_ref_val, "unit group data set") else {
        return unresolved_ref_prop(
            "flow_property_unit_group_ref_invalid",
            Some((&fp_id, &fp_ver)),
            None,
        );
    };
    let ug_key = identity_key(&ug_id, &ug_ver);
    if conflicting_ug.contains(&ug_key) {
        return unresolved_ref_prop(
            "unit_group_evidence_conflict",
            Some((&fp_id, &fp_ver)),
            Some((&ug_id, &ug_ver)),
        );
    }
    let Some(ug_doc) = unit_groups_by_key.get(&ug_key) else {
        return unresolved_ref_prop(
            "unit_group_document_missing",
            Some((&fp_id, &fp_ver)),
            Some((&ug_id, &ug_ver)),
        );
    };
    let ug_map = ug_doc.as_object().unwrap();
    if !collect_unitgroup_content_issues(ug_map).is_empty() {
        return unresolved_ref_prop(
            "unit_group_content_invalid",
            Some((&fp_id, &fp_ver)),
            Some((&ug_id, &ug_ver)),
        );
    }
    let ug_root = ug_map["unitGroupDataSet"].as_object().unwrap();
    let ref_unit_id =
        ug_root["unitGroupInformation"]["quantitativeReference"]["referenceToReferenceUnit"]
            .as_str()
            .unwrap();
    let units = as_vec(ug_root["units"].get("unit"));
    let ref_unit = units
        .iter()
        .find(|u| u["@dataSetInternalID"].as_str() == Some(ref_unit_id))
        .unwrap();
    let unit_name = trimmed_str(ref_unit.get("name"));
    let invalid_any = units
        .iter()
        .any(|u| flow_property_factor(u.get("meanValue")) == FactorKind::Invalid);
    if invalid_any
        || flow_property_factor(ref_unit.get("meanValue")) != FactorKind::One
        || unit_name.is_none()
    {
        return unresolved_ref_prop(
            "unit_group_reference_unit_invalid",
            Some((&fp_id, &fp_ver)),
            Some((&ug_id, &ug_ver)),
        );
    }
    json!({
        "status": "resolved",
        "flowPropertyId": fp_id,
        "flowPropertyVersion": fp_ver,
        "unitGroupId": ug_id,
        "unitGroupVersion": ug_ver,
        "referenceUnit": unit_name.unwrap(),
    })
}

// =========================================================================
// Envelope decoding, input validation & hashing
// =========================================================================

fn exact_dataset_identity(
    payload: &Map<String, Value>,
    kind: &str,
) -> (Option<String>, Option<String>) {
    let (root_key, info_key) = match kind {
        "process" => ("processDataSet", "processInformation"),
        "flow" => ("flowDataSet", "flowInformation"),
        "flowproperty" => ("flowPropertyDataSet", "flowPropertiesInformation"),
        _ => ("unitGroupDataSet", "unitGroupInformation"),
    };
    let Some(root) = payload.get(root_key).and_then(Value::as_object) else {
        return (None, None);
    };
    let id = root
        .get(info_key)
        .and_then(|i| i.get("dataSetInformation"))
        .and_then(|d| d.get("common:UUID"))
        .and_then(|v| exact_str(Some(v)))
        .map(ToString::to_string);
    let ver = root
        .get("administrativeInformation")
        .and_then(|a| a.get("publicationAndOwnership"))
        .and_then(|p| p.get("common:dataSetVersion"))
        .and_then(|v| exact_str(Some(v)))
        .map(ToString::to_string);
    (id, ver)
}

fn extract_reference_exchange_internal_id(process_ds: &Map<String, Value>) -> Option<String> {
    let qr = process_ds
        .get("processInformation")
        .and_then(|i| i.get("quantitativeReference"))
        .and_then(Value::as_object)?;
    if exact_str(qr.get("@type")) != Some("Reference flow(s)") {
        return None;
    }
    let unwrapped = match qr.get("referenceToReferenceFlow")? {
        Value::Array(arr) => (arr.len() == 1).then(|| &arr[0])?,
        other => other,
    };
    exact_str(Some(unwrapped)).map(ToString::to_string)
}

fn is_eligible_for_scope(
    scope_kind: &str,
    actor_user_id: Option<&str>,
    state_code: i64,
    owner_user_id: Option<&str>,
) -> Result<(), &'static str> {
    if state_code == 100 {
        return Ok(());
    }
    if scope_kind == "public_release" {
        return Err("public_scope_contains_non_published");
    }
    if state_code != 0 {
        return Err("unsupported_state_code");
    }
    match (actor_user_id, owner_user_id) {
        (Some(a), Some(o)) if a.eq_ignore_ascii_case(o) => Ok(()),
        _ => Err("foreign_draft_forbidden"),
    }
}

struct NormalizedEnvelope {
    payload: Value,
    state_code: Option<i64>,
    owner_user_id: Option<String>,
    expected_sha256: Option<String>,
    ambiguous: bool,
    invalid_reason: Option<&'static str>,
}

fn extract_strict_canonical_envelope(
    raw: &Map<String, Value>,
    allowed_roots: &[&str],
) -> NormalizedEnvelope {
    let mut current = raw;
    let mut state_code: Option<i64> = None;
    let mut owner_user_id: Option<String> = None;
    let mut expected_sha256: Option<String> = None;

    for _ in 0..4 {
        for key in ["stateCode", "state_code"] {
            if let Some(val) = current.get(key).filter(|v| !v.is_null()) {
                let Some(int_val) = json_int(Some(val)) else {
                    return NormalizedEnvelope {
                        payload: Value::Object(current.clone()),
                        state_code,
                        owner_user_id,
                        expected_sha256,
                        ambiguous: true,
                        invalid_reason: Some("evidence_state_code_invalid"),
                    };
                };
                if state_code.is_some_and(|prev| prev != int_val) {
                    return NormalizedEnvelope {
                        payload: Value::Object(current.clone()),
                        state_code,
                        owner_user_id,
                        expected_sha256,
                        ambiguous: true,
                        invalid_reason: Some("evidence_state_code_conflict"),
                    };
                }
                state_code = Some(int_val);
            }
        }
        for key in ["ownerUserId", "user_id", "owner"] {
            if let Some(val) = current.get(key).filter(|v| !v.is_null()) {
                let Some(s) = val.as_str() else {
                    return NormalizedEnvelope {
                        payload: Value::Object(current.clone()),
                        state_code,
                        owner_user_id,
                        expected_sha256,
                        ambiguous: true,
                        invalid_reason: Some("evidence_owner_invalid"),
                    };
                };
                if !s.is_empty() && s != s.trim() {
                    return NormalizedEnvelope {
                        payload: Value::Object(current.clone()),
                        state_code,
                        owner_user_id,
                        expected_sha256,
                        ambiguous: true,
                        invalid_reason: Some("evidence_owner_invalid"),
                    };
                }
                if !s.is_empty() {
                    if owner_user_id
                        .as_deref()
                        .is_some_and(|prev| !prev.eq_ignore_ascii_case(s))
                    {
                        return NormalizedEnvelope {
                            payload: Value::Object(current.clone()),
                            state_code,
                            owner_user_id,
                            expected_sha256,
                            ambiguous: true,
                            invalid_reason: Some("evidence_owner_conflict"),
                        };
                    }
                    owner_user_id = Some(s.to_string());
                }
            }
        }
        if let Some(val) = current.get("expectedSha256") {
            let Some(s) = val.as_str().filter(|s| is_sha256(s)) else {
                return NormalizedEnvelope {
                    payload: Value::Object(current.clone()),
                    state_code,
                    owner_user_id,
                    expected_sha256,
                    ambiguous: true,
                    invalid_reason: Some("evidence_expected_sha256_invalid"),
                };
            };
            if expected_sha256.as_deref().is_some_and(|prev| prev != s) {
                return NormalizedEnvelope {
                    payload: Value::Object(current.clone()),
                    state_code,
                    owner_user_id,
                    expected_sha256,
                    ambiguous: true,
                    invalid_reason: Some("evidence_expected_sha256_invalid"),
                };
            }
            expected_sha256 = Some(s.to_string());
        }

        let transport_keys: Vec<&str> = TRANSPORT_WRAPPER_KEYS
            .iter()
            .copied()
            .filter(|&k| current.contains_key(k))
            .collect();
        let root_keys: Vec<&str> = DATASET_ROOT_KEYS
            .iter()
            .copied()
            .filter(|&k| current.contains_key(k))
            .collect();
        if transport_keys.len() > 1
            || root_keys.len() > 1
            || (!transport_keys.is_empty() && !root_keys.is_empty())
        {
            return NormalizedEnvelope {
                payload: Value::Object(current.clone()),
                state_code,
                owner_user_id,
                expected_sha256,
                ambiguous: true,
                invalid_reason: Some("evidence_envelope_ambiguous"),
            };
        }
        if transport_keys.len() == 1 {
            let Some(next) = current[transport_keys[0]].as_object() else {
                return NormalizedEnvelope {
                    payload: Value::Object(current.clone()),
                    state_code,
                    owner_user_id,
                    expected_sha256,
                    ambiguous: true,
                    invalid_reason: Some("evidence_envelope_malformed"),
                };
            };
            current = next;
            continue;
        }
        let matched = allowed_roots
            .iter()
            .any(|&k| current.get(k).is_some_and(Value::is_object));
        if !matched {
            return NormalizedEnvelope {
                payload: Value::Object(current.clone()),
                state_code,
                owner_user_id,
                expected_sha256,
                ambiguous: true,
                invalid_reason: Some("evidence_payload_unrecognized"),
            };
        }
        let mut leaf = Map::new();
        for (k, v) in current {
            if !ENVELOPE_METADATA_KEYS.contains(&k.as_str()) {
                leaf.insert(k.clone(), v.clone());
            }
        }
        return NormalizedEnvelope {
            payload: Value::Object(leaf),
            state_code,
            owner_user_id,
            expected_sha256,
            ambiguous: false,
            invalid_reason: None,
        };
    }

    NormalizedEnvelope {
        payload: Value::Object(current.clone()),
        state_code,
        owner_user_id,
        expected_sha256,
        ambiguous: true,
        invalid_reason: Some("evidence_envelope_ambiguous"),
    }
}

fn normalize_evidence_envelope(raw: &Map<String, Value>) -> NormalizedEnvelope {
    extract_strict_canonical_envelope(
        raw,
        &["flowDataSet", "flowPropertyDataSet", "unitGroupDataSet"],
    )
}

fn normalize_process_envelope(raw: &Map<String, Value>) -> NormalizedEnvelope {
    extract_strict_canonical_envelope(raw, &["processDataSet"])
}

fn dir_err(message: impl Into<String>) -> AppError {
    AppError::cli("ELEMENTARY_DIRECTION_INPUT_INVALID", message, 2)
}

fn assert_dir(cond: bool, message: impl Into<String>) -> Result<(), AppError> {
    if cond { Ok(()) } else { Err(dir_err(message)) }
}

pub fn assert_no_competing_dataset_wrapper(
    payload: &Map<String, Value>,
    label: &str,
) -> Result<(), AppError> {
    let mut competing: Vec<&str> = TRANSPORT_WRAPPER_KEYS
        .iter()
        .copied()
        .filter(|&k| payload.contains_key(k))
        .collect();
    for &k in DATASET_ROOT_KEYS {
        if k != "processDataSet" && payload.contains_key(k) {
            competing.push(k);
        }
    }
    assert_dir(
        competing.is_empty(),
        format!(
            "{label} cannot mix canonical processDataSet with competing wrapper field(s): {}.",
            competing.join(", ")
        ),
    )
}

pub fn validate_evidence_envelope_list(
    entries: &Value,
    label: &str,
) -> Result<Vec<Value>, AppError> {
    let Some(arr) = entries
        .as_array()
        .filter(|a| a.iter().all(Value::is_object))
    else {
        return Err(dir_err(format!(
            "{label} must be an array of JSON objects."
        )));
    };
    for (idx, entry) in arr.iter().enumerate() {
        let norm = normalize_evidence_envelope(entry.as_object().unwrap());
        if norm.ambiguous {
            return Err(dir_err(format!(
                "{label}[{idx}] has malformed or conflicting evidence envelope ({}).",
                norm.invalid_reason.unwrap_or("unknown")
            )));
        }
    }
    Ok(arr.clone())
}

fn assert_valid_process_structure(
    payload: &Map<String, Value>,
    label: &str,
) -> Result<NormalizedEnvelope, AppError> {
    let decoded = normalize_process_envelope(payload);
    assert_dir(
        !decoded.ambiguous,
        format!(
            "{label} has ambiguous or malformed process envelope ({}).",
            decoded.invalid_reason.unwrap_or("unknown")
        ),
    )?;
    let canon = decoded.payload.as_object().unwrap();
    let (id, ver) = exact_dataset_identity(canon, "process");
    assert_dir(
        id.as_deref().is_some_and(is_uuid_ci) && ver.as_deref().is_some_and(is_version),
        format!("{label} must declare a valid canonical UUID and NN.NN.NNN dataSetVersion."),
    )?;
    let root = canon["processDataSet"].as_object().unwrap();
    let exchanges_node = root.get("exchanges").and_then(Value::as_object);
    assert_dir(
        exchanges_node.is_some(),
        format!("{label}.processDataSet.exchanges must be a non-empty exchanges object."),
    )?;
    let raw_exch = exchanges_node.unwrap().get("exchange");
    let raw_list: Option<Vec<&Value>> = match raw_exch {
        Some(Value::Object(_)) => Some(vec![raw_exch.unwrap()]),
        Some(Value::Array(arr)) => Some(arr.iter().collect()),
        _ => None,
    };
    assert_dir(
        raw_list
            .as_ref()
            .is_some_and(|l| !l.is_empty() && l.iter().all(|v| v.is_object())),
        format!(
            "{label}.processDataSet.exchanges.exchange must be a non-empty object or array of objects."
        ),
    )?;
    let ref_id = extract_reference_exchange_internal_id(root);
    let ref_matches = ref_id.as_deref().map_or(0, |rid| {
        raw_list
            .unwrap()
            .iter()
            .filter(|e| exact_str(e.get("@dataSetInternalID")) == Some(rid))
            .count()
    });
    assert_dir(
        ref_matches == 1,
        format!(
            "{label} must declare a quantitativeReference pointing to exactly one Process exchange."
        ),
    )?;
    Ok(decoded)
}

#[derive(Clone)]
struct IntendedRole {
    exchange_internal_id: String,
    candidate_sha256: String,
    source_role: String,
    source_evidence_ref: String,
}

#[derive(Clone)]
struct ReviewedDecision {
    exchange_internal_id: String,
    candidate_sha256: String,
    flow_id: String,
    flow_version: String,
    decision: String,
    rationale: String,
    reviewed_by: String,
}

fn parse_intended_roles(value: &Value, label: &str) -> Result<Vec<IntendedRole>, AppError> {
    let Some(arr) = value.as_array() else {
        return Err(dir_err(format!(
            "{label} entries require non-empty exchangeInternalId, 64-hex candidateSha256, sourceRole, and sourceEvidenceRef."
        )));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(dir_err(format!(
                "{label} entries require non-empty exchangeInternalId, 64-hex candidateSha256, sourceRole, and sourceEvidenceRef."
            )));
        };
        let eid = obj
            .get("exchangeInternalId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let sha = obj
            .get("candidateSha256")
            .and_then(Value::as_str)
            .filter(|s| is_sha256(s));
        let role = obj
            .get("sourceRole")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let eref = obj
            .get("sourceEvidenceRef")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let (Some(eid), Some(sha), Some(role), Some(eref)) = (eid, sha, role, eref) else {
            return Err(dir_err(format!(
                "{label} entries require non-empty exchangeInternalId, 64-hex candidateSha256, sourceRole, and sourceEvidenceRef."
            )));
        };
        out.push(IntendedRole {
            exchange_internal_id: eid.to_string(),
            candidate_sha256: sha.to_string(),
            source_role: role.to_string(),
            source_evidence_ref: eref.to_string(),
        });
    }
    Ok(out)
}

fn parse_reviewed_decisions(value: &Value, label: &str) -> Result<Vec<ReviewedDecision>, AppError> {
    let Some(arr) = value.as_array() else {
        return Err(dir_err(format!(
            "{label} entries require complete non-empty binding metadata (exchangeInternalId, candidateSha256, flowId, flowVersion, decision, rationale, reviewedBy)."
        )));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err(dir_err(format!(
                "{label} entries require complete non-empty binding metadata (exchangeInternalId, candidateSha256, flowId, flowVersion, decision, rationale, reviewedBy)."
            )));
        };
        let eid = obj
            .get("exchangeInternalId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let sha = obj
            .get("candidateSha256")
            .and_then(Value::as_str)
            .filter(|s| is_sha256(s));
        let fid = obj
            .get("flowId")
            .and_then(Value::as_str)
            .filter(|s| is_uuid_ci(s));
        let fver = obj
            .get("flowVersion")
            .and_then(Value::as_str)
            .filter(|s| is_version(s));
        let dec = obj
            .get("decision")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let rat = obj
            .get("rationale")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let by = obj
            .get("reviewedBy")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let (Some(eid), Some(sha), Some(fid), Some(fver), Some(dec), Some(rat), Some(by)) =
            (eid, sha, fid, fver, dec, rat, by)
        else {
            return Err(dir_err(format!(
                "{label} entries require complete non-empty binding metadata (exchangeInternalId, candidateSha256, flowId, flowVersion, decision, rationale, reviewedBy)."
            )));
        };
        out.push(ReviewedDecision {
            exchange_internal_id: eid.to_string(),
            candidate_sha256: sha.to_string(),
            flow_id: fid.to_string(),
            flow_version: fver.to_string(),
            decision: dec.to_string(),
            rationale: rat.to_string(),
            reviewed_by: by.to_string(),
        });
    }
    Ok(out)
}

#[derive(Clone)]
pub struct ScopeEntry {
    pub process_id: String,
    pub process_version: String,
    pub state_code: i64,
    pub owner_user_id: Option<String>,
    pub payload_sha256: Option<String>,
    pub payload: Value,
}

#[derive(Clone)]
pub struct ScopeInput {
    pub scope_kind: String,
    pub project_ref: String,
    pub actor_user_id: Option<String>,
    pub manifest_id: String,
    pub manifest_sha256: Option<String>,
    pub expected_baseline_sha256: Option<String>,
    pub scan_complete: bool,
    pub incompleteness_reasons: Vec<String>,
    pub entries: Vec<ScopeEntry>,
}

#[derive(Clone)]
pub struct CandidateInput {
    pub payload: Value,
    pub source: Option<String>,
    pub expected_sha256: Option<String>,
    pub state_code: Option<i64>,
    pub owner_user_id: Option<String>,
    intended_roles: Vec<IntendedRole>,
    reviewed_decisions: Vec<ReviewedDecision>,
}

#[derive(Clone)]
pub struct DirectionInput {
    pub candidates: Vec<CandidateInput>,
    pub flow_documents: Vec<Value>,
    pub reference_documents: Vec<Value>,
    pub scope: Option<ScopeInput>,
    pub expected_rule_version: Option<String>,
    pub expected_worker_contract_version: Option<String>,
    pub prior_report: Option<Value>,
}

#[derive(Clone, Default)]
pub struct DirectionBindings {
    pub expected_sha256: Option<String>,
    intended_roles: Vec<IntendedRole>,
    reviewed_decisions: Vec<ReviewedDecision>,
    pub expected_rule_version: Option<String>,
    pub expected_worker_contract_version: Option<String>,
    pub prior_report: Option<Value>,
}

pub fn parse_elementary_direction_bindings(value: &Value) -> Result<DirectionBindings, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(dir_err(
            "elementary direction bindings must be a JSON object.",
        ));
    };
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !BINDING_ALLOWED_KEYS.contains(k))
        .collect();
    assert_dir(
        unknown.is_empty(),
        format!(
            "Unsupported elementary direction binding field(s): {}.",
            unknown.join(", ")
        ),
    )?;
    let mut out = DirectionBindings::default();
    if let Some(v) = obj.get("expectedSha256") {
        assert_dir(
            v.as_str().is_some_and(is_sha256),
            "expectedSha256 must be a 64-char lowercase hex SHA-256.",
        )?;
        out.expected_sha256 = Some(v.as_str().unwrap().to_string());
    }
    if let Some(v) = obj.get("intendedRoles") {
        out.intended_roles = parse_intended_roles(v, "intendedRoles")?;
    }
    if let Some(v) = obj.get("reviewedDecisions") {
        out.reviewed_decisions = parse_reviewed_decisions(v, "reviewedDecisions")?;
    }
    if let Some(v) = obj.get("expectedRuleVersion") {
        assert_dir(
            trimmed_str(Some(v)).is_some(),
            "expectedRuleVersion must be a non-empty string.",
        )?;
        out.expected_rule_version = Some(v.as_str().unwrap().to_string());
    }
    if let Some(v) = obj.get("expectedWorkerContractVersion") {
        assert_dir(
            trimmed_str(Some(v)).is_some(),
            "expectedWorkerContractVersion must be a non-empty string.",
        )?;
        out.expected_worker_contract_version = Some(v.as_str().unwrap().to_string());
    }
    if let Some(v) = obj.get("priorReport").filter(|v| !v.is_null()) {
        assert_dir(v.is_object(), "priorReport must be a JSON object.")?;
        out.prior_report = Some(v.clone());
    }
    Ok(out)
}

pub fn parse_elementary_flow_direction_scope(value: &Value) -> Result<ScopeInput, AppError> {
    let Some(obj) = value.as_object() else {
        return Err(dir_err("scope must be a JSON object."));
    };
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !SCOPE_ALLOWED_KEYS.contains(k))
        .collect();
    assert_dir(
        unknown.is_empty(),
        format!("Unsupported scope field(s): {}.", unknown.join(", ")),
    )?;
    let scope_kind = match obj.get("scopeKind").and_then(Value::as_str) {
        Some(s @ ("editor" | "public_release")) => s.to_string(),
        _ => {
            return Err(dir_err(
                "scope.scopeKind must be \"editor\" or \"public_release\".",
            ));
        }
    };
    let Some(project_ref) = obj.get("projectRef").and_then(Value::as_str) else {
        return Err(dir_err("scope.projectRef must be a string."));
    };
    let Some(manifest_id) = obj.get("manifestId").and_then(Value::as_str) else {
        return Err(dir_err("scope.manifestId must be a string."));
    };
    let Some(scan_complete) = obj.get("scanComplete").and_then(Value::as_bool) else {
        return Err(dir_err("scope.scanComplete must be a boolean."));
    };
    let actor_user_id = match obj.get("actorUserId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() || s == s.trim() => {
            (!s.is_empty()).then(|| s.clone())
        }
        _ => {
            return Err(dir_err(
                "scope.actorUserId must be an exact unpadded string or null.",
            ));
        }
    };
    let manifest_sha256 = match obj.get("manifestSha256") {
        None => None,
        Some(v) => {
            assert_dir(
                v.as_str().is_some_and(is_sha256),
                "scope.manifestSha256 must be a 64-char lowercase hex SHA-256.",
            )?;
            Some(v.as_str().unwrap().to_string())
        }
    };
    let expected_baseline_sha256 = match obj.get("expectedBaselineSha256") {
        None => None,
        Some(v) => {
            assert_dir(
                v.as_str().is_some_and(is_sha256),
                "scope.expectedBaselineSha256 must be a 64-char lowercase hex SHA-256.",
            )?;
            Some(v.as_str().unwrap().to_string())
        }
    };
    let incompleteness_reasons = match obj.get("incompletenessReasons") {
        None => Vec::new(),
        Some(Value::Array(arr)) if arr.iter().all(Value::is_string) => arr
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect(),
        _ => {
            return Err(dir_err(
                "scope.incompletenessReasons must be an array of strings.",
            ));
        }
    };
    let Some(raw_entries) = obj.get("entries").and_then(Value::as_array) else {
        return Err(dir_err(
            "scope.entries must be an array of { processId, processVersion, stateCode, payload: processDataSet } objects.",
        ));
    };
    let mut entries = Vec::with_capacity(raw_entries.len());
    for (idx, raw_entry) in raw_entries.iter().enumerate() {
        let eobj = raw_entry.as_object();
        let basic_ok = eobj.is_some_and(|e| {
            e.keys()
                .all(|k| SCOPE_ENTRY_ALLOWED_KEYS.contains(&k.as_str()))
                && e.get("processId")
                    .and_then(Value::as_str)
                    .is_some_and(is_uuid_ci)
                && e.get("processVersion")
                    .and_then(Value::as_str)
                    .is_some_and(is_version)
                && json_int(e.get("stateCode")).is_some()
                && match e.get("ownerUserId") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(s)) => s.is_empty() || s == s.trim(),
                    _ => false,
                }
                && match e.get("payloadSha256") {
                    None => true,
                    Some(Value::String(s)) => is_sha256(s),
                    _ => false,
                }
                && e.get("payload").is_some_and(Value::is_object)
        });
        assert_dir(
            basic_ok,
            format!(
                "scope.entries[{idx}] must declare valid processId, processVersion, stateCode, and payload."
            ),
        )?;
        let e = eobj.unwrap();
        let state_code = json_int(e.get("stateCode")).unwrap();
        let decoded = assert_valid_process_structure(
            e["payload"].as_object().unwrap(),
            &format!("scope.entries[{idx}].payload"),
        )?;
        assert_dir(
            decoded.state_code.is_none_or(|s| s == state_code),
            format!(
                "scope.entries[{idx}].payload declares a nested state_code conflicting with entry.stateCode."
            ),
        )?;
        let outer_owner = exact_str(e.get("ownerUserId"));
        assert_dir(
            decoded
                .owner_user_id
                .as_deref()
                .is_none_or(|nested| outer_owner.is_some_and(|o| nested.eq_ignore_ascii_case(o))),
            format!(
                "scope.entries[{idx}].payload declares a nested owner conflicting with entry.ownerUserId."
            ),
        )?;
        let declared_sha = e.get("payloadSha256").and_then(Value::as_str);
        assert_dir(
            decoded
                .expected_sha256
                .as_deref()
                .is_none_or(|nested| declared_sha.is_none_or(|outer| nested == outer)),
            format!(
                "scope.entries[{idx}].payload declares a nested expectedSha256 conflicting with entry.payloadSha256."
            ),
        )?;
        entries.push(ScopeEntry {
            process_id: e["processId"].as_str().unwrap().to_string(),
            process_version: e["processVersion"].as_str().unwrap().to_string(),
            state_code,
            owner_user_id: outer_owner.map(ToString::to_string),
            payload_sha256: declared_sha
                .map(ToString::to_string)
                .or(decoded.expected_sha256),
            payload: decoded.payload,
        });
    }
    Ok(ScopeInput {
        scope_kind,
        project_ref: project_ref.to_string(),
        actor_user_id,
        manifest_id: manifest_id.to_string(),
        manifest_sha256,
        expected_baseline_sha256,
        scan_complete,
        incompleteness_reasons,
        entries,
    })
}

fn parse_candidate_entry(entry: &Value, idx: usize) -> Result<CandidateInput, AppError> {
    let Some(obj) = entry.as_object() else {
        return Err(dir_err(format!("candidates[{idx}] must be a JSON object.")));
    };
    if obj.contains_key("processDataSet") {
        assert_dir(
            obj.len() == 1 && obj["processDataSet"].is_object(),
            format!(
                "candidates[{idx}] raw processDataSet form cannot carry sibling wrapper fields; use {{ payload: {{ processDataSet }}, ... }}."
            ),
        )?;
        let decoded = assert_valid_process_structure(obj, &format!("candidates[{idx}]"))?;
        return Ok(CandidateInput {
            payload: decoded.payload,
            source: None,
            expected_sha256: None,
            state_code: None,
            owner_user_id: None,
            intended_roles: Vec::new(),
            reviewed_decisions: Vec::new(),
        });
    }
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !CANDIDATE_ALLOWED_KEYS.contains(k))
        .collect();
    assert_dir(
        unknown.is_empty(),
        format!(
            "candidates[{idx}] contains unsupported field(s): {}.",
            unknown.join(", ")
        ),
    )?;
    let Some(payload_obj) = obj.get("payload").and_then(Value::as_object) else {
        return Err(dir_err(format!(
            "candidates[{idx}] must be a processDataSet or {{ payload: processDataSet, ... }}."
        )));
    };
    let decoded =
        assert_valid_process_structure(payload_obj, &format!("candidates[{idx}].payload"))?;
    let source = match obj.get("source") {
        None => None,
        Some(v) => {
            assert_dir(
                trimmed_str(Some(v)).is_some(),
                format!("candidates[{idx}].source must be a non-empty string."),
            )?;
            Some(v.as_str().unwrap().to_string())
        }
    };
    let outer_sha = match obj.get("expectedSha256") {
        None => None,
        Some(v) => {
            assert_dir(
                v.as_str().is_some_and(is_sha256),
                format!(
                    "candidates[{idx}].expectedSha256 must be a 64-char lowercase hex SHA-256."
                ),
            )?;
            let s = v.as_str().unwrap();
            assert_dir(
                decoded.expected_sha256.as_deref().is_none_or(|n| n == s),
                format!(
                    "candidates[{idx}].payload declares a nested expectedSha256 conflicting with candidate.expectedSha256."
                ),
            )?;
            Some(s.to_string())
        }
    };
    let outer_sc = match obj.get("stateCode") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(sc) = json_int(Some(v)) else {
                return Err(dir_err(format!(
                    "candidates[{idx}].stateCode must be an integer."
                )));
            };
            assert_dir(
                decoded.state_code.is_none_or(|n| n == sc),
                format!(
                    "candidates[{idx}].payload declares a nested state_code conflicting with candidate.stateCode."
                ),
            )?;
            Some(sc)
        }
    };
    let outer_owner = match obj.get("ownerUserId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() || s == s.trim() => {
            let norm = (!s.is_empty()).then_some(s.as_str());
            assert_dir(
                decoded
                    .owner_user_id
                    .as_deref()
                    .is_none_or(|n| norm.is_some_and(|o| n.eq_ignore_ascii_case(o))),
                format!(
                    "candidates[{idx}].payload declares a nested owner conflicting with candidate.ownerUserId."
                ),
            )?;
            norm.map(ToString::to_string)
        }
        _ => {
            return Err(dir_err(format!(
                "candidates[{idx}].ownerUserId must be an exact unpadded string or null."
            )));
        }
    };
    let intended_roles = match obj.get("intendedRoles") {
        None => Vec::new(),
        Some(v) => parse_intended_roles(v, &format!("candidates[{idx}].intendedRoles"))?,
    };
    let reviewed_decisions = match obj.get("reviewedDecisions") {
        None => Vec::new(),
        Some(v) => parse_reviewed_decisions(v, &format!("candidates[{idx}].reviewedDecisions"))?,
    };
    Ok(CandidateInput {
        payload: decoded.payload,
        source,
        expected_sha256: outer_sha.or(decoded.expected_sha256),
        state_code: outer_sc.or(decoded.state_code),
        owner_user_id: outer_owner.or(decoded.owner_user_id),
        intended_roles,
        reviewed_decisions,
    })
}

pub fn parse_elementary_flow_direction_request(
    request: &Map<String, Value>,
) -> Result<DirectionInput, AppError> {
    let unknown: Vec<&str> = request
        .keys()
        .map(String::as_str)
        .filter(|k| !REQUEST_ALLOWED_KEYS.contains(k))
        .collect();
    assert_dir(
        unknown.is_empty(),
        format!(
            "Unsupported check-elementary-directions field(s): {}.",
            unknown.join(", ")
        ),
    )?;
    let Some(raw_cands) = request.get("candidates").and_then(Value::as_array) else {
        return Err(dir_err(
            "check-elementary-directions requires a non-empty candidates array.",
        ));
    };
    assert_dir(
        !raw_cands.is_empty(),
        "check-elementary-directions requires a non-empty candidates array.",
    )?;
    let mut candidates = Vec::with_capacity(raw_cands.len());
    for (idx, item) in raw_cands.iter().enumerate() {
        candidates.push(parse_candidate_entry(item, idx)?);
    }
    let flow_documents = match request.get("flowDocuments") {
        None => Vec::new(),
        Some(v) => validate_evidence_envelope_list(v, "flowDocuments")?,
    };
    let reference_documents = match request.get("referenceDocuments") {
        None => Vec::new(),
        Some(v) => validate_evidence_envelope_list(v, "referenceDocuments")?,
    };
    let scope = match request.get("scope") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_elementary_flow_direction_scope(v)?),
    };
    let expected_rule_version = match request.get("expectedRuleVersion") {
        None => None,
        Some(v) => {
            assert_dir(
                trimmed_str(Some(v)).is_some(),
                "expectedRuleVersion must be a non-empty string.",
            )?;
            Some(v.as_str().unwrap().to_string())
        }
    };
    let expected_worker_contract_version = match request.get("expectedWorkerContractVersion") {
        None => None,
        Some(v) => {
            assert_dir(
                trimmed_str(Some(v)).is_some(),
                "expectedWorkerContractVersion must be a non-empty string.",
            )?;
            Some(v.as_str().unwrap().to_string())
        }
    };
    let prior_report = match request.get("priorReport") {
        None | Some(Value::Null) => None,
        Some(v) => {
            assert_dir(v.is_object(), "priorReport must be a JSON object.")?;
            Some(v.clone())
        }
    };
    Ok(DirectionInput {
        candidates,
        flow_documents,
        reference_documents,
        scope,
        expected_rule_version,
        expected_worker_contract_version,
        prior_report,
    })
}

fn compute_scope_manifest_sha256(scope: &ScopeInput) -> String {
    let mut entries: Vec<(String, Value)> = scope
        .entries
        .iter()
        .map(|entry| {
            let norm = normalize_process_envelope(entry.payload.as_object().unwrap());
            let payload_sha = sha256_json(&norm.payload);
            let pid = entry.process_id.to_ascii_lowercase();
            let sort_key = format!("{pid}|{}|{payload_sha}", entry.process_version);
            let val = json!({
                "processId": pid,
                "processVersion": entry.process_version,
                "stateCode": entry.state_code,
                "ownerUserId": entry.owner_user_id.as_deref().map(str::to_ascii_lowercase),
                "payloadSha256": payload_sha,
            });
            (sort_key, val)
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let vals: Vec<Value> = entries.into_iter().map(|(_, v)| v).collect();
    sha256_json(&json!({
        "scopeKind": scope.scope_kind,
        "projectRef": scope.project_ref,
        "actorUserId": scope.actor_user_id.as_deref().map(str::to_ascii_lowercase),
        "manifestId": scope.manifest_id,
        "scanComplete": scope.scan_complete,
        "entries": vals,
    }))
}

fn make_finding(
    category: &str,
    code: &str,
    flow_id: Option<&str>,
    message: String,
    mut locators: Vec<Value>,
    details: Option<Value>,
    discriminator: Option<&str>,
) -> Value {
    locators.sort_by_key(|loc| {
        serde_json::to_string(&json!([
            loc.get("processRole").unwrap_or(&Value::Null),
            loc.get("processId").unwrap_or(&Value::Null),
            loc.get("processVersion").unwrap_or(&Value::Null),
            loc.get("exchangePath").unwrap_or(&Value::Null),
            loc.get("flowId").unwrap_or(&Value::Null),
            loc.get("flowVersion").unwrap_or(&Value::Null),
        ]))
        .unwrap()
    });
    let mut hash_obj = Map::new();
    hash_obj.insert("category".to_string(), json!(category));
    hash_obj.insert("code".to_string(), json!(code));
    hash_obj.insert(
        "flowId".to_string(),
        match flow_id {
            Some(f) => json!(f.to_ascii_lowercase()),
            None => Value::Null,
        },
    );
    hash_obj.insert("locators".to_string(), Value::Array(locators.clone()));
    if let Some(disc) = discriminator {
        hash_obj.insert("discriminator".to_string(), json!(disc));
    }
    let finding_id = format!("efd_{}", &sha256_json(&Value::Object(hash_obj))[..16]);
    let mut out = Map::new();
    out.insert("findingId".to_string(), json!(finding_id));
    out.insert("category".to_string(), json!(category));
    out.insert("code".to_string(), json!(code));
    out.insert("severity".to_string(), json!("error"));
    out.insert(
        "blocking".to_string(),
        json!({
            "authoringAdmission": category == "candidate_semantic_defect",
            "calculationReadiness": true,
        }),
    );
    out.insert("flowId".to_string(), json!(flow_id));
    out.insert("message".to_string(), json!(message));
    out.insert("locators".to_string(), Value::Array(locators));
    if let Some(det) = details {
        out.insert("details".to_string(), det);
    }
    Value::Object(out)
}

fn scope_locator() -> Value {
    json!({"processId": Value::Null, "processVersion": Value::Null, "processRole": "scope"})
}

struct InspectedProcess {
    valid_structure: bool,
    structure_reason: Option<&'static str>,
    identity: (Option<String>, Option<String>),
    ref_id: Option<String>,
    raw_exchanges: Vec<Value>,
}

fn inspect_process_payload(canonical: &Map<String, Value>) -> InspectedProcess {
    let Some(root) = canonical.get("processDataSet").and_then(Value::as_object) else {
        return InspectedProcess {
            valid_structure: false,
            structure_reason: Some("process_dataset_missing"),
            identity: (None, None),
            ref_id: None,
            raw_exchanges: Vec::new(),
        };
    };
    let identity = exact_dataset_identity(canonical, "process");
    let ref_id = extract_reference_exchange_internal_id(root);
    let has_valid_identity = identity.0.as_deref().is_some_and(is_uuid_ci)
        && identity.1.as_deref().is_some_and(is_version);
    let Some(exchanges_node) = root.get("exchanges").and_then(Value::as_object) else {
        let reason = if root.contains_key("exchanges") {
            "process_exchanges_malformed"
        } else {
            "process_inventory_empty_or_unreferenced"
        };
        return InspectedProcess {
            valid_structure: false,
            structure_reason: Some(reason),
            identity,
            ref_id,
            raw_exchanges: Vec::new(),
        };
    };
    let raw_exch = exchanges_node.get("exchange");
    let raw_list: Vec<Value> = match raw_exch {
        None => Vec::new(),
        Some(Value::Object(o)) => vec![Value::Object(o.clone())],
        Some(Value::Array(arr)) => arr.clone(),
        Some(_) => {
            return InspectedProcess {
                valid_structure: false,
                structure_reason: Some("process_exchanges_malformed"),
                identity,
                ref_id,
                raw_exchanges: Vec::new(),
            };
        }
    };
    if raw_list.is_empty() {
        return InspectedProcess {
            valid_structure: false,
            structure_reason: Some("process_inventory_empty_or_unreferenced"),
            identity,
            ref_id,
            raw_exchanges: Vec::new(),
        };
    }
    let ref_matches = ref_id.as_deref().map_or(0, |rid| {
        raw_list
            .iter()
            .filter(|e| {
                e.as_object()
                    .is_some_and(|o| exact_str(o.get("@dataSetInternalID")) == Some(rid))
            })
            .count()
    });
    if !has_valid_identity {
        return InspectedProcess {
            valid_structure: false,
            structure_reason: Some("process_identity_invalid"),
            identity,
            ref_id,
            raw_exchanges: raw_list,
        };
    }
    if ref_matches != 1 {
        return InspectedProcess {
            valid_structure: false,
            structure_reason: Some("process_inventory_empty_or_unreferenced"),
            identity,
            ref_id,
            raw_exchanges: raw_list,
        };
    }
    InspectedProcess {
        valid_structure: true,
        structure_reason: None,
        identity,
        ref_id,
        raw_exchanges: raw_list,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_intended_role(
    intended: &IntendedRole,
    reviewed: Option<&ReviewedDecision>,
    classification: &FlowClassification,
    declared_dir: Option<&'static str>,
    amount: &WorkerAmount,
    flow_id: &str,
    flow_version: &str,
    exchange_path: &str,
    locator: &Value,
) -> (Option<Value>, Option<Value>) {
    let role = intended.source_role.as_str();
    if matches!(role, "emission" | "resource_withdrawal") {
        if classification.status != "mapped" || classification.canonical_role != Some(role) {
            let actual = if classification.status == "mapped" {
                classification.canonical_role.unwrap_or("null")
            } else {
                classification.flow_type.as_deref().unwrap_or("null")
            };
            return (
                Some(make_finding(
                    "candidate_semantic_defect",
                    "resource_emission_product_confusion",
                    Some(flow_id),
                    format!(
                        "Intended role {role} at {exchange_path} conflicts with Flow {flow_id}@{flow_version} ({actual})."
                    ),
                    vec![locator.clone()],
                    Some(json!({
                        "intendedRole": role,
                        "sourceEvidenceRef": intended.source_evidence_ref,
                        "flowType": classification.flow_type,
                        "canonicalRole": classification.canonical_role,
                    })),
                    None,
                )),
                None,
            );
        }
        return (None, None);
    }
    if role == "purchased_product_or_service" {
        if classification.status != "non_elementary"
            || classification.flow_type.as_deref() != Some("Product flow")
            || declared_dir == Some("Output")
        {
            return (
                Some(make_finding(
                    "candidate_semantic_defect",
                    "resource_emission_product_confusion",
                    Some(flow_id),
                    format!(
                        "Intended role {role} at {exchange_path} requires a Product flow with Input direction, not {} ({}).",
                        classification.flow_type.as_deref().unwrap_or("null"),
                        declared_dir.unwrap_or("invalid"),
                    ),
                    vec![locator.clone()],
                    Some(json!({
                        "intendedRole": role,
                        "sourceEvidenceRef": intended.source_evidence_ref,
                        "flowType": classification.flow_type,
                        "declaredDirection": declared_dir,
                    })),
                    None,
                )),
                None,
            );
        }
        return (None, None);
    }
    if role == "co_product_or_reference_output" {
        if classification.status != "non_elementary"
            || classification.flow_type.as_deref() != Some("Product flow")
            || declared_dir == Some("Input")
        {
            return (
                Some(make_finding(
                    "candidate_semantic_defect",
                    "resource_emission_product_confusion",
                    Some(flow_id),
                    format!(
                        "Intended role {role} at {exchange_path} requires a Product flow with Output direction, not {} ({}).",
                        classification.flow_type.as_deref().unwrap_or("null"),
                        declared_dir.unwrap_or("invalid"),
                    ),
                    vec![locator.clone()],
                    Some(json!({
                        "intendedRole": role,
                        "sourceEvidenceRef": intended.source_evidence_ref,
                        "flowType": classification.flow_type,
                        "declaredDirection": declared_dir,
                    })),
                    None,
                )),
                None,
            );
        }
        return (None, None);
    }
    if matches!(role, "waste_output" | "waste_input") {
        let expected_waste_dir = if role == "waste_output" {
            "Output"
        } else {
            "Input"
        };
        if classification.status != "non_elementary"
            || classification.flow_type.as_deref() != Some("Waste flow")
            || declared_dir.is_some_and(|d| d != expected_waste_dir)
        {
            return (
                Some(make_finding(
                    "candidate_semantic_defect",
                    "resource_emission_product_confusion",
                    Some(flow_id),
                    format!(
                        "Intended role {role} at {exchange_path} requires a Waste flow with direction {expected_waste_dir}."
                    ),
                    vec![locator.clone()],
                    Some(json!({
                        "intendedRole": role,
                        "sourceEvidenceRef": intended.source_evidence_ref,
                        "flowType": classification.flow_type,
                    })),
                    None,
                )),
                None,
            );
        }
        return (None, None);
    }
    if role == "co2_capture_uptake" {
        let boundary_confirmed = reviewed.is_some_and(|rev| {
            rev.flow_id.eq_ignore_ascii_case(flow_id)
                && rev.flow_version == flow_version
                && rev.decision == "boundary_representation_confirmed"
                && !rev.reviewed_by.trim().is_empty()
                && !rev.rationale.trim().is_empty()
        });
        let admitted = classification.status == "mapped"
            && classification.canonical_role == Some("resource_withdrawal")
            && classification.compartment_cat_id == Some("2.3")
            && declared_dir == Some("Input")
            && amount.status == "finite_nonzero"
            && amount.attributed_value.is_some_and(|v| v > 0.0)
            && boundary_confirmed;
        if admitted {
            return (None, None);
        }
        if classification.status == "mapped"
            && declared_dir.is_some_and(|d| Some(d) != classification.expected_direction)
        {
            return (None, None);
        }
        return (
            None,
            Some(make_finding(
                "unresolved_semantics",
                "capture_uptake_representation_unresolved",
                Some(flow_id),
                format!(
                    "Intentional CO2 capture/uptake at {exchange_path} requires a Resources-from-air (2.3.*) Flow as Input with strictly positive finite attributed withdrawal and reviewed boundary confirmation; automatic direction/sign reversal is forbidden."
                ),
                vec![locator.clone()],
                Some(json!({
                    "intendedRole": role,
                    "sourceEvidenceRef": intended.source_evidence_ref,
                    "flowType": classification.flow_type,
                    "declaredDirection": declared_dir,
                    "amount": amount.value,
                    "attributedAmount": amount.attributed_value,
                    "boundaryConfirmed": boundary_confirmed,
                    "automaticReversalForbidden": true,
                })),
                None,
            )),
        );
    }
    (
        None,
        Some(make_finding(
            "unresolved_semantics",
            "intended_role_unresolved",
            Some(flow_id),
            format!(
                "Intended role \"{role}\" at {exchange_path} is not a recognized canonical source role."
            ),
            vec![locator.clone()],
            Some(json!({
                "intendedRole": role,
                "sourceEvidenceRef": intended.source_evidence_ref,
            })),
            None,
        )),
    )
}

fn verify_freshness(prior: &Map<String, Value>, current: &Value) -> Value {
    let mut stale_reasons: Vec<&'static str> = Vec::new();
    if prior.get("schemaVersion").and_then(Value::as_str) != Some(ELEMENTARY_FLOW_DIRECTION_SCHEMA)
    {
        stale_reasons.push("schema_version_mismatch");
    }
    if prior.get("ruleVersion") != current.get("ruleVersion") {
        stale_reasons.push("rule_version_drift");
    }
    if prior.get("workerContractVersion") != current.get("workerContractVersion") {
        stale_reasons.push("worker_contract_drift");
    }
    let empty = Map::new();
    let prior_scope = prior
        .get("scopeIdentity")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let cur_scope = &current["scopeIdentity"];
    if prior_scope.get("scopeKind") != cur_scope.get("scopeKind")
        || prior_scope.get("projectRef") != cur_scope.get("projectRef")
        || prior_scope.get("actorUserId") != cur_scope.get("actorUserId")
        || prior_scope.get("manifestId") != cur_scope.get("manifestId")
    {
        stale_reasons.push("scope_identity_drift");
    }
    let prior_hashes = prior
        .get("inputHashes")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let cur_hashes = &current["inputHashes"];
    let prior_digest = trimmed_str(prior_hashes.get("reportInputDigest"));
    if sha256_json(prior_hashes.get("candidates").unwrap_or(&Value::Null))
        != sha256_json(&cur_hashes["candidates"])
    {
        stale_reasons.push("candidate_hash_stale");
    }
    if sha256_json(prior_hashes.get("flowDocuments").unwrap_or(&Value::Null))
        != sha256_json(&cur_hashes["flowDocuments"])
        || sha256_json(
            prior_hashes
                .get("referenceDocuments")
                .unwrap_or(&Value::Null),
        ) != sha256_json(&cur_hashes["referenceDocuments"])
    {
        stale_reasons.push("reference_evidence_stale");
    }
    if prior_hashes
        .get("scopeManifestSha256")
        .unwrap_or(&Value::Null)
        != &cur_hashes["scopeManifestSha256"]
        || prior_hashes
            .get("scopeDeclaredManifestSha256")
            .unwrap_or(&Value::Null)
            != &cur_hashes["scopeDeclaredManifestSha256"]
        || prior_hashes
            .get("scopeExpectedBaselineSha256")
            .unwrap_or(&Value::Null)
            != &cur_hashes["scopeExpectedBaselineSha256"]
        || sha256_json(
            prior_hashes
                .get("backgroundDeclaredPayloadHashes")
                .unwrap_or(&Value::Null),
        ) != sha256_json(&cur_hashes["backgroundDeclaredPayloadHashes"])
    {
        stale_reasons.push("selected_baseline_drift");
    }
    if prior_hashes.get("scopeScanComplete") != Some(&cur_hashes["scopeScanComplete"])
        || sha256_json(
            prior_hashes
                .get("scopeIncompletenessReasons")
                .unwrap_or(&Value::Null),
        ) != sha256_json(&cur_hashes["scopeIncompletenessReasons"])
    {
        stale_reasons.push("scope_completeness_drift");
    }
    if !cur_hashes["integrityFailures"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        stale_reasons.push("current_integrity_assertion_failed");
    }
    if prior_digest != cur_hashes["reportInputDigest"].as_str() && stale_reasons.is_empty() {
        stale_reasons.push("report_input_digest_mismatch");
    }
    json!({
        "reusable": stale_reasons.is_empty(),
        "staleReasons": stale_reasons,
        "priorInputDigest": prior_digest,
        "currentInputDigest": cur_hashes["reportInputDigest"],
    })
}

pub fn analyze_elementary_flow_directions(input: &DirectionInput) -> Value {
    let runtime_version = env!("CARGO_PKG_VERSION");
    let mut findings: Vec<Value> = Vec::new();
    let mut incompleteness_reasons: Vec<String> = Vec::new();
    let mut integrity_failures: BTreeSet<String> = BTreeSet::new();

    if let Some(exp) = input.expected_rule_version.as_deref()
        && exp != ELEMENTARY_FLOW_DIRECTION_RULE_VERSION
    {
        incompleteness_reasons.push("rule_version_drift".to_string());
        integrity_failures.insert("rule_version_drift".to_string());
        findings.push(make_finding(
            "scan_incompleteness",
            "rule_version_drift",
            None,
            format!("Expected rule version {exp} does not match current {ELEMENTARY_FLOW_DIRECTION_RULE_VERSION}."),
            vec![scope_locator()],
            None,
            None,
        ));
    }
    if let Some(exp) = input.expected_worker_contract_version.as_deref()
        && exp != WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION
    {
        incompleteness_reasons.push("worker_contract_drift".to_string());
        integrity_failures.insert("worker_contract_drift".to_string());
        findings.push(make_finding(
            "scan_incompleteness",
            "worker_contract_drift",
            None,
            format!("Expected worker contract version {exp} does not match current {WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION}."),
            vec![scope_locator()],
            None,
            None,
        ));
    }

    let scope = input.scope.as_ref();
    let scope_kind = scope.map_or("candidate_only", |s| s.scope_kind.as_str());
    let project_ref = scope.and_then(|s| {
        let t = s.project_ref.trim();
        (!t.is_empty()).then_some(t)
    });
    let actor_user_id = scope.and_then(|s| s.actor_user_id.as_deref());
    let manifest_id = scope.and_then(|s| {
        let t = s.manifest_id.trim();
        (!t.is_empty()).then_some(t)
    });
    let mut scope_declared_reasons: Vec<String> =
        scope.map_or_else(Vec::new, |s| s.incompleteness_reasons.clone());
    scope_declared_reasons.sort();
    let manifest_sha256 = scope.map(compute_scope_manifest_sha256);
    let scope_scan_complete =
        scope.is_some_and(|s| s.scan_complete && scope_declared_reasons.is_empty());

    let mut eligible_bg: Vec<(String, String, Value, String)> = Vec::new();
    let mut manifest_entry_summaries: Vec<Value> = Vec::new();
    let mut bg_declared_hashes: Vec<Value> = Vec::new();

    if let Some(sc) = scope {
        if project_ref.is_none() || manifest_id.is_none() {
            incompleteness_reasons.push("scope_identity_incomplete".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "scope_identity_incomplete",
                None,
                "Scope manifest must declare non-empty projectRef and manifestId.".to_string(),
                vec![scope_locator()],
                None,
                None,
            ));
        }
        if sc.scope_kind == "editor" && !actor_user_id.is_some_and(is_uuid_ci) {
            incompleteness_reasons.push("editor_actor_identity_missing".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "editor_actor_identity_missing",
                None,
                "Editor scope requires a verified actorUserId UUID.".to_string(),
                vec![scope_locator()],
                None,
                None,
            ));
        }
        if !sc.scan_complete {
            let reasons = if scope_declared_reasons.is_empty() {
                vec!["scope_scan_incomplete".to_string()]
            } else {
                scope_declared_reasons.clone()
            };
            incompleteness_reasons.extend(reasons.clone());
            findings.push(make_finding(
                "scan_incompleteness",
                "scope_scan_incomplete",
                None,
                format!(
                    "Frozen {} scope scan is incomplete ({}); calculation readiness is blocked.",
                    sc.scope_kind,
                    reasons.join(", ")
                ),
                vec![scope_locator()],
                Some(json!({"reasons": reasons})),
                None,
            ));
        } else if !scope_declared_reasons.is_empty() {
            incompleteness_reasons.extend(scope_declared_reasons.clone());
            incompleteness_reasons.push("scope_incompleteness_reasons_present".to_string());
            integrity_failures.insert("scope_incompleteness_reasons_present".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "scope_scan_incomplete",
                None,
                format!(
                    "Frozen {} scope declared non-empty incompletenessReasons ({}) alongside scanComplete=true.",
                    sc.scope_kind,
                    scope_declared_reasons.join(", ")
                ),
                vec![scope_locator()],
                Some(json!({"reasons": scope_declared_reasons})),
                None,
            ));
        }
        if let Some(decl_msha) = sc.manifest_sha256.as_deref()
            && Some(decl_msha) != manifest_sha256.as_deref()
        {
            incompleteness_reasons.push("selected_baseline_drift".to_string());
            integrity_failures.insert("manifest_sha256_mismatch".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "selected_baseline_drift",
                None,
                "Declared scope.manifestSha256 does not match the canonical hash of scope.entries."
                    .to_string(),
                vec![scope_locator()],
                Some(json!({
                    "declaredManifestSha256": decl_msha,
                    "computedManifestSha256": manifest_sha256,
                })),
                Some("manifest_sha256_mismatch"),
            ));
        }
        if let Some(exp_base) = sc.expected_baseline_sha256.as_deref()
            && Some(exp_base) != manifest_sha256.as_deref()
        {
            incompleteness_reasons.push("selected_baseline_drift".to_string());
            integrity_failures.insert("expected_baseline_sha256_mismatch".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "selected_baseline_drift",
                None,
                "Selected baseline digest drifted from the frozen scope manifest.".to_string(),
                vec![scope_locator()],
                Some(json!({
                    "expectedBaselineSha256": exp_base,
                    "actualManifestSha256": manifest_sha256,
                })),
                Some("expected_baseline_sha256_mismatch"),
            ));
        }

        for entry in &sc.entries {
            let decoded = normalize_process_envelope(entry.payload.as_object().unwrap());
            let payload_sha = sha256_json(&decoded.payload);
            let owner = entry.owner_user_id.as_deref();
            let effective_sha = entry
                .payload_sha256
                .as_deref()
                .or(decoded.expected_sha256.as_deref());
            bg_declared_hashes.push(json!({
                "processId": entry.process_id,
                "processVersion": entry.process_version,
                "declaredPayloadSha256": effective_sha,
            }));
            let identity = exact_dataset_identity(decoded.payload.as_object().unwrap(), "process");
            let elig =
                is_eligible_for_scope(&sc.scope_kind, actor_user_id, entry.state_code, owner);
            manifest_entry_summaries.push(json!({
                "processId": entry.process_id,
                "processVersion": entry.process_version,
                "stateCode": entry.state_code,
                "ownerUserId": owner,
                "payloadSha256": payload_sha,
                "eligible": elig.is_ok(),
            }));
            if let Err(reason) = elig {
                incompleteness_reasons.push(reason.to_string());
                integrity_failures.insert(reason.to_string());
                findings.push(make_finding(
                    "scan_incompleteness",
                    reason,
                    None,
                    format!(
                        "Background process {}@{} (state_code={}) is outside {scope_kind} scope eligibility.",
                        entry.process_id, entry.process_version, entry.state_code
                    ),
                    vec![json!({
                        "processId": entry.process_id,
                        "processVersion": entry.process_version,
                        "processRole": "background",
                    })],
                    Some(json!({
                        "stateCode": entry.state_code,
                        "ownerUserId": owner,
                        "scopeKind": scope_kind,
                    })),
                    None,
                ));
                continue;
            }
            if effective_sha.is_some_and(|s| s != payload_sha)
                || !identity
                    .0
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&entry.process_id))
                || identity.1.as_deref() != Some(entry.process_version.as_str())
            {
                incompleteness_reasons.push("selected_baseline_drift".to_string());
                integrity_failures.insert("entry_payload_drift".to_string());
                findings.push(make_finding(
                    "scan_incompleteness",
                    "selected_baseline_drift",
                    None,
                    format!(
                        "Background process {}@{} drifted from its declared manifest identity or hash.",
                        entry.process_id, entry.process_version
                    ),
                    vec![json!({
                        "processId": entry.process_id,
                        "processVersion": entry.process_version,
                        "processRole": "background",
                    })],
                    None,
                    Some("entry_payload_drift"),
                ));
                continue;
            }
            eligible_bg.push((
                entry.process_id.clone(),
                entry.process_version.clone(),
                decoded.payload,
                payload_sha,
            ));
        }
    } else {
        incompleteness_reasons.push("scope_manifest_missing".to_string());
        findings.push(make_finding(
            "scan_incompleteness",
            "scope_manifest_missing",
            None,
            "No frozen editor or public_release scope manifest was supplied; calculation readiness cannot be certified from candidate payloads alone.".to_string(),
            vec![scope_locator()],
            None,
            None,
        ));
    }

    // Evidence ingestion
    let mut fp_by_key: BTreeMap<String, (Value, String)> = BTreeMap::new();
    let mut conflict_fp: BTreeSet<String> = BTreeSet::new();
    let mut ug_by_key: BTreeMap<String, (Value, String)> = BTreeMap::new();
    let mut conflict_ug: BTreeSet<String> = BTreeSet::new();
    let mut raw_flows: Vec<(Value, String)> = Vec::new();
    let mut flow_hash_records: Vec<Value> = Vec::new();
    let mut ref_hash_records: Vec<Value> = Vec::new();

    for (channel, docs) in [
        ("referenceDocuments", &input.reference_documents),
        ("flowDocuments", &input.flow_documents),
    ] {
        for doc in docs {
            let norm = normalize_evidence_envelope(doc.as_object().unwrap());
            let payload_sha = sha256_json(&norm.payload);
            let pmap = norm.payload.as_object().unwrap();
            let kind = if pmap.get("flowDataSet").is_some_and(Value::is_object) {
                "flow"
            } else if pmap
                .get("flowPropertyDataSet")
                .is_some_and(Value::is_object)
            {
                "flowproperty"
            } else {
                "unitgroup"
            };
            let identity = exact_dataset_identity(pmap, kind);
            let hrec = json!({
                "kind": kind,
                "id": identity.0,
                "version": identity.1,
                "payloadSha256": payload_sha,
                "declaredExpectedSha256": norm.expected_sha256,
                "metadataStatus": "ok",
                "stateCode": norm.state_code,
                "ownerUserId": norm.owner_user_id,
            });
            if channel == "flowDocuments" || kind == "flow" {
                flow_hash_records.push(hrec);
            } else {
                ref_hash_records.push(hrec);
            }
            let loc = json!({
                "processId": Value::Null,
                "processVersion": Value::Null,
                "processRole": if kind == "flow" { "flow_evidence" } else { "reference_evidence" },
                "flowId": identity.0,
                "flowVersion": identity.1,
            });
            if norm
                .expected_sha256
                .as_deref()
                .is_some_and(|s| s != payload_sha)
            {
                incompleteness_reasons.push("reference_evidence_stale".to_string());
                integrity_failures.insert("reference_evidence_stale".to_string());
                findings.push(make_finding(
                    "scan_incompleteness",
                    "reference_evidence_stale",
                    identity.0.as_deref(),
                    format!(
                        "Supplied {kind} evidence {}@{} does not match expectedSha256.",
                        identity.0.as_deref().unwrap_or("unknown"),
                        identity.1.as_deref().unwrap_or("unknown"),
                    ),
                    vec![loc],
                    Some(json!({"sourceChannel": channel})),
                    None,
                ));
                continue;
            }
            if let (Some(sc_val), Some(sc)) = (norm.state_code, scope)
                && is_eligible_for_scope(
                    &sc.scope_kind,
                    actor_user_id,
                    sc_val,
                    norm.owner_user_id.as_deref(),
                )
                .is_err()
            {
                let out_code = if kind == "flow" {
                    "out_of_scope_flow_reference"
                } else {
                    "out_of_scope_reference"
                };
                incompleteness_reasons.push(out_code.to_string());
                integrity_failures.insert(out_code.to_string());
                findings.push(make_finding(
                    "scan_incompleteness",
                    out_code,
                    identity.0.as_deref(),
                    format!(
                        "Referenced {kind} {}@{} (state_code={sc_val}) is outside {} scope eligibility.",
                        identity.0.as_deref().unwrap_or("unknown"),
                        identity.1.as_deref().unwrap_or("unknown"),
                        sc.scope_kind
                    ),
                    vec![loc],
                    Some(json!({
                        "kind": kind,
                        "stateCode": sc_val,
                        "ownerUserId": norm.owner_user_id,
                        "scopeKind": sc.scope_kind,
                        "sourceChannel": channel,
                    })),
                    None,
                ));
                continue;
            }
            if kind == "flow" {
                raw_flows.push((norm.payload, payload_sha));
                continue;
            }
            let (Some(id), Some(ver)) = (&identity.0, &identity.1) else {
                findings.push(make_finding(
                    "unresolved_semantics",
                    "reference_evidence_identity_invalid",
                    identity.0.as_deref(),
                    format!(
                        "Supplied {kind} document is missing canonical UUID or NN.NN.NNN version."
                    ),
                    vec![loc],
                    Some(json!({"kind": kind})),
                    None,
                ));
                continue;
            };
            if !is_uuid_ci(id) || !is_version(ver) {
                findings.push(make_finding(
                    "unresolved_semantics",
                    "reference_evidence_identity_invalid",
                    Some(id.as_str()),
                    format!(
                        "Supplied {kind} document is missing canonical UUID or NN.NN.NNN version."
                    ),
                    vec![loc],
                    Some(json!({"kind": kind})),
                    None,
                ));
                continue;
            }
            let key = identity_key(id, ver);
            if kind == "flowproperty" {
                if let Some((_, prev_sha)) = fp_by_key.get(&key) {
                    if prev_sha != &payload_sha {
                        conflict_fp.insert(key);
                        findings.push(make_finding(
                            "unresolved_semantics",
                            "reference_evidence_conflict",
                            None,
                            format!("Conflicting FlowProperty documents were supplied for exact identity {id}@{ver}."),
                            vec![loc],
                            Some(json!({"kind": "flowproperty"})),
                            None,
                        ));
                    }
                } else {
                    fp_by_key.insert(key, (norm.payload, payload_sha));
                }
            } else if let Some((_, prev_sha)) = ug_by_key.get(&key) {
                if prev_sha != &payload_sha {
                    conflict_ug.insert(key);
                    findings.push(make_finding(
                        "unresolved_semantics",
                        "reference_evidence_conflict",
                        None,
                        format!("Conflicting UnitGroup documents were supplied for exact identity {id}@{ver}."),
                        vec![loc],
                        Some(json!({"kind": "unitgroup"})),
                        None,
                    ));
                }
            } else {
                ug_by_key.insert(key, (norm.payload, payload_sha));
            }
        }
    }

    let resolved_fp: BTreeMap<String, Value> =
        fp_by_key.into_iter().map(|(k, (v, _))| (k, v)).collect();
    let resolved_ug: BTreeMap<String, Value> =
        ug_by_key.into_iter().map(|(k, (v, _))| (k, v)).collect();

    struct FlowRecord {
        payload_sha256: String,
        classification: FlowClassification,
        reference_property: Value,
    }
    let mut flows_by_key: BTreeMap<String, FlowRecord> = BTreeMap::new();
    let mut conflict_flows: BTreeSet<String> = BTreeSet::new();

    for (payload, payload_sha) in raw_flows {
        let pmap = payload.as_object().unwrap();
        let identity = exact_dataset_identity(pmap, "flow");
        let (Some(id), Some(ver)) = (&identity.0, &identity.1) else {
            findings.push(make_finding(
                "unresolved_semantics",
                "flow_evidence_identity_missing",
                identity.0.as_deref(),
                "Supplied Flow document is missing canonical UUID or NN.NN.NNN dataSetVersion."
                    .to_string(),
                vec![json!({
                    "processId": Value::Null,
                    "processVersion": Value::Null,
                    "processRole": "flow_evidence",
                    "flowId": identity.0,
                    "flowVersion": identity.1,
                })],
                None,
                None,
            ));
            continue;
        };
        if !is_uuid_ci(id) || !is_version(ver) {
            findings.push(make_finding(
                "unresolved_semantics",
                "flow_evidence_identity_missing",
                Some(id.as_str()),
                "Supplied Flow document is missing canonical UUID or NN.NN.NNN dataSetVersion."
                    .to_string(),
                vec![json!({
                    "processId": Value::Null,
                    "processVersion": Value::Null,
                    "processRole": "flow_evidence",
                    "flowId": id,
                    "flowVersion": ver,
                })],
                None,
                None,
            ));
            continue;
        }
        let key = identity_key(id, ver);
        if let Some(existing) = flows_by_key.get(&key) {
            if existing.payload_sha256 != payload_sha {
                conflict_flows.insert(key);
                findings.push(make_finding(
                    "unresolved_semantics",
                    "flow_evidence_conflict",
                    Some(id.as_str()),
                    format!(
                        "Conflicting Flow documents were supplied for exact identity {id}@{ver}."
                    ),
                    vec![json!({
                        "processId": Value::Null,
                        "processVersion": Value::Null,
                        "processRole": "flow_evidence",
                        "flowId": id,
                        "flowVersion": ver,
                    })],
                    None,
                    None,
                ));
            }
            continue;
        }
        flows_by_key.insert(
            key,
            FlowRecord {
                payload_sha256: payload_sha,
                classification: resolve_canonical_elementary_classification(pmap),
                reference_property: resolve_flow_reference_property_unit(
                    pmap,
                    &resolved_fp,
                    &resolved_ug,
                    &conflict_fp,
                    &conflict_ug,
                ),
            },
        );
    }

    let resolve_flow_type = |fid: &str, fver: &str| -> &'static str {
        let key = identity_key(fid, fver);
        if conflict_flows.contains(&key) {
            return "unresolved";
        }
        let Some(rec) = flows_by_key.get(&key) else {
            return "unresolved";
        };
        if rec.classification.status == "non_elementary" {
            if rec.classification.flow_type.as_deref() == Some("Product flow") {
                "Product flow"
            } else {
                "Waste flow"
            }
        } else if rec.classification.status == "mapped" {
            "Elementary flow"
        } else {
            "unresolved"
        }
    };

    struct Occurrence {
        process_id: Option<String>,
        process_version: Option<String>,
        process_role: &'static str,
        candidate_index: Option<usize>,
        exchange_internal_id: Option<String>,
        exchange_index: usize,
        exchange_path: String,
        flow_id: String,
        flow_version: String,
        declared_direction_raw: Value,
        declared_direction: Option<&'static str>,
        amount_status: &'static str,
        amount: Option<f64>,
        attributed_amount: Option<f64>,
        allocation_zero: bool,
        is_negative: bool,
        observation_inclusion: &'static str,
        intended_role: Option<String>,
        source_evidence_ref: Option<String>,
        reviewed_decision: Option<String>,
    }

    impl Occurrence {
        fn to_json(&self) -> Value {
            json!({
                "processId": self.process_id,
                "processVersion": self.process_version,
                "processRole": self.process_role,
                "candidateIndex": self.candidate_index,
                "exchangeInternalId": self.exchange_internal_id,
                "exchangeIndex": self.exchange_index,
                "exchangePath": self.exchange_path,
                "flowId": self.flow_id,
                "flowVersion": self.flow_version,
                "declaredDirectionRaw": self.declared_direction_raw,
                "declaredDirection": self.declared_direction,
                "amountStatus": self.amount_status,
                "amount": self.amount.map_or(Value::Null, json_f64),
                "attributedAmount": self.attributed_amount.map_or(Value::Null, json_f64),
                "allocationZero": self.allocation_zero,
                "isNegativeAmount": self.is_negative,
                "observationInclusion": self.observation_inclusion,
                "intendedRole": self.intended_role,
                "sourceEvidenceRef": self.source_evidence_ref,
                "reviewedDecision": self.reviewed_decision,
            })
        }

        fn to_locator(&self) -> Value {
            let mut m = Map::new();
            m.insert("processId".to_string(), json!(self.process_id));
            m.insert("processVersion".to_string(), json!(self.process_version));
            m.insert("processRole".to_string(), json!(self.process_role));
            if let Some(ci) = self.candidate_index {
                m.insert("candidateIndex".to_string(), json!(ci));
            }
            m.insert(
                "exchangeInternalId".to_string(),
                json!(self.exchange_internal_id),
            );
            m.insert("exchangePath".to_string(), json!(self.exchange_path));
            m.insert("flowId".to_string(), json!(self.flow_id));
            m.insert("flowVersion".to_string(), json!(self.flow_version));
            m.insert(
                "declaredDirection".to_string(),
                json!(self.declared_direction),
            );
            m.insert(
                "amount".to_string(),
                self.amount.map_or(Value::Null, json_f64),
            );
            Value::Object(m)
        }
    }

    let mut occurrences: Vec<Occurrence> = Vec::new();
    let mut candidate_reports: Vec<Map<String, Value>> = Vec::new();
    let mut candidate_hash_records: Vec<Value> = Vec::new();
    let mut candidate_exact_payloads: BTreeSet<String> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    let mut evaluate_exchange = |process_id: Option<&str>,
                                 process_version: Option<&str>,
                                 process_role: &'static str,
                                 candidate_index: Option<usize>,
                                 exchange_index: usize,
                                 exchange: &Map<String, Value>,
                                 alloc_ctx: &ProcessAllocationContext,
                                 intended: Option<&IntendedRole>,
                                 reviewed: Option<&ReviewedDecision>,
                                 findings: &mut Vec<Value>,
                                 incompleteness_reasons: &mut Vec<String>,
                                 integrity_failures: &mut BTreeSet<String>|
     -> (usize, usize, bool) {
        let mut defects = 0usize;
        let mut unresolved = 0usize;
        let mut stale = false;
        let defect_cat = if process_role == "candidate" {
            "candidate_semantic_defect"
        } else {
            "background_conflict"
        };
        let empty_ref = Map::new();
        let ref_obj = exchange
            .get("referenceToFlowDataSet")
            .and_then(Value::as_object)
            .unwrap_or(&empty_ref);
        let flow_id = exact_str(ref_obj.get("@refObjectId"));
        let flow_ver = exact_str(ref_obj.get("@version"));
        let ref_type = exact_str(ref_obj.get("@type"));
        let internal_id = exact_str(exchange.get("@dataSetInternalID"));
        let exchange_path = format!("/processDataSet/exchanges/exchange/{exchange_index}");
        let declared_raw = exchange
            .get("exchangeDirection")
            .cloned()
            .unwrap_or(Value::Null);
        let declared_dir = parse_worker_exchange_direction(exchange.get("exchangeDirection"));
        let amount = parse_worker_calculation_amount(exchange, alloc_ctx);

        let mut loc_map = Map::new();
        loc_map.insert("processId".to_string(), json!(process_id));
        loc_map.insert("processVersion".to_string(), json!(process_version));
        loc_map.insert("processRole".to_string(), json!(process_role));
        if let Some(ci) = candidate_index {
            loc_map.insert("candidateIndex".to_string(), json!(ci));
        }
        loc_map.insert("exchangeInternalId".to_string(), json!(internal_id));
        loc_map.insert("exchangePath".to_string(), json!(exchange_path));
        loc_map.insert("flowId".to_string(), json!(flow_id));
        loc_map.insert("flowVersion".to_string(), json!(flow_ver));
        loc_map.insert(
            "declaredDirection".to_string(),
            json!(declared_dir.or_else(|| declared_raw.as_str())),
        );
        loc_map.insert(
            "amount".to_string(),
            amount.value.map_or(Value::Null, json_f64),
        );
        let locator = Value::Object(loc_map);

        if internal_id.is_none() {
            defects += 1;
            findings.push(make_finding(
                defect_cat,
                "exchange_internal_id_missing",
                flow_id,
                format!("Exchange {exchange_path} in {process_role} process is missing a non-blank @dataSetInternalID."),
                vec![locator.clone()],
                None,
                None,
            ));
        }
        if declared_dir.is_none() {
            defects += 1;
            findings.push(make_finding(
                defect_cat,
                "unsupported_exchange_direction",
                flow_id,
                format!("Exchange {exchange_path} in {process_role} process declares unsupported exchangeDirection; only exact \"Input\" or \"Output\" is supported."),
                vec![locator.clone()],
                None,
                None,
            ));
        }
        let is_ref = internal_id.is_some()
            && alloc_ctx.reference_internal_id.as_deref() == internal_id
            && alloc_ctx.reference_exchange_count == 1;
        let pivot_invalid = is_ref
            && (amount.status != "finite_nonzero"
                || !amount
                    .attributed_value
                    .is_some_and(|v| (1.0 / v.abs()).is_finite()));
        if amount.status == "invalid" || pivot_invalid {
            defects += 1;
            findings.push(make_finding(
                defect_cat,
                "invalid_exchange_amount",
                flow_id,
                if pivot_invalid {
                    format!("Quantitative reference exchange {exchange_path} in {process_role} process must have a nonzero finite invertible amount.")
                } else {
                    format!("Exchange {exchange_path} in {process_role} process has a missing, non-finite, or malformed calculation/allocation amount.")
                },
                vec![locator.clone()],
                None,
                None,
            ));
        }

        let (Some(fid), Some(fver)) = (flow_id, flow_ver) else {
            unresolved += 1;
            findings.push(make_finding(
                "unresolved_semantics",
                "exchange_flow_reference_incomplete",
                flow_id,
                format!(
                    "Exchange {exchange_path} in {process_role} process {}@{} must declare exact canonical Flow UUID, NN.NN.NNN version, and \"@type\": \"flow data set\".",
                    process_id.unwrap_or("unknown"),
                    process_version.unwrap_or("unknown"),
                ),
                vec![locator],
                None,
                None,
            ));
            return (defects, unresolved, stale);
        };
        if !is_uuid_ci(fid) || !is_version(fver) || ref_type != Some("flow data set") {
            unresolved += 1;
            findings.push(make_finding(
                "unresolved_semantics",
                "exchange_flow_reference_incomplete",
                Some(fid),
                format!(
                    "Exchange {exchange_path} in {process_role} process {}@{} must declare exact canonical Flow UUID, NN.NN.NNN version, and \"@type\": \"flow data set\".",
                    process_id.unwrap_or("unknown"),
                    process_version.unwrap_or("unknown"),
                ),
                vec![locator],
                None,
                None,
            ));
            return (defects, unresolved, stale);
        }

        let mut matched_reviewed = reviewed;
        if let Some(rev) = reviewed
            && (!rev.flow_id.eq_ignore_ascii_case(fid) || rev.flow_version != fver)
        {
            matched_reviewed = None;
            stale = true;
            incompleteness_reasons.push("reviewed_decision_flow_mismatch".to_string());
            integrity_failures.insert("reviewed_decision_flow_mismatch".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "reviewed_decision_flow_mismatch",
                Some(fid),
                format!(
                    "Reviewed decision for exchange {exchange_path} targets {}@{} instead of current Flow {fid}@{fver}.",
                    rev.flow_id, rev.flow_version
                ),
                vec![locator.clone()],
                Some(json!({
                    "reviewedFlowId": rev.flow_id,
                    "reviewedFlowVersion": rev.flow_version,
                    "exchangeFlowId": fid,
                    "exchangeFlowVersion": fver,
                })),
                None,
            ));
        }

        let obs_inc = if declared_dir.is_none() || amount.status == "invalid" {
            "invalid_observation"
        } else if amount.status == "exact_zero" {
            if amount.allocation_zero {
                "excluded_allocation_zero"
            } else {
                "excluded_exact_zero"
            }
        } else {
            "included_finite_nonzero"
        };

        occurrences.push(Occurrence {
            process_id: process_id.map(ToString::to_string),
            process_version: process_version.map(ToString::to_string),
            process_role,
            candidate_index,
            exchange_internal_id: internal_id.map(ToString::to_string),
            exchange_index,
            exchange_path: exchange_path.clone(),
            flow_id: fid.to_string(),
            flow_version: fver.to_string(),
            declared_direction_raw: declared_raw,
            declared_direction: declared_dir,
            amount_status: amount.status,
            amount: amount.value,
            attributed_amount: amount.attributed_value,
            allocation_zero: amount.allocation_zero,
            is_negative: amount.is_negative,
            observation_inclusion: obs_inc,
            intended_role: intended.map(|i| i.source_role.clone()),
            source_evidence_ref: intended.map(|i| i.source_evidence_ref.clone()),
            reviewed_decision: matched_reviewed.map(|r| r.decision.clone()),
        });

        let exact_key = identity_key(fid, fver);
        if conflict_flows.contains(&exact_key) {
            unresolved += 1;
            return (defects, unresolved, stale);
        }
        let Some(flow_rec) = flows_by_key.get(&exact_key) else {
            unresolved += 1;
            findings.push(make_finding(
                "unresolved_semantics",
                "missing_exact_flow_evidence",
                Some(fid),
                format!("Exact Flow evidence {fid}@{fver} referenced by {process_role} process is missing; direction semantics cannot pass without exact Flow classification and reference property/unit."),
                vec![locator],
                None,
                None,
            ));
            return (defects, unresolved, stale);
        };
        if flow_rec.reference_property["status"].as_str() == Some("unresolved") {
            unresolved += 1;
            let reason = flow_rec.reference_property["reason"].as_str().unwrap();
            findings.push(make_finding(
                "unresolved_semantics",
                "flow_reference_property_unresolved",
                Some(fid),
                format!("Referenced Flow {fid}@{fver} lacks complete valid reference property/unit chain ({reason})."),
                vec![locator.clone()],
                Some(json!({"reason": reason})),
                None,
            ));
        }
        let cls = &flow_rec.classification;
        if cls.status == "unresolved" {
            unresolved += 1;
            let reason = cls.unresolved_reason.unwrap();
            findings.push(make_finding(
                "unresolved_semantics",
                "elementary_classification_unresolved",
                Some(fid),
                format!("Referenced Flow {fid}@{fver} has unresolved canonical classification ({reason}); missing or unrecognized semantics never pass."),
                vec![locator],
                Some(json!({"reason": reason, "flowType": cls.flow_type})),
                None,
            ));
            return (defects, unresolved, stale);
        }
        if cls.status == "mapped"
            && let Some(dir) = declared_dir
            && Some(dir) != cls.expected_direction
        {
            defects += 1;
            findings.push(make_finding(
                defect_cat,
                "elementary_direction_mismatch",
                Some(fid),
                format!(
                    "Elementary flow {fid}@{fver} ({}) expects {} but {process_role} exchange {exchange_path} declares {dir}.",
                    cls.canonical_role.unwrap(),
                    cls.expected_direction.unwrap(),
                ),
                vec![locator.clone()],
                Some(json!({
                    "canonicalRole": cls.canonical_role,
                    "expectedDirection": cls.expected_direction,
                    "declaredDirection": dir,
                    "categoryPath": cls.category_path.iter().map(CategoryNode::to_json).collect::<Vec<_>>(),
                    "preservesSignedAmount": true,
                    "automaticReversalForbidden": true,
                })),
                None,
            ));
        }
        if process_role == "candidate" {
            if let Some(ind) = intended {
                let (def_f, unr_f) = evaluate_intended_role(
                    ind,
                    matched_reviewed,
                    cls,
                    declared_dir,
                    &amount,
                    fid,
                    fver,
                    &exchange_path,
                    &locator,
                );
                if let Some(f) = def_f {
                    defects += 1;
                    findings.push(f);
                }
                if let Some(f) = unr_f {
                    unresolved += 1;
                    findings.push(f);
                }
            } else if cls.status == "mapped" && amount.status == "finite_nonzero" {
                unresolved += 1;
                findings.push(make_finding(
                    "unresolved_semantics",
                    "missing_intended_role_binding",
                    Some(fid),
                    format!("Candidate elementary exchange {exchange_path} ({fid}@{fver}) lacks a source-backed intendedRole binding."),
                    vec![locator],
                    None,
                    None,
                ));
            }
        }
        (defects, unresolved, stale)
    };

    // Candidates
    for (cidx, cand) in input.candidates.iter().enumerate() {
        let decoded = normalize_process_envelope(cand.payload.as_object().unwrap());
        let payload_sha = sha256_json(&decoded.payload);
        let InspectedProcess {
            valid_structure,
            structure_reason,
            identity,
            ref_id,
            raw_exchanges,
        } = inspect_process_payload(decoded.payload.as_object().unwrap());
        let source = cand
            .source
            .clone()
            .unwrap_or_else(|| format!("candidate#{cidx}"));

        let effective_expected_sha256 = cand
            .expected_sha256
            .as_deref()
            .or(decoded.expected_sha256.as_deref());
        let candidate_sha_conflict = cand.expected_sha256.is_some()
            && decoded.expected_sha256.is_some()
            && cand.expected_sha256 != decoded.expected_sha256;
        let effective_state_code = cand.state_code.or(decoded.state_code);
        let candidate_state_conflict = cand.state_code.is_some()
            && decoded.state_code.is_some()
            && cand.state_code != decoded.state_code;
        let effective_owner_user_id = cand
            .owner_user_id
            .as_deref()
            .or(decoded.owner_user_id.as_deref());
        let candidate_owner_conflict = match (
            cand.owner_user_id.as_deref(),
            decoded.owner_user_id.as_deref(),
        ) {
            (Some(outer), Some(inner)) => !outer.eq_ignore_ascii_case(inner),
            _ => false,
        };

        let mut sorted_roles = cand.intended_roles.clone();
        sorted_roles.sort_by_key(|r| {
            serde_json::to_string(&json!([
                r.exchange_internal_id,
                r.source_role,
                r.source_evidence_ref,
                r.candidate_sha256
            ]))
            .unwrap()
        });
        let mut sorted_decs = cand.reviewed_decisions.clone();
        sorted_decs.sort_by_key(|d| {
            serde_json::to_string(&json!([
                d.exchange_internal_id,
                d.flow_id,
                d.flow_version,
                d.decision,
                d.rationale,
                d.reviewed_by,
                d.candidate_sha256
            ]))
            .unwrap()
        });
        let roles_json: Vec<Value> = sorted_roles
            .iter()
            .map(|r| {
                json!({
                    "exchangeInternalId": r.exchange_internal_id,
                    "candidateSha256": r.candidate_sha256,
                    "sourceRole": r.source_role,
                    "sourceEvidenceRef": r.source_evidence_ref,
                })
            })
            .collect();
        let decs_json: Vec<Value> = sorted_decs
            .iter()
            .map(|d| {
                json!({
                    "exchangeInternalId": d.exchange_internal_id,
                    "candidateSha256": d.candidate_sha256,
                    "flowId": d.flow_id,
                    "flowVersion": d.flow_version,
                    "decision": d.decision,
                    "rationale": d.rationale,
                    "reviewedBy": d.reviewed_by,
                })
            })
            .collect();
        candidate_hash_records.push(json!({
            "index": cidx,
            "source": source,
            "id": identity.0,
            "version": identity.1,
            "payloadSha256": payload_sha,
            "declaredExpectedSha256": effective_expected_sha256,
            "stateCode": effective_state_code,
            "ownerUserId": effective_owner_user_id,
            "intendedRolesSha256": sha256_json(&Value::Array(roles_json)),
            "reviewedDecisionsSha256": sha256_json(&Value::Array(decs_json)),
        }));
        if let (Some(id), Some(ver)) = (identity.0.as_ref(), identity.1.as_ref()) {
            candidate_exact_payloads.insert(format!("{}#{payload_sha}", identity_key(id, ver)));
        }

        let mut defects = 0usize;
        let mut unresolved = 0usize;
        let mut stale = false;
        let loc_base = json!({
            "processId": identity.0,
            "processVersion": identity.1,
            "processRole": "candidate",
            "candidateIndex": cidx,
        });

        if decoded.ambiguous || !valid_structure {
            defects += 1;
            let reason = decoded.invalid_reason.or(structure_reason).unwrap();
            if decoded.ambiguous {
                incompleteness_reasons.push(reason.to_string());
                integrity_failures.insert(reason.to_string());
            }
            findings.push(make_finding(
                "candidate_semantic_defect",
                "process_structure_malformed",
                None,
                format!(
                    "Candidate {source} has ambiguous or malformed Process structure ({reason})."
                ),
                vec![loc_base.clone()],
                Some(json!({ "reason": reason })),
                None,
            ));
        }

        if candidate_state_conflict || candidate_owner_conflict || candidate_sha_conflict {
            stale = true;
            let reason = if candidate_state_conflict {
                "evidence_state_code_conflict"
            } else if candidate_owner_conflict {
                "evidence_owner_conflict"
            } else {
                "evidence_expected_sha256_invalid"
            };
            incompleteness_reasons.push(reason.to_string());
            integrity_failures.insert(reason.to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                reason,
                None,
                format!(
                    "Candidate {source} declares conflicting outer and nested visibility/hash metadata ({reason})."
                ),
                vec![loc_base.clone()],
                None,
                None,
            ));
        } else if let (Some(sc_val), Some(sc)) = (effective_state_code, scope)
            && let Err(reason) = is_eligible_for_scope(
                &sc.scope_kind,
                actor_user_id,
                sc_val,
                effective_owner_user_id,
            )
        {
            stale = true;
            incompleteness_reasons.push(reason.to_string());
            integrity_failures.insert(reason.to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                reason,
                None,
                format!(
                    "Candidate {source} (state_code={sc_val}) is outside {} scope eligibility.",
                    sc.scope_kind
                ),
                vec![loc_base.clone()],
                Some(json!({"stateCode": sc_val, "ownerUserId": effective_owner_user_id})),
                None,
            ));
        }

        if effective_expected_sha256.is_some_and(|s| s != payload_sha) {
            stale = true;
            incompleteness_reasons.push("candidate_hash_stale".to_string());
            integrity_failures.insert("candidate_hash_stale".to_string());
            findings.push(make_finding(
                "scan_incompleteness",
                "candidate_hash_stale",
                None,
                format!("Candidate {source} payload hash does not match expectedSha256."),
                vec![loc_base.clone()],
                None,
                None,
            ));
        }

        let mut roles_by_exch: BTreeMap<String, &IntendedRole> = BTreeMap::new();
        let mut roles_grouped: BTreeMap<String, Vec<&IntendedRole>> = BTreeMap::new();
        for b in &sorted_roles {
            if b.candidate_sha256 != payload_sha {
                stale = true;
                incompleteness_reasons.push("intended_role_hash_stale".to_string());
                integrity_failures.insert("intended_role_hash_stale".to_string());
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert(
                    "exchangeInternalId".to_string(),
                    json!(b.exchange_internal_id),
                );
                findings.push(make_finding(
                    "scan_incompleteness",
                    "intended_role_hash_stale",
                    None,
                    format!(
                        "Intended role binding for exchange {} does not match current candidate hash.",
                        b.exchange_internal_id
                    ),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
            } else {
                roles_grouped
                    .entry(b.exchange_internal_id.clone())
                    .or_default()
                    .push(b);
            }
        }
        for (eid, list) in roles_grouped {
            if list.len() > 1 {
                defects += 1;
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert("exchangeInternalId".to_string(), json!(eid));
                findings.push(make_finding(
                    "candidate_semantic_defect",
                    "duplicate_intended_role_binding",
                    None,
                    format!("Duplicate intendedRole binding for exchange {eid} in candidate {source}."),
                    vec![Value::Object(l)],
                    Some(json!({"sourceRoles": list.iter().map(|i| &i.source_role).collect::<Vec<_>>()})),
                    None,
                ));
            } else {
                roles_by_exch.insert(eid, list[0]);
            }
        }

        let mut decs_by_exch: BTreeMap<String, &ReviewedDecision> = BTreeMap::new();
        let mut decs_grouped: BTreeMap<String, Vec<&ReviewedDecision>> = BTreeMap::new();
        for d in &sorted_decs {
            if d.candidate_sha256 != payload_sha {
                stale = true;
                incompleteness_reasons.push("reviewed_decision_hash_stale".to_string());
                integrity_failures.insert("reviewed_decision_hash_stale".to_string());
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert(
                    "exchangeInternalId".to_string(),
                    json!(d.exchange_internal_id),
                );
                l.insert("flowId".to_string(), json!(d.flow_id));
                l.insert("flowVersion".to_string(), json!(d.flow_version));
                findings.push(make_finding(
                    "scan_incompleteness",
                    "reviewed_decision_hash_stale",
                    Some(&d.flow_id),
                    format!(
                        "Reviewed semantic decision for exchange {} does not match current candidate hash.",
                        d.exchange_internal_id
                    ),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
            } else {
                decs_grouped
                    .entry(d.exchange_internal_id.clone())
                    .or_default()
                    .push(d);
            }
        }
        for (eid, list) in decs_grouped {
            if list.len() > 1 {
                defects += 1;
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert("exchangeInternalId".to_string(), json!(eid));
                findings.push(make_finding(
                    "candidate_semantic_defect",
                    "duplicate_reviewed_decision",
                    None,
                    format!("Duplicate reviewedDecision binding for exchange {eid} in candidate {source}."),
                    vec![Value::Object(l)],
                    Some(json!({
                        "conflictingFlowIdentities": list.iter().map(|i| format!("{}@{}", i.flow_id, i.flow_version)).collect::<Vec<_>>()
                    })),
                    None,
                ));
            } else {
                decs_by_exch.insert(eid, list[0]);
            }
        }

        let exch_refs: Vec<&Value> = raw_exchanges.iter().collect();
        let alloc_ctx = build_process_allocation_context(&exch_refs, ref_id, &resolve_flow_type);
        let mut seen_eids = BTreeSet::new();
        for (eidx, raw_exch) in raw_exchanges.iter().enumerate() {
            let epath = format!("/processDataSet/exchanges/exchange/{eidx}");
            let Some(eobj) = raw_exch.as_object() else {
                defects += 1;
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert("exchangePath".to_string(), json!(epath));
                findings.push(make_finding(
                    "candidate_semantic_defect",
                    "exchange_entry_malformed",
                    None,
                    format!("Candidate {source} contains a non-object exchange entry at {epath}."),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
                continue;
            };
            let eid = exact_str(eobj.get("@dataSetInternalID"));
            let is_dup = eid.is_some_and(|id| alloc_ctx.duplicate_exchange_ids.contains(id));
            if let Some(id) = eid {
                seen_eids.insert(id.to_string());
            }
            if is_dup {
                defects += 1;
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert("exchangeInternalId".to_string(), json!(eid));
                l.insert("exchangePath".to_string(), json!(epath));
                findings.push(make_finding(
                    "candidate_semantic_defect",
                    "duplicate_exchange_internal_id",
                    None,
                    format!("Candidate {source} has duplicate exchange @dataSetInternalID \"{}\" at {epath}; unique IDs are required for bindings and allocations.", eid.unwrap()),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
            }
            let (d, u, s) = evaluate_exchange(
                identity.0.as_deref(),
                identity.1.as_deref(),
                "candidate",
                Some(cidx),
                eidx,
                eobj,
                &alloc_ctx,
                eid.filter(|_| !is_dup)
                    .and_then(|id| roles_by_exch.get(id).copied()),
                eid.filter(|_| !is_dup)
                    .and_then(|id| decs_by_exch.get(id).copied()),
                &mut findings,
                &mut incompleteness_reasons,
                &mut integrity_failures,
            );
            defects += d;
            unresolved += u;
            stale |= s;
        }

        for b in roles_by_exch.values() {
            if !seen_eids.contains(&b.exchange_internal_id) {
                stale = true;
                incompleteness_reasons.push("intended_role_exchange_not_found".to_string());
                integrity_failures.insert("intended_role_exchange_not_found".to_string());
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert(
                    "exchangeInternalId".to_string(),
                    json!(b.exchange_internal_id),
                );
                findings.push(make_finding(
                    "scan_incompleteness",
                    "intended_role_exchange_not_found",
                    None,
                    format!(
                        "Intended role binding targets exchange {}, which does not exist in candidate {source}.",
                        b.exchange_internal_id
                    ),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
            }
        }
        for d in decs_by_exch.values() {
            if !seen_eids.contains(&d.exchange_internal_id) {
                stale = true;
                incompleteness_reasons.push("reviewed_decision_exchange_not_found".to_string());
                integrity_failures.insert("reviewed_decision_exchange_not_found".to_string());
                let mut l = loc_base.as_object().unwrap().clone();
                l.insert(
                    "exchangeInternalId".to_string(),
                    json!(d.exchange_internal_id),
                );
                l.insert("flowId".to_string(), json!(d.flow_id));
                l.insert("flowVersion".to_string(), json!(d.flow_version));
                findings.push(make_finding(
                    "scan_incompleteness",
                    "reviewed_decision_exchange_not_found",
                    Some(&d.flow_id),
                    format!(
                        "Reviewed semantic decision targets exchange {}, which does not exist in candidate {source}.",
                        d.exchange_internal_id
                    ),
                    vec![Value::Object(l)],
                    None,
                    None,
                ));
            }
        }

        let adm_status = if stale {
            "blocked_stale_input"
        } else if defects > 0 {
            "blocked_candidate_defect"
        } else if unresolved > 0 {
            "blocked_unresolved_semantics"
        } else {
            "admissible"
        };
        let mut crep = Map::new();
        crep.insert("index".to_string(), json!(cidx));
        crep.insert("source".to_string(), json!(source));
        crep.insert("id".to_string(), json!(identity.0));
        crep.insert("version".to_string(), json!(identity.1));
        crep.insert("payloadSha256".to_string(), json!(payload_sha));
        crep.insert("admissionStatus".to_string(), json!(adm_status));
        crep.insert("defectCount".to_string(), json!(defects));
        crep.insert("unresolvedCount".to_string(), json!(unresolved));
        crep.insert("backgroundConflictCount".to_string(), json!(0));
        candidate_reports.push(crep);
    }

    // Eligible background entries
    let mut bg_count = 0usize;
    for (bg_id, bg_ver, bg_payload, bg_sha) in &eligible_bg {
        if candidate_exact_payloads.contains(&format!("{}#{bg_sha}", identity_key(bg_id, bg_ver))) {
            continue;
        }
        bg_count += 1;
        let InspectedProcess {
            ref_id,
            raw_exchanges,
            ..
        } = inspect_process_payload(bg_payload.as_object().unwrap());
        let exch_refs: Vec<&Value> = raw_exchanges.iter().collect();
        let alloc_ctx = build_process_allocation_context(&exch_refs, ref_id, &resolve_flow_type);
        for (eidx, raw_exch) in raw_exchanges.iter().enumerate() {
            let epath = format!("/processDataSet/exchanges/exchange/{eidx}");
            let eobj = raw_exch.as_object().unwrap();
            let eid = exact_str(eobj.get("@dataSetInternalID"));
            if eid.is_some_and(|id| alloc_ctx.duplicate_exchange_ids.contains(id)) {
                findings.push(make_finding(
                    "background_conflict",
                    "duplicate_exchange_internal_id",
                    None,
                    format!("Background process {bg_id}@{bg_ver} has duplicate exchange @dataSetInternalID \"{}\" at {epath}.", eid.unwrap()),
                    vec![json!({
                        "processId": bg_id,
                        "processVersion": bg_ver,
                        "processRole": "background",
                        "exchangeInternalId": eid,
                        "exchangePath": epath,
                    })],
                    None,
                    None,
                ));
            }
            let _ = evaluate_exchange(
                Some(bg_id),
                Some(bg_ver),
                "background",
                None,
                eidx,
                eobj,
                &alloc_ctx,
                None,
                None,
                &mut findings,
                &mut incompleteness_reasons,
                &mut integrity_failures,
            );
        }
    }

    // Group occurrences by Flow UUID
    let mut by_flow_uuid: BTreeMap<String, Vec<Occurrence>> = BTreeMap::new();
    for occ in occurrences {
        by_flow_uuid
            .entry(occ.flow_id.to_ascii_lowercase())
            .or_default()
            .push(occ);
    }

    let mut flow_reports: Vec<Value> = Vec::new();
    let mut elem_observed = 0usize;
    let mut conflict_elem = 0usize;
    let mut non_elem_exempt = 0usize;

    for (_, mut flow_occs) in by_flow_uuid {
        flow_occs.sort_by_key(|o| {
            serde_json::to_string(&json!([
                o.process_role,
                o.process_id,
                o.process_version,
                format!("{:06}", o.exchange_index),
            ]))
            .unwrap()
        });
        let canonical_flow_id = flow_occs[0].flow_id.clone();
        let mut version_map: BTreeMap<String, Value> = BTreeMap::new();
        let mut elem_occs: Vec<&Occurrence> = Vec::new();
        let mut has_non_elem = false;
        let mut has_unresolved = false;

        for occ in &flow_occs {
            let ekey = identity_key(&occ.flow_id, &occ.flow_version);
            let rec = (!conflict_flows.contains(&ekey))
                .then(|| flows_by_key.get(&ekey))
                .flatten();
            if !version_map.contains_key(&occ.flow_version) {
                let vs = match rec {
                    None => json!({
                        "version": occ.flow_version,
                        "evidencePresent": false,
                        "flowType": Value::Null,
                        "canonicalRole": Value::Null,
                        "expectedDirection": Value::Null,
                        "categoryPath": [],
                        "unresolvedReason": if conflict_flows.contains(&ekey) { "flow_evidence_conflict" } else { "missing_exact_flow_evidence" },
                        "referenceProperty": Value::Null,
                    }),
                    Some(r) => json!({
                        "version": occ.flow_version,
                        "evidencePresent": true,
                        "flowType": r.classification.flow_type,
                        "canonicalRole": r.classification.canonical_role,
                        "expectedDirection": r.classification.expected_direction,
                        "categoryPath": r.classification.category_path.iter().map(CategoryNode::to_json).collect::<Vec<_>>(),
                        "unresolvedReason": r.classification.unresolved_reason,
                        "referenceProperty": r.reference_property,
                    }),
                };
                version_map.insert(occ.flow_version.clone(), vs);
            }
            match rec {
                None => has_unresolved = true,
                Some(r) if r.classification.status == "non_elementary" => has_non_elem = true,
                Some(_) => elem_occs.push(occ),
            }
        }

        let sorted_versions: Vec<Value> = version_map.into_values().collect();
        let mut flow_types: Vec<String> = Vec::new();
        for v in &sorted_versions {
            if let Some(ft) = v["flowType"].as_str()
                && !flow_types.iter().any(|x| x == ft)
            {
                flow_types.push(ft.to_string());
            }
        }
        let summary_flow_type = if flow_types.len() == 1 {
            Some(flow_types[0].as_str())
        } else if flow_types.len() > 1 {
            Some("mixed")
        } else {
            None
        };

        if flow_types.len() > 1 {
            findings.push(make_finding(
                "unresolved_semantics",
                "mixed_flow_type_across_revisions",
                Some(&canonical_flow_id),
                format!(
                    "Flow UUID {canonical_flow_id} resolves to multiple incompatible flow types ({}) across exact revisions.",
                    flow_types.join(", ")
                ),
                flow_occs.iter().map(Occurrence::to_locator).collect(),
                Some(json!({"flowTypes": flow_types})),
                None,
            ));
            let affected: BTreeSet<usize> =
                flow_occs.iter().filter_map(|o| o.candidate_index).collect();
            for idx in affected {
                let c = &mut candidate_reports[idx];
                let prev = c["unresolvedCount"].as_u64().unwrap();
                c.insert("unresolvedCount".to_string(), json!(prev + 1));
                if c["admissionStatus"].as_str() == Some("admissible") {
                    c.insert(
                        "admissionStatus".to_string(),
                        json!("blocked_unresolved_semantics"),
                    );
                }
            }
        }

        if elem_occs.is_empty() {
            let non_elem_all = has_non_elem && !has_unresolved;
            if non_elem_all {
                non_elem_exempt += 1;
            }
            let obs_all: Vec<&str> = flow_occs
                .iter()
                .filter(|o| o.observation_inclusion == "included_finite_nonzero")
                .filter_map(|o| o.declared_direction)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            flow_reports.push(json!({
                "flowId": canonical_flow_id,
                "flowType": summary_flow_type,
                "directionAxisApplicable": false,
                "directionAxisStatus": if non_elem_all { "exempt" } else { "no_active_observations" },
                "observedActiveDirections": obs_all,
                "crossFlowVersionConflict": false,
                "versions": sorted_versions,
                "occurrences": flow_occs.iter().map(Occurrence::to_json).collect::<Vec<_>>(),
            }));
            continue;
        }

        elem_observed += 1;
        let active: Vec<&Occurrence> = elem_occs
            .iter()
            .copied()
            .filter(|o| {
                o.observation_inclusion == "included_finite_nonzero"
                    && o.declared_direction.is_some()
            })
            .collect();
        let obs_dirs: Vec<&str> = active
            .iter()
            .filter_map(|o| o.declared_direction)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let is_ambig = obs_dirs.len() > 1;
        let obs_versions: BTreeSet<&str> = active.iter().map(|o| o.flow_version.as_str()).collect();
        let cross_ver = is_ambig && obs_versions.len() > 1;

        if is_ambig {
            conflict_elem += 1;
            let cand_active: Vec<&Occurrence> = active
                .iter()
                .copied()
                .filter(|o| o.process_role == "candidate")
                .collect();
            let bg_active: Vec<&Occurrence> = active
                .iter()
                .copied()
                .filter(|o| o.process_role == "background")
                .collect();
            let cand_dirs: BTreeSet<&str> = cand_active
                .iter()
                .filter_map(|o| o.declared_direction)
                .collect();
            let bg_dirs: BTreeSet<&str> = bg_active
                .iter()
                .filter_map(|o| o.declared_direction)
                .collect();

            if cand_dirs.len() > 1 {
                let ckeys: BTreeSet<String> = cand_active
                    .iter()
                    .map(|o| {
                        format!(
                            "{}:{}@{}",
                            o.candidate_index.unwrap(),
                            o.process_id.as_deref().unwrap_or(""),
                            o.process_version.as_deref().unwrap_or("")
                        )
                    })
                    .collect();
                let cscope = if ckeys.len() == 1 {
                    "same_process"
                } else {
                    "cross_candidate"
                };
                findings.push(make_finding(
                    "candidate_semantic_defect",
                    "ambiguous_elementary_flow_direction_axis",
                    Some(&canonical_flow_id),
                    format!(
                        "Elementary Flow UUID {canonical_flow_id} has conflicting active candidate directions ({}) ({cscope}).",
                        obs_dirs.join(" vs ")
                    ),
                    cand_active.iter().map(|o| o.to_locator()).collect(),
                    Some(json!({
                        "conflictScope": cscope,
                        "observedActiveDirections": obs_dirs,
                        "crossFlowVersionConflict": cross_ver,
                        "observedFlowVersions": obs_versions.iter().copied().collect::<Vec<_>>(),
                        "automaticReversalForbidden": true,
                    })),
                    Some("candidate_axis_conflict"),
                ));
                for occ in &cand_active {
                    let c = &mut candidate_reports[occ.candidate_index.unwrap()];
                    let prev = c["defectCount"].as_u64().unwrap();
                    c.insert("defectCount".to_string(), json!(prev + 1));
                    if c["admissionStatus"].as_str() == Some("admissible") {
                        c.insert(
                            "admissionStatus".to_string(),
                            json!("blocked_candidate_defect"),
                        );
                    }
                }
            }
            if !bg_active.is_empty() && (bg_dirs.len() > 1 || !cand_active.is_empty()) {
                let cscope = if bg_dirs.len() > 1 && cand_active.is_empty() {
                    "background_internal"
                } else {
                    "candidate_vs_background"
                };
                findings.push(make_finding(
                    "background_conflict",
                    "ambiguous_elementary_flow_direction_axis",
                    Some(&canonical_flow_id),
                    format!(
                        "Elementary Flow UUID {canonical_flow_id} has conflicting active directions ({}) across the frozen scope ({cscope}).",
                        obs_dirs.join(" vs ")
                    ),
                    active.iter().map(|o| o.to_locator()).collect(),
                    Some(json!({
                        "conflictScope": cscope,
                        "observedActiveDirections": obs_dirs,
                        "crossFlowVersionConflict": cross_ver,
                        "observedFlowVersions": obs_versions.iter().copied().collect::<Vec<_>>(),
                        "automaticReversalForbidden": true,
                    })),
                    Some("background_axis_conflict"),
                ));
                for occ in &cand_active {
                    let c = &mut candidate_reports[occ.candidate_index.unwrap()];
                    let prev = c["backgroundConflictCount"].as_u64().unwrap();
                    c.insert("backgroundConflictCount".to_string(), json!(prev + 1));
                }
            }
        }

        flow_reports.push(json!({
            "flowId": canonical_flow_id,
            "flowType": summary_flow_type,
            "directionAxisApplicable": true,
            "directionAxisStatus": if is_ambig {
                "ambiguous"
            } else if obs_dirs.is_empty() {
                "no_active_observations"
            } else {
                "consistent"
            },
            "observedActiveDirections": obs_dirs,
            "crossFlowVersionConflict": cross_ver,
            "versions": sorted_versions,
            "occurrences": flow_occs.iter().map(Occurrence::to_json).collect::<Vec<_>>(),
        }));
    }

    let sort_ev = |recs: &mut Vec<Value>| {
        recs.sort_by_key(|r| {
            serde_json::to_string(&json!([
                r["kind"],
                r["id"],
                r["version"],
                r["payloadSha256"],
                r["declaredExpectedSha256"],
                r["metadataStatus"],
                r["stateCode"],
                r["ownerUserId"],
            ]))
            .unwrap()
        });
    };
    sort_ev(&mut flow_hash_records);
    sort_ev(&mut ref_hash_records);
    manifest_entry_summaries.sort_by_key(|e| {
        format!(
            "{}|{}|{}",
            e["processId"].as_str().unwrap(),
            e["processVersion"].as_str().unwrap(),
            e["payloadSha256"].as_str().unwrap()
        )
    });
    bg_declared_hashes.sort_by_key(|e| {
        format!(
            "{}|{}|{}",
            e["processId"].as_str().unwrap(),
            e["processVersion"].as_str().unwrap(),
            e["declaredPayloadSha256"].as_str().unwrap_or("")
        )
    });
    let sorted_integrity: Vec<String> = integrity_failures.into_iter().collect();
    let scope_decl_msha = scope.and_then(|s| s.manifest_sha256.as_deref());
    let scope_exp_base = scope.and_then(|s| s.expected_baseline_sha256.as_deref());

    let report_input_digest = sha256_json(&json!({
        "ruleVersion": ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
        "workerContractVersion": WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
        "expectedRuleVersion": input.expected_rule_version,
        "expectedWorkerContractVersion": input.expected_worker_contract_version,
        "scopeIdentity": {
            "scopeKind": scope_kind,
            "projectRef": project_ref,
            "actorUserId": actor_user_id,
            "manifestId": manifest_id,
            "manifestSha256": manifest_sha256,
        },
        "scopeDeclaredManifestSha256": scope_decl_msha,
        "scopeExpectedBaselineSha256": scope_exp_base,
        "scopeScanComplete": scope_scan_complete,
        "scopeIncompletenessReasons": scope_declared_reasons,
        "backgroundDeclaredPayloadHashes": bg_declared_hashes,
        "integrityFailures": sorted_integrity,
        "candidates": candidate_hash_records,
        "flowDocuments": flow_hash_records,
        "referenceDocuments": ref_hash_records,
    }));

    let build_report = |cur_findings: &[Value],
                        reasons: &[String],
                        freshness: Option<Value>|
     -> Value {
        let mut sorted_findings = cur_findings.to_vec();
        sorted_findings.sort_by_key(|f| {
            format!(
                "{}|{}|{}",
                f["category"].as_str().unwrap(),
                f["code"].as_str().unwrap(),
                f["findingId"].as_str().unwrap()
            )
        });
        let cand_def = sorted_findings
            .iter()
            .filter(|f| f["category"] == "candidate_semantic_defect")
            .count();
        let bg_conf = sorted_findings
            .iter()
            .filter(|f| f["category"] == "background_conflict")
            .count();
        let unres = sorted_findings
            .iter()
            .filter(|f| f["category"] == "unresolved_semantics")
            .count();
        let incomp = sorted_findings
            .iter()
            .filter(|f| f["category"] == "scan_incompleteness")
            .count();
        let readiness = if cand_def > 0 {
            "blocked_candidate_defect"
        } else if bg_conf > 0 {
            "blocked_background_conflict"
        } else if unres > 0 {
            "blocked_unresolved_semantics"
        } else if incomp > 0 {
            "blocked_incomplete_scope"
        } else {
            "ready"
        };
        let unique_reasons: Vec<String> = reasons
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut out = Map::new();
        out.insert(
            "schemaVersion".to_string(),
            json!(ELEMENTARY_FLOW_DIRECTION_SCHEMA),
        );
        out.insert(
            "ruleVersion".to_string(),
            json!(ELEMENTARY_FLOW_DIRECTION_RULE_VERSION),
        );
        out.insert(
            "workerContractVersion".to_string(),
            json!(WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION),
        );
        out.insert("runtimeVersion".to_string(), json!(runtime_version));
        out.insert(
            "status".to_string(),
            json!(if readiness == "ready" {
                "ready"
            } else {
                "blocked"
            }),
        );
        out.insert("calculationReadiness".to_string(), json!(readiness));
        out.insert(
            "scopeIdentity".to_string(),
            json!({
                "scopeKind": scope_kind,
                "projectRef": project_ref,
                "actorUserId": actor_user_id,
                "manifestId": manifest_id,
                "manifestSha256": manifest_sha256,
            }),
        );
        out.insert("completeness".to_string(), json!({
            "complete": incomp == 0 && scope.is_some() && scope_scan_complete,
            "candidateCount": candidate_reports.len(),
            "backgroundProcessCount": bg_count,
            "resolvedFlowVersionCount": flows_by_key.len(),
            "scopeEvaluated": scope.is_some(),
            "scanComplete": scope_scan_complete,
            "incompletenessReasons": unique_reasons,
            "publicationReferenceClosure": {
                "checked": false,
                "note": "Direction QA passing does not prove that exact referenced draft dependencies are published.",
            },
        }));
        out.insert(
            "inputHashes".to_string(),
            json!({
                "candidates": candidate_hash_records,
                "flowDocuments": flow_hash_records,
                "referenceDocuments": ref_hash_records,
                "scopeManifestSha256": manifest_sha256,
                "scopeDeclaredManifestSha256": scope_decl_msha,
                "scopeExpectedBaselineSha256": scope_exp_base,
                "scopeScanComplete": scope_scan_complete,
                "scopeIncompletenessReasons": scope_declared_reasons,
                "backgroundDeclaredPayloadHashes": bg_declared_hashes,
                "integrityFailures": sorted_integrity,
                "reportInputDigest": report_input_digest,
            }),
        );
        out.insert(
            "selectedScopeManifest".to_string(),
            json!({
                "scopeKind": scope_kind,
                "manifestId": manifest_id,
                "manifestSha256": manifest_sha256,
                "entryCount": manifest_entry_summaries.len(),
                "entries": manifest_entry_summaries,
            }),
        );
        out.insert(
            "counts".to_string(),
            json!({
                "findings": sorted_findings.len(),
                "candidateSemanticDefects": cand_def,
                "backgroundConflicts": bg_conf,
                "unresolvedSemantics": unres,
                "scanIncompleteness": incomp,
                "elementaryFlowsObserved": elem_observed,
                "conflictingElementaryFlows": conflict_elem,
                "nonElementaryFlowsExempt": non_elem_exempt,
            }),
        );
        out.insert(
            "candidates".to_string(),
            Value::Array(
                candidate_reports
                    .iter()
                    .cloned()
                    .map(Value::Object)
                    .collect(),
            ),
        );
        out.insert("flows".to_string(), Value::Array(flow_reports.clone()));
        out.insert("findings".to_string(), Value::Array(sorted_findings));
        if let Some(fr) = freshness {
            out.insert("freshness".to_string(), fr);
        }
        Value::Object(out)
    };

    let base = build_report(&findings, &incompleteness_reasons, None);
    let Some(prior) = input.prior_report.as_ref().and_then(Value::as_object) else {
        return base;
    };
    let freshness = verify_freshness(prior, &base);
    if freshness["reusable"].as_bool() != Some(true) {
        let stale: Vec<String> = freshness["staleReasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        incompleteness_reasons.extend(stale.clone());
        findings.push(make_finding(
            "scan_incompleteness",
            "stale_direction_report",
            None,
            format!(
                "Prior elementary-flow direction report is stale ({}) and cannot be reused.",
                stale.join(", ")
            ),
            vec![scope_locator()],
            Some(json!({"staleReasons": stale})),
            None,
        ));
    }
    build_report(&findings, &incompleteness_reasons, Some(freshness))
}

pub fn decode_evidence_for_local_checks(doc: &Value) -> Value {
    let Some(obj) = doc.as_object() else {
        return doc.clone();
    };
    let decoded = normalize_evidence_envelope(obj);
    if decoded.ambiguous {
        doc.clone()
    } else {
        decoded.payload
    }
}

pub fn run_validate_elementary_directions(
    raw_row: &Value,
    flow_documents: Vec<Value>,
    reference_documents: Vec<Value>,
    scope: Option<ScopeInput>,
    bindings: Option<&DirectionBindings>,
) -> Value {
    let mut cand = CandidateInput {
        payload: raw_row.clone(),
        source: None,
        expected_sha256: None,
        state_code: None,
        owner_user_id: None,
        intended_roles: Vec::new(),
        reviewed_decisions: Vec::new(),
    };
    let mut expected_rule_version = None;
    let mut expected_worker_contract_version = None;
    let mut prior_report = None;
    if let Some(b) = bindings {
        cand.expected_sha256 = b.expected_sha256.clone();
        cand.intended_roles = b.intended_roles.clone();
        cand.reviewed_decisions = b.reviewed_decisions.clone();
        expected_rule_version = b.expected_rule_version.clone();
        expected_worker_contract_version = b.expected_worker_contract_version.clone();
        prior_report = b.prior_report.clone();
    }
    let input = DirectionInput {
        candidates: vec![cand],
        flow_documents,
        reference_documents,
        scope,
        expected_rule_version,
        expected_worker_contract_version,
        prior_report,
    };
    analyze_elementary_flow_directions(&input)
}

pub fn run_elementary_flow_direction_operation(
    request: &Map<String, Value>,
) -> Result<Value, AppError> {
    let parsed = parse_elementary_flow_direction_request(request)?;
    Ok(analyze_elementary_flow_directions(&parsed))
}

pub fn elementary_direction_summary(report: &Value) -> Value {
    let findings = report["findings"].as_array().unwrap();
    let flows = report["flows"].as_array().unwrap();
    let mut out = Map::new();
    out.insert("schemaVersion".to_string(), report["schemaVersion"].clone());
    out.insert("ruleVersion".to_string(), report["ruleVersion"].clone());
    out.insert(
        "workerContractVersion".to_string(),
        report["workerContractVersion"].clone(),
    );
    out.insert(
        "runtimeVersion".to_string(),
        report["runtimeVersion"].clone(),
    );
    out.insert("status".to_string(), report["status"].clone());
    out.insert(
        "calculationReadiness".to_string(),
        report["calculationReadiness"].clone(),
    );
    out.insert("scopeIdentity".to_string(), report["scopeIdentity"].clone());
    out.insert("completeness".to_string(), report["completeness"].clone());
    out.insert("counts".to_string(), report["counts"].clone());
    out.insert(
        "reportInputDigest".to_string(),
        report["inputHashes"]["reportInputDigest"].clone(),
    );
    out.insert("candidates".to_string(), report["candidates"].clone());
    out.insert("flowCount".to_string(), json!(flows.len()));
    out.insert("findingCount".to_string(), json!(findings.len()));
    out.insert(
        "findings".to_string(),
        Value::Array(findings.iter().take(5).cloned().collect()),
    );
    if let Some(fr) = report.get("freshness") {
        out.insert("freshness".to_string(), fr.clone());
    }
    Value::Object(out)
}

pub fn apply_elementary_direction_check_result(value: &mut CommandResult) {
    let counts = &value.data["counts"];
    let readiness = value.data["calculationReadiness"]
        .as_str()
        .unwrap()
        .to_string();
    let completeness = &value.data["completeness"];
    let scope_identity = &value.data["scopeIdentity"];
    if value.data["status"].as_str() == Some("ready") {
        value.outcome = "elementary_directions_ready".to_string();
        value.summary = format!(
            "Elementary-flow direction check ready across {} candidate(s) and {} background process(es); publication reference closure remains separate.",
            completeness["candidateCount"], completeness["backgroundProcessCount"]
        );
    } else if counts["candidateSemanticDefects"].as_u64().unwrap_or(0) > 0
        || counts["backgroundConflicts"].as_u64().unwrap_or(0) > 0
    {
        value.status = "failed".to_string();
        value.outcome = readiness.clone();
        value.summary = format!(
            "Elementary-flow direction check blocked ({readiness}): {} candidate defect(s), {} background conflict(s).",
            counts["candidateSemanticDefects"], counts["backgroundConflicts"]
        );
        value.error = Some(CommandErrorBody {
            category: CommandErrorCategory::Precondition,
            code: "ELEMENTARY_FLOW_DIRECTION_BLOCKED".to_string(),
            message: value.summary.clone(),
            http_status: None,
            service_code: None,
            timed_out: None,
        });
    } else {
        value.status = "partial".to_string();
        value.outcome = readiness.clone();
        value.summary = format!(
            "Elementary-flow direction check incomplete ({readiness}): {} unresolved semantic(s), {} incompleteness finding(s).",
            counts["unresolvedSemantics"], counts["scanIncompleteness"]
        );
    }
    value.completeness = json!({
        "scope": scope_identity["scopeKind"],
        "ruleVersion": value.data["ruleVersion"],
        "workerContractVersion": value.data["workerContractVersion"],
        "complete": completeness["complete"].as_bool() == Some(true),
        "scopeEvaluated": completeness["scopeEvaluated"].as_bool() == Some(true),
        "publicationReferenceClosureChecked": false,
        "networkUsed": false,
        "truncated": false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ug_doc(id: &str, mean: &str, unit_name: &str) -> Value {
        json!({
            "unitGroupDataSet": {
                "unitGroupInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": { "referenceToReferenceUnit": "0" }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "units": {
                    "unit": [{ "@dataSetInternalID": "0", "name": unit_name, "meanValue": mean }]
                }
            }
        })
    }

    fn fp_doc(id: &str, ug_id: &str) -> Value {
        json!({
            "flowPropertyDataSet": {
                "flowPropertiesInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": {
                        "referenceToReferenceUnitGroup": {
                            "@type": "unit group data set",
                            "@refObjectId": ug_id,
                            "@version": "01.00.000"
                        }
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                }
            }
        })
    }

    fn flow_doc(id: &str, ftype: &str, fp_id: &str, cats: Option<Value>) -> Value {
        let mut dsi = Map::new();
        dsi.insert("common:UUID".to_string(), json!(id));
        if let Some(c) = cats {
            dsi.insert("classificationInformation".to_string(), c);
        }
        json!({
            "flowDataSet": {
                "flowInformation": {
                    "dataSetInformation": Value::Object(dsi),
                    "quantitativeReference": { "referenceToReferenceFlowProperty": "0" }
                },
                "modellingAndValidation": { "LCIMethod": { "typeOfDataSet": ftype } },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "flowProperties": {
                    "flowProperty": [{
                        "@dataSetInternalID": "0",
                        "meanValue": "1",
                        "referenceToFlowPropertyDataSet": {
                            "@type": "flow property data set",
                            "@refObjectId": fp_id,
                            "@version": "01.00.000"
                        }
                    }]
                }
            }
        })
    }

    fn proc_doc(id: &str, exchanges: Value) -> Value {
        json!({
            "processDataSet": {
                "processInformation": {
                    "dataSetInformation": { "common:UUID": id },
                    "quantitativeReference": {
                        "@type": "Reference flow(s)",
                        "referenceToReferenceFlow": "0"
                    }
                },
                "administrativeInformation": {
                    "publicationAndOwnership": { "common:dataSetVersion": "01.00.000" }
                },
                "exchanges": { "exchange": exchanges }
            }
        })
    }

    #[test]
    fn elementary_directions_helpers_factors_allocations_and_envelopes() {
        // Basic helpers & factors.
        assert_eq!(flow_property_factor(None), FactorKind::Invalid);
        assert_eq!(flow_property_factor(Some(&json!(""))), FactorKind::Invalid);
        assert_eq!(flow_property_factor(Some(&json!("."))), FactorKind::Invalid);
        assert_eq!(
            flow_property_factor(Some(&json!("abc"))),
            FactorKind::Invalid
        );
        assert_eq!(
            flow_property_factor(Some(&json!("1e"))),
            FactorKind::Invalid
        );
        assert_eq!(
            flow_property_factor(Some(&json!("1e999999999999999999999"))),
            FactorKind::Invalid
        );
        assert_eq!(flow_property_factor(Some(&json!("0"))), FactorKind::Invalid);
        assert_eq!(
            flow_property_factor(Some(&json!("-1"))),
            FactorKind::Invalid
        );
        assert_eq!(
            flow_property_factor(Some(&json!("1e999"))),
            FactorKind::Invalid
        );
        assert_eq!(
            flow_property_factor(Some(&json!("+1.00e0"))),
            FactorKind::One
        );
        assert_eq!(flow_property_factor(Some(&json!(1))), FactorKind::One);
        assert_eq!(
            flow_property_factor(Some(&json!("2.5"))),
            FactorKind::Positive
        );
        assert_eq!(flow_property_factor(Some(&json!("10e-1"))), FactorKind::One);
        assert_eq!(
            flow_property_factor(Some(&json!("0.1e+1"))),
            FactorKind::One
        );

        // Flow ref property issues: empty, invalid ptr, invalid/dup IDs, bad meanValue, missing target, not one.
        let bad_fl1 = json!({"flowDataSet": {"flowProperties": {"flowProperty": {"@dataSetInternalID":"bad","meanValue":"0"}}}});
        assert!(collect_flow_reference_property_issues(bad_fl1.as_object().unwrap()).len() >= 3);
        let bad_fl2 = json!({
            "flowDataSet": {
                "flowInformation": { "quantitativeReference": { "referenceToReferenceFlowProperty": "9" } },
                "flowProperties": { "flowProperty": [
                    { "@dataSetInternalID": "0", "meanValue": "2" },
                    { "@dataSetInternalID": "0", "meanValue": "1" }
                ] }
            }
        });
        assert!(collect_flow_reference_property_issues(bad_fl2.as_object().unwrap()).len() >= 2);
        let bad_fl3 = json!({
            "flowDataSet": {
                "flowInformation": { "quantitativeReference": { "referenceToReferenceFlowProperty": "0" } },
                "flowProperties": { "flowProperty": [{ "@dataSetInternalID": "0", "meanValue": "2" }] }
            }
        });
        assert_eq!(
            collect_flow_reference_property_issues(bad_fl3.as_object().unwrap())[0].code,
            "reference_property_not_one"
        );

        // UnitGroup content issues: empty, invalid/dup ID, missing/invalid reference.
        assert!(
            !collect_unitgroup_content_issues(json!({"unitGroupDataSet":{}}).as_object().unwrap())
                .is_empty()
        );
        let bad_ug = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": { "quantitativeReference": { "referenceToReferenceUnit": "9" } },
                "units": { "unit": [
                    { "@dataSetInternalID": "0" },
                    { "@dataSetInternalID": "0" },
                    { "@dataSetInternalID": "bad" }
                ] }
            }
        });
        assert!(collect_unitgroup_content_issues(bad_ug.as_object().unwrap()).len() >= 3);
        let bad_ug_single = json!({
            "unitGroupDataSet": {
                "unitGroupInformation": { "quantitativeReference": { "referenceToReferenceUnit": "0" } },
                "units": { "unit": { "@dataSetInternalID": "0" } }
            }
        });
        assert!(collect_unitgroup_content_issues(bad_ug_single.as_object().unwrap()).is_empty());

        // Numeric / perc / allocation parsing helpers.
        assert_eq!(parse_strict_finite_number(Some(&json!(1.5))), Some(1.5));
        assert_eq!(
            parse_strict_finite_number(Some(&json!("1,250.5"))),
            Some(1250.5)
        );
        assert_eq!(parse_strict_finite_number(Some(&json!("."))), None);
        assert_eq!(parse_strict_finite_number(Some(&json!("1e"))), None);
        assert_eq!(parse_strict_finite_number(Some(&json!("bad"))), None);
        assert_eq!(parse_strict_finite_number(Some(&json!(true))), None);
        assert_eq!(parse_tidas_perc(Some(&json!("50"))), Some(0.5));
        assert_eq!(parse_tidas_perc(Some(&json!("50%"))), None);
        assert_eq!(parse_tidas_perc(Some(&json!("150"))), None);
        assert_eq!(parse_tidas_perc(Some(&json!(100))), Some(1.0));
        assert_eq!(parse_tidas_perc(Some(&json!(true))), None);
        assert_eq!(parse_legacy_perc(Some(&json!("50%"))), Some(0.5));
        assert_eq!(parse_legacy_perc(Some(&json!(50))), Some(0.5));
        assert_eq!(
            parse_legacy_targetless_full_fraction(Some(&json!("100%"))),
            Some(1.0)
        );
        assert_eq!(
            parse_legacy_targetless_full_fraction(Some(&json!("50"))),
            None
        );
        assert_eq!(json_int(Some(&json!(5.0))), Some(5));
        assert_eq!(json_int(Some(&json!(5.5))), None);

        // Envelopes & competing wrappers.
        let ambig = json!({"processDataSet": {}, "payload": {}});
        assert!(assert_no_competing_dataset_wrapper(ambig.as_object().unwrap(), "c").is_err());
        let ambig2 = json!({"processDataSet": {}, "flowDataSet": {}});
        assert!(assert_no_competing_dataset_wrapper(ambig2.as_object().unwrap(), "c").is_err());
        assert_eq!(decode_evidence_for_local_checks(&json!(1)), json!(1));
        assert_eq!(decode_evidence_for_local_checks(&ambig2), ambig2);
        let wrapped_fl =
            json!({"payload": {"flowDataSet": {}}, "stateCode": 100, "ownerUserId": "u1"});
        assert!(
            decode_evidence_for_local_checks(&wrapped_fl)
                .get("flowDataSet")
                .is_some()
        );
        assert!(validate_evidence_envelope_list(&json!(1), "f").is_err());
        assert!(
            validate_evidence_envelope_list(
                &json!([{"payload": {"flowDataSet":{}}, "json": {"flowDataSet":{}}}]),
                "f"
            )
            .is_err()
        );

        // Bindings & Scope parsing error paths.
        for bad_bind in [
            json!(1),
            json!({"extra": 1}),
            json!({"expectedSha256": "short"}),
            json!({"intendedRoles": 1}),
            json!({"intendedRoles": [1]}),
            json!({"intendedRoles": [{"exchangePath": "no", "intendedRole": "emission", "sourceEvidenceRef": "s"}]}),
            json!({"intendedRoles": [{"exchangePath": "/a", "intendedRole": "bad", "sourceEvidenceRef": "s"}]}),
            json!({"intendedRoles": [{"exchangePath": "/a", "intendedRole": "emission", "sourceEvidenceRef": ""}]}),
            json!({"intendedRoles": [{"exchangePath": "/a", "intendedRole": "emission", "sourceEvidenceRef": "s", "extra": 1}]}),
            json!({"reviewedDecisions": 1}),
            json!({"reviewedDecisions": [1]}),
            json!({"reviewedDecisions": [{"exchangePath": "no"}]}),
            json!({"reviewedDecisions": [{"exchangePath": "/a", "decisionKind": "bad", "reviewerId": "r", "reviewedAt": "t", "justification": "j"}]}),
            json!({"reviewedDecisions": [{"exchangePath": "/a", "decisionKind": "negative_amount_credit", "reviewerId": "", "reviewedAt": "t", "justification": "j"}]}),
            json!({"reviewedDecisions": [{"exchangePath": "/a", "decisionKind": "negative_amount_credit", "reviewerId": "r", "reviewedAt": "t", "justification": "j", "extra": 1}]}),
            json!({"expectedRuleVersion": ""}),
            json!({"expectedWorkerContractVersion": ""}),
            json!({"priorReport": 1}),
        ] {
            assert!(parse_elementary_direction_bindings(&bad_bind).is_err());
        }
        let good_bind = parse_elementary_direction_bindings(&json!({
            "expectedSha256": "a".repeat(64),
            "intendedRoles": [{
                "exchangeInternalId": "1",
                "candidateSha256": "a".repeat(64),
                "sourceRole": "emission",
                "sourceEvidenceRef": "Table 1"
            }],
            "reviewedDecisions": [{
                "exchangeInternalId": "1",
                "candidateSha256": "a".repeat(64),
                "flowId": "11111111-1111-4111-8111-111111111111",
                "flowVersion": "01.00.000",
                "decision": "keep_land_use",
                "rationale": "valid",
                "reviewedBy": "rev"
            }],
            "expectedRuleVersion": ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
            "expectedWorkerContractVersion": WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
            "priorReport": {}
        }))
        .unwrap();
        assert!(good_bind.expected_sha256.is_some() && good_bind.prior_report.is_some());

        for bad_scope in [
            json!(1),
            json!({"extra": 1}),
            json!({"scopeKind": "bad", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": 1, "manifestId": "m", "scanComplete": true, "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": 1, "scanComplete": true, "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": "yes", "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "actorUserId": " padded ", "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "manifestSha256": "bad", "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "expectedBaselineSha256": "bad", "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "incompletenessReasons": [1], "entries": []}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": 1}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": [1]}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": [{"processId":"bad","extra":1}]}),
            json!({"scopeKind": "public_release", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": [{"processId":"bad","processVersion":"01.00.000","stateCode":100,"payload":{}}]}),
        ] {
            assert!(parse_elementary_flow_direction_scope(&bad_scope).is_err());
        }
        assert!(parse_elementary_flow_direction_scope(&json!({"scopeKind": "editor", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": []})).is_ok());
    }

    #[test]
    fn elementary_directions_end_to_end_ready_defects_conflicts_allocations_and_freshness() {
        let ug_id = "11111111-1111-4111-8111-111111111111";
        let fp_id = "22222222-2222-4222-8222-222222222222";
        let prod_id = "33333333-3333-4333-8333-333333333333";
        let co2_id = "44444444-4444-4444-8444-444444444444";
        let res_id = "55555555-5555-4555-8555-555555555555";
        let land_id = "66666666-6666-4666-8666-666666666666";
        let proc1_id = "77777777-7777-4777-8777-777777777777";
        let proc2_id = "88888888-8888-4888-8888-888888888888";
        let actor_id = "99999999-9999-4999-8999-999999999999";

        let ug = ug_doc(ug_id, "1", "kg");
        let fp = fp_doc(fp_id, ug_id);
        let prod_fl = flow_doc(prod_id, "Product flow", fp_id, None);
        let co2_fl = flow_doc(
            co2_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {
                    "common:category": [
                        {"@level": "0", "@catId": "1", "#text": "Emissions"},
                        {"@level": "1", "@catId": "1.3", "#text": "Emissions to air"}
                    ]
                }
            })),
        );
        let res_fl = flow_doc(
            res_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {
                    "common:category": [
                        {"@level": "0", "@catId": "2", "#text": "Resources"},
                        {"@level": "1", "@catId": "2.1", "#text": "Resources from ground"}
                    ]
                }
            })),
        );
        let land_fl = flow_doc(
            land_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {
                    "common:category": [
                        {"@level": "0", "@catId": "3", "#text": "Land use"},
                        {"@level": "1", "@catId": "3.1", "#text": "Land occupation"}
                    ]
                }
            })),
        );

        // 1. Completely READY scenario + freshness match + freshness stale check!
        let p_ready = proc_doc(
            proc1_id,
            json!([
                {
                    "@dataSetInternalID": "0",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "1",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": prod_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "1",
                    "exchangeDirection": "Output",
                    "meanAmount": "2.5",
                    "resultingAmount": "2.5",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Input",
                    "meanAmount": "1.2",
                    "resultingAmount": "1.2",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": res_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "3",
                    "exchangeDirection": "Output",
                    "meanAmount": "0",
                    "resultingAmount": "0",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
                }
            ]),
        );
        let p_ready_sha = sha256_json(&p_ready);
        let req_ready = json!({
            "candidates": [{
                "payload": p_ready,
                "expectedSha256": p_ready_sha,
                "intendedRoles": [
                    {"exchangeInternalId": "1", "candidateSha256": p_ready_sha, "sourceRole": "emission", "sourceEvidenceRef": "S1"},
                    {"exchangeInternalId": "2", "candidateSha256": p_ready_sha, "sourceRole": "resource_withdrawal", "sourceEvidenceRef": "S2"},
                    {"exchangeInternalId": "3", "candidateSha256": p_ready_sha, "sourceRole": "emission", "sourceEvidenceRef": "S3"}
                ]
            }],
            "flowDocuments": [prod_fl, co2_fl, res_fl],
            "referenceDocuments": [fp, ug],
            "scope": {
                "scopeKind": "public_release",
                "projectRef": "proj",
                "manifestId": "m1",
                "scanComplete": true,
                "entries": []
            }
        });
        let rep_ready =
            run_elementary_flow_direction_operation(req_ready.as_object().unwrap()).unwrap();
        assert_eq!(rep_ready["status"], json!("ready"));
        let mut cr_ready = CommandResult::new("dataset process check-elementary-directions");
        cr_ready.data = rep_ready.clone();
        apply_elementary_direction_check_result(&mut cr_ready);
        assert_eq!(cr_ready.outcome, "elementary_directions_ready");

        // Freshness: identical priorReport is reusable; mutated priorReport is stale.
        let mut req_fresh = req_ready.clone();
        req_fresh["priorReport"] = rep_ready.clone();
        let rep_fresh =
            run_elementary_flow_direction_operation(req_fresh.as_object().unwrap()).unwrap();
        assert_eq!(rep_fresh["freshness"]["reusable"], json!(true));
        let _ = elementary_direction_summary(&rep_fresh);

        let mut bad_prior = rep_ready.clone();
        bad_prior["ruleVersion"] = json!("old");
        bad_prior["workerContractVersion"] = json!("old");
        bad_prior["runtimeVersion"] = json!("0.0.1");
        bad_prior["scopeIdentity"]["manifestSha256"] = json!("0".repeat(64));
        bad_prior["inputHashes"]["reportInputDigest"] = json!("0".repeat(64));
        let mut req_stale = req_ready.clone();
        req_stale["priorReport"] = bad_prior;
        let rep_stale =
            run_elementary_flow_direction_operation(req_stale.as_object().unwrap()).unwrap();
        assert_eq!(rep_stale["freshness"]["reusable"], json!(false));
        assert_eq!(rep_stale["status"], json!("blocked"));

        // 2. Editor scope, foreign draft / ineligible, negative amounts, reversed directions, land use,
        //    targeted & legacy allocations, missing/ambiguous flows, malformed categories, stale hashes!
        let p_complex = proc_doc(
            proc1_id,
            json!([
                {
                    "@dataSetInternalID": "0",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "allocations": { "allocation": [{ "@internalReferenceToCoProduct": "0", "@allocatedFraction": "100" }] },
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": prod_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "1",
                    "exchangeDirection": "Input",
                    "meanAmount": "-3",
                    "resultingAmount": "-3",
                    "allocations": { "allocation": [{ "@internalReferenceToCoProduct": "0", "@allocatedFraction": "0" }] },
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "-2",
                    "resultingAmount": "-2",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": res_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "3",
                    "exchangeDirection": "Input",
                    "meanAmount": "5",
                    "resultingAmount": "5",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": land_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "4",
                    "exchangeDirection": "Invalid",
                    "meanAmount": "not-a-num",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "resultingAmount": "2",
                    "referenceToFlowDataSet": { "@type": "process data set", "@refObjectId": "bad", "@version": "bad" }
                }
            ]),
        );
        let p_bg = proc_doc(
            proc2_id,
            json!([
                {
                    "@dataSetInternalID": "0",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "allocations": { "allocation": { "@allocatedFraction": "60%" } },
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": prod_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "1",
                    "exchangeDirection": "Output",
                    "meanAmount": "1",
                    "allocations": { "allocation": { "@allocatedFraction": "40%" } },
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": prod_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "2",
                    "exchangeDirection": "Output",
                    "meanAmount": "4",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": co2_id, "@version": "01.00.000" }
                },
                {
                    "@dataSetInternalID": "3",
                    "exchangeDirection": "Input",
                    "meanAmount": "1",
                    "referenceToFlowDataSet": { "@type": "flow data set", "@refObjectId": res_id, "@version": "01.00.000" }
                }
            ]),
        );
        let p_complex_sha = sha256_json(&p_complex);
        let req_complex = json!({
            "candidates": [{
                "payload": p_complex,
                "expectedSha256": "0".repeat(64),
                "intendedRoles": [
                    {"exchangeInternalId": "1", "candidateSha256": p_complex_sha, "sourceRole": "resource_withdrawal", "sourceEvidenceRef": "S1"},
                    {"exchangeInternalId": "2", "candidateSha256": p_complex_sha, "sourceRole": "emission", "sourceEvidenceRef": "S2"},
                    {"exchangeInternalId": "3", "candidateSha256": p_complex_sha, "sourceRole": "emission", "sourceEvidenceRef": "S3"},
                    {"exchangeInternalId": "99", "candidateSha256": p_complex_sha, "sourceRole": "emission", "sourceEvidenceRef": "S99"}
                ],
                "reviewedDecisions": [
                    {"exchangeInternalId": "2", "candidateSha256": p_complex_sha, "flowId": res_id, "flowVersion": "01.00.000", "decision": "keep_credit", "rationale": "j", "reviewedBy": "r"},
                    {"exchangeInternalId": "3", "candidateSha256": p_complex_sha, "flowId": land_id, "flowVersion": "01.00.000", "decision": "keep_land_use", "rationale": "j", "reviewedBy": "r"},
                    {"exchangeInternalId": "99", "candidateSha256": p_complex_sha, "flowId": co2_id, "flowVersion": "01.00.000", "decision": "d", "rationale": "j", "reviewedBy": "r"}
                ]
            }],
            "flowDocuments": [
                {"payload": prod_fl, "stateCode": 0, "ownerUserId": "other-user", "expectedSha256": "0".repeat(64)},
                co2_fl,
                res_fl,
                land_fl
            ],
            "referenceDocuments": [fp, ug],
            "expectedRuleVersion": "wrong-rule",
            "expectedWorkerContractVersion": "wrong-worker",
            "scope": {
                "scopeKind": "editor",
                "projectRef": "proj",
                "actorUserId": actor_id,
                "manifestId": "m-ed",
                "manifestSha256": "0".repeat(64),
                "expectedBaselineSha256": "0".repeat(64),
                "scanComplete": false,
                "incompletenessReasons": ["truncated"],
                "entries": [
                    {"processId": proc2_id, "processVersion": "01.00.000", "stateCode": 100, "payloadSha256": "0".repeat(64), "payload": p_bg},
                    {"processId": proc2_id, "processVersion": "01.00.000", "stateCode": 0, "ownerUserId": "foreign", "payload": p_bg}
                ]
            }
        });
        let rep_complex =
            run_elementary_flow_direction_operation(req_complex.as_object().unwrap()).unwrap();
        assert_eq!(rep_complex["status"], json!("blocked"));
        assert!(
            rep_complex["counts"]["candidateSemanticDefects"]
                .as_u64()
                .unwrap()
                > 0
        );
        let mut cr_blk = CommandResult::new("dataset process check-elementary-directions");
        cr_blk.data = rep_complex.clone();
        apply_elementary_direction_check_result(&mut cr_blk);
        assert_eq!(cr_blk.status, "failed");

        // 3. run_validate_elementary_directions wrapper + parse_elementary_flow_direction_request errors.
        let bind_map = parse_elementary_direction_bindings(&json!({
            "expectedSha256": p_ready_sha,
            "intendedRoles": [{"exchangeInternalId": "1", "candidateSha256": p_ready_sha, "sourceRole": "emission", "sourceEvidenceRef": "S1"}],
            "reviewedDecisions": [{"exchangeInternalId": "2", "candidateSha256": p_ready_sha, "flowId": res_id, "flowVersion": "01.00.000", "decision": "keep", "rationale": "j", "reviewedBy": "r"}],
            "expectedRuleVersion": ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
            "expectedWorkerContractVersion": WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
            "priorReport": rep_ready
        }))
        .unwrap();
        let val_ed = run_validate_elementary_directions(
            &p_ready,
            vec![prod_fl, co2_fl, res_fl],
            vec![fp, ug],
            None,
            Some(&bind_map),
        );
        assert_eq!(val_ed["status"], json!("blocked"));

        for bad_req in [
            json!({"extra": 1}),
            json!({"candidates": []}),
            json!({"candidates": [1]}),
            json!({"candidates": [{"payload": p_ready, "extra": 1}]}),
            json!({"candidates": [{"payload": p_ready, "source": ""}]}),
            json!({"candidates": [{"payload": p_ready, "expectedSha256": "bad"}]}),
            json!({"candidates": [{"payload": p_ready, "stateCode": "bad"}]}),
            json!({"candidates": [p_ready], "expectedRuleVersion": ""}),
            json!({"candidates": [p_ready], "expectedWorkerContractVersion": ""}),
            json!({"candidates": [p_ready], "priorReport": 1}),
        ] {
            assert!(run_elementary_flow_direction_operation(bad_req.as_object().unwrap()).is_err());
        }
        assert!(
            run_elementary_flow_direction_operation(
                json!({"candidates": [{"payload": p_ready, "ownerUserId": ""}]})
                    .as_object()
                    .unwrap()
            )
            .is_ok()
        );
    }

    #[test]
    fn elementary_directions_exhaustive_branch_coverage() {
        let ug_id = "11111111-1111-4111-8111-111111111111";
        let fp_id = "22222222-2222-4222-8222-222222222222";
        let prod_id = "33333333-3333-4333-8333-333333333333";
        let waste_id = "34343434-3434-4343-8343-343434343434";
        let co2_id = "44444444-4444-4444-8444-444444444444";
        let air_res_id = "45454545-4545-4454-8454-454545454545";
        let res_id = "55555555-5555-4555-8555-555555555555";
        let proc1_id = "77777777-7777-4777-8777-777777777777";
        let proc2_id = "88888888-8888-4888-8888-888888888888";
        let proc3_id = "89898989-8989-4898-8898-898989898989";
        let actor_id = "99999999-9999-4999-8999-999999999999";
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);

        // 1. Scalar & helper edge cases.
        assert_eq!(trimmed_str(None), None);
        assert_eq!(trimmed_str(Some(&json!(1))), None);
        assert_eq!(exact_str(None), None);
        assert_eq!(exact_str(Some(&json!(1))), None);
        assert_eq!(json_int(None), None);
        assert_eq!(parse_strict_finite_number(None), None);
        assert!(!is_strict_numeric(""));
        assert!(!is_strict_numeric("1e+"));
        assert!(!is_strict_numeric("1e1a"));
        assert!(is_strict_numeric("1e2"));
        assert_eq!(parse_tidas_perc(None), None);
        assert_eq!(exact_typed_reference(None, "flow data set"), None);
        assert_eq!(
            exact_typed_reference(Some(&json!(1)), "flow data set"),
            None
        );
        assert_eq!(
            exact_typed_reference(Some(&json!({"@type":"wrong"})), "flow data set"),
            None
        );
        assert_eq!(
            exact_typed_reference(Some(&json!({"@type":"flow data set"})), "flow data set"),
            None
        );
        assert_eq!(
            exact_typed_reference(
                Some(&json!({"@type":"flow data set","@refObjectId":prod_id})),
                "flow data set"
            ),
            None
        );
        assert_eq!(
            exact_typed_reference(
                Some(&json!({"@type":"flow data set","@refObjectId":"bad","@version":"01.00.000"})),
                "flow data set"
            ),
            None
        );
        assert_eq!(exact_dataset_identity(&Map::new(), "process"), (None, None));
        assert_eq!(extract_reference_exchange_internal_id(&Map::new()), None);
        assert_eq!(
            extract_reference_exchange_internal_id(
                json!({"processInformation":{"quantitativeReference":{"@type":"Other"}}})
                    .as_object()
                    .unwrap()
            ),
            None
        );
        assert_eq!(extract_reference_exchange_internal_id(json!({"processInformation":{"quantitativeReference":{"@type":"Reference flow(s)"}}}).as_object().unwrap()), None);
        assert_eq!(extract_reference_exchange_internal_id(json!({"processInformation":{"quantitativeReference":{"@type":"Reference flow(s)","referenceToReferenceFlow":["0"]}}}).as_object().unwrap()), Some("0".to_string()));
        assert_eq!(extract_reference_exchange_internal_id(json!({"processInformation":{"quantitativeReference":{"@type":"Reference flow(s)","referenceToReferenceFlow":["0","1"]}}}).as_object().unwrap()), None);
        assert_eq!(
            is_eligible_for_scope("public_release", None, 0, None),
            Err("public_scope_contains_non_published")
        );
        assert_eq!(
            is_eligible_for_scope("editor", Some(actor_id), 50, Some(actor_id)),
            Err("unsupported_state_code")
        );
        assert_eq!(
            is_eligible_for_scope("editor", Some(actor_id), 0, Some(actor_id)),
            Ok(())
        );
        assert_eq!(inspect_process_payload(&Map::new()).identity, (None, None));
        assert_eq!(
            inspect_process_payload(
                json!({"processDataSet":{"exchanges":{"exchange":{"@dataSetInternalID":"0"}}}})
                    .as_object()
                    .unwrap()
            )
            .raw_exchanges
            .len(),
            1
        );
        assert_eq!(
            inspect_process_payload(json!({"processDataSet":{}}).as_object().unwrap())
                .raw_exchanges
                .len(),
            0
        );

        // 2. Allocations & WorkerAmount exhaustive tests.
        let mk_ex = |id: &str, dir: &str, fid: &str, alloc: Option<Value>| {
            let mut m = Map::new();
            m.insert("@dataSetInternalID".to_string(), json!(id));
            m.insert("exchangeDirection".to_string(), json!(dir));
            m.insert("meanValue".to_string(), json!("10"));
            m.insert(
                "referenceToFlowDataSet".to_string(),
                json!({"@type":"flow data set","@refObjectId":fid,"@version":"01.00.000"}),
            );
            if let Some(a) = alloc {
                m.insert("allocations".to_string(), a);
            }
            Value::Object(m)
        };
        let ft_res = |id: &str, _ver: &str| {
            if id == prod_id {
                "Product flow"
            } else if id == waste_id {
                "Waste flow"
            } else {
                "Elementary flow"
            }
        };
        // Non-object exchange, missing ref, malformed allocations (non-obj, missing allocation, empty {}, scalar, empty []).
        let malformed_ex = [
            json!(1),
            json!({"@dataSetInternalID":"0","exchangeDirection":"Output","allocations": 1}),
            json!({"@dataSetInternalID":"1","exchangeDirection":"Output","allocations": {}}),
            json!({"@dataSetInternalID":"2","exchangeDirection":"Output","allocations": {"allocation": {}}}),
            json!({"@dataSetInternalID":"3","exchangeDirection":"Output","allocations": {"allocation": 1}}),
            json!({"@dataSetInternalID":"4","exchangeDirection":"Output","allocations": {"allocation": []}}),
            json!({"@dataSetInternalID":"4","exchangeDirection":"Output","allocations": {"allocation": {"@allocatedFraction": "100%"}}}),
        ];
        let mal_refs: Vec<&Value> = malformed_ex.iter().collect();
        let ctx_mal = build_process_allocation_context(&mal_refs, Some("0".to_string()), &ft_res);
        assert_eq!(ctx_mal.legacy_output_mode, "invalid");
        assert!(matches!(
            resolve_explicit_allocation_factor(malformed_ex[1].as_object().unwrap(), &ctx_mal),
            AllocFactor::Invalid
        ));

        // Legacy output mode: valid sum == 100% AND invalid sum != 100%.
        let leg_ok = [
            mk_ex(
                "0",
                "Output",
                prod_id,
                Some(json!({"allocation": {"@allocatedFraction": "60%"}})),
            ),
            mk_ex(
                "1",
                "Output",
                prod_id,
                Some(json!({"allocation": {"@allocatedFraction": "40%"}})),
            ),
            mk_ex("2", "Output", co2_id, None),
        ];
        let leg_ok_refs: Vec<&Value> = leg_ok.iter().collect();
        let ctx_leg_ok =
            build_process_allocation_context(&leg_ok_refs, Some("0".to_string()), &ft_res);
        assert_eq!(ctx_leg_ok.legacy_output_mode, "valid");
        let ctx_leg_noref =
            build_process_allocation_context(&leg_ok_refs, Some("99".to_string()), &ft_res);
        assert_eq!(ctx_leg_noref.legacy_output_mode, "valid");
        let w_ref = parse_worker_calculation_amount(leg_ok[0].as_object().unwrap(), &ctx_leg_ok);
        let w_em = parse_worker_calculation_amount(leg_ok[2].as_object().unwrap(), &ctx_leg_ok);
        assert_eq!(w_ref.attributed_value, Some(10.0));
        assert_eq!(w_em.attributed_value, Some(6.0));
        let leg_bad_sum = [
            mk_ex(
                "0",
                "Output",
                prod_id,
                Some(json!({"allocation": {"@allocatedFraction": "60%"}})),
            ),
            mk_ex(
                "1",
                "Output",
                prod_id,
                Some(json!({"allocation": {"@allocatedFraction": "30%"}})),
            ),
        ];
        let leg_bad_refs: Vec<&Value> = leg_bad_sum.iter().collect();
        let ctx_leg_bad =
            build_process_allocation_context(&leg_bad_refs, Some("0".to_string()), &ft_res);
        assert_eq!(ctx_leg_bad.legacy_output_mode, "invalid");

        // Targeted & single-object allocation factor edge cases.
        let tgt_ex = [
            mk_ex("0", "Output", prod_id, None),
            mk_ex("1", "Output", waste_id, None),
            mk_ex("2", "Output", co2_id, None),
            json!({"@dataSetInternalID":"3","exchangeDirection":"Bad","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}}),
        ];
        let tgt_refs: Vec<&Value> = tgt_ex.iter().collect();
        let ctx_tgt = build_process_allocation_context(&tgt_refs, Some("0".to_string()), &ft_res);
        let ctx_no_ref = build_process_allocation_context(&tgt_refs, None, &ft_res);
        let ctx_bad_ref =
            build_process_allocation_context(&tgt_refs, Some("99".to_string()), &ft_res);
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": 1}).as_object().unwrap(),
                &ctx_tgt
            ),
            AllocFactor::Invalid
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {}}})
                    .as_object()
                    .unwrap(),
                &ctx_tgt
            ),
            AllocFactor::None
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": 1}})
                    .as_object()
                    .unwrap(),
                &ctx_tgt
            ),
            AllocFactor::Invalid
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {"@allocatedFraction": "100%"}}})
                    .as_object()
                    .unwrap(),
                &ctx_no_ref
            ),
            AllocFactor::Invalid
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {"@allocatedFraction": "100%"}}})
                    .as_object()
                    .unwrap(),
                &ctx_bad_ref
            ),
            AllocFactor::Invalid
        ));
        let mut ctx_mixed =
            build_process_allocation_context(&tgt_refs, Some("0".to_string()), &ft_res);
        ctx_mixed.has_targeted = true;
        ctx_mixed.has_legacy_targetless = true;
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {"@allocatedFraction": "100%"}}})
                    .as_object()
                    .unwrap(),
                &ctx_mixed
            ),
            AllocFactor::Invalid
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {"@allocatedFraction": "100%"}}})
                    .as_object()
                    .unwrap(),
                &ctx_tgt
            ),
            AllocFactor::Valid(_)
        ));
        assert!(matches!(
            resolve_explicit_allocation_factor(
                json!({"allocations": {"allocation": {"@allocatedFraction": "50%"}}})
                    .as_object()
                    .unwrap(),
                &ctx_tgt
            ),
            AllocFactor::Invalid
        ));
        for bad_alloc_entries in [
            json!([1]),
            json!([{}, {}]),
            json!([{"@internalReferenceToCoProduct": "99", "@allocatedFraction": "100"}]),
            json!([{"@internalReferenceToCoProduct": "3", "@allocatedFraction": "100"}]),
            json!([{"@internalReferenceToCoProduct": "0", "@allocatedFraction": "50"}, {"@internalReferenceToCoProduct": "0", "@allocatedFraction": "50"}]),
            json!([{"@internalReferenceToCoProduct": "2", "@allocatedFraction": "100"}]),
            json!([{"@internalReferenceToCoProduct": "0", "@allocatedFraction": "bad"}]),
            json!([{"@internalReferenceToCoProduct": "0", "@allocatedFraction": "50"}]),
        ] {
            let ex = json!({"@dataSetInternalID": "2", "allocations": {"allocation": bad_alloc_entries}});
            assert!(matches!(
                resolve_explicit_allocation_factor(ex.as_object().unwrap(), &ctx_tgt),
                AllocFactor::Invalid
            ));
        }
        // Valid targeted allocation on reference (1.0) vs on non-reference matched (0.4) vs non-reference unmatched (0.0 -> allocation_zero!).
        let ex_tgt_ref = mk_ex(
            "0",
            "Output",
            prod_id,
            Some(json!({"allocation": [
                {"@internalReferenceToCoProduct": "0", "@allocatedFraction": "40"},
                {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "60"}
            ]})),
        );
        assert!(
            matches!(resolve_explicit_allocation_factor(ex_tgt_ref.as_object().unwrap(), &ctx_tgt), AllocFactor::Valid(v) if (v - 1.0).abs() < 1e-9)
        );
        let ex_tgt_zero = mk_ex(
            "2",
            "Output",
            co2_id,
            Some(json!({"allocation": [
                {"@internalReferenceToCoProduct": "1", "@allocatedFraction": "100"}
            ]})),
        );
        let w_alloc_zero =
            parse_worker_calculation_amount(ex_tgt_zero.as_object().unwrap(), &ctx_tgt);
        assert!(w_alloc_zero.allocation_zero && w_alloc_zero.status == "exact_zero");

        // 3. Elementary classification edge cases.
        assert_eq!(
            evaluate_single_categorization(&json!(1)).err().unwrap().0,
            "elementary_classification_malformed"
        );
        assert_eq!(
            evaluate_single_categorization(&json!({})).err().unwrap().0,
            "elementary_classification_missing"
        );
        assert_eq!(
            evaluate_single_categorization(&json!({"common:category": [1]}))
                .err()
                .unwrap()
                .0,
            "elementary_classification_malformed"
        );
        assert_eq!(
            evaluate_single_categorization(&json!({"common:category": [{}]}))
                .err()
                .unwrap()
                .0,
            "elementary_classification_malformed"
        );
        assert_eq!(
            evaluate_single_categorization(
                &json!({"common:category": [{"@level":"0","@catId":"99"}]})
            )
            .err()
            .unwrap()
            .0,
            "elementary_category_unrecognized"
        );
        assert_eq!(
            evaluate_single_categorization(
                &json!({"common:category": [{"@level":"1","@catId":"1"}]})
            )
            .err()
            .unwrap()
            .0,
            "elementary_classification_level_invalid"
        );
        assert_eq!(
            evaluate_single_categorization(
                &json!({"common:category": [{"@level":"0","@catId":"1","#text":"Wrong"}]})
            )
            .err()
            .unwrap()
            .0,
            "elementary_classification_text_mismatch"
        );
        assert_eq!(evaluate_single_categorization(&json!({"common:category": [{"@level":"0","@catId":"1"},{"@level":"1","@catId":"2.1"}]})).err().unwrap().0, "elementary_classification_hierarchy_invalid");
        assert!(leaves_compatible("1.3", "1.3"));
        assert!(leaves_compatible("1.3.1", "1.3"));
        assert!(leaves_compatible("1.3", "1.3.1"));
        assert!(!leaves_compatible("1.3", "2.1"));
        let cls_unrec = resolve_canonical_elementary_classification(
            flow_doc(co2_id, "Other flow", fp_id, None)
                .as_object()
                .unwrap(),
        );
        assert_eq!(cls_unrec.unresolved_reason, Some("flow_type_unrecognized"));
        let cls_miss = resolve_canonical_elementary_classification(
            flow_doc(co2_id, "Elementary flow", fp_id, None)
                .as_object()
                .unwrap(),
        );
        assert_eq!(
            cls_miss.unresolved_reason,
            Some("elementary_classification_missing")
        );
        let cls_err = resolve_canonical_elementary_classification(
            flow_doc(
                co2_id,
                "Elementary flow",
                fp_id,
                Some(json!({"common:elementaryFlowCategorization": 1})),
            )
            .as_object()
            .unwrap(),
        );
        assert_eq!(
            cls_err.unresolved_reason,
            Some("elementary_classification_malformed")
        );
        let cls_conf = resolve_canonical_elementary_classification(flow_doc(co2_id, "Elementary flow", fp_id, Some(json!({
            "common:elementaryFlowCategorization": [
                {"common:category": [{"@level":"0","@catId":"1"},{"@level":"1","@catId":"1.3"}]},
                {"common:category": [{"@level":"0","@catId":"2"},{"@level":"1","@catId":"2.1"}]}
            ]
        }))).as_object().unwrap());
        assert_eq!(
            cls_conf.unresolved_reason,
            Some("elementary_classification_conflicting")
        );
        let cls_compat = resolve_canonical_elementary_classification(flow_doc(co2_id, "Elementary flow", fp_id, Some(json!({
            "common:elementaryFlowCategorization": [
                {"common:category": [{"@level":"0","@catId":"1"},{"@level":"1","@catId":"1.3"}]},
                {"common:category": [{"@level":"0","@catId":"1"},{"@level":"1","@catId":"1.3"},{"@level":"2","@catId":"1.3.1"}]}
            ]
        }))).as_object().unwrap());
        assert_eq!(cls_compat.status, "mapped");
        let cls_incomp = resolve_canonical_elementary_classification(flow_doc(co2_id, "Elementary flow", fp_id, Some(json!({
            "common:elementaryFlowCategorization": {"common:category": [{"@level":"0","@catId":"1"}]}
        }))).as_object().unwrap());
        assert_eq!(
            cls_incomp.unresolved_reason,
            Some("elementary_classification_incomplete_compartment")
        );

        // 4. resolve_flow_reference_property_unit exhaustive chains.
        let empty_fp = BTreeMap::new();
        let empty_ug = BTreeMap::new();
        let empty_set = BTreeSet::new();
        let mut fl_bad_fpref = flow_doc(co2_id, "Elementary flow", fp_id, None);
        fl_bad_fpref["flowDataSet"]["flowProperties"]["flowProperty"][0]["referenceToFlowPropertyDataSet"] =
            json!({});
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_bad_fpref.as_object().unwrap(),
                &empty_fp,
                &empty_ug,
                &empty_set,
                &empty_set
            )["reason"],
            json!("flow_reference_property_ref_invalid")
        );
        let fl_base = flow_doc(co2_id, "Elementary flow", fp_id, None);
        let fp_key = identity_key(fp_id, "01.00.000");
        let ug_key = identity_key(ug_id, "01.00.000");
        let mut c_fp = BTreeSet::new();
        c_fp.insert(fp_key.clone());
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &empty_fp,
                &empty_ug,
                &c_fp,
                &empty_set
            )["reason"],
            json!("flow_property_evidence_conflict")
        );
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &empty_fp,
                &empty_ug,
                &empty_set,
                &empty_set
            )["reason"],
            json!("flow_property_document_missing")
        );
        let mut map_fp_bad = BTreeMap::new();
        map_fp_bad.insert(fp_key.clone(), json!({"flowPropertyDataSet":{}}));
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &map_fp_bad,
                &empty_ug,
                &empty_set,
                &empty_set
            )["reason"],
            json!("flow_property_unit_group_ref_invalid")
        );
        let mut map_fp = BTreeMap::new();
        map_fp.insert(fp_key.clone(), fp_doc(fp_id, ug_id));
        let mut c_ug = BTreeSet::new();
        c_ug.insert(ug_key.clone());
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &map_fp,
                &empty_ug,
                &empty_set,
                &c_ug
            )["reason"],
            json!("unit_group_evidence_conflict")
        );
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &map_fp,
                &empty_ug,
                &empty_set,
                &empty_set
            )["reason"],
            json!("unit_group_document_missing")
        );
        let mut map_ug_bad = BTreeMap::new();
        map_ug_bad.insert(ug_key.clone(), json!({"unitGroupDataSet":{}}));
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &map_fp,
                &map_ug_bad,
                &empty_set,
                &empty_set
            )["reason"],
            json!("unit_group_content_invalid")
        );
        let mut map_ug_bad_ref = BTreeMap::new();
        map_ug_bad_ref.insert(ug_key.clone(), ug_doc(ug_id, "2", "kg"));
        assert_eq!(
            resolve_flow_reference_property_unit(
                fl_base.as_object().unwrap(),
                &map_fp,
                &map_ug_bad_ref,
                &empty_set,
                &empty_set
            )["reason"],
            json!("unit_group_reference_unit_invalid")
        );

        // 5. extract_strict_canonical_envelope error arms + depth overflow.
        for (raw, expected) in [
            (
                json!({"stateCode": "bad", "flowDataSet": {}}),
                "evidence_state_code_invalid",
            ),
            (
                json!({"stateCode": 100, "state_code": 0, "flowDataSet": {}}),
                "evidence_state_code_conflict",
            ),
            (
                json!({"owner": 123, "flowDataSet": {}}),
                "evidence_owner_invalid",
            ),
            (
                json!({"owner": " padded ", "flowDataSet": {}}),
                "evidence_owner_invalid",
            ),
            (
                json!({"ownerUserId": "u1", "owner": "u2", "flowDataSet": {}}),
                "evidence_owner_conflict",
            ),
            (
                json!({"expectedSha256": "short", "flowDataSet": {}}),
                "evidence_expected_sha256_invalid",
            ),
            (
                json!({"expectedSha256": sha_a, "payload": {"expectedSha256": sha_b, "flowDataSet": {}}}),
                "evidence_expected_sha256_invalid",
            ),
            (json!({"payload": 123}), "evidence_envelope_malformed"),
            (
                json!({"contactDataSet": {}}),
                "evidence_payload_unrecognized",
            ),
            (
                json!({"payload":{"payload":{"payload":{"payload":{"flowDataSet":{}}}}}}),
                "evidence_envelope_ambiguous",
            ),
        ] {
            let env = normalize_evidence_envelope(raw.as_object().unwrap());
            assert!(
                env.ambiguous && env.invalid_reason == Some(expected),
                "expected {expected}"
            );
        }
        // Empty owner string skipped.
        assert!(
            !normalize_evidence_envelope(
                json!({"owner": "", "flowDataSet": {}}).as_object().unwrap()
            )
            .ambiguous
        );

        // 6. assert_valid_process_structure, scope entry, candidate entry, request parser error arms.
        assert!(
            assert_valid_process_structure(json!({"payload": 1}).as_object().unwrap(), "p")
                .is_err()
        );
        assert!(
            assert_valid_process_structure(json!({"processDataSet": {}}).as_object().unwrap(), "p")
                .is_err()
        );
        let mut p_no_exch = proc_doc(proc1_id, json!([]));
        p_no_exch["processDataSet"]
            .as_object_mut()
            .unwrap()
            .remove("exchanges");
        assert!(assert_valid_process_structure(p_no_exch.as_object().unwrap(), "p").is_err());
        let p_bad_exch = proc_doc(proc1_id, json!(123));
        assert!(assert_valid_process_structure(p_bad_exch.as_object().unwrap(), "p").is_err());
        let p_single_exch = proc_doc(
            proc1_id,
            json!({"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1"}),
        );
        assert!(assert_valid_process_structure(p_single_exch.as_object().unwrap(), "p").is_ok());
        let p_bad_qref = proc_doc(proc1_id, json!([{"@dataSetInternalID":"9"}]));
        assert!(assert_valid_process_structure(p_bad_qref.as_object().unwrap(), "p").is_err());

        for bad_scope_entry in [
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "ownerUserId": 1, "payload": p_single_exch}),
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "payloadSha256": 1, "payload": p_single_exch}),
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "payload": {"processDataSet":{}}}),
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "payload": {"stateCode": 0, "payload": p_single_exch}}),
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "ownerUserId": "u1", "payload": {"ownerUserId": "u2", "payload": p_single_exch}}),
            json!({"processId": proc1_id, "processVersion": "01.00.000", "stateCode": 100, "payloadSha256": sha_a, "payload": {"expectedSha256": sha_b, "payload": p_single_exch}}),
        ] {
            assert!(parse_elementary_flow_direction_scope(&json!({
                "scopeKind": "editor", "projectRef": "p", "manifestId": "m", "scanComplete": true, "entries": [bad_scope_entry]
            })).is_err());
        }
        for bad_cand in [
            json!({"processDataSet": p_single_exch["processDataSet"], "extra": 1}),
            json!({"processDataSet": {}}),
            json!({"source": "s"}),
            json!({"payload": {"processDataSet": {}}}),
            json!({"payload": {"expectedSha256": sha_a, "payload": p_single_exch}, "expectedSha256": sha_b}),
            json!({"payload": {"stateCode": 0, "payload": p_single_exch}, "stateCode": 100}),
            json!({"payload": {"ownerUserId": "u1", "payload": p_single_exch}, "ownerUserId": "u2"}),
            json!({"payload": p_single_exch, "ownerUserId": " padded "}),
            json!({"payload": p_single_exch, "intendedRoles": 1}),
            json!({"payload": p_single_exch, "reviewedDecisions": 1}),
        ] {
            assert!(parse_candidate_entry(&bad_cand, 0).is_err());
        }
        assert!(parse_candidate_entry(&json!({"payload": p_single_exch, "source": "s.json", "stateCode": 100, "ownerUserId": "u1"}), 0).is_ok());
        assert!(
            parse_elementary_flow_direction_request(
                json!({"candidates": [p_single_exch], "flowDocuments": 1})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            parse_elementary_flow_direction_request(
                json!({"candidates": [p_single_exch], "referenceDocuments": 1})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(
            parse_elementary_flow_direction_request(
                json!({"candidates": [p_single_exch], "scope": 1})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );

        // 7. evaluate_intended_role all branches.
        let prod_fl = flow_doc(prod_id, "Product flow", fp_id, None);
        let waste_fl = flow_doc(waste_id, "Waste flow", fp_id, None);
        let co2_fl = flow_doc(
            co2_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {"common:category": [
                    {"@level":"0","@catId":"1","#text":"Emissions"},
                    {"@level":"1","@catId":"1.3","#text":"Emissions to air"}
                ]}
            })),
        );
        let air_res_fl = flow_doc(
            air_res_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {"common:category": [
                    {"@level":"0","@catId":"2","#text":"Resources"},
                    {"@level":"1","@catId":"2.3","#text":"Resources from air"}
                ]}
            })),
        );
        let cls_prod = resolve_canonical_elementary_classification(prod_fl.as_object().unwrap());
        let cls_waste = resolve_canonical_elementary_classification(waste_fl.as_object().unwrap());
        let cls_co2 = resolve_canonical_elementary_classification(co2_fl.as_object().unwrap());
        let cls_air_res =
            resolve_canonical_elementary_classification(air_res_fl.as_object().unwrap());
        let amt_pos = WorkerAmount {
            status: "finite_nonzero",
            value: Some(1.0),
            attributed_value: Some(1.0),
            allocation_zero: false,
            is_negative: false,
        };
        let loc = json!({"exchangePath": "/0"});
        let ir = |r: &str| IntendedRole {
            exchange_internal_id: "1".to_string(),
            candidate_sha256: sha_a.clone(),
            source_role: r.to_string(),
            source_evidence_ref: "E".to_string(),
        };
        let rev_ok = ReviewedDecision {
            exchange_internal_id: "1".to_string(),
            candidate_sha256: sha_a.clone(),
            flow_id: air_res_id.to_string(),
            flow_version: "01.00.000".to_string(),
            decision: "boundary_representation_confirmed".to_string(),
            rationale: "ok".to_string(),
            reviewed_by: "r".to_string(),
        };
        assert!(
            evaluate_intended_role(
                &ir("emission"),
                None,
                &cls_prod,
                Some("Output"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("purchased_product_or_service"),
                None,
                &cls_prod,
                Some("Input"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_none()
        );
        assert!(
            evaluate_intended_role(
                &ir("purchased_product_or_service"),
                None,
                &cls_prod,
                Some("Output"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("co_product_or_reference_output"),
                None,
                &cls_prod,
                Some("Output"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_none()
        );
        assert!(
            evaluate_intended_role(
                &ir("co_product_or_reference_output"),
                None,
                &cls_prod,
                Some("Input"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("waste_output"),
                None,
                &cls_waste,
                Some("Output"),
                &amt_pos,
                waste_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_none()
        );
        assert!(
            evaluate_intended_role(
                &ir("waste_output"),
                None,
                &cls_waste,
                Some("Input"),
                &amt_pos,
                waste_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("waste_input"),
                None,
                &cls_waste,
                Some("Input"),
                &amt_pos,
                waste_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_none()
        );
        assert!(
            evaluate_intended_role(
                &ir("waste_input"),
                None,
                &cls_prod,
                Some("Input"),
                &amt_pos,
                prod_id,
                "01.00.000",
                "/0",
                &loc
            )
            .0
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("co2_capture_uptake"),
                Some(&rev_ok),
                &cls_air_res,
                Some("Input"),
                &amt_pos,
                air_res_id,
                "01.00.000",
                "/0",
                &loc
            ) == (None, None)
        );
        assert!(
            evaluate_intended_role(
                &ir("co2_capture_uptake"),
                None,
                &cls_air_res,
                Some("Output"),
                &amt_pos,
                air_res_id,
                "01.00.000",
                "/0",
                &loc
            ) == (None, None)
        );
        assert!(
            evaluate_intended_role(
                &ir("co2_capture_uptake"),
                None,
                &cls_air_res,
                Some("Input"),
                &amt_pos,
                air_res_id,
                "01.00.000",
                "/0",
                &loc
            )
            .1
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("co2_capture_uptake"),
                None,
                &cls_co2,
                Some("Output"),
                &amt_pos,
                co2_id,
                "01.00.000",
                "/0",
                &loc
            )
            .1
            .is_some()
        );
        assert!(
            evaluate_intended_role(
                &ir("unknown_role"),
                None,
                &cls_co2,
                Some("Output"),
                &amt_pos,
                co2_id,
                "01.00.000",
                "/0",
                &loc
            )
            .1
            .is_some()
        );

        // 8. verify_freshness remaining reasons.
        let cur_rep = json!({
            "schemaVersion": ELEMENTARY_FLOW_DIRECTION_SCHEMA,
            "ruleVersion": ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
            "workerContractVersion": WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
            "scopeIdentity": {"scopeKind":"public_release","projectRef":"p","actorUserId":null,"manifestId":"m"},
            "inputHashes": {
                "candidates": [], "flowDocuments": [], "referenceDocuments": [],
                "scopeManifestSha256": sha_a, "scopeDeclaredManifestSha256": null, "scopeExpectedBaselineSha256": null,
                "backgroundDeclaredPayloadHashes": [], "scopeScanComplete": true, "scopeIncompletenessReasons": [],
                "integrityFailures": ["x"], "reportInputDigest": sha_a
            }
        });
        let prior_diff = json!({
            "schemaVersion": "old",
            "ruleVersion": ELEMENTARY_FLOW_DIRECTION_RULE_VERSION,
            "workerContractVersion": WORKER_BIOSPHERE_DIRECTION_CONTRACT_VERSION,
            "scopeIdentity": {"scopeKind":"public_release","projectRef":"p","actorUserId":null,"manifestId":"m"},
            "inputHashes": {
                "candidates": [], "flowDocuments": [1], "referenceDocuments": [],
                "scopeManifestSha256": sha_a, "scopeDeclaredManifestSha256": null, "scopeExpectedBaselineSha256": null,
                "backgroundDeclaredPayloadHashes": [], "scopeScanComplete": true, "scopeIncompletenessReasons": [],
                "integrityFailures": [], "reportInputDigest": sha_a
            }
        });
        let fr1 = verify_freshness(prior_diff.as_object().unwrap(), &cur_rep);
        assert!(
            fr1["staleReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("schema_version_mismatch"))
        );
        assert!(
            fr1["staleReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("reference_evidence_stale"))
        );
        assert!(
            fr1["staleReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("current_integrity_assertion_failed"))
        );
        let mut cur_clean = cur_rep.clone();
        cur_clean["inputHashes"]["integrityFailures"] = json!([]);
        let mut prior_digest_only = cur_clean.clone();
        prior_digest_only["inputHashes"]["reportInputDigest"] = json!(sha_b);
        let fr2 = verify_freshness(prior_digest_only.as_object().unwrap(), &cur_clean);
        assert_eq!(fr2["staleReasons"], json!(["report_input_digest_mismatch"]));

        // 9. analyze_elementary_flow_directions remaining branches:
        //    - scope_identity_incomplete, editor_actor_identity_missing, scanComplete=false w/ empty reasons,
        //      scanComplete=true w/ non-empty reasons, out_of_scope_flow_reference, out_of_scope_reference,
        //      reference_evidence_identity_invalid (missing & bad), reference_evidence_conflict (fp & ug + identical dup),
        //      flow_evidence_identity_missing (missing & bad), flow_evidence_conflict (+ dup + exchange referencing it),
        //      Waste flow type, exchange missing flow ref, reviewed_decision_flow_mismatch, excluded_allocation_zero,
        //      candidate out-of-scope, intended_role_hash_stale, duplicate_intended_role_binding,
        //      reviewed_decision_hash_stale, duplicate_reviewed_decision, duplicate_exchange_internal_id (cand + bg),
        //      candidate_exact_payloads skip, mixed_flow_type_across_revisions, same_process & cross_candidate & background_internal axis conflicts!
        let ug = ug_doc(ug_id, "1", "kg");
        let ug_alt = ug_doc(ug_id, "1", "g");
        let fp = fp_doc(fp_id, ug_id);
        let mut fp_alt = fp_doc(fp_id, ug_id);
        fp_alt["flowPropertyDataSet"]["extra"] = json!(1);
        let mut co2_conflict = co2_fl.clone();
        co2_conflict["flowDataSet"]["extra"] = json!(1);
        let mut mixed_v2 = flow_doc(
            prod_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {"common:category": [
                    {"@level":"0","@catId":"1"},{"@level":"1","@catId":"1.3"}
                ]}
            })),
        );
        mixed_v2["flowDataSet"]["administrativeInformation"]["publicationAndOwnership"]["common:dataSetVersion"] =
            json!("02.00.000");
        let res_fl = flow_doc(
            res_id,
            "Elementary flow",
            fp_id,
            Some(json!({
                "common:elementaryFlowCategorization": {"common:category": [
                    {"@level":"0","@catId":"2"},{"@level":"1","@catId":"2.1"}
                ]}
            })),
        );

        // 9a. Candidate with duplicate IDs, stale/duplicate bindings, flow mismatch, allocation-zero, missing flow ref,
        //     mixed flow revisions, same-process axis conflict, and out-of-scope metadata!
        let p_mega = proc_doc(
            proc1_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":waste_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"2","exchangeDirection":"Output","meanAmount":"2","allocations":{"allocation":[{"@internalReferenceToCoProduct":"1","@allocatedFraction":"100"}]},"referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":res_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"3","exchangeDirection":"Output","meanAmount":"2","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":res_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"4","exchangeDirection":"Input","meanAmount":"2","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":res_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"5","exchangeDirection":"Output","meanAmount":"2","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":co2_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"6","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"02.00.000"}},
                {"@dataSetInternalID":"7","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{}},
                {"@dataSetInternalID":"8","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":air_res_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"8","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":air_res_id,"@version":"01.00.000"}}
            ]),
        );
        let p_mega_sha = sha256_json(&p_mega);
        let p_c2 = proc_doc(
            proc2_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Input","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":air_res_id,"@version":"01.00.000"}}
            ]),
        );
        let p_bg_dup = proc_doc(
            proc3_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":res_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Input","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":res_id,"@version":"01.00.000"}}
            ]),
        );
        let rep_mega = run_elementary_flow_direction_operation(json!({
            "candidates": [
                {
                    "payload": p_mega,
                    "stateCode": 0,
                    "ownerUserId": "foreign",
                    "intendedRoles": [
                        {"exchangeInternalId":"3","candidateSha256":sha_a,"sourceRole":"emission","sourceEvidenceRef":"S"},
                        {"exchangeInternalId":"3","candidateSha256":p_mega_sha,"sourceRole":"emission","sourceEvidenceRef":"S1"},
                        {"exchangeInternalId":"3","candidateSha256":p_mega_sha,"sourceRole":"resource_withdrawal","sourceEvidenceRef":"S2"},
                        {"exchangeInternalId":"4","candidateSha256":p_mega_sha,"sourceRole":"unknown_role","sourceEvidenceRef":"S3"}
                    ],
                    "reviewedDecisions": [
                        {"exchangeInternalId":"4","candidateSha256":sha_a,"flowId":res_id,"flowVersion":"01.00.000","decision":"d","rationale":"r","reviewedBy":"b"},
                        {"exchangeInternalId":"4","candidateSha256":p_mega_sha,"flowId":co2_id,"flowVersion":"01.00.000","decision":"d1","rationale":"r","reviewedBy":"b"},
                        {"exchangeInternalId":"3","candidateSha256":p_mega_sha,"flowId":res_id,"flowVersion":"01.00.000","decision":"d1","rationale":"r","reviewedBy":"b"},
                        {"exchangeInternalId":"3","candidateSha256":p_mega_sha,"flowId":res_id,"flowVersion":"01.00.000","decision":"d2","rationale":"r","reviewedBy":"b"}
                    ]
                },
                {"payload": p_c2}
            ],
            "flowDocuments": [
                {"payload": prod_fl, "stateCode": 0, "ownerUserId": "foreign"},
                prod_fl,
                waste_fl,
                co2_fl,
                co2_fl,
                co2_conflict,
                res_fl,
                air_res_fl,
                mixed_v2,
                {"flowDataSet": {}},
                flow_doc("bad-uuid", "Elementary flow", fp_id, None)
            ],
            "referenceDocuments": [
                {"payload": fp, "stateCode": 0, "ownerUserId": "foreign"},
                fp,
                fp,
                fp_alt,
                ug,
                ug,
                ug_alt,
                {"flowPropertyDataSet": {}},
                fp_doc("bad-uuid", ug_id)
            ],
            "scope": {
                "scopeKind": "editor",
                "projectRef": "",
                "manifestId": "",
                "scanComplete": true,
                "incompletenessReasons": ["declared_gap"],
                "entries": [
                    {"processId": proc2_id, "processVersion": "01.00.000", "stateCode": 100, "payload": p_c2},
                    {"processId": proc3_id, "processVersion": "01.00.000", "stateCode": 100, "payload": p_bg_dup}
                ]
            }
        }).as_object().unwrap()).unwrap();
        assert_eq!(rep_mega["status"], json!("blocked"));

        // 9b. Pure background_internal conflict (0 candidate defects -> blocked_background_conflict) + scanComplete=false w/ empty reasons!
        let p_clean_cand = proc_doc(
            proc1_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}}
            ]),
        );
        let p_bg_a = proc_doc(
            proc2_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":co2_id,"@version":"01.00.000"}}
            ]),
        );
        let p_bg_b = proc_doc(
            proc3_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Input","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":co2_id,"@version":"01.00.000"}}
            ]),
        );
        let rep_bg_conf = run_elementary_flow_direction_operation(json!({
            "candidates": [p_clean_cand],
            "flowDocuments": [prod_fl, co2_fl],
            "referenceDocuments": [fp, ug],
            "scope": {
                "scopeKind": "public_release",
                "projectRef": "p",
                "manifestId": "m",
                "scanComplete": false,
                "entries": [
                    {"processId": proc2_id, "processVersion": "01.00.000", "stateCode": 100, "payload": p_bg_a},
                    {"processId": proc3_id, "processVersion": "01.00.000", "stateCode": 100, "payload": p_bg_b}
                ]
            }
        }).as_object().unwrap()).unwrap();
        assert_eq!(
            rep_bg_conf["calculationReadiness"],
            json!("blocked_background_conflict")
        );
        let mut cr_partial = CommandResult::new("dataset process check-elementary-directions");
        cr_partial.data = run_elementary_flow_direction_operation(
            json!({
                "candidates": [p_clean_cand],
                "flowDocuments": [prod_fl],
                "referenceDocuments": [fp, ug]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        apply_elementary_direction_check_result(&mut cr_partial);
        assert_eq!(cr_partial.status, "partial");

        // 9c. Candidate admissible -> blocked_unresolved_semantics via mixed_flow_type_across_revisions,
        //     and admissible -> blocked_candidate_defect via cross_candidate axis conflict!
        let p_mix_only = proc_doc(
            proc1_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"02.00.000"}}
            ]),
        );
        let p_mix_sha = sha256_json(&p_mix_only);
        let rep_mix = run_elementary_flow_direction_operation(json!({
            "candidates": [{
                "payload": p_mix_only,
                "intendedRoles": [{"exchangeInternalId":"1","candidateSha256":p_mix_sha,"sourceRole":"emission","sourceEvidenceRef":"S"}]
            }],
            "flowDocuments": [prod_fl, mixed_v2],
            "referenceDocuments": [fp, ug],
            "scope": {"scopeKind":"public_release","projectRef":"p","manifestId":"m","scanComplete":true,"entries":[]}
        }).as_object().unwrap()).unwrap();
        assert_eq!(
            rep_mix["candidates"][0]["admissionStatus"],
            json!("blocked_unresolved_semantics")
        );

        let p_x1 = proc_doc(
            proc1_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":co2_id,"@version":"01.00.000"}}
            ]),
        );
        let p_x1_sha = sha256_json(&p_x1);
        let p_x2 = proc_doc(
            proc2_id,
            json!([
                {"@dataSetInternalID":"0","exchangeDirection":"Output","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":prod_id,"@version":"01.00.000"}},
                {"@dataSetInternalID":"1","exchangeDirection":"Input","meanAmount":"1","referenceToFlowDataSet":{"@type":"flow data set","@refObjectId":co2_id,"@version":"01.00.000"}}
            ]),
        );
        let rep_cross = run_elementary_flow_direction_operation(json!({
            "candidates": [
                {"payload": p_x1, "intendedRoles": [{"exchangeInternalId":"1","candidateSha256":p_x1_sha,"sourceRole":"emission","sourceEvidenceRef":"S"}]},
                {"payload": p_x2}
            ],
            "flowDocuments": [prod_fl, co2_fl],
            "referenceDocuments": [fp, ug],
            "scope": {"scopeKind":"public_release","projectRef":"p","manifestId":"m","scanComplete":true,"entries":[]}
        }).as_object().unwrap()).unwrap();
        assert_eq!(
            rep_cross["candidates"][0]["admissionStatus"],
            json!("blocked_candidate_defect")
        );
        // Candidate missing UUID hits false branch of `if let (Some(id), Some(ver))` in analyze.
        let mut p_no_id = p_clean_cand.clone();
        p_no_id["processDataSet"]["processInformation"]["dataSetInformation"]
            .as_object_mut()
            .unwrap()
            .remove("common:UUID");
        let rep_no_id = run_validate_elementary_directions(
            &p_no_id,
            vec![prod_fl.clone()],
            vec![fp.clone(), ug.clone()],
            None,
            None,
        );
        assert_eq!(rep_no_id["status"], json!("blocked"));
        assert!(
            rep_no_id["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "process_structure_malformed")
        );

        // Regression coverage for Codex P1 #1, #3, #4:
        // - Empty mantissa scientific notation ("e1") rejected cleanly without panic.
        assert_eq!(
            flow_property_factor(Some(&json!("e1"))),
            FactorKind::Invalid
        );
        assert!(!is_strict_numeric("e1"));
        // - Malformed structures: empty processDataSet, non-object exchanges, scalar exchange, null exchange entry, missing ref exchange, ambiguous candidate envelope.
        let empty_proc = json!({"processDataSet": {}});
        assert_eq!(
            inspect_process_payload(empty_proc.as_object().unwrap()).structure_reason,
            Some("process_inventory_empty_or_unreferenced")
        );
        assert_eq!(
            inspect_process_payload(
                json!({"processDataSet":{"exchanges": 1}})
                    .as_object()
                    .unwrap()
            )
            .structure_reason,
            Some("process_exchanges_malformed")
        );
        assert_eq!(
            inspect_process_payload(
                json!({"processDataSet":{"exchanges":{"exchange": 1}}})
                    .as_object()
                    .unwrap()
            )
            .structure_reason,
            Some("process_exchanges_malformed")
        );
        assert_eq!(
            inspect_process_payload(
                json!({"processDataSet":{"exchanges":{}}})
                    .as_object()
                    .unwrap()
            )
            .structure_reason,
            Some("process_inventory_empty_or_unreferenced")
        );
        assert_eq!(
            inspect_process_payload(
                proc_doc(proc1_id, json!([{"@dataSetInternalID":"9"}]))
                    .as_object()
                    .unwrap()
            )
            .structure_reason,
            Some("process_inventory_empty_or_unreferenced")
        );
        let p_null_exch = proc_doc(proc1_id, json!([Value::Null]));
        let rep_null_exch =
            run_validate_elementary_directions(&p_null_exch, vec![], vec![], None, None);
        assert!(
            rep_null_exch["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "exchange_entry_malformed")
        );
        let rep_ambig_cand = run_validate_elementary_directions(
            &json!({"processDataSet":{}, "payload": {}}),
            vec![],
            vec![],
            None,
            None,
        );
        assert!(
            rep_ambig_cand["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "process_structure_malformed")
        );

        // - Decoded candidate metadata (state_code=0, stale expectedSha256) & outer vs decoded conflicts!
        let pub_scope = Some(ScopeInput {
            scope_kind: "public_release".to_string(),
            project_ref: "p".to_string(),
            actor_user_id: None,
            manifest_id: "m".to_string(),
            manifest_sha256: None,
            expected_baseline_sha256: None,
            scan_complete: true,
            incompleteness_reasons: Vec::new(),
            entries: Vec::new(),
        });
        let mut p_draft = p_clean_cand.clone();
        p_draft["state_code"] = json!(0);
        let rep_draft = run_validate_elementary_directions(
            &p_draft,
            vec![prod_fl.clone()],
            vec![fp.clone(), ug.clone()],
            pub_scope.clone(),
            None,
        );
        assert!(
            rep_draft["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "public_scope_contains_non_published")
        );
        let mut p_stale_sha = p_clean_cand.clone();
        p_stale_sha["expectedSha256"] = json!(sha_a);
        let rep_stale_sha = run_validate_elementary_directions(
            &p_stale_sha,
            vec![prod_fl.clone()],
            vec![fp.clone(), ug.clone()],
            pub_scope.clone(),
            None,
        );
        assert!(
            rep_stale_sha["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "candidate_hash_stale")
        );
        // Outer vs decoded candidate conflicts (state, owner, sha).
        let mk_conflict_input = |outer_sc: Option<i64>,
                                 outer_owner: Option<&str>,
                                 outer_sha: Option<&str>,
                                 payload: Value| DirectionInput {
            candidates: vec![CandidateInput {
                payload,
                source: None,
                expected_sha256: outer_sha.map(ToString::to_string),
                state_code: outer_sc,
                owner_user_id: outer_owner.map(ToString::to_string),
                intended_roles: Vec::new(),
                reviewed_decisions: Vec::new(),
            }],
            flow_documents: vec![prod_fl.clone()],
            reference_documents: vec![fp.clone(), ug.clone()],
            scope: pub_scope.clone(),
            expected_rule_version: None,
            expected_worker_contract_version: None,
            prior_report: None,
        };
        let mut p_inner_owner = p_clean_cand.clone();
        p_inner_owner["ownerUserId"] = json!("u2");
        assert!(
            analyze_elementary_flow_directions(&mk_conflict_input(Some(100), None, None, p_draft))
                ["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "evidence_state_code_conflict")
        );
        assert!(
            analyze_elementary_flow_directions(&mk_conflict_input(
                None,
                Some("u1"),
                None,
                p_inner_owner
            ))["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "evidence_owner_conflict")
        );
        assert!(
            analyze_elementary_flow_directions(&mk_conflict_input(
                None,
                None,
                Some(&sha_b),
                p_stale_sha
            ))["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "evidence_expected_sha256_invalid")
        );
    }
}
