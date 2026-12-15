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
fn risk_label(name: &str) -> Option<&'static str> {
    [
        "send",
        "publish",
        "purchase",
        "buy",
        "pay",
        "place order",
        "post",
        "delete",
        "erase",
        "trash",
        "paste",
        "submit",
        "transfer",
        "remove permanently",
        "发送",
        "傳送",
        "發送",
        "发布",
        "發佈",
        "购买",
        "購買",
        "支付",
        "付款",
        "下单",
        "下單",
        "删除",
        "刪除",
        "清空",
        "粘贴",
        "貼上",
        "提交",
        "转账",
        "轉帳",
    ]
    .into_iter()
    .find(|word| {
        name.split(|c: char| !c.is_alphanumeric())
            .any(|t| t == *word)
            || (word.contains(' ') && name.contains(word))
            || (!word.is_ascii() && name.contains(word))
    })
}

fn local(e: &Evidence) -> Decision {
    let app = e.application.to_lowercase();
    if app == "maka" || app.starts_with("maka://") {
        return Decision::Deny;
    }
    let name = e.name.to_lowercase();
    let role = e.role.to_lowercase();
    if e.secure
        || [
            "securityagent",
            "coreauthui",
            "loginwindow",
            "passwords",
            "1password",
            "keychain access",
            "bitwarden",
            "钥匙串访问",
            "密码",
            "密碼",
        ]
        .contains(&app.as_str())
        || role.contains("secure")
        || [
            "touch id",
            "password",
            "passkey",
            "密码",
            "密碼",
            "隐私与安全",
            "隱私權與安全性",
            "privacy & security",
        ]
        .iter()
        .any(|word| name.contains(word))
        || matches!(
            app.as_str(),
            "system settings" | "system preferences" | "系统设置" | "系統設定"
        )
        || (role.contains("dialog") && name.is_empty())
    {
        return Decision::HandOver;
    }
    if matches!(e.action, "scroll" | "modifier") {
        return Decision::Allow;
    }
    let keys = e.keys.to_lowercase().replace(' ', "");
    let parts: Vec<_> = keys.split('+').collect();
    let command = parts.iter().any(|k| {
        matches!(
            *k,
            "cmd" | "command" | "meta" | "ctrl" | "control" | "controlormeta" | "⌘"
        )
    });
    if (command
        && parts
            .iter()
            .any(|k| matches!(*k, "v" | "q" | "delete" | "backspace" | "enter" | "return")))
        || matches!(keys.as_str(), "alt+f4" | "shift+delete" | "shift+insert")
    {
        return Decision::Confirm;
    }
    if matches!(e.action, "click" | "submit" | "drag")
        || matches!(keys.as_str(), "enter" | "return" | "space")
    {
        if risk_label(&name).is_some() {
            return Decision::Confirm;
        }
        if e.action == "submit" {
            return Decision::Confirm;
        }
    }
    Decision::Allow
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
            let role = e.role.to_lowercase();
            if !(matches!(e.action, "click" | "press")
                && matches!(
                    role.as_str(),
                    "button" | "axbutton" | "menuitem" | "axmenuitem" | "submit"
                )
                && !e.name.is_empty())
            {
                return Ok(decision);
            }
            let score = self
                .call
                .authority
                .assess_risk(
                    ComputerRiskEvidence {
                        action: e.action,
                        control_role: &role,
                        control_semantics: &e.name,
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
            let prompt = e.prompt(
                authority.language(),
                self.tool,
                risk_label(&e.name.to_lowercase()),
            );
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
    fn sensitive_targets_take_priority_over_confirm_and_allow() {
        let mut e = Evidence {
            action: "press",
            application: "Editor".into(),
            role: "AXTextField".into(),
            keys: "cmd+v".into(),
            name: String::new(),
            secure: false,
            anchor: None,
        };
        assert_eq!(local(&e), Decision::Confirm);
        e.secure = true;
        assert_eq!(local(&e), Decision::HandOver);
        e.application = "Maka".into();
        assert_eq!(local(&e), Decision::Deny);
    }
    #[test]
    fn confirmation_copy_uses_only_the_action_and_matched_control_semantics() {
        use maka_agent_facts::language::Language;
        let mut e = Evidence {
            action: "click",
            application: "Postcard".into(),
            role: "AXButton".into(),
            name: "发送 private message".into(),
            keys: String::new(),
            secure: false,
            anchor: Some([-120.5, 318.0]),
        };
        let prompt = e.prompt(Language::ZH_CN, "Desktop", risk_label(&e.name));
        assert_eq!(prompt.title, "点击 “发送”");
        assert_eq!(prompt.detail, "Postcard");
        assert_eq!(prompt.anchor, Some([-120.5, 318.0]));
        assert_eq!(prompt.allow_label, "允许");
        assert_eq!(prompt.cancel_label, "取消");
        e.action = "press";
        e.keys = "cmd+v".into();
        e.name = "clipboard content".into();
        assert_eq!(
            e.prompt(Language::EN, "Desktop", risk_label(&e.name)).title,
            "Paste"
        );
    }

    #[test]
    fn ordinary_actions_and_external_commit_are_distinct() {
        let mut e = Evidence {
            action: "click",
            application: "Browser".into(),
            role: "button".into(),
            keys: String::new(),
            name: "发送邮件".into(),
            secure: false,
            anchor: None,
        };
        assert_eq!(local(&e), Decision::Confirm);
        e.action = "scroll";
        assert_eq!(local(&e), Decision::Allow);
        e.action = "click";
        e.name = "Save draft".into();
        assert_eq!(local(&e), Decision::Allow);
    }
}
