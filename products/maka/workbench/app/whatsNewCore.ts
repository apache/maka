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
  negotiateLocale,
  normalizeLocaleTag,
  SUPPORTED_LOCALES,
} from '../../../../packages/plugin-sdk/src/i18n.ts';
import { allocateSidebarSectionHeights, type SidebarSectionInput } from './bakaWorkbenchCore.ts';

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

export type LocalizedHighlightsMap = Readonly<Record<string, string>>;

function lookupLocalizedEntry(
  localized: LocalizedHighlightsMap | null | undefined,
  targetTag: string,
): string | null {
  if (!localized || typeof localized !== 'object') return null;
  const direct = localized[targetTag];
  if (typeof direct === 'string' && direct.trim()) return direct.trim();
  const targetLower = targetTag.toLowerCase();
  for (const [key, value] of Object.entries(localized)) {
    if (typeof value !== 'string') continue;
    const trimmed = value.trim();
    if (!trimmed) continue;
    const normalized = normalizeLocaleTag(key);
    if (normalized && normalized.toLowerCase() === targetLower) {
      return trimmed;
    }
  }
  return null;
}

const SECONDARY_FALLBACKS_BY_LOCALE = new Map(
  SUPPORTED_LOCALES.map((entry) => [entry.tag, entry.fallbacks.filter((tag) => tag !== 'en')]),
);

/**
 * Selects the localized release highlights matching `locale` (negotiated via
 * `@maka-agent/plugin-sdk`'s `negotiateLocale`), falling back through the
 * locale's non-English fallback chain before defaulting to `fallback` (English `highlights`).
 */
export function resolveLocalizedHighlights(
  fallback: string | null | undefined,
  highlightsLocalized: LocalizedHighlightsMap | null | undefined,
  locale?: string | null,
): string | null {
  const trimmedFallback = typeof fallback === 'string' && fallback.trim() ? fallback.trim() : null;
  if (highlightsLocalized && typeof locale === 'string' && locale.trim()) {
    const negotiated = negotiateLocale(locale);
    const matched = lookupLocalizedEntry(highlightsLocalized, negotiated);
    if (matched) return matched;
    for (const fallbackTag of SECONDARY_FALLBACKS_BY_LOCALE.get(negotiated) ?? []) {
      const fallbackMatch = lookupLocalizedEntry(highlightsLocalized, fallbackTag);
      if (fallbackMatch) return fallbackMatch;
    }
  }
  return trimmedFallback;
}

export type WhatsNewNotesSource = {
  notes?: string | null;
  highlightsLocalized?: LocalizedHighlightsMap | null;
};

/**
 * Resolves post-update What's New notes for the active UI locale, falling back to English `notes`.
 */
export function resolveWhatsNewNotes(
  source: WhatsNewNotesSource | null | undefined,
  locale?: string | null,
): string | null {
  if (!source) return null;
  return resolveLocalizedHighlights(source.notes, source.highlightsLocalized, locale);
}

export type PreUpdateHighlightSource = {
  highlights?: string | null;
  highlightsLocalized?: LocalizedHighlightsMap | null;
};

/**
 * Extracts pre-update preview highlights from an available update's `highlights` /
 * `highlightsLocalized` fields for the active UI locale.
 * Visual ellipsis truncation is handled natively by `numberOfLines: 1` + `textOverflow: 'ellipsis'`.
 */
