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

export type NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';

export type ExtractedNoteLinkSyntax = 'note_uri' | 'wikilink';

export interface ExtractedNoteLink {
  readonly syntax: ExtractedNoteLinkSyntax;
  readonly target: string;
}

export type NoteLinkMatchKind =
  | 'exact_id'
  | 'workspace_path'
  | 'title'
  | 'workspace_stem'
  | 'unique_leaf_id';

export interface NoteLinkDocNode {
  type?: string;
  text?: string;
  attrs?: Record<string, unknown>;
  marks?: readonly { type: string; attrs?: Record<string, unknown> }[];
  content?: readonly NoteLinkDocNode[];
}

export interface InlineNoteLinkSpan {
  readonly kind: 'wikilink' | 'note-uri';
  readonly syntax: ExtractedNoteLinkSyntax;
  readonly from: number;
  readonly to: number;
  readonly target: string;
  readonly label: string;
  readonly raw: string;
}

export interface ExternalLinkSpan {
  readonly from: number;
  readonly to: number;
  readonly href: string;
  readonly label: string;
}

export interface ScannedDocLinks {
  readonly noteLinks: readonly InlineNoteLinkSpan[];
  readonly externalLinks: readonly ExternalLinkSpan[];
}

export interface NoteLinkCandidate {
  readonly key: string;
  readonly scope: 'personal' | 'workspace';
  readonly title: string;
  readonly subtitle: string;
  readonly links?: readonly string[];
  readonly linkRefs?: readonly ExtractedNoteLink[];
  readonly personalId?: string;
  readonly workspaceLabel?: string;
}

export type NoteLinkResolution<T extends NoteLinkCandidate = NoteLinkCandidate> =
  | { readonly kind: 'resolved'; readonly item: T; readonly matchedBy: NoteLinkMatchKind }
  | {
      readonly kind: 'ambiguous';
      readonly normalizedTarget: string;
      readonly candidates: readonly T[];
      readonly matchedBy: NoteLinkMatchKind;
    }
  | { readonly kind: 'missing'; readonly normalizedTarget: string };

export interface BacklinkCurrentDoc {
  readonly scope: 'personal' | 'workspace';
  readonly personalId?: string | null;
  readonly title: string;
  readonly workspaceLabel?: string | null;
}

export interface CreateNotePlan {
  readonly title: string;
  readonly folder?: string;
  readonly explicitId?: string;
}

export type PersonalUriResolution<T extends NoteLinkCandidate = NoteLinkCandidate> =
  | { readonly kind: 'empty' }
  | { readonly kind: 'personal'; readonly id: string; readonly item: T }
  | { readonly kind: 'ambiguous'; readonly target: string; readonly candidates: readonly T[] }
  | { readonly kind: 'missing'; readonly target: string };

const utf8Decoder = new TextDecoder('utf-8', { fatal: true });
const utf8Encoder = new TextEncoder();

function hexNibble(code: number): number {
  if (code >= 48 && code <= 57) return code - 48;
  if (code >= 65 && code <= 70) return code - 55;
  if (code >= 97 && code <= 102) return code - 87;
  return -1;
}

export function percentDecodeFaultTolerant(input: string): string {
  if (!input.includes('%')) return input;
  const bytes: number[] = [];
  for (let i = 0; i < input.length; ) {
    if (input.charCodeAt(i) === 37 && i + 2 < input.length) {
      const hi = hexNibble(input.charCodeAt(i + 1));
      const lo = hexNibble(input.charCodeAt(i + 2));
      if (hi >= 0 && lo >= 0) {
        bytes.push((hi << 4) | lo);
        i += 3;
        continue;
      }
    }
    const cp = input.codePointAt(i)!;
    const ch = String.fromCodePoint(cp);
    for (const b of utf8Encoder.encode(ch)) {
      bytes.push(b);
    }
    i += ch.length;
  }
  try {
    return utf8Decoder.decode(new Uint8Array(bytes));
  } catch {
    return input;
  }
}

