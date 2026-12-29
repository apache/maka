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

export type SessionTitleLabels = {
  untitled: string;
  command: string;
  context: string;
  instructions: string;
  skills: string;
  systemPrompt: string;
};

const ZERO_WIDTH = /[\u200b\u2060-\u2064\ufeff]/g;
const CONTROL_OR_BIDI = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u206f]/g;
const PROMPT_WRAPPER_TAGS =
  /<\/?(?:command-name|command-message|command-args|skills_instructions|environment_context|app-context|user_instructions|user_shell_command|turn_aborted|collaboration_mode|goal_context)\b[^>]*>/gi;
const SUMMARY_LIMIT = 80;

function normalizeRaw(raw: string): string {
  return raw
    .normalize('NFC')
    .replace(ZERO_WIDTH, '')
    .replace(CONTROL_OR_BIDI, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function stripPromptSuffix(text: string): string {
  let value = text;
  for (;;) {
    const next = value.replace(/\s*【[^【】]*】\s*$/u, '').trim();
    if (next === value) break;
    value = next;
  }
  // Stored titles are cut to a fixed budget, so an appended bracketed
  // instruction can arrive without its closing bracket.
  let depth = 0;
  let start = -1;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (char === '【') {
      if (depth === 0) start = index;
      depth += 1;
    } else if (char === '】' && depth > 0) {
      depth -= 1;
    }
  }
  if (depth > 0 && start >= 0) {
    const tail = Array.from(value.slice(start + 1).trim());
    if (tail.length >= 16) value = value.slice(0, start).trim();
  }
  return value;
}

function stripMarkup(text: string): string {
  return text
    .replace(PROMPT_WRAPPER_TAGS, ' ')
    .replace(/(^|\s)#{1,6}\s+/g, '$1')
    .replace(/\s+/g, ' ')
    .trim();
}

function truncateSummary(text: string): string {
  const codePoints = Array.from(text);
  if (codePoints.length <= SUMMARY_LIMIT) return text;
  return `${codePoints.slice(0, SUMMARY_LIMIT - 1).join('')}…`;
}

export function sessionTitleSummary(raw: string, labels: SessionTitleLabels): string {
  const normalized = normalizeRaw(raw);
  if (!normalized) return labels.untitled;
  const command = /^<command-name>\s*([^<]*?)\s*<\/command-name>/i.exec(normalized);
  const partialCommand = /^<command-name>\s*([^<]*)$/i.exec(normalized);
  if (command || partialCommand)
    return truncateSummary((command?.[1] ?? partialCommand?.[1] ?? '').trim() || labels.command);
  if (/^<skills_instructions\b/i.test(normalized)) return labels.skills;
  if (/^<(?:environment_context|app-context)\b/i.test(normalized)) return labels.context;
  if (/^<user_instructions\b/i.test(normalized)) return labels.instructions;
  if (
    /^You are (?:Codex|Claude|ChatGPT|Gemini|an? (?:AI )?(?:assistant|agent)|running as)/i.test(
      normalized,
    ) &&
    normalized.length > 60
  )
    return labels.systemPrompt;
  const cleaned = stripPromptSuffix(stripMarkup(normalized));
  if (!cleaned) return labels.untitled;
  return truncateSummary(cleaned);
}

export function sessionTitleFull(raw: string, labels: SessionTitleLabels): string {
  const normalized = normalizeRaw(raw);
  if (!normalized) return labels.untitled;
  return stripPromptSuffix(normalized) || normalized;
}
