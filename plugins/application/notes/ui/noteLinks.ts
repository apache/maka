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

export interface NoteLinkIndex<T extends NoteLinkCandidate = NoteLinkCandidate> {
  readonly byPersonalIdExact: ReadonlyMap<string, T>;
  readonly byPersonalIdLower: ReadonlyMap<string, readonly T[]>;
  readonly byPersonalTitleLower: ReadonlyMap<string, readonly T[]>;
  readonly byPersonalLeafLower: ReadonlyMap<string, readonly T[]>;
  readonly byWorkspacePathLower: ReadonlyMap<string, readonly T[]>;
  readonly byWorkspaceStemLower: ReadonlyMap<string, readonly T[]>;
}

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

export function normalizeWikilinkTarget(raw: string): string | null {
  const pipeIdx = raw.indexOf('|');
  const beforePipe = pipeIdx >= 0 ? raw.slice(0, pipeIdx) : raw;
  const hashIdx = beforePipe.indexOf('#');
  const beforeAnchor = hashIdx >= 0 ? beforePipe.slice(0, hashIdx) : beforePipe;
  const cleaned = beforeAnchor.trim().replace(/^\/+|\/+$/g, '');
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

function stripBlockquotePrefix(line: string): { depth: number; inner: string } {
  let rest = line;
  let depth = 0;
  for (;;) {
    let i = 0;
    while (i < rest.length && i < 3 && rest[i] === ' ') i++;
    if (i < rest.length && rest[i] === '>') {
      depth++;
      i++;
      if (i < rest.length && (rest[i] === ' ' || rest[i] === '\t')) i++;
      rest = rest.slice(i);
    } else {
      break;
    }
  }
  return { depth, inner: rest };
}

function isBlankLine(line: string): boolean {
  for (let i = 0; i < line.length; i++) {
    if (line[i] !== ' ' && line[i] !== '\t') return false;
  }
  return true;
}

function isIndentedCodeLine(line: string): boolean {
  if (line[0] === '\t') return true;
  let spaces = 0;
  for (let i = 0; i < line.length; i++) {
    if (line[i] === ' ') {
      spaces++;
      if (spaces >= 4) return true;
    } else if (line[i] === '\t') {
      return true;
    } else {
      break;
    }
  }
  return false;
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

function advanceEscaped(text: string, backslashIdx: number): number {
  if (backslashIdx + 1 >= text.length) return text.length;
  const cp = text.codePointAt(backslashIdx + 1);
  return backslashIdx + 1 + (cp !== undefined && cp > 0xffff ? 2 : 1);
}

function findClosingBacktickRun(
  text: string,
  start: number,
  runLen: number,
  unclosedLens: Set<number>,
): number {
  if (unclosedLens.has(runLen)) return -1;
  let i = start;
  while (i < text.length) {
    if (text[i] === '`') {
      const runStart = i;
      while (i < text.length && text[i] === '`') i++;
      if (i - runStart === runLen) return i;
    } else {
      i++;
    }
  }
  unclosedLens.add(runLen);
  return -1;
}

function matchBrackets(text: string): Map<number, number> {
  const stack: number[] = [];
  const matches = new Map<number, number>();
  const unclosedBackticks = new Set<number>();
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '\\') {
      i = advanceEscaped(text, i);
    } else if (ch === '`') {
      const runStart = i;
      while (i < text.length && text[i] === '`') i++;
      const after = findClosingBacktickRun(text, i, i - runStart, unclosedBackticks);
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
  text: string,
  openParen: number,
): { dest: string; afterParen: number } | null {
  let i = openParen + 1;
  while (i < text.length && (text[i] === ' ' || text[i] === '\t')) i++;
  if (i >= text.length) return null;
  if (text[i] === '<') {
    const start = i + 1;
    i = start;
    while (i < text.length && text[i] !== '>' && text[i] !== '\n' && text[i] !== '\r') i++;
    if (i >= text.length || text[i] !== '>') return null;
    const dest = text.slice(start, i).trim();
    i++;
    while (i < text.length && text[i] !== ')' && text[i] !== '\n' && text[i] !== '\r') i++;
    if (i < text.length && text[i] === ')') return { dest, afterParen: i + 1 };
    return null;
  }
  const start = i;
  let depth = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '\n' || ch === '\r') return null;
    if (ch === '(') {
      depth++;
      i++;
    } else if (ch === ')') {
      if (depth === 0) {
        return { dest: text.slice(start, i).trim(), afterParen: i + 1 };
      }
      depth--;
      i++;
    } else if (ch === ' ' || ch === '\t') {
      const dest = text.slice(start, i).trim();
      let end = i;
      while (end < text.length && text[end] !== ')' && text[end] !== '\n' && text[end] !== '\r')
        end++;
      if (end < text.length && text[end] === ')') return { dest, afterParen: end + 1 };
      return null;
    } else {
      i++;
    }
  }
  return null;
}

