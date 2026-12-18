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

export type BotChoiceDismissActor = 'bot' | 'user';

export interface BotChoiceDismissalLike {
  readonly at: number;
  readonly by: BotChoiceDismissActor;
  readonly reason?: string | null;
}

export interface BotChoicePromptLike {
  readonly id: string;
  readonly prompt: string;
  readonly mode: BotChoiceMode;
  readonly options: readonly BotChoiceOptionLike[];
  readonly allowOther?: boolean;
  readonly resolution?: BotChoiceResolutionLike | null;
  readonly dismissed?: BotChoiceDismissalLike | null;
  readonly updatedAt?: number | null;
  readonly revision?: number;
}

export interface BotOpenChoiceLike {
  readonly sequence: number;
  readonly turnId?: string | null;
  readonly at: number;
  readonly choices: BotChoicePromptLike;
}

export interface BotChoiceRespondInput {
  sessionId: string;
  sequence: number;
  choiceId: string;
  selectedOptionIds: string[];
  note?: string;
  expectedRevision?: number;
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
      readonly kind: 'dismissed';
      readonly sequence: number;
      readonly choiceId: string;
      readonly dismissed: BotChoiceDismissalLike;
    }
  | {
      readonly kind: 'stale_revision';
      readonly sequence: number;
      readonly choiceId: string;
      readonly current: BotChoicePromptLike;
    }
  | {
      readonly kind: 'rejected';
      readonly reason: string;
    };

export interface BotChoiceDismissInput {
  sessionId: string;
  sequence: number;
  choiceId: string;
  reason?: string;
  expectedRevision?: number;
}

export type BotChoiceDismissResultLike =
  | {
      readonly kind: 'dismissed';
      readonly sequence: number;
      readonly choiceId: string;
      readonly dismissed: BotChoiceDismissalLike;
      readonly choiceUpdateRevision: number;
    }
  | {
      readonly kind: 'already_resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution?: BotChoiceResolutionLike | null;
      readonly dismissed?: BotChoiceDismissalLike | null;
    }
  | {
      readonly kind: 'stale_revision';
      readonly sequence: number;
      readonly choiceId: string;
      readonly current: BotChoicePromptLike;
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
  | 'This item is already closed.'
  | 'This card was updated. Review the latest options and try again.'
  | 'Could not submit your decision. Try again.';

export function isBotChoiceOpen(prompt: BotChoicePromptLike): boolean {
  return !prompt.resolution && !prompt.dismissed;
}

export function isSingleActionChoice(prompt: BotChoicePromptLike): boolean {
  return prompt.options.length === 1 && !prompt.allowOther;
}

export function createChoiceDraft(): BotChoiceDraft {
  return { selectedIds: [], note: '' };
}

export function reconcileChoiceDraft(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
): BotChoiceDraft {
  if (!isBotChoiceOpen(prompt)) return draft;
  const validIds = new Set(prompt.options.map((opt) => opt.id));
  let selectedIds = draft.selectedIds.filter((id) => validIds.has(id));
  if (prompt.mode === 'single' && selectedIds.length > 1) {
    selectedIds = selectedIds.slice(0, 1);
  }
  const note = prompt.allowOther ? draft.note : '';
  if (
    selectedIds.length === draft.selectedIds.length &&
    selectedIds.every((id, idx) => id === draft.selectedIds[idx]) &&
    note === draft.note
  ) {
    return draft;
  }
  return { selectedIds, note };
}

export function toggleChoiceOption(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
  optionId: string,
): BotChoiceDraft {
  if (!isBotChoiceOpen(prompt)) return draft;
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
  if (!isBotChoiceOpen(prompt)) return false;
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
    expectedRevision: prompt.revision ?? 0,
  };
  if (trimmedNote) input.note = trimmedNote;
  return input;
}

function collapseSingleLine(value: string): string {
  return value.trim().replace(/\s+/g, ' ');
}

/**
 * Format settled option labels consistently with backend `MessageInput.display_text`:
 * disambiguation is decided per duplicate-label group — a group uses `description` only
 * when every option in that group has a non-empty, pairwise-distinct `description`;
 * otherwise the entire group falls back to `id`.
 */
