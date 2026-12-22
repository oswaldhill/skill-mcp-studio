use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_text(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn read_json(relative: &str) -> Value {
    serde_json::from_str(&read_text(relative))
        .unwrap_or_else(|error| panic!("cannot parse {relative}: {error}"))
}

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let begin = source
        .find(start)
        .unwrap_or_else(|| panic!("missing marker {start}"))
        + start.len();
    let finish = source[begin..]
        .find(end)
        .unwrap_or_else(|| panic!("missing end marker {end} after {start}"))
        + begin;
    &source[begin..finish]
}

fn quoted_strings(source: &str) -> BTreeSet<String> {
    let mut output = BTreeSet::new();
    let mut chars = source.chars();
    while let Some(character) = chars.next() {
        if character != '"' {
            continue;
        }
        let mut value = String::new();
        let mut escaped = false;
        for next in chars.by_ref() {
            if escaped {
                value.push(match next {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                });
                escaped = false;
            } else if next == '\\' {
                escaped = true;
            } else if next == '"' {
                break;
            } else {
                value.push(next);
            }
        }
        output.insert(value);
    }
    output
}

fn registered_handler_names() -> BTreeSet<String> {
    let source = read_text("src/lib.rs");
    let body = between(&source, "tauri::generate_handler![", "])");
    body.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            item.rsplit("::")
                .next()
                .expect("handler path has a final segment")
                .to_string()
        })
        .collect()
}

fn build_manifest_names() -> BTreeSet<String> {
    let source = read_text("build.rs");
    quoted_strings(between(&source, "AppManifest::new().commands(&[", "]),"))
}

fn capability_command_names() -> BTreeSet<String> {
    let capability = read_json("capabilities/default.json");
    capability["permissions"]
        .as_array()
        .expect("capability permissions")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|permission| permission.strip_prefix("allow-"))
        .map(|name| name.replace('-', "_"))
        .collect()
}

fn find_matching_angle(source: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (offset, character) in source[open..].char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return open + offset;
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced generic angle brackets");
}

fn sql_identifier_start(source: &str, from: usize) -> Option<usize> {
    source[from..].find("fn ").map(|offset| from + offset)
}

fn extract_signature_body(source: &str, command_start: usize) -> &str {
    let fn_start = sql_identifier_start(source, command_start).expect("command has fn");
    let open_paren = source[fn_start..]
        .find('(')
        .map(|offset| fn_start + offset)
        .expect("command has parameter list");
    let arrow = source[open_paren..]
        .find("-> Result<")
        .map(|offset| open_paren + offset)
        .expect("command returns Result");
    let result_open = arrow + "-> Result".len();
    let result_close = find_matching_angle(source, result_open);
    let brace = source[result_close..]
        .find('{')
        .map(|offset| result_close + offset)
        .expect("command has body");
    &source[fn_start..brace]
}

fn result_types(signature: &str) -> (&str, &str) {
    let arrow = signature
        .find("-> Result<")
        .expect("signature contains Result");
    let result_open = arrow + "-> Result".len();
    let result_close = find_matching_angle(signature, result_open);
    let arguments = &signature[result_open + 1..result_close];
    let mut depth = 0usize;
    for (index, character) in arguments.char_indices() {
        match character {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                return (arguments[..index].trim(), arguments[index + 1..].trim());
            }
            _ => {}
        }
    }
    panic!("Result must have two type arguments: {signature}");
}

fn normalize_type(raw: &str) -> String {
    let value = raw.trim();
    if value == "()" {
        return "EmptyResponse".to_string();
    }
    value
        .rsplit("::")
        .next()
        .unwrap_or(value)
        .split('<')
        .next()
        .unwrap_or(value)
        .trim()
        .to_string()
}

