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
  QuickFallback,
  QuickIcon,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';

export interface FallbackSource<Tool = unknown> {
  readonly toolPath: string;
  readonly tool: Tool;
  readonly fallbacks?: ((query: string) => readonly QuickFallback[]) | undefined;
}

export interface ResolvedFallback<Tool = unknown> {
  readonly key: string;
  readonly tool: Tool;
  readonly fallback: QuickFallback;
}

export interface CollectedFallbacks<Tool = unknown> {
  readonly bar: readonly ResolvedFallback<Tool>[];
  readonly row: readonly ResolvedFallback<Tool>[];
  readonly modEnter: ResolvedFallback<Tool> | undefined;
}

export const EMPTY_FALLBACKS: CollectedFallbacks<never> = {
  bar: [],
  row: [],
  modEnter: undefined,
};

export interface LauncherSectionGroup<Row> {
  readonly key: string;
  readonly title: string | null;
  readonly rows: readonly Row[];
}

export interface LauncherSection<Row> {
  readonly key: string;
  readonly title: string | null;
  readonly rows: readonly Row[];
  readonly start: number;
}

export function fallbackKey(toolPath: string, fallbackId: string): string {
  return `${toolPath}/fallback/${fallbackId}`;
}

export function formatFallbackQuery(query: string): string {
  return query.replace(/\s+/gu, ' ').trim();
}

export function normalizeFallbackDetail(detail: string | undefined): string | undefined {
  if (detail === undefined) return undefined;
  const normalized = detail.replace(/\s+/gu, ' ').trim();
  return normalized.length > 0 ? normalized : undefined;
}

export function resolveFallbackIcon(
  fallback: QuickFallback,
  defaultIcon: () => QuickIcon | 'maka',
): QuickIcon | 'maka' {
  return fallback.icon ?? defaultIcon();
}

export function collectFallbacks<Tool>(
  sources: readonly FallbackSource<Tool>[],
  query: string,
  scoped: boolean,
): CollectedFallbacks<Tool> {
  const text = query.trim();
  if (scoped || !text) return EMPTY_FALLBACKS;
  const seen = new Set<string>();
  const bar: ResolvedFallback<Tool>[] = [];
  const row: ResolvedFallback<Tool>[] = [];
  let modEnter: ResolvedFallback<Tool> | undefined;

  for (const source of sources) {
    const provided = source.fallbacks?.(text);
    if (!provided || provided.length === 0) continue;
    for (const fallback of provided) {
      const key = fallbackKey(source.toolPath, fallback.id);
      if (seen.has(key)) continue;
      seen.add(key);
      const entry: ResolvedFallback<Tool> = {
        key,
        tool: source.tool,
        fallback,
      };
      if ((fallback.placement ?? 'bar') === 'row') row.push(entry);
      else bar.push(entry);
      if (modEnter === undefined && fallback.shortcut === 'mod+enter') {
        modEnter = entry;
      }
    }
  }

  return { bar, row, modEnter };
}

export function packLauncherSections<Row>(
  groups: readonly LauncherSectionGroup<Row>[],
): LauncherSection<Row>[] {
  let start = 0;
  const sections: LauncherSection<Row>[] = [];
  for (const group of groups) {
    if (group.rows.length === 0) continue;
    sections.push({
      key: group.key,
      title: group.title,
      rows: group.rows,
      start,
    });
    start += group.rows.length;
  }
  return sections;
}

export function buildSearchSections<Row>(options: {
  results: readonly Row[];
  fallbacks: readonly Row[];
  fallbackTitle: string;
}): LauncherSection<Row>[] {
  return packLauncherSections([
    { key: 'results', title: null, rows: options.results },
    { key: 'fallbacks', title: options.fallbackTitle, rows: options.fallbacks },
  ]);
}