export function formatChoiceOptionDisplayLabels(
  resolution: Pick<BotChoiceResolutionLike, 'selectedOptionIds' | 'selectedLabels'>,
  prompt?: Pick<BotChoicePromptLike, 'options'> | null,
): string[] {
  if (!prompt || prompt.options.length === 0 || resolution.selectedOptionIds.length === 0) {
    return resolution.selectedLabels.map(collapseSingleLine).filter((label) => label.length > 0);
  }

  const groups = new Map<string, BotChoiceOptionLike[]>();
  const byId = new Map<string, BotChoiceOptionLike>();

  for (const option of prompt.options) {
    const normLabel = collapseSingleLine(option.label);
    const members = groups.get(normLabel);
    if (members) {
      members.push(option);
    } else {
      groups.set(normLabel, [option]);
    }
    byId.set(option.id, option);
  }

  const groupUsesDescription = new Map<string, boolean>();
  for (const [label, members] of groups) {
    if (members.length <= 1) continue;
    const seen = new Set<string>();
    let allUniqueNonEmpty = true;
    for (const member of members) {
      const desc = member.description ? collapseSingleLine(member.description) : '';
      if (!desc || seen.has(desc)) {
        allUniqueNonEmpty = false;
        break;
      }
      seen.add(desc);
    }
    groupUsesDescription.set(label, allUniqueNonEmpty);
  }

  const rendered: string[] = [];
  for (let i = 0; i < resolution.selectedOptionIds.length; i += 1) {
    const id = resolution.selectedOptionIds[i]!;
    const option = byId.get(id);
    const rawLabel = resolution.selectedLabels[i] ?? option?.label ?? '';
    const label = collapseSingleLine(rawLabel);
    if (!label) continue;
    const useDescription = groupUsesDescription.get(label);
    if (useDescription === undefined) {
      rendered.push(label);
      continue;
    }
    const desc = option?.description ? collapseSingleLine(option.description) : '';
    if (useDescription && desc) {
      rendered.push(`${label} (${desc})`);
    } else {
      rendered.push(`${label} (${id})`);
    }
  }
  return rendered;
}

export function formatChoiceResolutionSummary(
  resolution: BotChoiceResolutionLike,
  prompt?: Pick<BotChoicePromptLike, 'options'> | null,
): string {
  const labels = formatChoiceOptionDisplayLabels(resolution, prompt);
  if (labels.length > 0) return labels.join(' · ');
  return resolution.note?.trim() ?? '';
}

export function formatChoiceDismissalReason(
  dismissed: BotChoiceDismissalLike | null | undefined,
): string | null {
  const trimmed = dismissed?.reason?.trim();
  return trimmed ? collapseSingleLine(trimmed) : null;
}

export interface WaitingBotWorkerLike {
  readonly id: string;
  readonly title: string;
  readonly activity: string;
}

export interface BotActionQueueView<W extends WaitingBotWorkerLike = WaitingBotWorkerLike> {
  readonly openChoices: readonly BotOpenChoiceLike[];
  readonly waitingWorkers: readonly W[];
  readonly totalCount: number;
  readonly isEmpty: boolean;
  readonly firstSummary: string;
  readonly itemKeys: readonly string[];
}

export function deriveBotActionQueue<W extends WaitingBotWorkerLike>(
  openChoices: readonly BotOpenChoiceLike[],
  workers: readonly W[],
): BotActionQueueView<W> {
  const activeChoices = openChoices
    .filter((entry) => isBotChoiceOpen(entry.choices))
    .slice()
    .sort((a, b) => a.sequence - b.sequence);
  const waitingWorkers = workers.filter((worker) => worker.activity === 'waiting');
  const totalCount = activeChoices.length + waitingWorkers.length;
  const firstSummary =
    activeChoices[0]?.choices.prompt.trim() || waitingWorkers[0]?.title.trim() || '';
  const itemKeys = [
    ...activeChoices.map((item) => `choice:${item.sequence}:${item.choices.id}`),
    ...waitingWorkers.map((worker) => `worker:${worker.id}`),
  ];
  return {
    openChoices: activeChoices,
    waitingWorkers,
    totalCount,
    isEmpty: totalCount === 0,
    firstSummary,
    itemKeys,
  };
}

export function hasNewBotActionQueueItems(
  previousKeys: ReadonlySet<string>,
  nextKeys: readonly string[],
): boolean {
  for (const key of nextKeys) {
    if (!previousKeys.has(key)) return true;
  }
  return false;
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
    const baseCode = `D${sequence}`;
    const rev =
      typeof prompt.revision === 'number' &&
      Number.isSafeInteger(prompt.revision) &&
      prompt.revision > 0
        ? prompt.revision
        : 0;
    const code = rev > 0 ? `${baseCode}@r${rev}` : baseCode;
    return { anchor: prompt.id === baseCode ? baseCode : `${baseCode} / ${prompt.id}`, code };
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
  } else if (prompt.dismissed) {
    const reason = prompt.dismissed.reason?.trim();
    lines.push(reason ? `Closed: ${reason}` : 'Closed.');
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
  if (code.includes('bot_choice_already_closed')) {
    return 'This item is already closed.';
  }
  return 'Could not submit your decision. Try again.';
}

export type BotChoiceKeyboardKey = 'up' | 'down' | 'enter' | 'space';

export interface BotChoiceKeyboardState {
  readonly focusedIndex: number;
  readonly draft: BotChoiceDraft;
}

