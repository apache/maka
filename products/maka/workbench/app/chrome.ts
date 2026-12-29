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

// The window around the workbench on a graphical desktop: the headers along
// the top edge are its title bar, and the application menu holds the
// workbench's commands. Terminals keep their own title and menus.
import { cleanup, computed, effect, host, platform, safeArea, windowSize } from 'nsh';
import { currentWindow, isAvailable, Menu, type MenuItem, titleBar } from 'nsh/desktop';
import { appUpdater } from './appUpdater';
import {
  buildRestartMenuItem,
  canRestartFromParams,
  routeRootCreation,
  tryRouteRootCreation,
} from './desktopMenuCore';
export { routeRootCreation, tryRouteRootCreation };
import { tr, isRtlLayout } from './locale';
import { CARD_GAP, MOBILE_BREAKPOINT } from './sideCardLayout';

export const sidebarShortcut = platform.os === 'macos' ? 'ctrl+cmd+s' : 'ctrl+alt+s';
export const stageShortcut = platform.os === 'macos' ? 'ctrl+cmd+j' : 'ctrl+alt+j';
export const usableWidth = () => windowSize().width - safeArea().left - safeArea().right;
export const isCompactViewport = () => usableWidth() < MOBILE_BREAKPOINT;
export const sidebarRowHeight = () =>
  windowSize().width < MOBILE_BREAKPOINT
    ? 44
    : platform.idiom === 'phone' || platform.idiom === 'pad'
      ? 36
      : 32;
export const sidebarIconSize = () =>
  platform.idiom === 'terminal'
    ? 16
    : windowSize().width < MOBILE_BREAKPOINT ||
        platform.idiom === 'phone' ||
        platform.idiom === 'pad'
      ? 18
      : 15;
export const ownTitleBar = isAvailable && platform.desktop && platform.idiom !== 'terminal';
export const canRestartDesktop = () => canRestartFromParams(host.params);
export function restartDesktop(): void {
  if (!canRestartDesktop()) return;
  void host
    .call('desktop.restart')
    .catch((reason) => console.warn('Could not restart Maka:', reason));
}
/** The headers' height on macOS, which the system's traffic lights are centered in. */
export const TITLE_BAR_HEIGHT = 48;
/**
 * Horizontal offset for macOS traffic lights so they align with sidebar row icons (12 + 8 pt)
 * and stay clear of the collapsed content panel's left border (`PANEL_INSET`).
 * Omit `y` so NSH centers them vertically against the real AppKit button height (16 pt on
 * macOS 15, 14 pt on macOS 26+).
 */
const WINDOW_CONTROLS_OFFSET = { x: 20 } as const;
/** Dedicated top chrome bar height on Windows/Linux where native window controls live. */
const TOP_CHROME_HEIGHT = 32;
const WEB_CHROME_HEIGHT = 38;
/** Height of inner panel headers (conversation Header / Stage tab bar) below the top chrome bar. */
export const PANEL_HEADER_HEIGHT = 36;
/** True on Windows/Linux desktop where a dedicated top chrome bar owns the window controls strip. */
export const topChromeBar = ownTitleBar && platform.os !== 'macos';
/** True on macOS desktop where the window controls sit inline in the top edge of sidebar/headers. */
export const inlineTitleBar = ownTitleBar && !topChromeBar;
/** Native window title bar height matching the active desktop chrome layout. */
export function windowTitleBarHeight() {
  if (inlineTitleBar) return TITLE_BAR_HEIGHT;
  if (isCompactViewport()) return 44;
  return topChromeBar ? TOP_CHROME_HEIGHT : WEB_CHROME_HEIGHT;
}
/** Square hit-target size for `SidebarToggle`, decoupled from `sidebarRowHeight()`. */
export const sidebarToggleSize = () =>
  platform.idiom === 'terminal'
    ? 32
    : windowSize().width < MOBILE_BREAKPOINT
      ? 44
      : topChromeBar
        ? windowTitleBarHeight()
        : 36;
