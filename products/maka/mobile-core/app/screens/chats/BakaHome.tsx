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
  createAnimatedValue,
  reduceMotion,
  computed,
  effect,
  fontScale,
  platform,
  windowSize,
  Text,
  View,
  signal,
  token,
  untracked,
} from 'nsh';
import { hasLiquidGlass } from 'nsh/mobile';
import { NavPage, MenuButton } from 'nsh/base';
import { connecting, disconnected, connectionFeedback, type Feedback } from './bakaFeedback';
import { BakaAvatar } from './BakaAvatar';
import type { BakaAvatarState } from '../../../../workbench/app/bakaAvatarState';
import { hasAgentEndpoint } from '../../bridge';
import { formatCount, tr } from '../../locale';
import {
  activeHostInfo,
  connectSavedHost,
  directoryFeedback,
  hostById,
  hostConnectionProgress,
  hostConnectionState,
  hostStatusText,
  openAddComputerFlow,
  savedHosts,
  showToast,
} from '../../state/hostPool';
import {
  connectedBakas,
  hostBakaAvatar,
  markHostBakaRead,
  openHostBaka,
  type ScopedSession,
} from '../../state/sessions';
import { pendingForHost, pendingSummary } from '../../state/inbox';
import { pendingBadge, pendingStatus } from '../inbox/pendingLabel';
import { motion, spacing, type } from '../../theme/tokens';
import { ActionButton, Icon, StatusDot, glassSurfaceStyle, useLiquidGlass } from '../../ui';
import { bakaReadTarget } from './chatListSelection';

export function chatsButton(onPress: () => void) {
  return { key: 'chats', symbol: 'bubble.left.and.bubble.right', label: tr('Chats'), onPress };
}

export function pendingButton(onPress: () => void) {
  const count = pendingSummary().count;
  const badge = pendingBadge();
  const status = pendingStatus();
  return {
    key: 'pending',
    symbol: count ? 'tray.full.fill' : status ? 'tray.and.arrow.down' : 'tray',
    badge,
    label: status
      ? tr('Pending') + ' · ' + status
      : count
        ? tr('Pending') + ' (' + formatCount(count) + ')'
        : tr('Pending'),
    onPress,
  };
}

export function bakaRoot(id?: string) {
  if (id && hostById(id)) return id;
  const hosts = savedHosts();
  return (hosts.find((h) => hasAgentEndpoint(activeHostInfo(h.rootId))) ?? hosts[0])?.rootId;
}

export function createBakaFeedback(root: () => string | undefined) {
  const feedback = signal<Feedback>('online');
  const update = connectionFeedback(feedback.set, motion);
  effect(() => {
    const id = root();
    if (!id) return update(undefined, 'online');
    const state = computed(() => {
      const status = hostConnectionState(id).status;
      return hostConnectionProgress(id) ?? (status === 'connected' ? 'online' : status);
    });
    let initial = true;
    effect(() => {
      const next = state();
      const confirm = !initial && next === 'online' && connecting(untracked(feedback));
      initial = false;
      if (!confirm) return update(id, next);
      // Rebuilding UIKit's connected menus also remounts the title. Give it a
      // frame at the previous opacity before starting the confirmation.
      let stop: (() => void) | undefined;
      const frame = requestAnimationFrame(() => {
        stop = update(id, next);
      });
      return () => {
        cancelAnimationFrame(frame);
        stop?.();
      };
    });
  });
  return feedback;
}

function connectionLabel(value: Feedback) {
  if (value === 'connecting') return tr('Connecting…');
  if (value === 'reconnecting') return tr('Reconnecting…');
  if (value === 'error') return tr('Connection error');
  if (value === 'offline') return tr('Currently offline');
}

function connectionStatus(rootId: string, value: Feedback) {
  return hostConnectionProgress(rootId) || hostConnectionState(rootId).status === 'error'
    ? hostStatusText(rootId)
    : connectionLabel(value);
}

