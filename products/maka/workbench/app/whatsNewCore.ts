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

const INLINE_CODE_RE = /\x60([^\x60]+)\x60/g;
const CODE_FENCE = '\x60\x60\x60';

export function sanitizeWhatsNewExternalUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length !== raw.length) return null;
  for (let i = 0; i < trimmed.length; i++) {
    const code = trimmed.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f) return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'https:') return null;
    if (!parsed.hostname || parsed.username || parsed.password) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

const DEFAULT_HIGHLIGHT_MAX_LENGTH = 110;
const CONTROL_CHARS_RE = /[\u0000-\u001f\u007f]+/g;
const MANIFEST_BOILERPLATE_PATTERNS = [
  /^Unofficial developer nightly build\s+\S+(?:\s+\([0-9a-f]{7,40}\))?\.?\s*Not an official Apache Software Foundation release\.?$/i,
  /^Apache Maka\s+\S+(?:\s+\(incubating\))?\s+\([0-9a-f]{7,40}\)\.?$/i,
];
const graphemeSegmenter =
  typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
    : null;

function stripInlineMarkdown(line: string): string {
  return line
    .replace(CONTROL_CHARS_RE, ' ')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(INLINE_CODE_RE, '$1')
    .replace(/(\*\*|__|\*|_)(.*?)\1/g, '$2')
    .replace(/\s+/g, ' ')
    .trim();
}

function splitGraphemes(text: string): string[] {
  if (graphemeSegmenter) {
    const out: string[] = [];
    for (const { segment } of graphemeSegmenter.segment(text)) {
      out.push(segment);
    }
    return out;
  }
  return Array.from(text);
}

function clipHighlightLine(text: string, maxLength: number): string {
  if (maxLength <= 0) return '';
  const segments = splitGraphemes(text);
  if (segments.length <= maxLength && text.length <= maxLength) return text;
  if (maxLength <= 3) {
    let out = '';
    for (const seg of segments) {
      if (out.length + seg.length > maxLength) break;
      out += seg;
    }
    return out;
  }
  const target = maxLength - 3;
  let out = '';
  for (const seg of segments) {
    if (out.length + seg.length > target) break;
    out += seg;
  }
  const trimmed = out.trimEnd();
  return trimmed ? trimmed + '…' : '…';
}

function isManifestBoilerplateNotes(raw: string | null | undefined): boolean {
  if (typeof raw !== 'string') return true;
  const normalized = raw.replace(CONTROL_CHARS_RE, ' ').replace(/\s+/g, ' ').trim();
  if (!normalized) return true;
  return MANIFEST_BOILERPLATE_PATTERNS.some((pattern) => pattern.test(normalized));
}

export function summarizeReleaseNotes(
  raw: string | null | undefined,
  maxItems = 2,
  maxLineLength = DEFAULT_HIGHLIGHT_MAX_LENGTH,
): string[] {
  if (typeof raw !== 'string' || !raw.trim() || maxItems <= 0 || maxLineLength <= 0) return [];
  const bullets: string[] = [];
  const paragraphs: string[] = [];
  const seen = new Set<string>();
  let inFence = false;
  for (const rawLine of raw.replace(/\r\n?/g, '\n').split('\n')) {
    const line = rawLine.trim();
    if (line.startsWith(CODE_FENCE) || line.startsWith('~~~')) {
      inFence = !inFence;
      continue;
    }
    if (inFence || !line || line.startsWith('#') || line === '---' || line === '***') {
      continue;
    }
    const bulletMatch = /^(?:[-*+]|\d+\.)\s+(.+)$/.exec(line);
    const cleaned = stripInlineMarkdown(bulletMatch ? bulletMatch[1]! : line);
    if (!cleaned) continue;
    const clipped = clipHighlightLine(cleaned, maxLineLength);
    if (!clipped || seen.has(clipped)) continue;
    seen.add(clipped);
    if (bulletMatch) {
      bullets.push(clipped);
      if (bullets.length >= maxItems) return bullets;
    } else if (paragraphs.length < maxItems) {
      paragraphs.push(clipped);
    }
  }
  return bullets.length > 0 ? bullets : paragraphs.slice(0, maxItems);
}

export type PreUpdateHighlightSource = {
  highlights?: string | readonly string[] | null;
  notes?: string | null;
};

/**
 * Extracts concise pre-update preview highlights from an available update payload.
 * Prefers structured `highlights` (string array or Markdown string), falling back to
 * `summarizeReleaseNotes(notes, maxItems)` when `highlights` is empty or absent.
 */
export function extractPreUpdateHighlights(
  source: PreUpdateHighlightSource | null | undefined,
  maxItems = 3,
  maxLineLength = DEFAULT_HIGHLIGHT_MAX_LENGTH,
): string[] {
  if (!source || maxItems <= 0 || maxLineLength <= 0) return [];
  const rawHighlights = source.highlights;
  if (Array.isArray(rawHighlights)) {
    const items: string[] = [];
    const seen = new Set<string>();
    for (const entry of rawHighlights) {
      if (typeof entry !== 'string') continue;
      const flattened = entry.replace(/\r\n?|\n/g, ' ').trim();
      if (!flattened) continue;
      const withoutBullet = flattened.replace(/^(?:[-*+]|\d+\.)(?:\s+|$)/, '');
      const cleaned = stripInlineMarkdown(withoutBullet);
      if (!cleaned) continue;
      const clipped = clipHighlightLine(cleaned, maxLineLength);
      if (!clipped || seen.has(clipped)) continue;
      seen.add(clipped);
      items.push(clipped);
      if (items.length >= maxItems) return items;
    }
    if (items.length > 0) return items;
  } else if (typeof rawHighlights === 'string') {
    const fromHighlights = summarizeReleaseNotes(rawHighlights, maxItems, maxLineLength);
    if (fromHighlights.length > 0) return fromHighlights;
  }
  if (isManifestBoilerplateNotes(source.notes)) return [];
  return summarizeReleaseNotes(source.notes, maxItems, maxLineLength);
}

export function extractPreUpdateReleaseUrl(
  source: { releaseUrl?: string | null } | null | undefined,
): string | null {
  return sanitizeWhatsNewExternalUrl(source?.releaseUrl);
}
