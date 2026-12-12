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

use maka_agent_facts::{
    i18n::channel_interactive as i18n,
    interaction::{
        ComputerAppDecision, Decision, GrantCapability, GrantScope, InteractionAnswer,
        InteractionQuestion, InteractionRecord, InteractionRequest, PermissionDecision,
        PermissionScope, SessionApprovalAnswer, SystemPermissionGrant,
    },
    language::Language,
};
use maka_sandbox::{Network, filesystem};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    time::{Duration, Instant},
};

const MAX_RECENT_NOTIFIED: usize = 128;
const SHORT_ID_BASE_LEN: usize = 4;
const SHORT_ID_MAX_LEN: usize = 8;
const SUMMARY_MAX_CHARS: usize = 160;
const INTERACTION_TURN_KEY_PREFIX: &str = "interaction:turn:";
const INTERACTION_PROACTIVE_KEY_PREFIX: &str = "interaction:proactive:";
pub(super) const RECENT_EXPLICIT_ID_TTL: Duration = Duration::from_secs(30 * 60);
pub(super) const RECENT_BARE_STALE_TTL: Duration = Duration::from_secs(60);
pub(super) const RECENT_EXTERNAL_SETTLEMENT_GUARD_TTL: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub(super) struct PendingPrompt {
    pub record: InteractionRecord,
    pub worker_title: Option<String>,
    pub child_summary: Option<String>,
    pub dedup_key: String,
    pub hash_hex: String,
}

#[derive(Clone, Debug)]
pub(super) struct AssignedPrompt {
    pub prompt: PendingPrompt,
    pub short_id: String,
}

#[derive(Clone, Debug)]
pub(super) struct AddressablePrompt {
    pub assigned: AssignedPrompt,
    pub is_active_turn: bool,
    pub bare_reply_eligible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NotifiedEntry {
    pub conversation_id: String,
    pub sender_id: String,
    pub session_id: String,
    pub request_id: String,
    pub dedup_key: String,
    pub short_id: String,
    pub hash_hex: String,
    pub is_approval: bool,
    pub settled_at: Option<Instant>,
    pub resolved_by_im: bool,
    pub bare_stale_consumed: bool,
}

#[derive(Default)]
pub(super) struct InteractiveTracker {
    notified_pairs: HashSet<(String, String, String)>,
    recent: VecDeque<NotifiedEntry>,
}

impl InteractiveTracker {
    pub(super) fn is_notified(
        &self,
        conversation_id: &str,
        sender_id: &str,
        dedup_key: &str,
    ) -> bool {
        self.notified_pairs.contains(&(
            conversation_id.to_owned(),
            sender_id.to_owned(),
            dedup_key.to_owned(),
        ))
    }

    pub(super) fn mark_notified(
        &mut self,
        conversation_id: &str,
        sender_id: &str,
        assigned: &AssignedPrompt,
    ) {
        self.notified_pairs.insert((
            conversation_id.to_owned(),
            sender_id.to_owned(),
            assigned.prompt.dedup_key.clone(),
        ));
        let entry = NotifiedEntry {
            conversation_id: conversation_id.to_owned(),
            sender_id: sender_id.to_owned(),
            session_id: assigned.prompt.record.execution.session_id.clone(),
            request_id: assigned.prompt.record.request_id.clone(),
            dedup_key: assigned.prompt.dedup_key.clone(),
            short_id: assigned.short_id.clone(),
            hash_hex: assigned.prompt.hash_hex.clone(),
            is_approval: is_approval_request(&assigned.prompt.record.request),
            settled_at: None,
            resolved_by_im: false,
            bare_stale_consumed: false,
        };
        if let Some(pos) = self.recent.iter().position(|existing| {
            existing.conversation_id == entry.conversation_id
                && existing.sender_id == entry.sender_id
                && existing.session_id == entry.session_id
                && existing.request_id == entry.request_id
        }) {
            self.recent.remove(pos);
        }
        self.recent.push_back(entry);
        while self.recent.len() > MAX_RECENT_NOTIFIED {
            self.recent.pop_front();
        }
    }

    pub(super) fn mark_resolved_by_im(
        &mut self,
        conversation_id: &str,
        sender_id: &str,
        session_id: &str,
        request_id: &str,
        now: Instant,
    ) {
        let hash_hex = interaction_hash_hex(session_id, request_id);
        for prefix in [
            INTERACTION_TURN_KEY_PREFIX,
            INTERACTION_PROACTIVE_KEY_PREFIX,
        ] {
            self.notified_pairs.remove(&(
                conversation_id.to_owned(),
                sender_id.to_owned(),
                format!("{prefix}{hash_hex}"),
            ));
        }
        if let Some(entry) = self.recent.iter_mut().rev().find(|existing| {
            existing.conversation_id == conversation_id
                && existing.sender_id == sender_id
                && existing.session_id == session_id
                && existing.request_id == request_id
        }) {
            entry.settled_at.get_or_insert(now);
            entry.resolved_by_im = true;
            entry.bare_stale_consumed = true;
        }
    }

    pub(super) fn mark_bare_stale_consumed(
        &mut self,
        conversation_id: &str,
        sender_id: &str,
        short_id: &str,
    ) {
        if let Some(entry) = self.recent.iter_mut().rev().find(|existing| {
            existing.conversation_id == conversation_id
                && existing.sender_id == sender_id
                && existing.short_id == short_id
        }) {
            entry.bare_stale_consumed = true;
        }
    }

    pub(super) fn prune_settled(
        &mut self,
        live_dedup_keys: &HashSet<String>,
        live_targets: &HashSet<(String, String, String)>,
        now: Instant,
    ) {
        self.notified_pairs
            .retain(|pair| live_targets.contains(pair));
        for entry in &mut self.recent {
            if !live_dedup_keys.contains(&entry.dedup_key) && entry.settled_at.is_none() {
                entry.settled_at = Some(now);
            }
        }
        self.recent.retain(|entry| {
            entry.settled_at.is_none_or(|settled| {
                now.saturating_duration_since(settled) <= RECENT_EXPLICIT_ID_TTL
            })
        });
    }

    pub(super) fn has_recent_external_settled_approval(
        &self,
        conversation_id: &str,
        sender_id: &str,
        now: Instant,
        exclude_dedup_key: &str,
    ) -> bool {
        self.recent.iter().any(|entry| {
            entry.conversation_id == conversation_id
                && entry.sender_id == sender_id
                && entry.is_approval
                && !entry.resolved_by_im
                && entry.dedup_key != exclude_dedup_key
                && entry.settled_at.is_some_and(|settled| {
                    now.saturating_duration_since(settled) <= RECENT_EXTERNAL_SETTLEMENT_GUARD_TTL
                })
        })
    }

