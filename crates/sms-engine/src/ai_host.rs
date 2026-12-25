//! AI tool host and advisor data source adapters.
//!
//! Every tool invocation is authorized through `sms-ai`'s `ToolRegistry`,
//! routed to the owning domain service in `ServiceCore`, and executed with the
//! injected foundation ports. Write operations return the domain's real
//! `OperationReceipt`; network operations re-verify their confirmed egress
//! consent and request hash before touching a network port.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
use sms_ai::{
    fetch_url_with_http, hash_canonical_arguments, read_local_file, AdvisorContextSource,
    AdvisorMarketSource, AiToolHost, CallerContext, ConfirmationStore, ConfirmedTool,
    EgressPendingStore, EgressReceiptBuilder, FetchOptions, ToolRegistry, ToolSpec,
};
use sms_contracts::*;
use sms_foundation::{sha256_bytes, CancellationToken};
use url::Url;

use crate::services::{blocked, execution, invalid, make_receipt, verification_for, ServiceCore};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 50;

pub(crate) struct ToolExecutionOutcome {
    pub(crate) result: Result<AiToolResult, AppError>,
    pub(crate) egress_receipt: Option<AiEgressReceipt>,
}

/// Real `AiToolHost` plus the inventory and market ports consumed by
/// `sms-ai::NetworkGate`.
pub struct AiHost {
    core: Arc<ServiceCore>,
    confirmations: Arc<ConfirmationStore>,
    pending_egress: Arc<EgressPendingStore>,
    confirm_lock: Mutex<()>,
}

impl AiHost {
    pub(crate) fn new(
        core: Arc<ServiceCore>,
        confirmations: Arc<ConfirmationStore>,
        pending_egress: Arc<EgressPendingStore>,
    ) -> Self {
        Self {
            core,
            confirmations,
            pending_egress,
            confirm_lock: Mutex::new(()),
        }
    }

