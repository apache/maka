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

import { cleanup, computed, effect, host, platform, untracked } from 'nsh';
import { Application, currentWindow, isAvailable, Menu, Tray, type MenuItem } from 'nsh/desktop';
import { appearance } from './appearance';
import { appUpdater } from './appUpdater';
import { canRestartDesktop, restartDesktop } from './chrome';
import { buildDockMenuItems } from './desktopMenuCore';
import { currentLocale, tr } from './locale';
import {
  activateTrayMainWindow,
  buildNativeTrayMenu,
  resolveTrayOnClick,
  type TraySystemActionId,
  type TrayUpdateMenuState,
} from './trayMenuCore';
import { trayActions, trayMenuPreferences } from './trayMenuPreferences';

function traySystemLabel(id: TraySystemActionId): string {
  switch (id) {
    case 'open-maka':
      return tr('Open Maka');
    case 'new-conversation':
      return tr('New conversation');
    case 'quick-launcher':
      return tr('Quick launcher');
    case 'maka-baka':
      return tr('Baka');
    case 'settings':
      return `${tr('Settings')}…`;
    case 'customize-menu':
      return platform.os === 'macos'
        ? `${tr('Customize menu bar')}…`
        : `${tr('Customize tray menu')}…`;
    case 'check-updates':
      return tr('Check for updates…');
    case 'restart':
      return tr('Restart Maka');
    case 'quit':
      return tr('Quit Maka');
  }
}

function trayUpdateLabel(state: Exclude<TrayUpdateMenuState, 'hidden'>): string {
  switch (state) {
    case 'ready':
      return tr('Restart to update…');
    case 'installing':
      return tr('Installing update…');
    case 'checking':
      return tr('Checking for updates…');
    case 'downloading':
      return tr('Downloading update…');
    case 'check':
      return tr('Check for updates…');
  }
}

/** The Bootstrap owner outlives replaceable UI contributions. */
export function nativeDesktop() {
  if (!isAvailable || !platform.desktop || platform.idiom === 'terminal') return;
  const main = currentWindow();

  main.set({ closeOnPress: false });
  if ((host.params as { startHidden?: boolean }).startHidden === true) {
    main.hide();
  }
  cleanup(main.on('closePress', () => main.hide()));
  cleanup(Application.on('reopen', () => main.focus()));
  cleanup(() => Tray.set(null));

  // Memoize only the menu-relevant status so download progress ticks do not rebuild NSMenu.
  const updateMenuState = computed((): TrayUpdateMenuState => {
    if (!appUpdater.supported) return 'hidden';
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
  });

  effect(() => {
    currentLocale();
    const icon = appearance.trayIcon();
    if (!appearance.trayIconKnown() || icon === 'none') {
      Tray.set(null);
      return;
    }

    const config = trayMenuPreferences.config();
    const actions = trayActions();
    const updateState = updateMenuState();
    const quickToolsEnabled = actions?.quickToolsEnabled() ?? false;
    const launcherShortcut = actions?.launcherShortcut();
    const tools = actions ? actions.quickToolEntries() : [];
    const floatingCapsule = actions?.floatingCapsule?.() ?? null;

    const runSystem = (id: TraySystemActionId) => {
      switch (id) {
        case 'open-maka':
          main.focus();
          return;
        case 'new-conversation':
          main.focus();
          actions?.newConversation();
          return;
        case 'quick-launcher': {
          const current = untracked(trayActions);
          if (!current || !untracked(() => current.quickToolsEnabled())) return;
          current.toggleLauncher();
          return;
        }
        case 'maka-baka':
          main.focus();
          actions?.openMakaBaka();
          return;
        case 'settings':
          main.focus();
          actions?.openSettings();
          return;
        case 'customize-menu':
          main.focus();
          actions?.openSettings('tray-menu');
          return;
        case 'check-updates':
          if (updateMenuState() === 'ready') {
            void appUpdater.installAndRestart();
          } else if (updateMenuState() === 'checking' || updateMenuState() === 'downloading') {
            main.focus();
            actions?.openUpdates();
          } else {
            main.focus();
            actions?.checkForUpdates();
          }
          return;
        case 'restart':
          restartDesktop();
          return;
        case 'quit':
          host.post('desktop.quit');
          return;
      }
    };

    const menu: MenuItem[] = buildNativeTrayMenu(config.items, {
      os: platform.os,
      appReady: actions !== null,
      canRestart: canRestartDesktop(),
      quickToolsEnabled,
      launcherShortcut,
      updateState,
      tools,
      systemLabel: traySystemLabel,
      updateLabel: trayUpdateLabel,
      moreToolsLabel: tr('More quick tools'),
      floatingCapsule: floatingCapsule
        ? {
            hidden: floatingCapsule.hidden,
            label: floatingCapsule.hidden ? tr('Show floating Baka') : tr('Hide floating Baka'),
            toggle: floatingCapsule.toggle,
          }
        : null,
      runSystem,
      runTool: (key) => {
        const current = untracked(trayActions);
        if (!current || !untracked(() => current.quickToolsEnabled())) return;
        current.launchQuickTool(key);
      },
    });

    const onClick = resolveTrayOnClick(config.clickMode, {
      appReady: actions !== null,
      quickToolsEnabled,
      toggleWindow: () => {
        activateTrayMainWindow(
          {
            state: () => untracked(() => main.state()),
            focus: () => main.focus(),
            hide: () => main.hide(),
          },
          platform.os,
        );
      },
      toggleLauncher: () => {
        const current = untracked(trayActions);
        if (!current || !untracked(() => current.quickToolsEnabled())) return;
        current.toggleLauncher({ fromTrayClick: true });
      },
    });

    // Omitting onClick binds NSMenu directly to NSStatusItem on macOS, enabling native press-drag-release.
    Tray.set({
      icon: `asset:/maka/tray-${icon}.svg`,
      tooltip: 'Maka',
      ...(onClick ? { onClick } : {}),
      menu,
    });
  });

  if (platform.os === 'macos') {
    cleanup(() => Menu.setDockMenu(null));
    effect(() => {
      currentLocale();
      Menu.setDockMenu(
        buildDockMenuItems({
          canRestart: canRestartDesktop(),
          installing: updateMenuState() === 'installing',
          restartLabel: tr('Restart Maka'),
          onRestart: restartDesktop,
        }),
      );
    });
  }
}