function pulse(active: () => boolean, low: number, duration: number) {
  const opacity = createAnimatedValue(1);
  effect(() => {
    if (!active() || reduceMotion()) return;
    void opacity.keyframes([1, low, 1], { duration, easing: 'easeInOut', iterations: 'infinite' });
    cleanup(() => opacity.stop());
  });
  return opacity;
}

export function BakaTitle(props: {
  feedback: Feedback;
  onAppearance: (rootId: string) => void;
  rootId: string;
  onOpenAutomations: (rootId: string) => void;
  avatarState: BakaAvatarState;
  avatarActive?: () => boolean;
  portrait: ReturnType<typeof hostBakaAvatar>;
  status?: string | null;
  rightItems: number;
  settings: () => void;
  choose: (id: string) => void;
}) {
  const name = () => hostById(props.rootId)?.hostName ?? 'Baka';
  // UIKit moves the title flush left if either side runs out of room.
  const titleWidth = () => {
    // The two-action glass group grows from 109 to 122pt with Dynamic Type.
    const button = Math.min(62, 55 + Math.max(0, fontScale() - 1) * 32);
    const side = spacing.pageX + button * props.rightItems + 12;
    return Math.max(44, Math.min(164, windowSize().width - 2 * side));
  };
  const peek = () =>
    hasLiquidGlass &&
    windowSize().height >= windowSize().width &&
    titleWidth() >= 104 &&
    (type.subheadlineMedium.lineHeight + 14) * fontScale() <= 44;
  const activity = () => {
    if (props.feedback === 'confirmed') return 'online';
    if (props.avatarState === 'failed') return 'error';
    if (props.avatarState === 'waiting-for-you') return 'waiting';
    if (props.avatarState === 'thinking') return 'working';
    return 'online';
  };
  const busyConnection = () => connecting(props.feedback);
  const label = () => connectionStatus(props.rootId, props.feedback);
  const opacity = pulse(busyConnection, 0.35, motion.connectionPulse);
  const scale = createAnimatedValue(1);
  effect(() => {
    if (props.feedback !== 'confirmed' || reduceMotion()) return;
    void scale.keyframes([0.85, 1.08, 1], { duration: motion.swapIcon });
    cleanup(() => scale.set(1));
  });
  const avatarOpacity = () => (busyConnection() ? (reduceMotion() ? 0.65 : 0.6) : 1);
  const subtitle = () => ({
    ...type.caption,
    fontSize: 10.5,
    lineHeight: 14,
    letterSpacing: -0.25,
    color: token('glass-muted'),
    numberOfLines: 1,
    textOverflow: 'ellipsis-middle' as const,
    textAlign: 'center' as const,
  });
  const unreadElsewhere = computed(() => {
    const roots = new Set<string>();
    for (const { host, generation, outbox, unread } of connectedBakas()) {
      if (unread && host.rootId !== props.rootId && outbox?.generation === generation)
        roots.add(host.rootId);
    }
    return roots;
  });
  const busy = signal(false);
  const readTargets = computed(() =>
    connectedBakas().flatMap((baka) => {
      if (baka.host.rootId === props.rootId || baka.outbox?.generation !== baka.generation)
        return [];
      const target = bakaReadTarget(baka);
      return target
        ? [{ id: 'read:' + JSON.stringify(target), label: baka.host.hostName, target }]
        : [];
    }),
  );
  const markRead = async (id: string) => {
    if (busy()) return;
    const target = readTargets().find((item) => item.id === id)?.target;
    if (!target) return showToast(tr('Refresh and try again.'));
    busy.set(true);
    try {
      await markHostBakaRead(target);
    } catch (cause) {
      console.warn('Could not mark Baka as read', cause);
      showToast(tr('Could not mark conversations as read.'));
    } finally {
      busy.set(false);
    }
  };
  return (
    <MenuButton
      title={tr('Computer')}
      accessibilityLabel={[
        'Baka',
        tr('Computer: {name}', { name: name() }),
        label() ?? props.status,
      ]
        .filter(Boolean)
        .join(' · ')}
      accessibilityHint={unreadElsewhere().size ? tr('Has unread chats') : undefined}
      items={[
        {
          id: 'computers',
          label: '',
          inline: true,
          items: savedHosts().map((host) => {
            const waiting = pendingForHost(host.rootId);
            const status = [hostStatusText(host.rootId)];
            if (unreadElsewhere().has(host.rootId)) status.push(tr('Unread'));
            if (waiting.kind === 'ready' && waiting.count)
              status.push(tr('{count} waiting', { count: waiting.count }));
            if (waiting.kind === 'failed') status.push(tr('Could not sync Pending'));
            return {
              id: host.rootId,
              label: host.hostName,
              subtitle: status.join(' · '),
              checked: props.rootId === host.rootId,
              singleSelection: true,
            };
          }),
        },
        ...(readTargets().length
          ? [
              {
                id: 'mark-read',
                label: tr('Mark as read'),
                icon: 'envelope.open',
                disabled: busy(),
                items: readTargets().map(({ id, label }) => ({ id, label })),
              },
            ]
          : []),
        ...(platform.os === 'ios'
          ? [
              {
                id: 'baka-appearance',
                label: tr('Baka appearance'),
                icon: 'paintpalette',
                subtitle: name(),
              },
            ]
          : []),
        ...(hasAgentEndpoint(activeHostInfo(props.rootId))
          ? [{ id: 'automations', label: tr('Automations'), icon: 'clock' }]
          : []),
        { id: 'add', label: tr('Add Computer'), icon: 'plus' },
        { id: 'settings', label: tr('Settings'), icon: 'gearshape' },
      ]}
      onSelect={({ id }) => {
        if (id.startsWith('read:')) void markRead(id);
        else if (id === 'baka-appearance') props.onAppearance(props.rootId);
        else if (id === 'automations') props.onOpenAutomations(props.rootId);
        else if (id === 'add') openAddComputerFlow();
        else if (id === 'settings') props.settings();
        else if (id !== props.rootId && hostById(id)) props.choose(id);
      }}
    >
      <If
        when={peek()}
        else={
          <View
            style={{
              minHeight: 44,
              width: hasLiquidGlass ? titleWidth() : undefined,
              justifyContent: 'center',
              alignItems: 'center',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, maxWidth: '100%' }}>
              <If when={!hasLiquidGlass || titleWidth() >= 90 || savedHosts().length === 1}>
                <View
                  class={`transition-opacity duration-${motion.connectionFade} motion-reduce:transition-none`}
                  style={{ opacity: avatarOpacity() }}
                >
                  <BakaAvatar
                    active={props.avatarActive}
                    portrait={props.portrait}
                    state={props.avatarState}
                    size={21}
                  />
                </View>
              </If>
              <If when={!hasLiquidGlass || titleWidth() >= 90 || savedHosts().length > 1}>
                <Text
                  maxFontSizeMultiplier={hasLiquidGlass ? 1.3 : undefined}
                  adjustsFontSizeToFit={hasLiquidGlass}
                  minimumFontScale={0.8}
                  style={{
                    ...type.headline,
                    color: token('glass-foreground'),
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                    flexShrink: 1,
                  }}
                >
                  {savedHosts().length === 1 ? 'Baka' : name()}
                </Text>
              </If>
              <If when={unreadElsewhere().size}>
                <StatusDot kind="unread" size={7} />
              </If>
              <Icon name="chevronDown" size={14} color={token('glass-muted')} />
            </View>
            <View style={{ minHeight: 14, maxWidth: '100%' }}>
              <Text
                maxFontSizeMultiplier={hasLiquidGlass ? 1.2 : undefined}
                adjustsFontSizeToFit
                minimumFontScale={0.75}
                style={subtitle()}
              >
                {label() ?? props.status ?? ''}
              </Text>
            </View>
          </View>
        }
      >
        <View
          style={{
            ...glassSurfaceStyle(22, { interactive: true }),
            alignItems: 'center',
            justifyContent: 'center',
            paddingHorizontal: 6,
            height: 44,
            width: titleWidth(),
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 3 }}>
            <View
              class={`transition-opacity duration-${motion.connectionFade} motion-reduce:transition-none`}
              style={{ opacity: avatarOpacity() }}
            >
              <BakaAvatar
                active={props.avatarActive}
                portrait={props.portrait}
                state={props.avatarState}
                size={21}
              />
            </View>
            <Text
              style={{
                ...type.subheadlineMedium,
                fontSize: 16,
                fontWeight: '600',
                color: token('glass-foreground'),
              }}
            >
              Baka
            </Text>
            <If when={unreadElsewhere().size}>
              <StatusDot kind="unread" size={7} />
            </If>
            <Icon name="chevronDown" size={13} color={token('glass-muted')} />
          </View>
          <View accessibilityElementsHidden style={{ height: 14, width: '100%' }}>
            {(['online', 'connecting', 'reconnecting', 'offline', 'error'] as const).map(
              (phase) => (
                <View
                  class={`transition-opacity duration-${motion.swapText} motion-reduce:transition-none`}
                  style={{
                    position: 'absolute',
                    left: 0,
                    right: 0,
                    height: 14,
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'center',
                    gap: 3,
                    opacity:
                      (props.feedback === 'confirmed' ? 'online' : props.feedback) === phase
                        ? 1
                        : 0,
                  }}
                >
                  {connecting(phase) ? (
                    <View
                      style={{
                        width: 5,
                        height: 5,
                        flexShrink: 0,
                        borderRadius: 2.5,
                        backgroundColor: token('glass-accent'),
                        opacity: reduceMotion() ? 0.65 : opacity,
                        borderWidth: reduceMotion() ? 1 : 0,
                        borderColor: token('glass-muted'),
                      }}
                    />
                  ) : phase === 'online' ? (
                    <View style={{ scale }}>
                      <StatusDot kind={activity()} size={5} />
                    </View>
                  ) : (
                    <StatusDot kind={phase} size={5} />
                  )}
                  <Text
                    adjustsFontSizeToFit
                    minimumFontScale={0.78}
                    style={{ ...subtitle(), flexShrink: 1 }}
                  >
                    {(phase === props.feedback ? label() : connectionLabel(phase)) ?? name()}
                  </Text>
                </View>
              ),
            )}
          </View>
        </View>
      </If>
    </MenuButton>
  );
}