    fn authorize(
        &self,
        tool: &str,
        arguments: &BTreeMap<String, Value>,
    ) -> Result<&'static ToolSpec, AppError> {
        let config = self.core.ai_configs.load()?;
        ToolRegistry::authorize_invocation(tool, arguments, &config.permissions, &self.core.paths)
    }

    fn verify_egress_consent(
        consent: &AiEgressConsent,
        spec: &ToolSpec,
        arguments: &BTreeMap<String, Value>,
        session_id: &str,
        require_confirmed: bool,
    ) -> Result<(), AppError> {
        if consent.kind != AiEgressKind::Tool
            || consent.session_id != session_id
            || consent.tools.len() != 1
            || consent.tools[0] != spec.name
            || consent.network_targets.is_empty()
        {
            return Err(blocked(
                "egress consent does not match this tool invocation",
            ));
        }
        if require_confirmed && consent.confirmed_at.is_none() {
            return Err(blocked("egress consent has not been confirmed"));
        }
        let args_hash = hash_canonical_arguments(arguments);
        let material = format!(
            "tool\n{}\n{}\n{}\n{}",
            spec.name,
            args_hash,
            consent.network_targets.join("\n"),
            session_id
        );
        if sha256_bytes(material.as_bytes()) != consent.request_hash {
            return Err(blocked(
                "egress consent request hash does not match the tool arguments",
            ));
        }
        Ok(())
    }

    /// Execute an already-confirmed tool. `NetworkGate::confirm_tool` has
    /// atomically consumed the one-shot confirmation and tool egress consent;
    /// this method re-verifies the confirmed consent and request hash.
    pub(crate) async fn execute_confirmed_outcome(
        &self,
        confirmed: ConfirmedTool,
        cancel: CancellationToken,
    ) -> ToolExecutionOutcome {
        if confirmed.dry_run {
            return ToolExecutionOutcome {
                result: Err(invalid("dry-run confirmed tools must not be executed")),
                egress_receipt: None,
            };
        }
        if cancel.is_cancelled() {
            return ToolExecutionOutcome {
                result: Err(execution("AI tool execution cancelled")),
                egress_receipt: None,
            };
        }
        let spec = match self.authorize(&confirmed.tool, &confirmed.arguments) {
            Ok(spec) => spec,
            Err(error) => {
                return ToolExecutionOutcome {
                    result: Err(error),
                    egress_receipt: None,
                };
            }
        };
        if spec.requires_modifications {
            if let Err(error) = self.core.ensure_writable() {
                return ToolExecutionOutcome {
                    result: Err(error),
                    egress_receipt: None,
                };
            }
        }
        if confirmed.expires_at <= self.core.clock.now() {
            return ToolExecutionOutcome {
                result: Err(blocked("confirmation has expired")),
                egress_receipt: None,
            };
        }
        if spec.requires_network {
            let Some(consent) = confirmed.egress_consent.as_ref() else {
                return ToolExecutionOutcome {
                    result: Err(blocked("matching egress consent is required")),
                    egress_receipt: None,
                };
            };
            if let Err(error) = Self::verify_egress_consent(
                consent,
                spec,
                &confirmed.arguments,
                &confirmed.caller.session_id,
                true,
            ) {
                return ToolExecutionOutcome {
                    result: Err(error),
                    egress_receipt: None,
                };
            }
        } else if confirmed.egress_consent.is_some() {
            return ToolExecutionOutcome {
                result: Err(blocked("unexpected egress consent for this tool")),
                egress_receipt: None,
            };
        }

        let mut receipt_builder = confirmed
            .egress_consent
            .as_ref()
            .map(EgressReceiptBuilder::from_consent);
        if let Some(builder) = receipt_builder.as_mut() {
            builder.add_confirmation(
                spec.name,
                AiConfirmationState::Consumed,
                confirmed
                    .egress_consent
                    .as_ref()
                    .map(|consent| consent.expires_at),
            );
            builder.add_tool_proposed(spec.name);
        }

        let result = self
            .dispatch(
                spec,
                confirmed.arguments.clone(),
                &confirmed.caller.session_id,
                confirmed.egress_consent.as_ref(),
                cancel,
            )
            .await;
        if let Some(builder) = receipt_builder.as_mut() {
            if result.as_ref().is_ok_and(|result| result.ok) {
                builder.add_tool_executed(spec.name);
            }
        }
        ToolExecutionOutcome {
            result,
            egress_receipt: receipt_builder.map(EgressReceiptBuilder::build),
        }
    }

    pub async fn execute_confirmed(
        &self,
        confirmed: ConfirmedTool,
        cancel: CancellationToken,
    ) -> Result<AiToolResult, AppError> {
        self.execute_confirmed_outcome(confirmed, cancel)
            .await
            .result
    }

    async fn dispatch(
        &self,
        spec: &ToolSpec,
        arguments: BTreeMap<String, Value>,
        session_id: &str,
        egress_consent: Option<&AiEgressConsent>,
        cancel: CancellationToken,
    ) -> Result<AiToolResult, AppError> {
        if cancel.is_cancelled() {
            return Err(execution("AI tool execution cancelled"));
        }
        if spec.requires_network {
            let consent =
                egress_consent.ok_or_else(|| blocked("matching egress consent is required"))?;
            Self::verify_egress_consent(consent, spec, &arguments, session_id, true)?;
        } else if egress_consent.is_some() {
            return Err(blocked("unexpected egress consent for this tool"));
        }
        let core = self.core.clone();
        match spec.name {
            "list_skills" => {
                let keyword = optional_string(&arguments, "keyword")?.map(str::to_ascii_lowercase);
                let view = core.list_skills(&ListSkillsRequest {
                    client: None,
                    profile: None,
                })?;
                let skills: Vec<SkillRow> = view
                    .skills
                    .into_iter()
                    .filter(|skill| {
                        keyword.as_ref().is_none_or(|needle| {
                            skill.name.to_ascii_lowercase().contains(needle)
                                || skill
                                    .description
                                    .as_deref()
                                    .unwrap_or_default()
                                    .to_ascii_lowercase()
                                    .contains(needle)
                        })
                    })
                    .collect();
                value_result(&json!({
                    "skills": skills,
                    "total": skills.len(),
                    "unified_dir": view.unified_dir,
                }))
            }
            "skill_detail" => {
                let requested = optional_string_array(&arguments, "names")?.unwrap_or_default();
                let wanted: BTreeSet<String> = requested
                    .into_iter()
                    .map(|name| name.to_ascii_lowercase())
                    .collect();
                let view = core.list_skills(&ListSkillsRequest {
                    client: None,
                    profile: None,
                })?;
                let skills: Vec<SkillRow> = view
                    .skills
                    .into_iter()
                    .filter(|skill| {
                        wanted.is_empty() || wanted.contains(&skill.name.to_ascii_lowercase())
                    })
                    .collect();
                value_result(&json!({"skills": skills, "total": skills.len()}))
            }
            "list_clients" => {
                let view = core.list_skills(&ListSkillsRequest {
                    client: None,
                    profile: None,
                })?;
                value_result(&json!({"clients": view.clients}))
            }
            "list_endpoints" => value_result(&core.list_endpoints()?),
            "list_dsh_plugins" => {
                value_result(&core.get_dsh_plugins(&DshListRequest { profile: None })?)
            }
            "list_git_sources" => value_result(&core.list_git_sources().await?),
            "list_backups" => value_result(&core.data_recovery_overview()?),
            "diagnose" => {
                value_result(&core.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() }))
            }
            "get_settings" => {
                let settings = core.get_settings()?;
                let ai_config = core.ai_configs.load()?;
                value_result(&json!({
                    "settings": settings,
                    "ai_permissions": ai_config.permissions,
                }))
            }
            "read_file" => {
                let path = required_string(&arguments, "path")?;
                let max_bytes = optional_u64(&arguments, "max_bytes")?;
                let config = core.ai_configs.load()?;
                let file = read_local_file(path, max_bytes, &config.permissions, &core.paths)?;
                value_result(&file)
            }
            "fetch_url" => {
                let url = required_string(&arguments, "url")?;
                let offset = optional_u64(&arguments, "offset")?
                    .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
                    .unwrap_or(0);
                let options = FetchOptions {
                    offset,
                    ..FetchOptions::default()
                };
                let page =
                    fetch_url_with_http(core.fetch_http.as_ref(), url, options, cancel).await?;
                value_result(&page)
            }
            "search_market" => {
                let query = required_string(&arguments, "query")?;
                let limit = optional_u64(&arguments, "limit")?
                    .map(|value| usize::try_from(value).unwrap_or(MAX_SEARCH_LIMIT))
                    .unwrap_or(DEFAULT_SEARCH_LIMIT)
                    .clamp(1, MAX_SEARCH_LIMIT);
                let mut page = core
                    .search_skill_market(
                        &SearchSkillMarketRequest {
                            owner: None,
                            query: query.to_string(),
                        },
                        cancel,
                    )
                    .await?;
                page.results.truncate(limit);
                value_result(&page)
            }
            "check_updates" => {
                let check = core
                    .check_market_updates(&CheckMarketUpdatesRequest { force: false }, cancel)
                    .await?;
                value_result(&check)
            }
            "test_endpoint" => {
                let key = required_string(&arguments, "key")?;
                let result = core.test_saved_endpoint(key, cancel, None).await?;
                let ok =
                    result.error.is_none() && !matches!(result.state.as_str(), "error" | "failed");
                let error = result
                    .error
                    .as_ref()
                    .map(|message| AppError::new(ErrorCode::NetworkError, message.clone()));
                Ok(AiToolResult {
                    error,
                    ok,
                    output: to_value(&result)?,
                    receipt: None,
                })
            }
            "upgrade_skills" => {
                let names = required_string_array(&arguments, "names")?;
                let receipt = core
                    .upgrade_market_skill(
                        &UpgradeMarketSkillRequest {
                            dry_run: false,
                            names,
                            yes: true,
                        },
                        cancel,
                    )
                    .await?;
                receipt_result(receipt)
            }
            "install_skill" => {
                let package = required_string(&arguments, "package")?;
                let receipt = core
                    .install_market_skill(
                        &InstallMarketSkillRequest {
                            dry_run: false,
                            skills: Vec::new(),
                            source: package.to_string(),
                            yes: true,
                        },
                        cancel,
                    )
                    .await?;
                receipt_result(receipt)
            }
            "fix_skill_links" => {
                let receipt = core.fix_skill_links(&FixSkillLinksRequest {
                    client: None,
                    dry_run: false,
                })?;
                receipt_result(receipt)
            }
            "add_client" => {
                let name = required_string(&arguments, "name")?;
                let receipt = core.add_client(&AddClientRequest {
                    app_bundles: Vec::new(),
                    client_type: None,
                    commands: Vec::new(),
                    config_path: None,
                    config_paths: Vec::new(),
                    dry_run: false,
                    mcp_attach: Vec::new(),
                    mcp_format: None,
                    mcp_key_path: Vec::new(),
                    name: name.to_string(),
                    scan_dir: None,
                    skills_path: None,
                })?;
                receipt_result(receipt)
            }
            "add_endpoint" => {
                let key = required_string(&arguments, "key")?;
                let url = required_string(&arguments, "url")?;
                let name = optional_string(&arguments, "name")?
                    .unwrap_or(key)
                    .to_string();
                let receipt = core.add_endpoint(&UpsertEndpointRequest {
                    dry_run: false,
                    input: EndpointInput {
                        args: Vec::new(),
                        auth_env: None,
                        auth_file: None,
                        auth_keychain: None,
                        auth_keychain_account: None,
                        auth_mode: None,
                        auth_token: None,
                        command: None,
                        key: key.to_string(),
                        legacy_names: Vec::new(),
                        mcp_attach: Vec::new(),
                        name,
                        required_yaml: None,
                        transport: "streamable-http".to_string(),
                        url: Some(url.to_string()),
                    },
                })?;
                receipt_result(receipt)
            }
            "attach_endpoints" => {
                let keys = required_string_array(&arguments, "keys")?;
                let client = optional_string(&arguments, "client")?;
                let clients = match client {
                    Some(client) => vec![client.to_string()],
                    None => {
                        let workspace = core.get_mcp_workspace(&WorkspaceRequest {
                            discover: false,
                            profile: None,
                        })?;
                        workspace
                            .clients
                            .into_iter()
                            .filter(|client| client.supports_mcp)
                            .map(|client| client.name)
                            .collect()
                    }
                };
                if clients.is_empty() {
                    return Err(invalid("no MCP-capable client is registered"));
                }
                let mut receipts = Vec::new();
                let mut outputs = Vec::new();
                for client in clients {
                    let attachment = core.attach_endpoints(&AttachRequest {
                        client,
                        dry_run: false,
                        endpoint_keys: keys.clone(),
                    })?;
                    receipts.push(attachment.receipt.clone());
                    outputs.push(to_value(&attachment)?);
                }
                let receipt = combine_receipts("mcp.attach_endpoints", receipts);
                Ok(AiToolResult {
                    error: None,
                    ok: !matches!(receipt.status, ReceiptStatus::Failed),
                    output: json!({"attachments": outputs}),
                    receipt: Some(receipt),
                })
            }
            "fix_mcp" => {
                let receipt = core.fix_mcp(&FixRequest {
                    client: None,
                    dry_run: false,
                })?;
                receipt_result(receipt)
            }
            "install_dsh_plugin" => {
                let name = required_string(&arguments, "name")?;
                let profile = resolve_dsh_profile(&core, optional_string(&arguments, "profile")?)?;
                let receipt = core
                    .install_dsh_plugin(
                        &InstallDshRequest {
                            dry_run: false,
                            name: name.to_string(),
                            profile,
                        },
                        cancel,
                    )
                    .await?;
                receipt_result(receipt)
            }
            "clone_git_source" => {
                let url = required_string(&arguments, "url")?;
                let branch = optional_string(&arguments, "branch")?.map(str::to_string);
                let receipt = core
                    .clone_git_source(&CloneGitSourceRequest {
                        branch,
                        dry_run: false,
                        target: None,
                        url: url.to_string(),
                    })
                    .await?;
                receipt_result(receipt)
            }
            "pull_git_sources" => {
                let result = core
                    .pull_git_sources(&PullGitSourcesRequest {
                        dry_run: false,
                        id: None,
                        merge: false,
                    })
                    .await?;
                let receipt = result.receipt.clone();
                let ok = result.summary.failed == 0
                    && receipt
                        .as_ref()
                        .is_none_or(|receipt| !matches!(receipt.status, ReceiptStatus::Failed));
                let error = (!ok).then(|| execution("one or more git sources failed to pull"));
                Ok(AiToolResult {
                    error,
                    ok,
                    output: to_value(&result)?,
                    receipt,
                })
            }
            "backup_skill" => {
                let skill = required_string(&arguments, "name")?;
                let receipt = core.backup_skill(&BackupSkillRequest {
                    dry_run: false,
                    skill: skill.to_string(),
                })?;
                receipt_result(receipt)
            }
            "set_setting" => {
                let key = required_string(&arguments, "key")?;
                let value = required_string(&arguments, "value")?;
                let receipt = set_whitelisted_setting(&core, key, value)?;
                receipt_result(receipt)
            }
            "remove_skills" => {
                let names = required_string_array(&arguments, "names")?;
                let mut receipts = Vec::new();
                for name in &names {
                    match core.uninstall_skill(&UninstallSkillRequest {
                        dry_run: false,
                        skill: name.clone(),
                    }) {
                        Ok(receipt) => receipts.push(receipt),
                        Err(error) => {
                            let receipt = receipts.last().cloned().unwrap_or_else(|| {
                                make_receipt(
                                    "remove_skills",
                                    vec![name.clone()],
                                    ReceiptStatus::Failed,
                                    false,
                                    None,
                                    Sensitivity::Internal,
                                    Some(error.clone()),
                                    core.clock.now(),
                                )
                            });
                            return Ok(AiToolResult {
                                error: Some(error),
                                ok: false,
                                output: json!({"removed": names, "completed": receipts.len()}),
                                receipt: Some(receipt),
                            });
                        }
                    }
                }
                let receipt = combine_receipts("remove_skills", receipts);
                Ok(AiToolResult {
                    error: None,
                    ok: true,
                    output: json!({"removed": names, "receipt": receipt}),
                    receipt: Some(receipt),
                })
            }
            "restore_skill" => {
                let name = required_string(&arguments, "name")?;
                let requested_id = optional_string(&arguments, "backup_id")?;
                let (backup_id, source_kind) =
                    resolve_skill_restore_target(&core, name, requested_id)?;
                let restored = core.restore_backup(&RestoreBackupRequest {
                    backup_id,
                    dry_run: false,
                    source_kind,
                    target_name: Some(name.to_string()),
                })?;
                let receipt = restored.receipt.clone();
                let ok = !matches!(receipt.status, ReceiptStatus::Failed);
                Ok(AiToolResult {
                    error: (!ok).then(|| execution("skill restore failed")),
                    ok,
                    output: to_value(&restored)?,
                    receipt: Some(receipt),
                })
            }
            "remove_client" => {
                let name = required_string(&arguments, "name")?;
                let receipt = core.remove_client(&RemoveClientRequest {
                    dry_run: false,
                    name: name.to_string(),
                })?;
                receipt_result(receipt)
            }
            "remove_endpoint" => {
                let key = required_string(&arguments, "key")?;
                let receipt = core.remove_endpoint(&RemoveEndpointRequest {
                    dry_run: false,
                    key: key.to_string(),
                })?;
                receipt_result(receipt)
            }
            "uninstall_dsh_plugin" => {
                let name = required_string(&arguments, "name")?;
                let profile = required_string(&arguments, "profile")?;
                let receipt = core
                    .uninstall_dsh_plugin(
                        &UninstallDshRequest {
                            dry_run: false,
                            name: name.to_string(),
                            profile: profile.to_string(),
                        },
                        cancel,
                    )
                    .await?;
                receipt_result(receipt)
            }
            other => Err(blocked(format!("unknown AI tool is denied: {other}"))),
        }
        .map(|mut result| {
            if result.receipt.is_none() && spec.requires_modifications {
                result.ok = false;
                result.error = Some(execution(
                    "write tool completed without a real operation receipt",
                ));
            }
            result
        })
    }
}

