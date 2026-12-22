use std::collections::BTreeSet;

use serde_json::Value;
use sms_contracts::{AuthEntryStatus, AuthSecretStatus, CredentialMetadata};
use sms_engine::cli::args::{all_flag_names, dest_for_flag, registered_flag_count};
use sms_engine::cli::behavior::{dispatch_group, parser_priority_names, DispatchGroup};
use sms_engine::cli::parse_args;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn cli_flags_and_behavior_manifests_are_consistent() {
    let fl: Value = serde_json::from_str(include_str!("../../../parity/cli_flags.json")).unwrap();
    let behavior: Value =
        serde_json::from_str(include_str!("../../../parity/cli_behavior.json")).unwrap();
    let old_flags: BTreeSet<&str> = fl["flags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|flag| flag["name"].as_str().unwrap())
        .collect();
    let registered: BTreeSet<&str> = all_flag_names().into_iter().collect();
    assert_eq!(old_flags.len(), 230);
    assert_eq!(registered_flag_count(), 235);
    assert!(old_flags.is_subset(&registered));
    assert_eq!(fl["constraints"].as_array().unwrap().len(), 10);
    assert_eq!(behavior["action_constraints"].as_array().unwrap().len(), 10);
    let declared_priority: Vec<String> = behavior["dispatch_priority"]["legacy_pre_format_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(parser_priority_names(), declared_priority);
    for flag in [
        "--skill-cleanup-preview",
        "--skill-cleanup-apply",
        "--cleanup-skills",
    ] {
        assert!(dest_for_flag(flag).is_some());
    }
}

#[test]
fn every_legacy_flag_has_a_failing_missing_or_invalid_sample() {
    let parity: Value =
        serde_json::from_str(include_str!("../../../parity/cli_flags.json")).unwrap();
    for flag in parity["flags"].as_array().unwrap() {
        let name = flag["name"].as_str().unwrap();
        if flag["action"].as_str() != Some("store_true") {
            let min_args = flag["min_args"].as_u64().unwrap_or(1);
            if min_args > 0 {
                assert!(
                    parse_args(&strings(&[name])).is_err(),
                    "{name} should fail without a value"
                );
            } else {
                assert!(
                    parse_args(&strings(&[name])).is_ok(),
                    "{name} accepts zero values"
                );
            }
        }
        if flag["choices"].as_array().is_some() {
            assert!(
                parse_args(&strings(&[name, "__invalid_choice__"])).is_err(),
                "{name} should reject an invalid choice"
            );
        }
        if flag["value_type"].as_str() == Some("int") {
            assert!(
                parse_args(&strings(&[name, "not-an-int"])).is_err(),
                "{name} should reject a non-integer"
            );
        }
    }
}

#[test]
fn cleanup_actions_route_before_generic_snapshot() {
    for argv in [
        strings(&["--skill-cleanup-preview", "--format", "json"]),
        strings(&["--skill-cleanup-apply", "--format", "json"]),
        strings(&["--skill-cleanup-snooze", "dismiss", "--format", "json"]),
    ] {
        let parsed = parse_args(&argv).unwrap();
        assert_ne!(
            dispatch_group(&parsed),
            DispatchGroup::GenericFormatSnapshot
        );
    }
}

#[test]
fn credential_metadata_only() {
    let auth = AuthSecretStatus {
        entries: vec![AuthEntryStatus {
            available: true,
            configured: true,
            endpoint_key: "demo".to_string(),
            entry_exists: Some(true),
            error: None,
            mode: "keychain".to_string(),
            source: "system keychain".to_string(),
        }],
    };
    let auth_value = serde_json::to_value(&auth).unwrap();
    let entry = &auth_value["entries"][0];
    let keys: BTreeSet<&str> = entry
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let expected: BTreeSet<&str> = [
        "available",
        "configured",
        "endpoint_key",
        "entry_exists",
        "error",
        "mode",
        "source",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);

    let metadata = CredentialMetadata {
        backend: "file".to_string(),
        configured: true,
        exists: true,
        permissions_ok: Some(true),
        resolution_state: "present".to_string(),
        source: "data/github_token".to_string(),
        updated_at: None,
    };
    let serialized = serde_json::to_string(&metadata).unwrap();
    let lower = serialized.to_ascii_lowercase();
    for forbidden in ["api_key", "secret_value", "last4", "token_value"] {
        assert!(!lower.contains(forbidden), "{forbidden} leaked in {lower}");
    }
}
