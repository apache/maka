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

/**
 * Lossless Markdown <-> ProseMirror JSON codec for Maka Notes live blocks,
 * YAML frontmatter (inline and multi-line lists), [[WikiLinks]], outline
 * extraction with document positions, and block diff highlights.
 */

import { fencedLineTracker } from '../../../shared/markdownFence.ts';
import {
  dedupLinkTargets,
  extractAllNoteLinks,
  extractNoteLinks,
  type ExtractedNoteLink,
} from './noteLinks.ts';
import {
  extractFrontmatterStatus,
  joinFrontmatter,
  parseFrontmatterMeta,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
  type NoteFrontmatterMeta,
  type NoteStatus,
  type SplitFrontmatterResult,
} from '../../../shared/noteFrontmatter.ts';

export {
  extractFrontmatterStatus,
  joinFrontmatter,
  parseFrontmatterMeta,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
  type NoteFrontmatterMeta,
  type NoteStatus,
  type SplitFrontmatterResult,
};

export interface VideoMarker {
  time: number;
  label: string;
}

export interface VideoBlockData {
  src: string;
  title?: string;
  poster?: string;
  markers: VideoMarker[];
}

export interface CalloutBlockData {
  tone: 'info' | 'warning' | 'success';
  text: string;
}

export interface CodeRefBlockData {
  path: string;
  startLine?: number;
  endLine?: number;
  label?: string;
}

export interface CanvasStroke {
  color: string;
  width?: number;
  points: [number, number][];
}

export interface CanvasBlockData {
  title?: string;
  strokes: CanvasStroke[];
}

export interface WebEmbedBlockData {
  url: string;
  title?: string;
}

export interface RichDocNode {
  type: string;
  attrs?: Record<string, unknown>;
  content?: RichDocNode[];
  marks?: { type: string; attrs?: Record<string, unknown> }[];
  text?: string;
}

export interface OutlineHeading {
  level: number;
  text: string;
  index: number;
  /** ProseMirror document position inside the heading so clicking jumps directly to it. */
  pos: number;
}

export interface DiffHighlightRange {
  from: number;
  to: number;
  kind: 'modified' | 'removed';
}

export interface DiffSummary {
  addedLines: number;
  removedLines: number;
  changedBlocks: number;
  highlights: DiffHighlightRange[];
}

export { dedupLinkTargets, extractNoteLinks, type ExtractedNoteLink };

/** Extract all unique [[WikiLink]] and [label](note://...) link targets from a Markdown document. */
export function extractWikiLinks(markdown: string): string[] {
  return extractAllNoteLinks(markdown);
}

/** Derive display title from frontmatter title, first heading, or first non-fence text line. */
export function extractDocumentTitle(markdown: string, fallback = 'Untitled'): string {
  const meta = parseFrontmatterMeta(markdown);
  if (meta.title) return meta.title;
  const { body } = splitFrontmatter(markdown);
  const inFence = fencedLineTracker();
  let firstPlain = '';
  for (const rawLine of body.split(/\r?\n/)) {
    if (inFence(rawLine)) continue;
    const line = rawLine.trim();
    if (!line) continue;
    const heading = /^#{1,6}\s+(.+)$/.exec(line);
    if (heading) return heading[1].trim().slice(0, 80);
    if (!firstPlain) firstPlain = line.slice(0, 80);
  }
  return firstPlain || fallback;
}

export function formatTimestamp(seconds: number): string {
  const safe = Math.max(0, Math.floor(Number.isFinite(seconds) ? seconds : 0));
  const hrs = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return hrs > 0 ? `${hrs}:${pad(mins)}:${pad(secs)}` : `${pad(mins)}:${pad(secs)}`;
}