#[async_trait]
impl AiToolHost for AiHost {
    async fn execute(&self, request: AiToolRequest) -> Result<AiToolResult, AppError> {
        if request.session_id.trim().is_empty() {
            return Err(invalid("AI tool execution requires a session id"));
        }
        let spec = self.authorize(&request.tool, &request.arguments)?;
        if !spec.requires_confirmation {
            if request.confirmation_id.is_some() || request.consent_id.is_some() {
                return Err(blocked(
                    "local read-only tools do not accept confirmation credentials",
                ));
            }
            let result = self
                .dispatch(
                    spec,
                    request.arguments,
                    &request.session_id,
                    None,
                    CancellationToken::new(),
                )
                .await?;
            return Ok(result);
        }

        let confirmation_id = request
            .confirmation_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| blocked("backend confirmation_id is required"))?;
        if spec.requires_modifications {
            self.core.ensure_writable()?;
        }
        let caller = CallerContext::session_only(request.session_id.clone());
        let _guard = self
            .confirm_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let preview = self.confirmations.preview(confirmation_id, &caller)?;
        if preview.tool != spec.name {
            return Err(blocked("confirmation does not match the requested tool"));
        }
        self.confirmations.validate_arguments(
            confirmation_id,
            &caller,
            spec.name,
            &request.arguments,
        )?;
        let args_hash = hash_canonical_arguments(&request.arguments);
        let egress_consent = if spec.requires_network {
            let consent_id = request
                .consent_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| blocked("matching egress consent_id is required"))?;
            if preview.egress_consent_id.as_deref() != Some(consent_id) {
                return Err(blocked("confirmation is not bound to this egress consent"));
            }
            self.pending_egress.validate_tool_consent(
                consent_id,
                spec.name,
                &args_hash,
                &request.session_id,
            )?;
            Some(consent_id.to_string())
        } else {
            if request.consent_id.is_some() || preview.egress_consent_id.is_some() {
                return Err(blocked("unexpected egress consent for this tool"));
            }
            None
        };

        let consumed =
            self.confirmations
                .consume(confirmation_id, &caller, egress_consent.as_deref())?;
        let egress = match egress_consent.as_deref() {
            Some(consent_id) => Some(self.pending_egress.consume_tool_consent(
                consent_id,
                spec.name,
                &hash_canonical_arguments(&consumed.arguments),
                &request.session_id,
                false,
            )?),
            None => None,
        };
        let confirmed = ConfirmedTool {
            dry_run: false,
            tool: consumed.tool,
            arguments: consumed.arguments,
            caller,
            egress_consent: egress,
            expires_at: consumed.expires_at,
        };
        drop(_guard);
        self.execute_confirmed_outcome(confirmed, CancellationToken::new())
            .await
            .result
    }
}

