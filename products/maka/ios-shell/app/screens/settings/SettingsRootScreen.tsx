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

import { cleanup, computed, effect, Scroll, signal, View, token } from 'nsh';
import { MenuButton, NavPage, type MenuButtonItem } from 'nsh/base';
import { pathLabel } from '../../bridge';
import { languagePreferenceBusy, languagePreferenceError, tr } from '../../locale';
import {
  activeHostInfo,
  hostPath,
  hostStatusKind,
  hostStatusText,
  openAddComputerFlow,
  savedHosts,
  isHostConnected,
} from '../../state/hostPool';
import {
  appearancePreference,
  hapticsEnabled,
  saveAppearancePreference,
  saveHapticsEnabled,
  type AppearancePreference,
} from '../../state/preferences';
import {
  connectionCatalog,
  modelConnectionLabels,
  modelLabel,
  resolveDefaultModel,
} from '../../state/settings/models';
import { settingsRpc } from '../../state/settings/rpc';
import { categories } from '../../state/notificationPolicy';
import {
  notificationEnabled,
  notificationsBusy,
  notificationsDenied,
  openNotificationSettings,
  setNotification,
} from '../../state/notifications';
import { SettingSwitch, SettingSwitchControl } from './SettingsForm';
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

const DOMAIN_ORDER = [
  { domain: 'general', badgeToken: 'offline' },
  { domain: 'models', badgeToken: 'primary' },
  { domain: 'roles', badgeToken: 'indigo' },
  { domain: 'channels', badgeToken: 'teal' },
  { domain: 'plugins', badgeToken: 'purple' },
  { domain: 'mcp', badgeToken: 'teal' },
  { domain: 'skills', badgeToken: 'success' },
  { domain: 'web_search', badgeToken: 'primary' },
  { domain: 'network', badgeToken: 'warning' },
] as const;

const notificationLabels = {
  approvals: 'Approvals',
  questions: 'Questions',
  completed: 'Turn completed',
  failed: 'Turn failed',
} as const;

export function SettingsRootScreen(props: {
  bottomPadding: number;
  modelSettingsRevision: number;
  onOpenServer(): void;
  onOpenComputer: (rootId: string) => void;
  onOpenDevice: (rootId: string) => void;
  onOpenHostSetting: (domain: HostSettingDomain, rootId: string) => void;
}) {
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
    if (savedHosts().length < 2) return;
    let alive = true;
    cleanup(() => {
      alive = false;
    });
    defaultModels.set({});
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
  const hostSubtitle = (rootId: string): string => {
    const info = activeHostInfo(rootId);
    const model = defaultModels()[rootId];
    if (info && model) return tr('Connected') + ' · ' + model;
    if (info && savedHosts().length > 1)
      return tr('Connected') + ' · ' + pathLabel(hostPath(info.rootId), info.transport);
    return hostStatusText(rootId);
  };

  const appearanceMenuItems = (): MenuButtonItem[] => {
    const current = appearancePreference();
    return [
      { id: 'system', label: tr('System'), checked: current === 'system', singleSelection: true },
      { id: 'light', label: tr('Light'), checked: current === 'light', singleSelection: true },
      { id: 'dark', label: tr('Dark'), checked: current === 'dark', singleSelection: true },
    ];
  };

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Settings')}
      headerLargeTitle
      headerTransparent
      headerBackgroundOnScroll
      headerShadowVisible={false}
      header={<ScreenHeader title={tr('Settings')} large />}
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          style={{ flex: 1 }}
          contentStyle={{
            paddingTop: 12,
            paddingBottom: props.bottomPadding,
          }}
        >
          <If when={languagePreferenceError()}>
            <BannerNotice tone="destructive" title={languagePreferenceError()!} />
          </If>

          {/* Section 1: Paired Computers */}
          <InsetGroup>
            <GroupRow title={tr('Maka Server')} chevron onPress={props.onOpenServer} />
          </InsetGroup>
          <InsetGroup header={savedHosts().length > 1 ? tr('Paired Computers') : undefined}>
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
                  subtitle={[host().platform, hostSubtitle(host().rootId)]
                    .filter(Boolean)
                    .join(' · ')}
                  trailing={<StatusDot kind={hostStatusKind(host().rootId)} size={8} />}
                  chevron
                  divider={savedHosts().length > 1}
                  accessibilityLabel={tr('Computer: {name}', { name: host().hostName })}
                  onPress={() =>
                    savedHosts().length === 1
                      ? props.onOpenDevice(host().rootId)
                      : props.onOpenComputer(host().rootId)
                  }
                />
              )}
            </Each>
            <If when={savedHosts().length > 1}>
              <GroupRow
                leading={<Icon name="plus" color={token('primary')} size={18} strokeWidth={2.2} />}
                title={tr('Add Computer…')}
                tone="primary"
                onPress={openAddComputerFlow}
              />
            </If>
          </InsetGroup>

          <If when={savedHosts().length === 1}>
            <HostSettingsRows rootId={savedHosts()[0].rootId} onOpen={props.onOpenHostSetting} />
          </If>

          {/* Section 2: This iPhone (Local Preferences) */}
          <InsetGroup header={tr('This iPhone')}>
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
          <InsetGroup
            header={tr('Notifications')}
            footer={tr(
              'You may not receive notifications when Maka is in the background or disconnected.',
            )}
          >
            <Each of={categories} key={(category) => category}>
              {(category) => (
                <SettingSwitch
                  title={tr(notificationLabels[category()])}
                  checked={notificationEnabled(category())}
                  disabled={notificationsBusy() || notificationsDenied()}
                  divider={category() !== 'failed' || notificationsDenied()}
                  change={(checked) => void setNotification(category(), checked)}
                />
              )}
            </Each>
            <If when={notificationsDenied()}>
              <GroupRow
                title={tr('Open Settings')}
                chevron
                onPress={() => void openNotificationSettings()}
              />
            </If>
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
  return (
    <InsetGroup
      header={tr('Computer Settings')}
      footer={
        !isHostConnected(props.rootId)
          ? tr('Reconnect this computer to read and edit its settings.')
          : undefined
      }
    >
      <Each of={DOMAIN_ORDER} key={(entry) => entry.domain}>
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
              disabled={!isHostConnected(props.rootId)}
              divider={index() < DOMAIN_ORDER.length - 1}
              onPress={() => props.onOpen(entry().domain, props.rootId)}
            />
          );
        }}
      </Each>
    </InsetGroup>
  );
}