function safeJsonParse<T>(raw: string): T | null {
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

function nodeText(node: RichDocNode): string {
  if (typeof node.text === 'string') return node.text;
  if (!Array.isArray(node.content)) return '';
  return node.content.map(nodeText).join('');
}

function nodeSize(node: RichDocNode): number {
  if (node.type === 'text') return typeof node.text === 'string' ? node.text.length : 0;
  if (
    node.type === 'hardBreak' ||
    node.type === 'horizontalRule' ||
    node.type === 'image' ||
    node.type.startsWith('maka')
  ) {
    return 1;
  }
  const inner = Array.isArray(node.content)
    ? node.content.reduce((sum, child) => sum + nodeSize(child), 0)
    : 0;
  return node.type === 'doc' ? inner : inner + 2;
}

/**
 * Lift standalone top-level `$$ ... $$` display-math blocks into temporary
 * `maka-math-dollar` fences BEFORE GFM parsing so TeX backslashes are preserved
 * verbatim and inline code like `\`$$x$$\`` or list items like `- $$x$$` are
 * never misparsed as display math blocks.
 */
export function preprocessDisplayMathMarkdown(markdown: string): string {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  const inFence = fencedLineTracker();
  let i = 0;

  while (i < lines.length) {
    const line = lines[i]!;
    const trimmed = line.trim();

    if (inFence(line)) {
      out.push(line);
      i += 1;
      continue;
    }

    // Only column-0 standalone $$ blocks — indented $$ inside list items stays inside its container.
    if (line.startsWith('$$')) {
      const single = trimmed.match(/^\$\$(.+?)\$\$$/);
      if (single && single[1]!.trim().length > 0 && !single[1]!.includes('$$')) {
        out.push('```maka-math-dollar');
        out.push(single[1]!.trim());
        out.push('```');
        i += 1;
        continue;
      }
      if (trimmed === '$$') {
        let closeIdx = -1;
        for (let j = i + 1; j < lines.length; j += 1) {
          if (lines[j]!.trim() === '$$') {
            closeIdx = j;
            break;
          }
        }
        if (closeIdx > i) {
          const body = lines
            .slice(i + 1, closeIdx)
            .join('\n')
            .trim();
          if (body.length > 0) {
            out.push('```maka-math-dollar');
            out.push(body);
            out.push('```');
            i = closeIdx + 1;
            continue;
          }
        }
      }
    }

    out.push(line);
    i += 1;
  }

  return out.join('\n');
}

export function hydrateLiveBlocks(doc: RichDocNode): RichDocNode {
  if (!Array.isArray(doc.content)) return doc;
  const parentType = doc.type;
  const content = doc.content.map((node, idx): RichDocNode => {
    const isListLead = (parentType === 'listItem' || parentType === 'taskItem') && idx === 0;
    if (node.type === 'codeBlock' && !isListLead) {
      const lang = String(node.attrs?.language ?? '')
        .trim()
        .toLowerCase();
      const raw = nodeText(node).trim();

      if (lang === 'maka-video') {
        const parsed = safeJsonParse<Partial<VideoBlockData>>(raw);
        if (parsed && typeof parsed.src === 'string') {
          const markers = Array.isArray(parsed.markers)
            ? parsed.markers
                .filter(
                  (m): m is VideoMarker =>
                    Boolean(m) && typeof m.time === 'number' && typeof m.label === 'string',
                )
                .sort((a, b) => a.time - b.time)
            : [];
          return {
            type: 'makaVideo',
            attrs: {
              src: parsed.src,
              title: typeof parsed.title === 'string' ? parsed.title : '',
              poster: typeof parsed.poster === 'string' ? parsed.poster : '',
              markersJson: JSON.stringify(markers),
            },
          };
        }
      }

      if (lang === 'maka-spec') {
        return {
          type: 'makaSpec',
          attrs: { source: raw || '{}' },
        };
      }

      if (lang === 'maka-callout') {
        const parsed = safeJsonParse<{ tone?: string; text?: string }>(raw);
        if (parsed && typeof parsed.text === 'string') {
          const tone: CalloutBlockData['tone'] =
            parsed.tone === 'warning' || parsed.tone === 'warn'
              ? 'warning'
              : parsed.tone === 'success'
                ? 'success'
                : 'info';
          return {
            type: 'makaCallout',
            attrs: { tone, text: parsed.text },
          };
        }
      }

      if (lang === 'maka-code-ref') {
        const parsed = safeJsonParse<Partial<CodeRefBlockData>>(raw);
        if (parsed && typeof parsed.path === 'string') {
          return {
            type: 'makaCodeRef',
            attrs: {
              path: parsed.path,
              startLine: typeof parsed.startLine === 'number' ? parsed.startLine : 1,
              endLine: typeof parsed.endLine === 'number' ? parsed.endLine : 40,
              label: typeof parsed.label === 'string' ? parsed.label : '',
            },
          };
        }
      }

      if (lang === 'maka-canvas') {
        const parsed = safeJsonParse<Partial<CanvasBlockData>>(raw);
        const strokes = Array.isArray(parsed?.strokes) ? parsed.strokes : [];
        return {
          type: 'makaCanvas',
          attrs: {
            title: typeof parsed?.title === 'string' ? parsed.title : '',
            strokesJson: JSON.stringify(strokes),
          },
        };
      }

      if (lang === 'maka-web') {
        const parsed = safeJsonParse<Partial<WebEmbedBlockData>>(raw);
        if (parsed && typeof parsed.url === 'string') {
          return {
            type: 'makaWeb',
            attrs: {
              url: parsed.url,
              title: typeof parsed.title === 'string' ? parsed.title : '',
            },
          };
        }
      }

      if (lang === 'mermaid') {
        return {
          type: 'makaMermaid',
          attrs: { source: raw },
        };
      }

      if (lang === 'maka-math-dollar') {
        return {
          type: 'makaMath',
          attrs: { source: raw, delimiter: 'dollar' },
        };
      }

      if (lang === 'math' || lang === 'latex' || lang === 'tex') {
        return {
          type: 'makaMath',
          attrs: { source: raw, delimiter: 'fence' },
        };
      }
    }

    if (Array.isArray(node.content)) {
      return { ...node, content: hydrateLiveBlocks(node).content };
    }
    return node;
  });
  return { ...doc, content };
}

export function dehydrateLiveBlocks(doc: RichDocNode): RichDocNode {
  if (!Array.isArray(doc.content)) return doc;
  const content = doc.content.map((node): RichDocNode => {
    if (node.type === 'makaVideo') {
      const markers = safeJsonParse<VideoMarker[]>(String(node.attrs?.markersJson ?? '[]')) ?? [];
      const payload: Record<string, unknown> = {
        src: String(node.attrs?.src ?? ''),
      };
      if (node.attrs?.title) payload.title = String(node.attrs.title);
      if (node.attrs?.poster) payload.poster = String(node.attrs.poster);
      if (markers.length > 0) payload.markers = markers;
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-video' },
        content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }],
      };
    }

    if (node.type === 'makaSpec') {
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-spec' },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '{}') }],
      };
    }

    if (node.type === 'makaCallout') {
      const rawTone = node.attrs?.tone;
      const payload: CalloutBlockData = {
        tone:
          rawTone === 'warning' || rawTone === 'warn'
            ? 'warning'
            : rawTone === 'success'
              ? 'success'
              : 'info',
        text: String(node.attrs?.text ?? ''),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-callout' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaCodeRef') {
      const payload: CodeRefBlockData = {
        path: String(node.attrs?.path ?? ''),
        ...(typeof node.attrs?.startLine === 'number' ? { startLine: node.attrs.startLine } : {}),
        ...(typeof node.attrs?.endLine === 'number' ? { endLine: node.attrs.endLine } : {}),
        ...(node.attrs?.label ? { label: String(node.attrs.label) } : {}),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-code-ref' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaCanvas') {
      const strokes = safeJsonParse<CanvasStroke[]>(String(node.attrs?.strokesJson ?? '[]')) ?? [];
      const payload: CanvasBlockData = {
        ...(node.attrs?.title ? { title: String(node.attrs.title) } : {}),
        strokes,
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-canvas' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaWeb') {
      const payload: WebEmbedBlockData = {
        url: String(node.attrs?.url ?? ''),
        ...(node.attrs?.title ? { title: String(node.attrs.title) } : {}),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-web' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaMermaid') {
      return {
        type: 'codeBlock',
        attrs: { language: 'mermaid' },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '') }],
      };
    }

    if (node.type === 'makaMath') {
      const delim = node.attrs?.delimiter === 'fence' ? 'math' : 'maka-math-dollar';
      return {
        type: 'codeBlock',
        attrs: { language: delim },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '') }],
      };
    }

    if (Array.isArray(node.content)) {
      return { ...node, content: dehydrateLiveBlocks(node).content };
    }
    return node;
  });
  return { ...doc, content };
}