export function utf8ByteLength(input: string): number {
  return utf8Encoder.encode(input).length;
}

export function hasNoteUriScheme(raw: string): boolean {
  const trimmed = raw.trim();
  return trimmed.length >= 7 && trimmed.slice(0, 7).toLowerCase() === 'note://';
}

export function normalizeNoteUriTarget(raw: string): string | null {
  const trimmed = raw.trim();
  if (!hasNoteUriScheme(trimmed)) return null;
  const rest = trimmed.slice(7);
  const hashIdx = rest.indexOf('#');
  const queryIdx = rest.indexOf('?');
  let cut = rest.length;
  if (hashIdx >= 0 && hashIdx < cut) cut = hashIdx;
  if (queryIdx >= 0 && queryIdx < cut) cut = queryIdx;
  const withoutQuery = rest.slice(0, cut);
  const decoded = percentDecodeFaultTolerant(withoutQuery);
  const cleaned = decoded.trim().replace(/^\/+|\/+$/g, '');
  return cleaned.length > 0 ? cleaned : null;
}

function stripFrontmatterBody(markdown: string): string {
  const text = markdown.startsWith('\uFEFF') ? markdown.slice(1) : markdown;
  const lines = text.split(/\r?\n/);
  if (lines.length < 2 || lines[0] !== '---') return text;
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (line === '---' || line === '...') {
      return lines.slice(i + 1).join('\n');
    }
  }
  return text;
}

function openingFence(line: string): { ch: string; len: number } | null {
  let i = 0;
  while (i < line.length && i < 3 && line[i] === ' ') i++;
  const ch = line[i];
  if (ch !== '`' && ch !== '~') return null;
  const start = i;
  while (i < line.length && line[i] === ch) i++;
  const len = i - start;
  if (len < 3) return null;
  if (ch === '`' && line.slice(i).includes('`')) return null;
  return { ch, len };
}

function closesFence(line: string, marker: { ch: string; len: number }): boolean {
  let i = 0;
  while (i < line.length && i < 3 && line[i] === ' ') i++;
  const start = i;
  while (i < line.length && line[i] === marker.ch) i++;
  if (i - start < marker.len) return false;
  for (let j = i; j < line.length; j++) {
    if (line[j] !== ' ' && line[j] !== '\t') return false;
  }
  return true;
}

function advanceEscaped(line: string, backslashIdx: number): number {
  if (backslashIdx + 1 >= line.length) return line.length;
  const cp = line.codePointAt(backslashIdx + 1);
  return backslashIdx + 1 + (cp !== undefined && cp > 0xffff ? 2 : 1);
}

function findClosingBacktickRun(
  line: string,
  start: number,
  runLen: number,
  unclosedLens: Set<number>,
): number {
  if (unclosedLens.has(runLen)) return -1;
  let i = start;
  while (i < line.length) {
    if (line[i] === '`') {
      const runStart = i;
      while (i < line.length && line[i] === '`') i++;
      if (i - runStart === runLen) return i;
    } else {
      i++;
    }
  }
  unclosedLens.add(runLen);
  return -1;
}

function matchLineBrackets(line: string): Map<number, number> {
  const stack: number[] = [];
  const matches = new Map<number, number>();
  const unclosedBackticks = new Set<number>();
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === '\\') {
      i = advanceEscaped(line, i);
    } else if (ch === '`') {
      const runStart = i;
      while (i < line.length && line[i] === '`') i++;
      const after = findClosingBacktickRun(line, i, i - runStart, unclosedBackticks);
      if (after >= 0) i = after;
    } else if (ch === '[') {
      stack.push(i);
      i++;
    } else if (ch === ']') {
      const openIdx = stack.pop();
      if (openIdx !== undefined) matches.set(openIdx, i);
      i++;
    } else {
      i++;
    }
  }
  return matches;
}

