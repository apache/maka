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

import {
  validSelection,
  type Selection,
} from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';

export const PROMPT_TEMPLATE_PREVIEW_MAX_LENGTH = 140;
export const PINNED_PROMPT_DESKTOP_RADIUS = 12;
export const PINNED_PROMPT_TERMINAL_RADIUS = 6;

export function pinnedPromptCornerRadius(input: {
  readonly terminal: boolean;
  readonly touch: boolean;
  readonly pillRadius: number;
}): number {
  if (input.terminal) return PINNED_PROMPT_TERMINAL_RADIUS;
  return input.touch ? input.pillRadius : PINNED_PROMPT_DESKTOP_RADIUS;
}

export type PromptTemplatePinAction = 'send' | 'insert';

export const DEFAULT_PROMPT_TEMPLATE_PIN_ACTION: PromptTemplatePinAction = 'send';

export interface PromptTemplate {
  readonly id: string;
  readonly name: string;
  readonly title: string;
  readonly content: string;
  readonly updatedAt: number;
  readonly pinAction?: PromptTemplatePinAction | null;
}

export interface PromptTemplateInput {
  readonly name: string;
  readonly title?: string;
  readonly content: string;
  readonly pinAction?: PromptTemplatePinAction | null;
}

export type PromptTemplateNameIssue = 'empty' | 'invalid' | 'duplicate' | 'reserved';

export interface PromptTemplateValidation {
  readonly name: string;
  readonly nameIssue: PromptTemplateNameIssue | null;
  readonly contentEmpty: boolean;
  readonly valid: boolean;
}

const SLUG_PATTERN = /^[a-z0-9][a-z0-9._-]*$/;

export function normalizePromptTemplateName(raw: string): string {
  return raw.trim().replace(/^\/+/, '').toLowerCase();
}

export function isValidPromptTemplateName(name: string): boolean {
  return SLUG_PATTERN.test(name);
}

export function collectReservedSlashTriggers(
  triggers: Iterable<string | null | undefined>,
): Set<string> {
  const reserved = new Set<string>();
  for (const trigger of triggers) {
    if (!trigger) continue;
    const normalized = normalizePromptTemplateName(trigger);
    if (normalized) reserved.add(normalized);
  }
  return reserved;
}

export function validatePromptTemplateDraft(
  input: PromptTemplateInput,
  existing: readonly PromptTemplate[],
  editingId?: string | null,
  reservedTriggers?: ReadonlySet<string>,
): PromptTemplateValidation {
  const name = normalizePromptTemplateName(input.name);
  let nameIssue: PromptTemplateNameIssue | null = null;
  if (!name) {
    nameIssue = 'empty';
  } else if (!isValidPromptTemplateName(name)) {
    nameIssue = 'invalid';
  } else if (reservedTriggers?.has(name)) {
    nameIssue = 'reserved';
  } else if (existing.some((item) => item.id !== editingId && item.name === name)) {
    nameIssue = 'duplicate';
  }
  const contentEmpty = input.content.trim().length === 0;
  return {
    name,
    nameIssue,
    contentEmpty,
    valid: nameIssue === null && !contentEmpty,
  };
}

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

function isWhitespaceAt(text: string, index: number, end: number): boolean {
  if (end - index === 1) {
    const code = text.charCodeAt(index);
    if (code === 0x20 || (code >= 0x09 && code <= 0x0d)) return true;
    if (code < 0x80) return false;
  }
  return /\s/u.test(text.slice(index, end));
}

function sliceUtf16Safe(text: string, maxLength: number): string {
  if (maxLength <= 0) return '';
  if (text.length <= maxLength) return text;
  let end = maxLength;
  if (end > 0 && isHighSurrogate(text.charCodeAt(end - 1))) {
    end -= 1;
  }
  return text.slice(0, end);
}

