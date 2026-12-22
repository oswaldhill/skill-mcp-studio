use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use sms_contracts::{
    AdvisorInventory, AdvisorMarketCandidate, AiAdviceRecommendation, AiAdviseResult,
    AiChatMessage, AiOrganizeFinding, AiOrganizeResult, AiParsedFeedback, AiPrefs, AiToolRequest,
    AiToolResult, AppError,
};
use sms_foundation::Clock;

use crate::model_specs::ModelSpec;
use crate::prefs::constraint_block;

pub const MAX_TOOL_ROUNDS: usize = 4;
pub const MAX_SKILLS_IN_PROMPT: usize = 200;
pub const DESC_CLIP: usize = 120;

const SYSTEM_PROMPT: &str = "\
你是 AI Agent 能力配置顾问。你只能依据提供的真实盘点与市场候选给出建议，\
不得编造不存在的技能包。输出严格 JSON，不要 markdown 代码块，不要前后解释。\
每条建议必须引用具体证据，理由保持简短。";

const CHAT_SYSTEM_PROMPT: &str = "\
你是 AI Agent 能力配置顾问，正在与用户对话。\
你可以直接读取提供的本机技能、MCP 端点、DSH 插件与客户端清单，\
不要声称拿不到清单。回复要简洁、自然、具体；若用户表达了偏好，请抽取到 exclude/include。\
输出严格 JSON：{\"reply\":string,\"exclude\":[string],\"include\":[string],\
\"action\":\"none|inventory|advise|organize\",\"action_arg\":string,\"notes\":string}。";

#[async_trait]
pub trait AiToolHost: Send + Sync {
    async fn execute(&self, req: AiToolRequest) -> Result<AiToolResult, AppError>;
}

#[async_trait]
pub trait AdvisorContextSource: Send + Sync {
    async fn collect_inventory(&self) -> Result<AdvisorInventory, AppError>;
}

#[async_trait]
pub trait AdvisorMarketSource: Send + Sync {
    async fn search_market(&self, query: &str) -> Result<Vec<AdvisorMarketCandidate>, AppError>;
}

pub fn empty_inventory(clock: &dyn Clock) -> AdvisorInventory {
    AdvisorInventory {
        clients: Vec::new(),
        dsh_profiles: Vec::new(),
        endpoints: Vec::new(),
        generated_at: clock.now(),
        skills: Vec::new(),
    }
}

pub async fn collect_inventory(
    source: Option<&dyn AdvisorContextSource>,
    clock: &dyn Clock,
) -> Result<AdvisorInventory, AppError> {
    match source {
        Some(source) => source.collect_inventory().await,
        None => Ok(empty_inventory(clock)),
    }
}

pub async fn search_market_candidates(
    source: Option<&dyn AdvisorMarketSource>,
    keywords: &[String],
    limit: usize,
) -> Vec<AdvisorMarketCandidate> {
    let Some(source) = source else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    for keyword in keywords.iter().take(6) {
        let Ok(results) = source.search_market(keyword).await else {
            continue;
        };
        for candidate in results {
            let key = if candidate.name.is_empty() {
                candidate.url.clone()
            } else {
                candidate.name.clone()
            };
            if key.is_empty() || !seen.insert(key) {
                continue;
            }
            candidates.push(candidate);
            if candidates.len() >= limit {
                return candidates;
            }
        }
    }
    candidates
}

pub fn clip(text: &str, limit: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= limit {
        normalized
    } else {
        let mut clipped: String = normalized.chars().take(limit.saturating_sub(1)).collect();
        clipped.push('…');
        clipped
    }
}

pub fn domain_of(name: &str, description: &str) -> String {
    let name = name.to_ascii_lowercase();
    let desc = description.to_ascii_lowercase();
    let rules: &[(&[&str], &str)] = &[
        (&["office", "docx", "pptx", "xlsx", "slides"], "office"),
        (&["design", "ui-", "canvas", "brand", "frontend-"], "design"),
        (&["pandas", "jupyter", "data", "sql", "database"], "data"),
        (&["security", "semgrep", "codeql", "audit"], "security"),
        (&["git-", "repo", "terminal-"], "git"),
        (&["test", "playwright", "dogfood", "debug", "qa"], "testing"),
        (&["skill", "mcp", "memory", "workbuddy"], "platform"),
    ];
    for (keys, label) in rules {
        if keys.iter().any(|key| name.contains(key)) {
            return (*label).to_string();
        }
    }
    for (keys, label) in rules {
        if keys.iter().any(|key| desc.contains(key)) {
            return (*label).to_string();
        }
    }
    "other".to_string()
}

