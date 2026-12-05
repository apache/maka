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

import type { RichNodeJSON } from 'nsh/base';

export interface VideoMarker {
  time: number;
  label: string;
}

export interface VideoBlockData {
  src: string;
  title?: string;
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

export type NoteStatus = 'todo' | 'in-progress' | 'done';

export interface NoteFrontmatterMeta {
  title?: string;
  status: NoteStatus;
  tags: string[];
  priority?: string;
}

export interface OutlineHeading {
  level: number;
  text: string;
  index: number;
}

export interface SplitFrontmatter {
  frontmatter: string | null;
  body: string;
}

const FRONTMATTER_RE = /^(---\r?\n[\s\S]*?\r?\n---\r?\n?)/;

export function splitFrontmatter(raw: string): SplitFrontmatter {
  const match = FRONTMATTER_RE.exec(raw);
  if (!match) return { frontmatter: null, body: raw };
  return {
    frontmatter: match[1],
    body: raw.slice(match[1].length),
  };
}

export function joinFrontmatter(frontmatter: string | null, body: string): string {
  if (!frontmatter) return body;
  const sep = frontmatter.endsWith('\n') ? '' : '\n';
  return frontmatter + sep + body;
}

export function parseFrontmatterMeta(raw: string): NoteFrontmatterMeta {
  const { frontmatter } = splitFrontmatter(raw);
  const meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
  if (!frontmatter) return meta;

  const titleMatch = /^title:\s*["']?(.+?)["']?\s*$/m.exec(frontmatter);
  if (titleMatch?.[1]?.trim()) meta.title = titleMatch[1].trim();

  const statusMatch = /^status:\s*["']?([a-zA-Z_-]+)["']?\s*$/m.exec(frontmatter);
  const rawStatus = statusMatch?.[1]?.toLowerCase();
  if (rawStatus === 'done' || rawStatus === 'completed') meta.status = 'done';
  else if (rawStatus === 'in-progress' || rawStatus === 'in_progress' || rawStatus === 'doing') {
    meta.status = 'in-progress';
  }

  const priorityMatch = /^priority:\s*["']?(.+?)["']?\s*$/m.exec(frontmatter);
  if (priorityMatch?.[1]?.trim()) meta.priority = priorityMatch[1].trim();

  const tagsMatch = /^tags:\s*\[([^\]]*)\]\s*$/m.exec(frontmatter);
  if (tagsMatch?.[1]) {
    meta.tags = tagsMatch[1]
      .split(',')
      .map((t) => t.trim().replace(/^["']|["']$/g, ''))
      .filter(Boolean);
  }
  return meta;
}

export function updateFrontmatterStatus(raw: string, nextStatus: NoteStatus): string {
  const { frontmatter, body } = splitFrontmatter(raw);
  if (!frontmatter) {
    return `---\nstatus: ${nextStatus}\n---\n${body}`;
  }
  if (/^status:/m.test(frontmatter)) {
    return joinFrontmatter(frontmatter.replace(/^status:.*$/m, `status: ${nextStatus}`), body);
  }
  const updated = frontmatter.replace(/\r?\n---\r?\n?$/, `\nstatus: ${nextStatus}\n---\n`);
  return joinFrontmatter(updated, body);
}

/**
 * Extract a clean document title, skipping YAML frontmatter and fenced code blocks
 * so live blocks (e.g. maka-spec) never leak into tab or list titles.
 */
export function extractDocumentTitle(markdown: string, fallback: string): string {
  const { frontmatter, body } = splitFrontmatter(markdown);
  if (frontmatter) {
    const fmTitle = /^title:\s*["']?(.+?)["']?\s*$/m.exec(frontmatter);
    if (fmTitle?.[1]?.trim()) return fmTitle[1].trim();
  }

  let inFence = false;
  let firstProse: string | null = null;
  for (const rawLine of body.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      inFence = !inFence;
      continue;
    }
    if (inFence || !trimmed) continue;
    const h1 = /^#\s+(.+)$/.exec(trimmed);
    if (h1?.[1]?.trim()) return h1[1].trim().slice(0, 80);
    if (!firstProse) {
      const cleaned = trimmed
        .replace(/^#+\s*/, '')
        .replace(/^[-*+]\s+(?:\[[ xX]\]\s+)?/, '')
        .trim();
      if (cleaned) firstProse = cleaned.slice(0, 60);
    }
  }
  return firstProse || fallback;
}

/** Extract unique [[Wiki Link]] target names outside fenced code blocks. */
export function extractWikiLinks(markdown: string): string[] {
  const { body } = splitFrontmatter(markdown);
  const found = new Set<string>();
  let inFence = false;
  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const re = /\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]/g;
    let match: RegExpExecArray | null;
    while ((match = re.exec(line)) !== null) {
      const target = match[1]?.trim();
      if (target) found.add(target);
    }
  }
  return [...found];
}

export function extractOutline(doc: RichNodeJSON): OutlineHeading[] {
  const headings: OutlineHeading[] = [];
  const walk = (node: RichNodeJSON) => {
    if (node.type === 'heading') {
      const level = typeof node.attrs?.level === 'number' ? node.attrs.level : 1;
      const text = collectText(node).trim();
      if (text) headings.push({ level, text, index: headings.length });
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) walk(child);
    }
  };
  walk(doc);
  return headings;
}

function collectText(node: RichNodeJSON): string {
  if (typeof node.text === 'string') return node.text;
  if (!Array.isArray(node.content)) return '';
  return node.content.map(collectText).join('');
}

export function parseVideoData(raw: string): VideoBlockData {
  try {
    const parsed = JSON.parse(raw) as Partial<VideoBlockData>;
    const markers = Array.isArray(parsed.markers)
      ? parsed.markers
          .filter(
            (m): m is VideoMarker =>
              typeof m === 'object' &&
              m !== null &&
              typeof m.time === 'number' &&
              Number.isFinite(m.time) &&
              typeof m.label === 'string',
          )
          .sort((a, b) => a.time - b.time)
      : [];
    return {
      src: typeof parsed.src === 'string' ? parsed.src : '',
      title: typeof parsed.title === 'string' ? parsed.title : undefined,
      markers,
    };
  } catch {
    return { src: raw.trim(), markers: [] };
  }
}

export function parseCalloutData(raw: string): CalloutBlockData {
  try {
    const parsed = JSON.parse(raw) as Partial<CalloutBlockData>;
    const tone = parsed.tone === 'warning' || parsed.tone === 'success' ? parsed.tone : 'info';
    return { tone, text: typeof parsed.text === 'string' ? parsed.text : '' };
  } catch {
    return { tone: 'info', text: raw.trim() };
  }
}

export function parseCodeRefData(raw: string): CodeRefBlockData {
  try {
    const parsed = JSON.parse(raw) as Partial<CodeRefBlockData>;
    return {
      path: typeof parsed.path === 'string' ? parsed.path : '',
      startLine: typeof parsed.startLine === 'number' ? parsed.startLine : undefined,
      endLine: typeof parsed.endLine === 'number' ? parsed.endLine : undefined,
      label: typeof parsed.label === 'string' ? parsed.label : undefined,
    };
  } catch {
    return { path: raw.trim() };
  }
}

export function parseCanvasData(raw: string): CanvasBlockData {
  try {
    const parsed = JSON.parse(raw) as Partial<CanvasBlockData>;
    const strokes = Array.isArray(parsed.strokes)
      ? parsed.strokes.filter(
          (s): s is CanvasStroke =>
            typeof s === 'object' &&
            s !== null &&
            typeof s.color === 'string' &&
            Array.isArray(s.points),
        )
      : [];
    return {
      title: typeof parsed.title === 'string' ? parsed.title : undefined,
      strokes,
    };
  } catch {
    return { strokes: [] };
  }
}

export function parseWebEmbedData(raw: string): WebEmbedBlockData {
  try {
    const parsed = JSON.parse(raw) as Partial<WebEmbedBlockData>;
    return {
      url: typeof parsed.url === 'string' ? parsed.url : '',
      title: typeof parsed.title === 'string' ? parsed.title : undefined,
    };
  } catch {
    return { url: raw.trim() };
  }
}

export function hydrateLiveBlocks(doc: RichNodeJSON): RichNodeJSON {
  if (!Array.isArray(doc.content)) return doc;
  let changed = false;
  const content = doc.content.map((child) => {
    if (child.type === 'codeBlock') {
      const lang = typeof child.attrs?.language === 'string' ? child.attrs.language.trim() : '';
      const raw = collectText(child);
      if (lang === 'maka-video') {
        changed = true;
        const data = parseVideoData(raw);
        return {
          type: 'makaVideo',
          attrs: {
            src: data.src,
            title: data.title ?? '',
            markersJson: JSON.stringify(data.markers),
          },
        } satisfies RichNodeJSON;
      }
      if (lang === 'maka-spec') {
        changed = true;
        return {
          type: 'makaSpec',
          attrs: { source: raw },
        } satisfies RichNodeJSON;
      }
      if (lang === 'maka-callout') {
        changed = true;
        const data = parseCalloutData(raw);
        return {
          type: 'makaCallout',
          attrs: { tone: data.tone, text: data.text },
        } satisfies RichNodeJSON;
      }
      if (lang === 'maka-code-ref') {
        changed = true;
        const data = parseCodeRefData(raw);
        return {
          type: 'makaCodeRef',
          attrs: {
            path: data.path,
            startLine: data.startLine ?? 1,
            endLine: data.endLine ?? 25,
            label: data.label ?? '',
          },
        } satisfies RichNodeJSON;
      }
      if (lang === 'maka-canvas') {
        changed = true;
        const data = parseCanvasData(raw);
        return {
          type: 'makaCanvas',
          attrs: {
            title: data.title ?? '',
            strokesJson: JSON.stringify(data.strokes),
          },
        } satisfies RichNodeJSON;
      }
      if (lang === 'maka-web') {
        changed = true;
        const data = parseWebEmbedData(raw);
        return {
          type: 'makaWeb',
          attrs: {
            url: data.url,
            title: data.title ?? '',
          },
        } satisfies RichNodeJSON;
      }
    }
    const next = hydrateLiveBlocks(child);
    if (next !== child) changed = true;
    return next;
  });
  return changed ? { ...doc, content } : doc;
}

export function dehydrateLiveBlocks(doc: RichNodeJSON): RichNodeJSON {
  if (!Array.isArray(doc.content)) return doc;
  let changed = false;
  const content = doc.content.map((child) => {
    if (child.type === 'makaVideo') {
      changed = true;
      const src = typeof child.attrs?.src === 'string' ? child.attrs.src : '';
      const title = typeof child.attrs?.title === 'string' ? child.attrs.title : '';
      const markersRaw =
        typeof child.attrs?.markersJson === 'string' ? child.attrs.markersJson : '[]';
      let markers: VideoMarker[] = [];
      try {
        markers = JSON.parse(markersRaw) as VideoMarker[];
      } catch {
        markers = [];
      }
      const payload = JSON.stringify(
        { src, ...(title ? { title } : {}), ...(markers.length ? { markers } : {}) },
        null,
        2,
      );
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-video' },
        content: [{ type: 'text', text: payload }],
      } satisfies RichNodeJSON;
    }
    if (child.type === 'makaSpec') {
      changed = true;
      const source = typeof child.attrs?.source === 'string' ? child.attrs.source : '{}';
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-spec' },
        content: [{ type: 'text', text: source }],
      } satisfies RichNodeJSON;
    }
    if (child.type === 'makaCallout') {
      changed = true;
      const tone = typeof child.attrs?.tone === 'string' ? child.attrs.tone : 'info';
      const text = typeof child.attrs?.text === 'string' ? child.attrs.text : '';
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-callout' },
        content: [{ type: 'text', text: JSON.stringify({ tone, text }, null, 2) }],
      } satisfies RichNodeJSON;
    }
    if (child.type === 'makaCodeRef') {
      changed = true;
      const path = typeof child.attrs?.path === 'string' ? child.attrs.path : '';
      const startLine = typeof child.attrs?.startLine === 'number' ? child.attrs.startLine : 1;
      const endLine = typeof child.attrs?.endLine === 'number' ? child.attrs.endLine : 25;
      const label = typeof child.attrs?.label === 'string' ? child.attrs.label : '';
      const payload = JSON.stringify(
        { path, startLine, endLine, ...(label ? { label } : {}) },
        null,
        2,
      );
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-code-ref' },
        content: [{ type: 'text', text: payload }],
      } satisfies RichNodeJSON;
    }
    if (child.type === 'makaCanvas') {
      changed = true;
      const title = typeof child.attrs?.title === 'string' ? child.attrs.title : '';
      const strokesRaw =
        typeof child.attrs?.strokesJson === 'string' ? child.attrs.strokesJson : '[]';
      let strokes: CanvasStroke[] = [];
      try {
        strokes = JSON.parse(strokesRaw) as CanvasStroke[];
      } catch {
        strokes = [];
      }
      const payload = JSON.stringify({ ...(title ? { title } : {}), strokes }, null, 2);
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-canvas' },
        content: [{ type: 'text', text: payload }],
      } satisfies RichNodeJSON;
    }
    if (child.type === 'makaWeb') {
      changed = true;
      const url = typeof child.attrs?.url === 'string' ? child.attrs.url : '';
      const title = typeof child.attrs?.title === 'string' ? child.attrs.title : '';
      const payload = JSON.stringify({ url, ...(title ? { title } : {}) }, null, 2);
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-web' },
        content: [{ type: 'text', text: payload }],
      } satisfies RichNodeJSON;
    }
    const next = dehydrateLiveBlocks(child);
    if (next !== child) changed = true;
    return next;
  });
  return changed ? { ...doc, content } : doc;
}

export function formatTimestamp(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(s / 60);
  const secs = s % 60;
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

export const DEFAULT_SPEC_TEMPLATE = JSON.stringify(
  {
    root: 'card',
    elements: {
      card: {
        type: 'Card',
        props: { title: 'Live Metrics' },
        children: ['row'],
      },
      row: {
        type: 'Grid',
        props: { columns: 2, gap: 'sm' },
        children: ['m1', 'm2'],
      },
      m1: {
        type: 'Metric',
        props: { label: 'Latency p95', value: '18ms', trend: 'down', change: '-24%' },
      },
      m2: {
        type: 'Metric',
        props: { label: 'Throughput', value: '4.2k/s', trend: 'up', change: '+12%' },
      },
    },
  },
  null,
  2,
);
