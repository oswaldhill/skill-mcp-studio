use serde_json::Value;

use crate::dashboard_states::classify_flags;

pub const REQUIRED_RECORD_FIELDS: [&str; 15] = [
    "name",
    "installed",
    "install_evidence",
    "skills_compliant",
    "mcp_configured",
    "configured_url",
    "mcp_initialize_ok",
    "mcp_tools_list_ok",
    "capabilities",
    "legacy_channels",
    "skill_states",
    "skills_enabled_count",
    "skills_total",
    "skill_link_form",
    "native_disabled_skills",
];

pub fn required_record_fields() -> &'static [&'static str] {
    &REQUIRED_RECORD_FIELDS
}

pub fn verify_snapshot(snapshot: &Value) -> Vec<String> {
    let mut violations = Vec::new();
    let Some(root) = snapshot.as_object() else {
        return vec!["snapshot is not a mapping".to_string()];
    };
    if root.get("schema_version").and_then(Value::as_u64) != Some(1) {
        violations.push(format!(
            "schema_version {:?} != 1",
            root.get("schema_version")
        ));
    }
    if !root.get("profiles").is_some_and(Value::is_array) {
        violations.push("missing 'profiles' list".to_string());
    }
    let Some(results) = root.get("results").and_then(Value::as_array) else {
        violations.push("missing 'results' list".to_string());
        return violations;
    };

    for (index, result) in results.iter().enumerate() {
        let Some(object) = result.as_object() else {
            violations.push(format!("results[{index}]: not a mapping"));
            continue;
        };
        let profile = object
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let where_result = format!("results[{index}] (profile={profile:?})");
        let records = object
            .get("records")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let unmanaged = object
            .get("unmanaged")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if object.get("records").is_some_and(|value| !value.is_array()) {
            violations.push(format!("{where_result}: 'records' is not a list"));
        }
        if object
            .get("unmanaged")
            .is_some_and(|value| !value.is_array())
        {
            violations.push(format!("{where_result}: 'unmanaged' is not a list"));
        }

        let expected_ok = result_ok_json(records, unmanaged);
        let actual_ok = object.get("ok").and_then(Value::as_bool);
        if actual_ok != Some(expected_ok) {
            violations.push(format!(
                "{where_result}: ok={actual_ok:?} but result_ok={expected_ok:?}"
            ));
        }

        for (record_index, record) in records.iter().enumerate() {
            let Some(record_object) = record.as_object() else {
                violations.push(format!(
                    "{where_result}.records[{record_index}]: not a mapping"
                ));
                continue;
            };
            let name = record_object
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let where_record = format!("{where_result}.records[{record_index}] (name={name:?})");
            for field in REQUIRED_RECORD_FIELDS {
                if !record_object.contains_key(field) {
                    violations.push(format!("{where_record}: missing contract field {field:?}"));
                }
            }
            match record_object.get("state").and_then(Value::as_str) {
                None => violations.push(format!("{where_record}: missing 'state' annotation")),
                Some(actual) => {
                    let expected = classify_json_record(record_object);
                    if actual != expected {
                        violations.push(format!(
                            "{where_record}: state={actual:?} but classify={expected:?}"
                        ));
                    }
                }
            }
        }
    }
    violations
}

pub fn verify_snapshot_json(text: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => verify_snapshot(&value),
        Err(error) => vec![format!("invalid JSON: {error}")],
    }
}

fn result_ok_json(records: &[Value], unmanaged: &[Value]) -> bool {
    for record in records {
        let Some(object) = record.as_object() else {
            continue;
        };
        let installed = object
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !installed {
            continue;
        }
        let skills_compliant = object
            .get("skills_compliant")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mcp_configured = object
            .get("mcp_configured")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let legacy = object
            .get("legacy_channels")
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty());
        if !skills_compliant || !mcp_configured || legacy {
            return false;
        }
    }
    unmanaged.is_empty()
}

fn classify_json_record(object: &serde_json::Map<String, Value>) -> &'static str {
    let installed = object
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let skills_compliant = object
        .get("skills_compliant")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mcp_configured = object
        .get("mcp_configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let legacy_channels: Vec<String> = object
        .get("legacy_channels")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    classify_flags(
        installed,
        skills_compliant,
        mcp_configured,
        &legacy_channels,
    )
}
