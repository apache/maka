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

export type BotChoiceMode = 'single' | 'multi';

export interface BotChoiceOptionLike {
  readonly id: string;
  readonly label: string;
  readonly description?: string | null;
}

export interface BotChoiceResolutionLike {
  readonly selectedOptionIds: readonly string[];
  readonly selectedLabels: readonly string[];
  readonly note?: string | null;
  readonly resolvedAt: number;
  readonly messageId?: string | null;
  readonly turnId?: string | null;
}

export interface BotChoicePromptLike {
  readonly id: string;
  readonly prompt: string;
  readonly mode: BotChoiceMode;
  readonly options: readonly BotChoiceOptionLike[];
  readonly allowOther?: boolean;
  readonly resolution?: BotChoiceResolutionLike | null;
}

export interface BotChoiceRespondInput {
  sessionId: string;
  sequence: number;
  choiceId: string;
  selectedOptionIds: string[];
  note?: string;
}

export type BotChoiceRespondResultLike =
  | {
      readonly kind: 'resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BotChoiceResolutionLike;
      readonly messageId: string;
      readonly choiceResolutionRevision: number;
    }
  | {
      readonly kind: 'already_resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BotChoiceResolutionLike;
      readonly choiceResolutionRevision?: number | null;
    }
  | {
      readonly kind: 'rejected';
      readonly reason: string;
    };

export interface BotChoiceDraft {
  readonly selectedIds: readonly string[];
  readonly note: string;
}

export type BotChoiceErrorMessageKey =
  | 'Workspace is unavailable right now. Try again.'
  | 'Model is unavailable right now. Try again.'
  | 'That option is no longer valid.'
  | 'Your note is too long. Shorten it and try again.'
  | 'Could not submit your decision. Try again.';

export function createChoiceDraft(): BotChoiceDraft {
  return { selectedIds: [], note: '' };
}

export function toggleChoiceOption(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
  optionId: string,
): BotChoiceDraft {
  if (prompt.resolution) return draft;
  if (!prompt.options.some((opt) => opt.id === optionId)) return draft;
  if (prompt.mode === 'single') {
    if (draft.selectedIds.length === 1 && draft.selectedIds[0] === optionId) {
      return prompt.allowOther ? { ...draft, selectedIds: [] } : draft;
    }
    return { ...draft, selectedIds: [optionId] };
  }
  const exists = draft.selectedIds.includes(optionId);
  const next = exists
    ? draft.selectedIds.filter((id) => id !== optionId)
    : [...draft.selectedIds, optionId];
  return { ...draft, selectedIds: next };
}

export function setChoiceNote(draft: BotChoiceDraft, note: string): BotChoiceDraft {
  return { ...draft, note };
}

export function canSubmitChoice(prompt: BotChoicePromptLike, draft: BotChoiceDraft): boolean {
  if (prompt.resolution) return false;
  const validIds = new Set(prompt.options.map((opt) => opt.id));
  const selected = draft.selectedIds.filter((id) => validIds.has(id));
  if (prompt.mode === 'single' && selected.length > 1) return false;
  if (selected.length > 0) return true;
  return Boolean(prompt.allowOther && draft.note.trim().length > 0);
}

export function buildChoiceRespondInput(
  sessionId: string,
  sequence: number,
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
): BotChoiceRespondInput | null {
  if (!sessionId.trim() || !Number.isSafeInteger(sequence) || sequence < 1) return null;
  if (!canSubmitChoice(prompt, draft)) return null;
  const validIds = new Set(prompt.options.map((opt) => opt.id));
  const seen = new Set<string>();
  const selectedOptionIds: string[] = [];
  for (const id of draft.selectedIds) {
    if (!validIds.has(id) || seen.has(id)) continue;
    seen.add(id);
    selectedOptionIds.push(id);
  }
  const trimmedNote = prompt.allowOther ? draft.note.trim() : '';
  const input: BotChoiceRespondInput = {
    sessionId,
    sequence,
    choiceId: prompt.id,
    selectedOptionIds,
  };
  if (trimmedNote) input.note = trimmedNote;
  return input;
}

