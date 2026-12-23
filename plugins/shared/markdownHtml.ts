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

import { closesFence, openingFence } from './markdownFence.ts';

export function escHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;
const SAFE_BITMAP_DATA_URI_RE =
  /^data:image\/(png|jpeg|jpg|gif|webp|avif);base64,[A-Za-z0-9+/=\s]+$/i;
const SAFE_SVG_DATA_URI_RE = /^data:image\/svg\+xml;base64,[A-Za-z0-9+/=\s]+$/i;

export function sanitizeExportHref(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) return null;
  // Reject protocol-relative URLs (//host/...) which resolve to network or SMB paths under file://.
  if (trimmed.startsWith('//')) return null;
  if (
    trimmed.startsWith('#') ||
    trimmed.startsWith('/') ||
    trimmed.startsWith('./') ||
    trimmed.startsWith('../')
  ) {
    return trimmed;
  }
  const schemeMatch = trimmed.match(/^([a-zA-Z][a-zA-Z0-9+.-]*):/);
  if (!schemeMatch) {
    return trimmed;
  }
  const scheme = schemeMatch[1]!.toLowerCase();
  if (scheme === 'http' || scheme === 'https' || scheme === 'mailto') {
    return trimmed;
  }
  return null;
}

export interface ExportImagePolicy {
  allowHttp?: boolean;
  allowSvgDataUri?: boolean;
}

export function sanitizeExportImgSrc(
  rawUrl: string,
  options: ExportImagePolicy = {},
): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) return null;
  if (SAFE_BITMAP_DATA_URI_RE.test(trimmed)) return trimmed;
  if (options.allowSvgDataUri && SAFE_SVG_DATA_URI_RE.test(trimmed)) return trimmed;
  if (options.allowHttp && /^https?:\/\//i.test(trimmed)) {
    return trimmed;
  }
  return null;
}

export const ASTERISK_EMPHASIS_RE = /(?<!\*)\*(?![*\s])(.+?)(?<![*\s])\*(?!\*)/g;

