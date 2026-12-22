use std::collections::BTreeSet;

use serde_json::Value;
use sms_engine::cli::args::{all_flag_names, registered_flag_count};

#[test]
fn legacy_cli_flag_surface_is_complete() {
    let parity: Value =
        serde_json::from_str(include_str!("../../../parity/cli_flags.json")).unwrap();
    let old: BTreeSet<&str> = parity["flags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|flag| flag["name"].as_str().unwrap())
        .collect();
    let current: BTreeSet<&str> = all_flag_names().into_iter().collect();
    assert_eq!(old.len(), 230);
    assert_eq!(registered_flag_count(), 235);
    assert!(old.is_subset(&current));
    let extras: BTreeSet<_> = current.difference(&old).copied().collect();
    assert_eq!(
        extras,
        BTreeSet::from([
            "--cleanup-filter",
            "--cleanup-skills",
            "--skill-cleanup-apply",
            "--skill-cleanup-preview",
            "--skill-cleanup-snooze",
        ])
    );
}

#[test]
fn legacy_and_cleanup_flag_surface_has_no_abbreviations() {
    let parsed = sms_engine::cli::run_args(&["--mana".to_string()]);
    assert_eq!(parsed.code, 2);
    assert!(!parsed.stderr.is_empty());
}
