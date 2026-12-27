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
  contrast,
  fontChoice,
  lookTokens,
  presetLooks,
  readLook,
  readThemeBlock,
  resolveSansFont,
  sameLook,
  unchanged,
  WINDOWS_DEFAULT_SANS_FONT,
  writeThemeBlock,
} from '../app/look.ts';
import {
  duplicateProjectNameCounts,
  MERGED_ADD_PROJECT_RESERVE,
  projectParentFolder,
  shouldMergeProjectsHeader,
} from '../app/sidebarHierarchyCore.ts';

test('resolveSansFont scopes Windows Noto stack strictly to Windows non-terminal surfaces', () => {
  // Non-Windows platforms and terminals preserve omitted font-sans = native system font (undefined).
  assert.equal(resolveSansFont(null, 'macos', 'mac'), undefined);
  assert.equal(resolveSansFont(null, 'linux', 'desktop'), undefined);
  assert.equal(resolveSansFont(null, 'ios', 'phone'), undefined);
  assert.equal(resolveSansFont(null, 'android', 'phone'), undefined);
  assert.equal(resolveSansFont(null, 'web', 'desktop'), undefined);
  assert.equal(resolveSansFont(null, 'windows', 'terminal'), undefined);

  // Windows graphical desktop uses the Windows default sans stack when font-sans is omitted.
  assert.equal(resolveSansFont(null, 'windows', 'desktop'), WINDOWS_DEFAULT_SANS_FONT);
  // Non-null preset omitting font-sans behaves identically: Windows default on Windows, undefined elsewhere.
  assert.equal(resolveSansFont(presetLooks.mono, 'windows', 'desktop'), WINDOWS_DEFAULT_SANS_FONT);
  assert.equal(resolveSansFont(presetLooks.mono, 'macos', 'mac'), undefined);

  // Explicit custom font-sans always wins on every platform.
  const customLook = {
    ...presetLooks.default,
    cssVars: {
      ...presetLooks.default.cssVars,
      theme: { ...presetLooks.default.cssVars.theme, 'font-sans': 'Georgia, serif' },
    },
  };
  assert.equal(resolveSansFont(customLook, 'windows', 'desktop'), 'Georgia, serif');
  assert.equal(resolveSansFont(customLook, 'macos', 'mac'), 'Georgia, serif');

  // Explicit `"font-sans": null` restores the native platform system font even on Windows.
  const systemBlock = readThemeBlock({
    base: 'default',
    cssVars: { theme: { 'font-sans': null } },
  });
  assert.ok(systemBlock);
  assert.equal(systemBlock.ignored, 0);
  assert.equal(systemBlock.look.cssVars.theme['font-sans'], null);
  assert.equal(fontChoice(systemBlock.look.cssVars.theme['font-sans']), 'system');
  assert.equal(resolveSansFont(systemBlock.look, 'windows', 'desktop'), undefined);
  assert.equal(resolveSansFont(systemBlock.look, 'macos', 'mac'), undefined);
  assert.equal(unchanged(systemBlock.look), false);

  // Explicit system font survives persistence and copy/paste theme block round-trips.
  const restored = readLook(JSON.parse(JSON.stringify(systemBlock.look)));
  assert.ok(restored);
  assert.ok(sameLook(systemBlock.look, restored));
  assert.equal(resolveSansFont(restored, 'windows', 'desktop'), undefined);
  const copied = readThemeBlock(JSON.parse(writeThemeBlock(restored)));
  assert.ok(copied);
  assert.ok(sameLook(systemBlock.look, copied.look));

  // Clearing a preset font (e.g. Paper serif) with `"font-sans": null` also restores native system font on Windows
  // and round-trips cleanly through persistence and theme blocks with sameLook === true.
  const paperSystem = readThemeBlock({
    base: 'paper',
    cssVars: { theme: { 'font-sans': null } },
  });
  assert.ok(paperSystem);
  assert.equal(paperSystem.ignored, 0);
  assert.equal(paperSystem.look.cssVars.theme['font-sans'], null);
  assert.equal(resolveSansFont(paperSystem.look, 'windows', 'desktop'), undefined);
  assert.equal(resolveSansFont(paperSystem.look, 'macos', 'mac'), undefined);
  const paperCopied = readThemeBlock(JSON.parse(writeThemeBlock(paperSystem.look)));
  assert.ok(paperCopied);
  assert.ok(sameLook(paperSystem.look, paperCopied.look));

  // Switching a font-bearing preset (e.g. Paper, Terminal, Blueprint, Bauhaus) to Default (omitted font-sans)
  // must round-trip through writeThemeBlock / readThemeBlock as Default (Windows Noto stack), NOT System (null).
  for (const presetId of ['paper', 'terminal', 'blueprint', 'bauhaus']) {
    const basePreset = presetLooks[presetId];
    const themeWithoutFont = { ...basePreset.cssVars.theme };
    delete themeWithoutFont['font-sans'];
    const presetDefault = {
      ...basePreset,
      cssVars: { ...basePreset.cssVars, theme: themeWithoutFont },
    };
    const serialized = JSON.parse(writeThemeBlock(presetDefault));
    assert.equal(serialized.cssVars.theme['font-sans'], 'default', presetId);
    const parsed = readThemeBlock(serialized);
    assert.ok(parsed, presetId);
    assert.equal(parsed.ignored, 0, presetId);
    assert.equal(parsed.look.cssVars.theme['font-sans'], undefined, presetId);
    assert.equal(
      resolveSansFont(parsed.look, 'windows', 'desktop'),
      WINDOWS_DEFAULT_SANS_FONT,
      presetId,
    );
    assert.equal(resolveSansFont(parsed.look, 'macos', 'mac'), undefined, presetId);
    assert.ok(sameLook(presetDefault, parsed.look), presetId);
    const persisted = readLook(JSON.parse(JSON.stringify(presetDefault)));
    assert.ok(persisted, presetId);
    assert.ok(sameLook(presetDefault, persisted), presetId);
  }
});