function markdownDestination(url: string): string {
  const escaped = url.replace(
    /[\\<>\r\n]|&(?=(?:#[0-9]{1,7}|#[xX][\da-fA-F]{1,6}|[a-zA-Z][a-zA-Z0-9]{1,30});)/g,
    (ch) => (ch === '\r' ? '&#13;' : ch === '\n' ? '&#10;' : `\\${ch}`),
  );
  return /[\s\u0000-\u001f\u007f()\\]/.test(escaped) ? `<${escaped}>` : escaped;
}

type SpanMark = { key: string; open: string; close: string };

function normalizeSpanMarks(
  marks: readonly { type: string; attrs?: Record<string, unknown> }[] | undefined,
): {
  isCode: boolean;
  spans: SpanMark[];
} {
  let isCode = false;
  let linkHref: string | null = null;
  let bold = false;
  let italic = false;
  let strike = false;
  for (const m of marks ?? []) {
    if (m.type === 'code') isCode = true;
    else if (m.type === 'link') linkHref = String(m.attrs?.href ?? '');
    else if (m.type === 'bold' || m.type === 'strong') bold = true;
    else if (m.type === 'italic' || m.type === 'em') italic = true;
    else if (m.type === 'strike') strike = true;
  }
  // Outermost -> innermost order so nested spans (e.g. link wrapping bold/code) stay valid Markdown.
  const spans: SpanMark[] = [];
  if (linkHref !== null)
    spans.push({
      key: `link:${linkHref}`,
      open: '[',
      close: `](${markdownDestination(linkHref)})`,
    });
  if (bold) spans.push({ key: 'bold', open: '**', close: '**' });
  if (italic) spans.push({ key: 'italic', open: '*', close: '*' });
  if (strike) spans.push({ key: 'strike', open: '~~', close: '~~' });
  return { isCode, spans };
}

const WIKILINK_TOKEN_RE = /\[\[[^\[\]\r\n]+\]\]/g;

/**
 * Escapes literal Markdown syntax characters matching nsh-base's markdown writer
 * while preserving explicit [[WikiLink]] tokens verbatim.
 */
function escapeMarkdownChunk(text: string, lineStart: boolean): string {
  let out = '';
  let atLineStart = lineStart;
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i]!;
    if (atLineStart) {
      if (c === '#' || c === '>' || c === '-' || c === '+' || c === '=') {
        out += '\\';
      } else if (c >= '0' && c <= '9') {
        let end = i;
        while (end < text.length && text[end]! >= '0' && text[end]! <= '9') end += 1;
        if (end < text.length && (text[end] === '.' || text[end] === ')')) {
          out += `${text.slice(i, end)}\\${text[end]}`;
          i = end;
          atLineStart = false;
          continue;
        }
      }
    }
    if (
      c === '\\' ||
      c === '*' ||
      c === '_' ||
      c === '`' ||
      c === '[' ||
      c === ']' ||
      c === '<' ||
      c === '~' ||
      c === '|'
    ) {
      out += '\\';
    } else if (c === '&' && i + 1 < text.length && /[A-Za-z0-9#]/.test(text[i + 1]!)) {
      out += '\\';
    } else if (c === '!' && text[i + 1] === '[') {
      out += '\\';
    }
    out += c;
    atLineStart = c === '\n';
  }
  return out;
}

function escapeMarkdownInline(text: string, lineStart: boolean): string {
  WIKILINK_TOKEN_RE.lastIndex = 0;
  let out = '';
  let lastIndex = 0;
  let atLineStart = lineStart;
  let match: RegExpExecArray | null = WIKILINK_TOKEN_RE.exec(text);
  while (match !== null) {
    if (match.index > lastIndex) {
      const chunk = text.slice(lastIndex, match.index);
      out += escapeMarkdownChunk(chunk, atLineStart);
      atLineStart = chunk.endsWith('\n');
    }
    out += match[0];
    atLineStart = false;
    lastIndex = match.index + match[0].length;
    match = WIKILINK_TOKEN_RE.exec(text);
  }
  if (lastIndex < text.length) {
    out += escapeMarkdownChunk(text.slice(lastIndex), atLineStart);
  }
  return out;
}

function codeFence(text: string, marker: '`' | '~', minimum: number): string {
  let length = minimum;
  let run = 0;
  for (const ch of text) {
    run = ch === marker ? run + 1 : 0;
    if (run >= length) length = run + 1;
  }
  return marker.repeat(length);
}

function serializeInline(nodes: readonly RichDocNode[] | undefined): string {
  if (!Array.isArray(nodes)) return '';
  let out = '';
  let active: SpanMark[] = [];

  const syncSpans = (next: SpanMark[]) => {
    let common = 0;
    while (
      common < active.length &&
      common < next.length &&
      active[common]!.key === next[common]!.key
    ) {
      common += 1;
    }
    for (let i = active.length - 1; i >= common; i--) {
      out += active[i]!.close;
    }
    for (let i = common; i < next.length; i++) {
      out += next[i]!.open;
    }
    active = next;
  };

  for (const node of nodes) {
    if (node.type === 'hardBreak') {
      syncSpans([]);
      out += '  \n';
      continue;
    }
    if (node.type === 'image') {
      syncSpans([]);
      const src = String(node.attrs?.src ?? '');
      const alt = String(node.attrs?.alt ?? '');
      out += `![${alt}](${markdownDestination(src)})`;
      continue;
    }
    if (node.type !== 'text') {
      syncSpans([]);
      out += serializeInline(node.content);
      continue;
    }
    const { isCode, spans } = normalizeSpanMarks(node.marks);
    syncSpans(spans);
    const raw = node.text ?? '';
    if (isCode) {
      const fence = codeFence(raw, '`', 1);
      const pad =
        raw.startsWith('`') ||
        raw.endsWith('`') ||
        (raw.startsWith(' ') && raw.endsWith(' ') && /[^ ]/.test(raw))
          ? ' '
          : '';
      out += `${fence}${pad}${raw}${pad}${fence}`;
    } else {
      out += escapeMarkdownInline(raw, out.length === 0 || out.endsWith('\n'));
    }
  }
  syncSpans([]);
  return out;
}

function serializeTable(node: RichDocNode): string {
  const rows = (node.content ?? []).filter((r) => r.type === 'tableRow');
  if (rows.length === 0) return '';
  const matrix = rows.map((row) =>
    (row.content ?? []).map((cell) =>
      (cell.content ?? [])
        .map((block) => serializeInline(block.type === 'image' ? [block] : block.content))
        .join(' ')
        .replace(/\\?\|/g, '\\|')
        .trim(),
    ),
  );
  const cols = Math.max(1, ...matrix.map((r) => r.length));
  const padRow = (r: string[]) =>
    `| ${Array.from({ length: cols }, (_, i) => r[i] ?? '').join(' | ')} |`;
  const sep = `| ${Array.from({ length: cols }, () => '---').join(' | ')} |`;
  return [padRow(matrix[0] ?? []), sep, ...matrix.slice(1).map(padRow)].join('\n');
}

function serializeBlock(node: RichDocNode, indent = '', inContainer = false): string {
  switch (node.type) {
    case 'paragraph':
      return `${indent}${serializeInline(node.content)}`;
    case 'heading': {
      const level = Math.min(6, Math.max(1, Number(node.attrs?.level ?? 1)));
      return `${indent}${'#'.repeat(level)} ${serializeInline(node.content)}`;
    }
    case 'codeBlock': {
      const lang = String(node.attrs?.language ?? '')
        .trim()
        .split(/[\r\n]/, 1)[0]!
        .trimEnd();
      const raw = nodeText(node);
      const indentLines = (text: string): string =>
        indent.length === 0
          ? text
          : text
              .split('\n')
              .map((line) => (line.length > 0 ? `${indent}${line}` : ''))
              .join('\n');
      if (lang === 'maka-math-dollar' && !inContainer && indent.length === 0) {
        return `$$\n${raw.trim()}\n$$`;
      }
      const effectiveLang = lang === 'maka-math-dollar' ? 'math' : lang;
      const marker = effectiveLang.includes('`') ? '~' : '`';
      const fence = codeFence(raw, marker, 3);
      const gap = effectiveLang.startsWith(marker) ? ' ' : '';
      return `${indent}${fence}${gap}${effectiveLang}\n${indentLines(raw)}\n${indent}${fence}`;
    }
    case 'blockquote': {
      const inner = (node.content ?? [])
        .map((child) => serializeBlock(child, '', true))
        .join('\n\n');
      return inner
        .split('\n')
        .map((line) => `${indent}> ${line}`)
        .join('\n');
    }
    case 'bulletList':
      return (node.content ?? [])
        .map((item) => {
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, `${indent}  `),
          );
          return `${indent}- ${parts.join('\n')}`;
        })
        .join('\n');
    case 'orderedList': {
      const start = Number(node.attrs?.start ?? 1);
      return (node.content ?? [])
        .map((item, i) => {
          const prefix = `${start + i}. `;
          const childIndent = `${indent}${' '.repeat(prefix.length)}`;
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, childIndent),
          );
          return `${indent}${prefix}${parts.join('\n')}`;
        })
        .join('\n');
    }
    case 'taskList':
      return (node.content ?? [])
        .map((item) => {
          const checked = item.attrs?.checked ? 'x' : ' ';
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, `${indent}  `),
          );
          return `${indent}- [${checked}] ${parts.join('\n')}`;
        })
        .join('\n');
    case 'horizontalRule':
      return `${indent}---`;
    case 'image': {
      const src = String(node.attrs?.src ?? '');
      const alt = String(node.attrs?.alt ?? '');
      return `${indent}![${alt}](${markdownDestination(src)})`;
    }
    case 'table':
      return serializeTable(node);
    case 'makaMath': {
      const tex = String(node.attrs?.source ?? '').trim();
      if (node.attrs?.delimiter === 'fence') {
        return `${indent}\`\`\`math
${tex}
${indent}\`\`\``;
      }
      return `${indent}$$
${tex}
${indent}$$`;
    }
    default:
      return (node.content ?? []).map((child) => serializeBlock(child, indent)).join('\n\n');
  }
}