function scanParagraphLinks(text: string, seen: Set<string>, out: ExtractedNoteLink[]): void {
  if (!text) return;
  const hasNote = text.toLowerCase().includes('note://');
  const bracketMatches = hasNote ? matchBrackets(text) : null;
  const unclosedBackticks = new Set<number>();
  let noDoubleClose = false;
  let nextDoubleClose = -1;

  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '\\') {
      i = advanceEscaped(text, i);
    } else if (ch === '`') {
      const runStart = i;
      while (i < text.length && text[i] === '`') i++;
      const after = findClosingBacktickRun(text, i, i - runStart, unclosedBackticks);
      if (after >= 0) i = after;
    } else if (ch === '[' && text[i + 1] === '[') {
      const contentStart = i + 2;
      if (!noDoubleClose) {
        if (nextDoubleClose < contentStart) {
          nextDoubleClose = text.indexOf(']]', contentStart);
          if (nextDoubleClose < 0) noDoubleClose = true;
        }
        if (nextDoubleClose >= contentStart) {
          const inner = text.slice(contentStart, nextDoubleClose);
          if (!inner.includes('[') && !inner.includes('\n') && !inner.includes('\r')) {
            const target = normalizeWikilinkTarget(inner);
            if (target) {
              const dedupKey = 'wikilink:' + target.toLowerCase();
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
      const isImage = i > 0 && text[i - 1] === '!';
      const closeIdx = isImage ? undefined : bracketMatches.get(i);
      if (closeIdx !== undefined && text[closeIdx + 1] === '(') {
        const parsed = parseMarkdownLinkDestination(text, closeIdx + 1);
        if (parsed && hasNoteUriScheme(parsed.dest)) {
          const target = normalizeNoteUriTarget(parsed.dest);
          if (target) {
            const dedupKey = 'note_uri:' + target.toLowerCase();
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

export function extractNoteLinks(markdown: string): ExtractedNoteLink[] {
  const body = stripFrontmatterBody(markdown);
  const out: ExtractedNoteLink[] = [];
  const seen = new Set<string>();
  let activeFence: { depth: number; ch: string; len: number } | null = null;
  let inIndentedCode = false;
  let prevBlank = true;
  let paragraphLines: string[] = [];
  let paragraphQuoteDepth: number | null = null;

  const flushParagraph = () => {
    if (paragraphLines.length > 0) {
      scanParagraphLinks(paragraphLines.join('\n'), seen, out);
      paragraphLines = [];
    }
    paragraphQuoteDepth = null;
  };

  for (const line of body.split(/\r?\n/)) {
    const { depth: quoteDepth, inner } = stripBlockquotePrefix(line);

    if (activeFence) {
      if (quoteDepth < activeFence.depth) {
        activeFence = null;
      } else {
        if (quoteDepth === activeFence.depth && closesFence(inner, activeFence)) {
          activeFence = null;
        }
        prevBlank = false;
        continue;
      }
    }

    if (isBlankLine(inner)) {
      flushParagraph();
      prevBlank = true;
      continue;
    }

    const fence = openingFence(inner);
    if (fence) {
      flushParagraph();
      activeFence = { depth: quoteDepth, ch: fence.ch, len: fence.len };
      inIndentedCode = false;
      prevBlank = false;
      continue;
    }

    if (inIndentedCode) {
      if (isIndentedCodeLine(inner)) {
        prevBlank = false;
        continue;
      }
      inIndentedCode = false;
    } else if (prevBlank && isIndentedCodeLine(inner)) {
      flushParagraph();
      inIndentedCode = true;
      prevBlank = false;
      continue;
    }

    if (paragraphQuoteDepth !== null && paragraphQuoteDepth !== quoteDepth) {
      flushParagraph();
    }
    paragraphLines.push(inner);
    paragraphQuoteDepth = quoteDepth;
    prevBlank = false;
  }

  flushParagraph();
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

function isAtomicLeafNodeType(type: string): boolean {
  return (
    type === 'hardBreak' || type === 'horizontalRule' || type === 'image' || type.startsWith('maka')
  );
}

export function scanDocLinks(doc: NoteLinkDocNode | null | undefined): ScannedDocLinks {
  const noteLinks: InlineNoteLinkSpan[] = [];
  const externalLinks: ExternalLinkSpan[] = [];
  if (!doc) return { noteLinks, externalLinks };

  const pushNoteUriSpan = (span: InlineNoteLinkSpan) => {
    const prev = noteLinks[noteLinks.length - 1];
    if (prev && prev.kind === 'note-uri' && prev.to === span.from && prev.raw === span.raw) {
      noteLinks[noteLinks.length - 1] = {
        ...prev,
        to: span.to,
        label: (prev.label + span.label).trim() || prev.target,
      };
      return;
    }
    noteLinks.push(span);
  };

  const pushExternalSpan = (span: ExternalLinkSpan) => {
    const prev = externalLinks[externalLinks.length - 1];
    if (prev && prev.to === span.from && prev.href === span.href) {
      externalLinks[externalLinks.length - 1] = {
        ...prev,
        to: span.to,
        label: (prev.label + span.label).trim() || prev.href,
      };
      return;
    }
    externalLinks.push(span);
  };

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

    if (type === 'text' || typeof node.text === 'string') {
      const text = typeof node.text === 'string' ? node.text : '';
      const marks = node.marks ?? [];
      const hasCodeMark = inCodeBlock || marks.some((m) => m.type === 'code');
      if (!hasCodeMark && text.length > 0) {
        const linkMark = marks.find((m) => m.type === 'link' && typeof m.attrs?.href === 'string');
        const href = typeof linkMark?.attrs?.href === 'string' ? linkMark.attrs.href.trim() : '';
        if (href && hasNoteUriScheme(href)) {
          const target = normalizeNoteUriTarget(href);
          if (target) {
            pushNoteUriSpan({
              kind: 'note-uri',
              syntax: 'note_uri',
              from: pos,
              to: pos + text.length,
              target,
              label: text,
              raw: href,
            });
          }
        } else if (href && isExternalHref(href)) {
          pushExternalSpan({
            from: pos,
            to: pos + text.length,
            href,
            label: text,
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
                    const target = normalizeWikilinkTarget(inner);
                    const alias = pipeIdx >= 0 ? inner.slice(pipeIdx + 1).trim() : '';
                    if (target) {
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

    if (isAtomicLeafNodeType(type)) {
      return 1;
    }

    const children = node.content ?? [];
    if (type === 'doc') {
      let offset = 0;
      for (const child of children) {
        offset += walk(child, pos + offset, inCodeBlock);
      }
      return offset;
    }

    let innerOffset = 0;
    for (const child of children) {
      innerOffset += walk(child, pos + 1 + innerOffset, inCodeBlock);
    }
    return innerOffset + 2;
  };

  walk(doc, 0, false);

  // Normalize trimmed labels after adjacent text-node merging.
  const normalizedNoteLinks = noteLinks.map((span) =>
    span.kind === 'note-uri' ? { ...span, label: span.label.trim() || span.target } : span,
  );
  const normalizedExternalLinks = externalLinks.map((span) => ({
    ...span,
    label: span.label.trim() || span.href,
  }));
  return { noteLinks: normalizedNoteLinks, externalLinks: normalizedExternalLinks };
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

function pushIndexBucket<T>(map: Map<string, T[]>, key: string, item: T): void {
  if (!key) return;
  let list = map.get(key);
  if (!list) {
    list = [item];
    map.set(key, list);
  } else if (!list.includes(item)) {
    list.push(item);
  }
}

export function createNoteLinkIndex<T extends NoteLinkCandidate>(
  items: readonly T[],
): NoteLinkIndex<T> {
  const byPersonalIdExact = new Map<string, T>();
  const byPersonalIdLower = new Map<string, T[]>();
  const byPersonalTitleLower = new Map<string, T[]>();
  const byPersonalLeafLower = new Map<string, T[]>();
  const byWorkspacePathLower = new Map<string, T[]>();
  const byWorkspaceStemLower = new Map<string, T[]>();

  for (const item of items) {
    if (item.scope === 'personal') {
      if (item.personalId) {
        byPersonalIdExact.set(item.personalId, item);
        pushIndexBucket(byPersonalIdLower, item.personalId.toLowerCase(), item);
        const leaf = item.personalId.split('/').at(-1)?.toLowerCase() ?? '';
        if (leaf) pushIndexBucket(byPersonalLeafLower, leaf, item);
      }
      const titleLower = item.title.trim().toLowerCase();
      if (titleLower) pushIndexBucket(byPersonalTitleLower, titleLower, item);
    } else {
      const titleLower = item.title.trim().toLowerCase();
      if (titleLower) pushIndexBucket(byWorkspaceStemLower, titleLower, item);
      if (item.workspaceLabel) {
        const labelLower = item.workspaceLabel.trim().toLowerCase();
        const withoutExt = labelLower.replace(/\.(md|markdown|mdx)$/i, '');
        pushIndexBucket(byWorkspacePathLower, labelLower, item);
        pushIndexBucket(byWorkspacePathLower, withoutExt, item);
        const stem = workspaceStemOf(labelLower);
        if (stem) pushIndexBucket(byWorkspaceStemLower, stem, item);
      }
    }
  }

  return {
    byPersonalIdExact,
    byPersonalIdLower,
    byPersonalTitleLower,
    byPersonalLeafLower,
    byWorkspacePathLower,
    byWorkspaceStemLower,
  };
}

export function resolveNoteLinkWithIndex<T extends NoteLinkCandidate>(
  index: NoteLinkIndex<T>,
  rawTarget: string,
  syntax: NoteLinkSyntax = 'auto',
): NoteLinkResolution<T> {
  const isScheme = hasNoteUriScheme(rawTarget);
  const effectiveSyntax: ExtractedNoteLinkSyntax =
    syntax === 'auto' ? (isScheme ? 'note_uri' : 'wikilink') : syntax;

  const normalized = isScheme
    ? normalizeNoteUriTarget(rawTarget)
    : effectiveSyntax === 'note_uri'
      ? rawTarget.trim() || null
      : normalizeWikilinkTarget(rawTarget);
  if (!normalized) {
    return { kind: 'missing', normalizedTarget: '' };
  }

  const lower = normalized.toLowerCase();

  // 1. Exact personal ID (exact case first, then case-insensitive with ambiguity check)
  const exactPersonal = index.byPersonalIdExact.get(normalized);
  if (exactPersonal) {
    return { kind: 'resolved', item: exactPersonal, matchedBy: 'exact_id' };
  }

  const lowerPersonalIds = index.byPersonalIdLower.get(lower);
  if (lowerPersonalIds && lowerPersonalIds.length === 1) {
    return { kind: 'resolved', item: lowerPersonalIds[0]!, matchedBy: 'exact_id' };
  }
  if (lowerPersonalIds && lowerPersonalIds.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: lowerPersonalIds,
      matchedBy: 'exact_id',
    };
  }

  // Exact note:// URIs never fall back to symbolic titles or workspace files.
  if (effectiveSyntax === 'note_uri') {
    return { kind: 'missing', normalizedTarget: normalized };
  }

  // 2. Personal title (aligned 1:1 with Host LinkIndex priority)
  const personalTitleMatches = index.byPersonalTitleLower.get(lower);
  if (personalTitleMatches && personalTitleMatches.length === 1) {
    return { kind: 'resolved', item: personalTitleMatches[0]!, matchedBy: 'title' };
  }
  if (personalTitleMatches && personalTitleMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: personalTitleMatches,
      matchedBy: 'title',
    };
  }

  // 3. Unique personal leaf ID (only when target has no folder separator)
  if (!lower.includes('/')) {
    const leafMatches = index.byPersonalLeafLower.get(lower);
    if (leafMatches && leafMatches.length === 1) {
      return { kind: 'resolved', item: leafMatches[0]!, matchedBy: 'unique_leaf_id' };
    }
    if (leafMatches && leafMatches.length > 1) {
      return {
        kind: 'ambiguous',
        normalizedTarget: normalized,
        candidates: leafMatches,
        matchedBy: 'unique_leaf_id',
      };
    }
  }

  // 4. Workspace relative path / label (checked after personal notes for single-source parity)
  const workspacePathMatches = index.byWorkspacePathLower.get(lower);
  if (workspacePathMatches && workspacePathMatches.length === 1) {
    return { kind: 'resolved', item: workspacePathMatches[0]!, matchedBy: 'workspace_path' };
  }
  if (workspacePathMatches && workspacePathMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: workspacePathMatches,
      matchedBy: 'workspace_path',
    };
  }

  // 5. Workspace title or file stem
  const workspaceStemMatches = index.byWorkspaceStemLower.get(lower);
  if (workspaceStemMatches && workspaceStemMatches.length === 1) {
    return { kind: 'resolved', item: workspaceStemMatches[0]!, matchedBy: 'workspace_stem' };
  }
  if (workspaceStemMatches && workspaceStemMatches.length > 1) {
    return {
      kind: 'ambiguous',
      normalizedTarget: normalized,
      candidates: workspaceStemMatches,
      matchedBy: 'workspace_stem',
    };
  }

  return { kind: 'missing', normalizedTarget: normalized };
}

export function resolveNoteLink<T extends NoteLinkCandidate>(
  rawTarget: string,
  items: readonly T[],
  syntax: NoteLinkSyntax = 'auto',
): NoteLinkResolution<T> {
  return resolveNoteLinkWithIndex(createNoteLinkIndex(items), rawTarget, syntax);
}

export function resolvePersonalUriTarget<T extends NoteLinkCandidate>(
  uri: string,
  items: readonly T[],
  index?: NoteLinkIndex<T>,
): PersonalUriResolution<T> {
  const target = normalizeNoteUriTarget(uri);
  if (!target) return { kind: 'empty' };
  const resolution = resolveNoteLinkWithIndex(index ?? createNoteLinkIndex(items), uri, 'note_uri');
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
  options?: { readonly scopeFilter?: 'all' | 'workspace'; readonly index?: NoteLinkIndex<T> },
): T[] {
  if (
    current.scope === 'personal'
      ? !current.personalId && !current.title.trim()
      : !current.workspaceLabel && !current.title.trim()
  ) {
    return [];
  }

  const index = options?.index ?? createNoteLinkIndex(items);
  const scopeFilter = options?.scopeFilter ?? 'all';
  const out: T[] = [];
  for (const item of items) {
    if (scopeFilter === 'workspace' && item.scope !== 'workspace') continue;
    if (isSameBacklinkDoc(item, current)) continue;
    const matchesCurrent =
      item.linkRefs !== undefined
        ? item.linkRefs.some((ref) => {
            const resolution = resolveNoteLinkWithIndex(index, ref.target, ref.syntax);
            return resolution.kind === 'resolved' && isSameBacklinkDoc(resolution.item, current);
          })
        : (item.links ?? []).some((link) => {
            const resolution = resolveNoteLinkWithIndex(index, link, 'auto');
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
  index?: NoteLinkIndex<T>,
): T[] {
  if (hostBacklinkIds === null) {
    return [...localBacklinks];
  }
  const byPersonalId = index?.byPersonalIdExact ?? createNoteLinkIndex(items).byPersonalIdExact;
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
  selected: {
    readonly key?: string;
    readonly scope?: 'personal' | 'workspace';
    readonly title: string;
    readonly personalId?: string;
    readonly workspaceLabel?: string;
  },
  allItems: readonly NoteLinkCandidate[],
  existingIndex?: NoteLinkIndex<NoteLinkCandidate>,
): string {
  const title = selected.title.trim();
  if (!title) return '';

  const matchesSelected = (item: NoteLinkCandidate): boolean => {
    if (selected.key) return item.key === selected.key;
    if (selected.personalId) {
      return item.scope === 'personal' && item.personalId === selected.personalId;
    }
    if (selected.workspaceLabel) {
      return item.scope === 'workspace' && item.workspaceLabel === selected.workspaceLabel;
    }
    return item.title.trim().toLowerCase() === title.toLowerCase();
  };

  const index = existingIndex ?? createNoteLinkIndex(allItems);
  const bare = resolveNoteLinkWithIndex(index, title, 'wikilink');
  if (bare.kind === 'resolved' && matchesSelected(bare.item)) {
    return '[[' + title + ']]';
  }

  if (selected.personalId) {
    return selected.personalId.toLowerCase() === title.toLowerCase()
      ? '[[' + selected.personalId + ']]'
      : '[[' + selected.personalId + '|' + title + ']]';
  }

  if (selected.workspaceLabel) {
    const wsTarget = selected.workspaceLabel.trim();
    if (wsTarget) {
      return wsTarget.toLowerCase() === title.toLowerCase()
        ? '[[' + wsTarget + ']]'
        : '[[' + wsTarget + '|' + title + ']]';
    }
  }

  return '[[' + title + ']]';
}

const VALID_NOTE_SEGMENT_RE = /^[^\\/:*?"<>|\x00-\x1f]+$/;

export function isValidHostNoteId(id: string): boolean {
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
  if (kind === 'note-uri' || hasNoteUriScheme(rawTarget)) {
    const cleaned = hasNoteUriScheme(rawTarget)
      ? normalizeNoteUriTarget(rawTarget)
      : rawTarget.trim().replace(/^\/+|\/+$/g, '');
    if (!cleaned || !isValidHostNoteId(cleaned)) return null;
    const slash = cleaned.lastIndexOf('/');
    const leaf = slash >= 0 ? cleaned.slice(slash + 1).trim() : cleaned;
    const folderRaw = slash > 0 ? cleaned.slice(0, slash).trim() : '';
    const safeLabel = preferredLabel?.trim();
    return {
      title: safeLabel || leaf || cleaned,
      ...(folderRaw ? { folder: folderRaw } : {}),
      explicitId: cleaned,
    };
  }

  const cleaned = normalizeWikilinkTarget(rawTarget);
  if (!cleaned) return null;

  if (isValidHostNoteId(cleaned)) {
    const slash = cleaned.lastIndexOf('/');
    const leaf = slash >= 0 ? cleaned.slice(slash + 1).trim() : cleaned;
    const folderRaw = slash > 0 ? cleaned.slice(0, slash).trim() : '';
    const safeLabel = preferredLabel?.trim();
    return {
      title: safeLabel || leaf || cleaned,
      ...(folderRaw ? { folder: folderRaw } : {}),
      explicitId: cleaned,
    };
  }

  // Targets containing path separators that fail Host ID validation cannot resolve after creation.
  if (cleaned.includes('/')) return null;

  // Non-ID symbolic titles (e.g. punctuation like "What? Why!") must keep title === target
  // so returning to the source note resolves cleanly by title.
  return { title: cleaned };
}

export function stableLinkChipKey(
  span: Pick<InlineNoteLinkSpan, 'kind' | 'target'>,
  occurrenceIndex: number,
  stateKey: string,
): string {
  return (
    'link-chip-' +
    span.kind +
    '-' +
    span.target.toLowerCase() +
    '-' +
    occurrenceIndex +
    '-' +
    stateKey
  );
}

export function noteLinkDecorationSignature(
  spans: readonly InlineNoteLinkSpan[],
  stateKeys: readonly string[],
): string {
  if (spans.length === 0) return '';
  return spans
    .map(
      (span, index) =>
        span.kind +
        ':' +
        span.from +
        '-' +
        span.to +
        ':' +
        span.target +
        ':' +
        (stateKeys[index] ?? ''),
    )
    .join('|');
}