export function formatTextEmphases(raw: string, paragraph = false): string {
  let open = '\uE000';
  let close = '\uE001';
  while (raw.includes(open) || raw.includes(close)) {
    open += '\uE000';
    close += '\uE001';
  }
  const escaped: string[] = [];
  const source = raw.replace(/\\([!"#$%&'()*+,\-./:;<=>?@\[\]^_`{|}~])/g, (_m, ch: string) => {
    const idx = escaped.length;
    escaped.push(ch);
    return `${open}${idx}${close}`;
  });
  let out = escHtml(source);
  if (paragraph) {
    out = out.replace(/(?<! ) {2,}\n|(?<!\\)((?:\\\\)*)\\\n/g, '$1<br />').replaceAll('\n', ' ');
  }
  out = out.replace(/\*\*\*(.+?)\*\*\*/g, '<strong><em>$1</em></strong>');
  out = out.replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>');
  out = out.replace(/__(.+?)__/g, '<strong>$1</strong>');
  out = out.replace(/~~(.+?)~~/g, '<del>$1</del>');
  out = out.replace(ASTERISK_EMPHASIS_RE, '<em>$1</em>');
  out = out.replace(/(?<![\w\\])_(?!_)(.+?)(?<!_)_(?!\w)/g, '<em>$1</em>');
  if (escaped.length > 0) {
    const restoreRe = new RegExp(`${open}(\\d+)${close}`, 'g');
    out = out.replace(restoreRe, (_m, index: string) => escHtml(escaped[Number(index)] ?? ''));
  }
  return out;
}

export interface InlineMarkdownOptions {
  assetDataUris?: ReadonlyMap<string, string>;
  renderMathSvg?: (tex: string, display: boolean) => string | null;
  onImageAssetUri?: (uri: string) => void;
  enableWikilinks?: boolean;
  allowHttpImages?: boolean;
  allowSvgDataUris?: boolean;
}

export interface MarkdownHtmlOptions extends InlineMarkdownOptions {
  renderMermaidSvg?: (source: string) => string | null;
  renderCustomFence?: (lang: string, raw: string) => string | null;
  renderCodeBlock?: (lang: string, raw: string) => string;
}

export function readMarkdownDestination(raw: string): string {
  const url = raw.trim();
  const wrapped = url.startsWith('<') && url.endsWith('>');
  const value = wrapped ? url.slice(1, -1) : url;
  return value.replace(/\\([\\<>&])|&#(10|13);/g, (token, escaped, code) =>
    escaped ? (wrapped ? escaped : token) : String.fromCharCode(Number(code)),
  );
}

const EMPTY_ASSETS: ReadonlyMap<string, string> = new Map();

interface InlineCodeSpan {
  start: number;
  end: number;
  content: string;
}

function isEscapedAt(text: string, index: number): boolean {
  let backslashes = 0;
  for (let i = index - 1; i >= 0 && text[i] === '\\'; i -= 1) {
    backslashes += 1;
  }
  return backslashes % 2 === 1;
}

function findInlineCodeSpan(raw: string, from: number): InlineCodeSpan | null {
  let index = from;
  while (index < raw.length) {
    if (raw[index] !== '`') {
      index += 1;
      continue;
    }
    let openLen = 1;
    while (raw[index + openLen] === '`') openLen += 1;
    if (isEscapedAt(raw, index)) {
      index += openLen;
      continue;
    }
    let search = index + openLen;
    let close = -1;
    while (search < raw.length) {
      const next = raw.indexOf('`', search);
      if (next === -1) break;
      let runLen = 1;
      while (raw[next + runLen] === '`') runLen += 1;
      if (runLen === openLen) {
        close = next;
        break;
      }
      search = next + runLen;
    }
    if (close === -1) {
      index += openLen;
      continue;
    }
    let content = raw.slice(index + openLen, close);
    if (
      content.length >= 2 &&
      content.startsWith(' ') &&
      content.endsWith(' ') &&
      /[^ ]/.test(content)
    ) {
      content = content.slice(1, -1);
    }
    return { start: index, end: close + openLen, content };
  }
  return null;
}

export function renderInlineMarkdown(
  raw: string,
  options: InlineMarkdownOptions = {},
  paragraph = false,
): string {
  const assets = options.assetDataUris ?? EMPTY_ASSETS;
  const enableWikilinks = options.enableWikilinks ?? false;
  // Tokenize raw inline constructs before HTML escaping so '&' in URLs is escaped once
  // and script/data URL schemes are rejected before emitting anchor or image tags.
  const tokenRe =
    /(!\[([^\]]*)\]\((<(?:\\.|[^\\<>\n])*>|[^)]+)\))|((?<!\\)\[([^\]]+)\]\((<(?:\\.|[^\\<>\n])*>|[^)]+)\))|((?<!\\)\[\[([^\]]+)\]\])|((?<!\\)\$(?!\$)([^\s$](?:[^$]*?[^\s$])?)\$)/g;
  let out = '';
  let lastIdx = 0;
  while (lastIdx < raw.length) {
    tokenRe.lastIndex = lastIdx;
    const match = tokenRe.exec(raw);
    const code = findInlineCodeSpan(raw, lastIdx);
    if (!code && !match) break;
    if (code && (!match || code.start <= match.index)) {
      let prefixEnd = code.start;
      const strong =
        prefixEnd - lastIdx >= 2 &&
        raw.slice(prefixEnd - 2, prefixEnd) === '**' &&
        raw.startsWith('**', code.end);
      if (strong) prefixEnd -= 2;
      if (prefixEnd > lastIdx) {
        out += formatTextEmphases(raw.slice(lastIdx, prefixEnd), paragraph);
      }
      const codeHtml = `<code>${escHtml(code.content.replaceAll('\n', ' '))}</code>`;
      out += strong ? `<strong>${codeHtml}</strong>` : codeHtml;
      lastIdx = strong ? code.end + 2 : code.end;
      continue;
    }
    if (!match) break;
    if (match.index > lastIdx) {
      out += formatTextEmphases(raw.slice(lastIdx, match.index), paragraph);
    }
    if (match[1]) {
      const alt = match[2] ?? '';
      const rawUrl = readMarkdownDestination(match[3] ?? '');
      if (rawUrl.startsWith('note-asset://')) options.onImageAssetUri?.(rawUrl);
      const resolved = assets.get(rawUrl) ?? rawUrl;
      const safeSrc = sanitizeExportImgSrc(resolved, {
        allowHttp: options.allowHttpImages,
        allowSvgDataUri: options.allowSvgDataUris,
      });
      if (safeSrc) {
        out += `<img src="${escHtml(safeSrc)}" alt="${escHtml(alt)}" />`;
      } else {
        out += escHtml(alt || rawUrl);
      }
    } else if (match[4]) {
      const label = match[5] ?? '';
      const rawUrl = readMarkdownDestination(match[6] ?? '');
      const safeHref = sanitizeExportHref(rawUrl);
      if (safeHref) {
        out += `<a href="${escHtml(safeHref)}">${formatTextEmphases(label)}</a>`;
      } else {
        out += formatTextEmphases(label);
      }
    } else if (match[7]) {
      if (enableWikilinks) {
        const target = match[8] ?? '';
        const label = target.split('|').at(-1)?.trim() ?? target;
        out += `<span class="wikilink">${escHtml(label)}</span>`;
      } else {
        out += formatTextEmphases(match[7]);
      }
    } else if (match[9]) {
      // Unescape CommonMark punctuation escapes while preserving TeX commands like \alpha.
      const rawTex = match[10] ?? '';
      const tex = rawTex.replace(
        /\\([\\*_`\[\]~<>|])|\\&(?=[A-Za-z0-9#])|\\!(?=\[)/g,
        (m, ch: string | undefined) => ch ?? m[1]!,
      );
      const svg = options.renderMathSvg?.(tex, false) ?? null;
      if (svg) {
        out += `<span class="inline-math">${svg}</span>`;
      } else {
        out += `<code>${escHtml(match[9])}</code>`;
      }
    }
    lastIdx = match.index + match[0].length;
  }
  if (lastIdx < raw.length) {
    out += formatTextEmphases(raw.slice(lastIdx), paragraph);
  }
  return out;
}

function defaultCodeBlock(lang: string, raw: string): string {
  return `<pre class="code-block"><code${lang ? ` class="language-${escHtml(lang)}"` : ''}>${escHtml(raw)}</code></pre>`;
}

function collectListContinuation(
  blockLines: string[],
  startIdx: number,
  minIndent: number,
): { cont: string[]; nextIdx: number } {
  const cont: string[] = [];
  const indentPrefix = ' '.repeat(minIndent);
  const stripIndent = new RegExp(`^ {0,${minIndent}}`);
  let inFence: string | null = null;
  let idx = startIdx;
  while (idx < blockLines.length) {
    const raw = blockLines[idx]!;
    if (inFence) {
      const dedented = raw.replace(stripIndent, '');
      cont.push(dedented);
      if (closesFence(dedented, inFence)) inFence = null;
      idx += 1;
      continue;
    }
    if (raw.trim().length === 0) {
      let peek = idx + 1;
      while (peek < blockLines.length && blockLines[peek]!.trim().length === 0) peek += 1;
      if (peek < blockLines.length && blockLines[peek]!.startsWith(indentPrefix)) {
        while (idx < peek) {
          cont.push('');
          idx += 1;
        }
        continue;
      }
      break;
    }
    if (raw.startsWith(indentPrefix)) {
      const dedented = raw.slice(minIndent);
      inFence = openingFence(dedented);
      cont.push(dedented);
      idx += 1;
      continue;
    }
    break;
  }
  return { cont, nextIdx: idx };
}

export function renderMarkdownToHtml(markdown: string, options: MarkdownHtmlOptions = {}): string {
  const rootLines = markdown.replace(/\r\n/g, '\n').split('\n');
  const formatCode = options.renderCodeBlock ?? defaultCodeBlock;

  const renderBlockLines = (lines: string[], depth = 0): string => {
    const htmlParts: string[] = [];

    const renderMathBlock = (tex: string) => {
      const svg = options.renderMathSvg?.(tex, true) ?? null;
      if (svg) {
        htmlParts.push(`<div class="math-block">${svg}</div>`);
      } else {
        htmlParts.push(`<pre class="code-block"><code>${escHtml(tex)}</code></pre>`);
      }
    };

    const renderNestedBlocks = (nested: string[]): string => {
      if (nested.length === 0) return '';
      if (depth < 12) return renderBlockLines(nested, depth + 1);
      // Past the recursion cap, emit literal escaped text so deep containers never
      // overflow the stack or reinterpret code examples as asset tags.
      return `<pre class="code-block"><code>${escHtml(nested.join('\n'))}</code></pre>`;
    };

    let i = 0;
    while (i < lines.length) {
      const line = lines[i]!;

      if (line.trim() === '$$') {
        let closeIdx = -1;
        for (let j = i + 1; j < lines.length; j += 1) {
          if (lines[j]!.trim() === '$$') {
            closeIdx = j;
            break;
          }
        }
        if (closeIdx > i) {
          const tex = lines
            .slice(i + 1, closeIdx)
            .join('\n')
            .trim();
          renderMathBlock(tex);
          i = closeIdx + 1;
          continue;
        }
      }

      const singleMath = line.trim().match(/^\$\$(.+?)\$\$$/);
      if (singleMath && singleMath[1]!.trim().length > 0 && !singleMath[1]!.includes('$$')) {
        renderMathBlock(singleMath[1]!.trim());
        i += 1;
        continue;
      }

      const marker = openingFence(line);
      if (marker) {
        const lang = line.trimStart().slice(marker.length).trim().split(/\s/, 1)[0]!.toLowerCase();
        const codeLines: string[] = [];
        i += 1;
        while (i < lines.length && !closesFence(lines[i]!, marker)) {
          codeLines.push(lines[i]!);
          i += 1;
        }
        if (i < lines.length) i += 1;
        const raw = codeLines.join('\n');

        if (lang === 'mermaid') {
          const svg = options.renderMermaidSvg?.(raw) ?? null;
          if (svg) {
            htmlParts.push(`<div class="diagram-block">${svg}</div>`);
          } else {
            htmlParts.push(formatCode(lang, raw));
          }
        } else if (lang === 'math' || lang === 'latex' || lang === 'tex') {
          renderMathBlock(raw);
        } else {
          const custom = options.renderCustomFence?.(lang, raw) ?? null;
          if (custom !== null) {
            htmlParts.push(custom);
          } else {
            htmlParts.push(formatCode(lang, raw));
          }
        }
        continue;
      }

      if (!line.trim()) {
        i += 1;
        continue;
      }

      const heading = line.match(/^(#{1,6})\s+(.+)$/);
      if (heading) {
        const level = heading[1]!.length;
        htmlParts.push(
          `<h${level}>${renderInlineMarkdown(heading[2]!.trim(), options)}</h${level}>`,
        );
        i += 1;
        continue;
      }

      if (/^(-{3,}|\*{3,}|_{3,})$/.test(line.trim())) {
        htmlParts.push('<hr />');
        i += 1;
        continue;
      }

      if (
        line.includes('|') &&
        i + 1 < lines.length &&
        /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(lines[i + 1]!)
      ) {
        const splitRow = (r: string) =>
          r
            .trim()
            .replace(/^\|/, '')
            .replace(/\|$/, '')
            .split(/(?<!\\)\|/)
            .map((c) => c.trim().replace(/\\\|/g, '|'));
        const headers = splitRow(line);
        i += 2;
        const bodyRows: string[][] = [];
        while (i < lines.length && lines[i]!.includes('|') && lines[i]!.trim().length > 0) {
          bodyRows.push(splitRow(lines[i]!));
          i += 1;
        }
        const thead = `<thead><tr>${headers.map((h) => `<th>${renderInlineMarkdown(h, options)}</th>`).join('')}</tr></thead>`;
        const tbody = `<tbody>${bodyRows.map((r) => `<tr>${r.map((c) => `<td>${renderInlineMarkdown(c, options)}</td>`).join('')}</tr>`).join('')}</tbody>`;
        htmlParts.push(`<table>${thead}${tbody}</table>`);
        continue;
      }

      if (line.trimStart().startsWith('>')) {
        const qLines: string[] = [];
        while (i < lines.length && lines[i]!.trimStart().startsWith('>')) {
          qLines.push(lines[i]!.replace(/^\s*>\s?/, ''));
          i += 1;
        }
        htmlParts.push(`<blockquote>${renderNestedBlocks(qLines)}</blockquote>`);
        continue;
      }

      if (/^ {0,3}[-*+] +/.test(line)) {
        const items: string[] = [];
        while (i < lines.length) {
          const itemMatch = lines[i]!.match(/^( {0,3})([-*+])( +)(.*)$/);
          if (!itemMatch) break;
          const minIndent = itemMatch[1]!.length + 1 + itemMatch[3]!.length;
          const rawItem = itemMatch[4]!;
          const { cont, nextIdx } = collectListContinuation(lines, i + 1, minIndent);
          const contHtml = renderNestedBlocks(cont);
          const task = rawItem.match(/^\[( |x|X)\]\s+(.*)$/);
          if (task) {
            const checked = task[1]!.toLowerCase() === 'x';
            items.push(
              `<li class="task-item"><input type="checkbox" disabled${checked ? ' checked' : ''} /> ${renderInlineMarkdown(task[2]!, options)}${contHtml}</li>`,
            );
          } else {
            items.push(`<li>${renderInlineMarkdown(rawItem, options)}${contHtml}</li>`);
          }
          i = nextIdx;
          if (i < lines.length && lines[i]!.trim().length === 0) {
            let peek = i + 1;
            while (peek < lines.length && lines[peek]!.trim().length === 0) peek += 1;
            if (peek < lines.length && /^ {0,3}[-*+] +/.test(lines[peek]!)) {
              i = peek;
            }
          }
        }
        htmlParts.push(`<ul>${items.join('')}</ul>`);
        continue;
      }

      const olStart = line.match(/^( {0,3})(\d+)\.( +)(.*)$/);
      if (olStart) {
        const startNum = Number.parseInt(olStart[2]!, 10);
        const items: string[] = [];
        while (i < lines.length) {
          const itemMatch = lines[i]!.match(/^( {0,3})(\d+)\.( +)(.*)$/);
          if (!itemMatch) break;
          const minIndent = itemMatch[1]!.length + itemMatch[2]!.length + 1 + itemMatch[3]!.length;
          const rawItem = itemMatch[4]!;
          const { cont, nextIdx } = collectListContinuation(lines, i + 1, minIndent);
          const contHtml = renderNestedBlocks(cont);
          items.push(`<li>${renderInlineMarkdown(rawItem, options)}${contHtml}</li>`);
          i = nextIdx;
          if (i < lines.length && lines[i]!.trim().length === 0) {
            let peek = i + 1;
            while (peek < lines.length && lines[peek]!.trim().length === 0) peek += 1;
            if (peek < lines.length && /^ {0,3}\d+\. +/.test(lines[peek]!)) {
              i = peek;
            }
          }
        }
        const startAttr = startNum !== 1 ? ` start="${startNum}"` : '';
        htmlParts.push(`<ol${startAttr}>${items.join('')}</ol>`);
        continue;
      }

      // Always consume the opening line so unclosed markers advance the parser loop.
      const paraLines: string[] = [lines[i]!];
      i += 1;
      while (
        i < lines.length &&
        lines[i]!.trim().length > 0 &&
        !openingFence(lines[i]!) &&
        !/^(#{1,6}\s|>| {0,3}[-*+] +| {0,3}\d+\. +)/.test(lines[i]!) &&
        lines[i]!.trim() !== '$$' &&
        !/^\$\$(.+?)\$\$$/.test(lines[i]!.trim())
      ) {
        paraLines.push(lines[i]!);
        i += 1;
      }
      htmlParts.push(`<p>${renderInlineMarkdown(paraLines.join('\n'), options, true)}</p>`);
    }
    return htmlParts.join('\n');
  };

  return renderBlockLines(rootLines);
}