/**
 * Pure, deterministic, zero-FFI ProseMirror JSON -> Markdown serializer.
 * Dehydrates all `maka*` live blocks to fenced Markdown blocks without spawning
 * temporary RichEditor instances.
 */
export function serializeDocToMarkdown(doc: RichDocNode): string {
  const dehydrated = dehydrateLiveBlocks(doc);
  const blocks = (dehydrated.content ?? [])
    .map((child) => serializeBlock(child))
    .filter((block, idx, arr) => block.length > 0 || (idx > 0 && idx < arr.length - 1));
  // At the start of a note, --- can open YAML frontmatter on readback.
  if (blocks[0] === '---') blocks[0] = '***';
  return blocks.join('\n\n') + (blocks.length > 0 ? '\n' : '');
}

/** Extract heading outline WITH exact ProseMirror cursor positions for click-to-jump navigation. */
export function extractOutline(doc: RichDocNode): OutlineHeading[] {
  const headings: OutlineHeading[] = [];
  if (!Array.isArray(doc.content)) return headings;
  let cursor = 0;
  for (let i = 0; i < doc.content.length; i++) {
    const node = doc.content[i];
    const size = nodeSize(node);
    if (node.type === 'heading') {
      const level = Number(node.attrs?.level ?? 1);
      const text = nodeText(node).trim();
      if (text) {
        headings.push({ level, text, index: i, pos: cursor + 1 });
      }
    }
    cursor += size;
  }
  return headings;
}