function parseMarkdownLinkDestination(
  line: string,
  openParen: number,
): { dest: string; afterParen: number } | null {
  let i = openParen + 1;
  while (i < line.length && (line[i] === ' ' || line[i] === '\t')) i++;
  if (i >= line.length) return null;
  if (line[i] === '<') {
    const start = i + 1;
    i = start;
    while (i < line.length && line[i] !== '>' && line[i] !== '\n' && line[i] !== '\r') i++;
    if (i >= line.length || line[i] !== '>') return null;
    const dest = line.slice(start, i).trim();
    i++;
    while (i < line.length && line[i] !== ')') i++;
    if (i < line.length && line[i] === ')') return { dest, afterParen: i + 1 };
    return null;
  }
  const start = i;
  let depth = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === '(') {
      depth++;
      i++;
    } else if (ch === ')') {
      if (depth === 0) {
        return { dest: line.slice(start, i).trim(), afterParen: i + 1 };
      }
      depth--;
      i++;
    } else if (ch === ' ' || ch === '\t') {
      const dest = line.slice(start, i).trim();
      let end = i;
      while (end < line.length && line[end] !== ')') end++;
      if (end < line.length && line[end] === ')') return { dest, afterParen: end + 1 };
      return null;
    } else {
      i++;
    }
  }
  return null;
}

export function extractNoteLinks(markdown: string): ExtractedNoteLink[] {
  const body = stripFrontmatterBody(markdown);
  const out: ExtractedNoteLink[] = [];
  const seen = new Set<string>();
  let activeFence: { ch: string; len: number } | null = null;

  for (const line of body.split(/\r?\n/)) {
    if (activeFence) {
      if (closesFence(line, activeFence)) activeFence = null;
      continue;
    }
    const fence = openingFence(line);
    if (fence) {
      activeFence = fence;
      continue;
    }

    const hasNote = line.toLowerCase().includes('note://');
    const bracketMatches = hasNote ? matchLineBrackets(line) : null;
    const unclosedBackticks = new Set<number>();
    let noDoubleClose = false;
    let nextDoubleClose = -1;

    let i = 0;
    while (i < line.length) {
      const ch = line[i];
      if (ch === '\\') {
        i = advanceEscaped(line, i);
      } else if (ch === '`') {
        const runStart = i;
        while (i < line.length && line[i] === '`') i++;
        const after = findClosingBacktickRun(line, i, i - runStart, unclosedBackticks);
        if (after >= 0) i = after;
      } else if (ch === '[' && line[i + 1] === '[') {
        const contentStart = i + 2;
        if (!noDoubleClose) {
          if (nextDoubleClose < contentStart) {
            nextDoubleClose = line.indexOf(']]', contentStart);
            if (nextDoubleClose < 0) noDoubleClose = true;
          }
          if (nextDoubleClose >= contentStart) {
            const inner = line.slice(contentStart, nextDoubleClose);
            if (!inner.includes('[')) {
              const pipeIdx = inner.indexOf('|');
              const target = (pipeIdx >= 0 ? inner.slice(0, pipeIdx) : inner).trim();
              if (target.length > 0) {
                const dedupKey = `wikilink:${target.toLowerCase()}`;
                if (!seen.has(dedupKey)) {
                  seen.add(dedupKey);
                  out.push({ syntax: 'wikilink', target });
                }
              }
              i = nextDoubleClose + 2;
              continue;
            }
          }
        }
        i++;
      } else if (ch === '[' && hasNote && bracketMatches) {
        const isImage = i > 0 && line[i - 1] === '!';
        const closeIdx = isImage ? undefined : bracketMatches.get(i);
        if (closeIdx !== undefined && line[closeIdx + 1] === '(') {
          const parsed = parseMarkdownLinkDestination(line, closeIdx + 1);
          if (parsed && hasNoteUriScheme(parsed.dest)) {
            const target = normalizeNoteUriTarget(parsed.dest);
            if (target) {
              const dedupKey = `note_uri:${target.toLowerCase()}`;
              if (!seen.has(dedupKey)) {
                seen.add(dedupKey);
                out.push({ syntax: 'note_uri', target });
              }
            }
            i = parsed.afterParen;
            continue;
          }
        }
        i++;
      } else {
        i++;
      }
    }
  }

  return out;
}