#[async_trait]
impl AdvisorContextSource for AiHost {
    async fn collect_inventory(&self) -> Result<AdvisorInventory, AppError> {
        let snapshot = self.core.get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })?;
        let skills_view = self.core.list_skills(&ListSkillsRequest {
            client: None,
            profile: None,
        })?;
        let total_clients = snapshot.skills.clients_states.len();
        let clients = snapshot
            .agents
            .iter()
            .map(|agent| AdvisorClientSummary {
                installed: agent.installed,
                mcp_client: agent.supports_mcp,
                name: agent.name.clone(),
                skill_count: skills_view
                    .skills
                    .iter()
                    .filter(|skill| {
                        skill
                            .enabled_clients
                            .iter()
                            .any(|client| client.eq_ignore_ascii_case(&agent.name))
                    })
                    .count(),
            })
            .collect();
        let dsh_profiles = snapshot
            .dsh
            .profiles
            .iter()
            .map(|profile| AdvisorDshProfileSummary {
                broken_count: profile.broken_count,
                name: profile.name.clone(),
                plugin_count: profile.plugin_count,
            })
            .collect();
        let endpoints = snapshot
            .mcp
            .endpoints
            .iter()
            .map(|endpoint| AdvisorEndpointSummary {
                attached_clients: snapshot
                    .mcp
                    .clients
                    .iter()
                    .filter(|client| {
                        client
                            .observed_attach
                            .iter()
                            .any(|key| key == &endpoint.key)
                    })
                    .count(),
                key: endpoint.key.clone(),
                name: endpoint.name.clone(),
                url_host: endpoint
                    .url
                    .as_deref()
                    .and_then(|raw| Url::parse(raw).ok())
                    .and_then(|url| url.host_str().map(str::to_string))
                    .unwrap_or_default(),
            })
            .collect();
        let skills = skills_view
            .skills
            .iter()
            .map(|skill| AdvisorSkillSummary {
                description: skill.description.clone().unwrap_or_default(),
                enabled_clients: skill.enabled_clients.len(),
                name: skill.name.clone(),
                total_clients,
            })
            .collect();
        Ok(AdvisorInventory {
            clients,
            dsh_profiles,
            endpoints,
            generated_at: snapshot.generated_at,
            skills,
        })
    }
}

