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

import type {
  QuickAction,
  QuickFallback,
  QuickInlineScope,
  QuickPreview,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { afterKeyword } from '../../shared/quick-search.ts';

export type LibraryKind = 'snippet' | 'link';
export type LibraryItem = {
  id: string;
  kind: LibraryKind;
  name: string;
  value: string;
  alias?: string | undefined;
};
export type LibraryDraft = {
  searchEngine?: boolean;
  id: string | null;
  kind: LibraryKind;
  name: string;
  value: string;
  alias?: string | undefined;
};

export interface SearchEnginePreset {
  readonly name: string;
  readonly url: string;
  readonly alias: string;
  readonly keywords?: readonly string[] | undefined;
}

export const SEARCH_ENGINE_PRESETS: readonly SearchEnginePreset[] = [
  { name: 'Google', url: 'https://www.google.com/search?q={query}', alias: 'g' },
  { name: 'Bing', url: 'https://www.bing.com/search?q={query}', alias: 'bing' },
  {
    name: 'Baidu',
    url: 'https://www.baidu.com/s?wd={query}',
    alias: 'bd',
    keywords: ['百度'],
  },
  { name: 'GitHub', url: 'https://github.com/search?q={query}', alias: 'gh' },
  {
    name: 'YouTube',
    url: 'https://www.youtube.com/results?search_query={query}',
    alias: 'yt',
  },
  {
    name: 'Wikipedia',
    url: 'https://en.wikipedia.org/w/index.php?search={query}',
    alias: 'wiki',
  },
  { name: 'DuckDuckGo', url: 'https://duckduckgo.com/?q={query}', alias: 'ddg' },
];

const MAX_NAME = 160;
const MAX_ALIAS = 32;
const MAX_CONTENT = 100_000;
const MAX_URL = 4096;
const MAX_PREVIEW = 120;
const PLACEHOLDER = '{query}';
const LINK_SCOPE_PREFIX = 'link-search:';

export function normalizeLinkAlias(raw: string | undefined): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const cleaned = raw.trim().toLowerCase().replace(/\s+/g, '').slice(0, MAX_ALIAS);
  return cleaned || undefined;
}

/** The stored list, or an error: damaged data must not be overwritten as if it were empty. */
export function parseLibrary(stored: string | null): LibraryItem[] {
  if (stored === null) return [];
  const value: unknown = JSON.parse(stored);
  if (!Array.isArray(value)) throw new Error('The saved quick library is damaged.');
  return (value as Array<Record<string, unknown>>)
    .filter(
      (entry): entry is Record<string, unknown> & { kind: LibraryKind } =>
        entry?.kind === 'link' || entry?.kind === 'snippet',
    )
    .map((entry) => {
      const alias = normalizeLinkAlias(typeof entry.alias === 'string' ? entry.alias : undefined);
      return {
        id: entry.id as string,
        kind: entry.kind,
        name: entry.name as string,
        value: entry.value as string,
        ...(alias ? { alias } : {}),
      };
    });
}

export type DraftProblem =
  | { readonly key: 'Include {query} in the search URL' }
  | { readonly key: 'Enter a name' }
  | { readonly key: 'The name is too long' }
  | { readonly key: 'Enter some content' }
  | { readonly key: 'The content is too long' }
  | { readonly key: 'Enter a valid website address' }
  | { readonly key: 'Alias cannot contain spaces' }
  | { readonly key: 'The alias is too long' }
  | { readonly key: 'Used by {title}'; readonly values: { readonly title: string } };

