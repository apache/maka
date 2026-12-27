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

import { computed, keymap, platform, View } from 'nsh';
import { quickToolsSettings } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { appearance } from './appearance';
import { appUpdater } from './appUpdater';
import { canRestartDesktop } from './chrome';
import { tr } from './locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
} from './SettingsPage';
import {
  ALL_TRAY_SYSTEM_ACTIONS,
  canMoveTrayMenuItem,
  hasTraySystemAction,
  hasTrayToolAction,
  isProtectedTrayMenuEntry,
  sanitizeTrayMenuShortcut,
  trayMenuEntryKey,
  type TrayClickMode,
  type TrayMenuEntry,
  type TrayQuickToolDescriptor,
  type TraySystemActionId,
} from './trayMenuCore';
import { trayActions, trayMenuPreferences } from './trayMenuPreferences';
import { C, IconButton, lineWidth } from './ui';

function systemActionLabel(id: TraySystemActionId): string {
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
      return tr('Settings');
    case 'customize-menu':
      return platform.os === 'macos' ? tr('Customize menu bar') : tr('Customize tray menu');
    case 'check-updates':
      return tr('Check for updates');
    case 'restart':
      return tr('Restart Maka');
    case 'quit':
      return tr('Quit Maka');
  }
}

function knownQuickToolLabel(key: string): string {
  switch (key) {
    case 'screenshot-ui/tool/capture':
      return tr('Capture a screen region');
    case 'clipboard-history-ui/tool/history':
      return tr('Clipboard history');
    case 'quick-notes-ui/tool/notes':
      return tr('Notes');
    case 'quick-notes-ui/todos/todos':
      return tr('Tasks');
    case 'calculator-ui/tool/calc':
      return tr('Calculator');
    case 'quick-library-ui/links/links':
      return tr('Quick Links');
    case 'quick-library-ui/snippets/snippets':
      return tr('Text Snippets');
    case 'quick-chat-ui/tool/baka':
      return tr('Baka');
    case 'quick-chat-ui/tool/sessions':
      return tr('Session chat');
    case 'quick-qa-ui/tool/history':
      return tr('Quick Q&A');
    case 'dictation-ui/tool/start':
      return tr('Start dictation');
    case 'applications-ui/tool/search':
      return tr('Applications');
    case 'file-search-ui/tool/search':
      return tr('Search files');
    case 'symbols-ui/tool/symbols':
      return tr('Symbols');
    default:
      return key;
  }
}