export function dedupLinkTargets(links: readonly ExtractedNoteLink[]): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const link of links) {
    const key = link.target.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      out.push(link.target);
    }
  }
  return out;
}

export function extractAllNoteLinks(markdown: string): string[] {
  return dedupLinkTargets(extractNoteLinks(markdown));
}

function isExternalHref(href: string): boolean {
  const lower = href.trim().toLowerCase();
  return lower.startsWith('https://') || lower.startsWith('http://') || lower.startsWith('mailto:');
}

export function scanDocLinks(doc: NoteLinkDocNode | null | undefined): ScannedDocLinks {
  const noteLinks: InlineNoteLinkSpan[] = [];
  const externalLinks: ExternalLinkSpan[] = [];
  if (!doc) return { noteLinks, externalLinks };

  const walk = (node: NoteLinkDocNode, pos: number, inCodeBlock: boolean): number => {
    const type = node.type ?? '';
    if (type === 'codeBlock') {
      const children = node.content ?? [];
      let innerSize = 0;
      for (const child of children) {
        innerSize += walk(child, pos + 1 + innerSize, true);
      }
      return innerSize + 2;
    }

    if (typeof node.text === 'string') {
      const text = node.text;
      const marks = node.marks ?? [];
      const hasCodeMark = inCodeBlock || marks.some((m) => m.type === 'code');
      if (!hasCodeMark) {
        const linkMark = marks.find((m) => m.type === 'link' && typeof m.attrs?.href === 'string');
        const href = typeof linkMark?.attrs?.href === 'string' ? linkMark.attrs.href.trim() : '';
        if (href && hasNoteUriScheme(href)) {
          const target = normalizeNoteUriTarget(href);
          if (target) {
            noteLinks.push({
              kind: 'note-uri',
              syntax: 'note_uri',
              from: pos,
              to: pos + text.length,
              target,
              label: text.trim() || target,
              raw: href,
            });
          }
        } else if (href && isExternalHref(href)) {
          externalLinks.push({
            from: pos,
            to: pos + text.length,
            href,
            label: text.trim() || href,
          });
        } else {
          let noDoubleClose = false;
          let nextDoubleClose = -1;
          let i = 0;
          while (i < text.length) {
            if (text[i] === '\\') {
              i = advanceEscaped(text, i);
              continue;
            }
            if (text[i] === '[' && text[i + 1] === '[') {
              const contentStart = i + 2;
              if (!noDoubleClose) {
                if (nextDoubleClose < contentStart) {
                  nextDoubleClose = text.indexOf(']]', contentStart);
                  if (nextDoubleClose < 0) noDoubleClose = true;
                }
                if (nextDoubleClose >= contentStart) {
                  const inner = text.slice(contentStart, nextDoubleClose);
                  if (!inner.includes('[')) {
                    const pipeIdx = inner.indexOf('|');
                    const target = (pipeIdx >= 0 ? inner.slice(0, pipeIdx) : inner).trim();
                    const alias = pipeIdx >= 0 ? inner.slice(pipeIdx + 1).trim() : '';
                    if (target.length > 0) {
                      noteLinks.push({
                        kind: 'wikilink',
                        syntax: 'wikilink',
                        from: pos + i,
                        to: pos + nextDoubleClose + 2,
                        target,
                        label: alias || target,
                        raw: text.slice(i, nextDoubleClose + 2),
                      });
                    }
                    i = nextDoubleClose + 2;
                    continue;
                  }
                }
              }
            }
            i++;
          }
        }
      }
      return text.length;
    }

    const children = node.content ?? [];
    if (type === 'doc') {
      let offset = 0;
      for (const child of children) {
        offset += walk(child, pos + offset, inCodeBlock);
      }
      return offset;
    }

    if (children.length === 0) {
      return 1;
    }

    let innerOffset = 0;
    for (const child of children) {
      innerOffset += walk(child, pos + 1 + innerOffset, inCodeBlock);
    }
    return innerOffset + 2;
  };

  walk(doc, 0, false);
  return { noteLinks, externalLinks };
}

