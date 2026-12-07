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

use maka_agent_facts::interaction::{ComputerAppDisplay, ComputerAppIdentity};
use serde::{Deserialize, Serialize};

/// Resolved by the selected desktop, before requesting or using app consent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerAppTarget {
    pub identity: ComputerAppIdentity,
    pub display: ComputerAppDisplay,
    pub allow_always: bool,
    /// A target without a selected live window has no binding yet.
    pub binding: Option<ComputerAppBinding>,
}

/// This selection's process/window provenance, separate from a stored app grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerAppBinding {
    pub pid: u32,
    pub window_id: u64,
    pub process_generation: String,
}

impl ComputerAppTarget {
    /// A cold approved app may acquire a live window while consent is pending.
    /// A previously selected live window must retain its exact provenance.
    pub fn matches_resolved(&self, observed: &Self) -> bool {
        self.identity == observed.identity
            && self.display == observed.display
            && self.allow_always == observed.allow_always
            && self
                .binding
                .as_ref()
                .is_none_or(|binding| observed.binding.as_ref() == Some(binding))
    }

    #[cfg(all(
        feature = "native-desktop",
        any(target_os = "macos", target_os = "windows")
    ))]
    pub(crate) fn check_observed(
        &self,
        observed: &Self,
    ) -> Result<(), maka_agent_facts::tools::ToolError> {
        if self.identity != observed.identity
            || self.display.app_path != observed.display.app_path
            || self
                .binding
                .as_ref()
                .is_some_and(|binding| observed.binding.as_ref() != Some(binding))
        {
            return Err(maka_agent_facts::tools::ToolError::Failed(
                "application identity changed after approval; select and approve the app again"
                    .into(),
            ));
        }
        Ok(())
    }
}

#[cfg(all(feature = "native-desktop", target_os = "macos"))]
pub(crate) fn macos_target(
    name: String,
    application_id: String,
    app_path: String,
    language: maka_agent_facts::language::Language,
) -> Result<ComputerAppTarget, maka_agent_facts::tools::ToolError> {
    use maka_agent_facts::{
        interaction::{ComputerAppPlatform, ComputerAppRisk},
        tools::ToolError,
    };
    if name.trim().is_empty() || application_id.trim().is_empty() || !app_path.starts_with('/') {
        return Err(ToolError::Failed(
            "application permission requires resolved bundle metadata".into(),
        ));
    }
    // Bounded historical native-policy observations, not an exhaustive classifier.
    if matches!(
        application_id.as_str(),
        "com.apple.Terminal"
            | "com.googlecode.iterm2"
            | "com.openai.codex"
            | "com.apple.UserNotificationCenter"
    ) {
        return Err(ToolError::Failed(format!(
            "Computer Use is not allowed to use {name} ({application_id})"
        )));
    }
    let risk = matches!(
        application_id.as_str(),
        "com.apple.Safari"
            | "com.google.Chrome"
            | "app.zen-browser.zen"
            | "com.apple.Passwords"
            | "com.apple.keychainaccess"
            | "com.apple.ScreenContinuity"
    )
    .then_some(ComputerAppRisk::High);
    let warning = Some(
        if risk.is_some() {
            crate::language::i18n_catalog::permission::high_risk_warning(language)
        } else {
            crate::language::i18n_catalog::permission::unknown_risk_warning(language)
        }
        .to_owned(),
    );
    Ok(ComputerAppTarget {
        identity: ComputerAppIdentity {
            platform: ComputerAppPlatform::Macos,
            application_id,
        },
        display: ComputerAppDisplay {
            name,
            app_path,
            risk,
            warning,
        },
        // The original per-app persistent-approval policy is not yet established.
        allow_always: false,
        binding: None,
    })
}