#[async_trait]
impl AdvisorMarketSource for AiHost {
    async fn search_market(&self, query: &str) -> Result<Vec<AdvisorMarketCandidate>, AppError> {
        let report = self
            .core
            .skill_market
            .search(query, None, &CancellationToken::new())
            .await?;
        let installed: BTreeSet<String> = sms_skills::market::list_installed(&self.core.paths)
            .map(|report| {
                report
                    .installed
                    .into_iter()
                    .filter(|row| row.on_disk)
                    .map(|row| row.name)
                    .collect()
            })
            .unwrap_or_default();
        Ok(report
            .results
            .into_iter()
            .map(|result| {
                let tail = result.package.rsplit('/').next().unwrap_or(&result.package);
                let name = tail
                    .rsplit_once('@')
                    .map(|(_, skill)| skill)
                    .unwrap_or(tail)
                    .to_string();
                AdvisorMarketCandidate {
                    description: None,
                    installed: installed.contains(&name),
                    latest_version: None,
                    name,
                    source: "skills.sh".to_string(),
                    url: result.url.unwrap_or_default(),
                }
            })
            .collect())
    }
}

fn required_string<'a>(
    arguments: &'a BTreeMap<String, Value>,
    key: &str,
) -> Result<&'a str, AppError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid(format!("missing required argument '{key}'")))
}