export function promptTemplatePreview(
  content: string,
  maxLength = PROMPT_TEMPLATE_PREVIEW_MAX_LENGTH,
): string {
  if (maxLength <= 0) return '';
  let out = '';
  let pendingSpace = false;
  let truncated = false;
  for (let i = 0; i < content.length; ) {
    const code = content.charCodeAt(i);
    const step =
      isHighSurrogate(code) && i + 1 < content.length && isLowSurrogate(content.charCodeAt(i + 1))
        ? 2
        : 1;
    const next = i + step;
    if (isWhitespaceAt(content, i, next)) {
      if (out.length > 0) pendingSpace = true;
      i = next;
      continue;
    }
    const added = (pendingSpace ? 1 : 0) + step;
    if (out.length + added > maxLength) {
      truncated = true;
      break;
    }
    if (pendingSpace) {
      out += ' ';
      pendingSpace = false;
    }
    out += content.slice(i, next);
    i = next;
  }
  if (!truncated) return out;
  const body = sliceUtf16Safe(out, maxLength - 1).trimEnd();
  return body ? `${body}…` : '…';
}

export function promptTemplateDetail(
  template: Pick<PromptTemplate, 'name' | 'title' | 'content'>,
): string {
  const preview = promptTemplatePreview(template.content);
  const title = template.title.trim();
  if (!title || title.toLowerCase() === template.name.toLowerCase()) return preview;
  return preview ? `${title} · ${preview}` : title;
}

