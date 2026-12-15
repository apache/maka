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

export type WhatsNewBannerPlacementInput = {
  /** Whether the left navigation sidebar is currently docked and visible on screen. */
  sidebarDockedVisible: boolean;
  /** Current viewport width in logical pixels. */
  windowWidth: number;
  /** Current viewport height in logical pixels. */
  windowHeight: number;
  /** Current sidebar width in logical pixels when known. */
  sidebarWidth?: number;
};

export const WHATS_NEW_SIDEBAR_MIN_WIDTH = 180;
export const WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT = 540;

export const WHATS_NEW_FLOATING_MAX_WIDTH = 356;
export const WHATS_NEW_FLOATING_FALLBACK_WIDTH = 260;
/** Matches macOS TOASTER_TOP (PANEL_INSET 8 + TITLE_BAR_HEIGHT 48 + 8). */
export const WHATS_NEW_FLOATING_DEFAULT_TOP = 64;
export const WHATS_NEW_FLOATING_DEFAULT_RIGHT = 24;
export const WHATS_NEW_FLOATING_COMPACT_RIGHT = 12;
export const WHATS_NEW_FLOATING_COMPACT_BREAKPOINT = 360;
export const WHATS_NEW_FLOATING_MIN_TOP = 8;
export const WHATS_NEW_FLOATING_HEIGHT_RESERVE = 160;

export const WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT = 160;
export const WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT = 560;
export const WHATS_NEW_MODAL_CHROME_RESERVE = 240;

export function resolveWhatsNewBannerPlacement(
  input: WhatsNewBannerPlacementInput,
): WhatsNewBannerPlacement {
  if (!input.sidebarDockedVisible) return 'top-right';
  if (!Number.isFinite(input.windowWidth) || input.windowWidth <= 0) return 'top-right';
  if (
    !Number.isFinite(input.windowHeight) ||
    input.windowHeight < WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT
  ) {
    return 'top-right';
  }
  if (
    input.sidebarWidth !== undefined &&
    (!Number.isFinite(input.sidebarWidth) || input.sidebarWidth < WHATS_NEW_SIDEBAR_MIN_WIDTH)
  ) {
    return 'top-right';
  }
  return 'sidebar';
}

export type WhatsNewTopRightLayoutInput = {
  windowWidth: number;
  windowHeight: number;
  /** Base top offset clear of title bar and panel header (e.g. TOASTER_TOP). */
  topOffset?: number;
  /** Base right inset (e.g. PANEL_INSET + 16). */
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

export type WhatsNewFloatingVisibilityInput = {
  placement: WhatsNewBannerPlacement;
  bannerVisible: boolean;
  hasOpenModal: boolean;
  hasActiveToasts: boolean;
  mobileDrawerOpen: boolean;
};

/**
 * Top-right fallback card yields to open modals, active toasts (such as connection warnings
 * with Retry actions), and open compact/mobile navigation drawers.
 */
export function shouldShowWhatsNewFloatingCard(input: WhatsNewFloatingVisibilityInput): boolean {
  return (
    input.placement === 'top-right' &&
    input.bannerVisible &&
    !input.hasOpenModal &&
    !input.hasActiveToasts &&
    !input.mobileDrawerOpen
  );
}

export function computeWhatsNewModalScrollMaxHeight(
  windowHeight: number,
  options?: { safeTop?: number; safeBottom?: number },
): number {
  if (!Number.isFinite(windowHeight) || windowHeight <= 0) {
    return WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT;
  }
  const safeTop = Math.max(
    0,
    Number.isFinite(options?.safeTop) ? Math.round(options!.safeTop!) : 0,
  );
  const safeBottom = Math.max(
    0,
    Number.isFinite(options?.safeBottom) ? Math.round(options!.safeBottom!) : 0,
  );
  const available = Math.floor(
    windowHeight - WHATS_NEW_MODAL_CHROME_RESERVE - safeTop - safeBottom,
  );
  return Math.max(0, Math.min(WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT, available));
}