fn optional_string<'a>(
    arguments: &'a BTreeMap<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, AppError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value)),
        Some(_) => Err(invalid(format!(
            "argument '{key}' must be a non-empty string"
        ))),
    }
}

fn required_string_array(
    arguments: &BTreeMap<String, Value>,
    key: &str,
) -> Result<Vec<String>, AppError> {
    let values = optional_string_array(arguments, key)?
        .ok_or_else(|| invalid(format!("missing required argument '{key}'")))?;
    if values.is_empty() {
        return Err(invalid(format!("argument '{key}' cannot be empty")));
    }
    Ok(values)
}

fn optional_string_array(
    arguments: &BTreeMap<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, AppError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid(format!(
                        "argument '{key}' must contain only strings"
                    )));
                };
                if text.trim().is_empty() {
                    return Err(invalid(format!(
                        "argument '{key}' cannot contain empty strings"
                    )));
                }
                values.push(text.to_string());
            }
            Ok(Some(values))
        }
        Some(_) => Err(invalid(format!("argument '{key}' must be an array"))),
    }
}

fn optional_u64(arguments: &BTreeMap<String, Value>, key: &str) -> Result<Option<u64>, AppError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|number| *number > 0)
            .map(Some)
            .ok_or_else(|| invalid(format!("argument '{key}' must be a positive integer"))),
    }
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, AppError> {
    serde_json::to_value(value).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot serialize AI tool output: {error}"),
        )
    })
}

