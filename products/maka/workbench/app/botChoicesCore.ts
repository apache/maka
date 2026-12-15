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

export interface BotChoiceQuoteLike {
  readonly sourceMessageId?: string | null;
  readonly text?: string | null;
  readonly label?: string | null;
  readonly truncated?: boolean;
  readonly note?: unknown;
}

export interface BotChoiceDecisionMessageInput {
  readonly text: string;
  readonly messageId?: string | null;
  readonly quotes?: readonly BotChoiceQuoteLike[] | null;
}

export interface ParsedBotChoiceDecisionText {
  readonly selectedLabels: readonly string[];
  readonly note?: string;
}

const COLD_DECISION_HEADER_RE = /^\[Decision D([1-9]\d*)(?: \/ [A-Za-z0-9_-]{1,24})?\] (.+)/;
const COLD_TRAILING_OPTION_ID_RE = /^(.+) \(([^()\r\n]{1,48})\)$/;
const COLD_STRICT_MID_OPTION_ID_RE = / \(([A-Za-z0-9][A-Za-z0-9_.:/-]{0,47})\), /g;
const PLAIN_ASCII_WORD_RE = /^[A-Za-z]+$/;
const TITLE_CASE_ASCII_WORD_RE = /^[A-Z][a-z]+$/;

/**
 * Human-readable body for a settled Bot choice reply bubble:
 * hides protocol framing (`[Decision ...]`, `Selected:`, `Note:`, `(<option_id>)`)
 * while preserving the chosen labels and optional note cleanly.
 */
export function formatChoiceResolutionDisplayText(
  resolution: Pick<BotChoiceResolutionLike, 'selectedLabels' | 'note'>,
): string | null {
  const labels = resolution.selectedLabels
    .map(collapseSingleLine)
    .filter((label) => label.length > 0);
  const note = resolution.note?.trim() ?? '';
  if (labels.length > 0 && note.length > 0) {
    return `${labels.join(' · ')}\n${note}`;
  }
  if (labels.length > 0) return labels.join(' · ');
  if (note.length > 0) return note;
  return null;
}

function parseColdSelectedLine(body: string): string[] | null {
  if (!body) return null;
  const trailing = COLD_TRAILING_OPTION_ID_RE.exec(body);
  if (!trailing) return null;
  const prefix = trailing[1] ?? '';
  const lastId = (trailing[2] ?? '').trim();
  if (!lastId || !collapseSingleLine(prefix)) return null;

  const labels: string[] = [];
  let segmentStart = 0;

  COLD_STRICT_MID_OPTION_ID_RE.lastIndex = 0;
  for (;;) {
    const match = COLD_STRICT_MID_OPTION_ID_RE.exec(prefix);
    if (!match) break;
    const midId = match[1] ?? '';
    const candidateLabel = collapseSingleLine(prefix.slice(segmentStart, match.index));
    const afterSeparator = prefix.slice(match.index + match[0].length).trimStart();
    if (!candidateLabel || !afterSeparator) continue;

    // Conservative local ambiguity guard: when an interior `(<word>), ` looks like a
    // natural-language parenthetical inside a single option label (e.g. `Deploy (fast),
    // then verify (opt_fast)` or `Deploy (Recommended), Rollback Ready (opt_1)`), preserve
    // the full wording rather than silently stripping the parenthetical and splitting one
    // option in two, without letting another option's ID style break mixed-ID multi-choice.
    if (PLAIN_ASCII_WORD_RE.test(midId)) {
      const continuesLowercaseClause =
        /^[A-Z]/.test(candidateLabel) && /^[a-z]/.test(afterSeparator);
      if (continuesLowercaseClause || TITLE_CASE_ASCII_WORD_RE.test(midId)) {
        continue;
      }
    }

    labels.push(candidateLabel);
    segmentStart = match.index + match[0].length;
  }

  const finalLabel = collapseSingleLine(prefix.slice(segmentStart));
  if (!finalLabel) return null;
  labels.push(finalLabel);
  return labels;
}

/**
 * Strictly bounded fallback parser for historical Bot choice user messages when the
 * corresponding outbox card resolution has not been loaded yet.
 * Requires both a matching `bot/<seq>` quote reference and exact `[Decision D<seq>...]`
 * + `Selected:` / `Note:` framing so ordinary user messages are never misclassified.
 */
