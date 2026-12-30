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

use maka_agent_facts::configuration::policy::{
    BakaAppearance, EnabledPolicy, NonSensitivePreferences, Personalization, ProfileAvatar,
    RuntimePolicyMutationResult, normalize_optional_string, normalize_optional_text,
};
use maka_agent_facts::execution::SandboxMode;
use maka_agent_facts::language::{Language, LanguagePreference};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SettingsPreferencesRead")]
pub struct Read {}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsImageGenerationChoice")]
pub struct ImageGenerationChoice {
    pub connection_id: String,
    pub connection_name: String,
    pub model_id: String,
    pub label: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsAssistantPreferences")]
pub struct Preferences {
    pub predictions: maka_agent_facts::configuration::policy::MessagePredictionSettings,
    pub default_prediction_prompt: String,
    pub language: Option<LanguagePreference>,
    pub resolved_language: Language,
    pub compaction_prompt: String,
    pub default_compaction_prompt: String,
    pub revision: u64,
    pub display_name: String,
    pub avatar: Option<ProfileAvatar>,
    pub baka_appearance: BakaAppearance,
    pub workspace_instructions: bool,
    pub memory: maka_agent_facts::configuration::policy::MemoryPolicy,
    pub default_sandbox_mode: SandboxMode,
    pub shell: maka_agent_facts::configuration::policy::ShellPolicy,
    pub git_bash_candidates: Vec<String>,
    pub decisions: maka_agent_facts::configuration::policy::DecisionPolicy,
    pub prompt_templates: Vec<maka_agent_facts::configuration::policy::PromptTemplate>,
    pub image_generation: maka_agent_facts::configuration::policy::ImageGenerationPolicy,
    pub image_generation_choices: Vec<ImageGenerationChoice>,
    pub image_generation_resolved: Option<ImageGenerationChoice>,
    pub storage_lifecycle: maka_agent_facts::configuration::policy::StorageLifecyclePolicy,
    pub remote_model_sharing: maka_agent_facts::configuration::policy::RemoteModelSharingPolicy,
    pub dictation: maka_agent_facts::configuration::policy::DictationPolicy,
    #[serde(default)]
    pub baka_choice_auto_expire: maka_agent_facts::configuration::policy::BakaChoiceAutoExpire,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsPreferencesUpdate")]
pub struct Update {
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
    pub mutation: Mutation,
}
#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "SettingsPreferencesMutation")]
pub enum Mutation {
    MessagePredictions {
        settings: maka_agent_facts::configuration::policy::MessagePredictionSettings,
    },
    Language {
        preference: LanguagePreference,
    },
    CompactionPrompt {
        prompt: Option<String>,
    },
    Personalization {
        display_name: String,
        avatar: Option<ProfileAvatar>,
    },
    BakaAppearance {
        baka_appearance: BakaAppearance,
    },
    Memory {
        value: maka_agent_facts::configuration::policy::MemoryPolicy,
    },
    WorkspaceInstructions {
        enabled: bool,
    },
    DefaultSandbox {
        mode: SandboxMode,
    },
    Shell {
        value: maka_agent_facts::configuration::policy::ShellPolicy,
    },
    Decisions {
        value: maka_agent_facts::configuration::policy::DecisionPolicy,
    },
    PromptTemplates {
        templates: Vec<maka_agent_facts::configuration::policy::PromptTemplate>,
    },
    ImageGeneration {
        value: maka_agent_facts::configuration::policy::ImageGenerationPolicy,
    },
    StorageLifecycle {
        value: maka_agent_facts::configuration::policy::StorageLifecyclePolicy,
    },
    RemoteModelSharing {
        value: maka_agent_facts::configuration::policy::RemoteModelSharingPolicy,
    },
    Dictation {
        value: maka_agent_facts::configuration::policy::DictationPolicy,
    },
    BakaChoiceAutoExpire {
        value: maka_agent_facts::configuration::policy::BakaChoiceAutoExpire,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "SettingsPreferencesUpdated")]
pub enum Updated {
    Committed {
        revision: u64,
    },
    RevisionConflict {
        expected_revision: u64,
        actual_revision: u64,
    },
    Rejected,
}

async fn read_preferences(
    store: &maka_config::ConfigurationStore,
    public_catalog: Option<&maka_providers::catalog::Snapshot>,
    configured_locale: &LanguagePreference,
    native_language: Language,
) -> Result<Preferences, String> {
    let (snapshot, baka_appearance) = store
        .assistant_preferences()
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let catalog = store
        .model_catalog(None)
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let active_connection_id = catalog
        .default_target
        .as_ref()
        .map(|target| target.connection_id.as_str());
    let to_choice = |c: maka_providers::image_generation::ImageCandidate| ImageGenerationChoice {
        connection_id: c.connection_id,
        connection_name: c.connection_name,
        model_id: c.model_id,
        label: c.display_name,
    };
    let all_candidates =
        maka_providers::image_generation::candidates(&catalog.connections, public_catalog);
    let image_generation_resolved = maka_providers::image_generation::resolve_from_candidates(
        &snapshot.policy.image_generation,
        &all_candidates,
        active_connection_id,
    )
    .map(to_choice);
    let image_generation_choices = all_candidates.into_iter().map(to_choice).collect();
    let language = snapshot
        .policy
        .language
        .as_ref()
        .unwrap_or(configured_locale)
        .resolve(native_language);
    let shared = NonSensitivePreferences::from_policy(&snapshot.policy);
    Ok(Preferences {
        default_prediction_prompt:
            maka_agent_facts::configuration::policy::default_prediction_prompt(language).into(),
        predictions: shared.predictions,
        language: snapshot.policy.language,
        resolved_language: language,
        compaction_prompt: shared.compaction_prompt.unwrap_or_else(|| {
            maka_agent_facts::context::default_compaction_prompt(language).into()
        }),
        default_compaction_prompt: maka_agent_facts::context::default_compaction_prompt(language)
            .into(),
        revision: snapshot.revision,
        display_name: shared.personalization.display_name,
        avatar: shared.personalization.avatar,
        baka_appearance,
        workspace_instructions: shared.workspace_instructions.enabled,
        memory: shared.memory,
        default_sandbox_mode: snapshot.policy.chat_defaults.sandbox_mode,
        shell: snapshot.policy.shell,
        git_bash_candidates: crate::shell_candidates::git_bash_candidates().await,
        decisions: shared.decisions,
        prompt_templates: snapshot.policy.prompt_templates,
        image_generation: snapshot.policy.image_generation,
        image_generation_choices,
        image_generation_resolved,
        storage_lifecycle: snapshot.policy.storage_lifecycle,
        remote_model_sharing: snapshot.policy.remote_model_sharing,
        dictation: snapshot.policy.dictation,
        baka_choice_auto_expire: snapshot.policy.baka_choice_auto_expire,
    })
}

pub(crate) async fn read(
    store: &maka_config::ConfigurationStore,
    public_catalog: &maka_providers::catalog::Snapshot,
    configured_locale: LanguagePreference,
    native_language: Language,
    input: Value,
) -> Result<Value, String> {
    let _: Read = serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let preferences = read_preferences(
        store,
        Some(public_catalog),
        &configured_locale,
        native_language,
    )
    .await?;
    super::connections::encode(preferences)
}

async fn watch_with<F, Fut>(
    store: &maka_config::ConfigurationStore,
    public_catalog: Option<&maka_providers::catalog::Snapshot>,
    configured_locale: LanguagePreference,
    native_language: Language,
    cancellation: &tokio_util::sync::CancellationToken,
    mut emit: F,
) -> Result<(), String>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut changes = store.subscribe_runtime_policy();
    let mut last_revision = None;
    loop {
        changes.borrow_and_update();
        let preferences =
            read_preferences(store, public_catalog, &configured_locale, native_language).await?;
        if last_revision != Some(preferences.revision) {
            last_revision = Some(preferences.revision);
            emit(super::connections::encode(preferences)?).await?;
        }
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                return Err("settings_observation_cancelled".into());
            }
            result = changes.changed() => {
                result.map_err(|_| "settings_observation_closed".to_owned())?;
            }
        }
    }
}

