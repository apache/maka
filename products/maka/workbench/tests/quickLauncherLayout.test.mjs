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
import {
  QUICK_LAUNCHER_MAX_HEIGHT,
  QUICK_LAUNCHER_MAX_LIST_HEIGHT,
  QUICK_LAUNCHER_PREVIEW_TEXT_WITH_IMAGE_MAX_HEIGHT,
  QUICK_LAUNCHER_WIDTH,
  quickLauncherSplitRowLayout,
  quickLauncherWindowBounds,
  quickPreviewTextScrollStyle,
} from '../app/quick-launcher-layout.ts';

test('quickLauncherWindowBounds caps popup window height at QUICK_LAUNCHER_MAX_HEIGHT', () => {
  const bounds = quickLauncherWindowBounds();
  assert.deepEqual(bounds.defaultSize, { width: QUICK_LAUNCHER_WIDTH, height: 400 });
  assert.deepEqual(bounds.maxSize, {
    width: QUICK_LAUNCHER_WIDTH,
    height: QUICK_LAUNCHER_MAX_HEIGHT,
  });
});

test('quickLauncherSplitRowLayout locks row height to MAX_LIST_HEIGHT when preview pane is active', () => {
  assert.deepEqual(
    quickLauncherSplitRowLayout({
      hasPreview: true,
      menuOpen: false,
      actionCount: 0,
      groupDividerCount: 0,
      menuRowMinHeight: 32,
    }),
    {
      flexDirection: 'row',
      height: QUICK_LAUNCHER_MAX_LIST_HEIGHT,
      overflow: 'hidden',
    },
  );

  // Even when the action menu is open over a split view, height remains bounded at MAX_LIST_HEIGHT.
  assert.deepEqual(
    quickLauncherSplitRowLayout({
      hasPreview: true,
      menuOpen: true,
      actionCount: 12,
      groupDividerCount: 3,
      menuRowMinHeight: 32,
    }),
    {
      flexDirection: 'row',
      height: QUICK_LAUNCHER_MAX_LIST_HEIGHT,
      overflow: 'hidden',
    },
  );

  // Without a preview pane, single-column list stays content-sized with overlay minHeight only.
  assert.deepEqual(
    quickLauncherSplitRowLayout({
      hasPreview: false,
      menuOpen: false,
      actionCount: 3,
      groupDividerCount: 1,
      menuRowMinHeight: 32,
    }),
    {
      flexDirection: 'column',
      minHeight: 0,
    },
  );
  assert.deepEqual(
    quickLauncherSplitRowLayout({
      hasPreview: false,
      menuOpen: true,
      actionCount: 3,
      groupDividerCount: 1,
      menuRowMinHeight: 32,
    }),
    {
      flexDirection: 'column',
      minHeight: 3 * 32 + 64 + 9,
    },
  );
  // Overlay minHeight in single-column mode is still capped at MAX_LIST_HEIGHT.
  assert.deepEqual(
    quickLauncherSplitRowLayout({
      hasPreview: false,
      menuOpen: true,
      actionCount: 20,
      groupDividerCount: 4,
      menuRowMinHeight: 32,
    }),
    {
      flexDirection: 'column',
      minHeight: QUICK_LAUNCHER_MAX_LIST_HEIGHT,
    },
  );
});

test('quickPreviewTextScrollStyle uses bounded flex scrolling for text-only previews and fixed caption cap with images', () => {
  assert.deepEqual(quickPreviewTextScrollStyle(false), {
    flex: 1,
    minHeight: 0,
  });
  assert.deepEqual(quickPreviewTextScrollStyle(true), {
    maxHeight: QUICK_LAUNCHER_PREVIEW_TEXT_WITH_IMAGE_MAX_HEIGHT,
    flexShrink: 0,
  });
});