export function parseColdBotChoiceUserMessage(
  message: BotChoiceDecisionMessageInput,
): ParsedBotChoiceDecisionText | null {
  const quotes = message.quotes;
  if (!quotes || quotes.length === 0) return null;

  const normalized = message.text.replace(/\r\n?/g, '\n');
  const firstBreak = normalized.indexOf('\n');
  if (firstBreak < 0) return null;

  const headerLine = normalized.slice(0, firstBreak);
  const headerMatch = COLD_DECISION_HEADER_RE.exec(headerLine);
  if (!headerMatch) return null;

  const expectedSourceId = `bot/${headerMatch[1]}`;
  const headerPrompt = collapseSingleLine(headerMatch[2] ?? '');
  const matchesChoiceQuote = quotes.some((quote) => {
    if (typeof quote.sourceMessageId === 'string') {
      return quote.sourceMessageId === expectedSourceId;
    }
    // Cold-history `HistoryQuote` omits `sourceMessageId` on the wire; verify the
    // canonical backend quote metadata (`label: "Maka"`, no user note, and prompt prefix match).
    if (quote.label !== 'Maka' || quote.note != null) return false;
    const quoteText = typeof quote.text === 'string' ? collapseSingleLine(quote.text) : '';
    if (!quoteText || !headerPrompt) return false;
    if (!quote.truncated && headerPrompt.length <= 240) {
      return headerPrompt === quoteText;
    }
    return headerPrompt.startsWith(quoteText);
  });
  if (!matchesChoiceQuote) {
    return null;
  }

  const rest = normalized.slice(firstBreak + 1);
  if (!rest) return null;

  let selectedLabels: string[] = [];
  let note: string | undefined;

  if (rest.startsWith('Selected: ')) {
    const secondBreak = rest.indexOf('\n');
    const selectedLine =
      secondBreak >= 0
        ? rest.slice('Selected: '.length, secondBreak)
        : rest.slice('Selected: '.length);
    const parsedLabels = parseColdSelectedLine(selectedLine);
    if (!parsedLabels) return null;
    selectedLabels = parsedLabels;

    if (secondBreak >= 0) {
      const afterSelected = rest.slice(secondBreak + 1);
      if (!afterSelected.startsWith('Note: ')) return null;
      const parsedNote = afterSelected.slice('Note: '.length).trim();
      if (!parsedNote) return null;
      note = parsedNote;
    }
  } else if (rest.startsWith('Note: ')) {
    const parsedNote = rest.slice('Note: '.length).trim();
    if (!parsedNote) return null;
    note = parsedNote;
  } else {
    return null;
  }

  return note !== undefined ? { selectedLabels, note } : { selectedLabels };
}

/**
 * Resolve the clean UI display text for a Bot choice user message bubble.
 * Prefers an exact outbox resolution match by `messageId`, falling back to
 * `parseColdBotChoiceUserMessage` only for cold history with a matching `bot/<seq>` quote.
 * Returns `null` for ordinary user messages so callers keep rendering `row.text`.
 */
export function formatBotChoiceUserDisplayText(
  message: BotChoiceDecisionMessageInput,
  lookupResolution?: (messageId: string) => BotChoiceResolutionLike | null | undefined,
): string | null {
  const messageId = message.messageId?.trim();
  if (messageId && lookupResolution) {
    const resolution = lookupResolution(messageId);
    if (resolution) {
      const formatted = formatChoiceResolutionDisplayText(resolution);
      if (formatted) return formatted;
    }
  }
  const parsed = parseColdBotChoiceUserMessage(message);
  if (!parsed) return null;
  return formatChoiceResolutionDisplayText(parsed);
}

/**
 * Clean a Bot view Navigation Rail landmark label when the landmark originated from a
 * choice decision user message and a settled outbox resolution is known for its turn.
 * Requires the landmark label to begin with a valid `[Decision D<seq>...]` prefix so
 * ordinary user prompts in turns that also received a steered choice reply are never altered.
 */
export function formatBotChoiceLandmarkLabel(
  label: string,
  resolution: Pick<BotChoiceResolutionLike, 'selectedLabels' | 'note'> | null | undefined,
): string | null {
  if (!resolution || !COLD_DECISION_HEADER_RE.test(label)) return null;
  return formatChoiceResolutionDisplayText(resolution);
}

export interface BotChoiceInteractionGuard {
  readonly disabled?: boolean;
  readonly readOnly?: boolean;
  readonly submitting?: boolean;
}

export interface BotChoiceKeyEventLike {
  readonly key: string;
  readonly isComposing?: boolean;
  readonly altKey?: boolean;
  readonly ctrlKey?: boolean;
  readonly metaKey?: boolean;
  readonly shiftKey?: boolean;
  readonly modifiers?: {
    readonly alt?: boolean;
    readonly control?: boolean;
    readonly meta?: boolean;
    readonly shift?: boolean;
  };
}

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

