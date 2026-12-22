use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};
use sms_ai::advisor::{
    apply_feedback, build_chat_messages, build_organize_messages, collect_inventory,
    default_keywords, domain_of, inventory_prompt, parse_advise_result, parse_feedback_text,
    parse_json_object, parse_organize_result, rule_findings, rule_recommendations,
    search_market_candidates, tool_call_arguments, AdvisorContextSource, AdvisorMarketSource,
    AiToolHost,
};
use sms_ai::{ModelSpec, ToolRegistry};
use sms_contracts::{
    AdvisorClientSummary, AdvisorDshProfileSummary, AdvisorEndpointSummary, AdvisorInventory,
    AdvisorMarketCandidate, AdvisorSkillSummary, AiPermissionPolicy, AiPrefs, AiToolRequest,
    AiToolResult, AiToolRisk, AppError, ErrorCode,
};
use sms_foundation::TestEnvironment;

fn args(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn sample_args(name: &str, file_path: &str) -> BTreeMap<String, Value> {
    match name {
        "list_skills" => args(&[("keyword", json!("pdf"))]),
        "read_file" => args(&[("path", json!(file_path)), ("max_bytes", json!(1000))]),
        "fetch_url" => args(&[("url", json!("https://example.invalid/doc"))]),
        "search_market" => args(&[("query", json!("pdf"))]),
        "test_endpoint" => args(&[("key", json!("demo"))]),
        "upgrade_skills" | "remove_skills" => args(&[("names", json!(["demo"]))]),
        "install_skill" => args(&[("package", json!("sample-package"))]),
        "add_client" | "remove_client" | "backup_skill" => args(&[("name", json!("demo"))]),
        "add_endpoint" => args(&[
            ("key", json!("demo")),
            ("url", json!("https://example.invalid/mcp")),
        ]),
        "attach_endpoints" => args(&[("keys", json!(["demo"]))]),
        "install_dsh_plugin" => args(&[("name", json!("demo"))]),
        "uninstall_dsh_plugin" => args(&[("name", json!("demo")), ("profile", json!("default"))]),
        "clone_git_source" => args(&[("url", json!("https://example.invalid/repo.git"))]),
        "set_setting" => args(&[("key", json!("language")), ("value", json!("zh"))]),
        "restore_skill" => args(&[("name", json!("demo"))]),
        "remove_endpoint" => args(&[("key", json!("demo"))]),
        _ => BTreeMap::new(),
    }
}

#[test]
fn all_31_tools_match_fixture_and_categories() {
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/parity/ai/ai_cases.json");
    let fixture: Value = serde_json::from_slice(&fs::read(fixture_path).unwrap()).unwrap();
    let fixture_tools = fixture["tools"].as_object().unwrap();
    let view = ToolRegistry::tools_view();
    assert_eq!(view.tools.len(), 31);
    assert_eq!(fixture["tool_count"], Value::from(31));
    for (name, risk_value) in fixture_tools {
        let expected: AiToolRisk = serde_json::from_value(risk_value.clone()).unwrap();
        assert_eq!(
            ToolRegistry::classify(name),
            Some(expected),
            "risk mismatch for {name}"
        );
    }
    for tool in ToolRegistry::all() {
        assert!(fixture_tools.contains_key(tool.name));
    }

    let read_only = ToolRegistry::all()
        .iter()
        .filter(|tool| tool.risk == AiToolRisk::ReadOnly)
        .count();
    let write = ToolRegistry::all()
        .iter()
        .filter(|tool| tool.risk == AiToolRisk::Write)
        .count();
    let destructive = ToolRegistry::all()
        .iter()
        .filter(|tool| tool.risk == AiToolRisk::Destructive)
        .count();
    assert_eq!((read_only, write, destructive), (14, 12, 5));

    let mut expected_confirm: Vec<String> = fixture_tools
        .iter()
        .filter(|(_, risk)| risk.as_str() != Some("read_only"))
        .map(|(name, _)| name.clone())
        .collect();
    expected_confirm.sort();
    let mut actual_modification_confirm: Vec<String> = ToolRegistry::all()
        .iter()
        .filter(|tool| tool.requires_modifications)
        .map(|tool| tool.name.to_string())
        .collect();
    actual_modification_confirm.sort();
    assert_eq!(actual_modification_confirm, expected_confirm);

    for tool in ToolRegistry::all() {
        if tool.risk != AiToolRisk::ReadOnly {
            assert!(tool.requires_modifications);
            assert!(tool.requires_confirmation);
        }
        if tool.risk == AiToolRisk::Destructive {
            assert!(tool.requires_high_risk_ack);
        }
        if tool.requires_network {
            assert!(tool.requires_confirmation);
            assert!(!tool.requires_high_risk_ack);
        }
    }

    let uninstall = ToolRegistry::get("uninstall_dsh_plugin").unwrap();
    assert!(uninstall
        .args
        .iter()
        .any(|arg| arg.name == "profile" && arg.required));
    assert!(ToolRegistry::openai_tools().len() == 31);
    assert!(
        ToolRegistry::openai_tools_filtered(&AiPermissionPolicy::default())
            .iter()
            .all(|tool| {
                let name = tool["function"]["name"].as_str().unwrap();
                let spec = ToolRegistry::get(name).unwrap();
                !spec.requires_local_reads && !spec.requires_network && !spec.requires_modifications
            })
    );
}

#[test]
fn policy_switches_and_tool_argument_rules_are_enforced() {
    let env = TestEnvironment::new().unwrap();
    let allowed = env.tmp_dir().join("tools-allowed");
    fs::create_dir_all(&allowed).unwrap();
    let file = allowed.join("notes.txt");
    fs::write(&file, b"hello").unwrap();
    let canonical_root = fs::canonicalize(&allowed).unwrap();
    let canonical_file = fs::canonicalize(&file).unwrap();
    let file_text = canonical_file.to_string_lossy().into_owned();
    let root_text = canonical_root.to_string_lossy().into_owned();

    let all_off = AiPermissionPolicy::default();
    for tool in ToolRegistry::all() {
        let input = sample_args(tool.name, &file_text);
        let result = ToolRegistry::check_policy(tool, &input, &all_off, &env.paths);
        if tool.requires_local_reads || tool.requires_network || tool.requires_modifications {
            assert_eq!(
                result.unwrap_err().code,
                ErrorCode::BlockedPolicy,
                "{} must be blocked by default policy",
                tool.name
            );
        }
    }

    let local_policy = AiPermissionPolicy {
        allow_local_reads: true,
        allow_modifications: false,
        allow_network_tools: false,
        allowed_read_roots: vec![root_text.clone()],
    };
    let read_file = ToolRegistry::get("read_file").unwrap();
    ToolRegistry::check_policy(
        read_file,
        &sample_args("read_file", &file_text),
        &local_policy,
        &env.paths,
    )
    .unwrap();

    let no_roots = AiPermissionPolicy {
        allow_local_reads: true,
        ..AiPermissionPolicy::default()
    };
    assert_eq!(
        ToolRegistry::check_policy(
            read_file,
            &sample_args("read_file", &file_text),
            &no_roots,
            &env.paths
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );

    let network_policy = AiPermissionPolicy {
        allow_network_tools: true,
        ..AiPermissionPolicy::default()
    };
    for name in [
        "fetch_url",
        "search_market",
        "check_updates",
        "test_endpoint",
    ] {
        let spec = ToolRegistry::get(name).unwrap();
        ToolRegistry::check_policy(
            spec,
            &sample_args(name, &file_text),
            &network_policy,
            &env.paths,
        )
        .unwrap_or_else(|error| panic!("{name} should pass network policy: {error}"));
    }

    let modify_policy = AiPermissionPolicy {
        allow_local_reads: true,
        allow_modifications: true,
        allow_network_tools: true,
        allowed_read_roots: vec![root_text],
    };
    for tool in ToolRegistry::all() {
        if tool.requires_modifications {
            ToolRegistry::check_policy(
                tool,
                &sample_args(tool.name, &file_text),
                &modify_policy,
                &env.paths,
            )
            .unwrap_or_else(|error| panic!("{} should pass modify policy: {error}", tool.name));
        }
    }

    let set_setting = ToolRegistry::get("set_setting").unwrap();
    for key in ["api_key", "github_token", "webdav_credential", "password"] {
        let blocked = args(&[("key", json!(key)), ("value", json!("x"))]);
        assert_eq!(
            ToolRegistry::check_policy(set_setting, &blocked, &modify_policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
    }

    let uninstall = ToolRegistry::get("uninstall_dsh_plugin").unwrap();
    let missing_profile = args(&[("name", json!("demo"))]);
    assert_eq!(
        ToolRegistry::check_policy(uninstall, &missing_profile, &modify_policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let traversal = args(&[("name", json!("demo")), ("profile", json!("../escape"))]);
    assert_eq!(
        ToolRegistry::check_policy(uninstall, &traversal, &modify_policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let install = ToolRegistry::get("install_dsh_plugin").unwrap();
    for profile in ["../escape", "a/b", "..", " bad"] {
        let invalid = args(&[("name", json!("demo")), ("profile", json!(profile))]);
        assert_eq!(
            ToolRegistry::check_policy(install, &invalid, &modify_policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
    }
    let add_client = ToolRegistry::get("add_client").unwrap();
    let raw_path = args(&[
        ("name", json!("Demo Client")),
        ("skills_path", json!("/tmp/not-a-grant")),
    ]);
    assert_eq!(
        ToolRegistry::check_policy(add_client, &raw_path, &modify_policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let clone_git = ToolRegistry::get("clone_git_source").unwrap();
    let bad_branch = args(&[
        ("url", json!("https://example.invalid/repo.git")),
        ("branch", json!("--upload-pack=unexpected")),
    ]);
    assert_eq!(
        ToolRegistry::check_policy(clone_git, &bad_branch, &modify_policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    for key in [
        "unified_skills_dir",
        "tool_paths",
        "skills_root",
        "active_profile",
    ] {
        let change = args(&[("key", json!(key)), ("value", json!("value"))]);
        assert_eq!(
            ToolRegistry::check_policy(set_setting, &change, &modify_policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy,
            "{key} must not be changed through the AI tool"
        );
    }
    let injected = args(&[
        ("key", json!("language\\nmalicious")),
        ("value", json!("zh")),
    ]);
    assert_eq!(
        ToolRegistry::check_policy(set_setting, &injected, &modify_policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        ToolRegistry::authorize_invocation(
            "delete_dsh_profile",
            &args(&[("name", json!("demo"))]),
            &modify_policy,
            &env.paths
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
}

struct FakeHost;

#[async_trait]
impl AiToolHost for FakeHost {
    async fn execute(&self, req: AiToolRequest) -> Result<AiToolResult, AppError> {
        Ok(AiToolResult {
            error: None,
            ok: true,
            output: json!({"tool": req.tool, "args": req.arguments}),
            receipt: None,
        })
    }
}

struct FakeContext;

#[async_trait]
impl AdvisorContextSource for FakeContext {
    async fn collect_inventory(&self) -> Result<AdvisorInventory, AppError> {
        Ok(sample_inventory())
    }
}

struct FakeMarket;

#[async_trait]
impl AdvisorMarketSource for FakeMarket {
    async fn search_market(&self, query: &str) -> Result<Vec<AdvisorMarketCandidate>, AppError> {
        Ok(vec![AdvisorMarketCandidate {
            description: Some(query.to_string()),
            installed: false,
            latest_version: Some("1.0.0".to_string()),
            name: format!("demo-{query}"),
            source: "demo".to_string(),
            url: "https://example.invalid/demo".to_string(),
        }])
    }
}

#[tokio::test]
async fn ports_are_object_safe_and_advisor_parsing_works() {
    let host: Arc<dyn AiToolHost> = Arc::new(FakeHost);
    let result = host
        .execute(AiToolRequest {
            arguments: BTreeMap::new(),
            confirmation_id: None,
            consent_id: None,
            session_id: "s1".to_string(),
            tool: "list_skills".to_string(),
        })
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.output["tool"], "list_skills");

    let clock = Arc::new(sms_foundation::FakeClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ));
    let context: Arc<dyn AdvisorContextSource> = Arc::new(FakeContext);
    let inventory = collect_inventory(Some(context.as_ref()), clock.as_ref())
        .await
        .unwrap();
    assert_eq!(inventory.skills.len(), 2);

    let market: Arc<dyn AdvisorMarketSource> = Arc::new(FakeMarket);
    let candidates = search_market_candidates(
        Some(market.as_ref()),
        &["pdf".to_string(), "pdf".to_string()],
        5,
    )
    .await;
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].name, "demo-pdf");
}

fn sample_inventory() -> AdvisorInventory {
    AdvisorInventory {
        clients: vec![AdvisorClientSummary {
            installed: true,
            mcp_client: true,
            name: "Demo Client".to_string(),
            skill_count: 2,
        }],
        dsh_profiles: vec![AdvisorDshProfileSummary {
            broken_count: 1,
            name: "default".to_string(),
            plugin_count: 3,
        }],
        endpoints: vec![
            AdvisorEndpointSummary {
                attached_clients: 0,
                key: "orphan".to_string(),
                name: "Orphan Endpoint".to_string(),
                url_host: "example.invalid".to_string(),
            },
            AdvisorEndpointSummary {
                attached_clients: 1,
                key: "used".to_string(),
                name: "Used Endpoint".to_string(),
                url_host: "example.invalid".to_string(),
            },
        ],
        generated_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        skills: vec![
            AdvisorSkillSummary {
                description: "office documents".to_string(),
                enabled_clients: 1,
                name: "office-docs".to_string(),
                total_clients: 1,
            },
            AdvisorSkillSummary {
                description: "data analysis".to_string(),
                enabled_clients: 1,
                name: "data-analyzer".to_string(),
                total_clients: 1,
            },
        ],
    }
}

#[test]
fn advisor_prompts_rules_and_feedback_merge_are_consistent() {
    const JSON_RESPONSE: &str = r#"{
        "summary": "healthy",
        "recommendations": [{"domain":"office","package":"office-pack","priority":"high","why":"gap"}],
        "gaps": ["office"]
    }"#;
    let inventory = sample_inventory();
    assert_eq!(domain_of("office-docs", ""), "office");
    let keywords = default_keywords(&inventory);
    assert!(!keywords.is_empty());
    let prompt = inventory_prompt(&inventory);
    assert!(prompt.contains("MCP 端点"));
    assert!(prompt.contains("DSH 插件"));
    assert!(prompt.contains("客户端"));

    let recommendations = rule_recommendations(&inventory, &[]);
    assert!(!recommendations.is_empty());
    let findings = rule_findings(&inventory);
    assert!(findings.iter().any(|finding| finding.kind == "overlap"));
    assert!(findings.iter().any(|finding| finding.kind == "outdated"));

    let fenced = format!("```json\n{JSON_RESPONSE}\n```");
    assert!(parse_json_object(&fenced).is_some());
    let advice = parse_advise_result(&fenced, inventory.clone(), Vec::new());
    assert_eq!(advice.source, "ai");
    assert_eq!(advice.recommendations.len(), 1);
    let text_advice = parse_advise_result("plain text", inventory.clone(), Vec::new());
    assert_eq!(text_advice.source, "ai-text");
    assert_eq!(text_advice.text.as_deref(), Some("plain text"));

    let organize = parse_organize_result(
        r#"{"summary":"s","findings":[{"type":"overlap","skills":["a"],"action":"fix","risk":"low","why":"w"}],"healthy":["ok"]}"#,
        inventory.clone(),
    );
    assert_eq!(organize.findings[0].kind, "overlap");
    assert_eq!(organize.healthy, vec!["ok"]);

    let spec = ModelSpec {
        model: "deepseek-chat".to_string(),
        context_window: 64_000,
        max_output: 8_192,
        source: "builtin".to_string(),
        note: String::new(),
        updated_at: None,
    };
    let mut prefs = AiPrefs {
        exclude: vec!["pptx".to_string()],
        history: Vec::new(),
        include: Vec::new(),
        notes: String::new(),
        updated_at: None,
    };
    let advise_messages = build_organize_messages(&inventory, &prefs, None, &spec);
    assert!(advise_messages[1].content.contains("冗余"));
    let chat = build_chat_messages(
        &prefs,
        Some(&inventory),
        "help",
        &["data:image/png;base64,AAAA".to_string()],
        &spec,
    );
    assert_eq!(chat.len(), 2);
    assert_eq!(chat[1].images.len(), 1);

    let (reply, parsed) = parse_feedback_text(
        r#"{"reply":"ok","exclude":["slides"],"include":["xlsx"],"action":"advise","action_arg":"office","notes":"local"}"#,
    );
    assert_eq!(reply, "ok");
    assert_eq!(parsed.action, "advise");
    apply_feedback(&mut prefs, &parsed);
    assert!(prefs.exclude.contains(&"slides".to_string()));
    assert_eq!(prefs.include, vec!["xlsx"]);
    assert_eq!(prefs.notes, "local");

    let (_, invalid_action) = parse_feedback_text("{\"reply\":\"ok\",\"action\":\"rm -rf\"}");
    assert_eq!(invalid_action.action, "none");
    assert!(tool_call_arguments("{\"keyword\":\"x\"}").is_ok());
    assert_eq!(
        tool_call_arguments("[1,2]").unwrap_err().code,
        ErrorCode::InvalidArgument
    );
}
