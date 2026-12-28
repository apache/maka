/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::{Owner, ToolError};
use maka_agent_facts::{
    configuration::{
        CredentialState, CredentialVaultQueryResult,
        policy::{
            BakaChoiceAutoExpire, DictationProtocol, DictationTarget, ImageGenerationPolicy,
            NetworkProxy, ProxyProtocol, RuntimePolicy, ShellPreference, network_update,
        },
        quick_tools::{QuickToolsPlatform, ScreenshotInkColor, ScreenshotInkSize},
    },
    execution::SandboxMode,
};
use maka_host_runtime::application::host::remote_access::BuiltinServerSummary;
use serde::Serialize;
use std::net::IpAddr;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReadOnlySettings<'a> {
    network_proxy: ProxySummary<'a>,
    remote_access: RemoteAccessSummary,
    builtin_server: Option<BuiltinServerSummary>,
    shell: ShellSummary<'a>,
    dictation: DictationSummary<'a>,
    quick_tools: QuickToolsSummary,
    model_connections: Vec<ConnectionSummary>,
    remote_model_sharing: SharingSummary,
    image_generation: ImageSummary,
    storage_lifecycle: StorageSummary,
    prompt_templates: TemplateSummary,
    external_agents: ExternalSummary,
    baka_choice_auto_expire: BakaChoiceAutoExpire,
    mcp: McpSummary,
    plugins: &'a PluginSummary,
    agent: AgentSummary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxySummary<'a> {
    enabled: bool,
    protocol: ProxyProtocol,
    host: Option<String>,
    port: u16,
    auth_enabled: bool,
    auth_configured: bool,
    bypass: Vec<&'a str>,
    auto_bypass_domains: Vec<&'a str>,
}

fn bare_host(value: &str) -> bool {
    let ip = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    ip.parse::<IpAddr>().is_ok()
        || (value.len() <= 253
            && value.trim_end_matches('.').split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }))
}

fn bypass_patterns(patterns: &[String]) -> Vec<&str> {
    patterns
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            *s == "*"
                || bare_host(s)
                || s.strip_prefix("*.").is_some_and(bare_host)
                || s.strip_suffix(".*").is_some_and(bare_host)
                || s.split_once('/').is_some_and(|(ip, bits)| {
                    ip.parse::<IpAddr>().is_ok_and(|addr| {
                        bits.parse::<u8>()
                            .is_ok_and(|bits| bits <= if addr.is_ipv4() { 32 } else { 128 })
                    })
                })
        })
        .collect()
}

fn proxy_endpoint(raw: &str) -> Option<(String, bool)> {
    if bare_host(raw) {
        return Some((raw.to_owned(), false));
    }
    let (scheme, authority) = raw.split_once("://").unwrap_or(("http", raw));
    if !matches!(scheme, "http" | "https" | "socks5")
        || authority
            .trim_end_matches('/')
            .contains(['/', '\\', '?', '#'])
    {
        return None;
    }
    let parsed = reqwest::Url::parse(&format!("{scheme}://{authority}")).ok()?;
    let host = parsed.host_str()?;
    bare_host(host).then(|| {
        (
            host.to_owned(),
            !parsed.username().is_empty() || parsed.password().is_some(),
        )
    })
}

