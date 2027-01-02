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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { MODAL_RADIUS, PILL, presetLooks, resolveTheme } from '@maka-agent/ui/tokens';
import {
  MAKA_UI_RUNTIME_CONTEXTS_KEY,
  UI_RUNTIME_CONTRACT_VERSION,
  createRuntimeRegistry,
  createStandaloneThemeReader,
  createUiThemeAdapter,
  isRtlLocaleTag,
  resolveStandaloneIsRtl,
  resolveSharedContextSlot,
  resolveThemeCornerRadius,
  resolveThemeFromUiTheme,
  resolveThemeNominalRadius,
} from '../src/runtime/contract.ts';

test('resolveSharedContextSlot shares one Context across independently bundled plugins in the same isolate and isolates distinct app instances', () => {
  const fakeGlobal = {};
  const appInstanceAContextFactory = () => ({ id: 'a' });
  const appInstanceBContextFactory = () => ({ id: 'b' });

  let created = 0;
  const fromWorkbenchBundle = resolveSharedContextSlot(
    fakeGlobal,
    MAKA_UI_RUNTIME_CONTEXTS_KEY,
    appInstanceAContextFactory,
    () => ({ token: ++created }),
  );
  const fromPluginBundle = resolveSharedContextSlot(
    fakeGlobal,
    MAKA_UI_RUNTIME_CONTEXTS_KEY,
    appInstanceAContextFactory,
    () => ({ token: ++created }),
  );
  assert.equal(fromWorkbenchBundle, fromPluginBundle);
  assert.equal(created, 1);

  const fromSeparateInstance = resolveSharedContextSlot(
    fakeGlobal,
    MAKA_UI_RUNTIME_CONTEXTS_KEY,
    appInstanceBContextFactory,
    () => ({ token: ++created }),
  );
  assert.notEqual(fromSeparateInstance, fromWorkbenchBundle);
  assert.equal(created, 2);
});

test('createUiThemeAdapter tracks live ResolvedTheme changes reactively across Looks and appearances', () => {
  let active = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const adapter = createUiThemeAdapter(() => active);

  assert.equal(UI_RUNTIME_CONTRACT_VERSION, 1);
  assert.equal(adapter.isDark(), false);
  assert.equal(adapter.colors.background, active.colors.background);
  assert.equal(adapter.colors.panel, active.surfaces.panel.background);
  assert.equal(adapter.colors.floating, active.surfaces.floating.background);
  assert.equal(adapter.lineWidth(), active.geometry.lineWidth);
  assert.equal(adapter.resolved?.(), active);

  active = resolveTheme({
    look: presetLooks.blueprint,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  assert.equal(adapter.isDark(), true);
  assert.equal(adapter.colors.background, active.colors.background);
  assert.equal(adapter.colors.accentText, active.colors.accentText);
  assert.equal(adapter.resolved?.(), active);

  active = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'terminal' },
  });
  assert.equal(adapter.isDark(), true);
  assert.equal(adapter.radius(12), 0);
});