export function findInlineNoteLinksInDoc(doc: NoteLinkDocNode): InlineNoteLinkSpan[] {
  return [...scanDocLinks(doc).noteLinks];
}

export function findExternalLinkInSpans(
  spans: readonly ExternalLinkSpan[],
  pos: number,
): ExternalLinkSpan | null {
  for (const span of spans) {
    if (pos >= span.from && pos <= span.to) return span;
  }
  return null;
}

export function findInlineNoteLinkAtPos(
  spans: readonly InlineNoteLinkSpan[],
  pos: number,
): InlineNoteLinkSpan | null {
  for (const span of spans) {
    if (pos >= span.from && pos <= span.to) return span;
  }
  return null;
}

function workspaceStemOf(label: string): string {
  return (
    label
      .trim()
      .replace(/\.(md|markdown|mdx)$/i, '')
      .split('/')
      .at(-1)
      ?.toLowerCase() ?? ''
  );
}

export function resolveNoteLink<T extends NoteLinkCandidate>(
  rawTarget: string,
  items: readonly T[],
  syntax: NoteLinkSyntax = 'auto',
): NoteLinkResolution<T> {
  const isScheme = hasNoteUriScheme(rawTarget);
  const effectiveSyntax: ExtractedNoteLinkSyntax =
    syntax === 'auto' ? (isScheme ? 'note_uri' : 'wikilink') : syntax;

  const normalized = isScheme
    ? normalizeNoteUriTarget(rawTarget)
    : rawTarget.trim().replace(/^\/+|\/+$/g, '');
  if (!normalized) {
    return { kind: 'missing', normalizedTarget: '' };
  }

  const lower = normalized.toLowerCase();

  // 1. Exact personal note id (exact case first, then case-insensitive with ambiguity check)
  const exactCasePersonal = items.find(
    (item) => item.scope === 'personal' && item.personalId === normalized,
  );
  if (exactCasePersonal) {
    return { kind: 'resolved', item: exactCasePersonal, matchedBy: 'exact_id' };
  }

  const lowerPersonalIds = items.filter(
    (item) => item.scope === 'personal' && item.personalId?.toLowerCase() === lower,
  );
  if (lowerPersonalIds.length === 1) {
    return { kind: 'resolved', item: lowerPersonalIds[0]!, matchedBy: 'exact_id' };
  }
  if (lowerPersonalIds.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: lowerPersonalIds,
      matchedBy: 'exact_id',
    };
  }

  // Exact note:// URI references never fall back to symbolic titles or workspace files.
  if (effectiveSyntax === 'note_uri') {
    return { kind: 'missing', normalizedTarget: normalized };
  }

  // 2. Exact workspace relative path / label
  const workspacePathMatches = items.filter((item) => {
    if (item.scope !== 'workspace' || !item.workspaceLabel) return false;
    const label = item.workspaceLabel.trim().toLowerCase();
    const withoutExt = label.replace(/\.(md|markdown|mdx)$/i, '');
    return label === lower || withoutExt === lower;
  });
  if (workspacePathMatches.length === 1) {
    return { kind: 'resolved', item: workspacePathMatches[0]!, matchedBy: 'workspace_path' };
  }
  if (workspacePathMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: workspacePathMatches,
      matchedBy: 'workspace_path',
    };
  }

  // 3. Personal title (personal notes take deterministic precedence over workspace files)
  const personalTitleMatches = items.filter(
    (item) => item.scope === 'personal' && item.title.trim().toLowerCase() === lower,
  );
  if (personalTitleMatches.length === 1) {
    return { kind: 'resolved', item: personalTitleMatches[0]!, matchedBy: 'title' };
  }
  if (personalTitleMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: personalTitleMatches,
      matchedBy: 'title',
    };
  }

  // 4. Workspace title or file stem
  const workspaceTitleMatches = items.filter((item) => {
    if (item.scope !== 'workspace') return false;
    if (item.title.trim().toLowerCase() === lower) return true;
    if (!item.workspaceLabel) return false;
    const label = item.workspaceLabel.trim().toLowerCase();
    const stem = workspaceStemOf(label);
    return (
      stem === lower ||
      label.endsWith(`/${lower}.md`) ||
      label.replace(/\.(md|markdown|mdx)$/i, '').endsWith(`/${lower}`)
    );
  });
  if (workspaceTitleMatches.length === 1) {
    return { kind: 'resolved', item: workspaceTitleMatches[0]!, matchedBy: 'workspace_stem' };
  }
  if (workspaceTitleMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: workspaceTitleMatches,
      matchedBy: 'workspace_stem',
    };
  }

  // 5. Unique personal leaf id (only when target has no folder separator)
  if (!lower.includes('/')) {
    const leafMatches = items.filter((item) => {
      if (item.scope !== 'personal' || !item.personalId) return false;
      const leaf = item.personalId.split('/').at(-1)?.toLowerCase();
      return leaf === lower;
    });
    if (leafMatches.length === 1) {
      return { kind: 'resolved', item: leafMatches[0]!, matchedBy: 'unique_leaf_id' };
    }
    if (leafMatches.length > 1) {
      return {
        kind: 'ambiguous',
        normalizedTarget: normalized,
        candidates: leafMatches,
        matchedBy: 'unique_leaf_id',
      };
    }
  }

  return { kind: 'missing', normalizedTarget: normalized };
}