fn command_sources() -> BTreeMap<String, String> {
    let directory = manifest_dir().join("src/commands");
    let mut entries: Vec<_> = fs::read_dir(&directory)
        .expect("commands directory")
        .collect::<Result<Vec<_>, _>>()
        .expect("command entries")
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("rs"))
        .collect();
    entries.sort();

    let mut sources = BTreeMap::new();
    for path in entries {
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let mut cursor = 0usize;
        while let Some(relative) = source[cursor..].find("#[tauri::command]") {
            let attribute = cursor + relative;
            let signature = extract_signature_body(&source, attribute);
            let fn_token = signature.find("fn ").expect("signature has fn");
            let name_start = fn_token + 3;
            let name = signature[name_start..]
                .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .next()
                .unwrap_or("")
                .to_string();
            assert!(!name.is_empty(), "empty command name in {}", path.display());
            assert!(
                sources
                    .insert(name.clone(), signature.to_string())
                    .is_none(),
                "duplicate command handler {name}"
            );
            cursor = attribute + "#[tauri::command]".len();
        }
    }
    sources
}

fn embedded_dashboard_command_types() -> BTreeMap<String, String> {
    let source = read_text("../gui/dashboard.html");
    let marker = "const PARITY_COMMAND_TYPES = ";
    let start = source
        .find(marker)
        .map(|offset| offset + marker.len())
        .expect("dashboard embeds PARITY_COMMAND_TYPES");
    let end = source[start..]
        .find(';')
        .map(|offset| start + offset)
        .expect("embedded PARITY_COMMAND_TYPES terminator");
    serde_json::from_str(&source[start..end]).expect("embedded command map is valid JSON")
}

#[test]
fn registry_build_acl_and_schema_match_all_167_commands() {
    let schema = read_json("../parity/tauri_commands.json");
    assert_eq!(schema["schema_version"], 1);
    let commands = schema["commands"].as_array().expect("commands array");
    assert_eq!(commands.len(), 167);

    let expected: BTreeSet<String> = commands
        .iter()
        .map(|command| command["name"].as_str().expect("command name").to_string())
        .collect();
    assert_eq!(registered_handler_names(), expected);
    assert_eq!(build_manifest_names(), expected);
    assert_eq!(capability_command_names(), expected);

    for command in commands {
        let name = command["name"].as_str().unwrap();
        let permission = command["permission"].as_str().unwrap();
        assert_eq!(permission, format!("allow-{}", name.replace('_', "-")));
    }

    let dev = read_json("capabilities/dev-remote.json");
    let default = read_json("capabilities/default.json");
    assert_eq!(dev["permissions"], default["permissions"]);
}

#[test]
fn rust_command_signatures_match_request_response_and_error_schema() {
    let schema = read_json("../parity/tauri_commands.json");
    let commands = schema["commands"].as_array().expect("commands array");
    let sources = command_sources();
    assert_eq!(sources.len(), commands.len());

    for command in commands {
        let name = command["name"].as_str().unwrap();
        let request_type = command["request"].as_str().unwrap();
        let response_type = command["response"].as_str().unwrap();
        let error_type = command["error"].as_str().unwrap();
        let signature = sources
            .get(name)
            .unwrap_or_else(|| panic!("missing handler for {name}"));
        assert!(
            signature.contains(&format!("request: {request_type}"))
                || signature.contains(&format!("request: Option<{request_type}>"))
                || signature.contains(&format!("_request: {request_type}"))
                || signature.contains(&format!("_request: Option<{request_type}>")),
            "{name} must accept request {request_type}: {signature}"
        );
        let (actual_response, actual_error) = result_types(signature);
        assert_eq!(
            normalize_type(actual_response),
            response_type,
            "{name} response"
        );
        assert_eq!(
            normalize_type(actual_error),
            error_type,
            "{name} error type"
        );
    }
}

#[test]
fn dashboard_command_registry_matches_the_single_schema() {
    let schema = read_json("../parity/tauri_commands.json");
    let expected: BTreeMap<String, String> = schema["commands"]
        .as_array()
        .expect("commands array")
        .iter()
        .map(|command| {
            (
                command["name"].as_str().unwrap().to_string(),
                command["request"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(embedded_dashboard_command_types(), expected);
}

#[test]
fn every_command_has_one_generated_permission_document() {
    let schema = read_json("../parity/tauri_commands.json");
    let directory = manifest_dir().join("permissions/autogenerated");
    let files: BTreeSet<String> = fs::read_dir(&directory)
        .expect("autogenerated permissions directory")
        .collect::<Result<Vec<_>, _>>()
        .expect("permission entries")
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("toml") {
                path.file_stem()
                    .and_then(|value| value.to_str())
                    .map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    let expected: BTreeSet<String> = schema["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(files, expected);
}