export function extractPreUpdateHighlights(
  source: PreUpdateHighlightSource | null | undefined,
  maxItems = 3,
  locale?: string | null,
): string[] {
  if (!source) return [];
  const text = resolveLocalizedHighlights(source.highlights, source.highlightsLocalized, locale);
  return summarizeReleaseNotes(text, maxItems);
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

export type WhatsNewBannerPlacement = 'sidebar' | 'top-right';

/** Minimum scrollable list height preserved above the docked sidebar card (~3 rows). */
export const WHATS_NEW_SIDEBAR_MIN_LIST_HEIGHT = 96;
/** Initial vertical footprint (card + 8pt flex gap) before the card's first onLayout. */
export const WHATS_NEW_SIDEBAR_CARD_ESTIMATE = 116;
export const WHATS_NEW_SIDEBAR_DOCK_GAP = 8;

export const WHATS_NEW_FLOATING_MAX_WIDTH = 356;
export const WHATS_NEW_FLOATING_FALLBACK_WIDTH = 260;
export const WHATS_NEW_FLOATING_DEFAULT_TOP = 64;
export const WHATS_NEW_FLOATING_DEFAULT_RIGHT = 24;
export const WHATS_NEW_FLOATING_COMPACT_RIGHT = 12;
export const WHATS_NEW_FLOATING_COMPACT_BREAKPOINT = 360;
export const WHATS_NEW_FLOATING_MIN_TOP = 8;
export const WHATS_NEW_FLOATING_HEIGHT_RESERVE = 160;

/**
 * Decides from the measured flexible list+dock container height whether docking leaves enough
 * room for the scrollable list without overflowing the fixed sidebar footer.
 */
export type WhatsNewSidebarSectionLayout = {
  sectionGap: number;
  tasks: SidebarSectionInput;
  rooms: SidebarSectionInput;
  chats: SidebarSectionInput;
};

export function canDockWhatsNewInSidebar(
  availableHeight: number | null | undefined,
  measuredCardHeight = 0,
  sectionLayout?: WhatsNewSidebarSectionLayout | null,
): boolean {
  if (
    typeof availableHeight !== 'number' ||
    !Number.isFinite(availableHeight) ||
    availableHeight <= 0
  ) {
    return false;
  }
  const cardFootprint =
    Number.isFinite(measuredCardHeight) && measuredCardHeight > 0
      ? Math.ceil(measuredCardHeight) + WHATS_NEW_SIDEBAR_DOCK_GAP
      : WHATS_NEW_SIDEBAR_CARD_ESTIMATE;
  const reservedCard = Math.max(WHATS_NEW_SIDEBAR_CARD_ESTIMATE, cardFootprint);
  const remaining = availableHeight - reservedCard;
  if (!sectionLayout) {
    return remaining >= WHATS_NEW_SIDEBAR_MIN_LIST_HEIGHT;
  }
  if (remaining <= 0) return false;
  const allocated = allocateSidebarSectionHeights({
    availableHeight: remaining,
    ...sectionLayout,
  });
  const hasUsableBody = (section: SidebarSectionInput, got: number, minRows: number) => {
    if (!section.visible || !section.expanded || section.contentHeight <= 0) return true;
    const needed = Math.min(Math.ceil(section.contentHeight), section.headerHeight * minRows);
    return got >= needed;
  };
  if (!hasUsableBody(sectionLayout.tasks, allocated.tasks, 2)) return false;
  if (!hasUsableBody(sectionLayout.rooms, allocated.rooms, 1)) return false;
  if (!hasUsableBody(sectionLayout.chats, allocated.chats, 2)) return false;
  const keys = ['tasks', 'rooms', 'chats'] as const;
  const totalNeed = keys.reduce(
    (sum, key) =>
      sectionLayout[key].visible && sectionLayout[key].expanded
        ? sum + Math.ceil(sectionLayout[key].contentHeight)
        : sum,
    0,
  );
  if (totalNeed === 0) return true;
  const totalGot = allocated.tasks + allocated.rooms + allocated.chats;
  return totalGot >= Math.min(totalNeed, WHATS_NEW_SIDEBAR_MIN_LIST_HEIGHT);
}

export type WhatsNewTopRightLayoutInput = {
  windowWidth: number;
  windowHeight: number;
  topOffset?: number;
  rightInset?: number;
  safeTop?: number;
  safeRight?: number;
};

export type WhatsNewTopRightLayout = {
  top: number;
  right: number;
  width: number;
};

export function computeWhatsNewTopRightLayout(
  input: WhatsNewTopRightLayoutInput,
): WhatsNewTopRightLayout {
  const safeTop = Math.max(0, Number.isFinite(input.safeTop) ? Math.round(input.safeTop!) : 0);
  const safeRight = Math.max(
    0,
    Number.isFinite(input.safeRight) ? Math.round(input.safeRight!) : 0,
  );
  const baseTop = Math.max(
    0,
    Number.isFinite(input.topOffset)
      ? Math.round(input.topOffset!)
      : WHATS_NEW_FLOATING_DEFAULT_TOP,
  );
  const baseRight = Math.max(
    0,
    Number.isFinite(input.rightInset)
      ? Math.round(input.rightInset!)
      : WHATS_NEW_FLOATING_DEFAULT_RIGHT,
  );

  const windowWidth = Number.isFinite(input.windowWidth) ? input.windowWidth : 0;
  const windowHeight = Number.isFinite(input.windowHeight) ? input.windowHeight : 0;

  const desiredTop = baseTop + safeTop;
  const top =
    windowHeight > 0
      ? Math.min(
          desiredTop,
          Math.max(
            WHATS_NEW_FLOATING_MIN_TOP,
            Math.floor(windowHeight - WHATS_NEW_FLOATING_HEIGHT_RESERVE),
          ),
        )
      : desiredTop;

  const desiredRight = baseRight + safeRight;
  const right =
    windowWidth > 0 && windowWidth < WHATS_NEW_FLOATING_COMPACT_BREAKPOINT
      ? Math.min(desiredRight, WHATS_NEW_FLOATING_COMPACT_RIGHT + safeRight)
      : desiredRight;

  const width =
    windowWidth > 0
      ? Math.min(WHATS_NEW_FLOATING_MAX_WIDTH, Math.max(0, Math.floor(windowWidth - right * 2)))
      : WHATS_NEW_FLOATING_FALLBACK_WIDTH;

  return { top, right, width };
}
