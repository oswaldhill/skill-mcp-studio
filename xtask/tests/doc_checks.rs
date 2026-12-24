mod support;

use std::fs;
use std::path::Path;

use serde_json::Value;
use support::{snapshot_tree, temp_copy};
use xtask::doc_checks;

const ARCH: &str = "docs/superpowers/specs/2026-12-22-v1.0-rust-architecture-design.md";
const PLAN: &str = "docs/superpowers/plans/2026-12-22-v1.0-rust-implementation.md";
const PRODUCT: &str = "docs/superpowers/specs/2026-12-22-v1.0-overall-product-plan.md";
const SCHEMA: &str = "parity/tauri_commands.json";

fn seed_docs(root: &Path) {
    for relative in [ARCH, PLAN, PRODUCT, SCHEMA] {
        temp_copy(root, relative);
    }
}

#[test]
fn real_contracts_pass_and_check_is_read_only() {
    let temp = support::TempDir::new("doc-contracts-pass");
    seed_docs(temp.path());
    let before = snapshot_tree(temp.path());
    let summary = doc_checks::check_contracts(temp.path()).expect("contracts");
    assert!(summary.contains("167"));
    assert!(summary.contains("343"));
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn schema_checks_catch_command_dto_and_ai_contract_regressions() {
    let temp = support::TempDir::new("doc-schema-regression");
    seed_docs(temp.path());
    let mut schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    schema["commands"].as_array_mut().expect("commands").pop();
    assert!(doc_checks::validate_schema(&schema)
        .iter()
        .any(|error| error.contains("167")));

    let mut schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    schema["types"]["ConfirmAiEgressRequest"]["fields"]["dry_run"] = Value::String("String".into());
    assert!(doc_checks::validate_schema(&schema)
        .iter()
        .any(|error| error.contains("ConfirmAiEgressRequest")));

    let mut schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    schema["unmapped_ui_flags"] = serde_json::json!(["--legacy"]);
    assert!(doc_checks::validate_schema(&schema)
        .iter()
        .any(|error| error.contains("unmapped_ui_flags")));

    let mut schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    for command in schema["commands"].as_array_mut().expect("commands") {
        if command["name"] == "confirm_ai_egress" {
            command["name"] = Value::String("confirm_ai_egress_renamed".to_string());
            break;
        }
    }
    assert!(doc_checks::validate_schema(&schema)
        .iter()
        .any(|error| error.contains("confirm_ai_egress")));
}

#[test]
fn architecture_table_dto_section_and_required_snippets_are_checked() {
    let temp = support::TempDir::new("doc-arch-regression");
    seed_docs(temp.path());
    let schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    let arch = fs::read_to_string(temp.path().join(ARCH)).expect("arch");

    let mutated_c2 = arch.replacen(
        "| `get_app_info` | `app` | `EmptyRequest` | `AppInfo` | `AppError` | `allow-get-app-info` |",
        "| `get_app_info` | `app` | `EmptyRequest` | `AppInfo` | `AppError` | `wrong-permission` |",
        1,
    );
    assert_ne!(mutated_c2, arch);
    assert!(doc_checks::validate_architecture(&mutated_c2, &schema)
        .iter()
        .any(|error| error.contains("C.2")));

    let mutated_c3 = arch.replacen(
        "- `ConfirmAiEgressRequest`：`{ consent_id: String, dry_run: bool }`",
        "- `ConfirmAiEgressRequest`：`{ consent_id: String }`",
        1,
    );
    assert_ne!(mutated_c3, arch);
    assert!(doc_checks::validate_architecture(&mutated_c3, &schema)
        .iter()
        .any(|error| error.contains("C.3")));

    let mutated_81 = arch.replacen("全部 **167** 个命令", "全部 **166** 个命令", 1);
    assert!(doc_checks::validate_architecture(&mutated_81, &schema)
        .iter()
        .any(|error| error.contains("§8.1") || error.contains("167")));

    let stale = format!("{arch}\n--yes 可绕过外发确认\n");
    assert!(doc_checks::validate_architecture(&stale, &schema)
        .iter()
        .any(|error| error.contains("过时口径")));
}

#[test]
fn task20_group_coverage_and_product_plan_semantics_are_checked() {
    let temp = support::TempDir::new("doc-plan-regression");
    seed_docs(temp.path());
    let schema: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join(SCHEMA)).expect("schema"))
            .expect("parse schema");
    let arch = fs::read_to_string(temp.path().join(ARCH)).expect("arch");
    let plan = fs::read_to_string(temp.path().join(PLAN)).expect("plan");
    let product = fs::read_to_string(temp.path().join(PRODUCT)).expect("product");

    assert!(doc_checks::validate_plan_and_product(&arch, &plan, &product, &schema).is_empty());

    let wrong_count = plan.replacen(
        "**167 个命令、343 个 DTO 类型**",
        "**166 个命令、343 个 DTO 类型**",
        1,
    );
    assert_ne!(wrong_count, plan);
    assert!(
        doc_checks::validate_plan_and_product(&arch, &wrong_count, &product, &schema)
            .iter()
            .any(|error| error.contains("Task 20"))
    );

    let stale_product = format!("{product}\n模型命令本身可以消费 consent\n");
    assert!(
        doc_checks::validate_plan_and_product(&arch, &plan, &stale_product, &schema)
            .iter()
            .any(|error| error.contains("过时口径"))
    );
}

#[test]
fn check_contracts_accumulates_multiple_errors_without_writing() {
    let temp = support::TempDir::new("doc-accumulate");
    seed_docs(temp.path());
    let plan_path = temp.path().join(PLAN);
    let mut plan = fs::read_to_string(&plan_path).expect("plan");
    plan = plan.replacen(
        "**167 个命令、343 个 DTO 类型**",
        "**166 个命令、343 个 DTO 类型**",
        1,
    );
    plan.push_str("\n166 个命令\n");
    fs::write(&plan_path, plan).expect("mutate plan");
    let before = snapshot_tree(temp.path());

    let errors = doc_checks::check_contracts(temp.path()).expect_err("mutated docs must fail");
    assert!(errors.len() >= 2, "{errors:?}");
    assert_eq!(snapshot_tree(temp.path()), before);
}