    pub(super) fn recent_for(&self, conversation_id: &str, sender_id: &str) -> Vec<NotifiedEntry> {
        self.recent
            .iter()
            .filter(|entry| {
                entry.conversation_id == conversation_id && entry.sender_id == sender_id
            })
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfirmationKind {
    Approved,
    Denied,
    Answered,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApprovalHintScope {
    Basic,
    Session,
    Always,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ReplyDecision {
    Respond {
        session_id: String,
        request_id: String,
        short_id: String,
        answer: InteractionAnswer,
        confirmation: ConfirmationKind,
    },
    AlreadyResolved {
        short_id: String,
        consume_bare_stale: bool,
    },
    NeedExplicitCommand {
        short_id: String,
        scope: ApprovalHintScope,
    },
    NeedExplicitShortId {
        short_id: String,
    },
    NeedDisambiguation {
        candidates: Vec<CandidateSummary>,
    },
    NeedQuestionAnswers {
        short_id: String,
        expected_count: usize,
    },
    UnknownShortId {
        requested_id: String,
        active: Vec<CandidateSummary>,
    },
    DesktopOnly {
        short_id: String,
    },
    NotInteractive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CandidateSummary {
    pub short_id: String,
    pub kind: PromptCategory,
    pub summary: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PromptCategory {
    Approval,
    Question,
    Desktop,
}

pub(super) fn interaction_hash_hex(session_id: &str, request_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(session_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(request_id.as_bytes());
    hex::encode(hasher.finalize())
}

pub(in crate::owner) fn is_desktop_only_settings_approval(request: &InteractionRequest) -> bool {
    matches!(
        request,
        InteractionRequest::ServiceApproval {
            service, tool_name, ..
        } if (service == "settings" && tool_name == crate::owner::settings_tools::UPDATE)
            || (service == "quick_tools"
                && tool_name == crate::owner::quick_tools_tools::UPDATE)
    )
}

pub(super) fn build_pending_prompt(
    record: InteractionRecord,
    worker_title: Option<String>,
    child_summary: Option<String>,
    is_active_turn: bool,
) -> PendingPrompt {
    let hash_hex = interaction_hash_hex(&record.execution.session_id, &record.request_id);
    let prefix = if is_active_turn {
        INTERACTION_TURN_KEY_PREFIX
    } else {
        INTERACTION_PROACTIVE_KEY_PREFIX
    };
    let dedup_key = format!("{prefix}{hash_hex}");
    PendingPrompt {
        record,
        worker_title,
        child_summary,
        dedup_key,
        hash_hex,
    }
}

pub(super) fn assign_short_ids(prompts: Vec<PendingPrompt>) -> Vec<AssignedPrompt> {
    let mut len = SHORT_ID_BASE_LEN;
    while len < SHORT_ID_MAX_LEN {
        let prefixes: BTreeSet<&str> = prompts.iter().map(|p| &p.hash_hex[..len]).collect();
        if prefixes.len() == prompts.len() {
            break;
        }
        len += 2;
    }
    prompts
        .into_iter()
        .map(|prompt| {
            let short_id = prompt.hash_hex[..len.min(prompt.hash_hex.len())].to_owned();
            AssignedPrompt { prompt, short_id }
        })
        .collect()
}

pub(super) fn is_approval_request(request: &InteractionRequest) -> bool {
    if is_desktop_only_settings_approval(request) {
        return false;
    }
    matches!(
        request,
        InteractionRequest::Permissions { .. }
            | InteractionRequest::ServiceApproval { .. }
            | InteractionRequest::SessionApproval { .. }
            | InteractionRequest::ClientCapability { .. }
            | InteractionRequest::ComputerApp { .. }
    )
}

pub(super) fn prompt_category(request: &InteractionRequest) -> PromptCategory {
    if is_desktop_only_settings_approval(request) {
        return PromptCategory::Desktop;
    }
    match request {
        InteractionRequest::Question { .. } => PromptCategory::Question,
        InteractionRequest::Form { .. } | InteractionRequest::SystemPermission { .. } => {
            PromptCategory::Desktop
        }
        _ => PromptCategory::Approval,
    }
}

fn approval_hint_scope(request: &InteractionRequest) -> ApprovalHintScope {
    match request {
        InteractionRequest::Permissions { .. } => ApprovalHintScope::Session,
        InteractionRequest::ComputerApp { allow_always, .. } => {
            if *allow_always {
                ApprovalHintScope::Always
            } else {
                ApprovalHintScope::Session
            }
        }
        _ => ApprovalHintScope::Basic,
    }
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (count, ch) in collapsed.chars().enumerate() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn summarize_permissions(permissions: &maka_sandbox::grant::Permissions) -> String {
    let mut parts = Vec::new();
    match &permissions.network {
        Network::Denied => {}
        Network::Allowed => parts.push("network: allowed".to_owned()),
        Network::Restricted { destinations } => {
            let hosts: Vec<String> = destinations
                .iter()
                .take(4)
                .map(|d| format!("{}:{}", d.host(), d.port()))
                .collect();
            let suffix = if destinations.len() > 4 { ", ..." } else { "" };
            parts.push(format!("network: {}{suffix}", hosts.join(", ")));
        }
    }
    for rule in permissions.filesystem.iter().take(4) {
        let access = match rule.access {
            filesystem::Access::Read => "read",
            filesystem::Access::Write => "write",
            filesystem::Access::Deny => "deny",
        };
        parts.push(format!("{access} {}", rule.path.display()));
    }
    if permissions.filesystem.len() > 4 {
        parts.push(format!("+{} paths", permissions.filesystem.len() - 4));
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join("; ")
    }
}

fn summarize_capability(
    capability: GrantCapability,
    scope: &GrantScope,
    tool_name: &str,
) -> String {
    let cap = match capability {
        GrantCapability::Browser => "browser",
        GrantCapability::BrowserDownload => "browser_download",
        GrantCapability::BrowserHistory => "browser_history",
        GrantCapability::BrowserUpload => "browser_upload",
        GrantCapability::ComputerUse => "computer_use",
        GrantCapability::ComputerAudio => "computer_audio",
        GrantCapability::DesktopMcp => "desktop_mcp",
        GrantCapability::Mcp => "mcp",
    };
    match scope {
        GrantScope::BrowserOrigin { origin, .. } => format!("{cap} ({origin})"),
        GrantScope::BrowserProfile { browser_id, .. } => format!("{cap} ({browser_id})"),
        GrantScope::McpTool {
            server_id,
            tool_name,
        } => format!("{cap} ({server_id}.{tool_name})"),
        GrantScope::ComputerApp { application_id, .. } => format!("{cap} ({application_id})"),
        GrantScope::Capability {} => {
            if tool_name.is_empty() {
                cap.to_owned()
            } else {
                format!("{cap} ({tool_name})")
            }
        }
    }
}

pub(super) fn summarize_child_approval(
    child_record: Option<&InteractionRecord>,
    answer: &SessionApprovalAnswer,
) -> String {
    if let Some(child) = child_record {
        match (&child.request, answer) {
            (
                InteractionRequest::ServiceApproval {
                    tool_name,
                    service,
                    method,
                    ..
                },
                SessionApprovalAnswer::ServiceApproval { .. },
            ) => return format!("{tool_name} ({service}.{method})"),
            (
                InteractionRequest::ClientCapability { target, .. },
                SessionApprovalAnswer::ClientCapability { .. },
            ) => {
                return summarize_capability(target.capability, &target.scope, &target.tool_name);
            }
            (
                InteractionRequest::ComputerApp { display, .. },
                SessionApprovalAnswer::ComputerApp { decision },
            ) => return format!("{} ({decision:?})", display.name),
            (
                InteractionRequest::Permissions { request, .. },
                SessionApprovalAnswer::Permissions {
                    decision:
                        maka_agent_facts::interaction::PermissionApproval::Allow { permissions, scope },
                },
            ) => {
                let scope_label = match scope {
                    PermissionScope::Once => "once",
                    PermissionScope::Run => "run",
                    PermissionScope::Session => "session",
                };
                let reason = truncate_single_line(&request.reason, 80);
                return format!(
                    "{reason} ({scope_label}: {})",
                    summarize_permissions(permissions)
                );
            }
            _ => {}
        }
    }
    summarize_session_approval(answer)
}

fn summarize_session_approval(answer: &SessionApprovalAnswer) -> String {
    match answer {
        SessionApprovalAnswer::ServiceApproval { .. } => "service approval".to_owned(),
        SessionApprovalAnswer::Permissions {
            decision:
                maka_agent_facts::interaction::PermissionApproval::Allow { permissions, scope },
        } => {
            let scope_label = match scope {
                PermissionScope::Once => "once",
                PermissionScope::Run => "run",
                PermissionScope::Session => "session",
            };
            format!(
                "permissions ({scope_label}): {}",
                summarize_permissions(permissions)
            )
        }
        SessionApprovalAnswer::ClientCapability { .. } => "client capability".to_owned(),
        SessionApprovalAnswer::ComputerApp { decision } => format!("computer app ({decision:?})"),
    }
}

fn candidate_summary(assigned: &AssignedPrompt) -> CandidateSummary {
    let summary = match &assigned.prompt.record.request {
        InteractionRequest::Permissions { request, .. } => {
            truncate_single_line(&request.reason, 80)
        }
        InteractionRequest::ServiceApproval {
            tool_name,
            service,
            method,
            ..
        } => truncate_single_line(&format!("{tool_name} ({service}.{method})"), 80),
        InteractionRequest::SessionApproval { answer, .. } => {
            let detail = assigned
                .prompt
                .child_summary
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| summarize_session_approval(answer));
            truncate_single_line(&detail, 80)
        }
        InteractionRequest::ClientCapability { target, .. } => truncate_single_line(
            &summarize_capability(target.capability, &target.scope, &target.tool_name),
            80,
        ),
        InteractionRequest::ComputerApp { display, .. } => truncate_single_line(&display.name, 80),
        InteractionRequest::Question { questions, .. } => questions
            .first()
            .map(|q| truncate_single_line(&q.question, 80))
            .unwrap_or_default(),
        InteractionRequest::Form { message, .. } => truncate_single_line(message, 80),
        InteractionRequest::SystemPermission { application, .. } => {
            truncate_single_line(application, 80)
        }
    };
    CandidateSummary {
        short_id: assigned.short_id.clone(),
        kind: prompt_category(&assigned.prompt.record.request),
        summary,
    }
}

pub(super) fn format_prompt(
    assigned: &AssignedPrompt,
    is_active_turn: bool,
    has_multiple: bool,
    language: Language,
) -> String {
    let id = &assigned.short_id;
    let mut lines = Vec::new();
    match &assigned.prompt.record.request {
        InteractionRequest::Question { .. } => lines.push(i18n::question_header(language, id)),
        InteractionRequest::Form { .. } | InteractionRequest::SystemPermission { .. } => {
            lines.push(i18n::desktop_header(language, id));
        }
        _ => lines.push(i18n::approval_header(language, id)),
    }
    if let Some(title) = &assigned.prompt.worker_title {
        lines.push(i18n::source_worker(
            language,
            &truncate_single_line(title, SUMMARY_MAX_CHARS),
        ));
    }

    match &assigned.prompt.record.request {
        InteractionRequest::Permissions {
            tool_use_id,
            request,
            ..
        } => {
            lines.push(i18n::reason_line(
                language,
                &truncate_single_line(&request.reason, SUMMARY_MAX_CHARS),
            ));
            if let Some(cmd) = &request.command {
                lines.push(i18n::command_line(
                    language,
                    &truncate_single_line(&cmd.command, SUMMARY_MAX_CHARS),
                ));
                lines.push(i18n::cwd_line(
                    language,
                    &truncate_single_line(&cmd.cwd, SUMMARY_MAX_CHARS),
                ));
            }
            lines.push(i18n::permissions_line(
                language,
                &summarize_permissions(&request.permissions),
            ));
            lines.push(String::new());
            if tool_use_id.is_none() {
                lines.push(i18n::approval_options_run_session(language).to_owned());
            } else {
                lines.push(i18n::approval_options_once_session(language).to_owned());
            }
        }
        InteractionRequest::ServiceApproval {
            tool_name,
            service,
            method,
            ..
        } => {
            lines.push(i18n::service_line(language, method, service, tool_name));
            lines.push(String::new());
            lines.push(i18n::approval_options_basic(language).to_owned());
        }
        InteractionRequest::SessionApproval { answer, .. } => {
            let detail = assigned
                .prompt
                .child_summary
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| summarize_session_approval(answer));
            lines.push(i18n::session_approval_line(
                language,
                &truncate_single_line(&detail, SUMMARY_MAX_CHARS),
            ));
            lines.push(String::new());
            lines.push(i18n::approval_options_basic(language).to_owned());
        }
        InteractionRequest::ClientCapability { target, .. } => {
            lines.push(i18n::capability_line(
                language,
                &summarize_capability(target.capability, &target.scope, &target.tool_name),
            ));
            lines.push(String::new());
            lines.push(i18n::approval_options_basic(language).to_owned());
        }
        InteractionRequest::ComputerApp {
            display,
            allow_always,
            ..
        } => {
            lines.push(i18n::app_line(
                language,
                &truncate_single_line(&display.name, SUMMARY_MAX_CHARS),
            ));
            if let Some(warning) = &display.warning {
                lines.push(i18n::reason_line(
                    language,
                    &truncate_single_line(warning, SUMMARY_MAX_CHARS),
                ));
            }
            lines.push(String::new());
            if *allow_always {
                lines.push(i18n::approval_options_app_always(language).to_owned());
            } else {
                lines.push(i18n::approval_options_once_session(language).to_owned());
            }
        }
        InteractionRequest::Question { questions, .. } => {
            for (q_idx, q) in questions.iter().enumerate() {
                if questions.len() > 1 {
                    lines.push(format!("Q{}: {}", q_idx + 1, q.question.trim()));
                } else {
                    lines.push(q.question.trim().to_owned());
                }
                for (opt_idx, opt) in q.options.iter().enumerate() {
                    if let Some(desc) = &opt.description {
                        lines.push(format!("{}. {} - {}", opt_idx + 1, opt.label, desc));
                    } else {
                        lines.push(format!("{}. {}", opt_idx + 1, opt.label));
                    }
                }
            }
            lines.push(String::new());
            if !is_active_turn {
                lines.push(i18n::question_footer_background(language, id));
            } else if questions.len() == 1 {
                lines.push(i18n::question_footer_single(language).to_owned());
            } else {
                let count = questions.len().to_string();
                lines.push(i18n::question_footer_multi(language, &count));
            }
        }
        InteractionRequest::SystemPermission {
            grants,
            application,
            ..
        } => {
            let grant_names: Vec<&str> = grants
                .iter()
                .map(|g| match g {
                    SystemPermissionGrant::Accessibility => "Accessibility",
                    SystemPermissionGrant::ScreenRecording => "Screen Recording",
                })
                .collect();
            lines.push(i18n::system_permission_line(
                language,
                application,
                &grant_names.join(", "),
            ));
            lines.push(String::new());
            lines.push(i18n::system_permission_footer(language).to_owned());
        }
        InteractionRequest::Form { message, .. } => {
            lines.push(truncate_single_line(message, SUMMARY_MAX_CHARS));
            lines.push(String::new());
            lines.push(i18n::form_notice(language).to_owned());
        }
    }

    if has_multiple {
        lines.push(i18n::multi_id_hint(language, id));
    }

    lines.join("\n")
}

fn format_candidate_list(candidates: &[CandidateSummary], language: Language) -> String {
    candidates
        .iter()
        .map(|c| {
            let kind_label = match c.kind {
                PromptCategory::Approval => i18n::kind_approval(language),
                PromptCategory::Question => i18n::kind_question(language),
                PromptCategory::Desktop => i18n::kind_desktop(language),
            };
            format!("- #{} [{}] {}", c.short_id, kind_label, c.summary)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn format_confirmation(
    kind: ConfirmationKind,
    short_id: &str,
    language: Language,
) -> String {
    match kind {
        ConfirmationKind::Approved => i18n::confirmed_approved(language, short_id),
        ConfirmationKind::Denied => i18n::confirmed_denied(language, short_id),
        ConfirmationKind::Answered => i18n::confirmed_answered(language, short_id),
        ConfirmationKind::Cancelled => i18n::confirmed_cancelled(language, short_id),
    }
}

pub(super) fn format_already_resolved(short_id: &str, language: Language) -> String {
    i18n::already_resolved(language, short_id)
}

pub(super) fn format_authorization_changed(short_id: &str, language: Language) -> String {
    i18n::authorization_changed(language, short_id)
}

pub(super) fn format_failed_response(short_id: &str, language: Language) -> String {
    i18n::failed_response(language, short_id)
}

pub(super) fn format_non_response(decision: &ReplyDecision, language: Language) -> Option<String> {
    match decision {
        ReplyDecision::AlreadyResolved { short_id, .. } => {
            Some(i18n::already_resolved(language, short_id))
        }
        ReplyDecision::NeedExplicitCommand { short_id, scope } => Some(match scope {
            ApprovalHintScope::Basic => i18n::ambiguous_approval(language, short_id),
            ApprovalHintScope::Session => i18n::ambiguous_approval_session(language, short_id),
            ApprovalHintScope::Always => i18n::ambiguous_approval_always(language, short_id),
        }),
        ReplyDecision::NeedExplicitShortId { short_id } => {
            Some(i18n::need_explicit_short_id(language, short_id))
        }
        ReplyDecision::NeedDisambiguation { candidates } => {
            let count = candidates.len().to_string();
            let list = format_candidate_list(candidates, language);
            Some(i18n::need_disambiguation(language, &count, &list))
        }
        ReplyDecision::NeedQuestionAnswers {
            short_id,
            expected_count,
        } => {
            let count = expected_count.to_string();
            Some(i18n::need_question_answers(language, &count, short_id))
        }
        ReplyDecision::UnknownShortId {
            requested_id,
            active,
        } => {
            if active.is_empty() {
                Some(i18n::unknown_short_id(language, requested_id))
            } else {
                let list = format_candidate_list(active, language);
                Some(i18n::unknown_short_id_with_active(
                    language,
                    requested_id,
                    &list,
                ))
            }
        }
        ReplyDecision::DesktopOnly { short_id } => {
            Some(i18n::desktop_only_reply(language, short_id))
        }
        ReplyDecision::Respond { .. } | ReplyDecision::NotInteractive => None,
    }
}

fn is_hex_prefix(token: &str) -> bool {
    (SHORT_ID_BASE_LEN..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit())
}

fn split_explicit_short_id(trimmed: &str) -> Option<(String, &str)> {
    let rest = trimmed.strip_prefix('#')?;
    let end = rest
        .find(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')
        .unwrap_or(rest.len());
    let token = &rest[..end];
    if !is_hex_prefix(token) {
        return None;
    }
    let after =
        rest[end..].trim_start_matches(|ch: char| ch == ':' || ch == '：' || ch.is_whitespace());
    Some((token.to_ascii_lowercase(), after))
}

fn split_bare_short_id<'a>(
    trimmed: &'a str,
    active: &[AddressablePrompt],
) -> Option<(String, &'a str)> {
    let end = trimmed.find(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')?;
    let token = &trimmed[..end];
    if !is_hex_prefix(token) {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let matches_active = active.iter().any(|item| {
        item.assigned.short_id == lower || item.assigned.prompt.hash_hex.starts_with(lower.as_str())
    });
    if !matches_active {
        return None;
    }
    let after =
        trimmed[end..].trim_start_matches(|ch: char| ch == ':' || ch == '：' || ch.is_whitespace());
    if after.is_empty() {
        return None;
    }
    Some((lower, after))
}

fn normalize_command(body: &str) -> String {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApprovalCommand {
    AllowOnce,
    AllowSession,
    AllowAlways,
    Deny,
}

fn parse_approval_command(body: &str) -> Option<ApprovalCommand> {
    let normalized = normalize_command(body);
    match normalized.as_str() {
        "1" | "allow" | "allow once" | "once" | "approve" | "yes" | "批准" | "允许" | "同意"
        | "仅本次允许" | "本次允许" | "本轮允许" | "核准" | "允許" | "僅此次允許" => {
            Some(ApprovalCommand::AllowOnce)
        }
        "2" | "deny" | "reject" | "no" | "cancel" | "拒绝" | "不允许" | "不同意" | "取消"
        | "拒絕" | "不允許" => Some(ApprovalCommand::Deny),
        "3"
        | "session"
        | "allow session"
        | "allow for session"
        | "本次会话允许"
        | "会话允许"
        | "本次工作階段允許" => Some(ApprovalCommand::AllowSession),
        "4" | "always" | "allow always" | "总是允许" | "一律允許" => {
            Some(ApprovalCommand::AllowAlways)
        }
        _ => None,
    }
}

fn parse_cancel_command(body: &str) -> bool {
    matches!(normalize_command(body).as_str(), "cancel" | "取消")
}

fn is_single_question_option_number(body: &str, question: &InteractionQuestion) -> bool {
    let trimmed = body.trim();
    trimmed
        .parse::<usize>()
        .is_ok_and(|index| (1..=question.options.len()).contains(&index))
}

fn resolve_single_question(body: &str, question: &InteractionQuestion) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(index) = trimmed.parse::<usize>()
        && (1..=question.options.len()).contains(&index)
    {
        return Some(question.options[index - 1].label.clone());
    }
    if let Some(matched) = question
        .options
        .iter()
        .find(|opt| opt.label.eq_ignore_ascii_case(trimmed))
    {
        return Some(matched.label.clone());
    }
    Some(trimmed.to_owned())
}

fn parse_question_answers(
    body: &str,
    questions: &[InteractionQuestion],
) -> Option<Vec<Option<String>>> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if questions.len() == 1 {
        let answer = resolve_single_question(trimmed, &questions[0])?;
        return Some(vec![Some(answer)]);
    }
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() == questions.len() {
        let mut answers = Vec::with_capacity(questions.len());
        for (line, q) in lines.iter().zip(questions.iter()) {
            answers.push(Some(resolve_single_question(line, q)?));
        }
        return Some(answers);
    }
    if lines.len() == 1 {
        let tokens: Vec<&str> = trimmed
            .split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '/' || ch == '，')
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.len() == questions.len()
            && tokens.iter().zip(questions.iter()).all(|(tok, q)| {
                tok.parse::<usize>()
                    .is_ok_and(|idx| (1..=q.options.len()).contains(&idx))
            })
        {
            let mut answers = Vec::with_capacity(questions.len());
            for (tok, q) in tokens.iter().zip(questions.iter()) {
                answers.push(Some(resolve_single_question(tok, q)?));
            }
            return Some(answers);
        }
    }
    None
}

fn parse_for_target(target: &AssignedPrompt, body: &str) -> ReplyDecision {
    let session_id = target.prompt.record.execution.session_id.clone();
    let request_id = target.prompt.record.request_id.clone();
    let short_id = target.short_id.clone();
    let scope = approval_hint_scope(&target.prompt.record.request);

    match &target.prompt.record.request {
        InteractionRequest::Permissions {
            tool_use_id,
            request,
            ..
        } => match parse_approval_command(body) {
            Some(ApprovalCommand::AllowOnce) => {
                let grant_scope = if tool_use_id.is_none() {
                    PermissionScope::Run
                } else {
                    PermissionScope::Once
                };
                ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::Permissions {
                        decision: PermissionDecision::Allow {
                            permissions: request.permissions.clone(),
                            scope: grant_scope,
                        },
                    },
                    confirmation: ConfirmationKind::Approved,
                }
            }
            Some(ApprovalCommand::AllowSession) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::Permissions {
                    decision: PermissionDecision::Allow {
                        permissions: request.permissions.clone(),
                        scope: PermissionScope::Session,
                    },
                },
                confirmation: ConfirmationKind::Approved,
            },
            Some(ApprovalCommand::Deny) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::Permissions {
                    decision: PermissionDecision::Deny,
                },
                confirmation: ConfirmationKind::Denied,
            },
            Some(ApprovalCommand::AllowAlways) | None => {
                ReplyDecision::NeedExplicitCommand { short_id, scope }
            }
        },
        req @ InteractionRequest::ServiceApproval { .. }
            if is_desktop_only_settings_approval(req) =>
        {
            ReplyDecision::DesktopOnly { short_id }
        }
        InteractionRequest::ServiceApproval { .. } => match parse_approval_command(body) {
            Some(ApprovalCommand::AllowOnce) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::ServiceApproval {
                    decision: Decision::Allow,
                },
                confirmation: ConfirmationKind::Approved,
            },
            Some(ApprovalCommand::Deny) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::ServiceApproval {
                    decision: Decision::Deny,
                },
                confirmation: ConfirmationKind::Denied,
            },
            _ => ReplyDecision::NeedExplicitCommand { short_id, scope },
        },
        InteractionRequest::SessionApproval { .. } => match parse_approval_command(body) {
            Some(ApprovalCommand::AllowOnce) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::SessionApproval {
                    decision: Decision::Allow,
                },
                confirmation: ConfirmationKind::Approved,
            },
            Some(ApprovalCommand::Deny) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::SessionApproval {
                    decision: Decision::Deny,
                },
                confirmation: ConfirmationKind::Denied,
            },
            _ => ReplyDecision::NeedExplicitCommand { short_id, scope },
        },
        InteractionRequest::ClientCapability { .. } => match parse_approval_command(body) {
            Some(ApprovalCommand::AllowOnce) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::ClientCapability {
                    decision: Decision::Allow,
                },
                confirmation: ConfirmationKind::Approved,
            },
            Some(ApprovalCommand::Deny) => ReplyDecision::Respond {
                session_id,
                request_id,
                short_id,
                answer: InteractionAnswer::ClientCapability {
                    decision: Decision::Deny,
                },
                confirmation: ConfirmationKind::Denied,
            },
            _ => ReplyDecision::NeedExplicitCommand { short_id, scope },
        },
        InteractionRequest::ComputerApp { allow_always, .. } => {
            match parse_approval_command(body) {
                Some(ApprovalCommand::AllowOnce) => ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::ComputerApp {
                        decision: ComputerAppDecision::Once,
                    },
                    confirmation: ConfirmationKind::Approved,
                },
                Some(ApprovalCommand::AllowSession) => ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::ComputerApp {
                        decision: ComputerAppDecision::Session,
                    },
                    confirmation: ConfirmationKind::Approved,
                },
                Some(ApprovalCommand::AllowAlways) if *allow_always => ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::ComputerApp {
                        decision: ComputerAppDecision::Always,
                    },
                    confirmation: ConfirmationKind::Approved,
                },
                Some(ApprovalCommand::Deny) => ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::ComputerApp {
                        decision: ComputerAppDecision::Deny,
                    },
                    confirmation: ConfirmationKind::Denied,
                },
                _ => ReplyDecision::NeedExplicitCommand { short_id, scope },
            }
        }
        InteractionRequest::Question { questions, .. } => {
            match parse_question_answers(body, questions) {
                Some(answers) => ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::Question { answers },
                    confirmation: ConfirmationKind::Answered,
                },
                None => ReplyDecision::NeedQuestionAnswers {
                    short_id,
                    expected_count: questions.len(),
                },
            }
        }
        InteractionRequest::SystemPermission { .. } => {
            if parse_cancel_command(body) {
                ReplyDecision::Respond {
                    session_id,
                    request_id,
                    short_id,
                    answer: InteractionAnswer::SystemPermissionCancel {},
                    confirmation: ConfirmationKind::Cancelled,
                }
            } else {
                ReplyDecision::DesktopOnly { short_id }
            }
        }
        InteractionRequest::Form { .. } => ReplyDecision::DesktopOnly { short_id },
    }
}

