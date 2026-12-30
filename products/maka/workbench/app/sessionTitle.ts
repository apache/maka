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
const PROMPT_SUFFIX_PREFIXES = [
  '若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>',
];

function normalizeRaw(raw: string): string {
  return raw
    .normalize('NFC')
    .replace(ZERO_WIDTH, '')
    .replace(CONTROL_OR_BIDI, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function matchesPromptSuffix(content: string, unclosed: boolean, truncated = false): boolean {
  const trimmed = content.trim();
  if (!trimmed) return truncated && unclosed;
  if (!unclosed) return PROMPT_SUFFIX_PREFIXES.some((prefix) => trimmed.startsWith(prefix));
  if (!truncated && Array.from(trimmed).length < 4) return false;
  return PROMPT_SUFFIX_PREFIXES.some(
    (prefix) => trimmed.startsWith(prefix) || prefix.startsWith(trimmed),
  );
}

function stripPromptSuffix(text: string, truncated: boolean): string {
  let value = text;
  for (;;) {
    const match = /\s*【([^【】]*)】\s*$/u.exec(value);
    if (!match || !matchesPromptSuffix(match[1], false)) break;
    value = value.slice(0, match.index).trim();
  }
  // Stored titles are cut to a fixed budget, so an appended bracketed
  // instruction can arrive without its closing bracket.
  const open = value.lastIndexOf('【');
  if (
    open >= 0 &&
    !value.includes('】', open) &&
    matchesPromptSuffix(value.slice(open + 1), true, truncated)
  ) {
    value = value.slice(0, open).trim();
  }
  return value;
}

function stripMarkup(text: string): string {
  return text.replace(PROMPT_WRAPPER_TAGS, ' ').replace(/\s+/g, ' ').trim();
}

const GRAPHEME_CLUSTER =
  /\p{Regional_Indicator}{2}|.[\p{M}\p{Emoji_Modifier}\u{E0020}-\u{E007F}]*(?:\u200d.[\p{M}\p{Emoji_Modifier}]*)*/gsu;

function truncateSummary(text: string): string {
  if (Array.from(text).length <= SUMMARY_LIMIT) return text;
  const budget = SUMMARY_LIMIT - 1;
  let used = 0;
  let kept = '';
  for (const match of text.matchAll(GRAPHEME_CLUSTER)) {
    const cluster = match[0];
    const length = Array.from(cluster).length;
    if (used + length > budget) break;
    kept += cluster;
    used += length;
  }
  return `${kept}…`;
}

function cleanSessionTitle(raw: string, labels: SessionTitleLabels): string {
  const normalized = normalizeRaw(raw);
  if (!normalized) return labels.untitled;
  const command = /^<command-name>\s*([^<]*?)\s*<\/command-name>/i.exec(normalized);
  const partialCommand = /^<command-name>\s*([^<]*)$/i.exec(normalized);
  if (command || partialCommand)
    return (command?.[1] ?? partialCommand?.[1] ?? '').trim() || labels.command;
  if (/^<skills_instructions\b/i.test(normalized)) return labels.skills;
  if (/^<(?:environment_context|app-context)\b/i.test(normalized)) return labels.context;
  if (/^<user_instructions\b/i.test(normalized)) return labels.instructions;
  const truncated = Array.from(normalized).length >= SUMMARY_LIMIT;
  return stripPromptSuffix(stripMarkup(normalized), truncated) || labels.untitled;
}

export function sessionTitleSummary(raw: string, labels: SessionTitleLabels): string {
  return truncateSummary(cleanSessionTitle(raw, labels));
}

export function sessionTitleFull(raw: string, labels: SessionTitleLabels): string {
  return cleanSessionTitle(raw, labels);
}
