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

export type BakaChoiceMode = 'single' | 'multi';
export type BakaChoiceDismissActor = 'baka' | 'user' | 'system';

export interface BakaChoiceOptionLike {
  readonly id: string;
  readonly label: string;
  readonly description?: string | null;
}

export interface BakaChoiceResolutionLike {
  readonly selectedOptionIds: readonly string[];
  readonly selectedLabels: readonly string[];
  readonly note?: string | null;
  readonly resolvedAt: number;
  readonly messageId?: string | null;
  readonly turnId?: string | null;
  readonly dismissedBy?: BakaChoiceDismissActor | null;
}

export interface BakaOpenChoiceLike {
  readonly sequence: number;
  readonly turnId?: string | null;
  readonly at: number;
  readonly choices: BakaChoicePromptLike;
}

export interface BakaChoicePromptLike {
  readonly id: string;
  readonly prompt: string;
  readonly mode: BakaChoiceMode;
  readonly options: readonly BakaChoiceOptionLike[];
  readonly allowOther?: boolean;
  readonly resolution?: BakaChoiceResolutionLike | null;
}

export interface BakaChoiceRespondInput {
  sessionId: string;
  sequence: number;
  choiceId: string;
  selectedOptionIds: string[];
  note?: string;
}

export interface BakaChoiceDismissInput {
  sessionId: string;
  sequence: number;
  choiceId: string;
  reason?: string;
}

export type BakaChoiceRespondResultLike =
  | {
      readonly kind: 'resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BakaChoiceResolutionLike;
      readonly messageId: string;
      readonly choiceResolutionRevision: number;
    }
  | {
      readonly kind: 'already_resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BakaChoiceResolutionLike;
      readonly choiceResolutionRevision?: number | null;
    }
  | {
      readonly kind: 'rejected';
      readonly reason: string;
    };

export type BakaChoiceDismissResultLike =
  | {
      readonly kind: 'dismissed';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BakaChoiceResolutionLike;
      readonly choiceResolutionRevision: number;
    }
  | {
      readonly kind: 'already_resolved';
      readonly sequence: number;
      readonly choiceId: string;
      readonly resolution: BakaChoiceResolutionLike;
      readonly choiceResolutionRevision?: number | null;
    };

export interface BakaChoiceDraft {
  readonly selectedIds: readonly string[];
  readonly note: string;
}

export type BakaChoiceErrorMessageKey =
  | 'Workspace is unavailable right now. Try again.'
  | 'Model is unavailable right now. Try again.'
  | 'That option is no longer valid.'
  | 'Your note is too long. Shorten it and try again.'
  | 'This item is already closed.'
  | 'Could not submit your decision. Try again.';

export function isBakaChoiceDismissed(
  resolution: BakaChoiceResolutionLike | null | undefined,
): boolean {
  return (
    resolution?.dismissedBy === 'baka' ||
    resolution?.dismissedBy === 'user' ||
    resolution?.dismissedBy === 'system'
  );
}

export function isSingleActionChoice(prompt: BakaChoicePromptLike): boolean {
  return prompt.mode === 'single' && prompt.options.length === 1;
}

export function resolveChoiceSubmitDraft(
  prompt: BakaChoicePromptLike,
  draft: BakaChoiceDraft,
  selectSingleAction: boolean,
): BakaChoiceDraft {
  if (selectSingleAction && isSingleActionChoice(prompt)) {
    return { ...draft, selectedIds: [prompt.options[0]!.id] };
  }
  return draft;
}

export function createChoiceDraft(): BakaChoiceDraft {
  return { selectedIds: [], note: '' };
}