fn find_unconsumed_external_stale_approval(
    recent: &[NotifiedEntry],
    now: Instant,
) -> Option<&NotifiedEntry> {
    recent.iter().rev().find(|entry| {
        entry.is_approval
            && !entry.resolved_by_im
            && !entry.bare_stale_consumed
            && entry.settled_at.is_some_and(|settled| {
                now.saturating_duration_since(settled) <= RECENT_BARE_STALE_TTL
            })
    })
}

fn has_recent_external_settled_approval(
    recent: &[NotifiedEntry],
    now: Instant,
    exclude_dedup_key: &str,
) -> bool {
    recent.iter().any(|entry| {
        entry.is_approval
            && !entry.resolved_by_im
            && entry.dedup_key != exclude_dedup_key
            && entry.settled_at.is_some_and(|settled| {
                now.saturating_duration_since(settled) <= RECENT_EXTERNAL_SETTLEMENT_GUARD_TTL
            })
    })
}

pub(super) fn parse_inbound_reply(
    text: &str,
    active: &[AddressablePrompt],
    recent: &[NotifiedEntry],
    now: Instant,
) -> ReplyDecision {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ReplyDecision::NotInteractive;
    }

    if let Some((requested_id, body)) = split_explicit_short_id(trimmed) {
        let matched: Vec<&AddressablePrompt> = active
            .iter()
            .filter(|item| {
                item.assigned.short_id == requested_id
                    || item
                        .assigned
                        .prompt
                        .hash_hex
                        .starts_with(requested_id.as_str())
            })
            .collect();
        return match matched.as_slice() {
            [only] => parse_for_target(&only.assigned, body),
            [] => {
                if let Some(stale) = recent.iter().rev().find(|entry| {
                    (entry.short_id == requested_id
                        || entry.hash_hex.starts_with(requested_id.as_str()))
                        && entry.settled_at.is_none_or(|settled| {
                            now.saturating_duration_since(settled) <= RECENT_EXPLICIT_ID_TTL
                        })
                }) {
                    ReplyDecision::AlreadyResolved {
                        short_id: stale.short_id.clone(),
                        consume_bare_stale: false,
                    }
                } else {
                    ReplyDecision::UnknownShortId {
                        requested_id,
                        active: active
                            .iter()
                            .map(|item| candidate_summary(&item.assigned))
                            .collect(),
                    }
                }
            }
            many => ReplyDecision::NeedDisambiguation {
                candidates: many
                    .iter()
                    .map(|item| candidate_summary(&item.assigned))
                    .collect(),
            },
        };
    }

    if let Some((requested_id, body)) = split_bare_short_id(trimmed, active) {
        let matched: Vec<&AddressablePrompt> = active
            .iter()
            .filter(|item| {
                item.assigned.short_id == requested_id
                    || item
                        .assigned
                        .prompt
                        .hash_hex
                        .starts_with(requested_id.as_str())
            })
            .collect();
        if let [only] = matched.as_slice() {
            return parse_for_target(&only.assigned, body);
        }
        return ReplyDecision::NeedDisambiguation {
            candidates: matched
                .iter()
                .map(|item| candidate_summary(&item.assigned))
                .collect(),
        };
    }

    if active.is_empty() {
        if parse_approval_command(trimmed).is_some()
            && let Some(stale) = find_unconsumed_external_stale_approval(recent, now)
        {
            return ReplyDecision::AlreadyResolved {
                short_id: stale.short_id.clone(),
                consume_bare_stale: true,
            };
        }
        return ReplyDecision::NotInteractive;
    }

    let is_approval_cmd = parse_approval_command(trimmed).is_some();
    let bare_candidates: Vec<&AddressablePrompt> = active
        .iter()
        .filter(|item| match &item.assigned.prompt.record.request {
            InteractionRequest::Form { .. } => false,
            InteractionRequest::SystemPermission { .. } => parse_cancel_command(trimmed),
            InteractionRequest::Question { questions, .. } => {
                if !item.bare_reply_eligible {
                    false
                } else if item.is_active_turn {
                    true
                } else {
                    questions.len() == 1 && is_single_question_option_number(trimmed, &questions[0])
                }
            }
            req if is_desktop_only_settings_approval(req) => false,
            _ => item.is_active_turn || is_approval_cmd,
        })
        .collect();

    match bare_candidates.as_slice() {
        [] => ReplyDecision::NotInteractive,
        [only] => {
            let req = &only.assigned.prompt.record.request;
            if is_approval_request(req) {
                if !only.bare_reply_eligible {
                    if is_approval_cmd {
                        if let Some(stale) = find_unconsumed_external_stale_approval(recent, now) {
                            return ReplyDecision::AlreadyResolved {
                                short_id: stale.short_id.clone(),
                                consume_bare_stale: true,
                            };
                        }
                        return ReplyDecision::NeedExplicitShortId {
                            short_id: only.assigned.short_id.clone(),
                        };
                    }
                    return if only.is_active_turn {
                        ReplyDecision::NeedExplicitCommand {
                            short_id: only.assigned.short_id.clone(),
                            scope: approval_hint_scope(req),
                        }
                    } else {
                        ReplyDecision::NotInteractive
                    };
                }
                if has_recent_external_settled_approval(
                    recent,
                    now,
                    &only.assigned.prompt.dedup_key,
                ) {
                    if is_approval_cmd {
                        return ReplyDecision::NeedExplicitShortId {
                            short_id: only.assigned.short_id.clone(),
                        };
                    }
                    return if only.is_active_turn {
                        ReplyDecision::NeedExplicitCommand {
                            short_id: only.assigned.short_id.clone(),
                            scope: approval_hint_scope(req),
                        }
                    } else {
                        ReplyDecision::NotInteractive
                    };
                }
            }
            parse_for_target(&only.assigned, trimmed)
        }
        many => ReplyDecision::NeedDisambiguation {
            candidates: many
                .iter()
                .map(|item| candidate_summary(&item.assigned))
                .collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        capability::FormRequester,
        durable::{AuthorizationObligation, ExecutionIdentity, ModelAttemptId, RunId, ToolKey},
        interaction::{
            ComputerAppDisplay, GrantTarget, PermissionCommand, PermissionRequest,
            PermissionSource, QuestionOption,
        },
    };
    use maka_sandbox::{
        grant,
        workspace::{BindingStamp, PermissionBasis},
    };
    use uuid::Uuid;

    fn exec(session: &str, turn: &str) -> ExecutionIdentity {
        ExecutionIdentity {
            session_id: session.into(),
            turn_id: turn.into(),
            run_id: RunId::new(),
        }
    }

    fn basis() -> PermissionBasis {
        PermissionBasis {
            boundary_revision: 1,
            binding: BindingStamp {
                id: Uuid::new_v4(),
                permission_epoch: 1,
            },
        }
    }

    fn permission_record(
        session: &str,
        req_id: &str,
        tool_use_id: Option<&str>,
    ) -> InteractionRecord {
        InteractionRecord {
            execution: exec(session, "turn-1"),
            request_id: req_id.into(),
            created_at: 100,
            request: InteractionRequest::Permissions {
                target: AuthorizationObligation::Tool {
                    tool: ToolKey {
                        attempt: ModelAttemptId::new(),
                        call: tool_use_id.unwrap_or("call-1").into(),
                    },
                },
                tool_use_id: tool_use_id.map(str::to_owned),
                basis: basis(),
                request: PermissionRequest {
                    reason: "Fetch release metadata".into(),
                    command: Some(PermissionCommand {
                        command: "curl https://example.com".into(),
                        cwd: "/tmp".into(),
                    }),
                    permissions: grant::Permissions {
                        filesystem: Vec::new(),
                        network: Network::Allowed,
                    },
                    source: PermissionSource::Processes,
                },
            },
            outcome: None,
        }
    }

    fn question_record(session: &str, req_id: &str, count: usize) -> InteractionRecord {
        let mut questions = Vec::new();
        for i in 0..count {
            questions.push(InteractionQuestion {
                question: format!("Choose option for Q{}", i + 1),
                options: vec![
                    QuestionOption {
                        label: "Staging".into(),
                        description: Some("Pre-production".into()),
                    },
                    QuestionOption {
                        label: "Production".into(),
                        description: None,
                    },
                ],
            });
        }
        InteractionRecord {
            execution: exec(session, "turn-1"),
            request_id: req_id.into(),
            created_at: 200,
            request: InteractionRequest::Question {
                tool_use_id: "tu-q1".into(),
                questions,
            },
            outcome: None,
        }
    }

    fn addressable(
        prompts: Vec<AssignedPrompt>,
        is_active_turn: bool,
        bare_reply_eligible: bool,
    ) -> Vec<AddressablePrompt> {
        prompts
            .into_iter()
            .map(|assigned| AddressablePrompt {
                assigned,
                is_active_turn,
                bare_reply_eligible,
            })
            .collect()
    }

    #[test]
    fn approval_parser_is_fail_closed_for_ambiguous_text_and_exact_for_commands() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-perm-1", Some("tu-1")),
            None,
            None,
            true,
        )]);
        let id = assigned[0].short_id.clone();
        let active = addressable(assigned, true, true);
        let now = Instant::now();

        for ambiguous in [
            "sounds good maybe?",
            "ok let's try later",
            "allow?",
            "yes please go ahead",
            "1 or 2",
            "hello there",
            "好吧也许可以",
        ] {
            assert_eq!(
                parse_inbound_reply(ambiguous, &active, &[], now),
                ReplyDecision::NeedExplicitCommand {
                    short_id: id.clone(),
                    scope: ApprovalHintScope::Session,
                },
                "expected fail-closed for {ambiguous:?}"
            );
        }

        match parse_inbound_reply("allow", &active, &[], now) {
            ReplyDecision::Respond {
                answer:
                    InteractionAnswer::Permissions {
                        decision: PermissionDecision::Allow { scope, .. },
                    },
                confirmation: ConfirmationKind::Approved,
                ..
            } => assert_eq!(scope, PermissionScope::Once),
            other => panic!("unexpected allow decision: {other:?}"),
        }

        match parse_inbound_reply("3", &active, &[], now) {
            ReplyDecision::Respond {
                answer:
                    InteractionAnswer::Permissions {
                        decision: PermissionDecision::Allow { scope, .. },
                    },
                confirmation: ConfirmationKind::Approved,
                ..
            } => assert_eq!(scope, PermissionScope::Session),
            other => panic!("unexpected session allow decision: {other:?}"),
        }

        match parse_inbound_reply("deny", &active, &[], now) {
            ReplyDecision::Respond {
                answer:
                    InteractionAnswer::Permissions {
                        decision: PermissionDecision::Deny,
                    },
                confirmation: ConfirmationKind::Denied,
                ..
            } => {}
            other => panic!("unexpected deny decision: {other:?}"),
        }
    }

    #[test]
    fn undelivered_or_external_settlement_approval_blocks_bare_allow_while_im_chain_allows_bare() {
        let now = Instant::now();
        let a = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-a", Some("tu-a")),
            None,
            None,
            true,
        )]);
        let b = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-b", Some("tu-b")),
            None,
            None,
            true,
        )]);
        let mut tracker = InteractiveTracker::default();
        tracker.mark_notified("conv-1", "user-1", &a[0]);
        let live = HashSet::from([b[0].prompt.dedup_key.clone()]);
        let live_targets = HashSet::from([(
            "conv-1".to_owned(),
            "user-1".to_owned(),
            b[0].prompt.dedup_key.clone(),
        )]);
        tracker.prune_settled(&live, &live_targets, now);
        assert!(tracker.has_recent_external_settled_approval(
            "conv-1",
            "user-1",
            now,
            &b[0].prompt.dedup_key
        ));
        let recent = tracker.recent_for("conv-1", "user-1");

        let b_undelivered = addressable(b.clone(), true, false);
        assert_eq!(
            parse_inbound_reply("allow", &b_undelivered, &recent, now),
            ReplyDecision::AlreadyResolved {
                short_id: a[0].short_id.clone(),
                consume_bare_stale: true,
            }
        );
        assert_eq!(
            parse_inbound_reply("allow", &b_undelivered, &[], now),
            ReplyDecision::NeedExplicitShortId {
                short_id: b[0].short_id.clone(),
            }
        );

        // External/desktop settlement within guard TTL requires explicit #short_id.
        let b_delivered = addressable(b.clone(), true, true);
        assert_eq!(
            parse_inbound_reply("allow", &b_delivered, &recent, now),
            ReplyDecision::NeedExplicitShortId {
                short_id: b[0].short_id.clone(),
            }
        );
        match parse_inbound_reply(
            &format!("#{} allow", b[0].short_id),
            &b_delivered,
            &recent,
            now,
        ) {
            ReplyDecision::Respond {
                request_id,
                confirmation: ConfirmationKind::Approved,
                ..
            } => assert_eq!(request_id, "req-b"),
            other => panic!("explicit #short_id must approve #B: {other:?}"),
        }

        // After external guard TTL expires, delivered #B accepts bare allow.
        let after_ttl = now + RECENT_EXTERNAL_SETTLEMENT_GUARD_TTL + Duration::from_secs(1);
        assert!(!tracker.has_recent_external_settled_approval(
            "conv-1",
            "user-1",
            after_ttl,
            &b[0].prompt.dedup_key
        ));
        assert!(matches!(
            parse_inbound_reply("allow", &b_delivered, &recent, after_ttl),
            ReplyDecision::Respond { request_id, .. } if request_id == "req-b"
        ));

        // Normal consecutive IM-resolved approvals accept bare allow immediately once delivered.
        let mut im_tracker = InteractiveTracker::default();
        im_tracker.mark_notified("conv-1", "user-1", &a[0]);
        im_tracker.mark_resolved_by_im("conv-1", "user-1", "s1", "req-a", now);
        im_tracker.prune_settled(&live, &live_targets, now);
        assert!(!im_tracker.has_recent_external_settled_approval(
            "conv-1",
            "user-1",
            now,
            &b[0].prompt.dedup_key
        ));
        let im_recent = im_tracker.recent_for("conv-1", "user-1");
        assert!(matches!(
            parse_inbound_reply("allow", &b_delivered, &im_recent, now),
            ReplyDecision::Respond { request_id, .. } if request_id == "req-b"
        ));
    }

    #[test]
    fn executor_permission_request_uses_run_scope_on_allow() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-exec-1", None),
            None,
            None,
            true,
        )]);
        let active = addressable(assigned, true, true);
        match parse_inbound_reply("1", &active, &[], Instant::now()) {
            ReplyDecision::Respond {
                answer:
                    InteractionAnswer::Permissions {
                        decision: PermissionDecision::Allow { scope, .. },
                    },
                ..
            } => assert_eq!(scope, PermissionScope::Run),
            other => panic!("unexpected executor permission scope: {other:?}"),
        }
    }

    #[test]
    fn multiple_pending_prompts_require_short_id_prefix() {
        let assigned = assign_short_ids(vec![
            build_pending_prompt(
                permission_record("s1", "req-a", Some("tu-a")),
                None,
                None,
                true,
            ),
            build_pending_prompt(question_record("s1", "req-b", 1), None, None, true),
        ]);
        let id_a = assigned[0].short_id.clone();
        let id_b = assigned[1].short_id.clone();
        assert_ne!(id_a, id_b);
        let active = addressable(assigned, true, true);
        let now = Instant::now();

        assert!(matches!(
            parse_inbound_reply("allow", &active, &[], now),
            ReplyDecision::NeedDisambiguation { candidates } if candidates.len() == 2
        ));

        match parse_inbound_reply(&format!("#{id_a} deny"), &active, &[], now) {
            ReplyDecision::Respond {
                request_id,
                confirmation: ConfirmationKind::Denied,
                ..
            } => assert_eq!(request_id, "req-a"),
            other => panic!("expected targeted deny: {other:?}"),
        }

        match parse_inbound_reply(&format!("#{id_b} 2"), &active, &[], now) {
            ReplyDecision::Respond {
                request_id,
                answer: InteractionAnswer::Question { answers },
                confirmation: ConfirmationKind::Answered,
                ..
            } => {
                assert_eq!(request_id, "req-b");
                assert_eq!(answers, vec![Some("Production".to_owned())]);
            }
            other => panic!("expected targeted question answer: {other:?}"),
        }
    }

    #[test]
    fn question_supports_option_number_free_text_and_background_chat_passthrough() {
        let now = Instant::now();
        let single = assign_short_ids(vec![build_pending_prompt(
            question_record("s1", "req-q1", 1),
            None,
            None,
            true,
        )]);
        let active_turn_q = addressable(single.clone(), true, true);
        match parse_inbound_reply("1", &active_turn_q, &[], now) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("Staging".to_owned())]),
            other => panic!("unexpected option reply: {other:?}"),
        }
        match parse_inbound_reply("Use canary cluster", &active_turn_q, &[], now) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("Use canary cluster".to_owned())]),
            other => panic!("unexpected free-text reply: {other:?}"),
        }

        let background_q = addressable(single.clone(), false, true);
        assert_eq!(
            parse_inbound_reply("help me check tomorrow schedule", &background_q, &[], now),
            ReplyDecision::NotInteractive
        );
        match parse_inbound_reply("1", &background_q, &[], now) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("Staging".to_owned())]),
            other => panic!("expected background option number: {other:?}"),
        }
        match parse_inbound_reply(
            &format!("#{} canary-eu", single[0].short_id),
            &background_q,
            &[],
            now,
        ) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("canary-eu".to_owned())]),
            other => panic!("expected targeted background free-text: {other:?}"),
        }

        let multi = assign_short_ids(vec![build_pending_prompt(
            question_record("s1", "req-q2", 2),
            None,
            None,
            true,
        )]);
        let active_multi = addressable(multi.clone(), true, true);
        assert_eq!(
            parse_inbound_reply("only one line", &active_multi, &[], now),
            ReplyDecision::NeedQuestionAnswers {
                short_id: multi[0].short_id.clone(),
                expected_count: 2,
            }
        );
        match parse_inbound_reply("1\nCustom DB", &active_multi, &[], now) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(
                answers,
                vec![Some("Staging".to_owned()), Some("Custom DB".to_owned())]
            ),
            other => panic!("unexpected multi-question reply: {other:?}"),
        }
        match parse_inbound_reply("1, 2", &active_multi, &[], now) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(
                answers,
                vec![Some("Staging".to_owned()), Some("Production".to_owned())]
            ),
            other => panic!("unexpected shorthand multi-question reply: {other:?}"),
        }
    }

    #[test]
    fn form_and_system_permission_do_not_hijack_normal_chat() {
        let now = Instant::now();
        let form = assign_short_ids(vec![build_pending_prompt(
            InteractionRecord {
                execution: exec("s1", "t1"),
                request_id: "req-form".into(),
                created_at: 100,
                request: InteractionRequest::Form {
                    tool_use_id: "tu-f".into(),
                    message: "Fill details".into(),
                    requester: FormRequester {
                        name: "test".into(),
                        source: None,
                    },
                    fields: Vec::new(),
                },
                outcome: None,
            },
            None,
            None,
            false,
        )]);
        let form_active = addressable(form.clone(), false, true);
        assert_eq!(
            parse_inbound_reply("hello makabot", &form_active, &[], now),
            ReplyDecision::NotInteractive
        );
        assert_eq!(
            parse_inbound_reply(&format!("#{} ok", form[0].short_id), &form_active, &[], now),
            ReplyDecision::DesktopOnly {
                short_id: form[0].short_id.clone(),
            }
        );

        let sys = assign_short_ids(vec![build_pending_prompt(
            InteractionRecord {
                execution: exec("s1", "t1"),
                request_id: "req-sys".into(),
                created_at: 100,
                request: InteractionRequest::SystemPermission {
                    tool_use_id: "tu-s".into(),
                    grants: vec![SystemPermissionGrant::Accessibility],
                    application: "Maka".into(),
                    application_location: None,
                },
                outcome: None,
            },
            None,
            None,
            false,
        )]);
        let sys_active = addressable(sys, false, true);
        assert_eq!(
            parse_inbound_reply("hello makabot", &sys_active, &[], now),
            ReplyDecision::NotInteractive
        );
        assert!(matches!(
            parse_inbound_reply("cancel", &sys_active, &[], now),
            ReplyDecision::Respond {
                answer: InteractionAnswer::SystemPermissionCancel {},
                confirmation: ConfirmationKind::Cancelled,
                ..
            }
        ));
    }

    #[test]
    fn stale_tracker_expires_and_never_permanently_hijacks_normal_chat() {
        let t0 = Instant::now();
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-stale", Some("tu-s")),
            None,
            None,
            true,
        )]);
        let mut tracker = InteractiveTracker::default();
        tracker.mark_notified("conv-1", "user-1", &assigned[0]);
        tracker.prune_settled(&HashSet::new(), &HashSet::new(), t0);
        let recent = tracker.recent_for("conv-1", "user-1");

        assert_eq!(
            parse_inbound_reply(
                &format!("#{} allow", assigned[0].short_id),
                &[],
                &recent,
                t0
            ),
            ReplyDecision::AlreadyResolved {
                short_id: assigned[0].short_id.clone(),
                consume_bare_stale: false,
            }
        );
        assert_eq!(
            parse_inbound_reply("allow", &[], &recent, t0),
            ReplyDecision::AlreadyResolved {
                short_id: assigned[0].short_id.clone(),
                consume_bare_stale: true,
            }
        );
        tracker.mark_bare_stale_consumed("conv-1", "user-1", &assigned[0].short_id);
        let after_consumed = tracker.recent_for("conv-1", "user-1");
        for normal in ["1", "2", "yes", "no", "同意", "取消", "allow"] {
            assert_eq!(
                parse_inbound_reply(normal, &[], &after_consumed, t0),
                ReplyDecision::NotInteractive,
                "bare stale must not hijack {normal:?} after single-shot consumption"
            );
        }

        let t_expired = t0 + RECENT_BARE_STALE_TTL + Duration::from_secs(1);
        for normal in ["1", "2", "yes", "no", "同意", "取消"] {
            assert_eq!(
                parse_inbound_reply(normal, &[], &recent, t_expired),
                ReplyDecision::NotInteractive,
                "expired stale must not hijack {normal:?}"
            );
        }

        let mut im_tracker = InteractiveTracker::default();
        im_tracker.mark_notified("conv-1", "user-1", &assigned[0]);
        im_tracker.mark_resolved_by_im("conv-1", "user-1", "s1", "req-stale", t0);
        let im_recent = im_tracker.recent_for("conv-1", "user-1");
        for normal in ["1", "2", "yes", "no", "同意", "取消"] {
            assert_eq!(
                parse_inbound_reply(normal, &[], &im_recent, t0),
                ReplyDecision::NotInteractive,
                "IM-resolved approval must not hijack {normal:?}"
            );
        }
    }

    #[test]
    fn computer_app_allow_always_hint_and_prompt_formatting_are_complete() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-fmt", Some("tu-1")),
            Some("Deploy API".into()),
            None,
            true,
        )]);
        let en = format_prompt(&assigned[0], true, true, Language::EN);
        assert!(en.contains(&format!("#{}", assigned[0].short_id)));
        assert!(en.contains("Deploy API"));
        assert!(en.contains("1 / allow"));
        assert!(en.contains("2 / deny"));
        assert!(en.contains("3 / session"));

        let app = assign_short_ids(vec![build_pending_prompt(
            InteractionRecord {
                execution: exec("s1", "t1"),
                request_id: "req-app".into(),
                created_at: 100,
                request: InteractionRequest::ComputerApp {
                    tool_use_id: "tu-app".into(),
                    native_operation_id: "op-1".into(),
                    target: GrantTarget {
                        provider_id: "p".into(),
                        contract_id: "c".into(),
                        server_id: "s".into(),
                        tool_name: "app".into(),
                        capability: GrantCapability::ComputerUse,
                        scope: GrantScope::Capability {},
                    },
                    basis: basis(),
                    display: ComputerAppDisplay {
                        name: "Terminal".into(),
                        app_path: "/System/Applications/Utilities/Terminal.app".into(),
                        risk: None,
                        warning: None,
                    },
                    allow_always: true,
                    authority_revision: 1,
                },
                outcome: None,
            },
            None,
            None,
            true,
        )]);
        let active_app = addressable(app.clone(), true, true);
        let decision = parse_inbound_reply("maybe", &active_app, &[], Instant::now());
        assert_eq!(
            decision,
            ReplyDecision::NeedExplicitCommand {
                short_id: app[0].short_id.clone(),
                scope: ApprovalHintScope::Always,
            }
        );
        let msg = format_non_response(&decision, Language::EN).expect("always guidance");
        assert!(msg.contains("4 / always"));
    }

    #[test]
    fn background_approvals_do_not_hijack_normal_chat_or_active_question_answers() {
        let now = Instant::now();
        let bg_a = assign_short_ids(vec![build_pending_prompt(
            permission_record("worker-1", "req-bg-a", Some("tu-a")),
            Some("Worker A".into()),
            None,
            false,
        )]);
        assert!(
            bg_a[0]
                .prompt
                .dedup_key
                .starts_with(INTERACTION_PROACTIVE_KEY_PREFIX)
        );

        // Single delivered background approval lets normal chat pass through, while bare allow still works.
        let single_bg = addressable(bg_a.clone(), false, true);
        assert_eq!(
            parse_inbound_reply("what is on my calendar today?", &single_bg, &[], now),
            ReplyDecision::NotInteractive
        );
        assert!(matches!(
            parse_inbound_reply("allow", &single_bg, &[], now),
            ReplyDecision::Respond { request_id, confirmation: ConfirmationKind::Approved, .. }
                if request_id == "req-bg-a"
        ));

        // Multiple pending background approvals still let normal chat pass through, while bare allow disambiguates.
        let multi_bg_prompts = assign_short_ids(vec![
            build_pending_prompt(
                permission_record("worker-1", "req-bg-1", Some("tu-1")),
                None,
                None,
                false,
            ),
            build_pending_prompt(
                permission_record("worker-2", "req-bg-2", Some("tu-2")),
                None,
                None,
                false,
            ),
        ]);
        let multi_bg = addressable(multi_bg_prompts, false, true);
        assert_eq!(
            parse_inbound_reply("summarize yesterday's meeting notes", &multi_bg, &[], now),
            ReplyDecision::NotInteractive
        );
        assert!(matches!(
            parse_inbound_reply("allow", &multi_bg, &[], now),
            ReplyDecision::NeedDisambiguation { candidates } if candidates.len() == 2
        ));

        // Active-turn Question + pending background approval: free-text answers the active Question without colliding.
        let mixed = assign_short_ids(vec![
            build_pending_prompt(
                permission_record("worker-1", "req-bg-3", Some("tu-3")),
                None,
                None,
                false,
            ),
            build_pending_prompt(question_record("bot", "req-q-active", 1), None, None, true),
        ]);
        let mixed_active = vec![
            AddressablePrompt {
                assigned: mixed[0].clone(),
                is_active_turn: false,
                bare_reply_eligible: true,
            },
            AddressablePrompt {
                assigned: mixed[1].clone(),
                is_active_turn: true,
                bare_reply_eligible: true,
            },
        ];
        match parse_inbound_reply("Use eu-west canary cluster", &mixed_active, &[], now) {
            ReplyDecision::Respond {
                request_id,
                answer: InteractionAnswer::Question { answers },
                ..
            } => {
                assert_eq!(request_id, "req-q-active");
                assert_eq!(answers, vec![Some("Use eu-west canary cluster".to_owned())]);
            }
            other => panic!("free-text must answer active question cleanly: {other:?}"),
        }
    }

    #[test]
    fn active_turn_question_enforces_bare_reply_delivery_and_time_gate() {
        let now = Instant::now();
        let q = assign_short_ids(vec![build_pending_prompt(
            question_record("bot", "req-q-gate", 1),
            None,
            None,
            true,
        )]);
        assert!(
            q[0].prompt
                .dedup_key
                .starts_with(INTERACTION_TURN_KEY_PREFIX)
        );

        let pre_delivery = addressable(q.clone(), true, false);
        assert_eq!(
            parse_inbound_reply("also check staging logs please", &pre_delivery, &[], now),
            ReplyDecision::NotInteractive,
            "earlier/pre-delivery queued message must not answer an unseen active-turn question"
        );
        assert_eq!(
            parse_inbound_reply("1", &pre_delivery, &[], now),
            ReplyDecision::NotInteractive
        );
        // Explicit #short_id still works even if bare_reply_eligible is false.
        assert!(matches!(
            parse_inbound_reply(
                &format!("#{} 2", q[0].short_id),
                &pre_delivery,
                &[],
                now,
            ),
            ReplyDecision::Respond {
                request_id,
                answer: InteractionAnswer::Question { answers },
                ..
            } if request_id == "req-q-gate" && answers == vec![Some("Production".to_owned())]
        ));
    }

    #[test]
    fn desktop_only_settings_service_approvals_cannot_be_approved_over_channel() {
        let now = Instant::now();
        for (service, tool_name) in [
            ("settings", crate::owner::settings_tools::UPDATE),
            ("quick_tools", crate::owner::quick_tools_tools::UPDATE),
        ] {
            let record = InteractionRecord {
                execution: exec("bot", "turn-settings"),
                request_id: format!("req-{service}"),
                created_at: 100,
                request: InteractionRequest::ServiceApproval {
                    tool_use_id: "tu-set".into(),
                    tool_name: tool_name.into(),
                    service: service.into(),
                    method: "update theme".into(),
                    binding: format!("{service}:update:1"),
                    through: 1,
                },
                outcome: None,
            };
            assert!(is_desktop_only_settings_approval(&record.request));
            assert!(!is_approval_request(&record.request));
            assert_eq!(prompt_category(&record.request), PromptCategory::Desktop);

            let assigned = assign_short_ids(vec![build_pending_prompt(record, None, None, false)]);
            let active = addressable(assigned.clone(), false, true);
            assert_eq!(
                parse_inbound_reply("allow", &active, &[], now),
                ReplyDecision::NotInteractive
            );
            assert_eq!(
                parse_inbound_reply(
                    &format!("#{} allow", assigned[0].short_id),
                    &active,
                    &[],
                    now,
                ),
                ReplyDecision::DesktopOnly {
                    short_id: assigned[0].short_id.clone(),
                }
            );
        }
    }
}
