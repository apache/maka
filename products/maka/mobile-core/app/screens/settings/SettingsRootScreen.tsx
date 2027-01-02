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

import {
  platform,
  cleanup,
  computed,
  effect,
  safeAreaInsets,
  Scroll,
  signal,
  View,
  token,
} from 'nsh';
import { MenuButton, NavPage, type MenuButtonItem } from 'nsh/base';
import type { SavedHostItem } from '../../bridge';
import { languagePreferenceBusy, languagePreferenceError, tr } from '../../locale';
import {
  activeHostInfo,
  directoryStatus,
  hostById,
  hostStatusKind,
  hostStatusText,
  joinedServer,
  openAddComputerFlow,
  savedHosts,
} from '../../state/hostPool';
import {
  appearancePreference,
  dictationLanguagePreference,
  hapticsEnabled,
  hapticSelection,
  saveAppearancePreference,
  saveDictationLanguagePreference,
  saveHapticsEnabled,
  type AppearancePreference,
  type DictationLanguagePreference,
} from '../../state/preferences';
import { SUPPORTED_LOCALES } from '../../../../../../packages/plugin-sdk/src/index.js';
import {
  buildDictationLanguageOptions,
  isDictationLanguagePreference,
} from '../../state/dictationPolicy';
import {
  connectionCatalog,
  modelConnectionLabels,
  modelLabel,
  resolveDefaultModel,
} from '../../state/settings/models';
import { settingsRpc } from '../../state/settings/rpc';
import { BakaAvatar } from '../chats/BakaAvatar';
import { hostBakaAvatar } from '../../state/sessions';
import { SettingSwitchControl } from './SettingsForm';
import { hostSourceLabels, duplicateHostIds } from './hostDisplay';
import {
  BannerNotice,
  GroupRow,
  Icon,
  IconBadge,
  InsetGroup,
  ScreenHeader,
  StatusDot,
} from '../../ui';
import {
  buildLanguageMenuItems,
  currentLanguageDisplayName,
  onSelectLanguageId,
} from '../onboarding/LanguageMenuTrigger';

function appearanceLabel(pref: AppearancePreference): string {
  switch (pref) {
    case 'light':
      return tr('Light');
    case 'dark':
      return tr('Dark');
    default:
      return tr('System');
  }
}

const DICTATION_LANGUAGE_OPTIONS = buildDictationLanguageOptions(SUPPORTED_LOCALES);

function dictationLanguageLabel(pref: DictationLanguagePreference): string {
  if (pref === 'auto') return tr('Automatic');
  return DICTATION_LANGUAGE_OPTIONS.find((option) => option.id === pref)?.label ?? tr('Automatic');
}