impl<'a> ProxySummary<'a> {
    fn new(proxy: &'a NetworkProxy, password_configured: bool) -> Self {
        let endpoint = proxy_endpoint(&proxy.host);
        Self {
            enabled: proxy.enabled,
            protocol: proxy.protocol,
            auth_enabled: proxy.auth_enabled,
            auth_configured: password_configured
                || endpoint.as_ref().is_some_and(|(_, auth)| *auth),
            host: endpoint.map(|(host, _)| host),
            port: proxy.port,
            bypass: bypass_patterns(&proxy.bypass_list),
            auto_bypass_domains: bypass_patterns(&proxy.auto_bypass_domains),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteAccessSummary {
    enabled: bool,
    relay_only: bool,
    relay_count: usize,
    authenticated_relay_count: usize,
    custom_ca_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellSummary<'a> {
    preference: ShellPreference,
    executable: Option<&'a str>,
    executable_configured: bool,
    titles: bool,
    default_sandbox_mode: SandboxMode,
    request_permissions: bool,
    isolated_workspaces: bool,
}

fn shell_executable(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let stem = name.strip_suffix(".exe").unwrap_or(name);
    if !matches!(
        stem,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "nu"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "git-bash"
    ) {
        return None;
    }
    let directory = path.strip_suffix(name)?;
    Some(match directory {
        "/bin/"
        | "/usr/bin/"
        | "/usr/local/bin/"
        | "/opt/homebrew/bin/"
        | r"C:\Program Files\Git\bin\"
        | r"C:\Program Files\Git\"
        | r"C:\Windows\System32\" => path,
        _ => name,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DictationSummary<'a> {
    protocol: Option<DictationProtocol>,
    model_configured: bool,
    allow_loopback: bool,
    language: Option<&'a str>,
    prompt_configured: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QuickToolsSummary {
    connected_clients: usize,
    latest: Option<DesktopSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopSummary {
    platform: QuickToolsPlatform,
    tools_enabled: bool,
    launcher_shortcut: String,
    command_count: usize,
    customized_command_count: usize,
    clipboard_history_limit: u16,
    quick_qa_sync_questions: bool,
    screenshot_color: ScreenshotInkColor,
    screenshot_size: ScreenshotInkSize,
    screenshot_picture_boxes: bool,
}

impl QuickToolsSummary {
    fn read(owner: &Owner) -> Self {
        let (latest, clients) = owner.quick_tools.read_snapshot(None);
        Self {
            connected_clients: clients.len(),
            latest: latest.map(|client| {
                let settings = client.settings;
                DesktopSummary {
                    platform: client.platform,
                    tools_enabled: settings.tools_enabled,
                    launcher_shortcut: settings.launcher_shortcut,
                    command_count: client.commands.len(),
                    customized_command_count: settings.commands.len(),
                    clipboard_history_limit: settings.clipboard_history_limit.as_u16(),
                    quick_qa_sync_questions: settings.quick_qa_sync_questions,
                    screenshot_color: settings.screenshot.color,
                    screenshot_size: settings.screenshot.size,
                    screenshot_picture_boxes: settings.screenshot.picture_boxes,
                }
            }),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionSummary {
    provider: Option<String>,
    enabled: bool,
    enabled_model_count: usize,
    is_default: bool,
    used_for_dictation: bool,
    used_for_image_generation: bool,
}

impl ConnectionSummary {
    fn project(
        catalog: maka_config::connection_summaries::ConnectionSummaries,
        dictation_id: Option<&str>,
        image_id: Option<&str>,
    ) -> Result<Vec<Self>, ToolError> {
        let providers = maka_providers::api::ApiProviders::names()
            .map_err(|_| ToolError::Failed("Provider catalog unavailable".into()))?;
        Ok(catalog
            .connections
            .into_iter()
            .map(|row| {
                let provider = row.provider;
                let known = match provider.package_id.as_str() {
                    maka_providers::api::ID => providers.contains(&provider.name),
                    maka_providers::codex::ID => provider.name == "chatgpt",
                    _ => false,
                };
                let id = row.basis.connection_id.as_str();
                ConnectionSummary {
                    provider: known.then_some(provider.name),
                    enabled: row.enabled,
                    enabled_model_count: row.enabled_model_count,
                    is_default: catalog
                        .default_target
                        .as_ref()
                        .is_some_and(|target| target.connection_id == id),
                    used_for_dictation: dictation_id == Some(id),
                    used_for_image_generation: image_id == Some(id),
                }
            })
            .collect())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SharingSummary {
    enabled: bool,
    allow_co_located: bool,
    share_external_agents: bool,
}

#[derive(Serialize)]
struct ImageSummary {
    mode: &'static str,
    remote: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageSummary {
    cold_archive_after_days: Option<u32>,
    archive_explicitly_archived: bool,
    prune_stale_traces_after_days: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TemplateSummary {
    count: usize,
    pinned_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalSummary {
    antigravity_executable_configured: bool,
    external_runtime_configured: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct McpSummary {
    server_count: usize,
    preapproved_count: usize,
    read_only_tool_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::owner) struct PluginSummary {
    instance_count: usize,
    disabled_count: usize,
}

impl PluginSummary {
    pub(in crate::owner) fn from_plan(plan: &maka_plugin_core::plan::Plan) -> Self {
        Self {
            instance_count: plan.instances().len(),
            disabled_count: plan
                .instances()
                .values()
                .filter(|instance| instance.disabled)
                .count(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentSummary {
    import_root_count: usize,
    skill_library_configured: bool,
    role_tool_configured: bool,
    web_search_tool_configured: bool,
    tool_discovery: bool,
    scheduled_tasks: bool,
    goals: bool,
    todo: bool,
    baka: bool,
    automatic_titles: bool,
    recall: bool,
}

impl AgentSummary {
    fn from_owner(owner: &Owner) -> Self {
        let settings = &owner.settings;
        Self {
            import_root_count: settings.import_roots.len(),
            skill_library_configured: owner.skills.is_some(),
            role_tool_configured: owner.tools.contains("AgentRole"),
            web_search_tool_configured: owner.tools.contains("WebSearch"),
            tool_discovery: settings.tool_discovery,
            scheduled_tasks: settings.scheduled_tasks,
            goals: settings.goals,
            todo: settings.todo,
            baka: settings.baka,
            automatic_titles: settings.automatic_titles,
            recall: settings.recall,
        }
    }
}

impl<'a> ReadOnlySettings<'a> {
    pub(super) async fn read(
        owner: &'a Owner,
        policy: &'a RuntimePolicy,
    ) -> Result<Self, ToolError> {
        let store = &owner.configuration;
        let remote = store
            .remote_access_config()
            .await
            .map_err(|_| ToolError::Failed("Remote access settings unavailable".into()))?;
        let catalog = store
            .connection_summaries()
            .await
            .map_err(|_| ToolError::Failed("Model connection summaries unavailable".into()))?;
        let auth = store
            .credential_status(network_update::locator())
            .await
            .map_err(|_| ToolError::Failed("Proxy credential status unavailable".into()))?;
        let password_configured = match auth {
            CredentialVaultQueryResult::Status { status } => {
                matches!(status.state, CredentialState::Configured { .. })
            }
            CredentialVaultQueryResult::ConnectionNotFound => {
                return Err(ToolError::Failed(
                    "Proxy credential status unavailable".into(),
                ));
            }
        };
        let dictation = &policy.dictation;
        let (dictation_id, protocol, model_configured) = match &dictation.target {
            Some(DictationTarget::Connection {
                connection_id,
                protocol,
                model,
            }) => (
                Some(connection_id.as_str()),
                Some(*protocol),
                model.is_some(),
            ),
            None => (None, None, false),
        };
        let (mode, image_id, remote_image) = match &policy.image_generation {
            ImageGenerationPolicy::Auto => ("auto", None, false),
            ImageGenerationPolicy::Disabled => ("disabled", None, false),
            ImageGenerationPolicy::Target {
                connection_id,
                host_root_id,
                ..
            } => (
                "target",
                host_root_id.is_none().then_some(connection_id.as_str()),
                host_root_id.is_some(),
            ),
        };
        let model_connections = ConnectionSummary::project(catalog, dictation_id, image_id)?;
        let settings = &owner.settings;
        let storage = policy.storage_lifecycle;
        let sharing = policy.remote_model_sharing;
        Ok(Self {
            network_proxy: ProxySummary::new(&policy.network_proxy, password_configured),
            remote_access: RemoteAccessSummary {
                enabled: remote.enabled,
                relay_only: remote.relay_only,
                relay_count: remote.relays.len(),
                authenticated_relay_count: remote
                    .relays
                    .iter()
                    .filter(|r| r.has_auth_token)
                    .count(),
                custom_ca_count: remote
                    .relays
                    .iter()
                    .filter(|r| r.ca_der_path.is_some())
                    .count(),
            },
            builtin_server: owner.builtin_server.summary(),
            shell: ShellSummary {
                preference: policy.shell.preference,
                executable: shell_executable(&policy.shell.executable),
                executable_configured: !policy.shell.executable.is_empty(),
                titles: policy.shell.titles,
                default_sandbox_mode: policy.chat_defaults.sandbox_mode,
                request_permissions: settings.permissions.request_permissions,
                isolated_workspaces: settings.isolated_workspaces,
            },
            dictation: DictationSummary {
                protocol,
                model_configured,
                allow_loopback: dictation.allow_loopback,
                language: dictation.language.as_deref().filter(|s| {
                    let mut parts = s.split('-');
                    parts.next().is_some_and(|p| {
                        (2..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphabetic())
                    }) && parts.all(|p| {
                        (2..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())
                    })
                }),
                prompt_configured: dictation.prompt.is_some(),
            },
            quick_tools: QuickToolsSummary::read(owner),
            model_connections,
            remote_model_sharing: SharingSummary {
                enabled: sharing.enabled,
                allow_co_located: sharing.allow_co_located,
                share_external_agents: sharing.share_external_agents,
            },
            image_generation: ImageSummary {
                mode,
                remote: remote_image,
            },
            storage_lifecycle: StorageSummary {
                cold_archive_after_days: storage.cold_archive_after_days,
                archive_explicitly_archived: storage.archive_explicitly_archived,
                prune_stale_traces_after_days: storage.prune_stale_traces_after_days,
            },
            prompt_templates: TemplateSummary {
                count: policy.prompt_templates.len(),
                pinned_count: policy
                    .prompt_templates
                    .iter()
                    .filter(|t| t.pin_action.is_some())
                    .count(),
            },
            external_agents: ExternalSummary {
                antigravity_executable_configured: !policy
                    .external_agents
                    .antigravity
                    .executable
                    .is_empty(),
                external_runtime_configured: settings.external.is_some(),
            },
            baka_choice_auto_expire: policy.baka_choice_auto_expire,
            mcp: McpSummary {
                server_count: settings.mcp_servers.len(),
                preapproved_count: settings
                    .mcp_servers
                    .iter()
                    .filter(|s| s.preapproved)
                    .count(),
                read_only_tool_count: settings
                    .mcp_servers
                    .iter()
                    .map(|s| s.read_only_tools.len())
                    .sum(),
            },
            plugins: &owner.deployment_plugins,
            agent: AgentSummary::from_owner(owner),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_endpoints_and_private_executable_paths_do_not_fall_back_to_raw_text() {
        for raw in [
            "http://user:password@",
            "http://user:pass/word@host",
            "https://user:password@proxy:99999",
            "http://proxy?token=secret",
            "http://proxy#secret",
            "file:///private/key",
        ] {
            assert_eq!(proxy_endpoint(raw), None);
        }
        assert_eq!(
            proxy_endpoint("socks5://alice:p%40ss@[::1]:1080"),
            Some(("[::1]".into(), true))
        );
        assert_eq!(proxy_endpoint("::1"), Some(("::1".into(), false)));
        assert_eq!(
            shell_executable("/Users/alice/private/bin/bash"),
            Some("bash")
        );
        assert_eq!(shell_executable("sh -c private-command"), None);
    }
}