export function TrayMenuSettings() {
  const mac = platform.os === 'macos';
  const items = () => trayMenuPreferences.items();
  const quickToolsEnabled = () => trayActions()?.quickToolsEnabled() ?? false;
  const liveTools = computed(() => trayActions()?.quickToolEntries() ?? []);
  const liveToolsByKey = computed(() => {
    const map = new Map<string, TrayQuickToolDescriptor>();
    for (const tool of liveTools()) map.set(tool.key, tool);
    return map;
  });
  const updatesAvailable = computed(() => {
    if (!appUpdater.supported) return false;
    const state = appUpdater.snapshot();
    return state !== null && state.channel !== 'dev';
  });
  const unaddedSystem = computed(() =>
    ALL_TRAY_SYSTEM_ACTIONS.filter(
      (id) =>
        !hasTraySystemAction(items(), id) &&
        (id !== 'check-updates' || updatesAvailable()) &&
        (id !== 'restart' || canRestartDesktop()),
    ),
  );
  const unaddedTools = computed(() =>
    liveTools().filter((tool) => !hasTrayToolAction(items(), tool.key)),
  );

  const clickDescription = () => {
    const mode = trayMenuPreferences.clickMode();
    if (mode === 'menu') {
      return mac
        ? tr('Press and drag down to select a menu item on release.')
        : tr('Open the menu on primary click.');
    }
    if (mode === 'quick-launcher') {
      if (!quickToolsEnabled()) {
        return tr(
          'Quick tools are turned off, so clicking opens the menu below until you turn them back on.',
        );
      }
      return mac
        ? tr(
            'Toggle Quick launcher on primary click. Right-click or Control-click to open the menu below.',
          )
        : tr('Toggle Quick launcher on primary click and open the menu on secondary click.');
    }
    return mac
      ? tr(
          'Show or hide the Maka window on primary click. Right-click or Control-click to open the menu below.',
        )
      : tr('Focus the Maka window on primary click and open the menu on secondary click.');
  };

  const formatShortcut = (raw: string | undefined): string | undefined => {
    const valid = sanitizeTrayMenuShortcut(raw, platform.os);
    return valid ? keymap.label(valid) : undefined;
  };

  const systemShortcut = (id: TraySystemActionId): string | undefined => {
    if (id === 'settings') return keymap.label('mod+,');
    if (id === 'quick-launcher') return formatShortcut(trayActions()?.launcherShortcut());
    return undefined;
  };

  const renderReorderControls = (
    index: () => number,
    entry: () => TrayMenuEntry,
    label: () => string,
  ) => {
    const protectedEntry = () => isProtectedTrayMenuEntry(entry());
    const isSeparator = () => entry().kind === 'separator';
    return (
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        <IconButton
          compact
          icon="up"
          label={tr('Move {name} up', { name: label() })}
          tooltip={tr('Move up')}
          disabled={!canMoveTrayMenuItem(items(), index(), -1)}
          onPress={() => trayMenuPreferences.moveItem(index(), -1)}
        />
        <IconButton
          compact
          icon="down"
          label={tr('Move {name} down', { name: label() })}
          tooltip={tr('Move down')}
          disabled={!canMoveTrayMenuItem(items(), index(), 1)}
          onPress={() => trayMenuPreferences.moveItem(index(), 1)}
        />
        <IconButton
          compact
          icon="trash"
          label={
            protectedEntry()
              ? tr('Quit cannot be removed')
              : isSeparator()
                ? tr('Remove separator')
                : tr('Remove {name}', { name: label() })
          }
          tooltip={protectedEntry() ? tr('Always kept in the menu') : tr('Remove')}
          disabled={protectedEntry()}
          onPress={() => trayMenuPreferences.removeItem(index())}
        />
      </View>
    );
  };

  return (
    <SettingsBody>
      <If when={appearance.trayIcon() === 'none'}>
        <SettingsSection>
          <SettingsRow
            label={mac ? tr('Menu bar icon is hidden') : tr('System tray icon is hidden')}
            description={tr('Choose a visible icon in Appearance to show this menu.')}
            tone="muted"
          />
        </SettingsSection>
      </If>

      <SettingsSection>
        <SettingsSelect
          label={mac ? tr('Clicking the menu bar icon') : tr('Clicking the system tray icon')}
          description={clickDescription()}
          value={trayMenuPreferences.clickMode()}
          choices={[
            { value: 'menu', title: tr('Open menu') },
            { value: 'focus', title: mac ? tr('Toggle window') : tr('Focus window') },
            {
              value: 'quick-launcher',
              title: tr('Quick launcher'),
              disabled:
                !quickToolsEnabled() && trayMenuPreferences.clickMode() !== 'quick-launcher',
            },
          ]}
          change={(value) => trayMenuPreferences.setClickMode(value as TrayClickMode)}
        />
      </SettingsSection>

      <SettingsSection
        title={tr('Menu items')}
        trailing={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <SettingsButton
              label={tr('Add separator')}
              tone="quiet"
              disabled={!trayMenuPreferences.canInsertSeparator()}
              onPress={() => trayMenuPreferences.insertSeparator()}
            />
            <If when={!trayMenuPreferences.isDefault()}>
              <SettingsButton
                label={tr('Reset to default')}
                tone="quiet"
                onPress={() => trayMenuPreferences.resetDefault()}
              />
            </If>
          </View>
        }
      >
        <Each of={items()} key={trayMenuEntryKey}>
          {(entry, index) => {
            const current = () => entry();
            if (current().kind === 'separator') {
              return (
                <SettingsRow
                  label={tr('Separator')}
                  leading={
                    <View
                      style={{
                        width: 18,
                        height: lineWidth(),
                        backgroundColor: C.line,
                      }}
                    />
                  }
                  tone="muted"
                  trailing={renderReorderControls(index, current, () => tr('Separator'))}
                />
              );
            }
            if (current().kind === 'system') {
              const id = () => (current() as Extract<TrayMenuEntry, { kind: 'system' }>).id;
              const hiddenByQuickTools = () => id() === 'quick-launcher' && !quickToolsEnabled();
              const hiddenByUpdates = () => id() === 'check-updates' && !updatesAvailable();
              const hiddenByRestart = () => id() === 'restart' && !canRestartDesktop();
              const hidden = () => hiddenByQuickTools() || hiddenByUpdates() || hiddenByRestart();
              const description = () => {
                if (id() === 'quit') return tr('Always kept in the menu');
                if (hiddenByQuickTools()) return tr('Hidden while quick tools are off');
                if (hiddenByUpdates()) return tr('Hidden while updates are unavailable');
                if (hiddenByRestart()) return tr('Hidden while restart is unavailable');
                const shortcut = systemShortcut(id());
                return shortcut ? `${tr('System')} · ${shortcut}` : tr('System');
              };
              const label = () => systemActionLabel(id());
              return (
                <SettingsRow
                  label={label()}
                  description={description()}
                  tone={hidden() ? 'muted' : undefined}
                  trailing={renderReorderControls(index, current, label)}
                />
              );
            }
            const key = () => (current() as Extract<TrayMenuEntry, { kind: 'tool' }>).key;
            const live = () => liveToolsByKey().get(key());
            const label = () => live()?.title ?? knownQuickToolLabel(key());
            const hidden = () => !quickToolsEnabled() || live() === undefined;
            const description = () => {
              if (!quickToolsEnabled()) return tr('Hidden while quick tools are off');
              const tool = live();
              if (!tool) return tr('Hidden while tool is unavailable');
              const parts = [
                tool.pluginTitle && tool.pluginTitle !== tool.title ? tool.pluginTitle : '',
                formatShortcut(tool.shortcut) ?? '',
              ].filter(Boolean);
              return parts.length > 0 ? parts.join(' · ') : tr('Quick tools');
            };
            return (
              <SettingsRow
                label={label()}
                description={description()}
                tone={hidden() ? 'muted' : undefined}
                trailing={renderReorderControls(index, current, label)}
              />
            );
          }}
        </Each>
      </SettingsSection>

      <If when={unaddedSystem().length > 0}>
        <SettingsSection title={tr('System items')}>
          <Each of={unaddedSystem()} key={(id) => id}>
            {(id) => {
              const shortcut = () => systemShortcut(id());
              return (
                <SettingsRow
                  label={systemActionLabel(id())}
                  description={shortcut()}
                  trailing={
                    <SettingsButton
                      label={tr('Add')}
                      tone="quiet"
                      onPress={() => trayMenuPreferences.addItem({ kind: 'system', id: id() })}
                    />
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>

      <SettingsSection title={tr('Quick tools')}>
        <If
          when={quickToolsEnabled()}
          else={
            <SettingsRow
              label={tr('Quick tools are turned off')}
              description={tr(
                'Turn on quick tools to add actions such as Screenshot, Clipboard history, or Notes.',
              )}
              trailing={
                <SettingsButton
                  label={tr('Open quick tools')}
                  tone="quiet"
                  onPress={() => trayActions()?.openSettings(quickToolsSettings)}
                />
              }
            />
          }
        >
          <If
            when={unaddedTools().length > 0}
            else={
              <SettingsRow label={tr('All available quick tools are in the menu.')} tone="muted" />
            }
          >
            <Each of={unaddedTools()} key={(tool) => tool.key}>
              {(tool) => {
                const description = () => {
                  const parts = [
                    tool().pluginTitle && tool().pluginTitle !== tool().title
                      ? tool().pluginTitle
                      : '',
                    formatShortcut(tool().shortcut) ?? '',
                  ].filter(Boolean);
                  return parts.length > 0 ? parts.join(' · ') : undefined;
                };
                return (
                  <SettingsRow
                    label={tool().title}
                    description={description()}
                    trailing={
                      <SettingsButton
                        label={tr('Add')}
                        tone="quiet"
                        onPress={() =>
                          trayMenuPreferences.addItem({ kind: 'tool', key: tool().key })
                        }
                      />
                    }
                  />
                );
              }}
            </Each>
          </If>
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}
