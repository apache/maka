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

import { renderLatexToSvg } from './latexMath.ts';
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

function renderInlineMarkdown(raw: string, assetDataUris: ReadonlyMap<string, string>): string {
  // Split inline code spans first so math/markdown inside backticks stays literal.
  const segments = raw.split(/(`[^`]+`)/g);
  return segments
    .map((seg) => {
      if (seg.startsWith('`') && seg.endsWith('`') && seg.length >= 2) {
        return `<code>${escHtml(seg.slice(1, -1))}</code>`;
      }
      // Inline math $...$ (single dollar, non-empty, no leading/trailing space)
      let out = '';
      let pos = 0;
      const inlineMathRe = /(?<!\\)\$(?!\$)([^\s$](?:[^$]*?[^\s$])?)\$/g;
      let match: RegExpExecArray | null;
      while ((match = inlineMathRe.exec(seg)) !== null) {
        out += formatInlinePlain(seg.slice(pos, match.index), assetDataUris);
        try {
          const rendered = renderLatexToSvg(match[1]!, {
            fontSize: 15,
            color: '#1f2328',
            paddingX: 3,
            paddingY: 2,
          });
          out += `<span class="inline-math">${rendered.svg}</span>`;
        } catch {
          out += `<code>${escHtml(match[0])}</code>`;
        }
        pos = match.index + match[0].length;
      }
      out += formatInlinePlain(seg.slice(pos), assetDataUris);
      return out;
    })
    .join('');
}

function formatInlinePlain(text: string, assetDataUris: ReadonlyMap<string, string>): string {
  let out = escHtml(text);
  // Images ![alt](url)
  out = out.replace(/!\[([^\]]*)\]\(([^)]+)\)/g, (_m, alt: string, url: string) => {
    const resolved = assetDataUris.get(url) ?? url;
    return `<img src="${escHtml(resolved)}" alt="${alt}" />`;
  });
  // Links [label](url)
  out = out.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_m, label: string, url: string) => {
    return `<a href="${escHtml(url)}">${label}</a>`;
  });
  // WikiLinks [[target]]
  out = out.replace(/\[\[([^\]]+)\]\]/g, (_m, target: string) => {
    const label = target.split('|').at(-1)?.trim() ?? target;
    return `<span class="wikilink">${label}</span>`;
  });
  // Bold + italic
  out = out.replace(/\*\*\*(.+?)\*\*\*/g, '<strong><em>$1</em></strong>');
  out = out.replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>');
  out = out.replace(/__(.+?)__/g, '<strong>$1</strong>');
  out = out.replace(/~~(.+?)~~/g, '<del>$1</del>');
  out = out.replace(/(?<!\*)\*(?!\*)(.+?)(?<!\*)\*(?!\*)/g, '<em>$1</em>');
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
  return `<figure class="live-block canvas-block"><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${Math.ceil(maxX)} ${Math.ceil(maxY)}" style="max-width:100%;height:auto">${paths}</svg></figure>`;
}

export interface ExportHtmlOptions {
  markdown: string;
  title?: string;
  /** Optional map of `note-asset://...` -> `data:...` URIs to embed inline. */
  assetDataUris?: ReadonlyMap<string, string>;
  /** Optional Mermaid SVG renderer (reusing Workbench's `diagramSvg`). */
  renderMermaidSvg?: (source: string) => string | null;
}

/**
 * Compile a Maka Note (Markdown + frontmatter + live blocks + Mermaid + LaTeX)
 * into a self-contained, print-ready HTML document suitable for both HTML export
 * and PDF printing.
 */
export function buildNoteExportHtml(options: ExportHtmlOptions): string {
  const { body } = splitFrontmatter(options.markdown);
  const title = options.title?.trim() || extractDocumentTitle(options.markdown, 'Untitled');
  const assets = options.assetDataUris ?? new Map<string, string>();
  const lines = body.replace(/\r\n/g, '\n').split('\n');
  const htmlParts: string[] = [];

  let i = 0;
  while (i < lines.length) {
    const line = lines[i]!;

    // Display math block: $$ ... $$
    if (line.trim() === '$$') {
      const mathLines: string[] = [];
      i += 1;
      while (i < lines.length && lines[i]!.trim() !== '$$') {
        mathLines.push(lines[i]!);
        i += 1;
      }
      if (i < lines.length) i += 1;
      const tex = mathLines.join('\n').trim();
      try {
        const rendered = renderLatexToSvg(tex, { fontSize: 20, color: '#1f2328' });
        htmlParts.push(`<div class="math-block">${rendered.svg}</div>`);
      } catch {
        htmlParts.push(`<pre class="code-block"><code>${escHtml(tex)}</code></pre>`);
      }
      continue;
    }

    // Single-line display math: $$expr$$
    const singleMath = line.trim().match(/^\$\$(.+)\$\$$/);
    if (singleMath) {
      const tex = singleMath[1]!.trim();
      try {
        const rendered = renderLatexToSvg(tex, { fontSize: 20, color: '#1f2328' });
        htmlParts.push(`<div class="math-block">${rendered.svg}</div>`);
      } catch {
        htmlParts.push(`<pre class="code-block"><code>${escHtml(tex)}</code></pre>`);
      }
      i += 1;
      continue;
    }

    // Fenced code blocks & live blocks
    const fence = line.match(/^(`{3,}|~{3,})\s*([^\s]*)/);
    if (fence) {
      const marker = fence[1]!;
      const lang = (fence[2] ?? '').trim().toLowerCase();
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i]!.trim().startsWith(marker[0]!.repeat(marker.length))) {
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
      } else if (lang === 'math' || lang === 'latex') {
        try {
          const rendered = renderLatexToSvg(raw, { fontSize: 20, color: '#1f2328' });
          htmlParts.push(`<div class="math-block">${rendered.svg}</div>`);
        } catch {
          htmlParts.push(`<pre class="code-block"><code>${escHtml(raw)}</code></pre>`);
        }
      } else if (lang === 'maka-callout') {
        const parsed = safeJson<CalloutBlockData>(raw);
        const tone = parsed?.tone ?? 'info';
        htmlParts.push(
          `<aside class="callout callout-${escHtml(tone)}">${renderInlineMarkdown(parsed?.text ?? raw, assets)}</aside>`,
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
          htmlParts.push(
            `<div class="live-card"><a href="${escHtml(parsed.url)}">${escHtml(parsed.title || parsed.url)}</a></div>`,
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
      htmlParts.push(`<h${level}>${renderInlineMarkdown(heading[2]!.trim(), assets)}</h${level}>`);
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
      const thead = `<thead><tr>${headers.map((h) => `<th>${renderInlineMarkdown(h, assets)}</th>`).join('')}</tr></thead>`;
      const tbody = `<tbody>${bodyRows.map((r) => `<tr>${r.map((c) => `<td>${renderInlineMarkdown(c, assets)}</td>`).join('')}</tr>`).join('')}</tbody>`;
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
      htmlParts.push(
        `<blockquote>${renderInlineMarkdown(qLines.join('<br />'), assets)}</blockquote>`,
      );
      continue;
    }

    // Unordered or task list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i]!)) {
        const rawItem = lines[i]!.replace(/^\s*[-*+]\s+/, '');
        const task = rawItem.match(/^\[([ xX])\]\s+(.*)$/);
        if (task) {
          const checked = task[1]!.toLowerCase() === 'x';
          items.push(
            `<li class="task-item"><input type="checkbox" disabled${checked ? ' checked' : ''} /> ${renderInlineMarkdown(task[2]!, assets)}</li>`,
          );
        } else {
          items.push(`<li>${renderInlineMarkdown(rawItem, assets)}</li>`);
        }
        i += 1;
      }
      htmlParts.push(`<ul>${items.join('')}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i]!)) {
        const rawItem = lines[i]!.replace(/^\s*\d+\.\s+/, '');
        items.push(`<li>${renderInlineMarkdown(rawItem, assets)}</li>`);
        i += 1;
      }
      htmlParts.push(`<ol>${items.join('')}</ol>`);
      continue;
    }

    // Paragraph
    const paraLines: string[] = [];
    while (
      i < lines.length &&
      lines[i]!.trim().length > 0 &&
      !/^(#{1,6}\s|`{3,}|~{3,}|>|\s*[-*+]\s|\s*\d+\.\s|\$\$)/.test(lines[i]!)
    ) {
      paraLines.push(lines[i]!);
      i += 1;
    }
    htmlParts.push(`<p>${renderInlineMarkdown(paraLines.join(' '), assets)}</p>`);
  }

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
      a { color: #1f2328; }
    }
  </style>
</head>
<body>
${htmlParts.join('\n')}
</body>
</html>`;
}