export interface BotChoiceKeyboardTransition {
  readonly handled: boolean;
  readonly focusedIndex: number;
  readonly draft: BotChoiceDraft;
  readonly submit: boolean;
}

export function clampChoiceFocusIndex(optionCount: number, focusedIndex: number): number {
  if (optionCount <= 0) return -1;
  if (!Number.isFinite(focusedIndex) || focusedIndex < 0) return 0;
  if (focusedIndex >= optionCount) return optionCount - 1;
  return Math.trunc(focusedIndex);
}

export function initialChoiceFocusIndex(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
): number {
  if (prompt.options.length === 0) return -1;
  if (draft.selectedIds.length > 0) {
    const selectedIndex = prompt.options.findIndex((opt) => draft.selectedIds.includes(opt.id));
    if (selectedIndex >= 0) return selectedIndex;
  }
  return 0;
}

export function stepBotChoiceKeyboard(
  prompt: BotChoicePromptLike,
  state: BotChoiceKeyboardState,
  key: BotChoiceKeyboardKey,
): BotChoiceKeyboardTransition {
  const count = prompt.options.length;
  if (count === 0 || !isBotChoiceOpen(prompt)) {
    return {
      handled: false,
      focusedIndex: state.focusedIndex,
      draft: state.draft,
      submit: false,
    };
  }

  if (key === 'down') {
    const nextIndex =
      state.focusedIndex < 0 ? 0 : (clampChoiceFocusIndex(count, state.focusedIndex) + 1) % count;
    return { handled: true, focusedIndex: nextIndex, draft: state.draft, submit: false };
  }

  if (key === 'up') {
    const nextIndex =
      state.focusedIndex < 0
        ? count - 1
        : (clampChoiceFocusIndex(count, state.focusedIndex) - 1 + count) % count;
    return { handled: true, focusedIndex: nextIndex, draft: state.draft, submit: false };
  }

  const index = clampChoiceFocusIndex(count, state.focusedIndex);
  const option = prompt.options[index]!;

  if (key === 'space') {
    return {
      handled: true,
      focusedIndex: index,
      draft: toggleChoiceOption(prompt, state.draft, option.id),
      submit: false,
    };
  }

  const isFocusedSelected = state.draft.selectedIds.includes(option.id);
  if (prompt.mode === 'single') {
    if (!isFocusedSelected) {
      return {
        handled: true,
        focusedIndex: index,
        draft: { ...state.draft, selectedIds: [option.id] },
        submit: false,
      };
    }
    return {
      handled: true,
      focusedIndex: index,
      draft: state.draft,
      submit: canSubmitChoice(prompt, state.draft),
    };
  }

  if (!isFocusedSelected && state.draft.selectedIds.length === 0) {
    return {
      handled: true,
      focusedIndex: index,
      draft: toggleChoiceOption(prompt, state.draft, option.id),
      submit: false,
    };
  }
  return {
    handled: true,
    focusedIndex: index,
    draft: state.draft,
    submit: canSubmitChoice(prompt, state.draft),
  };
}

export const BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS = 400;

export interface BotChoicePointerClickState {
  readonly optionId: string | null;
  readonly atMs: number;
}

export interface BotChoiceOptionPressResult {
  readonly draft: BotChoiceDraft;
  readonly nextClickState: BotChoicePointerClickState;
  readonly submit: boolean;
}

export function createChoicePointerClickState(): BotChoicePointerClickState {
  return { optionId: null, atMs: 0 };
}

export function handleBotChoiceOptionPress(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
  clickState: BotChoicePointerClickState,
  optionId: string,
  nowMs: number,
  windowMs: number = BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS,
): BotChoiceOptionPressResult {
  const resetState = createChoicePointerClickState();
  if (!isBotChoiceOpen(prompt) || !prompt.options.some((opt) => opt.id === optionId)) {
    return { draft, nextClickState: resetState, submit: false };
  }

  const isSingleDoubleClick =
    prompt.mode === 'single' &&
    clickState.optionId === optionId &&
    Number.isFinite(nowMs) &&
    nowMs >= clickState.atMs &&
    nowMs - clickState.atMs <= windowMs;

  if (isSingleDoubleClick) {
    const selectedDraft: BotChoiceDraft = { ...draft, selectedIds: [optionId] };
    return {
      draft: selectedDraft,
      nextClickState: resetState,
      submit: canSubmitChoice(prompt, selectedDraft),
    };
  }

  const nextDraft = toggleChoiceOption(prompt, draft, optionId);
  if (prompt.mode === 'single' && nextDraft.selectedIds.includes(optionId)) {
    return {
      draft: nextDraft,
      nextClickState: { optionId, atMs: nowMs },
      submit: false,
    };
  }

  return {
    draft: nextDraft,
    nextClickState: resetState,
    submit: false,
  };
}
