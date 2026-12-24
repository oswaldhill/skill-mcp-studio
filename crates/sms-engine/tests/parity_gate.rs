use std::collections::BTreeSet;

use serde_json::Value;
use sms_ai::ToolRegistry;
use sms_contracts::contract_type_names;
use sms_data::backup_catalog::ALL_SOURCE_IDS;

const TAURI_COMMANDS: &str = include_str!("../../../parity/tauri_commands.json");
const SERVICES_SRC: &str = include_str!("../src/services.rs");
const AI_HOST_SRC: &str = include_str!("../src/ai_host.rs");

const HOST_ONLY_COMMANDS: &[&str] = &[
    "cancel_cli",
    "diagnose_env",
    "get_app_info",
    "home_dir",
    "open_url",
    "read_scan_progress",
    "reveal_path",
    "run_cli",
    "show_main_window",
];

fn has_service_method(name: &str) -> bool {
    SERVICES_SRC.contains(&format!("pub fn {name}("))
        || SERVICES_SRC.contains(&format!("pub async fn {name}("))
}

#[test]
fn tauri_command_schema_and_shared_service_surface_stay_in_sync() {
    let schema: Value = serde_json::from_str(TAURI_COMMANDS).expect("valid command schema");
    assert_eq!(schema["schema_version"], Value::from(1));
    let commands = schema["commands"]
        .as_array()
        .expect("commands array in schema");
    assert_eq!(commands.len(), 167);

    let mut command_names = BTreeSet::new();
    for command in commands {
        let name = command["name"].as_str().expect("command name");
        assert!(command_names.insert(name.to_string()), "duplicate {name}");
        let host_only = HOST_ONLY_COMMANDS.contains(&name);
        assert_eq!(
            has_service_method(name),
            !host_only,
            "shared service method presence mismatch for {name}"
        );
    }
    assert_eq!(HOST_ONLY_COMMANDS.len(), 9);
    for host_only in HOST_ONLY_COMMANDS {
        assert!(
            command_names.contains(*host_only),
            "host-only command {host_only} missing from schema"
        );
    }

    let types = schema["types"].as_object().expect("types map in schema");
    assert_eq!(types.len(), 343);
    let contract_types = contract_type_names();
    assert_eq!(contract_types.len(), 343);
    for name in contract_types {
        assert!(types.contains_key(name), "schema missing DTO {name}");
    }
}

#[test]
fn backup_sources_and_ai_tool_registry_match_runtime_contracts() {
    assert_eq!(
        ALL_SOURCE_IDS,
        [
            "config_backup",
            "config_export",
            "icloud",
            "webdav",
            "operations",
            "skill_backup",
            "skill_workspace_backup",
            "skill_workspace_trash",
            "dsh_profile",
        ]
    );

    let tools = ToolRegistry::all();
    assert_eq!(tools.len(), 31);
    let mut names = BTreeSet::new();
    for tool in tools {
        assert!(names.insert(tool.name), "duplicate AI tool {}", tool.name);
        assert!(
            AI_HOST_SRC.contains(&format!("\"{}\" =>", tool.name)),
            "AiHost dispatch is missing tool {}",
            tool.name
        );
    }
    let view = ToolRegistry::tools_view();
    assert_eq!(view.tools.len(), 31);
    assert_eq!(
        view.tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<BTreeSet<_>>(),
        names
    );
}