export function SettingsRootScreen(props: {
  bottomPadding: number;
  bakaRoot?: string;
  onAppearance: (rootId: string) => void;
  modelSettingsRevision: number;
  onOpenLog(): void;
  onOpenNotifications(): void;
  onOpenServer(): void;
  onOpenComputer: (rootId: string) => void;
}) {
  const insets = safeAreaInsets();
  const defaultModels = signal<Record<string, string>>({});
  const connectionKey = computed(() =>
    JSON.stringify(
      savedHosts().flatMap(({ rootId }) => {
        const info = activeHostInfo(rootId);
        return info?.endpoints.includes('settings') ? [[rootId, info.generation]] : [];
      }),
    ),
  );
  effect(() => {
    props.modelSettingsRevision;
    const targets = JSON.parse(connectionKey()) as Array<[string, number]>;
    defaultModels.set({});
    if (savedHosts().length < 2) return;
    let alive = true;
    cleanup(() => {
      alive = false;
    });
    for (const [rootId] of targets) {
      const rpc = settingsRpc(rootId);
      void connectionCatalog(rpc)
        .then(async (catalog) => {
          if (!alive) return;
          const model = await resolveDefaultModel(rpc, catalog.defaultTarget);
          if (alive && model) {
            const label = modelLabel(
              model.label,
              model.selection.connectionId,
              modelConnectionLabels(catalog),
            );
            defaultModels.update((prev) => ({ ...prev, [rootId]: label }));
          }
        })
        .catch((cause) => {
          if (alive) console.warn('Default model unavailable', cause);
        });
    }
  });
  const duplicateIds = computed(() => duplicateHostIds(savedHosts()));
  const hostDescription = (host: SavedHostItem) => {
    const info = activeHostInfo(host.rootId);
    const detail = info ? defaultModels()[host.rootId] : undefined;
    return [
      duplicateIds().get(host.rootId),
      hostStatusText(host.rootId),
      ...hostSourceLabels(host).map((label) => tr(label)),
      host.platform,
      detail,
    ]
      .filter(Boolean)
      .join(' · ');
  };

  const appearanceMenuItems = (): MenuButtonItem[] => {
    const current = appearancePreference();
    return [
      { id: 'system', label: tr('System'), checked: current === 'system', singleSelection: true },
      { id: 'light', label: tr('Light'), checked: current === 'light', singleSelection: true },
      { id: 'dark', label: tr('Dark'), checked: current === 'dark', singleSelection: true },
    ];
  };

  const dictationLanguageMenuItems = (): MenuButtonItem[] => {
    const current = dictationLanguagePreference();
    return [
      {
        id: 'auto',
        label: tr('Automatic'),
        checked: current === 'auto',
        singleSelection: true,
      },
      ...DICTATION_LANGUAGE_OPTIONS.map((option) => ({
        id: option.id,
        label: option.label,
        checked: current === option.id,
        singleSelection: true,
      })),
    ];
  };

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Settings')}
      headerLargeTitle
      headerTransparent={platform.os !== 'android'}
      headerBackgroundOnScroll={platform.os !== 'android'}
      headerShadowVisible={false}
      header={<ScreenHeader title={tr('Settings')} large />}
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          style={{ flex: 1 }}
          contentStyle={{
            paddingTop: 12,
            paddingLeft: platform.os === 'android' ? insets().left : undefined,
            paddingRight: platform.os === 'android' ? insets().right : undefined,
            paddingBottom: props.bottomPadding,
          }}
        >
          <If when={props.bakaRoot ? hostById(props.bakaRoot) : undefined}>
            {(host) => (
              <InsetGroup>
                <GroupRow
                  leading={
                    <BakaAvatar portrait={hostBakaAvatar(host().rootId)} size={44} state="idle" />
                  }
                  title={tr('Baka appearance')}
                  subtitle={[
                    host().hostName,
                    duplicateIds().get(host().rootId),
                    hostStatusText(host().rootId),
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                  chevron
                  onPress={() => props.onAppearance(host().rootId)}
                />
              </InsetGroup>
            )}
          </If>
          <InsetGroup header={tr('Computers')}>
            <Each of={savedHosts()} key={(host) => host.rootId}>
              {(host) => (
                <GroupRow
                  multiline
                  leading={
                    <IconBadge
                      name="laptop"
                      background={token('primary')}
                      size={28}
                      iconSize={16}
                    />
                  }
                  title={host().hostName}
                  subtitle={hostDescription(host())}
                  trailing={<StatusDot kind={hostStatusKind(host().rootId)} size={8} />}
                  chevron
                  divider
                  accessibilityLabel={tr('Computer: {name}', { name: host().hostName })}
                  onPress={() => props.onOpenComputer(host().rootId)}
                />
              )}
            </Each>
            <GroupRow
              multiline
              leading={<Icon name="plus" color={token('primary')} size={18} strokeWidth={2.2} />}
              title={tr('Add Computer…')}
              tone="primary"
              onPress={openAddComputerFlow}
            />
          </InsetGroup>

          <InsetGroup header={tr('Cloud & sync')}>
            <GroupRow
              multiline
              leading={
                <IconBadge name="globe" background={token('indigo')} size={28} iconSize={16} />
              }
              title={tr('Maka Server')}
              subtitle={
                joinedServer()
                  ? (directoryStatus() ?? joinedServer()?.origin)
                  : tr('Join Maka Server')
              }
              chevron
              onPress={props.onOpenServer}
            />
          </InsetGroup>

          <If when={languagePreferenceError()}>
            <BannerNotice tone="destructive" title={languagePreferenceError()!} />
          </If>

          <InsetGroup header={platform.os === 'ios' ? tr('This iPhone') : tr('This Device')}>
            <MenuButton
              accessibilityLabel={[tr('Language'), currentLanguageDisplayName()].join(' · ')}
              title={tr('Language')}
              disabled={languagePreferenceBusy()}
              items={buildLanguageMenuItems()}
              onSelect={({ id }) => onSelectLanguageId(id)}
            >
              <GroupRow
                multiline
                leading={
                  <IconBadge name="globe" background={token('primary')} size={28} iconSize={16} />
                }
                title={tr('Language')}
                value={currentLanguageDisplayName()}
                chevron
                divider
              />
            </MenuButton>

            <MenuButton
              accessibilityLabel={[tr('Appearance'), appearanceLabel(appearancePreference())].join(
                ' · ',
              )}
              title={tr('Appearance')}
              items={appearanceMenuItems()}
              onSelect={({ id }) => {
                if (id === 'system' || id === 'light' || id === 'dark') {
                  void saveAppearancePreference(id);
                }
              }}
            >
              <GroupRow
                multiline
                leading={
                  <IconBadge
                    name="appearance"
                    background={token('indigo')}
                    size={28}
                    iconSize={16}
                  />
                }
                title={tr('Appearance')}
                value={appearanceLabel(appearancePreference())}
                chevron
                divider
              />
            </MenuButton>

            <MenuButton
              accessibilityLabel={[
                tr('Dictation Language'),
                dictationLanguageLabel(dictationLanguagePreference()),
              ].join(' · ')}
              title={tr('Dictation Language')}
              items={dictationLanguageMenuItems()}
              onSelect={({ id }) => {
                if (isDictationLanguagePreference(id, SUPPORTED_LOCALES)) {
                  const previous = dictationLanguagePreference();
                  void saveDictationLanguagePreference(id).then(() => {
                    hapticSelection(previous, id);
                  });
                }
              }}
            >
              <GroupRow
                multiline
                leading={
                  <IconBadge name="mic" background={token('warning')} size={28} iconSize={16} />
                }
                title={tr('Dictation Language')}
                value={dictationLanguageLabel(dictationLanguagePreference())}
                chevron
                divider
              />
            </MenuButton>

            <GroupRow
              multiline
              leading={
                <IconBadge name="inbox" background={token('primary')} size={28} iconSize={16} />
              }
              title={tr('Notifications')}
              chevron
              divider
              onPress={props.onOpenNotifications}
            />

            <GroupRow
              multiline
              leading={
                <IconBadge name="haptics" background={token('teal')} size={28} iconSize={16} />
              }
              title={tr('Haptic Feedback')}
              accessible={false}
              trailing={
                <SettingSwitchControl
                  accessibilityLabel={tr('Haptic Feedback')}
                  checked={hapticsEnabled()}
                  onChange={(checked) => void saveHapticsEnabled(checked)}
                />
              }
            />
          </InsetGroup>
          <If when={platform.os === 'ios'}>
            <InsetGroup header={tr('Diagnostics')}>
              <GroupRow
                multiline
                leading={
                  <IconBadge name="network" background={token('teal')} size={28} iconSize={16} />
                }
                title={tr('Connection logs')}
                chevron
                onPress={props.onOpenLog}
              />
            </InsetGroup>
          </If>
        </Scroll>
      </View>
    </NavPage>
  );
}
