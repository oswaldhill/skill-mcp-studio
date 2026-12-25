use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use sms_contracts::commands::GetPriorityQueueRequest;
use sms_contracts::snapshot::{ManagementSnapshot, PriorityItem, PriorityQueue};
use sms_contracts::{AppError, AuditFinding, DiagnosticCheck, ErrorCode, SkillLinkForm};

#[derive(Debug, Clone, Default)]
pub struct PriorityCache {
    pub audit_findings: Vec<AuditFinding>,
    pub diagnostics: Vec<DiagnosticCheck>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PriorityCandidate {
    pub fixable: bool,
    pub item: PriorityItem,
}

pub fn priority_candidates(
    snapshot: &ManagementSnapshot,
    cache: &PriorityCache,
) -> Vec<PriorityCandidate> {
    let english = sms_config::is_english(&snapshot.settings.language);
    let pick = |zh: &'static str, en: &'static str| if english { en } else { zh };
    let mut candidates: BTreeMap<String, PriorityCandidate> = BTreeMap::new();

    for client in &snapshot.mcp.clients {
        if !client.missing_attach.is_empty() {
            insert(
                &mut candidates,
                PriorityCandidate {
                    fixable: true,
                    item: PriorityItem {
                        action: pick("前往 MCP 页修复挂载", "Go to MCP page to repair mounts")
                            .to_string(),
                        area: "mcp".to_string(),
                        id: format!("mcp-missing:{}", client.name),
                        severity: "high".to_string(),
                        target: client.missing_attach.join(", "),
                        title: if english {
                            format!("Complete MCP mounts for {}", client.name)
                        } else {
                            format!("补全 {} 的 MCP 挂载", client.name)
                        },
                    },
                },
            );
        }
        if !client.undeclared_attach.is_empty() {
            insert(
                &mut candidates,
                PriorityCandidate {
                    fixable: true,
                    item: PriorityItem {
                        action: pick("前往 MCP 页确认挂载", "Go to MCP page to confirm mounts")
                            .to_string(),
                        area: "mcp".to_string(),
                        id: format!("mcp-undeclared:{}", client.name),
                        severity: "medium".to_string(),
                        target: client.undeclared_attach.join(", "),
                        title: if english {
                            format!("Review undeclared MCP mounts for {}", client.name)
                        } else {
                            format!("核对 {} 的未声明 MCP 挂载", client.name)
                        },
                    },
                },
            );
        }
    }

    for client in &snapshot.skills.clients_states {
        if matches!(
            client.skill_link_form,
            SkillLinkForm::Mixed | SkillLinkForm::Unknown
        ) {
            insert(
                &mut candidates,
                PriorityCandidate {
                    fixable: true,
                    item: PriorityItem {
                        action: pick(
                            "前往 Skills 页检查链接形态",
                            "Go to Skills page to inspect link form",
                        )
                        .to_string(),
                        area: "skills".to_string(),
                        id: format!("skills-links:{}", client.name),
                        severity: "high".to_string(),
                        target: link_form_label(client.skill_link_form).to_string(),
                        title: if english {
                            format!("Fix Skills link form for {}", client.name)
                        } else {
                            format!("修复 {} 的 Skills 链接形态", client.name)
                        },
                    },
                },
            );
        }
    }

    for agent in &snapshot.agents {
        if !agent.installed && agent.install_state == "config_only" {
            insert(
                &mut candidates,
                PriorityCandidate {
                    fixable: true,
                    item: PriorityItem {
                        action: pick(
                            "前往客户端页确认安装状态",
                            "Go to Clients page to confirm installation state",
                        )
                        .to_string(),
                        area: "agents".to_string(),
                        id: format!("agent-config-only:{}", agent.name),
                        severity: "medium".to_string(),
                        target: agent.install_state.clone(),
                        title: if english {
                            format!(
                                "Confirm installation or clean residual config for {}",
                                agent.name
                            )
                        } else {
                            format!("确认 {} 的安装或清理残留配置", agent.name)
                        },
                    },
                },
            );
        }
    }

    if snapshot.dsh.summary.broken > 0 {
        insert(
            &mut candidates,
            PriorityCandidate {
                fixable: true,
                item: PriorityItem {
                    action: pick(
                        "前往 DSH 页检查 profile",
                        "Go to DSH page to inspect profiles",
                    )
                    .to_string(),
                    area: "dsh".to_string(),
                    id: "dsh-broken".to_string(),
                    severity: "high".to_string(),
                    target: snapshot.dsh.summary.broken.to_string(),
                    title: pick("修复 DSH 插件损坏", "Fix broken DSH plugins").to_string(),
                },
            },
        );
    }

    for probe in &snapshot.mcp.endpoint_status {
        if probe.state == "failed" && probe.checked_at.is_some() {
            insert(
                &mut candidates,
                PriorityCandidate {
                    fixable: true,
                    item: PriorityItem {
                        action: pick("前往 MCP 页重新探活", "Go to MCP page to re-probe")
                            .to_string(),
                        area: "mcp".to_string(),
                        id: format!("endpoint-probe:{}", probe.key),
                        severity: "low".to_string(),
                        target: probe.key.clone(),
                        title: if english {
                            format!("Re-probe endpoint {}", probe.name)
                        } else {
                            format!("重新探活端点 {}", probe.name)
                        },
                    },
                },
            );
        }
    }

    for finding in &cache.audit_findings {
        let severity = normalize_severity(&finding.severity);
        if matches!(
            finding.severity.to_ascii_lowercase().as_str(),
            "ok" | "info"
        ) {
            continue;
        }
        insert(
            &mut candidates,
            PriorityCandidate {
                fixable: finding.fixable,
                item: PriorityItem {
                    action: if finding.fixable {
                        pick("前往审计详情修复", "Go to audit details to fix").to_string()
                    } else {
                        pick("查看审计详情", "View audit details").to_string()
                    },
                    area: audit_area(&finding.layer).to_string(),
                    id: format!("audit:{}", finding.id),
                    severity: severity.to_string(),
                    target: finding.detail.clone(),
                    title: finding.title.clone(),
                },
            },
        );
    }

    for check in &cache.diagnostics {
        let severity = match check.level.as_str() {
            "fail" => "high",
            "warn" | "unverified" => "medium",
            "ok" | "skipped" => continue,
            _ => "medium",
        };
        insert(
            &mut candidates,
            PriorityCandidate {
                fixable: check.fixable,
                item: PriorityItem {
                    action: if check.fixable {
                        pick(
                            "前往诊断页处理并复验",
                            "Go to Diagnostics page to fix and re-verify",
                        )
                        .to_string()
                    } else {
                        pick("查看诊断报告", "View diagnostic report").to_string()
                    },
                    area: diagnostic_area(&check.id).to_string(),
                    id: format!("diag:{}", check.id),
                    severity: severity.to_string(),
                    target: check.detail.clone(),
                    title: check.title.clone(),
                },
            },
        );
    }

    let mut items: Vec<PriorityCandidate> = candidates.into_values().collect();
    items.sort_by(|left, right| {
        severity_rank(&left.item.severity)
            .cmp(&severity_rank(&right.item.severity))
            .then_with(|| right.fixable.cmp(&left.fixable))
            .then_with(|| left.item.area.cmp(&right.item.area))
            .then_with(|| left.item.id.cmp(&right.item.id))
    });
    items
}

pub fn build_priority_queue(snapshot: &ManagementSnapshot, cache: &PriorityCache) -> PriorityQueue {
    build_priority_queue_at(snapshot, cache, snapshot.generated_at)
}

pub fn build_priority_queue_at(
    snapshot: &ManagementSnapshot,
    cache: &PriorityCache,
    generated_at: DateTime<Utc>,
) -> PriorityQueue {
    PriorityQueue {
        generated_at,
        items: priority_candidates(snapshot, cache)
            .into_iter()
            .map(|candidate| candidate.item)
            .collect(),
    }
}

pub fn get_priority_queue(
    snapshot: &ManagementSnapshot,
    cache: &PriorityCache,
    request: &GetPriorityQueueRequest,
) -> Result<PriorityQueue, AppError> {
    if let Some(profile) = request
        .profile
        .as_deref()
        .filter(|profile| !profile.trim().is_empty())
    {
        if profile != snapshot.active_profile {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("profile {profile:?} is not present in the cached snapshot"),
            ));
        }
    }
    Ok(build_priority_queue(snapshot, cache))
}