export function resolvePersonalUriTarget<T extends NoteLinkCandidate>(
  uri: string,
  items: readonly T[],
): PersonalUriResolution<T> {
  const target = normalizeNoteUriTarget(uri);
  if (!target) return { kind: 'empty' };
  const resolution = resolveNoteLink(uri, items, 'note_uri');
  if (resolution.kind === 'resolved' && resolution.item.personalId) {
    return { kind: 'personal', id: resolution.item.personalId, item: resolution.item };
  }
  if (resolution.kind === 'ambiguous') {
    return { kind: 'ambiguous', target, candidates: resolution.candidates };
  }
  return { kind: 'missing', target };
}

function isSameBacklinkDoc(item: NoteLinkCandidate, current: BacklinkCurrentDoc): boolean {
  if (current.scope === 'personal') {
    return (
      item.scope === 'personal' &&
      Boolean(current.personalId) &&
      item.personalId === current.personalId
    );
  }
  return (
    item.scope === 'workspace' &&
    Boolean(current.workspaceLabel) &&
    item.workspaceLabel === current.workspaceLabel
  );
}

export function computeCollectionBacklinks<T extends NoteLinkCandidate>(
  current: BacklinkCurrentDoc,
  items: readonly T[],
): T[] {
  if (
    current.scope === 'personal'
      ? !current.personalId && !current.title.trim()
      : !current.workspaceLabel && !current.title.trim()
  ) {
    return [];
  }

  const out: T[] = [];
  for (const item of items) {
    if (isSameBacklinkDoc(item, current)) continue;
    const matchesCurrent =
      item.linkRefs !== undefined
        ? item.linkRefs.some((ref) => {
            const resolution = resolveNoteLink(ref.target, items, ref.syntax);
            return resolution.kind === 'resolved' && isSameBacklinkDoc(resolution.item, current);
          })
        : (item.links ?? []).some((link) => {
            const resolution = resolveNoteLink(link, items, 'auto');
            return resolution.kind === 'resolved' && isSameBacklinkDoc(resolution.item, current);
          });
    if (matchesCurrent) out.push(item);
  }
  return out;
}

