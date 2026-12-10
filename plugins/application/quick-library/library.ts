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

import type { QuickFallback } from '../../../packages/plugin-sdk/src/workbench-views.js';
import { afterKeyword } from '../../shared/quick-search.ts';

export type LibraryKind = 'snippet' | 'link';
export type LibraryItem = { id: string; kind: LibraryKind; name: string; value: string };
export type LibraryDraft = {
  searchEngine?: boolean;
  id: string | null;
  kind: LibraryKind;
  name: string;
  value: string;
};

export interface SearchEnginePreset {
  readonly name: string;
  readonly url: string;
}

export const SEARCH_ENGINE_PRESETS: readonly SearchEnginePreset[] = [
  { name: 'Google', url: 'https://www.google.com/search?q={query}' },
  { name: 'GitHub', url: 'https://github.com/search?q={query}' },
  { name: 'Wikipedia', url: 'https://en.wikipedia.org/w/index.php?search={query}' },
  { name: 'DuckDuckGo', url: 'https://duckduckgo.com/?q={query}' },
];

const MAX_NAME = 160;
const MAX_CONTENT = 100_000;
const MAX_URL = 4096;
const MAX_PREVIEW = 120;
const PLACEHOLDER = '{query}';

/** The stored list, or an error: damaged data must not be overwritten as if it were empty. */
export function parseLibrary(stored: string | null): LibraryItem[] {
  if (stored === null) return [];
  const value: unknown = JSON.parse(stored);
  if (!Array.isArray(value)) throw new Error('The saved quick library is damaged.');
  return (value as Array<{ kind?: unknown }>).filter(
    (entry): entry is LibraryItem => entry?.kind === 'link' || entry?.kind === 'snippet',
  );
}

export type DraftProblem =
  | 'Include {query} in the search URL'
  | 'Enter a name'
  | 'The name is too long'
  | 'Enter some content'
  | 'The content is too long'
  | 'Enter a valid website address';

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
  if (address.length > MAX_URL || /\s|\\/.test(text) || !/^https?:\/\/[^/?#]/i.test(address))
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

export function draftProblem(draft: LibraryDraft): DraftProblem | null {
  const name = draft.name.trim();
  if (name === '') return 'Enter a name';
  if (name.length > MAX_NAME) return 'The name is too long';
  if (draft.kind === 'link') {
    const url = draft.value.trim();
    if (draft.searchEngine && !url.includes(PLACEHOLDER))
      return 'Include {query} in the search URL';
    return websiteUrl(url) ? null : 'Enter a valid website address';
  }
  if (draft.value.trim() === '') return 'Enter some content';
  return draft.value.length > MAX_CONTENT ? 'The content is too long' : null;
}

export const compactLinkPreview = (url: string) =>
  url
    .replace(/^https?:\/\/(?:www\.)?/i, '')
    .replace(/\s+/g, ' ')
    .slice(0, MAX_PREVIEW);

export function librarySearchTerms(item: LibraryItem): string[] {
  if (item.kind === 'link') {
    return [item.name, compactLinkPreview(item.value), item.value];
  }
  return [item.name];
}

export const isTemplate = (item: LibraryItem) =>
  item.kind === 'link' && item.value.includes(PLACEHOLDER);

export const expandLink = (url: string, text: string) =>
  url.replaceAll(PLACEHOLDER, encodeURIComponent(text));

export function expandSafeLink(url: string, text: string): string | null {
  const base = websiteUrl(url);
  if (base === null) return null;
  return websiteUrl(expandLink(base, text));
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
    if (afterKeyword(directQuery, [item.name])) continue;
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