export const mainWindowTitleBar = () => ({
  style: 'hidden' as const,
  height: windowTitleBarHeight(),
  ...(inlineTitleBar && { controlsOffset: WINDOW_CONTROLS_OFFSET }),
});
/** Minimum content size matching desktop-shell's `MIN_SIZE` (narrowest layout the sidebar folds for). */
export const WINDOW_MIN_SIZE = { width: 640, height: 480 } as const;
export const PANEL_INSET = CARD_GAP;
export const panelTopInset = () => (topChromeBar && !isCompactViewport() ? 0 : PANEL_INSET);
/** Default top offset for the floating Toaster, clear of the top chrome bar and panel header/tabs. */
export function toasterTop() {
  if (topChromeBar) return windowTitleBarHeight() + panelTopInset() + PANEL_HEADER_HEIGHT + 8;
  if (platform.os === 'web') return WEB_CHROME_HEIGHT + PANEL_INSET + PANEL_HEADER_HEIGHT + 8;
  return PANEL_INSET + TITLE_BAR_HEIGHT + 8;
}

/** Titles the window (Mission Control, the Dock's and the Window menu's
 * lists) with `title`, else the app's name. */
export function windowTitle(title: () => string | null) {
  if (!ownTitleBar) return;
  const win = currentWindow();
  let previous: string | undefined;
  effect(() => {
    const next = title() ?? 'Maka';
    if (next === previous) return;
    previous = next;
    win.set({ title: next });
  });
}

/** Room for OS window controls at the left edge of a top-edge bar or fullscreen overlay. */
export const controlsLeft = (atLeftEdge: boolean) =>
  ownTitleBar && atLeftEdge ? titleBar().left : 0;
/** Room for OS window controls at the right edge of a top-edge bar or fullscreen overlay. */
export const controlsRight = (atRightEdge: boolean) =>
  ownTitleBar && atRightEdge ? titleBar().right : 0;
/** Horizontal padding on an edge of the top chrome bar, staying clear of OS controls on that side. */
export const topChromeEdgePadding = (controlsInset: number, base = 12) =>
  controlsInset > 0 ? controlsInset + 8 : base;
/** A dialog's top padding, kept clear of the window controls. */
export const dialogTop = (padding: number) =>
  ownTitleBar ? Math.max(padding, windowTitleBarHeight()) : padding;
/** Top padding for a full-window floating sidebar drawer `WindowDialog`. */
export const floatingSidebarDialogTop = () => dialogTop(0);

export const inlineToggleStart = () =>
  Math.max(16, isRtlLayout() ? controlsRight(true) : controlsLeft(true));
export function headerInsets(atStart: boolean, atEnd: boolean, left = 16, right = 8) {
  if (!inlineTitleBar || windowSize().width < MOBILE_BREAKPOINT) return {};
  // NSH's layout transition interpolates the header frame, not its padding.
  const toggle = inlineToggleStart() + sidebarToggleSize() + 8 - PANEL_INSET;
  if (isRtlLayout()) {
    return {
      marginRight: atStart ? toggle - right : 0,
      paddingLeft: atEnd ? Math.max(left, controlsLeft(true) - PANEL_INSET) : left,
    };
  }
  return { marginLeft: atStart ? toggle - left : 0 };
}
export const COMPACT_HEADER_BUTTON_SIZE = 28;
export const COMPACT_HEADER_BUTTON_RADIUS = 8;
export const COMPACT_HEADER_DIVIDER_GAP = 6;
export const compactPanelInsets = (docked: boolean) => ({
  paddingStart: 4 + 4 * COMPACT_HEADER_BUTTON_SIZE + COMPACT_HEADER_DIVIDER_GAP * 2 + 1,
  paddingEnd: docked ? 4 : 4 + COMPACT_HEADER_BUTTON_SIZE + 4,
});