export function mergeHostAndLocalBacklinks<T extends NoteLinkCandidate>(
  hostBacklinkIds: readonly string[] | null,
  localBacklinks: readonly T[],
  items: readonly T[],
): T[] {
  if (hostBacklinkIds === null) {
    return [...localBacklinks];
  }
  const byPersonalId = new Map<string, T>();
  for (const item of items) {
    if (item.scope === 'personal' && item.personalId) {
      byPersonalId.set(item.personalId, item);
    }
  }
  const merged: T[] = [];
  const seenKeys = new Set<string>();
  for (const id of hostBacklinkIds) {
    const item = byPersonalId.get(id);
    if (item && !seenKeys.has(item.key)) {
      seenKeys.add(item.key);
      merged.push(item);
    }
  }
  for (const item of localBacklinks) {
    if (item.scope === 'workspace' && !seenKeys.has(item.key)) {
      seenKeys.add(item.key);
      merged.push(item);
    }
  }
  return merged;
}

export function buildWikiSuggestionInsertText(
  selected: { title: string; personalId?: string },
  allItems: readonly NoteLinkCandidate[],
): string {
  const title = selected.title.trim();
  if (!title) return '';
  if (selected.personalId) {
    const lower = title.toLowerCase();
    const sameTitleCount = allItems.filter(
      (item) => item.title.trim().toLowerCase() === lower,
    ).length;
    if (sameTitleCount > 1) {
      return `[[${selected.personalId}|${title}]]`;
    }
  }
  return `[[${title}]]`;
}

const VALID_NOTE_SEGMENT_RE = /^[^\\/:*?"<>|\x00-\x1f]+$/;

function isValidHostNoteId(id: string): boolean {
  if (!id || utf8ByteLength(id) > 512 || id.startsWith('/') || id.endsWith('/')) return false;
  const segments = id.split('/');
  if (segments.length === 0 || segments.length > 8) return false;
  if (segments.length > 1 && segments[0]!.toLowerCase() === 'assets') return false;
  for (const seg of segments) {
    const trimmed = seg.trim();
    if (
      !trimmed ||
      trimmed !== seg ||
      utf8ByteLength(trimmed) > 128 ||
      trimmed === '.' ||
      trimmed === '..' ||
      trimmed.startsWith('.') ||
      trimmed.endsWith('.') ||
      !VALID_NOTE_SEGMENT_RE.test(trimmed)
    ) {
      return false;
    }
  }
  return true;
}

export function planCreateNoteFromLinkTarget(
  rawTarget: string,
  preferredLabel?: string,
  kind: 'wikilink' | 'note-uri' = 'wikilink',
): CreateNotePlan | null {
  const normalizedUri = normalizeNoteUriTarget(rawTarget);
  const cleaned = (normalizedUri ?? rawTarget).trim().replace(/^\/+|\/+$/g, '');
  if (!cleaned) return null;

  const slash = cleaned.lastIndexOf('/');
  const leaf = slash >= 0 ? cleaned.slice(slash + 1).trim() : cleaned;
  const folderRaw = slash > 0 ? cleaned.slice(0, slash).trim() : '';
  const safeLabel = preferredLabel?.trim();
  const title = safeLabel || leaf || cleaned;

  if (kind === 'note-uri' && isValidHostNoteId(cleaned)) {
    return {
      title,
      ...(folderRaw ? { folder: folderRaw } : {}),
      explicitId: cleaned,
    };
  }

  if (folderRaw && isValidHostNoteId(cleaned)) {
    return {
      title: safeLabel || leaf || title,
      folder: folderRaw,
    };
  }

  return { title };
}

export function stableLinkChipKey(
  span: Pick<InlineNoteLinkSpan, 'kind' | 'target'>,
  occurrenceIndex: number,
  stateKey: string,
): string {
  return `link-chip-${span.kind}-${span.target.toLowerCase()}-${occurrenceIndex}-${stateKey}`;
}

export function noteLinkDecorationSignature(
  spans: readonly InlineNoteLinkSpan[],
  stateKeys: readonly string[],
): string {
  if (spans.length === 0) return '';
  return spans
    .map(
      (span, index) =>
        `${span.kind}:${span.from}-${span.to}:${span.target}:${stateKeys[index] ?? ''}`,
    )
    .join('|');
}