export interface TextMatchRange {
  from: number;
  to: number;
}

/**
 * Find exact ProseMirror offsets of all case-insensitive occurrences of `query` inside `doc`.
 * Matches across contiguous inline text nodes (e.g. mixed bold/plain spans) within each textblock
 * while mapping folded UTF-16 indices back to original UTF-16 document offsets (e.g. `İstanbul`)
 * and never bridging across separate paragraphs or inline atom nodes.
 */
export function findTextRangesInDoc(doc: RichDocNode, query: string): TextMatchRange[] {
  const trimmed = query.trim();
  if (!trimmed) return [];
  // Fold query and document runs identically, normalizing Greek final sigma (ς -> σ)
  // so mixed-case searches (e.g. "ΚΌΣΜΟΣ" vs "κόσμος") match while preserving offsets.
  const fold = (text: string): string => text.toLowerCase().replace(/ς/g, 'σ');
  const needle = fold(trimmed);
  const splitsPair = /^[\uDC00-\uDFFF]|[\uD800-\uDBFF]$/.test(needle);
  const matches: TextMatchRange[] = [];

  const flushRun = (text: string, start: number) => {
    const folded = fold(text);
    let hit = folded.indexOf(needle);
    if (hit < 0) return;

    // Unchanged UTF-16 lengths let us use the match positions directly. Map only
    // matching runs with expanding lowercase or a query that splits a surrogate pair.
    let starts: number[] | undefined;
    let ends: number[] | undefined;
    if (folded.length !== text.length || splitsPair) {
      starts = [];
      ends = [];
      let offset = start;
      for (const ch of text) {
        const length = ch.toLowerCase().length;
        for (let k = 0; k < length; k += 1) {
          starts.push(offset);
          ends.push(offset + ch.length);
        }
        offset += ch.length;
      }
    }
    while (hit >= 0) {
      const end = hit + needle.length;
      matches.push({
        from: starts ? starts[hit]! : start + hit,
        to: ends ? ends[end - 1]! : start + end,
      });
      hit = folded.indexOf(needle, end);
    }
  };

  const walk = (node: RichDocNode, pos: number) => {
    if (!Array.isArray(node.content)) return;
    let cursor = node.type === 'doc' ? pos : pos + 1;
    let run = '';
    for (const child of node.content) {
      if (child.type === 'text') {
        run += child.text ?? '';
      } else {
        if (run) flushRun(run, cursor - run.length);
        run = '';
        walk(child, cursor);
      }
      cursor += nodeSize(child);
    }
    if (run) flushRun(run, cursor - run.length);
  };

  walk(doc, 0);
  return matches;
}

