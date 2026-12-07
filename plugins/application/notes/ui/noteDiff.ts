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

export interface SelectionBounds {
  readonly from: number;
  readonly to: number;
  readonly empty: boolean;
}

/**
 * ProseMirror's Selection.toJSON() serializes text selections as { type: "text", anchor, head }
 * (without from/to), node selections as { type: "node", anchor }, and all selections as { type: "all" }.
 */
export function readSelectionBounds(sel: unknown): SelectionBounds {
  if (!sel || typeof sel !== 'object') return { from: 0, to: 0, empty: true };
  const rec = sel as Record<string, unknown>;
  if (typeof rec.from === 'number' && typeof rec.to === 'number') {
    const from = Math.min(rec.from, rec.to);
    const to = Math.max(rec.from, rec.to);
    return { from, to, empty: from === to };
  }
  if (typeof rec.anchor === 'number' && typeof rec.head === 'number') {
    const from = Math.min(rec.anchor, rec.head);
    const to = Math.max(rec.anchor, rec.head);
    return { from, to, empty: from === to };
  }
  if (typeof rec.anchor === 'number') {
    return { from: rec.anchor, to: rec.anchor, empty: true };
  }
  return { from: 0, to: 0, empty: true };
}

export interface NoteLineRange {
  readonly startLine: number;
  readonly endLine: number;
}

export interface StructuredQuoteAnchor {
  readonly title: string;
  readonly uri?: string;
  readonly section?: string;
  readonly lineRange?: NoteLineRange | null;
  readonly revision?: string;
}

export interface NoteDiffHunk {
  readonly id: string;
  readonly beforeStart: number;
  readonly beforeLines: readonly string[];
  readonly afterStart: number;
  readonly afterLines: readonly string[];
  readonly beforeContext: readonly string[];
  readonly afterContext: readonly string[];
}

export function buildStructuredQuoteLabel(anchor: StructuredQuoteAnchor): string {
  const details: string[] = [];
  if (anchor.uri) details.push(anchor.uri);
  if (anchor.section) details.push(`§${anchor.section}`);
  if (anchor.lineRange) {
    const { startLine, endLine } = anchor.lineRange;
    details.push(startLine === endLine ? `L${startLine}` : `L${startLine}-L${endLine}`);
  }
  if (anchor.revision) {
    const shortRev = anchor.revision.length > 10 ? anchor.revision.slice(0, 10) : anchor.revision;
    details.push(`rev:${shortRev}`);
  }
  return details.length > 0 ? `${anchor.title} (${details.join(' · ')})` : anchor.title;
}