pub fn default_keywords(inventory: &AdvisorInventory) -> Vec<String> {
    let mut keywords = Vec::new();
    let names: Vec<String> = inventory
        .skills
        .iter()
        .map(|skill| skill.name.to_ascii_lowercase())
        .collect();
    let has_office = names
        .iter()
        .any(|name| name.contains("office") || name.contains("xlsx") || name.contains("docx"));
    if !has_office {
        keywords.extend(["office".to_string(), "xlsx".to_string(), "docx".to_string()]);
    }
    let data_count = inventory
        .skills
        .iter()
        .filter(|skill| domain_of(&skill.name, &skill.description) == "data")
        .count();
    if data_count < 4 {
        keywords.push("pandas".to_string());
        keywords.push("data-analysis".to_string());
    }
    keywords.push("research".to_string());
    keywords.push("knowledge-base".to_string());
    let mut seen = BTreeSet::new();
    keywords
        .into_iter()
        .filter(|keyword| seen.insert(keyword.clone()))
        .take(6)
        .collect()
}

pub fn inventory_prompt(inventory: &AdvisorInventory) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for skill in &inventory.skills {
        *counts
            .entry(domain_of(&skill.name, &skill.description))
            .or_insert(0) += 1;
    }
    let domain_summary = counts
        .iter()
        .map(|(domain, count)| format!("{domain} {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    let skill_lines = inventory
        .skills
        .iter()
        .take(MAX_SKILLS_IN_PROMPT)
        .map(|skill| {
            format!(
                "- {} [{}] {}",
                skill.name,
                domain_of(&skill.name, &skill.description),
                clip(&skill.description, DESC_CLIP)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let endpoint_lines = inventory
        .endpoints
        .iter()
        .map(|endpoint| {
            format!(
                "- {} ({}) host={} attached_clients={}",
                endpoint.name, endpoint.key, endpoint.url_host, endpoint.attached_clients
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let dsh_lines = inventory
        .dsh_profiles
        .iter()
        .map(|profile| {
            format!(
                "- {} plugins={} broken={}",
                profile.name, profile.plugin_count, profile.broken_count
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let client_lines = inventory
        .clients
        .iter()
        .map(|client| {
            format!(
                "- {} installed={} mcp_client={} skills={}",
                client.name, client.installed, client.mcp_client, client.skill_count
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "## 用户现状（三类都要评审）\n\n\
### 技能（{} 个）\n领域分布：{}\n清单（前 {} 个）：\n{}\n\n\
### MCP 端点（{} 个）\n{}\n\n\
### DSH 插件（{} 个 profile）\n{}\n\n\
### 客户端（{} 个）\n{}",
        inventory.skills.len(),
        if domain_summary.is_empty() {
            "无"
        } else {
            &domain_summary
        },
        MAX_SKILLS_IN_PROMPT,
        if skill_lines.is_empty() {
            "（无）"
        } else {
            &skill_lines
        },
        inventory.endpoints.len(),
        if endpoint_lines.is_empty() {
            "（无）"
        } else {
            &endpoint_lines
        },
        inventory.dsh_profiles.len(),
        if dsh_lines.is_empty() {
            "（无）"
        } else {
            &dsh_lines
        },
        inventory.clients.len(),
        if client_lines.is_empty() {
            "（无）"
        } else {
            &client_lines
        }
    )
}

pub fn build_advise_messages(
    inventory: &AdvisorInventory,
    candidates: &[AdvisorMarketCandidate],
    prefs: &AiPrefs,
    prompt: Option<&str>,
    spec: &ModelSpec,
) -> Vec<AiChatMessage> {
    let candidates_json =
        serde_json::to_string_pretty(candidates).unwrap_or_else(|_| "[]".to_string());
    let mut user = format!(
        "{}\n\n## 市场候选\n{}\n\n{}\n\n## 任务\n给出 3-6 条「该装什么」的推荐。\
         优先补真实空缺，三类都要考虑；候选只能从上表选择；必须遵守用户偏好。\
         输出 JSON：{{\"summary\":string,\"recommendations\":[{{\"domain\":string,\
         \"package\":string,\"why\":string,\"priority\":\"high|mid|low\"}}],\"gaps\":[string]}}",
        inventory_prompt(inventory),
        candidates_json,
        constraint_block(prefs)
    );
    if let Some(prompt) = prompt.map(str::trim).filter(|value| !value.is_empty()) {
        user.push_str("\n\n用户补充要求：");
        user.push_str(prompt);
    }
    let _budget = spec.estimate_chars();
    vec![
        AiChatMessage {
            content: SYSTEM_PROMPT.to_string(),
            images: Vec::new(),
            role: "system".to_string(),
        },
        AiChatMessage {
            content: user,
            images: Vec::new(),
            role: "user".to_string(),
        },
    ]
}

pub fn build_organize_messages(
    inventory: &AdvisorInventory,
    prefs: &AiPrefs,
    prompt: Option<&str>,
    spec: &ModelSpec,
) -> Vec<AiChatMessage> {
    let mut user = format!(
        "{}\n\n{}\n\n## 任务\n分析现有安装的冗余、过时与重叠。\
         三类都要评审：技能、MCP 端点、DSH 插件。不要建议删除强依赖项；必须遵守用户偏好。\
         输出 JSON：{{\"summary\":string,\"findings\":[{{\"type\":\"redundant|outdated|overlap\",\
         \"skills\":[string],\"action\":string,\"risk\":\"low|mid|high\",\"why\":string}}],\
         \"healthy\":[string]}}",
        inventory_prompt(inventory),
        constraint_block(prefs)
    );
    if let Some(prompt) = prompt.map(str::trim).filter(|value| !value.is_empty()) {
        user.push_str("\n\n用户补充要求：");
        user.push_str(prompt);
    }
    let _budget = spec.estimate_chars();
    vec![
        AiChatMessage {
            content: SYSTEM_PROMPT.to_string(),
            images: Vec::new(),
            role: "system".to_string(),
        },
        AiChatMessage {
            content: user,
            images: Vec::new(),
            role: "user".to_string(),
        },
    ]
}

pub fn build_chat_messages(
    prefs: &AiPrefs,
    inventory: Option<&AdvisorInventory>,
    user_text: &str,
    images: &[String],
    spec: &ModelSpec,
) -> Vec<AiChatMessage> {
    let mut system = format!("{CHAT_SYSTEM_PROMPT}\n\n{}", constraint_block(prefs));
    if let Some(inventory) = inventory {
        system.push_str("\n\n");
        system.push_str(&inventory_prompt(inventory));
    }
    let budget = spec.estimate_chars().saturating_mul(4) / 5;
    let mut used = system.chars().count() + user_text.chars().count();
    let mut history = Vec::new();
    for turn in prefs.history.iter().rev() {
        if !matches!(turn.role.as_str(), "user" | "assistant") || turn.text.trim().is_empty() {
            continue;
        }
        let length = turn.text.chars().count();
        if used.saturating_add(length) > budget && !history.is_empty() {
            break;
        }
        history.push(AiChatMessage {
            content: turn.text.clone(),
            images: Vec::new(),
            role: turn.role.clone(),
        });
        used = used.saturating_add(length);
    }
    history.reverse();
    let mut messages = vec![AiChatMessage {
        content: system,
        images: Vec::new(),
        role: "system".to_string(),
    }];
    messages.extend(history);
    messages.push(AiChatMessage {
        content: user_text.to_string(),
        images: images.to_vec(),
        role: "user".to_string(),
    });
    messages
}

pub fn parse_json_object(text: &str) -> Option<Value> {
    let mut trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("```json") {
        trimmed = rest.trim_start();
    } else if let Some(rest) = trimmed.strip_prefix("```") {
        trimmed = rest.trim_start();
    }
    if let Some(rest) = trimmed.strip_suffix("```") {
        trimmed = rest.trim_end();
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if value.is_object() {
            return Some(value);
        }
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let candidate = &trimmed[start..=end];
    serde_json::from_str::<Value>(candidate)
        .ok()
        .filter(Value::is_object)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            let mut seen = BTreeSet::new();
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .filter(|text| seen.insert((*text).to_string()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_advise_result(
    text: &str,
    inventory: AdvisorInventory,
    candidates: Vec<AdvisorMarketCandidate>,
) -> AiAdviseResult {
    let Some(parsed) = parse_json_object(text) else {
        return AiAdviseResult {
            candidates,
            gaps: Vec::new(),
            inventory,
            ok: true,
            reason: Some("AI returned non-JSON text; keeping plain text".to_string()),
            recommendations: Vec::new(),
            source: "ai-text".to_string(),
            summary: String::new(),
            text: Some(text.trim().to_string()),
        };
    };
    let summary = parsed
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let gaps = string_list(parsed.get("gaps"));
    let recommendations = parsed
        .get("recommendations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let object = item.as_object()?;
                    Some(AiAdviceRecommendation {
                        domain: object
                            .get("domain")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        package: object
                            .get("package")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        priority: object
                            .get("priority")
                            .and_then(Value::as_str)
                            .unwrap_or("mid")
                            .to_string(),
                        why: object
                            .get("why")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    AiAdviseResult {
        candidates,
        gaps,
        inventory,
        ok: true,
        reason: None,
        recommendations,
        source: "ai".to_string(),
        summary,
        text: None,
    }
}

pub fn parse_organize_result(text: &str, inventory: AdvisorInventory) -> AiOrganizeResult {
    let Some(parsed) = parse_json_object(text) else {
        return AiOrganizeResult {
            findings: Vec::new(),
            healthy: Vec::new(),
            inventory,
            ok: true,
            reason: Some("AI returned non-JSON text; keeping plain text".to_string()),
            source: "ai-text".to_string(),
            summary: String::new(),
            text: Some(text.trim().to_string()),
        };
    };
    let summary = parsed
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let healthy = string_list(parsed.get("healthy"));
    let findings = parsed
        .get("findings")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let object = item.as_object()?;
                    Some(AiOrganizeFinding {
                        action: object
                            .get("action")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        kind: object
                            .get("kind")
                            .or_else(|| object.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("redundant")
                            .to_string(),
                        risk: object
                            .get("risk")
                            .and_then(Value::as_str)
                            .unwrap_or("low")
                            .to_string(),
                        skills: string_list(object.get("skills")),
                        why: object
                            .get("why")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    AiOrganizeResult {
        findings,
        healthy,
        inventory,
        ok: true,
        reason: None,
        source: "ai".to_string(),
        summary,
        text: None,
    }
}

pub fn rule_recommendations(
    inventory: &AdvisorInventory,
    candidates: &[AdvisorMarketCandidate],
) -> Vec<AiAdviceRecommendation> {
    let mut recommendations = Vec::new();
    let names: Vec<String> = inventory
        .skills
        .iter()
        .map(|skill| skill.name.to_ascii_lowercase())
        .collect();
    if !names
        .iter()
        .any(|name| name.contains("office") || name.contains("xlsx") || name.contains("docx"))
    {
        let package = candidates
            .iter()
            .find(|candidate| {
                let lower = candidate.name.to_ascii_lowercase();
                lower.contains("office") || lower.contains("xlsx") || lower.contains("docx")
            })
            .map(|candidate| candidate.name.clone())
            .unwrap_or_else(|| "office-pack".to_string());
        recommendations.push(AiAdviceRecommendation {
            domain: "office".to_string(),
            package,
            priority: "high".to_string(),
            why: "本机尚未发现办公文档处理技能".to_string(),
        });
    }
    let data_count = inventory
        .skills
        .iter()
        .filter(|skill| domain_of(&skill.name, &skill.description) == "data")
        .count();
    let has_pandas = names.iter().any(|name| name.contains("pandas"));
    if !has_pandas && data_count < 4 {
        let package = candidates
            .iter()
            .find(|candidate| candidate.name.to_ascii_lowercase().contains("pandas"))
            .map(|candidate| candidate.name.clone())
            .unwrap_or_else(|| "data-analysis".to_string());
        recommendations.push(AiAdviceRecommendation {
            domain: "data".to_string(),
            package,
            priority: "mid".to_string(),
            why: "数据分析领域覆盖较少".to_string(),
        });
    }
    if recommendations.is_empty() {
        recommendations.push(AiAdviceRecommendation {
            domain: "general".to_string(),
            package: "(无需新增)".to_string(),
            priority: "low".to_string(),
            why: "主要领域已有覆盖".to_string(),
        });
    }
    recommendations
}

pub fn rule_findings(inventory: &AdvisorInventory) -> Vec<AiOrganizeFinding> {
    let mut findings = Vec::new();
    let mut by_domain: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for skill in &inventory.skills {
        by_domain
            .entry(domain_of(&skill.name, &skill.description))
            .or_default()
            .push(skill.name.clone());
    }
    for (domain, skills) in by_domain {
        if skills.len() > 12 {
            findings.push(AiOrganizeFinding {
                action: format!("审查 {domain} 领域的冗余技能"),
                kind: "redundant".to_string(),
                risk: "mid".to_string(),
                skills: skills.into_iter().take(20).collect(),
                why: "同一领域技能数量较多，可能重复覆盖".to_string(),
            });
        }
    }
    for endpoint in &inventory.endpoints {
        if endpoint.attached_clients == 0 {
            findings.push(AiOrganizeFinding {
                action: "检查未挂载的 MCP 端点".to_string(),
                kind: "overlap".to_string(),
                risk: "low".to_string(),
                skills: vec![endpoint.name.clone()],
                why: "该端点没有挂载到任何客户端".to_string(),
            });
        }
    }
    for profile in &inventory.dsh_profiles {
        if profile.broken_count > 0 {
            findings.push(AiOrganizeFinding {
                action: "修复损坏的 DSH 插件".to_string(),
                kind: "outdated".to_string(),
                risk: "mid".to_string(),
                skills: vec![profile.name.clone()],
                why: format!("该 profile 有 {} 个损坏插件", profile.broken_count),
            });
        }
    }
    findings
}

pub fn healthy_items(inventory: &AdvisorInventory) -> Vec<String> {
    let mut healthy = Vec::new();
    if inventory
        .endpoints
        .iter()
        .all(|endpoint| endpoint.attached_clients > 0)
    {
        healthy.push("MCP 端点均有客户端挂载".to_string());
    }
    if inventory
        .dsh_profiles
        .iter()
        .all(|profile| profile.broken_count == 0)
    {
        healthy.push("DSH profile 无损坏插件".to_string());
    }
    healthy
}

pub fn build_rule_advise_result(
    inventory: AdvisorInventory,
    candidates: Vec<AdvisorMarketCandidate>,
    reason: &str,
) -> AiAdviseResult {
    let recommendations = rule_recommendations(&inventory, &candidates);
    AiAdviseResult {
        candidates,
        gaps: Vec::new(),
        inventory,
        ok: true,
        reason: Some(reason.to_string()),
        recommendations,
        source: "rules".to_string(),
        summary: String::new(),
        text: None,
    }
}

pub fn build_rule_organize_result(inventory: AdvisorInventory, reason: &str) -> AiOrganizeResult {
    let findings = rule_findings(&inventory);
    let healthy = healthy_items(&inventory);
    AiOrganizeResult {
        findings,
        healthy,
        inventory,
        ok: true,
        reason: Some(reason.to_string()),
        source: "rules".to_string(),
        summary: String::new(),
        text: None,
    }
}

pub fn parse_feedback_text(text: &str) -> (String, AiParsedFeedback) {
    let Some(parsed) = parse_json_object(text) else {
        return (
            text.trim().to_string(),
            AiParsedFeedback {
                action: "none".to_string(),
                action_arg: String::new(),
                exclude: Vec::new(),
                include: Vec::new(),
                notes: String::new(),
                reason: "AI returned non-JSON text; using plain text reply".to_string(),
                source: "ai-text".to_string(),
            },
        );
    };
    let reply = parsed
        .get("reply")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let action = parsed
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase();
    let action = if matches!(
        action.as_str(),
        "none" | "inventory" | "advise" | "organize"
    ) {
        action
    } else {
        "none".to_string()
    };
    (
        reply,
        AiParsedFeedback {
            action,
            action_arg: parsed
                .get("action_arg")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            exclude: string_list(parsed.get("exclude")),
            include: string_list(parsed.get("include")),
            notes: parsed
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            reason: parsed
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            source: "ai".to_string(),
        },
    )
}

pub fn apply_feedback(prefs: &mut AiPrefs, parsed: &AiParsedFeedback) {
    for value in &parsed.exclude {
        let trimmed = value.trim();
        if !trimmed.is_empty() && !prefs.exclude.iter().any(|existing| existing == trimmed) {
            prefs.exclude.push(trimmed.to_string());
        }
    }
    if !parsed.include.is_empty() {
        let mut include = Vec::new();
        let mut seen = BTreeSet::new();
        for value in &parsed.include {
            let trimmed = value.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                include.push(trimmed.to_string());
            }
        }
        prefs.include = include;
    }
    if !parsed.notes.trim().is_empty() {
        prefs.notes = parsed.notes.trim().to_string();
    }
}

pub fn tool_call_arguments(raw: &str) -> Result<BTreeMap<String, Value>, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|_| {
        AppError::new(
            sms_contracts::ErrorCode::InvalidArgument,
            "AI tool call arguments are not valid JSON",
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        AppError::new(
            sms_contracts::ErrorCode::InvalidArgument,
            "AI tool call arguments must be a JSON object",
        )
    })?;
    Ok(object
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect())
}

pub type SharedToolHost = Arc<dyn AiToolHost>;
pub type SharedContextSource = Arc<dyn AdvisorContextSource>;
pub type SharedMarketSource = Arc<dyn AdvisorMarketSource>;
