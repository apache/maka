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
  AgentAnnotationTarget,
  AgentSavedAnnotation,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import { historyRowKey, messageBytes, type Row } from './history.ts';
import { botSelectionId } from './messageExportSelectionCore.ts';
import type { SelectionLocation } from './messageSelection';

export type Annotation = {
  id: string;
  row: string;
  target: AgentAnnotationTarget;
  revision?: number;
  location: SelectionLocation;
  quote: QuoteRef;
};

export function annotationRow(target: AgentAnnotationTarget) {
  return target.kind === 'bot'
    ? botSelectionId(target.sequence)
    : historyRowKey(target.position, 'body');
}

export function restoreAnnotation({ id, revision, annotation }: AgentSavedAnnotation): Annotation {
  const { target, source, start, quote } = annotation;
  const segment = target.kind === 'history' && source.startsWith('m:') ? source : undefined;
  return {
    id,
    revision,
    target,
    row: annotationRow(target),
    location: { source: segment ? 'markdown' : source, segment, start: start ?? undefined },
    quote,
  };
}

export function annotationLayout<T extends { id: string; top: number; height: number }>(
  cards: readonly T[],
  viewport: number,
  editing?: string,
) {
  const gap = 8;
  const ordered = [...cards].sort((a, b) => a.top - b.top);
  const selected = ordered.findIndex((card) => card.id === editing);
  const firstVisible = ordered.findIndex((card) => card.top >= 0);
  const follow = selected >= 0 ? selected : firstVisible;
  const pivot =
    selected >= 0 || follow > 0
      ? follow
      : Math.max(
          0,
          ordered.findLastIndex((card) => card.top < viewport),
        );
  const tops = ordered.map(({ top, height }) => Math.max(0, Math.min(top, viewport - height)));
  for (let i = pivot - 1; i >= 0; i--) {
    tops[i] = Math.min(tops[i]!, tops[i + 1]! - gap - ordered[i]!.height);
  }
  const scrollTop = selected < 0 && firstVisible === 0 ? 0 : Math.max(0, -(tops[0] ?? 0));
  let bottom = 0;
  const items = ordered.map((card, i) => {
    const top = Math.max(i ? bottom + gap : 0, tops[i]! + scrollTop);
    const margin = top - bottom;
    bottom = top + card.height;
    return { card, margin };
  });
  return { items, scrollTop, minHeight: viewport + scrollTop };
}

function verifiedStart(text: string, { quote, location }: Annotation, source: string | undefined) {
  if (location.source !== source || location.start === undefined) return;
  const start = location.start + quote.text.length - quote.text.trimStart().length;
  if (text.startsWith(quote.text.trim(), start)) return start;
}

export function annotationRanges(
  text: string,
  notes: readonly Annotation[],
  source: string | undefined,
  complete = true,
) {
  const ranges = [];
  for (const annotation of notes) {
    const { quote } = annotation;
    const excerpt = quote.text.trim();
    if (!excerpt) continue;
    const first = text.indexOf(excerpt);
    if (first < 0) continue;
    const unique = text.indexOf(excerpt, first + 1) < 0;
    // NSH copy offsets count rendered UTF-16, not Markdown bytes, and can omit recycled blocks.
    const start = unique && complete ? first : verifiedStart(text, annotation, source);
    if (start === undefined) continue;
    ranges.push({ start, end: start + excerpt.length, annotation, unique });
  }
  return ranges.sort((a, b) => a.start - b.start || b.end - a.end);
}

export function markdownAnnotationRanges(
  parts: readonly { key: string; text: string; start: number }[],
  notes: readonly Annotation[],
  complete: boolean,
  perSegment = false,
) {
  const byKey = new Map(parts.map((part) => [part.key, [] as Annotation[]]));
  const first = parts[0];
  for (const note of notes) {
    const segment = perSegment ? note.location.source : note.location.segment;
    if (segment !== undefined) {
      byKey.get(segment)?.push(note);
      continue;
    }
    // Only the leading Markdown view shares the outer selection's UTF-16 origin.
    // Interactive blocks can contribute arbitrary text and layout-dependent breaks.
    if (first?.start === 0 && verifiedStart(first.text, note, 'markdown') !== undefined) {
      byKey.get(first.key)!.push(note);
      continue;
    }
    if (!complete) continue;
    const excerpt = note.quote.text.trim();
    const owner = parts.find((part) => part.text.includes(excerpt));
    if (owner && !parts.some((part) => part !== owner && part.text.includes(excerpt))) {
      byKey.get(owner.key)!.push(note);
    }
  }
  const result = new Map<string, ReturnType<typeof annotationRanges>>();
  for (const part of parts) {
    const source = perSegment ? part.key : part.start === 0 ? 'markdown' : undefined;
    result.set(part.key, annotationRanges(part.text, byKey.get(part.key)!, source, complete));
  }
  return result;
}

export function annotationSpans(
  row: Pick<Row, 'text' | 'fragments'>,
  notes: readonly Annotation[] | undefined,
  source: string,
  complete = true,
): readonly { offset: number; text: string; annotation?: Annotation }[] {
  const fragments = row.fragments ?? [{ offset: 0, text: row.text }];
  if (!notes?.length) return fragments;
  const runs = annotationRuns(row.text, notes, source, complete);
  const out = [];
  let cursor = 0;
  let index = 0;
  for (const fragment of fragments) {
    let offset = fragment.offset;
    const end = cursor + fragment.text.length;
    while (cursor < end) {
      const run = runs[index]!;
      const limit = Math.min(end, run.start + run.text.length);
      const text = row.text.slice(cursor, limit);
      out.push({ offset, text, annotation: run.annotation });
      offset += messageBytes(text);
      cursor = limit;
      if (cursor === run.start + run.text.length) index++;
    }
  }
  return out;
}

function annotationRuns(
  text: string,
  notes: readonly Annotation[],
  source: string,
  complete: boolean,
) {
  const runs: { start: number; text: string; annotation?: Annotation }[] = [];
  let cursor = 0;
  for (const { start, end, annotation } of annotationRanges(text, notes, source, complete)) {
    if (end <= cursor) continue;
    if (start > cursor) runs.push({ start: cursor, text: text.slice(cursor, start) });
    const from = Math.max(cursor, start);
    runs.push({ start: from, text: text.slice(from, end), annotation });
    cursor = end;
  }
  if (cursor < text.length) runs.push({ start: cursor, text: text.slice(cursor) });
  return runs;
}