fn value_result<T: Serialize>(value: &T) -> Result<AiToolResult, AppError> {
    Ok(AiToolResult {
        error: None,
        ok: true,
        output: to_value(value)?,
        receipt: None,
    })
}

fn receipt_ok(receipt: &OperationReceipt) -> bool {
    !matches!(
        receipt.status,
        ReceiptStatus::Failed | ReceiptStatus::Blocked
    )
}

fn receipt_result(receipt: OperationReceipt) -> Result<AiToolResult, AppError> {
    let ok = receipt_ok(&receipt);
    let error = (!ok).then(|| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("operation finished with status {:?}", receipt.status),
        )
    });
    Ok(AiToolResult {
        error,
        ok,
        output: to_value(&receipt)?,
        receipt: Some(receipt),
    })
}

fn combine_receipts(action: &str, receipts: Vec<OperationReceipt>) -> OperationReceipt {
    if receipts.len() == 1 {
        return receipts.into_iter().next().expect("one receipt");
    }
    let backup = receipts.iter().find_map(|receipt| receipt.backup.clone());
    let mut targets = Vec::new();
    let mut changed = Vec::new();
    let mut items = Vec::new();
    let mut recovery = None;
    let mut sensitivity = Sensitivity::Internal;
    let mut any_succeeded = false;
    let mut all_unchanged = !receipts.is_empty();
    let mut any_failed = false;
    let mut any_blocked = false;
    for receipt in &receipts {
        targets.extend(receipt.targets.clone());
        changed.extend(receipt.changed.clone());
        items.extend(receipt.items.clone());
        if recovery.is_none() {
            recovery = receipt.recovery.clone();
        }
        if receipt.sensitivity == Sensitivity::Secret {
            sensitivity = Sensitivity::Secret;
        }
        match receipt.status {
            ReceiptStatus::Succeeded => any_succeeded = true,
            ReceiptStatus::Unchanged => {}
            ReceiptStatus::Blocked => any_blocked = true,
            ReceiptStatus::Failed | ReceiptStatus::Partial => any_failed = true,
            ReceiptStatus::Planned => {}
        }
        if receipt.status != ReceiptStatus::Unchanged {
            all_unchanged = false;
        }
    }
    let status = if any_failed {
        ReceiptStatus::Partial
    } else if any_blocked {
        ReceiptStatus::Blocked
    } else if all_unchanged {
        ReceiptStatus::Unchanged
    } else if any_succeeded {
        ReceiptStatus::Succeeded
    } else {
        ReceiptStatus::Planned
    };
    targets.sort();
    targets.dedup();
    OperationReceipt {
        action: action.to_string(),
        backup,
        changed,
        id: uuid::Uuid::new_v4().to_string(),
        items,
        occurred_at: receipts
            .first()
            .map(|receipt| receipt.occurred_at)
            .unwrap_or_else(chrono::Utc::now),
        recovery,
        sensitivity,
        status,
        targets,
        verification: verification_for(status),
    }
}