test('shouldMergeProjectsHeader uses measured tab width so wide locales or narrow sidebars never clip Add project', () => {
  const base = {
    showProjectsSection: true,
    hasPinnedGroup: false,
    draggingPinnedSession: false,
    canMarkAllRead: false,
    showComputerFilter: false,
    sortBarWidth: 208,
    sortTabsWidth: 140,
  };
  assert.equal(shouldMergeProjectsHeader(base), true);

  // Exact boundary (sortBarWidth === sortTabsWidth + MERGED_ADD_PROJECT_RESERVE) merges cleanly.
  assert.equal(
    shouldMergeProjectsHeader({
      ...base,
      sortBarWidth: 192,
      sortTabsWidth: 192 - MERGED_ADD_PROJECT_RESERVE,
    }),
    true,
  );
  // Wide locale tabs (e.g. Japanese / German) overflowing bar minus reserve must keep separate header.
  assert.equal(
    shouldMergeProjectsHeader({
      ...base,
      sortBarWidth: 192,
      sortTabsWidth: 192 - MERGED_ADD_PROJECT_RESERVE + 1,
    }),
    false,
  );
  // Non-project sort mode, unmeasured widths, pinned groups, drag-to-unpin, mark-all-read, or computer filter keep the dedicated header.
  assert.equal(shouldMergeProjectsHeader({ ...base, showProjectsSection: false }), false);
  assert.equal(shouldMergeProjectsHeader({ ...base, sortTabsWidth: 0 }), false);
  assert.equal(shouldMergeProjectsHeader({ ...base, sortBarWidth: 0 }), false);
  // Pinned groups, drag-to-unpin, mark-all-read, or computer filter keep the dedicated header.
  assert.equal(shouldMergeProjectsHeader({ ...base, hasPinnedGroup: true }), false);
  assert.equal(shouldMergeProjectsHeader({ ...base, draggingPinnedSession: true }), false);
  assert.equal(shouldMergeProjectsHeader({ ...base, canMarkAllRead: true }), false);
  assert.equal(shouldMergeProjectsHeader({ ...base, showComputerFilter: true }), false);
});

test('projectParentFolder and duplicateProjectNameCounts disambiguate duplicate project names cleanly', () => {
  assert.equal(projectParentFolder('C:\\Users\\ELAINA\\work\\maka'), 'work');
  assert.equal(projectParentFolder('/Users/elaina/repos/maka/'), 'repos');
  assert.equal(projectParentFolder('C:\\maka'), null);
  assert.equal(projectParentFolder(null), null);

  const counts = duplicateProjectNameCounts([
    { name: 'ELAINA' },
    { name: 'elaina' },
    { name: 'Pinned', pinned: true },
    { name: 'pinned' },
    { name: 'unique' },
  ]);
  assert.equal(counts.get('elaina'), 2);
  assert.equal(counts.get('pinned'), 1);
  assert.equal(counts.get('unique'), 1);
});

test('built-in sidebar secondary text meets WCAG AA 4.5:1 contrast against sidebar chrome', () => {
  for (const [id, preset] of Object.entries(presetLooks)) {
    for (const mode of ['light', 'dark']) {
      const tokens = lookTokens(preset.cssVars[mode], preset);
      const ratio = contrast(tokens.secondary, tokens.sidebar);
      assert.ok(
        ratio >= 4.5,
        `Preset ${id} (${mode}) secondary (${tokens.secondary}) vs sidebar (${tokens.sidebar}) contrast ${ratio.toFixed(2)} < 4.5`,
      );
    }
  }
});
