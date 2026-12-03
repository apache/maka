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

test('Windows desktop uses a dedicated 38pt top chrome bar and clears Toaster/WindowDialog', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 138, height: 38 },
  });
  assert.equal(chrome.ownTitleBar, true);
  assert.equal(chrome.topChromeBar, true);
  assert.equal(chrome.inlineTitleBar, false);
  assert.equal(chrome.windowTitleBarHeight, chrome.TOP_CHROME_HEIGHT);
  assert.equal(chrome.controlsLeft(true), 0);
  assert.equal(chrome.controlsRight(true), 138);
  assert.equal(chrome.controlsRight(false), 0);
  assert.equal(chrome.topChromeEdgePadding(chrome.controlsLeft(true)), 12);
  assert.equal(chrome.topChromeEdgePadding(chrome.controlsRight(true)), 146);
  assert.equal(chrome.dialogTop(16), chrome.TOP_CHROME_HEIGHT);
  assert.equal(chrome.floatingSidebarDialogTop(), chrome.TOP_CHROME_HEIGHT);
  assert.equal(chrome.TOASTER_TOP, chrome.TOP_CHROME_HEIGHT + chrome.PANEL_HEADER_HEIGHT + 8);
});

test('Linux desktop reserves top chrome bar padding for left- or right-aligned native controls', async (t) => {
  const rightControls = await loadChrome(t, {
    platform: { os: 'linux', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 120, height: 38 },
  });
  assert.equal(rightControls.topChromeBar, true);
  assert.equal(rightControls.inlineTitleBar, false);
  assert.equal(rightControls.topChromeEdgePadding(rightControls.controlsLeft(true)), 12);
  assert.equal(rightControls.topChromeEdgePadding(rightControls.controlsRight(true)), 128);

  const leftControls = await loadChrome(t, {
    platform: { os: 'linux', desktop: true, idiom: 'desktop' },
    titleBar: { left: 112, right: 0, height: 38 },
  });
  assert.equal(leftControls.topChromeBar, true);
  assert.equal(leftControls.topChromeEdgePadding(leftControls.controlsLeft(true)), 120);
  assert.equal(leftControls.topChromeEdgePadding(leftControls.controlsRight(true)), 12);
});

test('macOS desktop keeps the 48pt inline title bar without the top chrome bar', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'macos', desktop: true, idiom: 'desktop' },
    titleBar: { left: 78, right: 0, height: 48 },
  });
  assert.equal(chrome.ownTitleBar, true);
  assert.equal(chrome.topChromeBar, false);
  assert.equal(chrome.inlineTitleBar, true);
  assert.equal(chrome.windowTitleBarHeight, chrome.TITLE_BAR_HEIGHT);
  assert.equal(chrome.controlsLeft(true), 78);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.dialogTop(16), chrome.TITLE_BAR_HEIGHT);
  assert.equal(chrome.floatingSidebarDialogTop(), 0);
  assert.equal(chrome.TOASTER_TOP, chrome.PANEL_INSET + chrome.TITLE_BAR_HEIGHT + 8);
});

test('terminal idiom disables ownTitleBar and top chrome bar', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'terminal' },
    titleBar: { left: 0, right: 138, height: 38 },
  });
  assert.equal(chrome.ownTitleBar, false);
  assert.equal(chrome.topChromeBar, false);
  assert.equal(chrome.inlineTitleBar, false);
  assert.equal(chrome.controlsRight(true), 0);
  assert.equal(chrome.dialogTop(16), 16);
  assert.equal(chrome.floatingSidebarDialogTop(), 0);
});

