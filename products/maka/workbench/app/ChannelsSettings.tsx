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
  cleanup,
  computed,
  effect,
  keymap,
  platform,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type Signal,
  type ViewRef,
} from 'nsh';
import type {
  SettingsSearchItem,
  UiContributionRef,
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
  nextChannelKey,
  resolveSelectedChannel,
} from './channelSettingsCore';
import { Icon, isIconName } from './Icon';
import { SettingsSkeleton } from './Loading';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import { contributionTitle } from './plugins/context';
import { useSettingsAnchorHighlight } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsRow,
  SettingsSection,
  settingsColumnStyle,
  settingsInset,
} from './SettingsPage';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  controlStyle,
  fontWeights,
  ink,
  interactiveTransition,
  quietFocusStyle,
  radius,
  raisedControlStyle,
} from './ui';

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
  const terminal = platform.idiom === 'terminal';
  const highlightAnchor = useSettingsAnchorHighlight();
  const channels = computed(() => channelSettingsPages(props.runtime.settings()));
  const selectedKey = props.selectedKey ?? signal<string | null>(null);
  const selected = computed(() => resolveSelectedChannel(channels(), selectedKey()));
  const innerNav = signal<InnerRegistration | null>(null);
  const mountedChannelKey = signal<string | null>(null);
  const pendingInnerReveal = signal<{ key: string; anchorId: string } | null>(null);
  const tabBarFocused = signal(false);
  const tabNodes = new Map<string, ViewRef>();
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
      tabNodes.get(target.key)?.focus();
    });
  };

  effect(() => {
    if (
      !tabBarFocused() ||
      (inner()?.nested() ?? false) ||
      busy() ||
      hasOpenModalSurface() ||
      channels().length <= 1
    )
      return;
    const opts = { when: 'notEditing' } as const;
    for (const [stroke, key] of [
      ['left', 'ArrowLeft'],
      ['right', 'ArrowRight'],
      ['up', 'ArrowUp'],
      ['down', 'ArrowDown'],
      ['home', 'Home'],
      ['end', 'End'],
    ] as const) {
      cleanup(
        keymap.bind(
          stroke,
          () => {
            const next = nextChannelKey(channels(), selected()?.key ?? null, key);
            if (next !== null) selectChannel(next);
          },
          opts,
        ),
      );
    }
  });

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

  const channelIcon = (item: UiContributionRef): Parameters<typeof Icon>[0]['name'] => {
    const raw = item.instance.presentation?.icon;
    return raw && isIconName(raw) ? raw : 'conversation';
  };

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
            <View
              style={{
                ...settingsColumnStyle(),
                paddingBottom: terminal ? 16 : 4,
              }}
            >
              <View style={{ paddingHorizontal: settingsInset, alignItems: 'flex-start' }}>
                <View
                  role="tablist"
                  ref={() => {
                    // NSH does not dispatch onFocusOut when a focused subtree unmounts.
                    cleanup(() => tabBarFocused.set(false));
                  }}
                  onFocusIn={() => tabBarFocused.set(true)}
                  onFocusOut={() => tabBarFocused.set(false)}
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    gap: terminal ? 4 : 2,
                    maxWidth: '100%',
                    ...(terminal
                      ? {}
                      : { padding: 2, borderRadius: radius(10), backgroundColor: ink(0.055) }),
                  }}
                >
                  <Each of={channels()} key={(item) => item.key}>
                    {(item) => {
                      const active = () => selected()?.key === item().key;
                      return (
                        <Button
                          role="tab"
                          ref={(node) => {
                            const key = item().key;
                            tabNodes.set(key, node);
                            cleanup(() => {
                              if (tabNodes.get(key) === node) tabNodes.delete(key);
                            });
                          }}
                          surface={active() && !terminal ? 'bare' : 'quiet'}
                          accessibilityLabel={tr('Channel {channel}', {
                            channel: contributionTitle(item()),
                          })}
                          disabled={busy()}
                          selected={active()}
                          onPress={() => selectChannel(item().key)}
                          style={{
                            ...controlStyle(),
                            ...interactiveTransition(),
                            minHeight: terminal ? controlStyle().minHeight : 28,
                            paddingVertical: terminal ? controlStyle().paddingVertical : 4,
                            paddingHorizontal: active() ? 12 : 8,
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'center',
                            gap: 6,
                            maxWidth: '100%',
                            minWidth: 0,
                            flexShrink: 1,
                            backgroundColor: active() ? C.cardRaised : undefined,
                            ...(active() && !terminal ? raisedControlStyle() : {}),
                          }}
                          focusVisibleStyle={
                            terminal && active()
                              ? { backgroundColor: C.pressed }
                              : quietFocusStyle()
                          }
                          disabledStyle={controlDisabledStyle}
                        >
                          <Icon
                            name={channelIcon(item())}
                            size={14}
                            color={active() ? C.text : C.secondary}
                          />
                          <Text
                            style={[
                              {
                                ...captionTextStyle,
                                lineHeight: terminal ? 16 : 20,
                                fontWeight: active() ? fontWeights.medium : undefined,
                                color: active() ? C.text : C.secondary,
                                minWidth: 0,
                                flexShrink: 1,
                              },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {contributionTitle(item())}
                          </Text>
                        </Button>
                      );
                    }}
                  </Each>
                </View>
              </View>
            </View>
          </If>
          <View style={{ flex: 1, minHeight: 0 }}>
            <Each of={selected() ? [selected()!] : []} key={(item) => item.key}>
              {(item) => {
                const key = item().key;
                const view = props.runtime.render(item(), {
                  sessionId: null,
                  input: {
                    settings: {
                      attach: attachInner(key),
                    },
                  } satisfies SettingsPageInput<JSX.Element>,
                });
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