export interface DocumentStats {
  words: number;
  chars: number;
}

/** Count words (handling both CJK characters and Latin words) and non-newline characters. */
export function countDocumentStats(doc: RichDocNode): DocumentStats {
  const parts: string[] = [];
  const collect = (node: RichDocNode) => {
    if (node.type === 'text' && node.text) {
      parts.push(node.text);
      return;
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) collect(child);
      parts.push(' ');
    }
  };
  collect(doc);
  const combined = parts.join('');
  const chars = combined.replace(/\s/g, '').length;
  const cjk = (combined.match(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g) ?? []).length;
  const latin = combined
    .replace(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g, ' ')
    .trim()
    .split(/\s+/)
    .filter(Boolean).length;
  return { words: cjk + latin, chars };
}

/**
 * Compute inline block-level diff highlights against an incoming external/Agent revision
 * so `agentReviewPlugin` can paint real decorations right inside the editor.
 */
export function computeIncomingDiffHighlights(
  doc: RichDocNode,
  localMarkdown: string,
  incomingMarkdown: string,
): DiffSummary {
  const localLines = splitFrontmatter(localMarkdown).body.split(/\r?\n/);
  const incomingLines = splitFrontmatter(incomingMarkdown).body.split(/\r?\n/);
  const incomingSet = new Set(incomingLines.map((l) => l.trim()).filter(Boolean));
  const localSet = new Set(localLines.map((l) => l.trim()).filter(Boolean));

  let addedLines = 0;
  for (const line of incomingLines) {
    const t = line.trim();
    if (t && !localSet.has(t)) addedLines++;
  }
  let removedLines = 0;
  for (const line of localLines) {
    const t = line.trim();
    if (t && !incomingSet.has(t)) removedLines++;
  }

  const highlights: DiffHighlightRange[] = [];
  if (Array.isArray(doc.content)) {
    let cursor = 0;
    for (const node of doc.content) {
      const size = nodeSize(node);
      const text = nodeText(node).trim();
      if (text) {
        const lines = text
          .split(/\r?\n/)
          .map((l) => l.trim())
          .filter(Boolean);
        const changed = lines.some((l) => !incomingSet.has(l));
        if (changed && size > 2) {
          highlights.push({
            from: cursor + 1,
            to: cursor + size - 1,
            kind: 'modified',
          });
        }
      }
      cursor += size;
    }
  }

  return {
    addedLines,
    removedLines,
    changedBlocks: highlights.length,
    highlights,
  };
}

