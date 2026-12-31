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

import { computed, keymap, platform, signal, Text, View, type JSX } from 'nsh';
import { quickToolsSettings } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { appearance } from './appearance';
import { appUpdater } from './appUpdater';
import { canRestartDesktop } from './chrome';
import { Icon } from './Icon';
import { tr } from './locale';
import { QuickKeycap } from './QuickBar';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  settingsInset,
} from './SettingsPage';
import {
  ALL_TRAY_SYSTEM_ACTIONS,
  canMoveTrayMenuItem,
  countVisibleTrayTools,
  describeTraySystemRow,
  describeTrayToolRow,
  hasTraySystemAction,
  hasTrayToolAction,
  isProtectedTrayMenuEntry,
  MAX_INLINE_TRAY_TOOLS,
  sanitizeTrayMenuShortcut,
  trayMenuEntryKey,
  type TrayClickMode,
  type TrayMenuEntry,
  type TrayMenuRowMeta,
  type TrayQuickToolDescriptor,
  type TraySystemActionId,
} from './trayMenuCore';
import { trayActions, trayMenuPreferences } from './trayMenuPreferences';
import {
  FONT_WEIGHTS,
  IconButton,
  lookRadius,
  PILL,
  proportionalLineHeight,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const terminal = platform.idiom === 'terminal';
const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const alwaysShowControls = () => terminal || isTouch();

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

function TrayStatusPill(props: { label: string }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        paddingHorizontal: 8,
        paddingVertical: 2,
        borderRadius: lookRadius(theme().look, PILL),
        backgroundColor: theme().colors.raised,
        flexShrink: 0,
      }}
    >
      <Text
        style={{
          fontSize: theme().typography.fontSizes.secondary,
          lineHeight: proportionalLineHeight(
            theme().typography.fontSizes.secondary,
            theme().terminal,
          ),
          color: theme().surfaces.inline.foregrounds.muted,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

function TrayReorderControls(props: {
  items: () => readonly TrayMenuEntry[];
  index: () => number;
  entry: () => TrayMenuEntry;
  label: () => string;
}) {
  const protectedEntry = () => isProtectedTrayMenuEntry(props.entry());
  const isSeparator = () => props.entry().kind === 'separator';
  const terminalCellStyle = terminal ? { width: 32, minHeight: 16, height: 16 } : undefined;
  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
      <IconButton
        size="sm"
        surface="group"
        icon="up"
        label={tr('Move {name} up', { name: props.label() })}
        tooltip={tr('Move up')}
        disabled={!canMoveTrayMenuItem(props.items(), props.index(), -1)}
        onPress={() => trayMenuPreferences.moveItem(props.index(), -1)}
        style={terminalCellStyle}
      />
      <IconButton
        size="sm"
        surface="group"
        icon="down"
        label={tr('Move {name} down', { name: props.label() })}
        tooltip={tr('Move down')}
        disabled={!canMoveTrayMenuItem(props.items(), props.index(), 1)}
        onPress={() => trayMenuPreferences.moveItem(props.index(), 1)}
        style={terminalCellStyle}
      />
      <IconButton
        size="sm"
        surface="group"
        icon="trash"
        label={
          protectedEntry()
            ? tr('Quit cannot be removed')
            : isSeparator()
              ? tr('Remove separator')
              : tr('Remove {name}', { name: props.label() })
        }
        tooltip={protectedEntry() ? tr('Always kept in the menu') : tr('Remove')}
        disabled={protectedEntry()}
        onPress={() => trayMenuPreferences.removeItem(props.index())}
        style={terminalCellStyle}
      />
    </View>
  );
}

function TrayMenuSeparatorRow(props: {
  items: () => readonly TrayMenuEntry[];
  index: () => number;
  entry: () => TrayMenuEntry;
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const hovered = signal(false);
  const focused = signal(false);
  const controlsVisible = () => alwaysShowControls() || hovered() || focused();
  const highlighted = () => !alwaysShowControls() && (hovered() || focused());
  return (
    <View
      focusable={!alwaysShowControls()}
      accessibilityLabel={tr('Separator')}
      focusVisibleStyle={
        theme().terminal
          ? { backgroundColor: theme().colors.raised }
          : {
              outlineStyle: 'solid',
              outlineWidth: 2,
              outlineColor: theme().states.focusRing,
              outlineOffset: -2,
            }
      }
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{
        height: terminal ? 16 : shared.isTouchIdiom() ? 36 : 26,
        paddingHorizontal: settingsInset,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        backgroundColor: highlighted() ? theme().states.hover : undefined,
      }}
    >
      <View
        accessibilityElementsHidden
        style={{
          flex: 1,
          minWidth: 16,
          height: theme().geometry.lineWidth,
          backgroundColor: theme().colors.line,
          pointerEvents: 'none',
        }}
      />
      <If when={controlsVisible()}>
        <TrayReorderControls
          items={props.items}
          index={props.index}
          entry={props.entry}
          label={() => tr('Separator')}
        />
      </If>
    </View>
  );
}

function TrayMenuEntryRow(props: {
  items: () => readonly TrayMenuEntry[];
  index: () => number;
  entry: () => TrayMenuEntry;
  label: () => string;
  meta: () => TrayMenuRowMeta;
  showLine: () => boolean;
}) {
  const theme = () => useResolvedTheme();
  const hovered = signal(false);
  const focused = signal(false);
  const controlsVisible = () => alwaysShowControls() || hovered() || focused();
  const highlighted = () => !alwaysShowControls() && (hovered() || focused());
  const hasTrailingMeta = () => Boolean(props.meta().statusBadge || props.meta().shortcut);
  const showTrailingMeta = () => hasTrailingMeta() && (alwaysShowControls() || !controlsVisible());
  return (
    <View
      focusable={!alwaysShowControls()}
      accessibilityLabel={props.label()}
      focusVisibleStyle={
        theme().terminal
          ? { backgroundColor: theme().colors.raised }
          : {
              outlineStyle: 'solid',
              outlineWidth: 2,
              outlineColor: theme().states.focusRing,
              outlineOffset: -2,
            }
      }
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{
        minHeight: terminal ? 16 : 44,
        paddingHorizontal: settingsInset,
        paddingVertical: terminal ? 0 : 9,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 12,
        backgroundColor: highlighted() ? theme().states.hover : undefined,
      }}
    >
      <If when={props.showLine()}>
        <RowLine />
      </If>
      <View style={{ flex: 1, minWidth: 0, gap: terminal ? 0 : 2 }}>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.secondary,
            lineHeight: terminal ? 16 : 19,
            color: props.meta().hidden
              ? theme().surfaces.group.foregrounds.muted
              : theme().surfaces.group.foregrounds.text,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.label()}
        </Text>
        <If when={Boolean(props.meta().subtitle)}>
          <Text
            style={{
              ...(terminal
                ? { fontSize: theme().typography.fontSizes.secondary, lineHeight: 16 }
                : { fontSize: theme().typography.fontSizes.small, lineHeight: 18 }),
              color: theme().surfaces.group.foregrounds.muted,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {props.meta().subtitle}
          </Text>
        </If>
      </View>
      <If when={showTrailingMeta() || controlsVisible()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            flexShrink: 0,
          }}
        >
          <If when={showTrailingMeta()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                flexShrink: 0,
              }}
            >
              <If when={Boolean(props.meta().statusBadge)}>
                <TrayStatusPill label={props.meta().statusBadge!} />
              </If>
              <If when={Boolean(props.meta().shortcut)}>
                <QuickKeycap label={props.meta().shortcut!} />
              </If>
            </View>
          </If>
          <If when={controlsVisible()}>
            <TrayReorderControls
              items={props.items}
              index={props.index}
              entry={props.entry}
              label={props.label}
            />
          </If>
        </View>
      </If>
    </View>
  );
}

