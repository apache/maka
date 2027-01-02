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

import { batch, cleanup, effect, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  SettingsSearchItem,
  UiContext,
  UiContributionRef,
  UiHost,
  UiRuntime,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  SettingsPageInput,
  SettingsRoute,
  SettingsViewInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { MakaUiProvider, registerHostUiRuntime } from '@maka-agent/ui';
import { ChannelsSettings, channelsSettingsSearch } from '../../app/ChannelsSettings';
import { workbenchUiRuntime } from '../../app/uiRuntime';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { ModelSettings } from '../../app/ModelSettings';
import { SettingsAnchor } from '../../app/SettingsAnchor';
import { createSettingsDiscard } from '../../app/settingsDiscard';
import {
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsInput,
  SettingsRow,
  SettingsSection,
} from '../../app/SettingsPage';
import type { SettingsOperations } from '../../app/settingsOperations';

installWorkbenchLocaleCatalog();

const settingsInstance = ['settings-ui'];

function makePage(params: {
  key: string;
  instance: string[];
  id: string;
  packageId: string;
  title: string;
  translations?: Record<string, string>;
  section?: 'channels';
  icon?: string;
}): UiContributionRef {
  return {
    key: params.key,
    id: params.id,
    instance: {
      instance: params.instance,
      path: params.instance,
      package: { id: params.packageId, revision: 'sha256-test' },
      presentation: {
        displayName: params.title,
        description: '',
        ...(params.icon ? { icon: params.icon } : {}),
      },
      configuration: {},
      module: 'ui/index.js',
      definitionBasis: 'def',
      bindingBasis: 'bind',
      imports: {},
      contributions: {},
    },
    declaration: {
      kind: 'settings',
      title: { fallback: params.title, translations: params.translations ?? {} },
      ...(params.section ? { section: params.section } : {}),
    },
  };
}

const generalPage = makePage({
  key: 'settings:general',
  instance: settingsInstance,
  id: 'general',
  packageId: 'maka.agent.settings',
  title: 'General',
});
const channelsPage = makePage({
  key: 'settings:channels',
  instance: settingsInstance,
  id: 'channels',
  packageId: 'maka.agent.settings',
  title: 'Channels',
  translations: { 'zh-CN': '通道' },
});
const pluginsPage = makePage({
  key: 'settings:plugins',
  instance: settingsInstance,
  id: 'plugins',
  packageId: 'maka.agent.settings',
  title: 'Plugins',
});
const alphaChannel = makePage({
  key: 'channel-alpha:settings',
  instance: ['channel-alpha-ui'],
  id: 'settings',
  packageId: 'example.channel.alpha',
  title: 'Alpha Channel',
  translations: { 'zh-CN': '阿尔法通道' },
  section: 'channels',
  icon: 'conversation',
});
const betaChannel = makePage({
  key: 'channel-beta:settings',
  instance: ['channel-beta-ui'],
  id: 'settings',
  packageId: 'example.channel.beta',
  title: 'Beta Channel',
  translations: { 'zh-CN': '贝塔通道' },
  section: 'channels',
  icon: 'link',
});
const thirdPartyChannelsPage = makePage({
  key: 'third-party:channels',
  instance: ['third-party-ui'],
  id: 'channels',
  packageId: 'example.third-party',
  title: 'Third-party channels',
});

type FixtureSnapshot = {
  route: SettingsRoute | null;
  channels: { selectedKey: string | null };
};

function ChannelFixture() {
  const enabledChannels = signal<UiContributionRef[]>([alphaChannel, betaChannel]);
  const includeThirdPartyChannels = signal(false);
  const runtimeReady = signal(true);
  const reloadGeneration = signal(0);
  const route = signal<SettingsRoute | null>({ instance: settingsInstance, id: 'general' });
  const selectedChannelKey = signal<string | null>(null);
  const alphaNote = signal('');
  const alphaNested = signal(false);
  const alphaDiscard = createSettingsDiscard(
    () => alphaNote().length > 0,
    () => alphaNote.set(''),
  );
  const alphaUnmounts = signal(0);
  const alphaAccountsRevealed = signal(0);
  const alphaSuppressedRevealed = signal(0);
  const betaAnchorRevealed = signal(0);
  const betaAttachLate = signal(false);
  const betaLateRevealCalls = signal(0);

  const settings = () => [
    generalPage,
    ...(includeThirdPartyChannels() ? [thirdPartyChannelsPage] : []),
    channelsPage,
    pluginsPage,
    ...(runtimeReady() ? enabledChannels() : []),
  ];
  const searchMap = new Map<string, readonly SettingsSearchItem[]>([
    [
      alphaChannel.key,
      [
        { id: 'alpha-accounts', title: 'Alpha accounts', keywords: ['alpha', 'accounts'] },
        { id: 'alpha-alias', title: 'Alpha alias', keywords: ['alpha', 'alias'] },
        { id: 'alpha-suppressed', title: 'Alpha suppressed', keywords: ['alpha', 'suppressed'] },
      ],
    ],
    [
      betaChannel.key,
      [{ id: 'beta-pairings', title: 'Beta pairings', keywords: ['beta', 'pairing', '审批'] }],
    ],
  ]);

  const operations = {
    busy: () => false,
    navigationBusy: () => false,
    pending: () => [],
    error: signal(''),
    notice: signal(''),
  } as unknown as SettingsOperations;

  const runtime = {
    ready: () => runtimeReady(),
    contributions: settings,
    settings,
    settingsSearch(page: UiContributionRef) {
      if (page.key === channelsPage.key) return channelsSettingsSearch(runtime);
      return searchMap.get(page.key) ?? [];
    },
    render(contribution: UiContributionRef, props: UiViewProps<JSX.Element>) {
      if (contribution.key === generalPage.key) {
        return (
          <SettingsBody>
            <SettingsSection>
              <SettingsRow
                label="General body"
                trailing={
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                    <SettingsButton
                      label="Disable all channels"
                      onPress={() => enabledChannels.set([])}
                    />
                    <SettingsButton
                      label="Single alpha only"
                      onPress={() => enabledChannels.set([alphaChannel])}
                    />
                    <SettingsButton
                      label="Restore legacy beta route"
                      onPress={() =>
                        route.set({ instance: betaChannel.instance.instance, id: betaChannel.id })
                      }
                    />
                  </View>
                }
              />
              <SettingsRow
                label="Collision test"
                trailing={
                  <SettingsButton
                    label="Enable third-party channels collision"
                    onPress={() => includeThirdPartyChannels.set(true)}
                  />
                }
              />
            </SettingsSection>
          </SettingsBody>
        );
      }
      if (contribution.key === thirdPartyChannelsPage.key) {
        return (
          <SettingsBody>
            <SettingsSection>
              <SettingsRow label="Third-party channels body" />
            </SettingsSection>
          </SettingsBody>
        );
      }
      if (contribution.key === pluginsPage.key) {
        return (
          <SettingsBody>
            <SettingsSection>
              <SettingsRow label="Plugins catalog body" />
            </SettingsSection>
          </SettingsBody>
        );
      }
      if (contribution.key === channelsPage.key) {
        return (
          <ChannelsSettings
            runtime={runtime}
            input={props.input as SettingsPageInput<JSX.Element> | undefined}
            selectedKey={selectedChannelKey}
            openPlugins={() => route.set({ instance: settingsInstance, id: 'plugins' })}
          />
        );
      }
      if (contribution.key === alphaChannel.key) {
        cleanup(() => {
          alphaDiscard.clear();
          alphaUnmounts.set(alphaUnmounts() + 1);
        });
        const input = props.input as SettingsPageInput<JSX.Element> | undefined;
        if (input?.settings) {
          cleanup(
            input.settings.attach({
              title: () => (alphaNested() ? 'Alpha detail' : 'Alpha Channel'),
              titleIcon: () => <Text>α-icon</Text>,
              nested: () => alphaNested(),
              navigation: () => (alphaNested() ? 'alpha/detail' : 'alpha'),
              back: () => {
                if (alphaNested()) {
                  alphaNested.set(false);
                  return false;
                }
                return true;
              },
              returnToRoot: () => alphaNested.set(false),
              revealTarget(id) {
                if (id === 'alpha-alias') return 'alpha-accounts';
                if (id === 'alpha-suppressed') return null;
                return id;
              },
              leave(next) {
                alphaDiscard.leave(next);
              },
            }),
          );
        }
        return (
          <>
            <SettingsBody>
              <If
                when={alphaNested()}
                else={
                  <SettingsSection>
                    <SettingsRow
                      label="Alpha panel active"
                      trailing={
                        <SettingsButton
                          label="Open alpha detail"
                          onPress={() => alphaNested.set(true)}
                        />
                      }
                    />
                    <SettingsInput
                      label="Alpha note"
                      placeholder="Write alpha draft"
                      value={alphaNote()}
                      change={(value) => alphaNote.set(value)}
                    />
                    <SettingsAnchor
                      id="alpha-accounts"
                      onReveal={() => alphaAccountsRevealed.set(alphaAccountsRevealed() + 1)}
                    >
                      <SettingsRow label="Alpha accounts section" />
                    </SettingsAnchor>
                    <SettingsAnchor
                      id="alpha-suppressed"
                      onReveal={() => alphaSuppressedRevealed.set(alphaSuppressedRevealed() + 1)}
                    >
                      <SettingsRow label="Alpha suppressed section" />
                    </SettingsAnchor>
                  </SettingsSection>
                }
              >
                <SettingsSection>
                  <SettingsRow
                    label="Alpha nested detail body"
                    trailing={
                      <SettingsButton
                        label="Leave alpha detail"
                        onPress={() => alphaNested.set(false)}
                      />
                    }
                  />
                </SettingsSection>
              </If>
            </SettingsBody>
            <If when={alphaDiscard.asking()}>
              <SettingsDiscard
                name="Alpha note"
                onKeep={alphaDiscard.keep}
                onDiscard={alphaDiscard.discard}
              />
            </If>
          </>
        );
      }
      if (contribution.key === betaChannel.key) {
        const input = props.input as SettingsPageInput<JSX.Element> | undefined;
        effect(() => {
          if (!betaAttachLate() || !input?.settings) return;
          cleanup(
            input.settings.attach({
              title: () => 'Beta Channel',
              nested: () => false,
              navigation: () => 'beta',
              back: () => true,
              revealTarget(id) {
                betaLateRevealCalls.set(betaLateRevealCalls() + 1);
                return id;
              },
            }),
          );
        });
        return (
          <SettingsBody>
            <SettingsSection>
              <SettingsRow
                label="Beta panel active"
                trailing={
                  <SettingsButton
                    label="Disable beta channel"
                    onPress={() => enabledChannels.set([alphaChannel])}
                  />
                }
              />
              <SettingsRow
                label="Beta test controls"
                trailing={
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                    <SettingsButton
                      label="Attach beta late"
                      onPress={() => betaAttachLate.set(true)}
                    />
                    <SettingsButton
                      label="Simulate hot reload"
                      onPress={() => {
                        const snapshot: FixtureSnapshot = {
                          route: route(),
                          channels: { selectedKey: selectedChannelKey() },
                        };
                        batch(() => {
                          runtimeReady.set(false);
                          route.set(snapshot.route);
                          selectedChannelKey.set(snapshot.channels.selectedKey);
                          reloadGeneration.set(reloadGeneration() + 1);
                        });
                      }}
                    />
                  </View>
                }
              />
              <SettingsAnchor
                id="beta-pairings"
                onReveal={() => betaAnchorRevealed.set(betaAnchorRevealed() + 1)}
              >
                <SettingsRow label="Beta pairings section" />
              </SettingsAnchor>
            </SettingsSection>
          </SettingsBody>
        );
      }
      return <View />;
    },
  } as unknown as UiRuntime<JSX.Element>;

  const context = {
    instance: settingsInstance,
    runtime,
  } as unknown as UiContext<UiHost, JSX.Element>;

  const viewInput: SettingsViewInput = {
    opened: () => true,
    close: () => {},
  };

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Each of={[reloadGeneration()]} key={(gen) => gen}>
        {() => (
          <ModelSettings
            canManageHost={async () => false}
            context={context}
            input={viewInput}
            route={route}
            defaultRoute={{ instance: settingsInstance, id: 'general' }}
            operations={operations}
          />
        )}
      </Each>
      <If when={!runtimeReady()}>
        <SettingsButton label="Complete reload" onPress={() => runtimeReady.set(true)} />
      </If>
      <Text>{`state:unmounts=${alphaUnmounts()};revealed=${betaAnchorRevealed()}`}</Text>
      <Text>{`reveal:alpha=${alphaAccountsRevealed()};suppressed=${alphaSuppressedRevealed()};late=${betaLateRevealCalls()};gen=${reloadGeneration()}`}</Text>
    </View>
  );
}

mount(() => {
  cleanup(registerHostUiRuntime(workbenchUiRuntime));
  return (
    <MakaUiProvider runtime={workbenchUiRuntime}>
      <ChannelFixture />
    </MakaUiProvider>
  );
});
