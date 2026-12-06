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

import {
  extractDocumentTitle,
  formatTimestamp,
  splitFrontmatter,
  type CalloutBlockData,
  type CanvasBlockData,
  type CodeRefBlockData,
  type VideoBlockData,
  type WebEmbedBlockData,
} from './markdownCodec.ts';

function escHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function safeJson<T>(raw: string): T | null {
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

/**
 * Restrict exported anchor href targets to safe protocols (http, https, mailto,
 * fragment, or relative path). Rejects script schemes like javascript:/vbscript:/data:.
 */
export function sanitizeExportHref(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed) return null;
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
    // Relative path without explicit scheme; reject control chars.
    return /[\u0000-\u001f]/.test(trimmed) ? null : trimmed;
  }
  const scheme = schemeMatch[1]!.toLowerCase();
  if (scheme === 'http' || scheme === 'https' || scheme === 'mailto') {
    return trimmed;
  }
  return null;
}

function sanitizeExportImgSrc(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith('data:image/')) return trimmed;
  return sanitizeExportHref(trimmed);
}

function formatTextEmphases(raw: string): string {
  let out = escHtml(raw);
  out = out.replace(/\*\*\*(.+?)\*\*\*/g, '<strong><em>$1</em></strong>');
  out = out.replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>');
  out = out.replace(/__(.+?)__/g, '<strong>$1</strong>');
  out = out.replace(/~~(.+?)~~/g, '<del>$1</del>');
  out = out.replace(/(?<!\*)\*(?!\*)(.+?)(?<!\*)\*(?!\*)/g, '<em>$1</em>');
  out = out.replace(/(?<![\w\\])_(?!_)(.+?)(?<!_)_(?!\w)/g, '<em>$1</em>');
  return out;
}

const NOTE_ASSET_IMAGE_URI_RE = /^note-asset:\/\/[a-f0-9]{64}\.[a-z0-9]+$/i;

/**
 * Extract the exact set of `note-asset://` image URIs rendered by `buildNoteExportHtml`
 * (including callouts, excluding fenced/inline code) via the same parser & renderer pass.
 */
export function extractExportImageAssetUris(markdown: string): string[] {
  const uris = new Set<string>();
  buildNoteExportHtml({
    markdown,
    onImageAssetUri: (uri) => {
      if (NOTE_ASSET_IMAGE_URI_RE.test(uri)) uris.add(uri);
    },
  });
  return [...uris];
}

/**
 * Tokenize raw unescaped inline Markdown (code spans, inline math, images,
 * links, wikilinks) BEFORE HTML escaping so URLs with `&` are escaped strictly once
 * and link protocols are validated before emitting `href`.
 */
function renderInlineMarkdown(
  raw: string,
  assetDataUris: ReadonlyMap<string, string>,
  renderMathSvg?: (tex: string, display: boolean) => string | null,
  onImageAssetUri?: (uri: string) => void,
): string {
  const tokenRe =
    /(`[^`]+`)|(!\[([^\]]*)\]\(([^)]+)\))|(\[([^\]]+)\]\(([^)]+)\))|(\[\[([^\]]+)\]\])|((?<!\\)\$(?!\$)([^\s$](?:[^$]*?[^\s$])?)\$)/g;
  let out = '';
  let lastIdx = 0;
  let match: RegExpExecArray | null = tokenRe.exec(raw);
  while (match !== null) {
    if (match.index > lastIdx) {
      out += formatTextEmphases(raw.slice(lastIdx, match.index));
    }
    if (match[1]) {
      out += `<code>${escHtml(match[1].slice(1, -1))}</code>`;
    } else if (match[2]) {
      const alt = match[3] ?? '';
      const rawUrl = (match[4] ?? '').trim();
      if (rawUrl.startsWith('note-asset://')) onImageAssetUri?.(rawUrl);
      const resolved = assetDataUris.get(rawUrl) ?? rawUrl;
      const safeSrc = sanitizeExportImgSrc(resolved);
      if (safeSrc) {
        out += `<img src="${escHtml(safeSrc)}" alt="${escHtml(alt)}" />`;
      } else {
        out += escHtml(alt || rawUrl);
      }
    } else if (match[5]) {
      const label = match[6] ?? '';
      const rawUrl = (match[7] ?? '').trim();
      const safeHref = sanitizeExportHref(rawUrl);
      if (safeHref) {
        out += `<a href="${escHtml(safeHref)}">${formatTextEmphases(label)}</a>`;
      } else {
        out += formatTextEmphases(label);
      }
    } else if (match[8]) {
      const target = match[9] ?? '';
      const label = target.split('|').at(-1)?.trim() ?? target;
      out += `<span class="wikilink">${escHtml(label)}</span>`;
    } else if (match[10]) {
      // Unescape CommonMark punctuation escapes written by serializeDocToMarkdown
      // (while leaving raw TeX escapes like \alpha or \{ intact).
      const rawTex = match[11] ?? '';
      const tex = rawTex.replace(
        /\\([\\*_`\[\]~<>|])|\\&(?=[A-Za-z0-9#])|\\!(?=\[)/g,
        (m, ch: string | undefined) => ch ?? m[1]!,
      );
      const svg = renderMathSvg?.(tex, false) ?? null;
      if (svg) {
        out += `<span class="inline-math">${svg}</span>`;
      } else {
        out += `<code>${escHtml(match[10])}</code>`;
      }
    }
    lastIdx = match.index + match[0].length;
    match = tokenRe.exec(raw);
  }
  if (lastIdx < raw.length) {
    out += formatTextEmphases(raw.slice(lastIdx));
  }
  return out;
}