const WINDOWS_DRIVE_PATH_RE = /^[a-zA-Z]:[\\/]/;
const WINDOWS_UNC_PATH_RE = /^\\\\[^\\/?:.\s][^\\/:\s]*[\\/][^\\/]+/;

function unwrapWindowsVerbatimPath(path: string): string {
  if (/^\\\\\?\\UNC\\/i.test(path)) {
    return `\\\\${path.slice(8)}`;
  }
  if (/^\\\\\?\\[a-zA-Z]:[\\/]/.test(path)) {
    return path.slice(4);
  }
  return path;
}

function encodeLocalFileUrlSegments(slashPath: string, preserveLeadingDrive: boolean): string {
  return slashPath
    .split('/')
    .map((segment, index) => {
      if (preserveLeadingDrive && index === 0 && /^[a-zA-Z]:$/.test(segment)) {
        return segment;
      }
      return encodeURIComponent(segment);
    })
    .join('/');
}

function isLocalFilesystemPath(path: string): boolean {
  const unwrapped = unwrapWindowsVerbatimPath(path);
  return (
    (unwrapped.startsWith('/') && !unwrapped.startsWith('//')) ||
    WINDOWS_DRIVE_PATH_RE.test(unwrapped) ||
    WINDOWS_UNC_PATH_RE.test(unwrapped)
  );
}

