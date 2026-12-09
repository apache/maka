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

import { batch, cleanup, mount, signal, Text, View, type JSX } from 'nsh';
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
import { ChannelsSettings, channelsSettingsSearch } from '../../app/ChannelsSettings';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { ModelSettings } from '../../app/ModelSettings';
import { SettingsAnchor } from '../../app/SettingsAnchor';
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

function ChannelFixture() {
  const enabledChannels = signal<UiContributionRef[]>([alphaChannel, betaChannel]);
  const route = signal<SettingsRoute | null>({ instance: settingsInstance, id: 'general' });
  const alphaNote = signal('');
  const alphaNested = signal(false);
  const alphaPendingLeave = signal<{ run(): void } | null>(null);
  const alphaUnmounts = signal(0);
  const betaAnchorRevealed = signal(0);

  const settings = () => [generalPage, channelsPage, pluginsPage, ...enabledChannels()];
  const searchMap = new Map<string, readonly SettingsSearchItem[]>([
    [
      alphaChannel.key,
      [{ id: 'alpha-accounts', title: 'Alpha accounts', keywords: ['alpha', 'accounts'] }],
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
    ready: () => true,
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
            openPlugins={() => route.set({ instance: settingsInstance, id: 'plugins' })}
          />
        );
      }
      if (contribution.key === alphaChannel.key) {
        cleanup(() => {
          alphaPendingLeave.set(null);
          alphaUnmounts.set(alphaUnmounts() + 1);
        });
        const input = props.input as SettingsPageInput<JSX.Element> | undefined;
        if (input?.settings) {
          cleanup(
            input.settings.attach({
              title: () => (alphaNested() ? 'Alpha detail' : 'Alpha Channel'),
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
              leave(next) {
                if (alphaNote().length > 0) {
                  alphaPendingLeave.set({ run: next });
                  return;
                }
                next();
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
            <If when={alphaPendingLeave() !== null}>
              <SettingsDiscard
                name="Alpha note"
                onKeep={() => alphaPendingLeave.set(null)}
                onDiscard={() => {
                  const pending = alphaPendingLeave();
                  batch(() => {
                    alphaPendingLeave.set(null);
                    alphaNote.set('');
                    pending?.run();
                  });
                }}
              />
            </If>
          </>
        );
      }
      if (contribution.key === betaChannel.key) {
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
      <ModelSettings
        context={context}
        input={viewInput}
        route={route}
        defaultRoute={{ instance: settingsInstance, id: 'general' }}
        operations={operations}
      />
      <Text>{`state:unmounts=${alphaUnmounts()};revealed=${betaAnchorRevealed()}`}</Text>
    </View>
  );
}

mount(() => <ChannelFixture />);