fn set_whitelisted_setting(
    core: &ServiceCore,
    key: &str,
    raw_value: &str,
) -> Result<OperationReceipt, AppError> {
    let normalized = key.trim().to_ascii_lowercase();
    let parse_bool = || -> Result<bool, AppError> {
        match raw_value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            _ => Err(invalid(format!("setting '{key}' requires a boolean value"))),
        }
    };
    match normalized.as_str() {
        "patrol_enabled" => core.set_setting(&SetSettingRequest {
            dry_run: false,
            key: "patrol_enabled".to_string(),
            value: Value::Bool(parse_bool()?),
        }),
        "patrol_interval_minutes" => {
            let minutes: u64 = raw_value
                .trim()
                .parse()
                .map_err(|_| invalid("patrol_interval_minutes requires a positive integer"))?;
            if !(1..=1_440).contains(&minutes) {
                return Err(invalid(
                    "patrol_interval_minutes must be between 1 and 1440",
                ));
            }
            core.set_setting(&SetSettingRequest {
                dry_run: false,
                key: "patrol_interval_minutes".to_string(),
                value: Value::from(minutes),
            })
        }
        "skill_usage_auto_refresh" => {
            core.set_skill_usage_auto_refresh(&SetSkillUsageAutoRefreshRequest {
                dry_run: false,
                enabled: parse_bool()?,
            })
        }
        "auto_discover" => core.set_auto_discover(&SetAutoDiscoverRequest {
            dry_run: false,
            enabled: parse_bool()?,
        }),
        "language" => core.set_language(&SetLanguageRequest {
            code: raw_value.trim().to_string(),
            dry_run: false,
        }),
        _ => Err(blocked(format!(
            "setting '{key}' is not whitelisted for AI modification"
        ))),
    }
}

fn resolve_dsh_profile(core: &ServiceCore, requested: Option<&str>) -> Result<String, AppError> {
    if let Some(profile) = requested.map(str::trim).filter(|value| !value.is_empty()) {
        return Ok(profile.to_string());
    }
    let report = core.get_dsh_plugins(&DshListRequest { profile: None })?;
    if report
        .profiles
        .iter()
        .any(|profile| profile.name == "desktop")
    {
        return Ok("desktop".to_string());
    }
    report
        .profiles
        .first()
        .map(|profile| profile.name.clone())
        .ok_or_else(|| invalid("no DSH profile is available"))
}

fn resolve_skill_restore_target(
    core: &ServiceCore,
    skill: &str,
    requested_backup_id: Option<&str>,
) -> Result<(String, BackupSourceKind), AppError> {
    if let Some(backup_id) = requested_backup_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let source_kind = if backup_id.starts_with("backup/") || backup_id.starts_with("trash/") {
            BackupSourceKind::SkillWorkspace
        } else if backup_id.contains('/') {
            BackupSourceKind::SkillBackup
        } else {
            return Err(invalid("skill backup_id is invalid"));
        };
        return Ok((backup_id.to_string(), source_kind));
    }
    let overview = core.data_recovery_overview()?;
    for entry in overview
        .skill_workspace_backups
        .iter()
        .chain(overview.skill_workspace_trash.iter())
    {
        if workspace_skill_name(&entry.backup_id)
            .is_some_and(|name| name.eq_ignore_ascii_case(skill))
        {
            return Ok((entry.backup_id.clone(), BackupSourceKind::SkillWorkspace));
        }
    }
    if let Some(entry) = overview.skill_backups.iter().find(|entry| {
        entry
            .backup_id
            .split_once('/')
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(skill))
    }) {
        return Ok((entry.backup_id.clone(), BackupSourceKind::SkillBackup));
    }
    Err(invalid(format!(
        "no backup is available for skill '{skill}'"
    )))
}

fn workspace_skill_name(backup_id: &str) -> Option<&str> {
    let (_, entry_name) = backup_id.split_once('/')?;
    let bytes = entry_name.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'-' {
            continue;
        }
        let rest = &entry_name[index + 1..];
        if index > 0
            && rest.len() >= 9
            && rest.as_bytes()[..8].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[8] == b'-'
        {
            return Some(&entry_name[..index]);
        }
    }
    for suffix in ["-backup", "-trash"] {
        if let Some(name) = entry_name.strip_suffix(suffix) {
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    Some(entry_name)
}