/** Makes a header move the window, as the system's title bar does. */
export const windowDrag = ownTitleBar ? { windowDrag: true } : undefined;
/** Whether a pane `Header` renders its own `SidebarToggle` button. */
export function headerShowsSidebarToggle(browser: {
  close?: unknown;
  navigationDocked: boolean;
  expanded: boolean;
}) {
  if (browser.close) return false;
  if (platform.idiom === 'terminal' || !ownTitleBar) return true;
  if (browser.navigationDocked) return false;
  // On Windows/Linux the global top chrome bar holds the toggle for main panes,
  // while floating narrow-window drawers keep their own toggle/close button.
  return !topChromeBar || browser.expanded;
}

export interface TopChromeSidebarTarget {
  shown(): boolean;
  toggle(): void;
  hover?(entered: boolean, unmounted?: boolean): void;
}

/** Routes the global top chrome bar's sidebar toggle and hover-peek to the active workspace surface. */
export function createTopChromeSidebar(options: {
  mode(): 'conversations' | 'rooms';
  blocked(): boolean;
  rooms(): TopChromeSidebarTarget | null;
  conversations(): TopChromeSidebarTarget | null;
  fallback: TopChromeSidebarTarget;
}): TopChromeSidebarTarget {
  const target = () => {
    if (options.mode() === 'rooms') return options.rooms() ?? options.fallback;
    return options.conversations() ?? options.fallback;
  };
  let hovered: ((entered: boolean, unmounted?: boolean) => void) | null = null;
  const releaseHover = (unmounted = false) => {
    const previous = hovered;
    if (!previous) return;
    hovered = null;
    previous(false, unmounted);
  };
  effect(() => {
    const current = target().hover ?? null;
    if (hovered && hovered !== current) releaseHover();
  });
  cleanup(() => releaseHover());
  return {
    shown: () => target().shown(),
    toggle() {
      if (options.blocked()) return;
      target().toggle();
    },
    hover(entered, unmounted = false) {
      const current = target().hover ?? null;
      if (!entered) {
        releaseHover(unmounted);
        return;
      }
      if (hovered && hovered !== current) releaseHover();
      if (!current) return;
      hovered = current;
      current(true);
    },
  };
}

export interface MenuActions {
  newConversation(): void;
  chooseWorkspace(): void;
  sessions(): void;
  search(): void;
  find(): void;
  commands(): void;
  models(): void;
  latest(): void;
  nextSession(): void;
  previousSession(): void;
  settings(): void;
  openUpdates?(): void;
  checkForUpdates?(): void;
  sidebarShown(): boolean;
  toggleSidebar(): void;
  /** One text size up (1), down (-1), or the default (0). */
  textSize(step: number): void;
  /** Back to the default theme, from a menu a theme cannot make unreadable. */
  resetTheme(): void;
}