export function BakaHome(props: {
  onAppearance: (rootId: string) => void;
  feedback: Feedback;
  rootId?: string;
  active: () => boolean;
  settings: () => void;
  choose: (rootId: string) => void;
  open: (item: ScopedSession) => void;
  onOpenAutomations: (rootId: string) => void;
  pending: () => void;
  chats: () => void;
}) {
  const root = computed(() => bakaRoot(props.rootId));
  const generation = computed(() => {
    const id = root();
    const info = id && activeHostInfo(id);
    return info && hasAgentEndpoint(info) ? info.generation : undefined;
  });
  const failed = signal(false);
  const retry = signal(0);
  const active = computed(props.active);
  effect(() => {
    const id = root();
    const epoch = generation();
    retry();
    if (!active() || !id || epoch === undefined) return;
    let current = true;
    cleanup(() => {
      current = false;
    });
    failed.set(false);
    const request = untracked(() => openHostBaka(id, hostById(id)!.hostName, epoch));
    request.then(
      (item) => {
        if (current && props.active() && generation() === epoch && root() === id) props.open(item);
      },
      (cause) => {
        if (!current) return;
        console.warn('Could not open Baka', cause);
        failed.set(true);
      },
    );
  });
  const retryOpening = () => {
    const id = root();
    if (!id) return openAddComputerFlow();
    if (generation() !== undefined) retry.update((n) => n + 1);
    else void connectSavedHost(id);
  };
  const unavailable = () => !!activeHostInfo(root() ?? '') && generation() === undefined;
  const opening = () => !failed() && generation() !== undefined;
  const progress = () => (root() ? hostConnectionProgress(root()!) : null);
  const alternative = computed(() => {
    const current = root();
    if (!current || opening()) return;
    return savedHosts().find(
      ({ rootId }) => rootId !== current && hasAgentEndpoint(activeHostInfo(rootId)),
    );
  });
  const busy = () => connecting(props.feedback);
  const opacity = pulse(() => props.active() && busy(), 0.65, motion.avatarPulse);
  const openFailed = () => failed() && generation() !== undefined;
  const retryable = () => {
    const id = root();
    if (!id) return directoryFeedback().canAddComputer;
    return openFailed() || (disconnected(props.feedback) && !progress() && !activeHostInfo(id));
  };
  const showActions = () => retryable() || (!!alternative() && unavailable());
  const status = () => {
    const id = root();
    if (!id) return directoryFeedback().status;
    if (unavailable())
      return tr('This computer is connected, and Agent conversations are not enabled on it.');
    if (openFailed()) return tr('Could not open the conversation.');
    return connectionStatus(id, props.feedback) ?? (opening() ? tr('Loading…') : undefined);
  };
  return (
    <NavPage
      title="Baka"
      animation="none"
      headerTransparent={useLiquidGlass()}
      headerBackgroundOnScroll={useLiquidGlass()}
      headerShadowVisible={false}
      headerTitle={
        root() ? (
          <BakaTitle
            feedback={props.feedback}
            onAppearance={props.onAppearance}
            rightItems={2}
            avatarState="idle"
            portrait={hostBakaAvatar(root()!)}
            rootId={root()!}
            choose={props.choose}
            settings={props.settings}
            onOpenAutomations={props.onOpenAutomations}
          />
        ) : undefined
      }
      ios={{
        headerLeftItems: [chatsButton(props.chats)],
        headerRightItems: [pendingButton(props.pending)],
      }}
      style={{ flex: 1, backgroundColor: token('canvas') }}
    >
      <View
        style={{
          flex: 1,
          justifyContent: 'center',
          alignItems: 'center',
          gap: 12,
          paddingHorizontal: 32,
        }}
      >
        <View
          style={{
            width: 56,
            height: 56,
            marginBottom: 4,
            opacity: busy() ? (reduceMotion() ? 0.65 : opacity) : 1,
          }}
        >
          <If when={root()} else={<Icon name="baka" size={56} color={token('primary')} />}>
            {(id) => <BakaAvatar portrait={hostBakaAvatar(id())} state="idle" size={56} />}
          </If>
        </View>
        <Text
          style={{
            ...type.headline,
            numberOfLines: 1,
            color: token('foreground'),
            textAlign: 'center',
          }}
        >
          {root() ? hostById(root()!)!.hostName : 'Baka'}
        </Text>
        <View
          style={{
            minHeight: 22,
            justifyContent: 'center',
            maxWidth: 308,
          }}
        >
          <Text
            class={`transition-opacity duration-${motion.swapText} motion-reduce:transition-none`}
            style={{
              ...type.subheadline,
              color: token('muted-foreground'),
              textAlign: 'center',
              opacity: status() ? 1 : 0,
            }}
          >
            {status() ?? ''}
          </Text>
        </View>
        <View
          class={`transition-opacity duration-${motion.swapText} motion-reduce:transition-none`}
          accessibilityElementsHidden={!showActions()}
          style={{
            marginTop: 8,
            width: '100%',
            maxWidth: 260,
            gap: 12,
            minHeight: 2 * spacing.buttonMinHeight + 12,
            opacity: showActions() ? 1 : 0,
            pointerEvents: showActions() ? 'auto' : 'none',
          }}
        >
          <If when={!unavailable()}>
            <ActionButton
              disabled={!retryable()}
              title={!root() ? tr('Add Computer') : openFailed() ? tr('Retry') : tr('Reconnect')}
              onPress={retryOpening}
            />
          </If>
          <If when={alternative()}>
            {(host) => (
              <ActionButton
                variant="secondary"
                title={tr('Switch to {name}', { name: host().hostName })}
                onPress={() => props.choose(host().rootId)}
              />
            )}
          </If>
        </View>
      </View>
    </NavPage>
  );
}