test('resolveThemeFromUiTheme returns host resolved() directly and falls back cleanly for legacy UiTheme hosts', () => {
  const full = resolveTheme({
    look: presetLooks.morandi,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const adapter = createUiThemeAdapter(() => full);
  assert.equal(resolveThemeFromUiTheme(adapter), full);

  // Legacy UiTheme without resolved() must preserve surfaces.*, radius(), and lineWidth()
  const legacyTheme = {
    isDark: () => false,
    colors: {
      ...full.colors,
      background: '#f5efe6',
      text: '#1f1b16',
      chrome: '#ede6da',
      panel: '#f5efe6',
      sheet: '#faf6ef',
      card: '#f2ebe0',
      cardRaised: '#e8dfd0',
      floating: '#fffdf9',
      floatingRaised: '#e8dfd0',
    },
    radius: (n) => (n >= PILL ? 16 : n * 2),
    lineWidth: () => 2,
  };
  const derived = resolveThemeFromUiTheme(legacyTheme);
  assert.equal(derived.dark, false);
  assert.equal(derived.appearance, 'light');
  assert.equal(derived.colors.background, '#f5efe6');
  assert.equal(derived.colors.text, '#1f1b16');
  assert.equal(derived.surfaces.canvas.background, '#ede6da');
  assert.equal(derived.surfaces.panel.background, '#f5efe6');
  assert.equal(derived.surfaces.group.background, '#f2ebe0');
  assert.equal(derived.surfaces.sheet.background, '#faf6ef');
  assert.equal(derived.surfaces.inline.background, '#e8dfd0');
  assert.equal(derived.surfaces.floating.background, '#fffdf9');
  assert.equal(derived.surfaces.modal.background, '#fffdf9');
  assert.equal(derived.surfaces.sheet.states.rest, '#faf6ef');
  assert.equal(derived.surfaces.floating.borderWidth, 2);
  assert.equal(derived.geometry.lineWidth, 2);
  assert.equal(derived.geometry.controlRadius, 16);
  assert.equal(derived.geometry.modalRadius, MODAL_RADIUS * 2);
  assert.equal(resolveThemeCornerRadius(derived, { kind: 'row' }), 16);
  assert.equal(resolveThemeCornerRadius(derived, { kind: 'tooltip' }), 12);
  assert.equal(resolveThemeNominalRadius(derived, 10), 20);
});

test('createRuntimeRegistry handles out-of-order disposal without resurrecting unmounted runtimes', () => {
  const registry = createRuntimeRegistry();
  const rtA = { id: 'A' };
  const rtB = { id: 'B' };
  const rtC = { id: 'C' };

  assert.equal(registry.current(), null);
  const disposeA = registry.register(rtA);
  assert.equal(registry.current(), rtA);
  const disposeB = registry.register(rtB);
  assert.equal(registry.current(), rtB);

  // Out-of-order unmount: A unmounts before B -> B stays active, and when B unmounts A must NOT come back.
  disposeA();
  assert.equal(registry.current(), rtB);
  assert.equal(registry.size(), 1);
  disposeB();
  assert.equal(registry.current(), null);
  assert.equal(registry.size(), 0);

  // Idempotent double-dispose must not disturb newer registrations.
  const disposeC = registry.register(rtC);
  disposeA();
  disposeB();
  assert.equal(registry.current(), rtC);
  disposeC();
  assert.equal(registry.current(), null);
});

test('createStandaloneThemeReader caches identical inputs while reading signals on every call', () => {
  let scheme = 'light';
  let reduced = false;
  let schemeReads = 0;
  let motionReads = 0;

  const reader = createStandaloneThemeReader({
    colorScheme: () => {
      schemeReads += 1;
      return scheme;
    },
    reduceMotion: () => {
      motionReads += 1;
      return reduced;
    },
    os: () => 'macos',
    idiom: () => 'desktop',
  });

  const lightA = reader();
  const lightB = reader();
  assert.equal(lightA.appearance, 'light');
  assert.equal(lightA.reducedMotion, false);
  // Repeated reads with identical inputs reuse the cached snapshot while still reading signals
  // synchronously so every caller subscribes directly in its own reactive tracking scope.
  assert.strictEqual(lightA, lightB);
  assert.equal(schemeReads, 2);
  assert.equal(motionReads, 2);

  scheme = 'dark';
  const dark = reader();
  assert.equal(dark.appearance, 'dark');
  assert.notStrictEqual(dark, lightA);

  scheme = 'light';
  reduced = true;
  const lightReduced = reader();
  assert.equal(lightReduced.appearance, 'light');
  assert.equal(lightReduced.reducedMotion, true);
  assert.strictEqual(reader(), lightReduced);
});

test('standalone fallback runtime does not bind an owner-scoped computed() memo', () => {
  const contextFile = fileURLToPath(new URL('../src/runtime/context.tsx', import.meta.url));
  const source = readFileSync(contextFile, 'utf8');
  assert.equal(/\bcomputed\s*(?:<|\()/.test(source), false);
});

test('isRtlLocaleTag matches RTL scripts and languages and rejects LTR tags', () => {
  for (const tag of ['ar', 'ar-SA', 'he-IL', 'fa-IR', 'ur', 'ckb', 'az-Arab', 'pa_Arab_PK']) {
    assert.equal(isRtlLocaleTag(tag), true, `expected RTL for ${tag}`);
  }
  for (const tag of [
    '',
    null,
    undefined,
    'en',
    'en-US',
    'zh-Hans-CN',
    'ja',
    'ku-Latn',
    'uz-Latn',
    'arn',
  ]) {
    assert.equal(isRtlLocaleTag(tag), false, `expected LTR for ${String(tag)}`);
  }
  // Standalone RTL detection falls back to system languages when catalog defaults to English.
  assert.equal(resolveStandaloneIsRtl('ar', ['en-US']), true);
  assert.equal(resolveStandaloneIsRtl('en', ['ar-SA']), true);
  assert.equal(resolveStandaloneIsRtl('en-US', ['he-IL']), true);
  assert.equal(resolveStandaloneIsRtl('zh-Hans-CN', ['ar-SA']), false);
  assert.equal(resolveStandaloneIsRtl('en', ['en-US']), false);
});

test('pure runtime contract module stays free of NSH runtime imports', () => {
  const contractFile = fileURLToPath(new URL('../src/runtime/contract.ts', import.meta.url));
  const source = readFileSync(contractFile, 'utf8');
  assert.equal(/from\s+['"]nsh(?:\/[^'"]*)?['"]/.test(source), false);
});
