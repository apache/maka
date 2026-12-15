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

const CONTROL_CHARS_RE = /[\u0000-\u001f\u007f]+/g;

function stripInlineMarkdown(line: string): string {
  return line
    .replace(CONTROL_CHARS_RE, ' ')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(INLINE_CODE_RE, '$1')
    .replace(/(\*\*|__|\*|_)(.*?)\1/g, '$2')
    .replace(/\s+/g, ' ')
    .trim();
}

export function summarizeReleaseNotes(raw: string | null | undefined, maxItems = 2): string[] {
  if (typeof raw !== 'string' || !raw.trim() || maxItems <= 0) return [];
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
    if (!cleaned || seen.has(cleaned)) continue;
    seen.add(cleaned);
    if (bulletMatch) {
      bullets.push(cleaned);
      if (bullets.length >= maxItems) return bullets;
    } else if (paragraphs.length < maxItems) {
      paragraphs.push(cleaned);
    }
  }
  return bullets.length > 0 ? bullets : paragraphs.slice(0, maxItems);
}

export type PreUpdateHighlightSource = {
  highlights?: string | null;
};

/**
 * Extracts pre-update preview highlights from an available update's `highlights` field.
 * Visual ellipsis truncation is handled natively by `numberOfLines: 1` + `textOverflow: 'ellipsis'`.
 */
export function extractPreUpdateHighlights(
  source: PreUpdateHighlightSource | null | undefined,
  maxItems = 3,
): string[] {
  if (!source) return [];
  return summarizeReleaseNotes(source.highlights, maxItems);
}

const GITHUB_RELEASE_TAG_PATH_RE = /^\/[^/]+\/[^/]+\/releases\/tag\/([^/]+)\/?$/;
const ROLLING_RELEASE_TAGS = new Set(['nightly', 'nightly-previous', 'latest']);

function isReleaseTagPinnedToVersion(tag: string, version: string): boolean {
  const trimmedTag = tag.trim();
  const normalizedVersion = version.trim().replace(/^v/i, '');
  if (!trimmedTag || !normalizedVersion) return false;
  if (ROLLING_RELEASE_TAGS.has(trimmedTag.toLowerCase())) return false;
  const normalizedTag = trimmedTag.replace(/^v/i, '');
  if (normalizedTag === normalizedVersion) return true;
  if (!normalizedVersion.includes('-') && normalizedTag === `${normalizedVersion}-incubating`) {
    return true;
  }
  return false;
}

export type PreUpdateReleaseUrlSource = {
  version?: string | null;
  releaseUrl?: string | null;
};

/**
 * Returns a safe external release notes URL only when it is pinned to an immutable
 * release tag matching the offered `version`. Rolling tags (such as `nightly`,
 * `nightly-previous`, or `/releases/latest`) and mismatched tags return `null`
 * so the action never opens a different release than the one ready to install.
 */
export function extractPreUpdateReleaseUrl(
  source: PreUpdateReleaseUrlSource | null | undefined,
): string | null {
  const safe = sanitizeWhatsNewExternalUrl(source?.releaseUrl);
  if (!safe) return null;
  const version = typeof source?.version === 'string' ? source.version.trim() : '';
  if (!version) return null;
  try {
    const parsed = new URL(safe);
    const match = GITHUB_RELEASE_TAG_PATH_RE.exec(parsed.pathname);
    if (!match) return null;
    const tag = decodeURIComponent(match[1]!);
    return isReleaseTagPinnedToVersion(tag, version) ? safe : null;
  } catch {
    return null;
  }
}

export async function openSafeWhatsNewUrl(
  rawUrl: string | null | undefined,
  deps: {
    open: (url: string) => Promise<{ opened: boolean }>;
    onFailure: (reason?: unknown) => void;
  },
): Promise<boolean> {
  const safe = sanitizeWhatsNewExternalUrl(rawUrl);
  if (!safe) return false;
  try {
    const result = await deps.open(safe);
    if (!result?.opened) {
      deps.onFailure();
      return false;
    }
    return true;
  } catch (reason) {
    deps.onFailure(reason);
    return false;
  }
}