function renderCanvasSvg(data: CanvasBlockData): string {
  const strokes = Array.isArray(data.strokes) ? data.strokes : [];
  if (strokes.length === 0) return '';
  let maxX = 480;
  let maxY = 220;
  for (const stroke of strokes) {
    for (const pt of stroke.points ?? []) {
      if (pt[0] + 20 > maxX) maxX = pt[0] + 20;
      if (pt[1] + 20 > maxY) maxY = pt[1] + 20;
    }
  }
  const paths = strokes
    .filter((s) => Array.isArray(s.points) && s.points.length > 0)
    .map((s) => {
      const d = s.points
        .map((p, idx) => `${idx === 0 ? 'M' : 'L'}${p[0].toFixed(1)} ${p[1].toFixed(1)}`)
        .join(' ');
      return `<path d="${d}" fill="none" stroke="${escHtml(s.color || '#1f2328')}" stroke-width="${Number(s.width || 2)}" stroke-linecap="round" stroke-linejoin="round" />`;
    })
    .join('');
  return `<figure class="canvas-block"><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${Math.ceil(maxX)} ${Math.ceil(maxY)}" style="max-width:100%;height:auto;border:1px solid #e5e7eb;border-radius:8px;background:#fff">${paths}</svg>${data.title ? `<figcaption>${escHtml(data.title)}</figcaption>` : ''}</figure>`;
}

export interface NoteExportOptions {
  markdown: string;
  title?: string;
  assetDataUris?: ReadonlyMap<string, string>;
  renderMermaidSvg?: (source: string) => string | null;
  renderMathSvg?: (tex: string, display: boolean) => string | null;
  onImageAssetUri?: (uri: string) => void;
}