/**
 * Normalize a user-entered video source (URL or local POSIX/Windows/UNC path)
 * into a URL suitable for `<Video src={...}>` and Markdown storage.
 */
export function normalizeVideoSrcInput(raw: string): string {
  let trimmed = raw.trim();
  if (!trimmed) return '';
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    const inner = trimmed.slice(1, -1).trim();
    if (isLocalFilesystemPath(inner)) {
      trimmed = inner;
    }
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed) || /^(?:data|blob):/i.test(trimmed)) {
    return trimmed;
  }
  const unwrapped = unwrapWindowsVerbatimPath(trimmed);
  if (WINDOWS_DRIVE_PATH_RE.test(unwrapped)) {
    return `file:///${encodeLocalFileUrlSegments(unwrapped.replaceAll('\\', '/'), true)}`;
  }
  if (WINDOWS_UNC_PATH_RE.test(unwrapped)) {
    return `file://${encodeLocalFileUrlSegments(unwrapped.slice(2).replaceAll('\\', '/'), false)}`;
  }
  if (unwrapped.startsWith('/') && !unwrapped.startsWith('//')) {
    return `file://${encodeLocalFileUrlSegments(unwrapped, false)}`;
  }
  return trimmed;
}

/** Map runtime image and playback URLs back to their canonical note-asset URIs. */
export function restoreNoteAssetUris(
  markdown: string,
  assets: ReadonlyMap<string, string>,
): string {
  const images: string[] = [];
  for (const [url, uri] of assets) {
    if (url.startsWith('data:')) images.push(url);
    else if (markdown.includes(url)) markdown = markdown.split(url).join(uri);
  }
  if (!images.length) return markdown;

  // Base64 never contains "data:". Check only URL starts, not the whole document per image.
  const continues = (char?: string) => /[a-zA-Z0-9+/=]/.test(char ?? '');
  if (images.length === 1) {
    const image = images[0]!;
    const chunks = markdown.split(image);
    if (chunks.every((chunk, i) => i === 0 || !continues(chunk[0]))) {
      return chunks.join(assets.get(image)!);
    }
  }

  const parts: string[] = [];
  let cursor = 0;
  let at = markdown.indexOf('data:');
  while (at >= 0) {
    const url = images.find(
      (candidate) =>
        markdown.startsWith(candidate, at) && !continues(markdown[at + candidate.length]),
    );
    if (url) {
      parts.push(markdown.slice(cursor, at), assets.get(url)!);
      cursor = at + url.length;
    }
    at = markdown.indexOf('data:', url ? cursor : at + 5);
  }
  if (!cursor) return markdown;
  parts.push(markdown.slice(cursor));
  return parts.join('');
}