fn insert(candidates: &mut BTreeMap<String, PriorityCandidate>, candidate: PriorityCandidate) {
    let replace = match candidates.get(&candidate.item.id) {
        None => true,
        Some(existing) => {
            severity_rank(&candidate.item.severity) < severity_rank(&existing.item.severity)
                || (severity_rank(&candidate.item.severity)
                    == severity_rank(&existing.item.severity)
                    && candidate.fixable
                    && !existing.fixable)
        }
    };
    if replace {
        candidates.insert(candidate.item.id.clone(), candidate);
    }
}

fn severity_rank(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "critical" => 0,
        "high" | "error" => 1,
        "medium" | "warning" | "warn" => 2,
        "low" => 3,
        _ => 4,
    }
}

fn normalize_severity(severity: &str) -> &'static str {
    match severity.to_ascii_lowercase().as_str() {
        "critical" => "high",
        "high" | "error" => "high",
        "medium" | "warning" | "warn" => "medium",
        _ => "low",
    }
}

fn audit_area(layer: &str) -> &'static str {
    let layer = layer.to_ascii_lowercase();
    if layer.contains("mcp") {
        "mcp"
    } else if layer.contains("skill") {
        "skills"
    } else if layer.contains("agent") || layer.contains("client") {
        "agents"
    } else if layer.contains("dsh") {
        "dsh"
    } else {
        "overview"
    }
}

fn diagnostic_area(id: &str) -> &'static str {
    if id.starts_with("cfg.") || id.starts_with("ai.") || id.starts_with("env.") {
        "settings"
    } else {
        "overview"
    }
}

fn link_form_label(form: SkillLinkForm) -> &'static str {
    match form {
        SkillLinkForm::PerSkill => "per_skill",
        SkillLinkForm::Root => "root",
        SkillLinkForm::Mixed => "mixed",
        SkillLinkForm::Unknown => "unknown",
        SkillLinkForm::NotApplicable => "n/a",
    }
}
