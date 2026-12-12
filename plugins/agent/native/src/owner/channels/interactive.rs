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
use std::collections::{BTreeSet, HashSet, VecDeque};

const MAX_RECENT_NOTIFIED: usize = 128;
const SHORT_ID_BASE_LEN: usize = 4;
const SHORT_ID_MAX_LEN: usize = 8;
const SUMMARY_MAX_CHARS: usize = 160;
const INTERACTION_KEY_PREFIX: &str = "interaction:";

#[derive(Clone, Debug)]
pub(super) struct PendingPrompt {
    pub record: InteractionRecord,
    pub worker_title: Option<String>,
    pub dedup_key: String,
    pub hash_hex: String,
}

#[derive(Clone, Debug)]
pub(super) struct AssignedPrompt {
    pub prompt: PendingPrompt,
    pub short_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NotifiedEntry {
    pub conversation_id: String,
    pub sender_id: String,
    pub session_id: String,
    pub request_id: String,
    pub short_id: String,
    pub hash_hex: String,
    pub is_approval: bool,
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
            short_id: assigned.short_id.clone(),
            hash_hex: assigned.prompt.hash_hex.clone(),
            is_approval: is_approval_request(&assigned.prompt.record.request),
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

    pub(super) fn prune_settled(&mut self, live_dedup_keys: &HashSet<String>) {
        self.notified_pairs
            .retain(|(_, _, key)| live_dedup_keys.contains(key));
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
    },
    NeedExplicitCommand {
        short_id: String,
        supports_session: bool,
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

pub(super) fn build_pending_prompt(
    record: InteractionRecord,
    worker_title: Option<String>,
) -> PendingPrompt {
    let hash_hex = interaction_hash_hex(&record.execution.session_id, &record.request_id);
    let dedup_key = format!("{INTERACTION_KEY_PREFIX}{hash_hex}");
    PendingPrompt {
        record,
        worker_title,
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
    match request {
        InteractionRequest::Question { .. } => PromptCategory::Question,
        InteractionRequest::Form { .. } | InteractionRequest::SystemPermission { .. } => {
            PromptCategory::Desktop
        }
        _ => PromptCategory::Approval,
    }
}

fn supports_session_scope(request: &InteractionRequest) -> bool {
    matches!(
        request,
        InteractionRequest::Permissions { .. } | InteractionRequest::ComputerApp { .. }
    )
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut count = 0;
    for ch in collapsed.chars() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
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
            truncate_single_line(&summarize_session_approval(answer), 80)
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
            lines.push(i18n::session_approval_line(
                language,
                &summarize_session_approval(answer),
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
            if questions.len() == 1 {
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
        ReplyDecision::AlreadyResolved { short_id } => {
            Some(i18n::already_resolved(language, short_id))
        }
        ReplyDecision::NeedExplicitCommand {
            short_id,
            supports_session,
        } => Some(if *supports_session {
            i18n::ambiguous_approval_session(language, short_id)
        } else {
            i18n::ambiguous_approval(language, short_id)
        }),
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
    active: &[AssignedPrompt],
) -> Option<(String, &'a str)> {
    let end = trimmed.find(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')?;
    let token = &trimmed[..end];
    if !is_hex_prefix(token) {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let matches_active = active
        .iter()
        .any(|item| item.short_id == lower || item.prompt.hash_hex.starts_with(lower.as_str()));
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
    matches!(
        normalize_command(body).as_str(),
        "cancel" | "取消" | "deny" | "2"
    )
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

    match &target.prompt.record.request {
        InteractionRequest::Permissions {
            tool_use_id,
            request,
            ..
        } => match parse_approval_command(body) {
            Some(ApprovalCommand::AllowOnce) => {
                let scope = if tool_use_id.is_none() {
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
                            scope,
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
            Some(ApprovalCommand::AllowAlways) | None => ReplyDecision::NeedExplicitCommand {
                short_id,
                supports_session: true,
            },
        },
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
            _ => ReplyDecision::NeedExplicitCommand {
                short_id,
                supports_session: false,
            },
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
            _ => ReplyDecision::NeedExplicitCommand {
                short_id,
                supports_session: false,
            },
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
            _ => ReplyDecision::NeedExplicitCommand {
                short_id,
                supports_session: false,
            },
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
                _ => ReplyDecision::NeedExplicitCommand {
                    short_id,
                    supports_session: supports_session_scope(&target.prompt.record.request),
                },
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

pub(super) fn parse_inbound_reply(
    text: &str,
    active: &[AssignedPrompt],
    recent: &[NotifiedEntry],
) -> ReplyDecision {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ReplyDecision::NotInteractive;
    }

    if let Some((requested_id, body)) = split_explicit_short_id(trimmed) {
        let matched: Vec<&AssignedPrompt> = active
            .iter()
            .filter(|item| {
                item.short_id == requested_id
                    || item.prompt.hash_hex.starts_with(requested_id.as_str())
            })
            .collect();
        return match matched.as_slice() {
            [only] => parse_for_target(only, body),
            [] => {
                if let Some(stale) = recent.iter().rev().find(|entry| {
                    entry.short_id == requested_id
                        || entry.hash_hex.starts_with(requested_id.as_str())
                }) {
                    ReplyDecision::AlreadyResolved {
                        short_id: stale.short_id.clone(),
                    }
                } else {
                    ReplyDecision::UnknownShortId {
                        requested_id,
                        active: active.iter().map(candidate_summary).collect(),
                    }
                }
            }
            many => ReplyDecision::NeedDisambiguation {
                candidates: many.iter().map(|item| candidate_summary(item)).collect(),
            },
        };
    }

    if let Some((requested_id, body)) = split_bare_short_id(trimmed, active) {
        let matched: Vec<&AssignedPrompt> = active
            .iter()
            .filter(|item| {
                item.short_id == requested_id
                    || item.prompt.hash_hex.starts_with(requested_id.as_str())
            })
            .collect();
        if let [only] = matched.as_slice() {
            return parse_for_target(only, body);
        }
        return ReplyDecision::NeedDisambiguation {
            candidates: matched.iter().map(|item| candidate_summary(item)).collect(),
        };
    }

    if active.is_empty() {
        if parse_approval_command(trimmed).is_some()
            && let Some(stale) = recent.iter().rev().find(|entry| entry.is_approval)
        {
            return ReplyDecision::AlreadyResolved {
                short_id: stale.short_id.clone(),
            };
        }
        return ReplyDecision::NotInteractive;
    }

    if active.len() > 1 {
        return ReplyDecision::NeedDisambiguation {
            candidates: active.iter().map(candidate_summary).collect(),
        };
    }

    parse_for_target(&active[0], trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        durable::{AuthorizationObligation, ExecutionIdentity, ModelAttemptId, RunId, ToolKey},
        interaction::{PermissionCommand, PermissionRequest, PermissionSource, QuestionOption},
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
                basis: PermissionBasis {
                    boundary_revision: 1,
                    binding: BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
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

    #[test]
    fn approval_parser_is_fail_closed_for_ambiguous_text_and_exact_for_commands() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-perm-1", Some("tu-1")),
            None,
        )]);
        let id = assigned[0].short_id.clone();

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
                parse_inbound_reply(ambiguous, &assigned, &[]),
                ReplyDecision::NeedExplicitCommand {
                    short_id: id.clone(),
                    supports_session: true,
                },
                "expected fail-closed for {ambiguous:?}"
            );
        }

        match parse_inbound_reply("allow", &assigned, &[]) {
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

        match parse_inbound_reply("3", &assigned, &[]) {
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

        match parse_inbound_reply("deny", &assigned, &[]) {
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
    fn executor_permission_request_uses_run_scope_on_allow() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-exec-1", None),
            None,
        )]);
        match parse_inbound_reply("1", &assigned, &[]) {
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
            build_pending_prompt(permission_record("s1", "req-a", Some("tu-a")), None),
            build_pending_prompt(question_record("s1", "req-b", 1), None),
        ]);
        let id_a = assigned[0].short_id.clone();
        let id_b = assigned[1].short_id.clone();
        assert_ne!(id_a, id_b);

        assert!(matches!(
            parse_inbound_reply("allow", &assigned, &[]),
            ReplyDecision::NeedDisambiguation { candidates } if candidates.len() == 2
        ));

        match parse_inbound_reply(&format!("#{id_a} deny"), &assigned, &[]) {
            ReplyDecision::Respond {
                request_id,
                confirmation: ConfirmationKind::Denied,
                ..
            } => assert_eq!(request_id, "req-a"),
            other => panic!("expected targeted deny: {other:?}"),
        }

        match parse_inbound_reply(&format!("#{id_b} 2"), &assigned, &[]) {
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
    fn question_supports_option_number_free_text_and_multi_question_lines() {
        let single = assign_short_ids(vec![build_pending_prompt(
            question_record("s1", "req-q1", 1),
            None,
        )]);
        match parse_inbound_reply("1", &single, &[]) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("Staging".to_owned())]),
            other => panic!("unexpected option reply: {other:?}"),
        }
        match parse_inbound_reply("Use canary cluster", &single, &[]) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(answers, vec![Some("Use canary cluster".to_owned())]),
            other => panic!("unexpected free-text reply: {other:?}"),
        }

        let multi = assign_short_ids(vec![build_pending_prompt(
            question_record("s1", "req-q2", 2),
            None,
        )]);
        assert_eq!(
            parse_inbound_reply("only one line", &multi, &[]),
            ReplyDecision::NeedQuestionAnswers {
                short_id: multi[0].short_id.clone(),
                expected_count: 2,
            }
        );
        match parse_inbound_reply("1\nCustom DB", &multi, &[]) {
            ReplyDecision::Respond {
                answer: InteractionAnswer::Question { answers },
                ..
            } => assert_eq!(
                answers,
                vec![Some("Staging".to_owned()), Some("Custom DB".to_owned())]
            ),
            other => panic!("unexpected multi-question reply: {other:?}"),
        }
        match parse_inbound_reply("1, 2", &multi, &[]) {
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
    fn stale_resolved_prompt_detected_without_hijacking_normal_chat() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-stale", Some("tu-s")),
            None,
        )]);
        let mut tracker = InteractiveTracker::default();
        tracker.mark_notified("conv-1", "user-1", &assigned[0]);
        let recent = tracker.recent_for("conv-1", "user-1");

        assert_eq!(
            parse_inbound_reply(&format!("#{} allow", assigned[0].short_id), &[], &recent),
            ReplyDecision::AlreadyResolved {
                short_id: assigned[0].short_id.clone(),
            }
        );
        assert_eq!(
            parse_inbound_reply("allow", &[], &recent),
            ReplyDecision::AlreadyResolved {
                short_id: assigned[0].short_id.clone(),
            }
        );
        assert_eq!(
            parse_inbound_reply("what is the weather today?", &[], &recent),
            ReplyDecision::NotInteractive
        );
    }

    #[test]
    fn prompt_formatting_includes_short_id_and_clear_instructions() {
        let assigned = assign_short_ids(vec![build_pending_prompt(
            permission_record("s1", "req-fmt", Some("tu-1")),
            Some("Deploy API".into()),
        )]);
        let en = format_prompt(&assigned[0], true, Language::EN);
        assert!(en.contains(&format!("#{}", assigned[0].short_id)));
        assert!(en.contains("Deploy API"));
        assert!(en.contains("1 / allow"));
        assert!(en.contains("2 / deny"));
        assert!(en.contains("3 / session"));

        let zh = format_prompt(&assigned[0], false, Language::ZH_CN);
        assert!(zh.contains(&format!("#{}", assigned[0].short_id)));
        assert!(zh.contains("1 / allow"));
        assert!(zh.contains("2 / deny"));
    }
}