function collapseSingleLine(value: string): string {
  return value.trim().replace(/\s+/g, ' ');
}

export function formatChoiceResolutionSummary(resolution: BotChoiceResolutionLike): string {
  const labels = resolution.selectedLabels
    .map(collapseSingleLine)
    .filter((label) => label.length > 0);
  if (labels.length > 0) return labels.join(', ');
  return resolution.note?.trim() ?? '';
}

/**
 * Plain-text projection matching the backend IM channel fallback format.
 * When `resolution` is present, appends the recorded decision so copies and exports
 * preserve the settled outcome.
 */
function choiceAnchor(
  prompt: BotChoicePromptLike,
  sequence?: number,
): {
  anchor: string;
  code: string;
} {
  if (typeof sequence === 'number' && Number.isSafeInteger(sequence) && sequence >= 1) {
    const code = `D${sequence}`;
    return { anchor: prompt.id === code ? code : `${code} / ${prompt.id}`, code };
  }
  return { anchor: prompt.id, code: prompt.id };
}

export function formatBotChoicePlainText(prompt: BotChoicePromptLike, sequence?: number): string {
  const modeHint = prompt.mode === 'single' ? 'Single choice' : 'Multiple choice';
  const { anchor, code } = choiceAnchor(prompt, sequence);
  const lines = [`[Decision ${anchor}] ${collapseSingleLine(prompt.prompt)} (${modeHint})`];
  for (let i = 0; i < prompt.options.length; i += 1) {
    const option = prompt.options[i]!;
    const label = collapseSingleLine(option.label);
    const description = option.description ? collapseSingleLine(option.description) : '';
    lines.push(description ? `${i + 1}. ${label} — ${description}` : `${i + 1}. ${label}`);
  }
  if (prompt.resolution) {
    const labels = prompt.resolution.selectedLabels
      .map(collapseSingleLine)
      .filter((label) => label.length > 0);
    if (labels.length > 0) lines.push(`Selected: ${labels.join(', ')}`);
    const note = prompt.resolution.note?.trim();
    if (note) lines.push(`Note: ${note}`);
  } else if (prompt.mode === 'single') {
    lines.push(
      prompt.allowOther
        ? `Reply "${code} <number>" (e.g. "${code} 1"), "${code} <number> <note>", or "${code} other <note>".`
        : `Reply "${code} <number>" (e.g. "${code} 1").`,
    );
  } else {
    lines.push(
      prompt.allowOther
        ? `Reply "${code} <numbers>" (e.g. "${code} 1,2"), "${code} <numbers> <note>", or "${code} other <note>".`
        : `Reply "${code} <numbers>" (e.g. "${code} 1,2").`,
    );
  }
  return lines.join('\n');
}

export function formatBotMessagePlainText(message: {
  readonly sequence?: number;
  readonly text: string;
  readonly choices?: BotChoicePromptLike | null;
}): string {
  const trimmed = message.text.trim();
  if (!message.choices) return message.text;
  const formattedChoices = formatBotChoicePlainText(message.choices, message.sequence);
  return trimmed ? `${trimmed}\n\n${formattedChoices}` : formattedChoices;
}

export function mapBotChoiceErrorKey(error: unknown): BotChoiceErrorMessageKey {
  const raw =
    typeof error === 'string'
      ? error
      : error instanceof Error
        ? error.message
        : typeof error === 'object' && error !== null && 'reason' in error
          ? String((error as { reason: unknown }).reason)
          : '';
  const code = raw.toLowerCase();
  if (code.includes('workspace_unavailable')) {
    return 'Workspace is unavailable right now. Try again.';
  }
  if (code.includes('model_unavailable')) {
    return 'Model is unavailable right now. Try again.';
  }
  if (
    code.includes('bot_choice_option_invalid') ||
    code.includes('bot_choice_id_mismatch') ||
    code.includes('bot_choice_single_mode_violation')
  ) {
    return 'That option is no longer valid.';
  }
  if (code.includes('bot_choice_note_too_long')) {
    return 'Your note is too long. Shorten it and try again.';
  }
  return 'Could not submit your decision. Try again.';
}
