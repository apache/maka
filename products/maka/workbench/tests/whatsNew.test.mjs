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

import assert from 'node:assert/strict';
import test from 'node:test';
import { createToastStore } from '../app/toastStore.ts';
import {
  computeWhatsNewModalScrollMaxHeight,
  computeWhatsNewTopRightLayout,
  resolveWhatsNewBannerPlacement,
  sanitizeWhatsNewExternalUrl,
  shouldShowWhatsNewFloatingCard,
  summarizeReleaseNotes,
  WHATS_NEW_FLOATING_COMPACT_RIGHT,
  WHATS_NEW_FLOATING_DEFAULT_TOP,
  WHATS_NEW_FLOATING_FALLBACK_WIDTH,
  WHATS_NEW_FLOATING_MAX_WIDTH,
  WHATS_NEW_FLOATING_MIN_TOP,
  WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT,
  WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT,
  WHATS_NEW_SIDEBAR_MIN_WIDTH,
  WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT,
} from '../app/whatsNewCore.ts';

test('sanitizeWhatsNewExternalUrl allows https URLs without credentials and rejects unsafe schemes', () => {
  assert.equal(
    sanitizeWhatsNewExternalUrl('https://github.com/apache/maka/releases/tag/v0.4.0-incubating'),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );
  assert.equal(sanitizeWhatsNewExternalUrl('http://github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('javascript:alert(1)'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('file:///etc/passwd'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('https://user:pass@github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl(' https://github.com/apache/maka '), null);
});

test('summarizeReleaseNotes extracts deduplicated highlights and skips headings and code fences', () => {
  const raw = [
    '## Highlights',
    '```sh',
    'curl -fsSL https://example.com/install.sh | sh',
    '```',
    '- Faster startup with [release notes](https://github.com/apache/maka/releases/tag/v0.4.0-incubating)',
    '- Faster startup with [release notes](https://github.com/apache/maka/releases/tag/v0.4.0-incubating)',
    '- Improved **PDF** preview',
  ].join('\n');
  assert.deepEqual(summarizeReleaseNotes(raw, 2), [
    'Faster startup with release notes',
    'Improved PDF preview',
  ]);
});

test('resolveWhatsNewBannerPlacement docks in sidebar when expanded and docked with sufficient room', () => {
  assert.equal(WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT, 540);
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 1280,
      windowHeight: 800,
      sidebarWidth: 256,
    }),
    'sidebar',
  );
  // Minimum resizable sidebar (192px) at the 540px height threshold stays docked.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 800,
      windowHeight: 540,
      sidebarWidth: 192,
    }),
    'sidebar',
  );
  // Exact boundary values dock cleanly.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 800,
      windowHeight: WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT,
      sidebarWidth: WHATS_NEW_SIDEBAR_MIN_WIDTH,
    }),
    'sidebar',
  );
  // Omitting sidebarWidth still docks when sidebar is visible and tall enough.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 1024,
      windowHeight: 640,
    }),
    'sidebar',
  );
});

test('resolveWhatsNewBannerPlacement falls back to top-right when sidebar is collapsed, narrow, or window is too short', () => {
  // Collapsed sidebar or narrow window where sidebar cannot dock.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: false,
      windowWidth: 1280,
      windowHeight: 800,
      sidebarWidth: 256,
    }),
    'top-right',
  );
  // Narrow window without docked sidebar.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: false,
      windowWidth: 640,
      windowHeight: 480,
      sidebarWidth: 256,
    }),
    'top-right',
  );
  // 480px minimum desktop height and 539px fall back to top-right so sidebar list keeps breathing room.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 800,
      windowHeight: 480,
      sidebarWidth: 256,
    }),
    'top-right',
  );
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 1280,
      windowHeight: WHATS_NEW_SIDEBAR_MIN_WINDOW_HEIGHT - 1,
      sidebarWidth: 256,
    }),
    'top-right',
  );
  // Sidebar narrower than minimum comfortable card width.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 1280,
      windowHeight: 800,
      sidebarWidth: WHATS_NEW_SIDEBAR_MIN_WIDTH - 1,
    }),
    'top-right',
  );
  // Non-finite or zero viewport dimensions safely fall back.
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 0,
      windowHeight: 800,
      sidebarWidth: 256,
    }),
    'top-right',
  );
  assert.equal(
    resolveWhatsNewBannerPlacement({
      sidebarDockedVisible: true,
      windowWidth: 1280,
      windowHeight: Number.NaN,
      sidebarWidth: 256,
    }),
    'top-right',
  );
});

