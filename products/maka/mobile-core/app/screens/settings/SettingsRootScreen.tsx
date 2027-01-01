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
import { activityPortrait } from '../../state/activityPortrait';
import { pathLabel, type SavedHostItem } from '../../bridge';
import { languagePreferenceBusy, languagePreferenceError, tr } from '../../locale';
import {
  activeHostInfo,
  directoryStatus,
  hostPath,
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
import { HOST_SETTING_DOMAINS, type HostSettingDomain } from './hostSettingDomains';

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

const DOMAIN_ORDER = [
  { domain: 'models', badgeToken: 'primary' },
  { domain: 'general', badgeToken: 'offline' },
  { domain: 'roles', badgeToken: 'indigo' },
  { domain: 'memory', badgeToken: 'purple' },
  { domain: 'channels', badgeToken: 'teal' },
  { domain: 'plugins', badgeToken: 'purple' },
  { domain: 'mcp', badgeToken: 'teal' },
  { domain: 'skills', badgeToken: 'success' },
  { domain: 'web_search', badgeToken: 'primary' },
  { domain: 'network', badgeToken: 'warning' },
] as const;

export function SettingsRootScreen(props: {
  bottomPadding: number;
  modelSettingsRevision: number;
  onOpenLog(): void;
  onOpenNotifications(): void;
  onOpenActivityPortrait(): void;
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
  const hostSubtitle = (rootId: string): string => {
    const info = activeHostInfo(rootId);
    const model = defaultModels()[rootId];
    if (info && model) return tr('Connected') + ' · ' + model;
    if (info && savedHosts().length > 1)
      return tr('Connected') + ' · ' + pathLabel(hostPath(info.rootId), info.transport);
    return hostStatusText(rootId);
  };

  const hostDescription = (host: SavedHostItem) => {
    const id = duplicateIds().get(host.rootId);
    const sources = hostSourceLabels(host).map((label) => tr(label));
    const status = [host.platform, hostSubtitle(host.rootId)].filter(Boolean).join(' · ');
    if (!id && sources.length < 2) return [...sources, status].join(' · ');
    return [id, ...sources].filter(Boolean).join(' · ') + '\n' + status;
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
      title={platform.os === 'ios' ? tr('Me') : tr('Settings')}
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
          <If when={languagePreferenceError()}>
            <BannerNotice tone="destructive" title={languagePreferenceError()!} />
          </If>

          <InsetGroup header={tr('Computers')}>
            <Each of={savedHosts()} key={(host) => host.rootId}>
              {(host) => (
                <GroupRow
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
                  multiline={
                    duplicateIds().has(host().rootId) || (host().mirrored && host().paired)
                  }
                  trailing={<StatusDot kind={hostStatusKind(host().rootId)} size={8} />}
                  chevron
                  divider
                  accessibilityLabel={tr('Computer: {name}', { name: host().hostName })}
                  onPress={() => props.onOpenComputer(host().rootId)}
                />
              )}
            </Each>
            <If when={joinedServer()}>
              {(server) => (
                <GroupRow
                  leading={
                    <IconBadge name="globe" background={token('indigo')} size={28} iconSize={16} />
                  }
                  title={tr('Maka Server')}
                  subtitle={directoryStatus() ?? server().origin}
                  chevron
                  divider
                  onPress={props.onOpenServer}
                />
              )}
            </If>
            <GroupRow
              leading={<Icon name="plus" color={token('primary')} size={18} strokeWidth={2.2} />}
              title={tr('Add Computer…')}
              tone="primary"
              onPress={openAddComputerFlow}
            />
          </InsetGroup>

          <InsetGroup header={platform.os === 'ios' ? tr('This iPhone') : tr('This Device')}>
            <If when={platform.os === 'ios'}>
              <GroupRow
                leading={
                  <IconBadge name="network" background={token('teal')} size={28} iconSize={16} />
                }
                title={tr('Diagnostics')}
                chevron
                divider
                onPress={props.onOpenLog}
              />
            </If>
            <MenuButton
              accessibilityLabel={tr('Language')}
              title={tr('Language')}
              disabled={languagePreferenceBusy()}
              items={buildLanguageMenuItems()}
              onSelect={({ id }) => onSelectLanguageId(id)}
            >
              <GroupRow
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
              accessibilityLabel={tr('Dictation Language')}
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
                leading={
                  <IconBadge name="mic" background={token('warning')} size={28} iconSize={16} />
                }
                title={tr('Dictation Language')}
                value={dictationLanguageLabel(dictationLanguagePreference())}
                chevron
                divider
              />
            </MenuButton>

            <MenuButton
              accessibilityLabel={tr('Appearance')}
              title={tr('Appearance')}
              items={appearanceMenuItems()}
              onSelect={({ id }) => {
                if (id === 'system' || id === 'light' || id === 'dark') {
                  void saveAppearancePreference(id);
                }
              }}
            >
              <GroupRow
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

            <GroupRow
              leading={
                <IconBadge name="inbox" background={token('primary')} size={28} iconSize={16} />
              }
              title={tr('Notifications')}
              chevron
              divider
              onPress={props.onOpenNotifications}
            />
            <If when={platform.os === 'ios'}>
              <GroupRow
                leading={
                  <IconBadge name="baka" background={token('indigo')} size={28} iconSize={16} />
                }
                title={tr('Notification & Island avatar')}
                value={activityPortrait() === null ? tr('Automatic') : undefined}
                chevron
                divider
                onPress={props.onOpenActivityPortrait}
              />
            </If>

            <GroupRow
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
        </Scroll>
      </View>
    </NavPage>
  );
}

export function HostSettingsRows(props: {
  rootId: string;
  onOpen: (domain: HostSettingDomain, rootId: string) => void;
}) {
  const available = computed(() => {
    const endpoints = activeHostInfo(props.rootId)?.endpoints;
    return DOMAIN_ORDER.filter(({ domain }) => {
      if (!endpoints?.includes(HOST_SETTING_DOMAINS[domain].endpoint)) return false;
      if (domain === 'general' || domain === 'memory') return endpoints.includes('agent');
      if (domain === 'channels') return endpoints.includes('management');
      return true;
    });
  });
  return (
    <If when={available().length}>
      <InsetGroup header={tr('Computer Settings')}>
        <Each of={available()} key={(entry) => entry.domain}>
          {(entry, index) => {
            const meta = () => HOST_SETTING_DOMAINS[entry().domain];
            return (
              <GroupRow
                leading={
                  <IconBadge
                    name={meta().icon}
                    background={token(entry().badgeToken)}
                    size={28}
                    iconSize={15}
                  />
                }
                title={meta().title()}
                chevron
                divider={index() < available().length - 1}
                onPress={() => props.onOpen(entry().domain, props.rootId)}
              />
            );
          }}
        </Each>
      </InsetGroup>
    </If>
  );
}
