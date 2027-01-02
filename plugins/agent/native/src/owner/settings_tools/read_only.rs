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

use super::{Owner, ReadOnlyScope, ToolError};
use maka_agent_facts::{
    configuration::{
        CredentialState, CredentialVaultQueryResult,
        policy::{
            BakaChoiceAutoExpire, DictationProtocol, DictationTarget, ImageGenerationPolicy,
            NetworkProxy, ProxyProtocol, RuntimePolicy, ShellPreference, network_update,
        },
    },
    execution::SandboxMode,
};
use maka_host_runtime::application::host::remote_access::BuiltinServerSummary;
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReadOnlySettings<'a> {
    #[serde(flatten)]
    host_environment: Option<HostEnvironmentSummary<'a>>,
    dictation: DictationSummary<'a>,
    model_connections: Vec<ConnectionSummary>,
    remote_model_sharing: SharingSummary,
    image_generation: ImageSummary,
    storage_lifecycle: StorageSummary,
    prompt_templates: TemplateSummary,
    external_agents: ExternalSummary,
    baka_choice_auto_expire: BakaChoiceAutoExpire,
    agent: AgentSummary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HostEnvironmentSummary<'a> {
    network_proxy: ProxySummary<'a>,
    remote_access: RemoteAccessSummary,
    builtin_server: Option<BuiltinServerSummary>,
    shell: ShellSummary<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxySummary<'a> {
    enabled: bool,
    protocol: ProxyProtocol,
    host: Option<&'a str>,
    port: u16,
    auth_enabled: bool,
    auth_configured: bool,
    bypass: Vec<&'a str>,
    auto_bypass_domains: Vec<&'a str>,
}

fn bypass_patterns(patterns: &[String]) -> Vec<&str> {
    patterns
        .iter()
        .map(|s| s.trim())
        .filter(|s| maka_network::is_valid_bypass_pattern(s))
        .collect()
}

