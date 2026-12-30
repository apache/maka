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

import { cleanup, computed, effect, signal, untracked, View, type JSX, type Signal } from 'nsh';
import type {
  SettingsSearchItem,
  UiRuntime,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import type {
  SettingsPageInput,
  SettingsPageNavigation,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import {
  buildChannelSearchItems,
  channelSettingsPages,
  decodeChannelSearchTarget,
  resolveSelectedChannel,
} from './channelSettingsCore';
import { SettingsSkeleton } from './Loading';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import { contributionTitle } from './plugins/context';
import { SettingsReadingPlaceProvider, useSettingsAnchorHighlight } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsTabs,
} from './SettingsPage';

type InnerRegistration = { key: string; value: SettingsPageNavigation<JSX.Element> };

export function channelsSettingsSearch(
  runtime: Pick<UiRuntime<JSX.Element>, 'settings' | 'settingsSearch'>,
): SettingsSearchItem[] {
  return buildChannelSearchItems(
    channelSettingsPages(runtime.settings()),
    contributionTitle,
    (channel) => runtime.settingsSearch?.(channel) ?? [],
  );
}

export function ChannelsSettings(props: {
  runtime: UiRuntime<JSX.Element>;
  input: SettingsPageInput<JSX.Element> | undefined;
  selectedKey?: Signal<string | null> | undefined;
  openPlugins?: (() => void) | undefined;
  busy?: (() => boolean) | undefined;
}): JSX.Element {
  const highlightAnchor = useSettingsAnchorHighlight();
  const channels = computed(() => channelSettingsPages(props.runtime.settings()));
  const selectedKey = props.selectedKey ?? signal<string | null>(null);
  const selected = computed(() => resolveSelectedChannel(channels(), selectedKey()));
  const innerNav = signal<InnerRegistration | null>(null);
  const mountedChannelKey = signal<string | null>(null);
  const pendingInnerReveal = signal<{ key: string; anchorId: string } | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  effect(() => {
    if (!props.runtime.ready()) return;
    const list = channels();
    untracked(() => {
      const current = selectedKey();
      if (current !== null && !list.some((item) => item.key === current)) {
        selectedKey.set(null);
      }
      const pending = pendingInnerReveal();
      if (pending !== null && !list.some((item) => item.key === pending.key)) {
        pendingInnerReveal.set(null);
      }
    });
  });

  const inner = () => {
    const reg = innerNav();
    return reg && reg.key === selected()?.key ? reg.value : null;
  };
  const busy = () => Boolean(props.busy?.()) || (inner()?.busy?.() ?? false);

  effect(() => {
    const pending = pendingInnerReveal();
    if (!pending) return;
    const activeSelected = selected();
    const activeMounted = mountedChannelKey();
    const activeInner = inner();
    untracked(() => {
      if (!activeSelected || activeSelected.key !== pending.key) {
        pendingInnerReveal.set(null);
        return;
      }
      if (activeInner !== null) {
        pendingInnerReveal.set(null);
        const resolved = activeInner.revealTarget
          ? activeInner.revealTarget(pending.anchorId)
          : pending.anchorId;
        highlightAnchor(resolved);
        return;
      }
      if (activeMounted === pending.key) {
        pendingInnerReveal.set(null);
        highlightAnchor(pending.anchorId);
      }
    });
  });

  const leaveInner = (next: () => void) => {
    const current = inner();
    if (current?.leave) current.leave(next);
    else next();
  };

  const attachInner =
    (key: string) =>
    (value: SettingsPageNavigation<JSX.Element>): (() => void) => {
      const registration: InnerRegistration = { key, value };
      innerNav.set(registration);
      return () => {
        if (innerNav() === registration) innerNav.set(null);
      };
    };

  const selectChannel = (targetKey: string) => {
    // Only block opening a new transition behind an existing modal; leaveInner() may
    // confirm via a modal whose cleanup runs after next() returns.
    if (hasOpenModalSurface()) return;
    const fromKey = selected()?.key ?? null;
    const valid = () =>
      alive && !busy() && (selected()?.key ?? null) === fromKey && fromKey !== targetKey;
    if (!valid()) return;
    leaveInner(() => {
      const target = channels().find((item) => item.key === targetKey);
      if (!valid() || !target) return;
      pendingInnerReveal.set(null);
      highlightAnchor(null);
      selectedKey.set(target.key);
    });
  };

  const parent = props.input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => {
          if (inner()?.nested()) return inner()?.title() ?? tr('Channels');
          if (channels().length === 1 && selected()) {
            return inner()?.title() ?? contributionTitle(selected()!);
          }
          return tr('Channels');
        },
        titleIcon: () =>
          inner()?.nested() || (channels().length === 1 && selected())
            ? inner()?.titleIcon?.()
            : undefined,
        nested: () => inner()?.nested() ?? false,
        navigation: () =>
          selected() ? `${selected()!.key}/${inner()?.navigation() ?? ''}` : 'empty',
        backLabel: () => inner()?.backLabel?.() ?? tr('Back'),
        back: () => inner()?.back() ?? true,
        leave: (next) => leaveInner(next),
        returnToRoot: () => inner()?.returnToRoot?.(),
        revealTarget(targetId) {
          const decoded = decodeChannelSearchTarget(targetId);
          if (!decoded) return targetId;
          const target = channels().find((item) => item.key === decoded.channelKey);
          if (!target) return null;
          const alreadySelected = selected()?.key === target.key;
          selectedKey.set(target.key);
          if (decoded.anchorId === null) {
            pendingInnerReveal.set(null);
            return null;
          }
          const activeInner = alreadySelected ? inner() : null;
          if (activeInner !== null) {
            pendingInnerReveal.set(null);
            return activeInner.revealTarget
              ? activeInner.revealTarget(decoded.anchorId)
              : decoded.anchorId;
          }
          if (alreadySelected && mountedChannelKey() === target.key) {
            pendingInnerReveal.set(null);
            return decoded.anchorId;
          }
          pendingInnerReveal.set({ key: target.key, anchorId: decoded.anchorId });
          return null;
        },
        recording: () => inner()?.recording?.() ?? false,
        busy: () => inner()?.busy?.() ?? false,
        ownsError: () => inner()?.ownsError?.() ?? false,
        action: () => inner()?.action?.() ?? null,
      }),
    );
  }

  const canOpenPlugins = () =>
    Boolean(props.openPlugins) && props.runtime.settings().some((item) => item.id === 'plugins');

  const channelTabs = computed(() =>
    channels().map((item) => {
      const title = contributionTitle(item);
      return {
        key: item.key,
        label: title,
        accessibilityLabel: tr('Channel {channel}', { channel: title }),
      };
    }),
  );

  return (
    <If
      when={props.runtime.ready()}
      else={
        <SettingsBody>
          <SettingsSkeleton padded={false} sections={1} rows={2} label={tr('Loading channels…')} />
        </SettingsBody>
      }
    >
      <If
        when={channels().length > 0}
        else={
          <SettingsBody>
            <SettingsSection>
              <SettingsRow
                label={tr('No channels enabled')}
                description={tr(
                  'Enable or install a channel plugin in Plugins to connect messaging apps.',
                )}
                trailing={
                  <If when={canOpenPlugins()}>
                    <SettingsButton
                      label={tr('Open Plugins')}
                      disabled={busy()}
                      onPress={() => {
                        if (!canOpenPlugins() || busy()) return;
                        props.openPlugins?.();
                      }}
                    />
                  </If>
                }
              />
            </SettingsSection>
          </SettingsBody>
        }
      >
        <View style={{ flex: 1, minHeight: 0 }}>
          <If when={channels().length > 1 && !(inner()?.nested() ?? false)}>
            <SettingsTabs
              items={channelTabs()}
              value={selected()?.key ?? null}
              disabled={busy()}
              accessibilityLabel={tr('Channels')}
              onChange={selectChannel}
            />
          </If>
          <View style={{ flex: 1, minHeight: 0 }}>
            <Each of={selected() ? [selected()!] : []} key={(item) => item.key}>
              {(item) => {
                const key = item().key;
                // The channels share one page's place, which belongs to none of them.
                const view = (
                  <SettingsReadingPlaceProvider value={() => null}>
                    {props.runtime.render(item(), {
                      sessionId: null,
                      input: {
                        settings: {
                          attach: attachInner(key),
                        },
                      } satisfies SettingsPageInput<JSX.Element>,
                    })}
                  </SettingsReadingPlaceProvider>
                );
                cleanup(() => {
                  if (mountedChannelKey() === key) mountedChannelKey.set(null);
                });
                effect(() => {
                  mountedChannelKey.set(key);
                });
                return view;
              }}
            </Each>
          </View>
        </View>
      </If>
    </If>
  );
}