test('computeWhatsNewTopRightLayout positions clear of title bar and respects viewport bounds', () => {
  // Default top offset matches macOS TOASTER_TOP (PANEL_INSET 8 + TITLE_BAR_HEIGHT 48 + 8 = 64).
  assert.equal(WHATS_NEW_FLOATING_DEFAULT_TOP, 64);

  // macOS inline title bar (TOASTER_TOP = 64, PANEL_INSET + 16 = 24).
  assert.deepEqual(
    computeWhatsNewTopRightLayout({
      windowWidth: 1280,
      windowHeight: 800,
      topOffset: 64,
      rightInset: 24,
    }),
    { top: 64, right: 24, width: WHATS_NEW_FLOATING_MAX_WIDTH },
  );

  // Windows/Linux top chrome bar (TOASTER_TOP = 82) with safe-area insets.
  assert.deepEqual(
    computeWhatsNewTopRightLayout({
      windowWidth: 1024,
      windowHeight: 768,
      topOffset: 82,
      rightInset: 24,
      safeTop: 10,
      safeRight: 6,
    }),
    { top: 92, right: 30, width: WHATS_NEW_FLOATING_MAX_WIDTH },
  );

  // Medium-narrow window shrinks width cleanly inside horizontal margins.
  const medium = computeWhatsNewTopRightLayout({
    windowWidth: 400,
    windowHeight: 640,
    topOffset: 64,
    rightInset: 24,
  });
  assert.deepEqual(medium, { top: 64, right: 24, width: 352 });
  assert.ok(medium.width + medium.right * 2 <= 400);

  // Compact narrow window (< 360px) tightens right inset and never overflows left edge.
  const compact = computeWhatsNewTopRightLayout({
    windowWidth: 320,
    windowHeight: 600,
    topOffset: 64,
    rightInset: 24,
  });
  assert.deepEqual(compact, {
    top: 64,
    right: WHATS_NEW_FLOATING_COMPACT_RIGHT,
    width: 296,
  });
  assert.ok(compact.width + compact.right * 2 <= 320);

  // Ultra-short windows clamp top offset so the floating card remains inside viewport.
  assert.equal(
    computeWhatsNewTopRightLayout({
      windowWidth: 640,
      windowHeight: 200,
      topOffset: 82,
      rightInset: 24,
    }).top,
    40,
  );
  assert.equal(
    computeWhatsNewTopRightLayout({
      windowWidth: 640,
      windowHeight: 120,
      topOffset: 82,
      rightInset: 24,
    }).top,
    WHATS_NEW_FLOATING_MIN_TOP,
  );

  // Degenerate zero viewport falls back safely to macOS TOASTER_TOP default (64).
  assert.deepEqual(
    computeWhatsNewTopRightLayout({
      windowWidth: 0,
      windowHeight: 0,
    }),
    { top: 64, right: 24, width: WHATS_NEW_FLOATING_FALLBACK_WIDTH },
  );
});

test('shouldShowWhatsNewFloatingCard yields to active toasts, open mobile drawers, and modals', () => {
  const base = {
    placement: 'top-right',
    bannerVisible: true,
    hasOpenModal: false,
    hasActiveToasts: false,
    mobileDrawerOpen: false,
  };

  assert.equal(shouldShowWhatsNewFloatingCard(base), true);
  assert.equal(shouldShowWhatsNewFloatingCard({ ...base, placement: 'sidebar' }), false);
  assert.equal(shouldShowWhatsNewFloatingCard({ ...base, bannerVisible: false }), false);
  assert.equal(shouldShowWhatsNewFloatingCard({ ...base, hasOpenModal: true }), false);
  assert.equal(shouldShowWhatsNewFloatingCard({ ...base, hasActiveToasts: true }), false);
  assert.equal(shouldShowWhatsNewFloatingCard({ ...base, mobileDrawerOpen: true }), false);

  // Live toast store lifecycle: floating card yields while toast is active and resumes once cleared.
  const store = createToastStore();
  let hasActiveToasts = store.snapshot().length > 0;
  const off = store.subscribe(() => {
    hasActiveToasts = store.snapshot().length > 0;
  });
  try {
    assert.equal(shouldShowWhatsNewFloatingCard({ ...base, hasActiveToasts }), true);
    const id = store.show({
      tone: 'danger',
      message: 'Connection interrupted',
      persistent: true,
    });
    assert.equal(hasActiveToasts, true);
    assert.equal(shouldShowWhatsNewFloatingCard({ ...base, hasActiveToasts }), false);
    store.dismiss(id);
    assert.equal(hasActiveToasts, false);
    assert.equal(shouldShowWhatsNewFloatingCard({ ...base, hasActiveToasts }), true);
  } finally {
    off();
    store.dispose();
  }
});

test('computeWhatsNewModalScrollMaxHeight expands for tall windows and stays strictly within budget on short windows', () => {
  // Tall desktop windows cap cleanly at 560px.
  assert.equal(computeWhatsNewModalScrollMaxHeight(1080), WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT);
  assert.equal(computeWhatsNewModalScrollMaxHeight(800), WHATS_NEW_MODAL_SCROLL_MAX_HEIGHT);

  // Intermediate desktop windows scale smoothly with safe chrome margin.
  assert.equal(computeWhatsNewModalScrollMaxHeight(720), 480);
  assert.equal(computeWhatsNewModalScrollMaxHeight(600), 360);
  assert.equal(computeWhatsNewModalScrollMaxHeight(480), 240);
  assert.equal(computeWhatsNewModalScrollMaxHeight(400), 160);

  // Short viewports (< 400px) never inflate past real remaining budget into header/footer.
  assert.equal(computeWhatsNewModalScrollMaxHeight(380), 140);
  assert.equal(computeWhatsNewModalScrollMaxHeight(320), 80);
  assert.equal(computeWhatsNewModalScrollMaxHeight(240), 0);
  assert.equal(computeWhatsNewModalScrollMaxHeight(200), 0);

  // Safe area and soft-keyboard insets strictly shrink scroll budget without exceeding remaining height.
  assert.equal(computeWhatsNewModalScrollMaxHeight(720, { safeTop: 20, safeBottom: 100 }), 360);
  assert.equal(computeWhatsNewModalScrollMaxHeight(600, { safeTop: 44, safeBottom: 260 }), 56);
  assert.equal(computeWhatsNewModalScrollMaxHeight(600, { safeTop: 44, safeBottom: 360 }), 0);

  // Non-positive or non-finite heights return the fallback height.
  assert.equal(computeWhatsNewModalScrollMaxHeight(0), WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT);
  assert.equal(computeWhatsNewModalScrollMaxHeight(-100), WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT);
  assert.equal(
    computeWhatsNewModalScrollMaxHeight(Number.NaN),
    WHATS_NEW_MODAL_SCROLL_FALLBACK_HEIGHT,
  );
});
