use sms_contracts::ErrorCode;
use sms_engine::cli::output::{
    parse_requested_format, validate_format, FormatFamily, OutputFormat, ReportTable,
};
use sms_engine::cli::{dispatch_group, parse_args, DispatchGroup};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn report_family_supports_all_four_rendered_formats() {
    let table = ReportTable::new(
        ["name", "detail"],
        [vec!["a,b".to_string(), "line|one".to_string()]],
    );
    let json = table.render(OutputFormat::Json).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed[0]["name"], "a,b");

    let csv = table.render(OutputFormat::Csv).unwrap();
    assert!(csv.contains("\"a,b\""));
    assert!(csv.ends_with('\n'));

    let md = table.render(OutputFormat::Markdown).unwrap();
    assert!(md.contains("line\\|one"));

    let text = table.render(OutputFormat::Table).unwrap();
    assert!(text.contains("name"));
    assert!(text.contains("a,b"));
}

#[test]
fn action_and_list_families_reject_csv_and_markdown() {
    for family in [
        FormatFamily::ActionWrite,
        FormatFamily::Cleanup,
        FormatFamily::StructuredList,
    ] {
        for format in [OutputFormat::Json, OutputFormat::Table] {
            assert!(validate_format(family, format).is_ok());
        }
        for format in [OutputFormat::Csv, OutputFormat::Markdown] {
            let error = validate_format(family, format).unwrap_err();
            assert_eq!(error.code, ErrorCode::UnsupportedFormat);
        }
    }
}

#[test]
fn invalid_format_value_is_rejected_at_parse_time() {
    assert!(parse_args(&strings(&["--management", "--format", "yaml"])).is_err());
    let parsed = parse_args(&strings(&["--management", "--format", "md"])).unwrap();
    assert_eq!(
        parse_requested_format(&parsed).unwrap(),
        OutputFormat::Markdown
    );
    assert!(validate_format(
        FormatFamily::StructuredList,
        parse_requested_format(&parsed).unwrap()
    )
    .is_err());
}

#[test]
fn explicit_actions_never_fall_through_to_generic_format_snapshot() {
    for argv in [
        strings(&["--management", "--format", "json"]),
        strings(&["--list-mcp-inventory", "--format", "json"]),
        strings(&["--skill-usage", "--format", "csv"]),
        strings(&["--snapshot", "--format", "md"]),
        strings(&["--fix-skills", "--format", "json"]),
    ] {
        let parsed = parse_args(&argv).unwrap();
        assert_ne!(
            dispatch_group(&parsed),
            DispatchGroup::GenericFormatSnapshot,
            "{argv:?}"
        );
    }
    let generic = parse_args(&strings(&["--format", "json"])).unwrap();
    assert_eq!(
        dispatch_group(&generic),
        DispatchGroup::GenericFormatSnapshot
    );
}