function TrayAddSubheader(props: { title: string; line?: boolean }): JSX.Element {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        paddingHorizontal: settingsInset,
        paddingTop: terminal ? 0 : 10,
        paddingBottom: terminal ? 0 : 4,
      }}
    >
      <If when={props.line !== false}>
        <RowLine />
      </If>
      <Text
        style={{
          fontSize: theme().typography.fontSizes.small,
          lineHeight: terminal ? 16 : 18,
          fontWeight: FONT_WEIGHTS.medium,
          color: theme().surfaces.group.foregrounds.muted,
        }}
      >
        {props.title}
      </Text>
    </View>
  );
}

export function TrayMenuSettings() {
  const theme = () => useResolvedTheme();
  const mac = platform.os === 'macos';
  const addItemsOpen = signal(false);
  const items = () => trayMenuPreferences.items();
  const quickToolsEnabled = () => trayActions()?.quickToolsEnabled() ?? false;
  const liveTools = computed(() => trayActions()?.quickToolEntries() ?? []);
  const liveToolsByKey = computed(() => {
    const map = new Map<string, TrayQuickToolDescriptor>();
    for (const tool of liveTools()) map.set(tool.key, tool);
    return map;
  });
  const liveToolKeys = computed(() => new Set(liveToolsByKey().keys()));
  const visibleToolCount = computed(() =>
    countVisibleTrayTools(items(), quickToolsEnabled(), liveToolKeys()),
  );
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
  const availableAddCount = computed(
    () => unaddedSystem().length + (quickToolsEnabled() ? unaddedTools().length : 0),
  );
  const canExpandAddItems = computed(() => availableAddCount() > 0 || !quickToolsEnabled());
  const addItemsExpanded = () => canExpandAddItems() && addItemsOpen();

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
        note={
          visibleToolCount() > MAX_INLINE_TRAY_TOOLS
            ? tr(
                'Showing the first {count} quick tools directly; the rest appear in “More quick tools”.',
                { count: MAX_INLINE_TRAY_TOOLS },
              )
            : undefined
        }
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
            const showLine = () => {
              const i = index();
              return i > 0 && items()[i - 1]?.kind !== 'separator';
            };
            if (current().kind === 'separator') {
              return <TrayMenuSeparatorRow items={items} index={index} entry={current} />;
            }
            if (current().kind === 'system') {
              const id = () => (current() as Extract<TrayMenuEntry, { kind: 'system' }>).id;
              const label = () => systemActionLabel(id());
              const meta = () =>
                describeTraySystemRow({
                  id: id(),
                  quickToolsEnabled: quickToolsEnabled(),
                  updatesAvailable: updatesAvailable(),
                  canRestart: canRestartDesktop(),
                  shortcut: systemShortcut(id()),
                  labels: {
                    hidden: tr('Hidden'),
                    alwaysKept: tr('Always kept in the menu'),
                    quickToolsOff: tr('Quick tools are turned off'),
                    updatesUnavailable: tr('Updates are unavailable'),
                    restartUnavailable: tr('Restart is unavailable'),
                  },
                });
              return (
                <TrayMenuEntryRow
                  items={items}
                  index={index}
                  entry={current}
                  label={label}
                  meta={meta}
                  showLine={showLine}
                />
              );
            }
            const key = () => (current() as Extract<TrayMenuEntry, { kind: 'tool' }>).key;
            const live = () => liveToolsByKey().get(key());
            const label = () => live()?.title ?? knownQuickToolLabel(key());
            const meta = () =>
              describeTrayToolRow({
                quickToolsEnabled: quickToolsEnabled(),
                tool: live(),
                shortcut: formatShortcut(live()?.shortcut),
                labels: {
                  hidden: tr('Hidden'),
                  quickToolsOff: tr('Quick tools are turned off'),
                  toolUnavailable: tr('Tool is unavailable'),
                },
              });
            return (
              <TrayMenuEntryRow
                items={items}
                index={index}
                entry={current}
                label={label}
                meta={meta}
                showLine={showLine}
              />
            );
          }}
        </Each>
      </SettingsSection>

      <SettingsSection>
        <SettingsRow
          label={tr('Add items to menu')}
          description={
            availableAddCount() === 0
              ? quickToolsEnabled()
                ? tr('All available items are in the menu.')
                : !addItemsExpanded()
                  ? tr('Quick tools are turned off')
                  : undefined
              : undefined
          }
          tone={availableAddCount() === 0 && quickToolsEnabled() ? 'muted' : undefined}
          leading={
            canExpandAddItems() ? (
              <Icon
                name={addItemsExpanded() ? 'down' : 'right'}
                size={14}
                color={theme().surfaces.group.foregrounds.muted}
              />
            ) : undefined
          }
          trailing={
            availableAddCount() > 0 ? (
              <TrayStatusPill label={tr('{count} available', { count: availableAddCount() })} />
            ) : undefined
          }
          onPress={canExpandAddItems() ? () => addItemsOpen.set(!addItemsOpen()) : undefined}
        />
        <If when={addItemsExpanded()}>
          <If when={unaddedSystem().length > 0}>
            <TrayAddSubheader title={tr('System items')} />
            <Each of={unaddedSystem()} key={(id) => id}>
              {(id, index) => {
                const shortcut = () => systemShortcut(id());
                return (
                  <SettingsRow
                    label={systemActionLabel(id())}
                    line={index() > 0}
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <If when={Boolean(shortcut())}>
                          <QuickKeycap label={shortcut()!} />
                        </If>
                        <SettingsButton
                          label={tr('Add')}
                          tone="quiet"
                          onPress={() => trayMenuPreferences.addItem({ kind: 'system', id: id() })}
                        />
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </If>

          <TrayAddSubheader title={tr('Quick tools')} />
          <If
            when={quickToolsEnabled()}
            else={
              <SettingsRow
                label={tr('Quick tools are turned off')}
                description={tr(
                  'Turn on quick tools to add actions such as Screenshot, Clipboard history, or Notes.',
                )}
                line={false}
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
                <SettingsRow
                  label={tr('All available quick tools are in the menu.')}
                  tone="muted"
                  line={false}
                />
              }
            >
              <Each of={unaddedTools()} key={(tool) => tool.key}>
                {(tool, index) => {
                  const source = () =>
                    tool().pluginTitle && tool().pluginTitle !== tool().title
                      ? tool().pluginTitle
                      : undefined;
                  const shortcut = () => formatShortcut(tool().shortcut);
                  return (
                    <SettingsRow
                      label={tool().title}
                      description={source()}
                      line={index() > 0}
                      trailing={
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                          <If when={Boolean(shortcut())}>
                            <QuickKeycap label={shortcut()!} />
                          </If>
                          <SettingsButton
                            label={tr('Add')}
                            tone="quiet"
                            onPress={() =>
                              trayMenuPreferences.addItem({ kind: 'tool', key: tool().key })
                            }
                          />
                        </View>
                      }
                    />
                  );
                }}
              </Each>
            </If>
          </If>
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}
