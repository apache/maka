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
import type { HistoryRow } from '../../state/chat';
import { projectInlines } from './bodyExport.ts';

export type CitationLink = { url: string; title: string; site: string };
export type InlineCitation = CitationLink & { afterByte: number };

function citationLink(target: string, label: string): CitationLink | undefined {
  const url = URL.parse(target);
  if (!url || (url.protocol !== 'https:' && url.protocol !== 'http:')) return;
  return { url: target, title: label || target, site: url.hostname.replace(/^www\./i, '') };
}

export function standaloneCitation(row: HistoryRow, document: TextViewDocument) {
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
  const block = document.blocks.length === 1 ? document.blocks[0] : undefined;
  const link =
    block?.type === 'paragraph' && block.content.length === 1 ? block.content[0] : undefined;
  if (link?.type === 'link') return citationLink(link.url, projectInlines(link.content, 'txt'));
}

export function inlineCitations(rows: readonly HistoryRow[]) {
  const parts = new Map<string, HistoryRow>();
  const markers = new Map<string, InlineCitation[]>();
  const hidden = new Set<string>();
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
  for (const row of rows) {
    const { modelPart, citation, citationAnchor } = row.first;
    if (!row.first.sourceCitation || !modelPart || !citationAnchor || citation?.kind !== 'url')
      continue;
    const target = parts.get(key(row, citationAnchor.part));
    const source = citationLink(citation.url, citation.title || citation.url);
    if (!target || !source) continue;
    const points = Array.from(target.text);
    let end: number;
    if (citationAnchor.kind === 'block_end') {
      if (
        target.first.offset !== 0 ||
        Buffer.byteLength(target.text, 'utf8') !== target.last.totalBytes
      )
        continue;
      end = points.length;
    } else {
      if (
        !Number.isInteger(citationAnchor.start) ||
        !Number.isInteger(citationAnchor.end) ||
        citationAnchor.start < 0 ||
        citationAnchor.end <= citationAnchor.start ||
        citationAnchor.end > points.length
      )
        continue;
      end = citationAnchor.end;
    }
    while (end && /\s/u.test(points[end - 1]!)) end--;
    if (!end) continue;
    const afterByte = Buffer.byteLength(points.slice(0, end).join(''), 'utf8');
    const entries = markers.get(target.key) ?? [];
    if (!entries.some((item) => item.afterByte === afterByte && item.url === citation.url)) {
      entries.push({ afterByte, ...source });
      markers.set(target.key, entries);
    }
    hidden.add(row.key);
  }
  return { markers, hidden };
}