impl<'a> ProxySummary<'a> {
    fn new(proxy: &'a NetworkProxy, password_configured: bool) -> Self {
        Self {
            enabled: proxy.enabled,
            protocol: proxy.protocol,
            auth_enabled: proxy.auth_enabled,
            auth_configured: password_configured,
            host: maka_network::validated_proxy_host(&proxy.host),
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

fn eq_windows_dir(dir: &str, expected: &str) -> bool {
    dir.len() == expected.len()
        && dir.bytes().zip(expected.bytes()).all(|(actual, want)| {
            if want == b'\\' {
                actual == b'\\' || actual == b'/'
            } else {
                actual.eq_ignore_ascii_case(&want)
            }
        })
}

fn shell_executable(path: &str) -> Option<&str> {
    const KNOWN_SHELLS: &[&str] = &[
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ksh",
        "nu",
        "pwsh",
        "powershell",
        "cmd",
        "git-bash",
    ];
    const WINDOWS_DIRS: &[&str] = &[
        r"C:\Program Files\Git\bin\",
        r"C:\Program Files\Git\",
        r"C:\Windows\System32\",
        r"C:\Windows\System32\WindowsPowerShell\v1.0\",
    ];

    let name = path.rsplit(['/', '\\']).next()?;
    let stem = match name.as_bytes() {
        [prefix @ .., b'.', e1, x, e2]
            if e1.eq_ignore_ascii_case(&b'e')
                && x.eq_ignore_ascii_case(&b'x')
                && e2.eq_ignore_ascii_case(&b'e') =>
        {
            std::str::from_utf8(prefix).ok()?
        }
        _ => name,
    };
    if !KNOWN_SHELLS
        .iter()
        .any(|known| stem.eq_ignore_ascii_case(known))
    {
        return None;
    }
    let directory = path.strip_suffix(name)?;
    let is_standard_unix = matches!(
        directory,
        "/bin/" | "/usr/bin/" | "/usr/local/bin/" | "/opt/homebrew/bin/"
    );
    let is_standard_windows = WINDOWS_DIRS
        .iter()
        .any(|standard| eq_windows_dir(directory, standard));
    Some(if is_standard_unix || is_standard_windows {
        path
    } else {
        name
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
                    maka_providers::builtin_local::ID => {
                        provider.name == maka_providers::builtin_local::NAME
                    }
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
        scope: ReadOnlyScope,
    ) -> Result<Self, ToolError> {
        let store = &owner.configuration;
        let catalog = store
            .connection_summaries()
            .await
            .map_err(|_| ToolError::Failed("Model connection summaries unavailable".into()))?;
        let settings = &owner.settings;
        let host_environment = match scope {
            ReadOnlyScope::Full => {
                let remote = store
                    .remote_access_config()
                    .await
                    .map_err(|_| ToolError::Failed("Remote access settings unavailable".into()))?;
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
                Some(HostEnvironmentSummary {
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
                })
            }
            ReadOnlyScope::Restricted => None,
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
            Some(DictationTarget::LocalNative { model_id }) => (None, None, model_id.is_some()),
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
        let storage = policy.storage_lifecycle;
        let sharing = policy.remote_model_sharing;
        Ok(Self {
            host_environment,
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
                external_runtime_configured: owner.executors.runtimes().configuration.is_some(),
            },
            baka_choice_auto_expire: policy.baka_choice_auto_expire,
            agent: AgentSummary::from_owner(owner),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_summary_aligns_with_network_policy_and_never_echoes_malformed_hosts() {
        for raw in [
            "http://alice:superpass@proxy.local:8080",
            "socks5://alice:p%40ss@[::1]:1080",
            "http://user:password@",
            "http://user:pass/word@host",
            "https://user:password@proxy:99999",
            "http://proxy?token=secret",
            "http://proxy#secret",
            "file:///private/key",
            "proxy.local:8080",
            "api_key_secret",
            "999.999.999.999",
        ] {
            let proxy = NetworkProxy {
                enabled: true,
                protocol: ProxyProtocol::Http,
                host: raw.into(),
                port: 8080,
                auth_enabled: false,
                username: String::new(),
                bypass_list: Vec::new(),
                auto_bypass_domains: Vec::new(),
            };
            let summary = ProxySummary::new(&proxy, false);
            assert_eq!(summary.host, None, "{raw}");
            assert!(!summary.auth_configured, "{raw}");
        }

        let valid = NetworkProxy {
            enabled: true,
            protocol: ProxyProtocol::Socks5,
            host: " ::1 ".into(),
            port: 1080,
            auth_enabled: true,
            username: "user".into(),
            bypass_list: [
                "*.example.org",
                "10.0.0.0/8",
                "fe80::/10",
                "::1/128",
                "api_key_secret",
                "proxy-user:password@private",
            ]
            .map(String::from)
            .to_vec(),
            auto_bypass_domains: Vec::new(),
        };
        let without_vault = ProxySummary::new(&valid, false);
        assert_eq!(without_vault.host, Some("::1"));
        assert!(!without_vault.auth_configured);
        assert_eq!(without_vault.bypass, vec!["*.example.org", "10.0.0.0/8"]);

        let with_vault = ProxySummary::new(&valid, true);
        assert_eq!(with_vault.host, Some("::1"));
        assert!(with_vault.auth_configured);
    }

    #[test]
    fn shell_executable_handles_windows_case_insensitivity_and_private_paths() {
        assert_eq!(
            shell_executable(r"C:\WINDOWS\system32\cmd.exe"),
            Some(r"C:\WINDOWS\system32\cmd.exe")
        );
        assert_eq!(
            shell_executable(r"C:\Windows\System32\PowerShell.EXE"),
            Some(r"C:\Windows\System32\PowerShell.EXE")
        );
        assert_eq!(
            shell_executable(r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE"),
            Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE")
        );
        assert_eq!(
            shell_executable(r"C:\Program Files\Git\bin\BASH.EXE"),
            Some(r"C:\Program Files\Git\bin\BASH.EXE")
        );
        assert_eq!(
            shell_executable("c:/windows/system32/cmd.exe"),
            Some("c:/windows/system32/cmd.exe")
        );
        assert_eq!(shell_executable("PowerShell.EXE"), Some("PowerShell.EXE"));
        assert_eq!(
            shell_executable(r"C:\Users\alice\private\PowerShell.EXE"),
            Some("PowerShell.EXE")
        );
        assert_eq!(
            shell_executable("/Users/alice/private/bin/bash"),
            Some("bash")
        );
        assert_eq!(shell_executable("sh -c private-command"), None);
        assert_eq!(shell_executable("/Users/测试/a.exe"), None);
    }
}
