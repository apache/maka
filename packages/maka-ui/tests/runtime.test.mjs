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
import { presetLooks, resolveTheme } from '@maka-agent/ui/tokens';
import {
  MAKA_UI_RUNTIME_CONTEXTS_KEY,
  UI_RUNTIME_CONTRACT_VERSION,
  createUiThemeAdapter,
  resolveSharedContextSlot,
  resolveThemeFromUiTheme,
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

  // Legacy UiTheme without resolved()
  const legacyTheme = {
    isDark: () => true,
    colors: {
      ...full.colors,
      background: '#111111',
      text: '#eeeeee',
      chrome: '#0d0d0d',
      panel: '#111111',
      sheet: '#1a1a1a',
      card: '#1a1a1a',
      cardRaised: '#222222',
      floating: '#1a1a1a',
      floatingRaised: '#222222',
    },
    radius: (n) => n,
    lineWidth: () => 2,
  };
  const derived = resolveThemeFromUiTheme(legacyTheme);
  assert.equal(derived.dark, true);
  assert.equal(derived.appearance, 'dark');
  assert.equal(derived.colors.background, '#111111');
  assert.equal(derived.colors.text, '#eeeeee');
  assert.equal(derived.geometry.lineWidth, 2);
});

test('pure runtime contract module stays free of NSH runtime imports', () => {
  const contractFile = fileURLToPath(new URL('../src/runtime/contract.ts', import.meta.url));
  const source = readFileSync(contractFile, 'utf8');
  assert.equal(/from\s+['"]nsh(?:\/[^'"]*)?['"]/.test(source), false);
});