test('Header suppresses SidebarToggle on main panes under topChromeBar but keeps it in floating drawers', async (t) => {
  const win = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 138, height: 38 },
  });
  assert.equal(win.headerShowsSidebarToggle({ navigationDocked: true, expanded: true }), false);
  assert.equal(win.headerShowsSidebarToggle({ navigationDocked: false, expanded: false }), false);
  // Narrow-window floating drawer has navigationDocked=false, expanded=true
  assert.equal(win.headerShowsSidebarToggle({ navigationDocked: false, expanded: true }), true);
  assert.equal(
    win.headerShowsSidebarToggle({ navigationDocked: false, expanded: true, close: () => {} }),
    false,
  );

  const mac = await loadChrome(t, {
    platform: { os: 'macos', desktop: true, idiom: 'desktop' },
    titleBar: { left: 78, right: 0, height: 48 },
  });
  assert.equal(mac.headerShowsSidebarToggle({ navigationDocked: true, expanded: true }), false);
  assert.equal(mac.headerShowsSidebarToggle({ navigationDocked: false, expanded: false }), true);
  assert.equal(mac.headerShowsSidebarToggle({ navigationDocked: false, expanded: true }), true);
});

test('top chrome sidebar controller routes narrow-window drawer toggling, blocked guard, hover-peek, and Rooms mode', async (t) => {
  const chrome = await loadChrome(t, {
    platform: { os: 'windows', desktop: true, idiom: 'desktop' },
    titleBar: { left: 0, right: 138, height: 38 },
  });

  let mode = 'conversations';
  let blocked = false;
  let convDrawerOpen = false;
  let roomDrawerOpen = false;
  let computersOpen = false;
  let useComputersDrawer = false;
  const events = [];

  const controller = chrome.createTopChromeSidebar({
    mode: () => mode,
    blocked: () => blocked,
    conversations: () => ({
      shown: () => convDrawerOpen,
      toggle: (options) => {
        convDrawerOpen = !convDrawerOpen;
        events.push(['conv:toggle', convDrawerOpen, Boolean(options?.suppressHover)]);
      },
      hover: (inside) => events.push(['conv:hover', inside]),
    }),
    rooms: () => ({
      shown: () => roomDrawerOpen,
      toggle: (options) => {
        roomDrawerOpen = !roomDrawerOpen;
        events.push(['room:toggle', roomDrawerOpen, Boolean(options?.suppressHover)]);
      },
      hover: (inside) => events.push(['room:hover', inside]),
    }),
    computersDrawer: () =>
      useComputersDrawer
        ? {
            shown: () => computersOpen,
            toggle: () => {
              computersOpen = !computersOpen;
              events.push(['computers:toggle', computersOpen]);
            },
            hover: (inside) => events.push(['computers:hover', inside]),
          }
        : null,
    fallback: {
      shown: () => false,
      toggle: () => events.push(['fallback:toggle']),
      hover: (inside) => events.push(['fallback:hover', inside]),
    },
  });

  // Narrow conversation window: hover triggers peek, click opens floating drawer with suppressHover=true
  assert.equal(controller.shown(), false);
  controller.hover(true);
  controller.toggle();
  assert.equal(controller.shown(), true);
  assert.deepEqual(events, [
    ['conv:hover', true],
    ['conv:toggle', true, true],
  ]);

  // Blocked guard prevents toggling while blocked
  blocked = true;
  controller.toggle();
  assert.equal(controller.shown(), true);
  blocked = false;
  controller.hover(false);
  controller.toggle();
  assert.equal(controller.shown(), false);

  // Switching to Rooms routes both hover-peek and toggle exclusively to RoomView
  events.length = 0;
  mode = 'rooms';
  assert.equal(controller.shown(), false);
  controller.hover(true);
  controller.toggle();
  assert.equal(controller.shown(), true);
  assert.deepEqual(events, [
    ['room:hover', true],
    ['room:toggle', true, true],
  ]);

  // Narrow computers drawer takes precedence in conversations mode
  events.length = 0;
  mode = 'conversations';
  useComputersDrawer = true;
  controller.toggle();
  assert.equal(controller.shown(), true);
  assert.deepEqual(events, [['computers:toggle', true]]);
});
