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
import { registerHooks } from 'node:module';
import test from 'node:test';

let sequence = 0;
async function loadChrome(
  t,
  { platform, isAvailable = true, titleBar = { left: 0, right: 0, height: 48 } },
) {
  const fixture = { platform, isAvailable, titleBar };
  globalThis.__chromeFixture = fixture;
  const modules = {
    nsh: [
      'export const platform = globalThis.__chromeFixture.platform;',
      'export const host = { post() {} };',
      'export function computed(fn) { return fn; }',
      'export function effect(fn) { fn(); }',
    ].join(' '),
    'nsh/desktop': [
      'export const isAvailable = globalThis.__chromeFixture.isAvailable;',
      'export const Menu = { setApplicationMenu() {} };',
      'export function currentWindow() { return { set() {} }; }',
      'export function titleBar() { return globalThis.__chromeFixture.titleBar; }',
    ].join(' '),
    './appUpdater':
      'export const appUpdater = { supported: false, init() {}, snapshot: () => null };',
    './locale': 'export const tr = (s) => s;',
  };
  const id = ++sequence;
  const hooks = registerHooks({
    resolve(name, context, next) {
      if (!(name in modules)) return next(name, context);
      return {
        url: 'data:text/javascript,' + encodeURIComponent(modules[name]) + '#' + id,
        shortCircuit: true,
      };
    },
  });
  t.after(() => {
    hooks.deregister();
    delete globalThis.__chromeFixture;
  });
  return import(new URL('../app/chrome.ts?test=' + id, import.meta.url));
}

test('Windows desktop uses a dedicated 38pt top chrome bar and clears inner panel right insets', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 138, height: 38 },
  });
  assert.equal(chrome.hasTopChromeBar(), true);
  assert.equal(chrome.windowTitleBarHeight(), chrome.TOP_CHROME_HEIGHT);
  assert.equal(chrome.rawControlsRight(true), 138);
  assert.equal(chrome.rawControlsRight(false), 0);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.cardTopInset(true), 12);
  assert.equal(chrome.dialogTop(16), chrome.TOP_CHROME_HEIGHT);
});

test('Linux desktop also enables the dedicated top chrome bar', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'linux', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 120, height: 38 },
  });
  assert.equal(chrome.hasTopChromeBar(), true);
  assert.equal(chrome.windowTitleBarHeight(), chrome.TOP_CHROME_HEIGHT);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.rawControlsRight(true), 120);
});

test('macOS desktop keeps the 48pt inset title bar without the top chrome bar', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'macos', desktop: true, idiom: 'desktop' },
    titleBar: { left: 78, right: 0, height: 48 },
  });
  assert.equal(chrome.hasTopChromeBar(), false);
  assert.equal(chrome.windowTitleBarHeight(), chrome.TITLE_BAR_HEIGHT);
  assert.equal(chrome.controlsLeft(true), 78);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.dialogTop(16), chrome.TITLE_BAR_HEIGHT);
});

test('terminal idiom disables ownTitleBar and top chrome bar', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'terminal' },
    titleBar: { left: 0, right: 138, height: 38 },
  });
  assert.equal(chrome.ownTitleBar, false);
  assert.equal(chrome.hasTopChromeBar(), false);
  assert.equal(chrome.rawControlsRight(true), 0);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.dialogTop(16), 16);
});
