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

// The quick tools as one model, which the launcher and Settings › Quick tools both show: the same
// commands and the same pages, so a change in one is the change in the other.

import {
  batch,
  cleanup,
  computed,
  keymap,
  platform,
  signal,
  Storage,
  Scroll,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import type {
  UiContributionRef,
  UiRuntime,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolHandle,
  type SettingsPageInput,
  type SettingsPageNavigation,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { SettingsAnchor } from './SettingsAnchor';
import { settingsItems } from './settingsSearchCatalog';
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import { createSettingsList } from './settingsList';
import { stateLayer } from './ui';
import { PluginIcon } from './PluginIcon';
import { localizedPresentation, searchLabels, tr } from './locale';
import { contributionTitle } from './plugins/context';
import {
  CommandSettings,
  createCommands,
  entryKey,
  LauncherShortcutRow,
  toolStoragePath,
  type Commands,
  type ToolEntry,
} from './QuickCommands';
import {
  groupQuickTools,
  migrateDisabledPlugins,
  resolveQuickToolPage,
  type QuickToolGroup,
} from './quick-tools-state';
import {
  RowLine,
  SettingsBody,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
  SettingsSwitchControl,
  settingsColumnStyle,
  settingsInset,
} from './SettingsPage';
import { errorText, renderText } from './text';

export type Attached = { tool: UiContributionRef; handle: QuickToolHandle };

const ENABLED_KEY = 'maka.quick-launcher.tools-enabled';
const DISABLED_KEY = 'maka.quick-launcher.disabled-plugins';

export function quickPluginName(tool: UiContributionRef): string {
  const { presentation, package: owner } = tool.instance;
  return (presentation && localizedPresentation(presentation).displayName) || owner.id;
}
const pluginKey = (tool: UiContributionRef) => JSON.stringify(tool.instance.path);

export type QuickTools = {
  runtime: UiRuntime<JSX.Element>;
  /** Whether the launcher offers the tools at all; off until the user turns them on. */
  enabled(): boolean;
  setEnabled(enabled: boolean): void;
  /** Why the switch could not be read or saved. */
  failure(): unknown;
  ready(): boolean;
  toolEnabled(tool: UiContributionRef): boolean;
  toggleTool(tool: UiContributionRef): void;
  tools(): UiContributionRef[];
  /** What each tool attached, while the launcher's tools are mounted. */
  handles: Signal<ReadonlyMap<string, QuickToolHandle>>;
  attached(): Attached[];
  entries(): ToolEntry[];
  commands: Commands;
  /** The settings page the tool's plugin contributes, if any. */
  page(tool: UiContributionRef): UiContributionRef | undefined;
  /** Whether the tool has anything to set: commands, or a page. */
  configurable(tool: UiContributionRef): boolean;
  title(tool: UiContributionRef): string;
};

export function createQuickTools(runtime: UiRuntime<JSX.Element>): QuickTools {
  const enabled = signal(false);
  const failure = signal<unknown>(null);
  // A choice made before the stored one arrives wins over it.
  let chosen = false;
  Storage.getItem(ENABLED_KEY).then(
    (stored) => {
      if (!chosen) enabled.set(stored === 'true');
    },
    (reason) => failure.set(reason),
  );
  let saving: Promise<void> = Promise.resolve();
  const disabled = signal<ReadonlySet<string>>(new Set());
  const ready = signal(false);
  Storage.getItem(DISABLED_KEY)
    .then((raw) => {
      if (!raw) return;
      const keys: unknown = JSON.parse(raw);
      if (!Array.isArray(keys)) return;
      const { value, migrated } = migrateDisabledPlugins(
        keys.filter((key): key is string => typeof key === 'string'),
      );
      disabled.set(new Set(value));
      if (migrated) {
        const serialized = JSON.stringify(value);
        saving = saving
          .then(() => Storage.setItem(DISABLED_KEY, serialized))
          .catch((reason) => failure.set(reason));
      }
    })
    .catch((reason) => failure.set(reason))
    .finally(() => ready.set(true));
  const toolEnabled = (tool: UiContributionRef) => ready() && !disabled().has(pluginKey(tool));
  const handles = signal<ReadonlyMap<string, QuickToolHandle>>(new Map());
  const tools = () =>
    runtime
      .contributions()
      .filter(
        (item) =>
          item.declaration.kind === 'view' && item.declaration.contract === quickToolView.id,
      );
  const attached = () =>
    tools()
      .filter(toolEnabled)
      .flatMap((tool) => {
        const handle = handles().get(tool.key);
        return handle === undefined ? [] : [{ tool, handle }];
      });
  const entries = () =>
    attached().flatMap(({ tool, handle }) =>
      handle.entries().map((entry) => ({ key: entryKey(tool, entry), tool, entry })),
    );
  const page = (tool: UiContributionRef) => resolveQuickToolPage(tool, tools(), runtime.settings());
  const ownEntries = (tool: UiContributionRef) =>
    entries().filter((item) => item.tool.key === tool.key);
  return {
    runtime,
    enabled,
    setEnabled(next) {
      chosen = true;
      enabled.set(next);
      const value = String(next);
      saving = saving
        .then(() => Storage.setItem(ENABLED_KEY, value))
        .catch((reason) => failure.set(reason));
    },
    failure,
    tools,
    ready,
    toolEnabled,
    toggleTool(tool) {
      if (!ready()) return;
      const key = pluginKey(tool);
      const next = new Set(disabled());
      if (next.has(key)) next.delete(key);
      else next.add(key);
      disabled.set(next);
      const value = JSON.stringify([...next]);
      saving = saving
        .then(() => Storage.setItem(DISABLED_KEY, value))
        .catch((reason) => failure.set(reason));
    },
    handles,
    attached,
    entries,
    commands: createCommands((key) =>
      tools().some((tool) => !toolEnabled(tool) && key.startsWith(`${toolStoragePath(tool)}/`)),
    ),
    page,
    configurable: (tool) => page(tool) !== undefined || ownEntries(tool).length > 0,
    title(tool) {
      const own = page(tool);
      if (own) return contributionTitle(own);
      const names = ownEntries(tool).map((item) => item.entry.title);
      if (names.length === 1) return names[0]!;
      if (tool.instance.presentation) return quickPluginName(tool);
      return names.length > 0 ? names.join(' · ') : tool.instance.path.join(' / ');
    },
  };
}

export function quickSettingsItems(quick: QuickTools): SettingsSearchItem[] {
  const rows: SettingsSearchItem[] = [
    {
      id: 'enabled',
      title: tr('Turn on quick tools'),
      keywords: [...searchLabels('Turn on quick tools'), 'quick tools', '快捷工具'],
    },
    {
      id: 'shortcut',
      title: tr('Quick launcher'),
      keywords: [...searchLabels('Quick launcher'), 'shortcut', 'hotkey', '启动快捷键', '快捷键'],
    },
  ];
  const entries = quick.entries();
  const groups = groupQuickTools(quick.tools());
  for (const group of groups) {
    if (group.tools.length > 1) {
      const presentation = group.primary.instance.presentation;
      rows.push({
        id: JSON.stringify([group.key, null]),
        title: quickPluginName(group.primary),
        keywords: [
          quickPluginName(group.primary),
          group.primary.instance.package.id,
          presentation?.displayName ?? '',
          ...Object.values(presentation?.localizations ?? {}).map(
            (locale) => locale?.displayName ?? '',
          ),
          ...group.tools.map((tool) => quick.title(tool)),
        ],
      });
    }
    for (const tool of group.tools) {
      const title = quick.title(tool);
      const child = (anchor: string | null) => JSON.stringify([tool.key, anchor]);
      const presentation = tool.instance.presentation;
      const names = [
        quickPluginName(tool),
        tool.instance.package.id,
        tool.id,
        presentation?.displayName ?? '',
        ...Object.values(presentation?.localizations ?? {}).map(
          (locale) => locale?.displayName ?? '',
        ),
      ];
      rows.push({
        id: child(null),
        title,
        ...(group.tools.length > 1 ? { group: quickPluginName(group.primary) } : {}),
        keywords: names,
      });
      const page = quick.page(tool);
      const pluginItems = page && quick.runtime.settingsSearch?.(page);
      for (const item of pluginItems?.length
        ? pluginItems
        : settingsItems(tool.instance.package.id.replace(/^maka\./, ''))) {
        rows.push({
          ...item,
          id: child(item.id),
          group: title,
          keywords: [...item.keywords, ...names],
        });
      }
      for (const item of entries.filter((entry) => entry.tool.key === tool.key)) {
        rows.push({
          id: child(item.key),
          title: item.entry.title,
          group: title,
          keywords: [
            ...names,
            ...item.entry.keywords,
            'shortcut',
            'alias',
            '快捷键',
            '别名',
            quick.commands.choice(item.key)?.alias ?? '',
          ],
        });
      }
    }
  }
  return rows;
}

export function QuickToolSettings(props: {
  quick: QuickTools;
  tool: UiContributionRef;
  recording: Signal<string | null>;
  /** Where the plugin's page registers its own navigation. */
  attach(navigation: SettingsPageNavigation): () => void;
}): JSX.Element {
  const { quick } = props;
  const terminal = platform.idiom === 'terminal';
  const entries = () => quick.entries().filter((item) => item.tool.key === props.tool.key);
  const page = () => quick.page(props.tool);
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <If when={entries().length > 0}>
        <Scroll
          style={{ maxHeight: page() ? '50%' : '100%', flexShrink: 1 }}
          contentStyle={{
            paddingTop: terminal ? 0 : 12,
            paddingBottom: terminal ? 0 : page() ? 12 : 40,
          }}
        >
          <View style={settingsColumnStyle()}>
            <CommandSettings
              entries={entries()}
              all={quick.entries()}
              commands={quick.commands}
              recording={props.recording}
            />
          </View>
        </Scroll>
      </If>
      <If when={quick.commands.failure() !== null}>
        <View
          style={{
            ...settingsColumnStyle(),
            paddingTop: terminal ? 0 : 12,
            paddingBottom: terminal ? 0 : 12,
          }}
        >
          <SettingsProblem
            message={renderText(
              errorText(quick.commands.failure(), 'Could not load or save quick tool settings.'),
            )}
          />
        </View>
      </If>
      <If when={page() !== undefined}>
        <View style={{ flex: 1, minHeight: 0 }}>
          {quick.runtime.render(page()!, {
            sessionId: null,
            input: { settings: { attach: props.attach } } satisfies SettingsPageInput,
          })}
        </View>
      </If>
    </View>
  );
}

/** A place where a page's own navigation, and a shortcut being recorded, are held. */
export function createToolNavigation() {
  const inner = signal<SettingsPageNavigation | null>(null);
  const recording = signal<string | null>(null);
  return {
    inner,
    recording,
    attach(value: SettingsPageNavigation) {
      inner.set(value);
      return () => {
        if (inner() === value) inner.set(null);
      };
    },
    /** Escape or back: stops recording, then lets the page go back; true when nothing did. */
    back(): boolean {
      if (recording() !== null) {
        recording.set(null);
        return false;
      }
      return inner()?.back() ?? true;
    },
    leave(next: () => void) {
      const page = inner();
      if (page?.leave) page.leave(next);
      else next();
    },
  };
}

function QuickToolGroupList(props: {
  quick: QuickTools;
  group: () => QuickToolGroup<UiContributionRef> | null;
  active: () => boolean;
  open(tool: UiContributionRef): void;
  mark(tool: UiContributionRef): JSX.Element;
  summary(tool: UiContributionRef): string;
}): JSX.Element {
  const { quick } = props;
  const subList = createSettingsList(
    () => props.group()?.tools.map((item) => item.key) ?? [],
    props.active,
  );
  return (
    <SettingsBody>
      <SettingsSection>
        <View ref={subList.root} {...subList.focusProps} focusable>
          <Each of={props.group()?.tools ?? []} key={(item: UiContributionRef) => item.key}>
            {(item) => (
              <SettingsAnchor id={item().key} onReveal={() => subList.focus(item().key)}>
                <View
                  ref={(node) =>
                    subList.row(item().key, node, () => {
                      if (quick.configurable(item())) props.open(item());
                    })
                  }
                  focusable
                  onFocus={() => subList.select(item().key)}
                  style={{
                    backgroundColor:
                      subList.active() === item().key ? stateLayer('selected') : undefined,
                  }}
                >
                  <SettingsRow
                    label={quick.title(item())}
                    leading={props.mark(item())}
                    description={props.summary(item()) || undefined}
                    opens={quick.configurable(item())}
                    onPress={quick.configurable(item()) ? () => props.open(item()) : undefined}
                  />
                </View>
              </SettingsAnchor>
            )}
          </Each>
        </View>
      </SettingsSection>
    </SettingsBody>
  );
}

/** Settings › Quick tools: every tool with something to set, each opening its settings. */
export function QuickToolsSettings(props: {
  quick: QuickTools;
  input: SettingsPageInput | undefined;
  initialTool?: UiContributionRef | null;
  exitTool?: (() => void) | undefined;
}): JSX.Element {
  const { quick } = props;
  const toolIdentity = (item: UiContributionRef) =>
    JSON.stringify([item.instance.instance, item.id]);
  const groups = computed(() => groupQuickTools(quick.tools()));
  const selectedGroup = signal<string | null>(null);
  const selectedId = signal<string | null>(
    props.initialTool ? toolIdentity(props.initialTool) : null,
  );
  const selected = computed((): UiContributionRef | null => {
    const id = selectedId();
    if (id === null) return null;
    return quick.tools().find((item) => toolIdentity(item) === id) ?? null;
  });
  const activeGroup = computed((): QuickToolGroup<UiContributionRef> | null => {
    const key = selectedGroup();
    if (key === null) return null;
    return groups().find((group) => group.key === key && group.tools.length > 1) ?? null;
  });
  const tool = createToolNavigation();
  const list = createSettingsList(
    () => groups().map((item) => item.key),
    () => !selected() && !activeGroup() && quick.enabled() && !tool.recording(),
  );
  const open = (item: UiContributionRef) => {
    if (!activeGroup()) list.select(item.key);
    selectedId.set(toolIdentity(item));
  };
  const openGroup = (group: QuickToolGroup<UiContributionRef>) => {
    list.select(group.key);
    selectedGroup.set(group.key);
  };
  const toggle = (group: QuickToolGroup<UiContributionRef>) => {
    list.focus(group.key);
    quick.toggleTool(group.primary);
  };
  const groupConfigurable = (group: QuickToolGroup<UiContributionRef>) =>
    group.tools.length > 1
      ? group.tools.some((item) => quick.configurable(item))
      : quick.configurable(group.primary);
  const groupTitle = (group: QuickToolGroup<UiContributionRef>) =>
    group.tools.length > 1 ? quickPluginName(group.primary) : quick.title(group.primary);
  const close = () => tool.leave(props.exitTool ?? (() => selectedId.set(null)));
  const parent = props.input?.settings;
  if (parent)
    cleanup(
      parent.attach({
        title: () =>
          selected() !== null
            ? (tool.inner()?.title() ?? quick.title(selected()!))
            : activeGroup() !== null
              ? quickPluginName(activeGroup()!.primary)
              : tr('Quick tools'),
        recording: () => tool.recording() !== null,
        returnToRoot: () =>
          batch(() => {
            selectedId.set(null);
            selectedGroup.set(null);
          }),
        revealTarget(id) {
          tool.recording.set(null);
          if (id === 'enabled' || id === 'shortcut' || !quick.enabled()) {
            batch(() => {
              selectedId.set(null);
              selectedGroup.set(null);
            });
            return !quick.enabled() ? 'enabled' : id;
          }
          const [key, anchor] = JSON.parse(id) as [string, string | null];
          const matchedGroup = groups().find(
            (group) => group.key === key && group.tools.length > 1,
          );
          if (matchedGroup) {
            if (!groupConfigurable(matchedGroup)) {
              batch(() => {
                selectedId.set(null);
                selectedGroup.set(null);
              });
              return matchedGroup.key;
            }
            batch(() => {
              selectedId.set(null);
              openGroup(matchedGroup);
            });
            return anchor;
          }
          const ownerGroup = groups().find((group) => group.tools.some((item) => item.key === key));
          const next = ownerGroup?.tools.find((item) => item.key === key);
          if (!ownerGroup || !next || !quick.configurable(next)) {
            batch(() => {
              selectedId.set(null);
              selectedGroup.set(null);
            });
            return ownerGroup?.key ?? key;
          }
          batch(() => {
            if (ownerGroup.tools.length > 1) selectedGroup.set(ownerGroup.key);
            else selectedGroup.set(null);
            open(next);
          });
          return anchor;
        },
        nested: () => selected() !== null || activeGroup() !== null,
        navigation: () =>
          selected() !== null
            ? `${selected()!.key}/${tool.inner()?.navigation() ?? ''}`
            : activeGroup() !== null
              ? `group:${activeGroup()!.key}`
              : '',
        back() {
          // At the list, Escape first stops recording the launcher shortcut.
          if (selected() !== null) {
            if (tool.back()) close();
            return false;
          }
          if (activeGroup() !== null) {
            selectedGroup.set(null);
            return false;
          }
          return tool.back();
        },
        leave: (next) => tool.leave(next),
        busy: () => tool.inner()?.busy?.() ?? false,
        action: () => (selected() === null ? null : (tool.inner()?.action?.() ?? null)),
      }),
    );
  const mark = (item: UiContributionRef) => (
    <PluginIcon
      icon={item.instance.presentation?.icon}
      entry={quick.handles().get(item.key)?.entries()[0]}
      muted={!quick.toolEnabled(item)}
    />
  );
  const groupMark = (group: QuickToolGroup<UiContributionRef>) =>
    group.tools.length > 1 ? (
      <PluginIcon
        icon={group.primary.instance.presentation?.icon}
        muted={!quick.toolEnabled(group.primary)}
      />
    ) : (
      mark(group.primary)
    );
  const summary = (item: UiContributionRef) =>
    quick
      .entries()
      .filter((entry) => entry.tool.key === item.key)
      .flatMap((entry) => {
        const choice = quick.commands.choice(entry.key);
        return [choice?.alias, choice?.shortcut && keymap.label(choice.shortcut)].filter(
          (part): part is string => Boolean(part),
        );
      })
      .join(' · ');
  const groupSummary = (group: QuickToolGroup<UiContributionRef>) =>
    group.tools.length > 1
      ? group.tools.map((item) => quick.title(item)).join(' · ')
      : summary(group.primary);
  return (
    <If
      when={selected() === null && activeGroup() === null}
      else={
        <If
          when={selected() !== null}
          else={
            <QuickToolGroupList
              quick={quick}
              group={activeGroup}
              active={() =>
                activeGroup() !== null && !selected() && quick.enabled() && !tool.recording()
              }
              open={open}
              mark={mark}
              summary={summary}
            />
          }
        >
          <Each of={selected() ? [selected()!] : []} key={(item) => item.key}>
            {(item) => (
              <QuickToolSettings
                quick={quick}
                tool={item()}
                recording={tool.recording}
                attach={tool.attach}
              />
            )}
          </Each>
        </If>
      }
    >
      <SettingsBody>
        <SettingsSection>
          <SettingsAnchor id="enabled">
            <SettingsSwitch
              label={tr('Turn on quick tools')}
              description={tr(
                'Press {shortcut} anywhere to open the quick launcher, with its tools, commands and Maka Bot. Still being refined.',
                { shortcut: keymap.label(quick.commands.launcher()) },
              )}
              checked={quick.enabled()}
              onPress={() => quick.setEnabled(!quick.enabled())}
            />
          </SettingsAnchor>
          <If when={quick.enabled()}>
            <SettingsAnchor id="shortcut">
              <LauncherShortcutRow
                all={quick.entries()}
                commands={quick.commands}
                recording={tool.recording}
              />
            </SettingsAnchor>
          </If>
        </SettingsSection>
        <If when={quick.failure() !== null || quick.commands.failure() !== null}>
          <SettingsProblem
            message={renderText(
              errorText(
                quick.failure() ?? quick.commands.failure(),
                'Could not load or save quick tool settings.',
              ),
            )}
          />
        </If>
        <If when={quick.enabled()}>
          <SettingsSection
            note={tr(
              'In the quick launcher, {shortcut} on a selected tool opens these same settings.',
              { shortcut: keymap.label('mod+,') },
            )}
          >
            <View ref={list.root} {...list.focusProps} focusable>
              <Each of={groups()} key={(item: QuickToolGroup<UiContributionRef>) => item.key}>
                {(item) => (
                  <SettingsAnchor id={item().key} onReveal={() => list.focus(item().key)}>
                    <View
                      ref={(node) =>
                        list.row(item().key, node, () => {
                          if (groupConfigurable(item())) {
                            if (item().tools.length > 1) openGroup(item());
                            else open(item().primary);
                          } else if (quick.ready()) {
                            quick.toggleTool(item().primary);
                          }
                        })
                      }
                      focusable
                      onFocus={() => list.select(item().key)}
                      style={{
                        backgroundColor:
                          list.active() === item().key ? stateLayer('selected') : undefined,
                      }}
                    >
                      <If
                        when={groupConfigurable(item())}
                        else={
                          <SettingsSwitch
                            label={groupTitle(item())}
                            leading={groupMark(item())}
                            checked={quick.toolEnabled(item().primary)}
                            disabled={!quick.ready()}
                            onPress={() => toggle(item())}
                          />
                        }
                      >
                        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                          <RowLine />
                          <View style={{ flex: 1, minWidth: 0 }}>
                            <SettingsRow
                              label={groupTitle(item())}
                              leading={groupMark(item())}
                              description={groupSummary(item()) || undefined}
                              opens
                              line={false}
                              onPress={() => {
                                if (item().tools.length > 1) openGroup(item());
                                else open(item().primary);
                              }}
                            />
                          </View>
                          <View
                            style={{
                              paddingHorizontal: settingsInset,
                              alignSelf: 'stretch',
                              alignItems: 'center',
                              justifyContent: 'center',
                            }}
                          >
                            <SettingsSwitchControl
                              accessibilityLabel={groupTitle(item())}
                              checked={quick.toolEnabled(item().primary)}
                              disabled={!quick.ready()}
                              onChange={() => toggle(item())}
                            />
                          </View>
                        </View>
                      </If>
                    </View>
                  </SettingsAnchor>
                )}
              </Each>
            </View>
            <If when={groups().length === 0}>
              <SettingsRow label={tr('No quick tools to set up.')} tone="muted" />
            </If>
          </SettingsSection>
        </If>
      </SettingsBody>
    </If>
  );
}