pub(crate) async fn watch(
    store: &maka_config::ConfigurationStore,
    public_catalog: &maka_providers::catalog::Snapshot,
    configured_locale: LanguagePreference,
    native_language: Language,
    input: Value,
    context: maka_host_runtime::application::Context,
) -> Result<Value, String> {
    let _: Read = serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let cancellation = context.scope().cancellation.clone();
    watch_with(
        store,
        Some(public_catalog),
        configured_locale,
        native_language,
        &cancellation,
        |value| context.emit(value),
    )
    .await?;
    Ok(Value::Null)
}
pub(crate) async fn update(
    store: &maka_config::ConfigurationStore,
    input: Value,
) -> Result<Value, String> {
    let Ok(input) = serde_json::from_value::<Update>(input) else {
        return super::connections::encode(Updated::Rejected);
    };
    let result = match input.mutation {
        Mutation::MessagePredictions { mut settings } => {
            settings.prompt = normalize_optional_text(settings.prompt);
            store
                .set_message_predictions(input.expected_revision, settings)
                .await
        }
        Mutation::Language { preference } => {
            store
                .set_language(input.expected_revision, preference)
                .await
        }
        Mutation::CompactionPrompt { prompt } => {
            store
                .set_compaction_prompt(input.expected_revision, normalize_optional_text(prompt))
                .await
        }
        Mutation::Shell { value } => {
            let current = store
                .runtime_policy()
                .await
                .map_err(|_| "settings_effect_unknown")?
                .policy
                .shell;
            if (value.preference != current.preference || value.executable != current.executable)
                && !validate_shell(&value).await
            {
                return super::connections::encode(Updated::Rejected);
            }
            store.set_shell(input.expected_revision, value).await
        }
        Mutation::DefaultSandbox { mode } => {
            store
                .set_chat_defaults(
                    input.expected_revision,
                    maka_agent_facts::configuration::policy::ChatDefaults { sandbox_mode: mode },
                )
                .await
        }
        Mutation::Personalization {
            display_name,
            avatar,
        } => {
            store
                .set_personalization(
                    input.expected_revision,
                    Personalization {
                        display_name: normalize_optional_string(display_name),
                        avatar,
                    },
                )
                .await
        }
        Mutation::BakaAppearance { baka_appearance } => {
            store
                .set_baka_appearance(input.expected_revision, baka_appearance)
                .await
        }
        Mutation::Memory { value } => store.set_memory(input.expected_revision, value).await,
        Mutation::WorkspaceInstructions { enabled } => {
            store
                .set_workspace_instructions(input.expected_revision, EnabledPolicy { enabled })
                .await
        }
        Mutation::Decisions { value } => store.set_decisions(input.expected_revision, value).await,
        Mutation::PromptTemplates { templates } => {
            store
                .set_prompt_templates(input.expected_revision, templates)
                .await
        }
        Mutation::ImageGeneration { value } => {
            store
                .set_image_generation(input.expected_revision, value)
                .await
        }
        Mutation::StorageLifecycle { value } => {
            store
                .set_storage_lifecycle(input.expected_revision, value)
                .await
        }
        Mutation::RemoteModelSharing { value } => {
            store
                .set_remote_model_sharing(input.expected_revision, value)
                .await
        }
        Mutation::Dictation { value } => store.set_dictation(input.expected_revision, value).await,
        Mutation::BakaChoiceAutoExpire { value } => {
            store
                .set_baka_choice_auto_expire(input.expected_revision, value)
                .await
        }
    };
    let result = match result {
        Ok(RuntimePolicyMutationResult::Committed { revision }) => Updated::Committed { revision },
        Ok(RuntimePolicyMutationResult::RevisionConflict {
            expected_revision,
            actual_revision,
        }) => Updated::RevisionConflict {
            expected_revision,
            actual_revision,
        },
        Err(maka_config::ConfigError::Invalid(_)) => Updated::Rejected,
        Err(_) => return Err("settings_effect_unknown".into()),
    };
    super::connections::encode(result)
}

