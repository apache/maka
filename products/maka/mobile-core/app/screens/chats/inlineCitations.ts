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

import type { TextViewDocument } from 'nsh/base';
import { citationOffsets } from '../../../../workbench/app/citationOffsets.ts';
import type { HistoryRow } from '../../state/chat';
import { projectInlines } from './bodyExport.ts';

export type CitationLink = { url: string; title: string; site: string };
export type InlineCitation = CitationLink & { afterByte: number };

function citationLink(target: string, label: string): CitationLink | undefined {
  const url = URL.parse(target);
  if (!url || (url.protocol !== 'https:' && url.protocol !== 'http:')) return;
  return {
    url: target,
    title: label || target,
    site: url.hostname.replace(/^www\./i, '') || url.hostname,
  };
}

export function standaloneCitation(
  row: HistoryRow,
  document: TextViewDocument | (() => TextViewDocument),
) {
  if (
    !row.first.sourceCitation ||
    row.first.offset !== 0 ||
    Buffer.byteLength(row.text, 'utf8') !== row.last.totalBytes
  )
    return;
  const citation = row.first.citation;
  if (citation)
    return citation.kind === 'url'
      ? citationLink(citation.url, citation.title || citation.url)
      : undefined;
  const parsed = typeof document === 'function' ? document() : document;
  const block = parsed.blocks.length === 1 ? parsed.blocks[0] : undefined;
  const link =
    block?.type === 'paragraph' && block.content.length === 1 ? block.content[0] : undefined;
  if (link?.type === 'link') return citationLink(link.url, projectInlines(link.content, 'txt'));
}

export function inlineCitations(rows: readonly HistoryRow[]) {
  const parts = new Map<string, HistoryRow>();
  const markers = new Map<string, InlineCitation[]>();
  const key = (row: HistoryRow, ordinal: number) => {
    const part = row.first.modelPart!;
    return JSON.stringify([row.first.runId, part.stepId, part.attemptId, ordinal]);
  };
  for (const row of rows) {
    const part = row.first.modelPart;
    if (
      part &&
      !row.first.sourceCitation &&
      row.first.offset === 0 &&
      row.first.origin?.kind !== 'session_completion'
    )
      parts.set(key(row, part.ordinal), row);
  }
  const grouped = new Map<
    string,
    {
      target: HistoryRow;
      citations: {
        source: CitationLink & { key: string };
        anchor: NonNullable<HistoryRow['first']['citationAnchor']>;
      }[];
    }
  >();
  for (const row of rows) {
    const { modelPart, citation, citationAnchor } = row.first;
    if (!row.first.sourceCitation || !modelPart || !citationAnchor || citation?.kind !== 'url')
      continue;
    const target = parts.get(key(row, citationAnchor.part));
    const source = citationLink(citation.url, citation.title || citation.url);
    if (
      !target ||
      !source ||
      (citationAnchor.kind === 'block_end' && target.last.totalBytes === undefined)
    )
      continue;
    const group = grouped.get(target.key) ?? { target, citations: [] };
    group.citations.push({ source: { ...source, key: row.key }, anchor: citationAnchor });
    grouped.set(target.key, group);
  }
  const sources = new Map<string, Map<string, string[]>>();
  for (const { target, citations } of grouped.values()) {
    const dedup = new Map<string, InlineCitation>();
    const sourceRows = new Map<string, string[]>();
    for (const { byte, source } of citationOffsets(
      target.text,
      citations,
      target.last.totalBytes,
    )) {
      const id = JSON.stringify([byte, source.url]);
      if (!dedup.has(id))
        dedup.set(id, { afterByte: byte, url: source.url, title: source.title, site: source.site });
      const rows = sourceRows.get(id) ?? [];
      rows.push(source.key);
      sourceRows.set(id, rows);
    }
    if (dedup.size) {
      markers.set(target.key, [...dedup.values()]);
      sources.set(target.key, sourceRows);
    }
  }
  return { markers, sources };
}

export function citationsInDocument(
  entries: readonly InlineCitation[],
  sources: ReadonlyMap<string, readonly string[]>,
  document: TextViewDocument,
) {
  const mounted = new Set<string>();
  const visit = (value: unknown) => {
    if (!value || typeof value !== 'object') return;
    if (Array.isArray(value)) {
      for (const item of value) visit(item);
      return;
    }
    const node = value as Record<string, unknown>;
    if (node.type === 'custom' && typeof node.name === 'string') mounted.add(node.name);
    for (const [key, child] of Object.entries(node)) {
      if (node.type === 'details' && key === 'children') continue;
      visit(child);
    }
  };
  visit(document.blocks);
  const hidden = new Set<string>();
  const markers = entries.filter((entry, index) => {
    if (!mounted.has(`source-${index}`)) return false;
    const id = JSON.stringify([entry.afterByte, entry.url]);
    for (const key of sources.get(id)!) hidden.add(key);
    return true;
  });
  return { markers, hidden };
}

export function mountedCitations(
  rows: readonly HistoryRow[],
  parse: (text: string, extensions: { name: string; afterByte: number }[]) => TextViewDocument,
) {
  const result = inlineCitations(rows);
  const hidden = new Set<string>();
  const markers = new Map<string, InlineCitation[]>();
  for (const row of rows) {
    const entries = result.markers.get(row.key);
    if (!entries) continue;
    const extensions = entries.map((entry, index) => ({
      name: `source-${index}`,
      afterByte: entry.afterByte,
    }));
    const document = parse(row.text, extensions);
    const { markers: accepted, hidden: mounted } = citationsInDocument(
      entries,
      result.sources.get(row.key)!,
      document,
    );
    for (const key of mounted) hidden.add(key);
    if (accepted.length) markers.set(row.key, accepted);
  }
  return { markers, hidden };
}

export function citationRowKind(
  row: HistoryRow,
  hidden: ReadonlySet<string>,
  parse: () => TextViewDocument,
) {
  if (hidden.has(row.key)) return 'hidden' as const;
  return standaloneCitation(row, parse) ? ('source' as const) : ('other' as const);
}

export function groupCitationItems<T extends { key: string }>(
  items: readonly T[],
  classify: (item: T) => 'source' | 'hidden' | 'other',
) {
  const groups: { key: string; source: boolean; items: T[] }[] = [];
  for (const item of items) {
    const kind = classify(item);
    if (kind === 'hidden') continue;
    const last = groups.at(-1);
    if (kind === 'source' && last?.source) last.items.push(item);
    else
      groups.push({
        key: JSON.stringify([kind, item.key]),
        source: kind === 'source',
        items: [item],
      });
  }
  return groups;
}