function hasUnsafeUrlChar(text: string): boolean {
  if (/\s|\\/.test(text)) return true;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

export function websiteUrl(value: string): string | null {
  const text = value.trim();
  // Reject non-http(s) URI schemes (including colon-only schemes like javascript:/data:/mailto:)
  // while still accepting bare host:port inputs such as localhost:3000.
  if (
    /^[a-z][a-z\d+.-]*:/i.test(text) &&
    !/^https?:\/\//i.test(text) &&
    !/^[a-z\d.-]+:\d+(?:$|[/?#])/i.test(text)
  )
    return null;
  const address = /^https?:\/\//i.test(text) ? text : 'https://' + text;
  if (address.length > MAX_URL || hasUnsafeUrlChar(text) || !/^https?:\/\/[^/?#]/i.test(address))
    return null;
  try {
    const parsed = new URL(address);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    // Keep the template verbatim so {query} can be expanded at launch.
    return address;
  } catch {
    return null;
  }
}

export function draftProblem(
  draft: LibraryDraft,
  existing: readonly LibraryItem[] = [],
): DraftProblem | null {
  const name = draft.name.trim();
  if (name === '') return { key: 'Enter a name' };
  if (name.length > MAX_NAME) return { key: 'The name is too long' };
  if (draft.kind === 'link') {
    const url = draft.value.trim();
    if (draft.searchEngine && !url.includes(PLACEHOLDER))
      return { key: 'Include {query} in the search URL' };
    if (!websiteUrl(url)) return { key: 'Enter a valid website address' };
    if (url.includes(PLACEHOLDER)) {
      const rawAlias = (draft.alias ?? '').trim();
      if (rawAlias !== '') {
        if (/\s/.test(rawAlias)) return { key: 'Alias cannot contain spaces' };
        if (rawAlias.length > MAX_ALIAS) return { key: 'The alias is too long' };
        const normalized = rawAlias.toLowerCase();
        const duplicate = existing.find(
          (other) =>
            other.id !== draft.id &&
            isTemplate(other) &&
            normalizeLinkAlias(other.alias) === normalized,
        );
        if (duplicate) return { key: 'Used by {title}', values: { title: duplicate.name } };
      }
    }
    return null;
  }
  if (draft.value.trim() === '') return { key: 'Enter some content' };
  return draft.value.length > MAX_CONTENT ? { key: 'The content is too long' } : null;
}

export const compactLinkPreview = (url: string) =>
  url
    .replace(/^https?:\/\/(?:www\.)?/i, '')
    .replace(/\s+/g, ' ')
    .slice(0, MAX_PREVIEW);

export const isTemplate = (item: LibraryItem) =>
  item.kind === 'link' && item.value.includes(PLACEHOLDER);

export const expandLink = (url: string, text: string) =>
  url.replaceAll(PLACEHOLDER, encodeURIComponent(text));

export function expandSafeLink(url: string, text: string): string | null {
  if (text.length > MAX_URL) return null;
  const base = websiteUrl(url);
  if (base === null) return null;
  try {
    return websiteUrl(expandLink(base, text));
  } catch {
    return null;
  }
}

export function normalizeTemplateUrl(url: string): string | null {
  const safe = websiteUrl(url);
  if (safe === null) return null;
  const parsed = new URL(safe);
  const host = parsed.hostname.toLowerCase().replace(/^www\./, '');
  const port = parsed.port ? ':' + parsed.port : '';
  const pathname = parsed.pathname.replace(/\/+$/, '') || '/';
  return host + port + pathname + parsed.search + parsed.hash;
}

function presetForLink(url: string): SearchEnginePreset | undefined {
  const normalized = normalizeTemplateUrl(url);
  if (normalized === null) return undefined;
  return SEARCH_ENGINE_PRESETS.find((preset) => normalizeTemplateUrl(preset.url) === normalized);
}

export const linkScopeId = (itemId: string) => `${LINK_SCOPE_PREFIX}${itemId}`;

export function linkIdFromScopeId(scopeId: string | null): string | null {
  if (!scopeId || !scopeId.startsWith(LINK_SCOPE_PREFIX)) return null;
  const id = scopeId.slice(LINK_SCOPE_PREFIX.length);
  return id || null;
}

/**
 * Resolves trigger words for a `{query}` Quicklink scope.
 * When a user sets an explicit alias, it becomes the sole scope trigger so it cleanly
 * replaces preset defaults and single-word names. Otherwise preset defaults, single-word
 * names, and preset localized keywords (such as 百度) act as fallback triggers.
 */
export function linkScopeTriggers(item: LibraryItem): {
  alias: string | undefined;
  triggers: string[];
} {
  if (!isTemplate(item) || websiteUrl(item.value) === null) {
    return { alias: undefined, triggers: [] };
  }
  const explicitAlias = normalizeLinkAlias(item.alias);
  if (explicitAlias) {
    return { alias: explicitAlias, triggers: [explicitAlias] };
  }
  const preset = presetForLink(item.value);
  const triggers: string[] = [];
  const push = (word: string | undefined) => {
    if (!word) return;
    const normalized = word.trim().toLowerCase();
    if (!normalized || /\s/.test(normalized) || triggers.includes(normalized)) return;
    triggers.push(normalized);
  };
  push(preset?.alias);
  const trimmedName = item.name.trim();
  if (trimmedName && !/\s/.test(trimmedName)) {
    push(trimmedName);
  }
  if (preset?.keywords) {
    for (const keyword of preset.keywords) push(keyword);
  }
  return { alias: undefined, triggers };
}

/** Effective default trigger shown as the Alias placeholder when left blank, or undefined if none. */
export function draftDefaultTrigger(draft: LibraryDraft): string | undefined {
  if (draft.kind !== 'link') return undefined;
  return linkScopeTriggers({
    id: draft.id ?? '',
    kind: 'link',
    name: draft.name,
    value: draft.value,
  }).triggers[0];
}

/**
 * Direct `<keyword> <query>` triggers shared by home-screen template matching and fallbacks.
 * Explicit aliases replace the item's name; un-aliased links keep `item.name` so multi-word
 * search links still match by full name.
 */
export function linkDirectKeywords(item: LibraryItem): string[] {
  const { alias, triggers } = linkScopeTriggers(item);
  if (alias) return triggers;
  const name = item.name.trim();
  if (!name) return triggers;
  const lowerName = name.toLowerCase();
  return triggers.some((trigger) => trigger.toLowerCase() === lowerName)
    ? triggers
    : [name, ...triggers];
}

export function linkInlineScopes(items: readonly LibraryItem[]): QuickInlineScope[] {
  const scopes: QuickInlineScope[] = [];
  for (const item of items) {
    if (!isTemplate(item) || websiteUrl(item.value) === null) continue;
    const { alias, triggers } = linkScopeTriggers(item);
    scopes.push({
      id: linkScopeId(item.id),
      title: item.name,
      icon: 'link',
      ...(alias ? { alias } : { triggers }),
    });
  }
  return scopes;
}

export function scopedLinkQuery(item: LibraryItem, rawQuery: string): string {
  const { triggers } = linkScopeTriggers(item);
  if (triggers.length === 0) return rawQuery.trim();
  return (afterKeyword(rawQuery, triggers) ?? rawQuery).trim();
}

export function librarySearchTerms(item: LibraryItem): string[] {
  if (item.kind === 'link') {
    const { triggers } = linkScopeTriggers(item);
    return [...new Set([item.name, ...triggers, compactLinkPreview(item.value), item.value])];
  }
  return [item.name];
}

export function availableSearchPresets(items: readonly LibraryItem[]): SearchEnginePreset[] {
  const existing = new Set<string>();
  for (const item of items) {
    if (item.kind !== 'link') continue;
    const key = normalizeTemplateUrl(item.value);
    if (key !== null) existing.add(key);
  }
  return SEARCH_ENGINE_PRESETS.filter((preset) => {
    const key = normalizeTemplateUrl(preset.url);
    return key !== null && !existing.has(key);
  });
}

export function linkFallbacks(
  items: readonly LibraryItem[],
  query: string,
  onOpen: (url: string) => void,
  commandKeywords: readonly string[] = [],
): QuickFallback[] {
  const trimmed = query.trim();
  if (!trimmed) return [];
  const scoped = commandKeywords.length > 0 ? afterKeyword(trimmed, commandKeywords) : null;
  const directQuery = scoped ?? trimmed;
  const fallbacks: QuickFallback[] = [];
  for (const item of items) {
    if (!isTemplate(item)) continue;
    if (afterKeyword(directQuery, linkDirectKeywords(item))) continue;
    const expanded = expandSafeLink(item.value, trimmed);
    if (expanded === null) continue;
    fallbacks.push({
      id: item.id,
      title: item.name,
      icon: 'link',
      detail: compactLinkPreview(expanded),
      placement: 'row',
      run(nextQuery) {
        const text = nextQuery.trim();
        if (!text) return;
        const target = expandSafeLink(item.value, text);
        if (target !== null) onOpen(target);
      },
    });
  }
  return fallbacks;
}

export const SNIPPET_PLACEHOLDERS = [
  '{clipboard}',
  '{date}',
  '{time}',
  '{datetime}',
  '{iso_date}',
] as const;

export type SnippetPlaceholder = (typeof SNIPPET_PLACEHOLDERS)[number];

const SNIPPET_PLACEHOLDER_PATTERN = /\{(clipboard|date|time|datetime|iso_date)\}/g;
const SNIPPET_PLACEHOLDER_TEST = /\{(clipboard|date|time|datetime|iso_date)\}/;

export interface SnippetExpandOptions {
  readonly now?: Date | (() => Date) | undefined;
  readonly clipboard?:
    | string
    | (() => string | Promise<string | null | undefined> | null | undefined)
    | undefined;
}

export interface SnippetSyncExpandOptions {
  readonly now?: Date | (() => Date) | undefined;
  readonly clipboard?: string | undefined;
}

export const compactSnippetPreview = (value: string) =>
  value.replace(/\s+/g, ' ').slice(0, MAX_PREVIEW);

export function snippetPlaceholders(template: string): SnippetPlaceholder[] {
  const found: SnippetPlaceholder[] = [];
  for (const match of template.matchAll(SNIPPET_PLACEHOLDER_PATTERN)) {
    const token = match[0] as SnippetPlaceholder;
    if (!found.includes(token)) found.push(token);
  }
  return found;
}

export function hasSnippetPlaceholders(template: string): boolean {
  return SNIPPET_PLACEHOLDER_TEST.test(template);
}

function resolveClock(now?: Date | (() => Date)): Date {
  const candidate = typeof now === 'function' ? now() : now;
  return candidate instanceof Date && !Number.isNaN(candidate.getTime()) ? candidate : new Date();
}

function pad2(value: number): string {
  return String(value).padStart(2, '0');
}

function pad4(value: number): string {
  return String(value).padStart(4, '0');
}

function formatLocalDate(date: Date): string {
  return `${pad4(date.getFullYear())}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`;
}

function formatLocalTime(date: Date): string {
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

/**
 * Single-pass synchronous placeholder expansion for text snippets.
 * Replacement values are never re-scanned, and unrecognized `{...}` tokens are left intact.
 */
export function expandSnippetSync(template: string, options?: SnippetSyncExpandOptions): string {
  if (!hasSnippetPlaceholders(template)) return template;
  let resolvedNow: Date | null = null;
  const currentNow = () => {
    if (resolvedNow === null) resolvedNow = resolveClock(options?.now);
    return resolvedNow;
  };
  const clipboardText = options?.clipboard ?? '';
  return template.replace(SNIPPET_PLACEHOLDER_PATTERN, (match, name: string) => {
    switch (name) {
      case 'clipboard':
        return clipboardText;
      case 'date':
        return formatLocalDate(currentNow());
      case 'time':
        return formatLocalTime(currentNow());
      case 'datetime': {
        const now = currentNow();
        return `${formatLocalDate(now)} ${formatLocalTime(now)}`;
      }
      case 'iso_date':
        return currentNow().toISOString();
      default:
        return match;
    }
  });
}

/**
 * Single-pass asynchronous placeholder expansion for text snippets.
 * Reads the clipboard at most once when `{clipboard}` is present and degrades to `""` on failure.
 */
export async function expandSnippet(
  template: string,
  options?: SnippetExpandOptions,
): Promise<string> {
  const used = snippetPlaceholders(template);
  if (used.length === 0) return template;
  let clipboardText = '';
  if (used.includes('{clipboard}')) {
    if (typeof options?.clipboard === 'string') {
      clipboardText = options.clipboard;
    } else if (typeof options?.clipboard === 'function') {
      try {
        const value = await options.clipboard();
        clipboardText = typeof value === 'string' ? value : '';
      } catch {
        clipboardText = '';
      }
    }
  }
  return expandSnippetSync(template, { now: options?.now, clipboard: clipboardText });
}

export function snippetPreview(
  value: string,
  labels: { readonly preview: string; readonly placeholders: string },
  now?: Date | (() => Date),
): QuickPreview {
  const used = snippetPlaceholders(value);
  if (used.length === 0) return { text: value, fields: [] };
  const fields: { label: string; value: string }[] = [];
  if (!used.includes('{clipboard}')) {
    fields.push({
      label: labels.preview,
      value: compactSnippetPreview(expandSnippetSync(value, { now })),
    });
  }
  fields.push({
    label: labels.placeholders,
    value: used.join(', '),
  });
  return { text: value, fields };
}

export interface LibraryItemActionHandlers {
  readonly copyUrl?: ((url: string) => void) | undefined;
  readonly copyRaw?: ((value: string) => void) | undefined;
  readonly onEdit: (item: LibraryItem) => void;
  readonly onDelete: (item: LibraryItem) => void;
}

export interface LibraryItemActionLabels {
  readonly copyUrl: string;
  readonly copyRawTemplate: string;
  readonly edit: string;
  readonly remove: string;
  readonly confirmDelete: string;
}

export function libraryItemActions(
  item: LibraryItem,
  options: {
    readonly expandedUrl?: string | undefined;
    readonly labels: LibraryItemActionLabels;
    readonly handlers: LibraryItemActionHandlers;
  },
): QuickAction[] {
  const { expandedUrl, labels, handlers } = options;
  const actions: QuickAction[] = [];
  if (item.kind === 'snippet') {
    if (hasSnippetPlaceholders(item.value) && handlers.copyRaw) {
      actions.push({
        icon: 'copy',
        title: labels.copyRawTemplate,
        run: () => handlers.copyRaw!(item.value),
      });
    }
  } else if (handlers.copyUrl) {
    const targetUrl = expandedUrl ?? item.value;
    actions.push({
      icon: 'copy',
      title: labels.copyUrl,
      run: () => handlers.copyUrl!(targetUrl),
    });
  }
  actions.push(
    {
      icon: 'edit',
      startsGroup: true,
      title: labels.edit,
      run: () => handlers.onEdit(item),
    },
    {
      icon: 'trash',
      title: labels.remove,
      confirm: labels.confirmDelete,
      run: () => handlers.onDelete(item),
    },
  );
  return actions;
}

export interface PendingEditQueue {
  request(id: string, kind: LibraryKind): () => void;
  take(kind: LibraryKind): string | null;
}

/**
 * Non-reactive one-shot handoff from a launcher edit action to a newly mounted settings view.
 * Plain closure state ensures already-mounted settings views never react to or steal the request.
 */
export function createPendingEditQueue(): PendingEditQueue {
  let pending: { readonly id: string; readonly kind: LibraryKind; readonly token: number } | null =
    null;
  let nextToken = 0;
  return {
    request(id, kind) {
      const token = ++nextToken;
      pending = { id, kind, token };
      return () => {
        if (pending?.token === token) pending = null;
      };
    },
    take(kind) {
      if (pending === null || pending.kind !== kind) return null;
      const { id } = pending;
      pending = null;
      return id;
    },
  };
}

export function resolvePendingEditDraft(
  pendingId: string | null,
  kind: LibraryKind,
  items: readonly LibraryItem[] | null,
): { readonly draft: LibraryDraft | null; readonly resolved: boolean } {
  if (pendingId === null) return { draft: null, resolved: true };
  if (items === null) return { draft: null, resolved: false };
  const target = items.find((item) => item.id === pendingId && item.kind === kind);
  return {
    draft: target ? { ...target, alias: target.alias ?? '' } : null,
    resolved: true,
  };
}