async fn validate_shell(value: &maka_agent_facts::configuration::policy::ShellPolicy) -> bool {
    use maka_agent_facts::configuration::policy::ShellPreference;
    match value.preference {
        ShellPreference::Auto => true,
        ShellPreference::GitBash => {
            #[cfg(not(windows))]
            {
                false
            }
            #[cfg(windows)]
            {
                let path = std::path::Path::new(&value.executable);
                if !path.is_absolute()
                    || !path
                        .file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case("bash.exe"))
                {
                    return false;
                }
                tokio::fs::metadata(path)
                    .await
                    .is_ok_and(|metadata| metadata.is_file())
            }
        }
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn watch_emits_initial_and_cross_store_updates_until_cancelled() {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("owners"),
                    control: temp.path().join("control"),
                },
            )
            .unwrap(),
        );
        let observer = Arc::new(
            maka_config::ConfigurationStore::for_root(owner.clone())
                .await
                .unwrap(),
        );
        let writer = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();
        let cancel = CancellationToken::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(4);
        let task = {
            let observer = observer.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                watch_with(
                    &observer,
                    None,
                    LanguagePreference::Auto,
                    Language::EN,
                    &cancel,
                    move |value| {
                        let tx = tx.clone();
                        async move { tx.send(value).await.map_err(|_| "closed".to_owned()) }
                    },
                )
                .await
            })
        };

        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first["revision"], 0);
        assert_eq!(first["resolvedLanguage"], "en");
        assert_eq!(
            first["bakaAppearance"],
            serde_json::json!({"showCapsuleAvatar":true,"avatar":{"kind":"preset","shape":"classic","color":"sky"}})
        );

        let mut next = writer.runtime_policy().await.unwrap().policy;
        next.language = Some(LanguagePreference::from_locale("zh-CN"));
        next.personalization.display_name = "Maka".into();
        let committed = writer.replace_runtime_policy(0, next).await.unwrap();
        assert_eq!(
            committed,
            RuntimePolicyMutationResult::Committed { revision: 1 }
        );

        let updated = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated["revision"], 1);
        assert_eq!(updated["language"], "zh-CN");
        assert_eq!(updated["resolvedLanguage"], "zh-CN");
        assert_eq!(updated["displayName"], "Maka");

        let change = |avatar: Value| {
            serde_json::json!({
                "expectedRevision": 1,
                "mutation": {
                    "kind": "baka_appearance",
                    "bakaAppearance": { "displayName": "  Luna  ", "showCapsuleAvatar": false, "avatar": avatar }
                }
            })
        };
        for invalid in [
            serde_json::json!({"kind":"custom","workingAsset":"data:image/png;base64,AA=="}),
            serde_json::json!({"kind":"preset","shape":"cat","color":"blue"}),
            serde_json::json!({"kind":"custom","defaultAsset":"https://example.org/avatar.png"}),
        ] {
            assert_eq!(
                update(&writer, change(invalid)).await.unwrap()["kind"],
                "rejected"
            );
        }
        let avatar = serde_json::json!({"kind":"preset","shape":"cat","color":"mint"});
        assert_eq!(
            update(&writer, change(avatar.clone())).await.unwrap(),
            serde_json::json!({"kind":"committed","revision":2})
        );
        let updated = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated["revision"], 2);
        assert_eq!(updated["displayName"], "Maka");
        assert_eq!(
            updated["bakaAppearance"],
            serde_json::json!({"displayName":"Luna","showCapsuleAvatar":false,"avatar":avatar})
        );

        cancel.cancel();
        let exit = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(exit.unwrap_err(), "settings_observation_cancelled");

        writer.shutdown().await.unwrap();
        observer.shutdown().await.unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use std::sync::Arc;

    #[tokio::test]
    async fn shell_setting_rejects_invalid_bash_and_persists_valid_host_choice() {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("owners"),
                    control: temp.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = maka_config::ConfigurationStore::for_root(owner.clone())
            .await
            .unwrap();
        let explicit = std::env::var_os("MAKA_TEST_GIT_BASH").map(std::path::PathBuf::from);
        if let Some(path) = &explicit {
            assert!(
                path.is_file(),
                "MAKA_TEST_GIT_BASH does not identify a file: {}",
                path.display()
            );
        }
        let bash = [
            explicit,
            std::env::var_os("USERPROFILE").map(|root| {
                std::path::PathBuf::from(root).join(r"scoop\apps\git\current\bin\bash.exe")
            }),
            std::env::var_os("ProgramFiles")
                .map(|root| std::path::PathBuf::from(root).join(r"Git\bin\bash.exe")),
        ]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .expect("Git Bash is required; set MAKA_TEST_GIT_BASH to its bash.exe");
        let invalid = update(&store, serde_json::json!({
            "expectedRevision":0,
            "mutation":{"kind":"shell","value":{"preference":"git_bash","executable":r"C:\no-such-git-bash\bash.exe","titles":true}}
        })).await.unwrap();
        assert_eq!(invalid["kind"], "rejected");
        assert_eq!(store.runtime_policy().await.unwrap().revision, 0);
        let path = bash;
        let saved = update(&store, serde_json::json!({
                "expectedRevision":0,
                "mutation":{"kind":"shell","value":{"preference":"git_bash","executable":path.to_string_lossy(),"titles":true}}
            })).await.unwrap();
        assert_eq!(saved["kind"], "committed");
        store.shutdown().await.unwrap();
        let reopened = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();
        assert_eq!(
            reopened
                .runtime_policy()
                .await
                .unwrap()
                .policy
                .shell
                .preference,
            maka_agent_facts::configuration::policy::ShellPreference::GitBash
        );
    }
}
