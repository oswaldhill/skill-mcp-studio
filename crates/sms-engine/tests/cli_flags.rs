use std::collections::BTreeSet;

use serde_json::Value;
use sms_engine::cli::args::{
    all_flag_names, dest_for_flag, help_text, parse_args, parse_args_raw, registered_flag_count,
};
use sms_engine::cli::output::{
    parse_requested_format, validate_format, FormatFamily, OutputFormat,
};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn all_old_and_new_flags_are_registered() {
    let parity: Value =
        serde_json::from_str(include_str!("../../../parity/cli_flags.json")).unwrap();
    let old: BTreeSet<&str> = parity["flags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|flag| flag["name"].as_str().unwrap())
        .collect();
    let all: BTreeSet<&str> = all_flag_names().into_iter().collect();
    assert_eq!(old.len(), 230);
    assert_eq!(registered_flag_count(), 235);
    assert!(old.is_subset(&all));
    for cleanup in [
        "--skill-cleanup-preview",
        "--skill-cleanup-apply",
        "--cleanup-skills",
        "--cleanup-filter",
        "--skill-cleanup-snooze",
    ] {
        assert!(all.contains(cleanup), "missing {cleanup}");
    }
    assert_eq!(dest_for_flag("--keep"), Some("keep"));
    assert_eq!(
        dest_for_flag("--skill-cleanup-preview"),
        Some("skill_cleanup_preview")
    );
}

#[test]
fn every_registered_flag_has_a_parseable_sample() {
    let parity: Value =
        serde_json::from_str(include_str!("../../../parity/cli_flags.json")).unwrap();
    for flag in parity["flags"].as_array().unwrap() {
        let name = flag["name"].as_str().unwrap();
        let action = flag["action"].as_str().unwrap();
        let mut argv = vec![name.to_string()];
        if action != "store_true" {
            let mut count = flag["min_args"].as_u64().unwrap_or(1).max(1) as usize;
            if count == 0 {
                count = 1;
            }
            let sample = if flag["value_type"].as_str() == Some("int") {
                "1".to_string()
            } else if let Some(choices) = flag["choices"].as_array() {
                choices[0].as_str().unwrap().to_string()
            } else {
                "value".to_string()
            };
            for _ in 0..count {
                argv.push(sample.clone());
            }
        }
        let parsed = parse_args_raw(&argv).unwrap_or_else(|error| {
            panic!("{name} sample failed: {error}");
        });
        assert!(parsed.get(dest_for_flag(name).unwrap()).is_some(), "{name}");
    }
}

#[test]
fn multi_value_and_repeat_flags_keep_exact_arity() {
    let parsed = parse_args_raw(&strings(&[
        "--endpoint-arg",
        "one",
        "--endpoint-arg",
        "two",
        "--ai-turn-extra",
        "tools",
        "[]",
        "--set-tool-path",
        "codex",
        "commands",
        "codex",
        "--shared-rules-toggle",
        "codex",
        "on",
        "--shared-rules-apply",
    ]))
    .unwrap();
    assert_eq!(
        parsed.get_many("endpoint_arg").unwrap(),
        &["one".to_string(), "two".to_string()]
    );
    assert_eq!(
        parsed.get_many("ai_turn_extra").unwrap(),
        &["tools".to_string(), "[]".to_string()]
    );
    assert_eq!(parsed.get_many("set_tool_path").unwrap().len(), 3);
    assert_eq!(parsed.get_many("shared_rules_toggle").unwrap().len(), 2);
    assert_eq!(
        parsed.get_many("shared_rules_apply").unwrap(),
        &[] as &[String]
    );

    assert!(parse_args_raw(&strings(&["--ai-turn-extra", "only-one"])).is_err());
    assert!(parse_args_raw(&strings(&["--set-tool-path", "a", "b"])).is_err());
    assert!(parse_args_raw(&strings(&["--reset-tool-path"])).is_err());
    assert!(parse_args_raw(&strings(&["--set-market-source"])).is_err());
}

#[test]
fn defaults_match_v1_contract() {
    let parsed = parse_args(&strings(&["--management", "--format", "json"])).unwrap();
    assert_eq!(parsed.get_i64("keep"), Some(1));
    assert_eq!(parsed.get_i64("rules_index"), Some(0));
    assert_eq!(parsed.get_string("cleanup_filter"), Some("14"));
    assert!(!parsed.is_explicit("keep"));
    assert!(!parsed.dry_run());
}

#[test]
fn keep_default_is_one() {
    let parsed = parse_args(&strings(&["--management"])).unwrap();
    assert_eq!(parsed.get_i64("keep"), Some(1));
    let explicit = parse_args(&strings(&["--management", "--keep", "30"])).unwrap();
    assert_eq!(explicit.get_i64("keep"), Some(30));
    assert!(explicit.is_explicit("keep"));
}

#[test]
fn unknown_abbreviations_and_missing_values_fail() {
    for argv in [
        strings(&["--definitely-unknown"]),
        strings(&["--dry"]),
        strings(&["--keep"]),
        strings(&["--format", "yaml"]),
        strings(&["--keep", "abc"]),
    ] {
        let error = parse_args(&argv).unwrap_err();
        assert_eq!(error.exit_code(), 2);
    }
}

#[test]
fn constraints_reject_conflicts_and_accept_valid_combinations() {
    let invalid = [
        strings(&["--enable-skill", "a", "--disable-skill", "b"]),
        strings(&["--all-profiles", "--profile", "x"]),
        strings(&["--market-install", "a", "--market-upgrade", "b"]),
        strings(&[
            "--add-endpoint",
            "x",
            "--endpoint-auth-token",
            "v",
            "--endpoint-auth-mode",
            "env",
        ]),
        strings(&["--set-auth-secret", "x"]),
        strings(&[
            "--set-auth-secret",
            "x",
            "--endpoint-auth-token",
            "v",
            "--endpoint-auth-mode",
            "token",
        ]),
        strings(&["--write-rules", "codex"]),
        strings(&[
            "--write-rules",
            "codex",
            "--rules-file",
            "a",
            "--rules-content",
            "b",
        ]),
        strings(&["--cleanup-skills", "a"]),
        strings(&["--cleanup-filter", "7"]),
        strings(&["--skill-cleanup-preview", "--skill-cleanup-apply"]),
        strings(&["--usage-since", "7", "--skill-cleanup-preview"]),
        strings(&["--skill-cleanup-snooze", "other"]),
    ];
    for argv in invalid {
        assert!(parse_args(&argv).is_err(), "expected failure: {argv:?}");
    }

    assert!(parse_args(&strings(&[
        "--add-endpoint",
        "x",
        "--endpoint-auth-token",
        "v",
        "--endpoint-auth-mode",
        "token",
    ]))
    .is_ok());
    assert!(parse_args(&strings(&[
        "--set-auth-secret",
        "x",
        "--endpoint-auth-token",
        "v",
        "--endpoint-auth-mode",
        "keychain",
    ]))
    .is_ok());
    assert!(parse_args(&strings(&[
        "--write-rules",
        "codex",
        "--rules-content",
        "hello",
    ]))
    .is_ok());
    assert!(parse_args(&strings(&[
        "--skill-cleanup-apply",
        "--cleanup-skills",
        "a,b",
        "--cleanup-filter",
        "30",
    ]))
    .is_ok());
}

#[test]
fn help_text_lists_every_flag() {
    let help = help_text();
    for name in all_flag_names() {
        assert!(help.contains(name), "help is missing {name}");
    }
    assert!(help.contains("--skill-cleanup-preview"));
}

#[test]
fn explicit_format_validation_matches_family_matrix() {
    let parsed = parse_args(&strings(&["--management", "--format", "csv"])).unwrap();
    assert_eq!(parse_requested_format(&parsed).unwrap(), OutputFormat::Csv);
    assert!(validate_format(FormatFamily::Report, OutputFormat::Csv).is_ok());
    assert!(validate_format(FormatFamily::ActionWrite, OutputFormat::Csv).is_err());
    let parsed = parse_args(&strings(&["--skill-cleanup-preview", "--format", "md"])).unwrap();
    assert!(validate_format(
        FormatFamily::Cleanup,
        parse_requested_format(&parsed).unwrap()
    )
    .is_err());
}
