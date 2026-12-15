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

function stripInlineMarkdown(line: string): string {
  return line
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
    if (!cleaned) continue;
    const clipped = cleaned.length > 110 ? cleaned.slice(0, 107).trimEnd() + '…' : cleaned;
    if (seen.has(clipped)) continue;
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

export type WhatsNewBannerPlacement = 'sidebar' | 'top-right';

/** Minimum scrollable list height preserved above the docked sidebar card (~3 rows). */
export const WHATS_NEW_SIDEBAR_MIN_LIST_HEIGHT = 96;
/** Initial vertical footprint (card + 8pt flex gap) before the card's first onLayout. */
export const WHATS_NEW_SIDEBAR_CARD_ESTIMATE = 116;
export const WHATS_NEW_SIDEBAR_DOCK_GAP = 8;

export const WHATS_NEW_FLOATING_MAX_WIDTH = 356;
export const WHATS_NEW_FLOATING_FALLBACK_WIDTH = 260;
/** Matches macOS TOASTER_TOP (PANEL_INSET 8 + TITLE_BAR_HEIGHT 48 + 8). */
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
export function canDockWhatsNewInSidebar(
  availableHeight: number | null | undefined,
  measuredCardHeight = 0,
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
  return (
    availableHeight >=
    WHATS_NEW_SIDEBAR_MIN_LIST_HEIGHT + Math.max(WHATS_NEW_SIDEBAR_CARD_ESTIMATE, cardFootprint)
  );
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