function isChoiceInteractionBlocked(
  prompt: BotChoicePromptLike,
  guard?: BotChoiceInteractionGuard,
): boolean {
  return Boolean(prompt.resolution || guard?.disabled || guard?.readOnly || guard?.submitting);
}

function hasBlockingModifiers(event: BotChoiceKeyEventLike): boolean {
  return Boolean(
    event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      event.modifiers?.alt ||
      event.modifiers?.control ||
      event.modifiers?.meta,
  );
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

/**
 * Pure keyboard navigation and two-step Enter confirmation state machine for `BotChoiceCard`:
 * - `ArrowUp` / `ArrowDown`: move `focusedIndex` across options (wrapping cleanly).
 * - `Space`: toggle the focused option without submitting.
 * - `Enter`:
 *   - single mode: select the focused option if unselected; confirm immediately if already selected.
 *   - multi mode: if nothing is selected and the focused option is unselected, select it first;
 *     otherwise confirm immediately when a valid selection already exists.
 */
export function stepBotChoiceKeyboard(
  prompt: BotChoicePromptLike,
  state: BotChoiceKeyboardState,
  event: BotChoiceKeyEventLike,
  guard?: BotChoiceInteractionGuard,
): BotChoiceKeyboardTransition {
  const noop: BotChoiceKeyboardTransition = {
    handled: false,
    focusedIndex: state.focusedIndex,
    draft: state.draft,
    submit: false,
  };
  const count = prompt.options.length;
  if (count === 0 || isChoiceInteractionBlocked(prompt, guard)) return noop;
  if (event.isComposing || hasBlockingModifiers(event)) return noop;

  if (event.key === 'ArrowDown') {
    const nextIndex =
      state.focusedIndex < 0 ? 0 : (clampChoiceFocusIndex(count, state.focusedIndex) + 1) % count;
    return {
      handled: true,
      focusedIndex: nextIndex,
      draft: state.draft,
      submit: false,
    };
  }

  if (event.key === 'ArrowUp') {
    const nextIndex =
      state.focusedIndex < 0
        ? count - 1
        : (clampChoiceFocusIndex(count, state.focusedIndex) - 1 + count) % count;
    return {
      handled: true,
      focusedIndex: nextIndex,
      draft: state.draft,
      submit: false,
    };
  }

  if (event.key === ' ' || event.key === 'Space' || event.key === 'Spacebar') {
    const index = clampChoiceFocusIndex(count, state.focusedIndex);
    const option = prompt.options[index]!;
    return {
      handled: true,
      focusedIndex: index,
      draft: toggleChoiceOption(prompt, state.draft, option.id),
      submit: false,
    };
  }

  if (event.key === 'Enter') {
    const index = clampChoiceFocusIndex(count, state.focusedIndex);
    const option = prompt.options[index]!;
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

  return noop;
}

/**
 * Guard for submitting from the optional note `<Input>` on `Enter`:
 * blocks IME composition, modifier chords, and inactive/invalid states.
 */
export function canSubmitChoiceFromNoteEnter(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
  event: BotChoiceKeyEventLike,
  guard?: BotChoiceInteractionGuard,
): boolean {
  if (event.key !== 'Enter') return false;
  if (
    event.isComposing ||
    hasBlockingModifiers(event) ||
    event.shiftKey ||
    event.modifiers?.shift
  ) {
    return false;
  }
  if (isChoiceInteractionBlocked(prompt, guard)) return false;
  return canSubmitChoice(prompt, draft);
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

/**
 * Pure option press + single-choice double-click detector.
 * - In `single` mode, pressing the same option twice within `windowMs` ensures it stays
 *   selected (even when `allowOther` is true) and triggers immediate confirmation once.
 * - In `multi` mode, rapid clicks toggle normally and never auto-submit.
 */
export function handleBotChoiceOptionPress(
  prompt: BotChoicePromptLike,
  draft: BotChoiceDraft,
  clickState: BotChoicePointerClickState,
  optionId: string,
  nowMs: number,
  guard?: BotChoiceInteractionGuard,
  windowMs: number = BOT_CHOICE_DOUBLE_CLICK_WINDOW_MS,
): BotChoiceOptionPressResult {
  const resetState = createChoicePointerClickState();
  if (
    isChoiceInteractionBlocked(prompt, guard) ||
    !prompt.options.some((opt) => opt.id === optionId)
  ) {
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
