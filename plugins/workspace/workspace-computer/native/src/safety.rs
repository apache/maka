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

use super::*;
use maka_agent_authority::computer::ComputerRiskEvidence;
use maka_computer_use::{Decision, Evidence, Safety};

pub(super) struct Policy {
    pub call: Call,
    pub surface: maka_computer_use::cursor::Confirmation,
    pub context: Arc<Context>,
    pub stop: CancellationToken,
    pub tool: &'static str,
    pub basis: maka_sandbox::workspace::PermissionBasis,
}

fn local(e: &Evidence) -> Decision {
    let app = e.application.to_lowercase();
    if app == "maka" || app.starts_with("maka://") {
        return Decision::Deny;
    }
    Decision::Allow
}

fn semantics(e: &Evidence) -> &str {
    match e.action {
        "press" | "hold" | "release" if !e.keys.is_empty() => &e.keys,
        _ if !e.name.is_empty() => &e.name,
        _ if !e.keys.is_empty() => &e.keys,
        _ => &e.application,
    }
}

impl Safety for Policy {
    fn assess<'a>(&'a self, e: &'a Evidence) -> BoxFuture<'a, Result<Decision, ToolError>> {
        Box::pin(async move {
            if self.stop.is_cancelled() {
                return Ok(Decision::Deny);
            }
            let decision = local(e);
            if decision != Decision::Allow {
                return Ok(decision);
            }
            if matches!(e.action, "scroll" | "move" | "modifier") {
                return Ok(Decision::Allow);
            }
            let role = e.role.to_lowercase();
            let score = self
                .call
                .authority
                .assess_risk(
                    ComputerRiskEvidence {
                        action: e.action,
                        control_role: &role,
                        control_semantics: semantics(e),
                    },
                    &self.context,
                    &self.stop,
                )
                .await?;
            Ok(if score.is_some_and(|v| v >= 0.5) {
                Decision::Confirm
            } else {
                Decision::Allow
            })
        })
    }

    fn confirm<'a>(&'a self, e: &'a Evidence) -> BoxFuture<'a, Result<bool, ToolError>> {
        Box::pin(async move {
            let authority = self.call.authority.as_ref();
            let matched = (e.action != "press" && !e.name.is_empty()).then_some(e.name.as_str());
            let prompt = e.prompt(authority.language(), self.tool, matched);
            if !authority
                .confirm_action(&self.surface, prompt, &self.stop)
                .await?
            {
                return Ok(false);
            }
            let current = authority.current().await?;
            Ok(!self.stop.is_cancelled()
                && current.permission_basis() == self.basis
                && match self.tool {
                    "Browser" => current.host_capabilities.browser,
                    _ => current.host_capabilities.desktop,
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_gate_only_blocks_maka_self_interaction() {
        let mut e = Evidence {
            action: "press",
            application: "Editor".into(),
            role: "AXTextField".into(),
            keys: "cmd+v".into(),
            name: "Send".into(),
            secure: true,
            anchor: None,
        };
        assert_eq!(local(&e), Decision::Allow);
        e.application = "System Settings".into();
        assert_eq!(local(&e), Decision::Allow);
        e.application = "Maka".into();
        assert_eq!(local(&e), Decision::Deny);
        e.application = "maka://session/123".into();
        assert_eq!(local(&e), Decision::Deny);
    }

    #[test]
    fn keyboard_risk_keeps_the_chord_on_a_named_control() {
        let mut e = Evidence {
            action: "press",
            application: "Editor".into(),
            role: "AXTextField".into(),
            keys: "cmd+w".into(),
            name: "Document title".into(),
            secure: false,
            anchor: None,
        };
        for action in ["press", "hold", "release"] {
            e.action = action;
            assert_eq!(semantics(&e), "cmd+w");
        }
        e.action = "click";
        e.keys = "mouse_left".into();
        assert_eq!(semantics(&e), "Document title");
    }

    #[test]
    fn confirmation_copy_formats_action_and_control_label() {
        use maka_agent_facts::language::Language;
        let mut e = Evidence {
            action: "click",
            application: "Postcard".into(),
            role: "AXButton".into(),
            name: "发送".into(),
            keys: String::new(),
            secure: false,
            anchor: Some([-120.5, 318.0]),
        };
        let prompt = e.prompt(Language::ZH_CN, "Desktop", Some(e.name.as_str()));
        assert_eq!(prompt.title, "点击 “发送”");
        assert_eq!(prompt.detail, "Postcard");
        assert_eq!(prompt.anchor, Some([-120.5, 318.0]));
        assert_eq!(prompt.allow_label, "允许");
        assert_eq!(prompt.cancel_label, "取消");
        e.action = "press";
        e.keys = "cmd+v".into();
        e.name = "clipboard content".into();
        assert_eq!(e.prompt(Language::EN, "Desktop", None).title, "Paste");
    }
}