function compareSlug(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function sortByName(templates: readonly PromptTemplate[]): PromptTemplate[] {
  return [...templates].sort((a, b) => compareSlug(a.name, b.name));
}

function matchRank(template: PromptTemplate, query: string): number {
  const name = template.name.toLowerCase();
  if (name === query) return 0;
  if (name.startsWith(query)) return 1;
  const title = template.title.trim().toLowerCase();
  if (title && title.startsWith(query)) return 2;
  if (name.includes(query)) return 3;
  if (title && title.includes(query)) return 4;
  if (template.content.toLowerCase().includes(query)) return 5;
  return -1;
}

export interface SlashCommandCandidate {
  readonly trigger: string;
  readonly title: string;
  readonly detail?: string;
}

export type SlashMatchItem<TCommand extends SlashCommandCandidate> =
  | { readonly kind: 'command'; readonly command: TCommand }
  | { readonly kind: 'template'; readonly template: PromptTemplate };

function commandMatchRank(command: SlashCommandCandidate, query: string): number {
  const trigger = command.trigger.toLowerCase();
  if (trigger === query) return 0;
  if (trigger.startsWith(query)) return 1;
  const title = command.title.trim().toLowerCase();
  if (title && title.startsWith(query)) return 2;
  if (trigger.includes(query)) return 3;
  const detail = (command.detail ?? '').toLowerCase();
  if (`${trigger} ${title} ${detail}`.includes(query)) return 4;
  return -1;
}

export function matchSlashCommands<TCommand extends SlashCommandCandidate>(
  commands: readonly TCommand[],
  rawQuery: string,
): TCommand[] {
  const query = rawQuery.trim().replace(/^\/+/, '').toLowerCase();
  if (!query) return [...commands];
  const scored: { command: TCommand; rank: number; index: number }[] = [];
  for (let index = 0; index < commands.length; index += 1) {
    const command = commands[index]!;
    const rank = commandMatchRank(command, query);
    if (rank >= 0) scored.push({ command, rank, index });
  }
  scored.sort((a, b) => a.rank - b.rank || a.index - b.index);
  return scored.map((entry) => entry.command);
}

export function mergePromptTemplates(
  primary: readonly PromptTemplate[],
  fallback: readonly PromptTemplate[],
): PromptTemplate[] {
  if (fallback.length === 0) return [...primary];
  if (primary.length === 0) return [...fallback];
  const seen = new Set(primary.map((template) => normalizePromptTemplateName(template.name)));
  const merged = [...primary];
  for (const template of fallback) {
    const key = normalizePromptTemplateName(template.name);
    if (!seen.has(key)) {
      seen.add(key);
      merged.push(template);
    }
  }
  return merged;
}

export function matchPromptTemplates(
  templates: readonly PromptTemplate[],
  rawQuery: string,
): PromptTemplate[] {
  const query = rawQuery.trim().replace(/^\/+/, '').toLowerCase();
  if (!query) return sortByName(templates);
  const scored: { template: PromptTemplate; rank: number }[] = [];
  for (const template of templates) {
    const rank = matchRank(template, query);
    if (rank >= 0) scored.push({ template, rank });
  }
  scored.sort(
    (a, b) =>
      a.rank - b.rank ||
      b.template.updatedAt - a.template.updatedAt ||
      compareSlug(a.template.name, b.template.name),
  );
  return scored.map((entry) => entry.template);
}

export function mergeLeadingSlashMatches<TCommand extends SlashCommandCandidate>(
  commands: readonly TCommand[],
  templates: readonly PromptTemplate[],
  rawQuery: string,
): SlashMatchItem<TCommand>[] {
  const query = rawQuery.trim().replace(/^\/+/, '').toLowerCase();
  if (!query) {
    return [
      ...commands.map((command) => ({ kind: 'command' as const, command })),
      ...sortByName(templates).map((template) => ({ kind: 'template' as const, template })),
    ];
  }
  const scoredCommands: { command: TCommand; rank: number; index: number }[] = [];
  for (let index = 0; index < commands.length; index += 1) {
    const command = commands[index]!;
    const rank = commandMatchRank(command, query);
    if (rank >= 0) scoredCommands.push({ command, rank, index });
  }
  scoredCommands.sort((a, b) => a.rank - b.rank || a.index - b.index);

  const scoredTemplates: { template: PromptTemplate; rank: number }[] = [];
  for (const template of templates) {
    const rank = matchRank(template, query);
    if (rank >= 0) scoredTemplates.push({ template, rank });
  }
  scoredTemplates.sort(
    (a, b) =>
      a.rank - b.rank ||
      b.template.updatedAt - a.template.updatedAt ||
      compareSlug(a.template.name, b.template.name),
  );

  const commandItems: SlashMatchItem<TCommand>[] = scoredCommands.map(({ command }) => ({
    kind: 'command',
    command,
  }));
  const templateItems: SlashMatchItem<TCommand>[] = scoredTemplates.map(({ template }) => ({
    kind: 'template',
    template,
  }));

  if (commandItems.length === 0) return templateItems;
  if (templateItems.length === 0) return commandItems;

  return scoredTemplates[0]!.rank < scoredCommands[0]!.rank
    ? [...templateItems, ...commandItems]
    : [...commandItems, ...templateItems];
}

export function resolveSlashCompletionItems<TCommand extends SlashCommandCandidate>(
  commands: readonly TCommand[],
  templates: readonly PromptTemplate[],
  rawQuery: string,
  leading: boolean,
): SlashMatchItem<TCommand>[] {
  if (!leading) {
    return matchPromptTemplates(templates, rawQuery).map((template) => ({
      kind: 'template' as const,
      template,
    }));
  }
  return mergeLeadingSlashMatches(commands, templates, rawQuery);
}

function defaultTemplateId(now: number, existing: readonly PromptTemplate[]): string {
  const used = new Set(existing.map((item) => item.id));
  for (let attempt = 0; attempt < 32; attempt += 1) {
    const candidate = `pt_${now.toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
    if (!used.has(candidate)) return candidate;
  }
  let suffix = existing.length + 1;
  while (used.has(`pt_${now.toString(36)}_${suffix}`)) suffix += 1;
  return `pt_${now.toString(36)}_${suffix}`;
}

export function upsertPromptTemplate(
  existing: readonly PromptTemplate[],
  input: PromptTemplateInput,
  options: {
    id?: string | null;
    now?: number;
    createId?: () => string;
    reservedTriggers?: ReadonlySet<string>;
  } = {},
): { templates: PromptTemplate[]; saved: PromptTemplate } {
  const editingId = options.id ?? null;
  const validation = validatePromptTemplateDraft(
    input,
    existing,
    editingId,
    options.reservedTriggers,
  );
  if (!validation.valid) {
    throw new Error(
      validation.nameIssue === 'duplicate'
        ? `Duplicate prompt template name: ${validation.name}`
        : validation.nameIssue === 'reserved'
          ? `Reserved command name: ${validation.name}`
          : validation.nameIssue === 'empty'
            ? 'Prompt template name is required.'
            : validation.nameIssue === 'invalid'
              ? `Invalid prompt template name: ${validation.name}`
              : 'Prompt template content is required.',
    );
  }
  const now = options.now ?? Date.now();
  const id = editingId ?? options.createId?.() ?? defaultTemplateId(now, existing);
  const pinAction = input.pinAction ?? undefined;
  const saved: PromptTemplate = {
    id,
    name: validation.name,
    title: (input.title ?? '').trim(),
    content: input.content,
    updatedAt: now,
    ...(pinAction ? { pinAction } : {}),
  };
  const rest = existing.filter((item) => item.id !== id);
  return {
    templates: sortByName([...rest, saved]),
    saved,
  };
}

export function deletePromptTemplate(
  existing: readonly PromptTemplate[],
  id: string,
): PromptTemplate[] {
  return existing.filter((item) => item.id !== id);
}

export function resolvePromptTemplatePinAction(
  template: Pick<PromptTemplate, 'pinAction'>,
  modifiers?: { readonly alt?: boolean; readonly shift?: boolean },
): PromptTemplatePinAction {
  const base: PromptTemplatePinAction =
    template.pinAction === 'insert' ? 'insert' : DEFAULT_PROMPT_TEMPLATE_PIN_ACTION;
  if (modifiers?.alt || modifiers?.shift) {
    return base === 'send' ? 'insert' : 'send';
  }
  return base;
}

export function pinnedPromptTemplates(templates: readonly PromptTemplate[]): PromptTemplate[] {
  return sortByName(templates.filter((template) => template.pinAction != null));
}

export function promptTemplatePillLabel(template: Pick<PromptTemplate, 'name' | 'title'>): string {
  const title = template.title.trim();
  return title || `/${template.name}`;
}

export function insertPromptTemplateDraft(draft: string, content: string): string {
  if (!content) return draft;
  if (!draft) return content;
  if (/\s$/.test(draft) || /^\s/.test(content)) return `${draft}${content}`;
  return `${draft}\n${content}`;
}

export function insertPromptTemplateEdit(
  text: string,
  selection: Selection,
  content: string,
): { start: number; end: number; text: string } {
  if (!validSelection(text, selection)) {
    throw new RangeError('Invalid UTF-16 completion range.');
  }
  if (!content) {
    return {
      start: selection.start,
      end: selection.end,
      text: '',
    };
  }
  const collapsed = selection.start === selection.end;
  const needsLeading =
    collapsed &&
    selection.start > 0 &&
    !/\s/.test(text[selection.start - 1] ?? '') &&
    !/^\s/.test(content);
  const needsTrailing =
    collapsed &&
    selection.end < text.length &&
    !/\s/.test(text[selection.end] ?? '') &&
    !/\s$/.test(content);
  return {
    start: selection.start,
    end: selection.end,
    text: `${needsLeading ? '\n' : ''}${content}${needsTrailing ? '\n' : ''}`,
  };
}

export type PinnedPromptPillTooltipHint =
  | 'send_or_insert'
  | 'insert_or_send'
  | 'insert_only'
  | 'alt_insert'
  | null;

export interface PinnedPromptPillState {
  readonly defaultAction: PromptTemplatePinAction;
  readonly disabled: boolean;
  readonly sendBlocked: boolean;
  readonly blockMessage: string | null;
  readonly actionHint: PinnedPromptPillTooltipHint;
}

export function pinnedPromptPillState(input: {
  readonly template: Pick<PromptTemplate, 'pinAction'>;
  readonly canSend: boolean;
  readonly canInsert: boolean;
  readonly sendBlockMessage: string | null;
}): PinnedPromptPillState {
  const defaultAction = resolvePromptTemplatePinAction(input.template);
  const disabled = !input.canInsert;
  if (disabled) {
    return {
      defaultAction,
      disabled: true,
      sendBlocked: false,
      blockMessage: input.sendBlockMessage,
      actionHint: null,
    };
  }
  if (!input.canSend) {
    return {
      defaultAction,
      disabled: false,
      sendBlocked: defaultAction === 'send',
      blockMessage: input.sendBlockMessage,
      actionHint: defaultAction === 'send' ? 'alt_insert' : 'insert_only',
    };
  }
  return {
    defaultAction,
    disabled: false,
    sendBlocked: false,
    blockMessage: null,
    actionHint: defaultAction === 'send' ? 'send_or_insert' : 'insert_or_send',
  };
}

export type PinnedPromptSendOutcome = 'sent' | 'blocked' | 'reported';

export type PinnedPromptDispatchResult =
  | { readonly kind: 'sent' }
  | { readonly kind: 'inserted' }
  | { readonly kind: 'blocked'; readonly action: PromptTemplatePinAction };

export function dispatchPinnedPromptTemplate(input: {
  readonly template: Pick<PromptTemplate, 'content' | 'pinAction'>;
  readonly modifiers?: { readonly alt?: boolean; readonly shift?: boolean };
  readonly canSend: boolean;
  readonly canInsert: boolean;
  readonly onSend: (text: string) => PinnedPromptSendOutcome | boolean | void;
  readonly onInsert: (text: string) => void;
  readonly onSendBlocked?: () => void;
}): PinnedPromptDispatchResult {
  const action = resolvePromptTemplatePinAction(input.template, input.modifiers);
  if (action === 'send') {
    if (!input.canSend) {
      input.onSendBlocked?.();
      return { kind: 'blocked', action };
    }
    const outcome = input.onSend(input.template.content);
    if (outcome === 'reported') {
      return { kind: 'blocked', action };
    }
    if (outcome === false || outcome === 'blocked') {
      input.onSendBlocked?.();
      return { kind: 'blocked', action };
    }
    return { kind: 'sent' };
  }
  if (!input.canInsert) {
    return { kind: 'blocked', action };
  }
  input.onInsert(input.template.content);
  return { kind: 'inserted' };
}

export function promptTemplateEdit(
  text: string,
  selection: Selection,
  token: { start: number; end: number } | null,
  content: string,
): { start: number; end: number; text: string } {
  if (!token) return insertPromptTemplateEdit(text, selection, content);
  if (!validSelection(text, selection) || !validSelection(text, token)) {
    throw new RangeError('Invalid UTF-16 completion range.');
  }
  return {
    start: token.start,
    end: token.end,
    text: content,
  };
}

export interface PendingTemplateInsert<TOwner = unknown, TEditor = unknown> {
  readonly owner: TOwner;
  readonly editor: TEditor;
  readonly beforeText: string;
  readonly beforeSelection: Selection;
  readonly afterText: string;
  readonly afterSelection: Selection;
}

const sameSelection = (left: Selection, right: Selection) =>
  left.start === right.start && left.end === right.end;

export function createPendingTemplateInsert<TOwner, TEditor>(input: {
  owner: TOwner;
  editor: TEditor;
  text: string;
  selection: Selection;
  token: { start: number; end: number } | null;
  content: string;
}): {
  edit: { start: number; end: number; text: string };
  pending: PendingTemplateInsert<TOwner, TEditor>;
} {
  const edit = promptTemplateEdit(input.text, input.selection, input.token, input.content);
  const afterText = input.text.slice(0, edit.start) + edit.text + input.text.slice(edit.end);
  const afterCaret = edit.start + edit.text.length;
  return {
    edit,
    pending: {
      owner: input.owner,
      editor: input.editor,
      beforeText: input.text,
      beforeSelection: { ...input.selection },
      afterText,
      afterSelection: { start: afterCaret, end: afterCaret },
    },
  };
}

export function matchPendingTemplateInsert<TOwner, TEditor>(
  pending: PendingTemplateInsert<TOwner, TEditor> | null,
  context: { owner: TOwner; editor: TEditor; text: string; selection: Selection },
): 'none' | 'transit' | 'settled' {
  if (!pending) return 'none';
  if (pending.owner !== context.owner || pending.editor !== context.editor) return 'none';
  if (
    context.text === pending.afterText &&
    sameSelection(context.selection, pending.afterSelection)
  ) {
    return 'settled';
  }
  const textMatches = context.text === pending.beforeText || context.text === pending.afterText;
  const selectionMatches =
    sameSelection(context.selection, pending.beforeSelection) ||
    sameSelection(context.selection, pending.afterSelection);
  return textMatches && selectionMatches ? 'transit' : 'none';
}

export function promptHistorySearch(entries: readonly string[]) {
  const key = (value: string) => value.normalize('NFC').toLowerCase();
  const prompts = [...new Set(entries.toReversed())].map((content, index) => ({
    index,
    content,
    title: promptTemplatePreview(content),
    key: key(content),
  }));
  return (query: string) => {
    const needle = key(query.trim());
    return needle ? prompts.filter((prompt) => prompt.key.includes(needle)) : prompts;
  };
}
