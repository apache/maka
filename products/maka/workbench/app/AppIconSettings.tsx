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

import { host } from 'maka/host';
import { colorScheme, Image, signal, View } from 'nsh';
import { appIcons, type IconMode } from './appIcons';
import { appIconGroups, appIconLabel, appIconHelp, appIconGroupLabel } from './appIconCatalog';
import { Icon } from './Icon';
import { SettingsPreset, SettingsPresetGrid } from './SettingsPreset';
import { tr } from './locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsSection,
  SettingsRow,
  SettingsSegmented,
  SettingsSwitch,
} from './SettingsPage';
import { themeLabel } from './ThemeEditor';
import { resolveThemeCornerRadius, useResolvedTheme } from '@maka-agent/ui';

type Preview = { id: string; preview: string };
type GroupId = (typeof appIconGroups)[number]['id'] | 'custom';
function groupIcons(options: Preview[]) {
  const remaining = new Map(options.map((option) => [option.id, option]));
  const groups: { id: GroupId; icons: Preview[] }[] = [];
  for (const { id, icons } of appIconGroups) {
    const items = icons.flatMap((id) => {
      const option = remaining.get(id);
      remaining.delete(id);
      return option ? [option] : [];
    });
    if (items.length) groups.push({ id, icons: items });
  }
  if (remaining.size) groups.push({ id: 'custom', icons: [...remaining.values()] });
  return groups;
}

export function AppIconSettings() {
  const theme = () => useResolvedTheme();
  const groups = signal<ReturnType<typeof groupIcons>>([]);
  const target = signal<IconMode>(colorScheme() === 'dark' ? 'dark' : 'light');
  const split = () => appIcons.choices().dark !== undefined;
  const selected = () => appIcons.choices()[split() ? target() : 'light'];
  const busy = signal(false);
  const error = signal('');
  const run = async (task: () => Promise<void>) => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    try {
      await task();
    } catch (e) {
      error.set(String(e));
    } finally {
      busy.set(false);
    }
  };
  const refresh = async () => groups.set(groupIcons(await host.listAppIcons()));
  const retry = () =>
    void run(async () => {
      await refresh();
      await appIcons.follow(colorScheme());
    });
  void run(refresh);
  const importIcon = () =>
    void run(async () => {
      const path = await host.chooseAppIcon();
      if (!path) return;
      const { id } = await host.importAppIcon({ path });
      await refresh();
      await appIcons.choose(target(), id);
    });
  return (
    <SettingsBody>
      <SettingsSection>
        <SettingsSwitch
          label={tr('appIcon.split')}
          checked={split()}
          disabled={busy()}
          onPress={() =>
            void run(async () => {
              const enabled = !split();
              await appIcons.split(enabled);
              target.set(enabled ? 'dark' : 'light');
            })
          }
        />
        <If when={split()}>
          <SettingsSegmented
            label={tr('Appearance')}
            value={target()}
            choices={(['light', 'dark'] as const).map((mode) => ({
              value: mode,
              title: themeLabel(mode),
            }))}
            disabled={busy()}
            change={(value) => target.set(value as IconMode)}
          />
        </If>
        <SettingsRow
          label={tr('appIcon.import')}
          description={tr('appIcon.importHelp')}
          disabled={busy()}
          onPress={importIcon}
          trailing={
            <Icon name="plus" size={16} color={theme().surfaces.group.foregrounds.secondary} />
          }
        />
      </SettingsSection>
      <If when={!!(error() || appIcons.problem())}>
        <SettingsProblem message={error() || appIcons.problem()} retry={retry} />
      </If>
      <Each of={groups()} key={(group) => group.id}>
        {(group) => (
          <SettingsSection title={appIconGroupLabel(group().id)}>
            <SettingsPresetGrid>
              <Each of={group().icons} key={(icon) => icon.id}>
                {(icon) => (
                  <View style={{ alignItems: 'center', gap: 4 }}>
                    <SettingsPreset
                      label={appIconLabel(icon().id)}
                      help={appIconHelp(icon().id)}
                      selected={selected() === icon().id}
                      disabled={busy()}
                      onPress={() => void run(() => appIcons.choose(target(), icon().id))}
                    >
                      <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
                        <Image src={icon().preview} style={{ width: 52, height: 52 }} />
                        <If when={selected() === icon().id}>
                          <View
                            accessibilityElementsHidden
                            style={{
                              position: 'absolute',
                              right: 4,
                              bottom: 4,
                              width: 16,
                              height: 16,
                              alignItems: 'center',
                              justifyContent: 'center',
                              borderRadius: theme().terminal
                                ? 0
                                : resolveThemeCornerRadius(theme(), {
                                    kind: 'capsule',
                                    height: 16,
                                  }),
                              backgroundColor: theme().colors.accent,
                            }}
                          >
                            <Icon name="check" size={12} color={theme().colors.onAccent} />
                          </View>
                        </If>
                      </View>
                    </SettingsPreset>
                    <If when={group().id === 'custom'}>
                      <SettingsButton
                        label={tr('appIcon.remove')}
                        icon="trash"
                        tone="quiet"
                        disabled={busy()}
                        onPress={() =>
                          void run(async () => {
                            await appIcons.remove(icon().id);
                            await refresh();
                          })
                        }
                      />
                    </If>
                  </View>
                )}
              </Each>
            </SettingsPresetGrid>
          </SettingsSection>
        )}
      </Each>
    </SettingsBody>
  );
}