/** The application menu (the macOS menu bar; the shortcuts elsewhere). */
export function applicationMenu(actions: MenuActions) {
  if (!ownTitleBar) return;
  if (actions.checkForUpdates) appUpdater.init();
  const mac = platform.os === 'macos';
  // Memoize only the menu-relevant status so 250ms download progress ticks do not rebuild NSMenu.
  const updateMenuState = computed(
    (): 'hidden' | 'check' | 'checking' | 'downloading' | 'ready' | 'installing' => {
      if (!actions.checkForUpdates || !appUpdater.supported) return 'hidden';
      const state = appUpdater.snapshot();
      if (!state || state.channel === 'dev') return 'hidden';
      switch (state.status) {
        case 'ready':
          return 'ready';
        case 'installing':
          return 'installing';
        case 'checking':
          return 'checking';
        case 'downloading':
          return 'downloading';
        default:
          return 'check';
      }
    },
  );
  effect(() => {
    const settings = {
      label: `${tr('Settings')}…`,
      shortcut: 'mod+,',
      onSelect: actions.settings,
    };
    const quit = {
      label: tr('Quit Maka'),
      shortcut: 'mod+q',
      onSelect: () => host.post('desktop.quit'),
    };
    const updateItem = (): MenuItem | false => {
      switch (updateMenuState()) {
        case 'hidden':
          return false;
        case 'ready':
          return {
            label: tr('Restart to update…'),
            onSelect: () => void appUpdater.installAndRestart(),
          };
        case 'installing':
          return { label: tr('Installing update…'), disabled: true };
        case 'checking':
          return {
            label: tr('Checking for updates…'),
            onSelect: actions.openUpdates ?? actions.checkForUpdates,
          };
        case 'downloading':
          return {
            label: tr('Downloading update…'),
            onSelect: actions.openUpdates ?? actions.checkForUpdates,
          };
        case 'check':
          return {
            label: tr('Check for updates…'),
            onSelect: actions.checkForUpdates,
          };
      }
    };
    const update = updateItem();
    const restart: MenuItem | false = buildRestartMenuItem({
      canRestart: canRestartDesktop(),
      installing: updateMenuState() === 'installing',
      label: tr('Restart Maka'),
      onRestart: restartDesktop,
    });
    Menu.setApplicationMenu([
      mac && {
        label: 'Maka',
        submenu: [
          { role: 'about' },
          update,
          { type: 'separator' },
          settings,
          { type: 'separator' },
          { role: 'hide' },
          { role: 'hideOthers' },
          { role: 'showAll' },
          { type: 'separator' },
          restart,
          { role: 'quit' },
        ],
      },
      {
        label: tr('File'),
        submenu: [
          {
            label: tr('New conversation'),
            shortcut: 'mod+n',
            onSelect: () => {
              if (!tryRouteRootCreation()) actions.newConversation();
            },
          },
          { label: `${tr('Choose workspace')}…`, onSelect: actions.chooseWorkspace },
          { label: tr('Browse sessions'), onSelect: actions.sessions },
          { type: 'separator' },
          { role: 'close' },
          !mac && settings,
          !mac && update,
          !mac && { type: 'separator' },
          !mac && restart,
          !mac && quit,
        ],
      },
      {
        label: tr('Edit'),
        submenu: [
          { role: 'undo' },
          { role: 'redo' },
          { type: 'separator' },
          { role: 'cut' },
          { role: 'copy' },
          { role: 'paste' },
          { role: 'selectAll' },
          { type: 'separator' },
          { label: `${tr('Find in conversation')}…`, shortcut: 'mod+f', onSelect: actions.find },
          { label: `${tr('Search conversations')}…`, shortcut: 'mod+o', onSelect: actions.search },
        ],
      },
      {
        label: tr('View'),
        submenu: [
          { label: tr('Commands'), shortcut: 'mod+p', onSelect: actions.commands },
          { label: tr('Models'), shortcut: 'mod+g', onSelect: actions.models },
          { label: tr('Jump to latest'), shortcut: 'mod+l', onSelect: actions.latest },
          { type: 'separator' },
          {
            label: actions.sidebarShown()
              ? tr('Collapse session browser')
              : tr('Expand session browser'),
            // macOS's Show Sidebar key (Finder, Mail, Notes).
            shortcut: mac ? sidebarShortcut : undefined,
            onSelect: actions.toggleSidebar,
          },
          { type: 'separator' },
          { label: tr('Larger text'), shortcut: 'mod+plus', onSelect: () => actions.textSize(1) },
          {
            label: tr('Smaller text'),
            shortcut: 'mod+minus',
            onSelect: () => actions.textSize(-1),
          },
          {
            label: tr('Default text size'),
            shortcut: 'mod+0',
            onSelect: () => actions.textSize(0),
          },
          { label: tr('Reset theme'), shortcut: 'mod+shift+0', onSelect: actions.resetTheme },
          { type: 'separator' },
          { role: 'toggleFullScreen' },
        ],
      },
      {
        label: tr('Window'),
        submenu: [
          { role: 'minimize' },
          { role: 'zoom' },
          { type: 'separator' },
          {
            label: tr('Previous conversation'),
            shortcut: 'mod+shift+[',
            onSelect: actions.previousSession,
          },
          {
            label: tr('Next conversation'),
            shortcut: 'mod+shift+]',
            onSelect: actions.nextSession,
          },
        ],
      },
    ]);
  });
}
