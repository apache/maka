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
  escHtml,
  renderInlineMarkdown,
  renderMarkdownToHtml,
  sanitizeExportHref,
  type InlineMarkdownOptions,
} from '../../../shared/markdownHtml.ts';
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

export { sanitizeExportHref };

function safeJson<T>(raw: string): T | null {
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

const NOTE_ASSET_IMAGE_URI_RE = /^note-asset:\/\/[a-f0-9]{64}\.[a-z0-9]+$/i;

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
  const { body } = splitFrontmatter(options.markdown);
  const title = options.title || extractDocumentTitle(options.markdown, 'Untitled Note');
  const inlineOptions: InlineMarkdownOptions = {
    assetDataUris: options.assetDataUris,
    renderMathSvg: options.renderMathSvg,
    onImageAssetUri: options.onImageAssetUri,
    enableWikilinks: true,
  };

  const renderedBody = renderMarkdownToHtml(body, {
    ...inlineOptions,
    renderMermaidSvg: options.renderMermaidSvg,
    renderCustomFence: (lang, raw) => {
      if (lang === 'maka-callout') {
        const parsed = safeJson<CalloutBlockData>(raw);
        const tone = parsed?.tone ?? 'info';
        return `<aside class="callout callout-${escHtml(tone)}">${renderInlineMarkdown(parsed?.text ?? raw, inlineOptions)}</aside>`;
      }
      if (lang === 'maka-canvas') {
        const parsed = safeJson<CanvasBlockData>(raw);
        return parsed ? renderCanvasSvg(parsed) : '';
      }
      if (lang === 'maka-code-ref') {
        const parsed = safeJson<CodeRefBlockData>(raw);
        const refLabel = parsed
          ? `${parsed.path}:${parsed.startLine ?? 1}-${parsed.endLine ?? 40}`
          : raw;
        return `<div class="live-card"><strong>Code Reference:</strong> <code>${escHtml(refLabel)}</code></div>`;
      }
      if (lang === 'maka-web') {
        const parsed = safeJson<WebEmbedBlockData>(raw);
        if (!parsed?.url) return '';
        const safeHref = sanitizeExportHref(parsed.url);
        const label = escHtml(parsed.title || parsed.url);
        return safeHref
          ? `<div class="live-card"><a href="${escHtml(safeHref)}">${label}</a></div>`
          : `<div class="live-card">${label}</div>`;
      }
      if (lang === 'maka-video') {
        const parsed = safeJson<VideoBlockData>(raw);
        if (!parsed) return '';
        const markers = (parsed.markers ?? [])
          .map((m) => `<li><code>@${formatTimestamp(m.time)}</code> ${escHtml(m.label)}</li>`)
          .join('');
        return `<div class="live-card"><strong>Video:</strong> ${escHtml(parsed.title || parsed.src)}${markers ? `<ul>${markers}</ul>` : ''}</div>`;
      }
      return null;
    },
  });

  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:;" />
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