export function toggleChoiceOption(
  prompt: BakaChoicePromptLike,
  draft: BakaChoiceDraft,
  optionId: string,
): BakaChoiceDraft {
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

export function setChoiceNote(draft: BakaChoiceDraft, note: string): BakaChoiceDraft {
  return { ...draft, note };
}

export function canSubmitChoice(prompt: BakaChoicePromptLike, draft: BakaChoiceDraft): boolean {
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
  prompt: BakaChoicePromptLike,
  draft: BakaChoiceDraft,
): BakaChoiceRespondInput | null {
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
  const input: BakaChoiceRespondInput = {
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

/**
 * Format settled option labels consistently with backend `MessageInput.display_text`:
 * disambiguation is decided per duplicate-label group — a group uses `description` only
 * when every option in that group has a non-empty, pairwise-distinct `description`;
 * otherwise the entire group falls back to `id`.
 */
export function formatChoiceOptionDisplayLabels(
  resolution: Pick<BakaChoiceResolutionLike, 'selectedOptionIds' | 'selectedLabels'>,
  prompt?: Pick<BakaChoicePromptLike, 'options'> | null,
): string[] {
  if (!prompt || prompt.options.length === 0 || resolution.selectedOptionIds.length === 0) {
    return resolution.selectedLabels.map(collapseSingleLine).filter((label) => label.length > 0);
  }

  const groups = new Map<string, BakaChoiceOptionLike[]>();
  const byId = new Map<string, BakaChoiceOptionLike>();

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
  resolution: BakaChoiceResolutionLike,
  prompt?: Pick<BakaChoicePromptLike, 'options'> | null,
): string {
  const labels = formatChoiceOptionDisplayLabels(resolution, prompt);
  if (labels.length > 0) return labels.join(' · ');
  return resolution.note?.trim() ?? '';
}

/**
 * Plain-text projection matching the backend IM channel fallback format.
 * When `resolution` is present, appends the recorded decision so copies and exports
 * preserve the settled outcome.
 */
const CJK_HAN_RE = /[\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF]/;
const KANA_OR_HANGUL_RE = /[\u3040-\u30FF\u31F0-\u31FF\uAC00-\uD7AF\u1100-\u11FF]/;

function isChineseLocale(locale: string): boolean {
  const normalized = locale.trim().toLowerCase();
  return normalized === 'zh' || normalized.startsWith('zh-') || normalized.startsWith('zh_');
}

function promptLooksChinese(prompt: BakaChoicePromptLike): boolean {
  const parts: string[] = [prompt.prompt];
  for (const option of prompt.options) {
    parts.push(option.label);
    if (option.description) parts.push(option.description);
  }
  if (prompt.resolution) {
    parts.push(...prompt.resolution.selectedLabels);
    if (prompt.resolution.note) parts.push(prompt.resolution.note);
  }
  let hasHan = false;
  for (const part of parts) {
    if (KANA_OR_HANGUL_RE.test(part)) return false;
    if (CJK_HAN_RE.test(part)) hasHan = true;
  }
  return hasHan;
}

function resolveChoicePlainTextZh(prompt: BakaChoicePromptLike, locale?: string | null): boolean {
  const trimmed = locale?.trim() ?? '';
  if (trimmed && trimmed.toLowerCase() !== 'auto') {
    return isChineseLocale(trimmed);
  }
  return promptLooksChinese(prompt);
}

function choiceSequenceCode(sequence?: number): string | null {
  if (typeof sequence === 'number' && Number.isSafeInteger(sequence) && sequence >= 1) {
    return `D${sequence}`;
  }
  return null;
}

export function formatBakaChoicePlainText(
  prompt: BakaChoicePromptLike,
  sequence?: number,
  locale?: string | null,
): string {
  const zh = resolveChoicePlainTextZh(prompt, locale);
  const code = choiceSequenceCode(sequence);
  const header = zh
    ? code
      ? `【请选择 · ${code} · ${prompt.mode === 'single' ? '单选' : '多选'}】`
      : `【请选择 · ${prompt.mode === 'single' ? '单选' : '多选'}】`
    : code
      ? `[Choice · ${code} · ${prompt.mode === 'single' ? 'Single choice' : 'Multiple choice'}]`
      : `[Choice · ${prompt.mode === 'single' ? 'Single choice' : 'Multiple choice'}]`;
  const lines = [header, collapseSingleLine(prompt.prompt), ''];
  for (let i = 0; i < prompt.options.length; i += 1) {
    const option = prompt.options[i]!;
    const label = collapseSingleLine(option.label);
    const description = option.description ? collapseSingleLine(option.description) : '';
    lines.push(description ? `${i + 1}. ${label} — ${description}` : `${i + 1}. ${label}`);
  }
  const footer: string[] = [];
  if (prompt.resolution) {
    if (isBakaChoiceDismissed(prompt.resolution)) {
      const reason = prompt.resolution.note?.trim();
      if (zh) {
        footer.push(reason ? `已关闭：${reason}` : '已关闭。');
      } else {
        footer.push(reason ? `Closed: ${reason}` : 'Closed.');
      }
    } else {
      const labels = prompt.resolution.selectedLabels
        .map(collapseSingleLine)
        .filter((label) => label.length > 0);
      if (labels.length > 0) {
        footer.push(zh ? `已选择：${labels.join('、')}` : `Selected: ${labels.join(', ')}`);
      }
      const note = prompt.resolution.note?.trim();
      if (note) footer.push(zh ? `备注：${note}` : `Note: ${note}`);
    }
  } else if (code) {
    const sample = prompt.mode === 'single' || prompt.options.length < 2 ? '1' : '1,2';
    if (zh) {
      footer.push(
        prompt.allowOther
          ? `直接回复「${code} ${sample}」即可（附备注回「${code} ${sample} 备注」；自定义回「${code} 其他 内容」）。`
          : `直接回复「${code} ${sample}」即可。`,
      );
    } else {
      footer.push(
        prompt.allowOther
          ? `Reply "${code} ${sample}" to choose (add a note like "${code} ${sample} note", or reply "${code} other your reply").`
          : `Reply "${code} ${sample}" to choose.`,
      );
    }
  }
  if (footer.length > 0) {
    lines.push('', ...footer);
  }
  return lines.join('\n');
}

export function formatBakaMessagePlainText(
  message: {
    readonly sequence?: number;
    readonly text: string;
    readonly choices?: BakaChoicePromptLike | null;
  },
  locale?: string | null,
): string {
  const trimmed = message.text.trim();
  if (!message.choices) return message.text;
  const formattedChoices = formatBakaChoicePlainText(message.choices, message.sequence, locale);
  return trimmed ? `${trimmed}\n\n---\n\n${formattedChoices}` : formattedChoices;
}

export function mapBakaChoiceErrorKey(error: unknown): BakaChoiceErrorMessageKey {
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
    code.includes('baka_choice_option_invalid') ||
    code.includes('baka_choice_id_mismatch') ||
    code.includes('baka_choice_single_mode_violation')
  ) {
    return 'That option is no longer valid.';
  }
  if (code.includes('baka_choice_note_too_long')) {
    return 'Your note is too long. Shorten it and try again.';
  }
  if (code.includes('baka_choice_already_resolved') || code.includes('baka_choice_not_found')) {
    return 'This item is already closed.';
  }
  return 'Could not submit your decision. Try again.';
}

export type BakaChoiceKeyboardKey = 'up' | 'down' | 'enter' | 'space';

export interface BakaChoiceKeyboardState {
  readonly focusedIndex: number;
  readonly draft: BakaChoiceDraft;
}

export interface BakaChoiceKeyboardTransition {
  readonly handled: boolean;
  readonly focusedIndex: number;
  readonly draft: BakaChoiceDraft;
  readonly submit: boolean;
}

export function clampChoiceFocusIndex(optionCount: number, focusedIndex: number): number {
  if (optionCount <= 0) return -1;
  if (!Number.isFinite(focusedIndex) || focusedIndex < 0) return 0;
  if (focusedIndex >= optionCount) return optionCount - 1;
  return Math.trunc(focusedIndex);
}

export function initialChoiceFocusIndex(
  prompt: BakaChoicePromptLike,
  draft: BakaChoiceDraft,
): number {
  if (prompt.options.length === 0) return -1;
  if (draft.selectedIds.length > 0) {
    const selectedIndex = prompt.options.findIndex((opt) => draft.selectedIds.includes(opt.id));
    if (selectedIndex >= 0) return selectedIndex;
  }
  return 0;
}

export function stepBakaChoiceKeyboard(
  prompt: BakaChoicePromptLike,
  state: BakaChoiceKeyboardState,
  key: BakaChoiceKeyboardKey,
): BakaChoiceKeyboardTransition {
  const count = prompt.options.length;
  if (count === 0 || prompt.resolution) {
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

export const BAKA_CHOICE_DOUBLE_CLICK_WINDOW_MS = 400;

export interface BakaChoicePointerClickState {
  readonly optionId: string | null;
  readonly atMs: number;
}

export interface BakaChoiceOptionPressResult {
  readonly draft: BakaChoiceDraft;
  readonly nextClickState: BakaChoicePointerClickState;
  readonly submit: boolean;
}

export function createChoicePointerClickState(): BakaChoicePointerClickState {
  return { optionId: null, atMs: 0 };
}

export function handleBakaChoiceOptionPress(
  prompt: BakaChoicePromptLike,
  draft: BakaChoiceDraft,
  clickState: BakaChoicePointerClickState,
  optionId: string,
  nowMs: number,
  windowMs: number = BAKA_CHOICE_DOUBLE_CLICK_WINDOW_MS,
): BakaChoiceOptionPressResult {
  const resetState = createChoicePointerClickState();
  if (prompt.resolution || !prompt.options.some((opt) => opt.id === optionId)) {
    return { draft, nextClickState: resetState, submit: false };
  }

  const isSingleDoubleClick =
    prompt.mode === 'single' &&
    clickState.optionId === optionId &&
    Number.isFinite(nowMs) &&
    nowMs >= clickState.atMs &&
    nowMs - clickState.atMs <= windowMs;

  if (isSingleDoubleClick) {
    const selectedDraft: BakaChoiceDraft = { ...draft, selectedIds: [optionId] };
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

export interface WaitingBakaWorkerLike {
  readonly id: string;
  readonly title: string;
  readonly activity: string;
}

export interface BakaActionQueueState<W extends WaitingBakaWorkerLike = WaitingBakaWorkerLike> {
  readonly openChoices: readonly BakaOpenChoiceLike[];
  readonly waitingWorkers: readonly W[];
  readonly totalCount: number;
  readonly isEmpty: boolean;
  readonly firstSummary: string;
  readonly itemKeys: readonly string[];
}

export function deriveBakaActionQueue<W extends WaitingBakaWorkerLike>(
  openChoices: readonly BakaOpenChoiceLike[],
  workers: readonly W[],
): BakaActionQueueState<W> {
  const open = openChoices.filter((item) => !item.choices.resolution);
  const waitingWorkers = workers.filter((worker) => worker.activity === 'waiting');
  const totalCount = open.length + waitingWorkers.length;
  const firstSummary =
    open.length > 0
      ? collapseSingleLine(open[0]!.choices.prompt)
      : waitingWorkers.length > 0
        ? collapseSingleLine(waitingWorkers[0]!.title)
        : '';
  const itemKeys = [
    ...open.map((item) => `c:${item.sequence}:${item.choices.id}`),
    ...waitingWorkers.map((worker) => `w:${worker.id}`),
  ];
  return {
    openChoices: open,
    waitingWorkers,
    totalCount,
    isEmpty: totalCount === 0,
    firstSummary,
    itemKeys,
  };
}

export function hasNewBakaActionQueueItems(
  previousKeys: ReadonlySet<string>,
  nextKeys: readonly string[],
): boolean {
  return nextKeys.some((key) => !previousKeys.has(key));
}

export interface BakaChoiceOperationReplyLike {
  readonly receipt?: {
    readonly kind?: string;
    readonly outcome?: {
      readonly kind?: string;
      readonly result?:
        | { readonly kind: 'success'; readonly value: unknown }
        | { readonly kind: 'failure'; readonly diagnostic: string };
    };
  };
}

/**
 * Per-card (`sessionId:sequence`) dispatcher for `respondBakaChoice` / `dismissBakaChoice`.
 * Distinct cards execute concurrently without blocking each other, while concurrent presses
 * on the exact same card coalesce onto the in-flight request.
 */
export type BakaChoiceMutationMethod = 'respondBakaChoice' | 'dismissBakaChoice';

export function createBakaChoiceDispatcher(
  invoke: (
    method: BakaChoiceMutationMethod,
    input: BakaChoiceRespondInput | BakaChoiceDismissInput,
  ) => Promise<{ reply: unknown }>,
) {
  const inFlight = new Map<
    string,
    { readonly method: BakaChoiceMutationMethod; readonly promise: Promise<unknown> }
  >();

  const run = <T>(
    method: BakaChoiceMutationMethod,
    input: BakaChoiceRespondInput | BakaChoiceDismissInput,
  ): Promise<T> => {
    const key = `${input.sessionId}:${input.sequence}`;
    const existing = inFlight.get(key);
    if (existing) {
      if (existing.method === method) return existing.promise as Promise<T>;
      return Promise.reject(new Error('baka_choice_action_in_flight'));
    }
    const promise = (async () => {
      const attempt = await invoke(method, input);
      const reply = attempt.reply as BakaChoiceOperationReplyLike | undefined;
      if (reply?.receipt?.kind !== 'recorded' || reply.receipt.outcome?.kind !== 'returned') {
        throw new Error('baka_choice_outcome_unknown');
      }
      const outcomeResult = reply.receipt.outcome.result;
      if (!outcomeResult) throw new Error('baka_choice_outcome_unknown');
      if (outcomeResult.kind === 'failure') {
        throw new Error(outcomeResult.diagnostic);
      }
      return outcomeResult.value as T;
    })().finally(() => {
      if (inFlight.get(key)?.promise === promise) inFlight.delete(key);
    });
    inFlight.set(key, { method, promise });
    return promise;
  };

  return {
    submit: (input: BakaChoiceRespondInput) =>
      run<BakaChoiceRespondResultLike>('respondBakaChoice', input),
    dismiss: (input: BakaChoiceDismissInput) =>
      run<BakaChoiceDismissResultLike>('dismissBakaChoice', input),
  };
}

export type BakaChoiceDispatcher = ReturnType<typeof createBakaChoiceDispatcher>;

export const BAKA_CHOICE_DISMISS_ALL_CONFIRM_MS = 4000;
const BAKA_CHOICE_DISMISS_ALL_CONCURRENCY = 4;

export interface BakaChoiceDismissAllResult {
  readonly total: number;
  readonly dismissed: number;
  readonly alreadyResolved: number;
  readonly failed: number;
  readonly firstError: unknown;
}

export async function dismissAllBakaChoices(params: {
  sessionId: string;
  openChoices: readonly BakaOpenChoiceLike[];
  dispatcher: Pick<BakaChoiceDispatcher, 'dismiss'>;
  concurrency?: number;
  onSettled?: (item: BakaOpenChoiceLike, resolution: BakaChoiceResolutionLike) => void;
}): Promise<BakaChoiceDismissAllResult> {
  const targets = params.openChoices.filter((item) => !item.choices.resolution);
  if (targets.length === 0 || !params.sessionId.trim()) {
    return {
      total: 0,
      dismissed: 0,
      alreadyResolved: 0,
      failed: 0,
      firstError: null,
    };
  }
  const concurrency = Math.max(
    1,
    Math.min(targets.length, Math.trunc(params.concurrency ?? BAKA_CHOICE_DISMISS_ALL_CONCURRENCY)),
  );
  let cursor = 0;
  let dismissed = 0;
  let alreadyResolved = 0;
  let failed = 0;
  let hasFailed = false;
  let firstError: unknown = null;

  const worker = async () => {
    while (cursor < targets.length) {
      const item = targets[cursor++]!;
      try {
        const result = await params.dispatcher.dismiss({
          sessionId: params.sessionId,
          sequence: item.sequence,
          choiceId: item.choices.id,
        });
        if (result.kind === 'dismissed') {
          dismissed += 1;
          params.onSettled?.(item, result.resolution);
        } else if (result.kind === 'already_resolved') {
          alreadyResolved += 1;
          params.onSettled?.(item, result.resolution);
        }
      } catch (error) {
        failed += 1;
        if (!hasFailed) {
          hasFailed = true;
          firstError = error;
        }
      }
    }
  };

  await Promise.all(Array.from({ length: concurrency }, () => worker()));
  return {
    total: targets.length,
    dismissed,
    alreadyResolved,
    failed,
    firstError,
  };
}

export function bakaChoiceItemKey(sequence: number, choiceId: string): string {
  return `${sequence}:${choiceId}`;
}

export function bakaChoiceEntryKey(turnId: string): string {
  return `baka/${turnId}`;
}

export interface BakaChoiceNavPosition {
  /** 1-based position among open choices in this conversation. */
  readonly index: number;
  /** Total count of open choices in this conversation. */
  readonly total: number;
  /** Previous open choice in cyclic order. */
  readonly prev: BakaOpenChoiceLike;
  /** Next open choice in cyclic order. */
  readonly next: BakaOpenChoiceLike;
}

/**
 * Computes cyclic 1/N navigation metadata for an unresolved choice card.
 * Returns null when there are fewer than 2 open choices or when the card is already settled.
 */
export function resolveBakaChoiceNavPosition(
  openChoices: readonly BakaOpenChoiceLike[],
  sequence: number,
  choiceId: string,
): BakaChoiceNavPosition | null {
  const open = openChoices.filter((item) => !item.choices.resolution);
  if (open.length <= 1) return null;
  const idx = open.findIndex((item) => item.sequence === sequence && item.choices.id === choiceId);
  if (idx < 0) return null;
  const total = open.length;
  return {
    index: idx + 1,
    total,
    prev: open[(idx - 1 + total) % total]!,
    next: open[(idx + 1) % total]!,
  };
}

export function stepBakaChoiceCyclic(
  openChoices: readonly BakaOpenChoiceLike[],
  currentKey: string | null,
  direction: -1 | 1,
): BakaOpenChoiceLike | null {
  const open = openChoices.filter((item) => !item.choices.resolution);
  if (open.length === 0) return null;
  if (currentKey !== null) {
    const idx = open.findIndex(
      (item) => bakaChoiceItemKey(item.sequence, item.choices.id) === currentKey,
    );
    if (idx >= 0) {
      return open[(idx + direction + open.length) % open.length]!;
    }
  }
  return direction === -1 ? open[open.length - 1]! : open[0]!;
}

export interface VerticalRectLike {
  readonly top: number;
  readonly height: number;
}

/**
 * Returns true when a choice card's vertical bounds overlap the conversation viewport
 * by a meaningful sliver (default 28px, or half the card's height for compact/terminal cards).
 */
export function isChoiceCardRectVisible(
  card: VerticalRectLike,
  viewport: VerticalRectLike,
  minVisiblePx = 28,
): boolean {
  if (
    !Number.isFinite(card.top) ||
    !Number.isFinite(card.height) ||
    !Number.isFinite(viewport.top) ||
    !Number.isFinite(viewport.height) ||
    card.height <= 0 ||
    viewport.height <= 0
  ) {
    return false;
  }
  const overlapTop = Math.max(card.top, viewport.top);
  const overlapBottom = Math.min(card.top + card.height, viewport.top + viewport.height);
  const overlap = overlapBottom - overlapTop;
  if (overlap <= 0) return false;
  const threshold = Math.min(minVisiblePx, card.height * 0.5);
  return overlap >= threshold;
}

export interface ChoiceScrollOffsetInput {
  readonly currentOffset: number;
  readonly maxOffset: number | null;
  readonly viewportTop: number;
  readonly viewportHeight: number;
  readonly cardTop: number;
  readonly targetRatio?: number;
}

/**
 * Computes the exact scroll offset needed to bring a mounted choice card's top edge
 * to ~`targetRatio` (default 25%) from the top of the scroll viewport, clamping within bounds.
 * Returns null if any measurement is non-finite or viewportHeight <= 0.
 */
export function computeChoiceScrollOffset(input: ChoiceScrollOffsetInput): number | null {
  const { currentOffset, maxOffset, viewportTop, viewportHeight, cardTop } = input;
  const ratio = input.targetRatio ?? 0.25;
  if (
    !Number.isFinite(currentOffset) ||
    !Number.isFinite(viewportTop) ||
    !Number.isFinite(viewportHeight) ||
    !Number.isFinite(cardTop) ||
    !Number.isFinite(ratio) ||
    viewportHeight <= 0
  ) {
    return null;
  }
  const desiredTop = viewportTop + viewportHeight * Math.max(0, Math.min(1, ratio));
  const raw = currentOffset + (cardTop - desiredTop);
  const clampedLow = Math.max(0, raw);
  if (maxOffset !== null && Number.isFinite(maxOffset) && maxOffset >= 0) {
    return Math.min(maxOffset, clampedLow);
  }
  return clampedLow;
}

export type BakaChoiceViewportPlacement = 'above' | 'visible' | 'below';

export function classifyChoiceCardViewportPlacement(
  card: VerticalRectLike,
  viewport: VerticalRectLike,
  minVisiblePx = 28,
): BakaChoiceViewportPlacement {
  if (isChoiceCardRectVisible(card, viewport, minVisiblePx)) return 'visible';
  if (
    !Number.isFinite(card.top) ||
    !Number.isFinite(card.height) ||
    !Number.isFinite(viewport.top) ||
    !Number.isFinite(viewport.height)
  ) {
    return 'above';
  }
  const cardCenter = card.top + card.height / 2;
  const viewportCenter = viewport.top + viewport.height / 2;
  return cardCenter < viewportCenter ? 'above' : 'below';
}

export interface BakaChoiceVisibilitySnapshot {
  /** True when the Chat reading pane is active (false in Trajectory view). */
  readonly inChatView: boolean;
  /** Row keys currently loaded in the active conversation window (e.g. `baka/<turnId>`). */
  readonly loadedEntryKeys: ReadonlySet<string>;
  /** Row keys currently viewable inside the conversation List viewport. */
  readonly visibleRowKeys: ReadonlySet<string>;
  /** Timeline-ordered loaded entry keys (oldest -> newest) for above/below row placement. */
  readonly orderedEntryKeys?: readonly string[];
  /** True when the loaded history window has newer unloaded pages below it (`historyWindow.after !== null`). */
  readonly hasNewerHistory?: boolean;
  /** False when the loaded history window reaches the oldest message (`historyWindow.before === null`). */
  readonly hasOlderHistory?: boolean;
  /** Full-conversation chronological turn keys (oldest -> newest) for classifying unloaded turns in bidirectional windows. */
  readonly orderedTurnKeys?: readonly string[];
  /** Turn keys present in the currently loaded window (matches `orderedTurnKeys`). */
  readonly loadedTurnKeys?: ReadonlySet<string>;
  /** Inclusive `[min, max]` Baka outbox sequence range in the currently loaded window. */
  readonly loadedSequenceRange?: readonly [number, number] | null;
  /** Inclusive `[min, max]` timestamp (ms) range of entries in the currently loaded window. */
  readonly loadedTimeRange?: readonly [number, number] | null;
  /** Per-card measured viewport placement (`sequence:choiceId` -> above/visible/below). */
  readonly measuredCardPlacement?: ReadonlyMap<string, BakaChoiceViewportPlacement>;
}

interface ViewportRowRange {
  readonly firstVisibleIdx: number;
  readonly lastVisibleIdx: number;
  readonly entryIndex: ReadonlyMap<string, number>;
}

interface UnloadedWindowBounds {
  readonly firstLoadedTurnIdx: number;
  readonly lastLoadedTurnIdx: number;
  readonly turnIndex: ReadonlyMap<string, number>;
  readonly loadedOpenSequenceRange: readonly [number, number] | null;
}

function buildViewportRowRange(
  open: readonly BakaOpenChoiceLike[],
  snapshot: BakaChoiceVisibilitySnapshot,
): ViewportRowRange | null {
  const ordered = snapshot.orderedEntryKeys;
  if (!ordered || ordered.length === 0 || snapshot.visibleRowKeys.size === 0) return null;
  const needed = new Set<string>();
  for (const item of open) {
    const turnId = item.turnId?.trim();
    if (turnId) needed.add(bakaChoiceEntryKey(turnId));
  }
  let firstVisibleIdx = -1;
  let lastVisibleIdx = -1;
  const entryIndex = new Map<string, number>();
  for (let i = 0; i < ordered.length; i += 1) {
    const key = ordered[i]!;
    if (snapshot.visibleRowKeys.has(key)) {
      if (firstVisibleIdx === -1) firstVisibleIdx = i;
      lastVisibleIdx = i;
    }
    if (needed.has(key) && !entryIndex.has(key)) {
      entryIndex.set(key, i);
    }
  }
  if (firstVisibleIdx === -1) return null;
  return { firstVisibleIdx, lastVisibleIdx, entryIndex };
}

function buildUnloadedWindowBounds(
  open: readonly BakaOpenChoiceLike[],
  snapshot: BakaChoiceVisibilitySnapshot,
): UnloadedWindowBounds | null {
  if (!snapshot.hasNewerHistory) return null;
  let minLoadedOpenSeq = Infinity;
  let maxLoadedOpenSeq = -Infinity;
  const neededTurns = new Set<string>();
  for (const item of open) {
    const turnId = item.turnId?.trim();
    if (!turnId) continue;
    if (snapshot.loadedEntryKeys.has(bakaChoiceEntryKey(turnId))) {
      if (item.sequence < minLoadedOpenSeq) minLoadedOpenSeq = item.sequence;
      if (item.sequence > maxLoadedOpenSeq) maxLoadedOpenSeq = item.sequence;
    } else {
      neededTurns.add(turnId);
    }
  }
  let firstLoadedTurnIdx = -1;
  let lastLoadedTurnIdx = -1;
  const turnIndex = new Map<string, number>();
  const orderedTurns = snapshot.orderedTurnKeys;
  if (orderedTurns && orderedTurns.length > 0 && neededTurns.size > 0) {
    for (let i = 0; i < orderedTurns.length; i += 1) {
      const turnKey = orderedTurns[i]!;
      if (
        snapshot.loadedTurnKeys?.has(turnKey) ||
        snapshot.loadedEntryKeys.has(bakaChoiceEntryKey(turnKey))
      ) {
        if (firstLoadedTurnIdx === -1) firstLoadedTurnIdx = i;
        lastLoadedTurnIdx = i;
      }
      if (neededTurns.has(turnKey) && !turnIndex.has(turnKey)) {
        turnIndex.set(turnKey, i);
      }
    }
  }
  return {
    firstLoadedTurnIdx,
    lastLoadedTurnIdx,
    turnIndex,
    loadedOpenSequenceRange: Number.isFinite(minLoadedOpenSeq)
      ? [minLoadedOpenSeq, maxLoadedOpenSeq]
      : null,
  };
}

function classifyUnloadedPlacement(
  item: BakaOpenChoiceLike,
  turnId: string,
  snapshot: BakaChoiceVisibilitySnapshot,
  unloadedBounds: UnloadedWindowBounds | null,
): 'above' | 'below' {
  if (!snapshot.hasNewerHistory) return 'above';
  const seqRange = snapshot.loadedSequenceRange;
  if (seqRange) {
    if (item.sequence > seqRange[1]) return 'below';
    if (item.sequence < seqRange[0]) return 'above';
  }
  if (unloadedBounds && unloadedBounds.firstLoadedTurnIdx !== -1) {
    const idx = unloadedBounds.turnIndex.get(turnId);
    if (idx !== undefined) {
      if (idx > unloadedBounds.lastLoadedTurnIdx) return 'below';
      if (idx < unloadedBounds.firstLoadedTurnIdx) return 'above';
    }
  }
  const timeRange = snapshot.loadedTimeRange;
  if (timeRange && Number.isFinite(item.at)) {
    if (item.at > timeRange[1]) return 'below';
    if (item.at < timeRange[0]) return 'above';
  }
  const openSeqRange = unloadedBounds?.loadedOpenSequenceRange;
  if (openSeqRange) {
    if (item.sequence > openSeqRange[1]) return 'below';
    if (item.sequence < openSeqRange[0]) return 'above';
  }
  if (snapshot.hasOlderHistory === false) return 'below';
  return 'above';
}

function resolvePlacementWithRange(
  item: BakaOpenChoiceLike,
  snapshot: BakaChoiceVisibilitySnapshot,
  rowRange: ViewportRowRange | null,
  unloadedBounds: UnloadedWindowBounds | null,
): BakaChoiceViewportPlacement {
  if (item.choices.resolution) return 'visible';
  if (!snapshot.inChatView) return 'above';
  const turnId = item.turnId?.trim();
  if (!turnId) return 'above';
  const entryKey = bakaChoiceEntryKey(turnId);
  if (!snapshot.loadedEntryKeys.has(entryKey)) {
    return classifyUnloadedPlacement(item, turnId, snapshot, unloadedBounds);
  }
  const cardKey = bakaChoiceItemKey(item.sequence, item.choices.id);
  const measuredPlacement = snapshot.measuredCardPlacement?.get(cardKey);
  if (snapshot.visibleRowKeys.has(entryKey)) {
    return measuredPlacement ?? 'visible';
  }
  if (rowRange) {
    const idx = rowRange.entryIndex.get(entryKey);
    if (idx !== undefined) {
      if (idx < rowRange.firstVisibleIdx) return 'above';
      if (idx > rowRange.lastVisibleIdx) return 'below';
      return idx <= (rowRange.firstVisibleIdx + rowRange.lastVisibleIdx) / 2 ? 'above' : 'below';
    }
  }
  if (measuredPlacement === 'above' || measuredPlacement === 'below') {
    return measuredPlacement;
  }
  return 'above';
}

export function resolveOpenChoiceViewportPlacement(
  item: BakaOpenChoiceLike,
  snapshot: BakaChoiceVisibilitySnapshot,
): BakaChoiceViewportPlacement {
  const rowRange = buildViewportRowRange([item], snapshot);
  const unloadedBounds = buildUnloadedWindowBounds([item], snapshot);
  return resolvePlacementWithRange(item, snapshot, rowRange, unloadedBounds);
}

/**
 * Pure off-viewport predicate for a single open choice.
 * Cold-history choices (not loaded in the current window) always return false (off-viewport).
 */
export function isOpenChoiceVisibleInViewport(
  item: BakaOpenChoiceLike,
  snapshot: BakaChoiceVisibilitySnapshot,
): boolean {
  return resolveOpenChoiceViewportPlacement(item, snapshot) === 'visible';
}

export interface BakaChoiceViewportStripState {
  /** True iff at least one open choice is currently outside the conversation viewport. */
  readonly visible: boolean;
  /** Total count of open choices in this conversation. */
  readonly openCount: number;
  /** Open choices currently outside the viewport (including unloaded cold-history cards). */
  readonly offViewportChoices: readonly BakaOpenChoiceLike[];
  /** Number of open choices currently outside the viewport. */
  readonly offViewportCount: number;
  /** Open choices positioned above the current viewport (timeline order; last is nearest). */
  readonly aboveChoices: readonly BakaOpenChoiceLike[];
  /** Open choices positioned below the current viewport (timeline order; first is nearest). */
  readonly belowChoices: readonly BakaOpenChoiceLike[];
  /** Open choices currently visible inside the viewport (timeline order). */
  readonly visibleChoices: readonly BakaOpenChoiceLike[];
  /** Nearest target when stepping upward (↑), or null at the top boundary. */
  readonly prevTarget: BakaOpenChoiceLike | null;
  /** Nearest target when stepping downward (↓), or null at the bottom boundary. */
  readonly nextTarget: BakaOpenChoiceLike | null;
  /** Off-viewport choice highlighted in the strip summary and targeted on strip click. */
  readonly activeChoice: BakaOpenChoiceLike | null;
  /** Collapsed single-line prompt summary for `activeChoice`. */
  readonly summary: string;
  /** True when `activeChoice` lives in an unloaded history page. */
  readonly activeIsColdHistory: boolean;
}

function resolveStripDirectionalTarget(
  orderedOpen: readonly BakaOpenChoiceLike[],
  aboveChoices: readonly BakaOpenChoiceLike[],
  visibleChoices: readonly BakaOpenChoiceLike[],
  belowChoices: readonly BakaOpenChoiceLike[],
  focusedKey: string | null,
  direction: -1 | 1,
): BakaOpenChoiceLike | null {
  if (focusedKey !== null && visibleChoices.length > 0) {
    const isFocusedVisible = visibleChoices.some(
      (item) => bakaChoiceItemKey(item.sequence, item.choices.id) === focusedKey,
    );
    if (isFocusedVisible) {
      const idx = orderedOpen.findIndex(
        (item) => bakaChoiceItemKey(item.sequence, item.choices.id) === focusedKey,
      );
      if (idx >= 0) {
        const nextIdx = idx + direction;
        return nextIdx >= 0 && nextIdx < orderedOpen.length ? orderedOpen[nextIdx]! : null;
      }
    }
  }
  return direction === -1
    ? (aboveChoices[aboveChoices.length - 1] ?? null)
    : (belowChoices[0] ?? null);
}

export function deriveBakaChoiceViewportStrip(
  openChoices: readonly BakaOpenChoiceLike[],
  snapshot: BakaChoiceVisibilitySnapshot,
  preferredKey: string | null = null,
): BakaChoiceViewportStripState {
  const open = openChoices
    .filter((item) => !item.choices.resolution)
    .sort((a, b) => a.sequence - b.sequence);
  if (open.length === 0) {
    return {
      visible: false,
      openCount: 0,
      offViewportChoices: [],
      offViewportCount: 0,
      aboveChoices: [],
      belowChoices: [],
      visibleChoices: [],
      prevTarget: null,
      nextTarget: null,
      activeChoice: null,
      summary: '',
      activeIsColdHistory: false,
    };
  }
  const rowRange = buildViewportRowRange(open, snapshot);
  const unloadedBounds = buildUnloadedWindowBounds(open, snapshot);
  const aboveChoices: BakaOpenChoiceLike[] = [];
  const visibleChoices: BakaOpenChoiceLike[] = [];
  const belowChoices: BakaOpenChoiceLike[] = [];
  const offViewportChoices: BakaOpenChoiceLike[] = [];
  for (const item of open) {
    const placement = resolvePlacementWithRange(item, snapshot, rowRange, unloadedBounds);
    if (placement === 'visible') {
      visibleChoices.push(item);
    } else {
      offViewportChoices.push(item);
      if (placement === 'above') aboveChoices.push(item);
      else belowChoices.push(item);
    }
  }
  if (offViewportChoices.length === 0) {
    return {
      visible: false,
      openCount: open.length,
      offViewportChoices: [],
      offViewportCount: 0,
      aboveChoices: [],
      belowChoices: [],
      visibleChoices,
      prevTarget: null,
      nextTarget: null,
      activeChoice: null,
      summary: '',
      activeIsColdHistory: false,
    };
  }
  const preferred =
    preferredKey !== null
      ? (offViewportChoices.find(
          (item) => bakaChoiceItemKey(item.sequence, item.choices.id) === preferredKey,
        ) ?? null)
      : null;
  const activeChoice =
    preferred ?? aboveChoices[aboveChoices.length - 1] ?? belowChoices[0] ?? offViewportChoices[0]!;
  const turnId = activeChoice.turnId?.trim();
  const activeIsColdHistory = !turnId || !snapshot.loadedEntryKeys.has(bakaChoiceEntryKey(turnId));
  const prevTarget = resolveStripDirectionalTarget(
    open,
    aboveChoices,
    visibleChoices,
    belowChoices,
    preferredKey,
    -1,
  );
  const nextTarget = resolveStripDirectionalTarget(
    open,
    aboveChoices,
    visibleChoices,
    belowChoices,
    preferredKey,
    1,
  );
  return {
    visible: true,
    openCount: open.length,
    offViewportChoices,
    offViewportCount: offViewportChoices.length,
    aboveChoices,
    belowChoices,
    visibleChoices,
    prevTarget,
    nextTarget,
    activeChoice,
    summary: collapseSingleLine(activeChoice.choices.prompt),
    activeIsColdHistory,
  };
}