export function buildNoteExportHtml(options: NoteExportOptions): string {
  const assets = options.assetDataUris ?? new Map<string, string>();
  const { body } = splitFrontmatter(options.markdown);
  const title = options.title || extractDocumentTitle(options.markdown, 'Untitled Note');
  const rootLines = body.replace(/\r\n/g, '\n').split('\n');

  const collectListContinuation = (
    blockLines: string[],
    startIdx: number,
    minIndent: number,
  ): { cont: string[]; nextIdx: number } => {
    const cont: string[] = [];
    const indentPrefix = ' '.repeat(minIndent);
    const stripIndent = new RegExp(`^ {0,${minIndent}}`);
    let inFence: { ch: string; len: number } | null = null;
    let idx = startIdx;
    while (idx < blockLines.length) {
      const raw = blockLines[idx]!;
      if (inFence) {
        const dedented = raw.replace(stripIndent, '');
        cont.push(dedented);
        const closeRe = new RegExp(`^ {0,3}${inFence.ch}{${inFence.len},}[ \\t]*$`);
        if (closeRe.test(dedented)) inFence = null;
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
        const open = dedented.match(/^ {0,3}(`{3,}|~{3,})/);
        if (open) {
          const marker = open[1]!;
          inFence = { ch: marker[0]!, len: marker.length };
        }
        cont.push(dedented);
        idx += 1;
        continue;
      }
      break;
    }
    return { cont, nextIdx: idx };
  };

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

    let i = 0;
    while (i < lines.length) {
      const line = lines[i]!;

      // Multi-line display math block: $$ ... $$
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
        // Unclosed $$ falls through to paragraph handling so the loop always advances.
      }

      // Single-line display math: $$expr$$
      const singleMath = line.trim().match(/^\$\$(.+?)\$\$$/);
      if (singleMath && singleMath[1]!.trim().length > 0 && !singleMath[1]!.includes('$$')) {
        renderMathBlock(singleMath[1]!.trim());
        i += 1;
        continue;
      }

      // Fenced code blocks & live blocks
      const fence = line.match(/^ {0,3}(`{3,}|~{3,})\s*([^\s]*)/);
      if (fence) {
        const marker = fence[1]!;
        const lang = (fence[2] ?? '').trim().toLowerCase();
        const closeRe = new RegExp(`^ {0,3}${marker[0]!}{${marker.length},}[ \\t]*$`);
        const codeLines: string[] = [];
        i += 1;
        while (i < lines.length && !closeRe.test(lines[i]!)) {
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
            htmlParts.push(`<pre class="code-block"><code>${escHtml(raw)}</code></pre>`);
          }
        } else if (lang === 'math' || lang === 'latex' || lang === 'tex') {
          renderMathBlock(raw);
        } else if (lang === 'maka-callout') {
          const parsed = safeJson<CalloutBlockData>(raw);
          const tone = parsed?.tone ?? 'info';
          htmlParts.push(
            `<aside class="callout callout-${escHtml(tone)}">${renderInlineMarkdown(parsed?.text ?? raw, assets, options.renderMathSvg, options.onImageAssetUri)}</aside>`,
          );
        } else if (lang === 'maka-canvas') {
          const parsed = safeJson<CanvasBlockData>(raw);
          htmlParts.push(parsed ? renderCanvasSvg(parsed) : '');
        } else if (lang === 'maka-code-ref') {
          const parsed = safeJson<CodeRefBlockData>(raw);
          const refLabel = parsed
            ? `${parsed.path}:${parsed.startLine ?? 1}-${parsed.endLine ?? 40}`
            : raw;
          htmlParts.push(
            `<div class="live-card"><strong>Code Reference:</strong> <code>${escHtml(refLabel)}</code></div>`,
          );
        } else if (lang === 'maka-web') {
          const parsed = safeJson<WebEmbedBlockData>(raw);
          if (parsed?.url) {
            const safeHref = sanitizeExportHref(parsed.url);
            const label = escHtml(parsed.title || parsed.url);
            htmlParts.push(
              safeHref
                ? `<div class="live-card"><a href="${escHtml(safeHref)}">${label}</a></div>`
                : `<div class="live-card">${label}</div>`,
            );
          }
        } else if (lang === 'maka-video') {
          const parsed = safeJson<VideoBlockData>(raw);
          if (parsed) {
            const markers = (parsed.markers ?? [])
              .map((m) => `<li><code>@${formatTimestamp(m.time)}</code> ${escHtml(m.label)}</li>`)
              .join('');
            htmlParts.push(
              `<div class="live-card"><strong>Video:</strong> ${escHtml(parsed.title || parsed.src)}${markers ? `<ul>${markers}</ul>` : ''}</div>`,
            );
          }
        } else {
          htmlParts.push(
            `<pre class="code-block"><code${lang ? ` class="language-${escHtml(lang)}"` : ''}>${escHtml(raw)}</code></pre>`,
          );
        }
        continue;
      }

      // Blank line
      if (!line.trim()) {
        i += 1;
        continue;
      }

      // Heading
      const heading = line.match(/^(#{1,6})\s+(.+)$/);
      if (heading) {
        const level = heading[1]!.length;
        htmlParts.push(
          `<h${level}>${renderInlineMarkdown(heading[2]!.trim(), assets, options.renderMathSvg, options.onImageAssetUri)}</h${level}>`,
        );
        i += 1;
        continue;
      }

      // Horizontal rule
      if (/^(-{3,}|\*{3,}|_{3,})$/.test(line.trim())) {
        htmlParts.push('<hr />');
        i += 1;
        continue;
      }

      // Markdown table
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
        const thead = `<thead><tr>${headers.map((h) => `<th>${renderInlineMarkdown(h, assets, options.renderMathSvg, options.onImageAssetUri)}</th>`).join('')}</tr></thead>`;
        const tbody = `<tbody>${bodyRows.map((r) => `<tr>${r.map((c) => `<td>${renderInlineMarkdown(c, assets, options.renderMathSvg, options.onImageAssetUri)}</td>`).join('')}</tr>`).join('')}</tbody>`;
        htmlParts.push(`<table>${thead}${tbody}</table>`);
        continue;
      }

      // Blockquote
      if (line.trimStart().startsWith('>')) {
        const qLines: string[] = [];
        while (i < lines.length && lines[i]!.trimStart().startsWith('>')) {
          qLines.push(lines[i]!.replace(/^\s*>\s?/, ''));
          i += 1;
        }
        // Track matching fence char/length inside blockquotes so 4-backtick outer fences
        // containing 3-backtick examples stay inside code and do not emit example images.
        let quoteFence: { ch: string; len: number } | null = null;
        const renderedQuoteLines: string[] = [];
        for (const ql of qLines) {
          if (quoteFence) {
            renderedQuoteLines.push(`<code>${escHtml(ql)}</code>`);
            const closeRe = new RegExp(`^ {0,3}${quoteFence.ch}{${quoteFence.len},}[ \\t]*$`);
            if (closeRe.test(ql)) quoteFence = null;
          } else {
            const open = ql.match(/^ {0,3}(`{3,}|~{3,})/);
            if (open) {
              const marker = open[1]!;
              quoteFence = { ch: marker[0]!, len: marker.length };
              renderedQuoteLines.push(`<code>${escHtml(ql)}</code>`);
            } else {
              renderedQuoteLines.push(
                renderInlineMarkdown(ql, assets, options.renderMathSvg, options.onImageAssetUri),
              );
            }
          }
        }
        htmlParts.push(`<blockquote>${renderedQuoteLines.join('<br />')}</blockquote>`);
        continue;
      }

      const renderContinuation = (cont: string[]): string => {
        if (cont.length === 0) return '';
        if (depth < 12) return renderBlockLines(cont, depth + 1);
        return cont
          .filter((l) => l.trim().length > 0)
          .map(
            (l) =>
              `<p>${renderInlineMarkdown(l.trim(), assets, options.renderMathSvg, options.onImageAssetUri)}</p>`,
          )
          .join('');
      };

      // Unordered or task list
      const ulStart = line.match(/^( {0,3})([-*+])( +)(.*)$/);
      if (ulStart) {
        const items: string[] = [];
        while (i < lines.length) {
          const itemMatch = lines[i]!.match(/^( {0,3})([-*+])( +)(.*)$/);
          if (!itemMatch) break;
          const minIndent = itemMatch[1]!.length + itemMatch[2]!.length + itemMatch[3]!.length;
          const rawItem = itemMatch[4]!;
          const { cont, nextIdx } = collectListContinuation(lines, i + 1, minIndent);
          const contHtml = renderContinuation(cont);
          const task = rawItem.match(/^\[([ xX])\]\s+(.*)$/);
          if (task) {
            const checked = task[1]!.toLowerCase() === 'x';
            items.push(
              `<li class="task-item"><input type="checkbox" disabled${checked ? ' checked' : ''} /> ${renderInlineMarkdown(task[2]!, assets, options.renderMathSvg, options.onImageAssetUri)}${contHtml}</li>`,
            );
          } else {
            items.push(
              `<li>${renderInlineMarkdown(rawItem, assets, options.renderMathSvg, options.onImageAssetUri)}${contHtml}</li>`,
            );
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

      // Ordered list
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
          const contHtml = renderContinuation(cont);
          items.push(
            `<li>${renderInlineMarkdown(rawItem, assets, options.renderMathSvg, options.onImageAssetUri)}${contHtml}</li>`,
          );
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

      // Paragraph — always consume the starting line first so unrecognized lines (e.g. unclosed $$) advance.
      const paraLines: string[] = [lines[i]!];
      i += 1;
      while (
        i < lines.length &&
        lines[i]!.trim().length > 0 &&
        !/^(#{1,6}\s| {0,3}`{3,}| {0,3}~{3,}|>| {0,3}[-*+] +| {0,3}\d+\. +)/.test(lines[i]!) &&
        lines[i]!.trim() !== '$$' &&
        !/^\$\$(.+?)\$\$$/.test(lines[i]!.trim())
      ) {
        paraLines.push(lines[i]!);
        i += 1;
      }
      htmlParts.push(
        `<p>${renderInlineMarkdown(paraLines.join(' '), assets, options.renderMathSvg, options.onImageAssetUri)}</p>`,
      );
    }
    return htmlParts.join('\n');
  };

  const renderedBody = renderBlockLines(rootLines);

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>${escHtml(title)}</title>
  <style>
    :root { color-scheme: light; }
    * { box-sizing: border-box; }
    body {
      margin: 0 auto;
      max-width: 820px;
      padding: 40px 28px 64px;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Noto Sans CJK SC", sans-serif;
      font-size: 15px;
      line-height: 1.72;
      color: #1f2328;
      background: #ffffff;
    }
    h1, h2, h3, h4, h5, h6 { margin: 1.5em 0 0.6em; line-height: 1.3; font-weight: 650; }
    h1 { font-size: 2em; padding-bottom: 0.3em; border-bottom: 1px solid #e5e7eb; }
    h2 { font-size: 1.45em; }
    h3 { font-size: 1.18em; }
    p { margin: 0.75em 0; }
    a { color: #0969da; text-decoration: none; }
    a:hover { text-decoration: underline; }
    code {
      font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      font-size: 0.88em;
      background: #f3f4f6;
      padding: 0.14em 0.36em;
      border-radius: 4px;
    }
    pre.code-block {
      background: #f6f8fa;
      border: 1px solid #e5e7eb;
      border-radius: 8px;
      padding: 14px 16px;
      overflow-x: auto;
      break-inside: avoid;
    }
    pre.code-block code { background: transparent; padding: 0; font-size: 13px; }
    blockquote {
      margin: 1em 0;
      padding: 0.4em 1em;
      border-left: 3px solid #d0d7de;
      color: #57606a;
    }
    table {
      width: 100%;
      border-collapse: collapse;
      margin: 1em 0;
      break-inside: avoid;
    }
    th, td {
      border: 1px solid #d0d7de;
      padding: 7px 12px;
      text-align: left;
    }
    th { background: #f6f8fa; font-weight: 600; }
    img { max-width: 100%; height: auto; border-radius: 6px; margin: 8px 0; }
    hr { border: 0; border-top: 1px solid #e5e7eb; margin: 1.8em 0; }
    .task-item { list-style: none; margin-left: -1.4em; }
    .callout {
      margin: 1em 0;
      padding: 12px 14px;
      border-radius: 8px;
      border-left: 4px solid #0969da;
      background: #f0f6ff;
      break-inside: avoid;
    }
    .callout-warning { border-left-color: #d97706; background: #fffbeb; }
    .callout-success { border-left-color: #16a34a; background: #f0fdf4; }
    .math-block, .diagram-block, .canvas-block {
      margin: 1.2em 0;
      padding: 12px;
      text-align: center;
      overflow-x: auto;
      break-inside: avoid;
    }
    .inline-math svg { vertical-align: middle; display: inline-block; }
    .wikilink {
      color: #0969da;
      background: #eff6ff;
      padding: 1px 6px;
      border-radius: 4px;
    }
    .live-card {
      margin: 1em 0;
      padding: 10px 14px;
      border: 1px solid #e5e7eb;
      border-radius: 8px;
      background: #f9fafb;
      break-inside: avoid;
    }
    @media print {
      body { padding: 0; max-width: none; }
      @page { margin: 18mm; }
    }
  </style>
</head>
<body>
${renderedBody}
</body>
</html>`;
}