function findSectionLineBounds(
  lines: readonly string[],
  section: string,
): { readonly start: number; readonly end: number } | null {
  const wanted = section.trim().toLowerCase();
  if (!wanted) return null;
  let startIdx = 0;
  if (lines[0]?.trim() === '---') {
    for (let i = 1; i < lines.length; i++) {
      if (lines[i]!.trim() === '---') {
        startIdx = i + 1;
        break;
      }
    }
  }
  let inFence = false;
  let fenceChar = '';
  let fenceLen = 0;
  let matchedStart = -1;
  let matchedLevel = 0;
  let matchCount = 0;
  let matchedEnd = lines.length;

  for (let i = startIdx; i < lines.length; i++) {
    const line = lines[i]!;
    const leadingSpaces = line.length - line.replace(/^ +/, '').length;
    const indentedCode = leadingSpaces >= 4 || line.startsWith('\t');
    const trimmed = line.slice(leadingSpaces);
    if (!indentedCode) {
      const fence = /^(`{3,}|~{3,})/.exec(trimmed);
      if (fence) {
        const marker = fence[1]!;
        if (!inFence) {
          inFence = true;
          fenceChar = marker[0]!;
          fenceLen = marker.length;
          continue;
        }
        if (
          marker[0] === fenceChar &&
          marker.length >= fenceLen &&
          trimmed.slice(marker.length).trim() === ''
        ) {
          inFence = false;
          continue;
        }
      }
    }
    if (inFence || indentedCode) continue;
    const headingMatch = /^(#{1,6})[ \t]+(.+)$/.exec(trimmed);
    if (!headingMatch) continue;
    const level = headingMatch[1]!.length;
    let headingText = headingMatch[2]!.trim();
    const withoutClosing = headingText.replace(/#+$/, '');
    if (
      withoutClosing.length < headingText.length &&
      (withoutClosing.length === 0 || /[ \t]$/.test(withoutClosing))
    ) {
      headingText = withoutClosing.trimEnd();
    }
    if (matchedStart >= 0 && matchedEnd === lines.length && level <= matchedLevel) {
      matchedEnd = i;
    }
    if (headingText.toLowerCase() === wanted) {
      matchCount += 1;
      if (matchCount === 1) {
        matchedStart = i;
        matchedLevel = level;
      }
    }
  }
  if (matchCount !== 1 || matchedStart < 0) return null;
  return { start: matchedStart, end: matchedEnd };
}

export function locateSelectionLines(
  markdown: string,
  selectedText: string,
  section?: string,
): NoteLineRange | null {
  const trimmed = selectedText.trim();
  if (!trimmed || !markdown) return null;
  const normalizedDoc = markdown.replace(/\r\n/g, '\n');
  const normalizedSel = trimmed.replace(/\r\n/g, '\n');
  const docLines = normalizedDoc.split('\n');

  const bounds = section ? findSectionLineBounds(docLines, section) : null;
  const winStart = bounds ? bounds.start : 0;
  const winEnd = bounds ? bounds.end : docLines.length;
  const windowLines = docLines.slice(winStart, winEnd);
  const windowText = windowLines.join('\n');

  const firstDirect = windowText.indexOf(normalizedSel);
  if (firstDirect >= 0) {
    // Reject ambiguous duplicate matches instead of reporting a misleading line number.
    if (windowText.indexOf(normalizedSel, firstDirect + 1) >= 0) return null;
    const relStartLine = windowText.slice(0, firstDirect).split('\n').length;
    const lineSpan = normalizedSel.split('\n').length;
    const startLine = winStart + relStartLine;
    return { startLine, endLine: startLine + lineSpan - 1 };
  }

  const selLines = normalizedSel
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
  if (selLines.length === 0) return null;

  const first = selLines[0]!;
  const last = selLines[selLines.length - 1]!;
  const matchingStarts: number[] = [];
  for (let i = 0; i < windowLines.length; i++) {
    if (windowLines[i]!.includes(first)) matchingStarts.push(i);
  }
  if (matchingStarts.length !== 1) return null;
  const relStart = matchingStarts[0]!;
  const startLine = winStart + relStart + 1;
  if (selLines.length === 1) {
    return { startLine, endLine: startLine };
  }
  for (let i = relStart; i < windowLines.length; i++) {
    if (windowLines[i]!.includes(last)) {
      return { startLine, endLine: winStart + i + 1 };
    }
  }
  return { startLine, endLine: startLine };
}

type DiffOp =
  | {
      readonly kind: 'equal';
      readonly beforeIdx: number;
      readonly afterIdx: number;
      readonly line: string;
    }
  | { readonly kind: 'delete'; readonly beforeIdx: number; readonly line: string }
  | { readonly kind: 'insert'; readonly afterIdx: number; readonly line: string };

function findUniqueAnchors(
  before: readonly string[],
  bStart: number,
  bEnd: number,
  after: readonly string[],
  aStart: number,
  aEnd: number,
): readonly { readonly bIdx: number; readonly aIdx: number }[] {
  const bPos = new Map<string, number>();
  for (let i = bStart; i < bEnd; i++) {
    const line = before[i]!;
    bPos.set(line, bPos.has(line) ? -1 : i);
  }
  const aPos = new Map<string, number>();
  for (let j = aStart; j < aEnd; j++) {
    const line = after[j]!;
    aPos.set(line, aPos.has(line) ? -1 : j);
  }
  const pairs: { readonly bIdx: number; readonly aIdx: number }[] = [];
  for (let i = bStart; i < bEnd; i++) {
    const line = before[i]!;
    if (bPos.get(line) !== i) continue;
    const j = aPos.get(line);
    if (j !== undefined && j >= aStart) {
      pairs.push({ bIdx: i, aIdx: j });
    }
  }
  if (pairs.length === 0) return [];
  // Longest increasing subsequence on aIdx in O(k log k).
  const tails: number[] = [];
  const prev = new Int32Array(pairs.length).fill(-1);
  for (let i = 0; i < pairs.length; i++) {
    const val = pairs[i]!.aIdx;
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (pairs[tails[mid]!]!.aIdx < val) lo = mid + 1;
      else hi = mid;
    }
    if (lo > 0) prev[i] = tails[lo - 1]!;
    tails[lo] = i;
  }
  const lis: { readonly bIdx: number; readonly aIdx: number }[] = [];
  let cur = tails[tails.length - 1]!;
  while (cur >= 0) {
    lis.push(pairs[cur]!);
    cur = prev[cur]!;
  }
  lis.reverse();
  return lis;
}

function diffRange(
  before: readonly string[],
  bStart: number,
  bEnd: number,
  after: readonly string[],
  aStart: number,
  aEnd: number,
  ops: DiffOp[],
): void {
  let prefix = 0;
  while (
    bStart + prefix < bEnd &&
    aStart + prefix < aEnd &&
    before[bStart + prefix] === after[aStart + prefix]
  ) {
    ops.push({
      kind: 'equal',
      beforeIdx: bStart + prefix,
      afterIdx: aStart + prefix,
      line: before[bStart + prefix]!,
    });
    prefix++;
  }
  const bMidStart = bStart + prefix;
  const aMidStart = aStart + prefix;

  let suffix = 0;
  while (
    bEnd - 1 - suffix >= bMidStart &&
    aEnd - 1 - suffix >= aMidStart &&
    before[bEnd - 1 - suffix] === after[aEnd - 1 - suffix]
  ) {
    suffix++;
  }
  const bMidEnd = bEnd - suffix;
  const aMidEnd = aEnd - suffix;
  const midN = bMidEnd - bMidStart;
  const midM = aMidEnd - aMidStart;

  if (midN === 0) {
    for (let j = aMidStart; j < aMidEnd; j++) {
      ops.push({ kind: 'insert', afterIdx: j, line: after[j]! });
    }
  } else if (midM === 0) {
    for (let i = bMidStart; i < bMidEnd; i++) {
      ops.push({ kind: 'delete', beforeIdx: i, line: before[i]! });
    }
  } else if (midN * midM <= 250_000) {
    const dp = new Uint32Array((midN + 1) * (midM + 1));
    const width = midM + 1;
    for (let i = midN - 1; i >= 0; i--) {
      const bi = before[bMidStart + i]!;
      for (let j = midM - 1; j >= 0; j--) {
        if (bi === after[aMidStart + j]!) {
          dp[i * width + j] = dp[(i + 1) * width + (j + 1)]! + 1;
        } else {
          const down = dp[(i + 1) * width + j]!;
          const right = dp[i * width + (j + 1)]!;
          dp[i * width + j] = down >= right ? down : right;
        }
      }
    }
    let i = 0;
    let j = 0;
    while (i < midN && j < midM) {
      if (before[bMidStart + i] === after[aMidStart + j]) {
        ops.push({
          kind: 'equal',
          beforeIdx: bMidStart + i,
          afterIdx: aMidStart + j,
          line: before[bMidStart + i]!,
        });
        i++;
        j++;
      } else if (dp[(i + 1) * width + j]! >= dp[i * width + (j + 1)]!) {
        ops.push({ kind: 'delete', beforeIdx: bMidStart + i, line: before[bMidStart + i]! });
        i++;
      } else {
        ops.push({ kind: 'insert', afterIdx: aMidStart + j, line: after[aMidStart + j]! });
        j++;
      }
    }
    while (i < midN) {
      ops.push({ kind: 'delete', beforeIdx: bMidStart + i, line: before[bMidStart + i]! });
      i++;
    }
    while (j < midM) {
      ops.push({ kind: 'insert', afterIdx: aMidStart + j, line: after[aMidStart + j]! });
      j++;
    }
  } else {
    const anchors = findUniqueAnchors(before, bMidStart, bMidEnd, after, aMidStart, aMidEnd);
    if (anchors.length > 0) {
      let curB = bMidStart;
      let curA = aMidStart;
      for (const anchor of anchors) {
        diffRange(before, curB, anchor.bIdx, after, curA, anchor.aIdx, ops);
        ops.push({
          kind: 'equal',
          beforeIdx: anchor.bIdx,
          afterIdx: anchor.aIdx,
          line: before[anchor.bIdx]!,
        });
        curB = anchor.bIdx + 1;
        curA = anchor.aIdx + 1;
      }
      diffRange(before, curB, bMidEnd, after, curA, aMidEnd, ops);
    } else {
      for (let i = bMidStart; i < bMidEnd; i++) {
        ops.push({ kind: 'delete', beforeIdx: i, line: before[i]! });
      }
      for (let j = aMidStart; j < aMidEnd; j++) {
        ops.push({ kind: 'insert', afterIdx: j, line: after[j]! });
      }
    }
  }

  for (let k = 0; k < suffix; k++) {
    const bi = bMidEnd + k;
    const aj = aMidEnd + k;
    ops.push({ kind: 'equal', beforeIdx: bi, afterIdx: aj, line: before[bi]! });
  }
}

function diffLines(before: readonly string[], after: readonly string[]): DiffOp[] {
  const ops: DiffOp[] = [];
  diffRange(before, 0, before.length, after, 0, after.length, ops);
  return ops;
}

export function computeLineHunks(before: string, after: string): readonly NoteDiffHunk[] {
  const normBefore = before.replace(/\r\n/g, '\n');
  const normAfter = after.replace(/\r\n/g, '\n');
  if (normBefore === normAfter) return [];

  const beforeLines = normBefore.length === 0 ? [] : normBefore.split('\n');
  const afterLines = normAfter.length === 0 ? [] : normAfter.split('\n');
  const ops = diffLines(beforeLines, afterLines);

  const hunks: NoteDiffHunk[] = [];
  let i = 0;
  let bCursor = 0;
  let aCursor = 0;

  while (i < ops.length) {
    const op = ops[i]!;
    if (op.kind === 'equal') {
      bCursor = op.beforeIdx + 1;
      aCursor = op.afterIdx + 1;
      i++;
      continue;
    }
    const beforeStart = bCursor;
    const afterStart = aCursor;
    const deleted: string[] = [];
    const inserted: string[] = [];
    while (i < ops.length && ops[i]!.kind !== 'equal') {
      const cur = ops[i]!;
      if (cur.kind === 'delete') {
        deleted.push(cur.line);
        bCursor = cur.beforeIdx + 1;
      } else if (cur.kind === 'insert') {
        inserted.push(cur.line);
        aCursor = cur.afterIdx + 1;
      }
      i++;
    }
    const beforeContext = afterLines.slice(Math.max(0, afterStart - 2), afterStart);
    const afterContext = afterLines.slice(aCursor, Math.min(afterLines.length, aCursor + 2));
    hunks.push({
      id: `hunk-${hunks.length + 1}-${afterStart + 1}`,
      beforeStart: beforeStart + 1,
      beforeLines: deleted,
      afterStart: afterStart + 1,
      afterLines: inserted,
      beforeContext,
      afterContext,
    });
  }
  return hunks;
}

function sliceMatches(
  haystack: readonly string[],
  start: number,
  needle: readonly string[],
): boolean {
  if (start < 0 || start + needle.length > haystack.length) return false;
  for (let i = 0; i < needle.length; i++) {
    if (haystack[start + i] !== needle[i]) return false;
  }
  return true;
}

/**
 * Reverts a single hunk in `current` from `hunk.afterLines` back to `hunk.beforeLines`
 * without clobbering unrelated edits or other accepted hunks.
 */
function matchesHunkAt(lines: readonly string[], pos: number, hunk: NoteDiffHunk): boolean {
  if (!sliceMatches(lines, pos, hunk.afterLines)) return false;
  if (hunk.beforeContext.length > 0) {
    if (!sliceMatches(lines, pos - hunk.beforeContext.length, hunk.beforeContext)) return false;
  }
  if (hunk.afterContext.length > 0) {
    if (!sliceMatches(lines, pos + hunk.afterLines.length, hunk.afterContext)) return false;
  }
  return true;
}

export function revertHunkInMarkdown(current: string, hunk: NoteDiffHunk): string | null {
  const lines = current.replace(/\r\n/g, '\n').split('\n');
  const preferred = Math.max(0, hunk.afterStart - 1);
  if (!matchesHunkAt(lines, preferred, hunk)) return null;
  const next = [
    ...lines.slice(0, preferred),
    ...hunk.beforeLines,
    ...lines.slice(preferred + hunk.afterLines.length),
  ];
  return next.join('\n');
}

export function shiftHunksAfterRevert(
  hunks: readonly NoteDiffHunk[],
  reverted: NoteDiffHunk,
): readonly NoteDiffHunk[] {
  const delta = reverted.beforeLines.length - reverted.afterLines.length;
  return hunks
    .filter((item) => item.id !== reverted.id)
    .map((item) =>
      delta !== 0 && item.afterStart > reverted.afterStart
        ? { ...item, afterStart: Math.max(1, item.afterStart + delta) }
        : item,
    );
}

/**
 * Reverts a batch of hunks against the same snapshot so adjacent hunks do not invalidate
 * each other's context while being reverted together.
 */
export function revertHunksInMarkdown(
  current: string,
  hunks: readonly NoteDiffHunk[],
): { readonly markdown: string | null; readonly failedHunks: readonly NoteDiffHunk[] } {
  const lines = current.replace(/\r\n/g, '\n').split('\n');
  const matched: { readonly pos: number; readonly hunk: NoteDiffHunk }[] = [];
  const failed: NoteDiffHunk[] = [];
  for (const hunk of hunks) {
    const pos = Math.max(0, hunk.afterStart - 1);
    if (matchesHunkAt(lines, pos, hunk)) {
      matched.push({ pos, hunk });
    } else {
      failed.push(hunk);
    }
  }
  if (matched.length === 0) {
    return { markdown: null, failedHunks: hunks };
  }
  matched.sort((a, b) => b.pos - a.pos);
  const next = [...lines];
  let lastStart = Number.POSITIVE_INFINITY;
  for (const entry of matched) {
    const end = entry.pos + entry.hunk.afterLines.length;
    if (end > lastStart) {
      failed.push(entry.hunk);
      continue;
    }
    next.splice(entry.pos, entry.hunk.afterLines.length, ...entry.hunk.beforeLines);
    lastStart = entry.pos;
  }
  return { markdown: next.join('\n'), failedHunks: failed };
}
