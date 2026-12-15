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
use maka_agent_facts::interaction::{
    Decision as Answer, InteractionOutcome, InteractionRecord, InteractionRequest,
};
use maka_computer_use::{Decision, Evidence, Safety};
use std::time::Duration;

pub(super) struct Policy {
    pub call: Call,
    pub store: Arc<maka_event_log::RootStore>,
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
        if [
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
        .iter()
        .any(|word| {
            name.split(|c: char| !c.is_alphanumeric())
                .any(|t| t == *word)
                || (word.contains(' ') && name.contains(word))
                || (!word.is_ascii() && name.contains(word))
        }) {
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
            let through = maka_agent_state::session_history::SessionHistory::new(
                self.store.data_writer().map_err(failed)?,
                authority.run_owner().clone(),
                authority.call().execution.session_id.clone(),
            )
            .capture()
            .await
            .map_err(failed)?
            .through_sequence;
            let record = InteractionRecord {
                execution: authority.call().execution.clone(),
                request_id: format!("computer_{}", uuid::Uuid::new_v4().simple()),
                created_at: maka_agent_authority::now(),
                outcome: None,
                request: InteractionRequest::ServiceApproval {
                    tool_use_id: authority.call().tool_use_id(),
                    tool_name: self.tool.into(),
                    service: if e.application.is_empty() {
                        self.tool.into()
                    } else {
                        e.application.clone()
                    },
                    method: format!(
                        "{} {}",
                        e.action,
                        if e.keys.is_empty() { &e.name } else { &e.keys }
                    ),
                    binding: authority.call().operation_id.to_string(),
                    through,
                },
            };
            authority.establish(&record).await.map_err(failed)?;
            let result = tokio::time::timeout(
                Duration::from_secs(60),
                maka_agent_authority::interaction_wait::wait(authority, &record, &self.stop),
            )
            .await;
            match result {
                Ok(Ok(InteractionOutcome::ServiceApprovalDecision {
                    decision: Answer::Allow,
                    ..
                })) if !self.stop.is_cancelled() => {
                    let current = authority.current().await?;
                    Ok(current.permission_basis() == self.basis
                        && match self.tool {
                            "Browser" => current.host_capabilities.browser,
                            _ => current.host_capabilities.desktop,
                        })
                }
                Ok(Ok(_)) => Ok(false),
                other => {
                    maka_agent_authority::interaction_wait::withdraw(authority, &record)
                        .await
                        .map_err(failed)?;
                    if let Ok(Err(e)) = other
                        && !self.stop.is_cancelled()
                    {
                        return Err(failed(e));
                    }
                    Ok(false)
                }
            }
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
        };
        assert_eq!(local(&e), Decision::Confirm);
        e.secure = true;
        assert_eq!(local(&e), Decision::HandOver);
        e.application = "Maka".into();
        assert_eq!(local(&e), Decision::Deny);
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
        };
        assert_eq!(local(&e), Decision::Confirm);
        e.action = "scroll";
        assert_eq!(local(&e), Decision::Allow);
        e.action = "click";
        e.name = "Save draft".into();
        assert_eq!(local(&e), Decision::Allow);
    }
}
