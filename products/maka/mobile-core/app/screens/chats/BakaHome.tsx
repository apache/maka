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
import { BakaAvatar } from './BakaAvatar';
import type { BakaAvatarState } from '../../../../workbench/app/bakaAvatarState';
import { hasAgentEndpoint } from '../../bridge';
import { formatCount, tr } from '../../locale';
import {
  activeHostInfo,
  connectSavedHost,
  hostById,
  hostConnectionProgress,
  isHostConnected,
  hostStatusText,
  manualHostConnection,
  openAddComputerFlow,
  retryDisconnectedHosts,
  savedHosts,
  showToast,
} from '../../state/hostPool';
import {
  connectedBakas,
  markHostBakaRead,
  openHostBaka,
  type ScopedSession,
} from '../../state/sessions';
import { pendingCountForHost, totalPendingCount } from '../../state/inbox';
import { spacing, type } from '../../theme/tokens';
import { ConnectionProgress } from '../../ui/ConnectionProgress';
import {
  ActionButton,
  EmptyState,
  Icon,
  StatusDot,
  glassSurfaceStyle,
  useLiquidGlass,
} from '../../ui';
import { bakaReadTarget } from './chatListSelection';

export function chatsButton(onPress: () => void) {
  return { key: 'chats', symbol: 'bubble.left.and.bubble.right', label: tr('Chats'), onPress };
}

export function pendingButton(onPress: () => void) {
  const count = totalPendingCount();
  const badge = count ? formatCount(count) : undefined;
  return {
    key: 'pending',
    symbol: count ? 'tray.full.fill' : 'tray',
    badge,
    label:
      badge && Number.parseInt(platform.version, 10) < 26
        ? tr('Pending') + ' (' + badge + ')'
        : tr('Pending'),
    onPress,
  };
}

export function BakaTitle(props: {
  rootId: string;
  onOpenAutomations: (rootId: string) => void;
  avatarState: BakaAvatarState;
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
    titleWidth() >= 96 &&
    (type.subheadlineMedium.lineHeight + 14) * fontScale() <= 38;
  const activity = () => {
    if (!isHostConnected(props.rootId)) return 'offline';
    if (props.avatarState === 'failed') return 'error';
    if (props.avatarState === 'waiting-for-you') return 'waiting';
    if (props.avatarState === 'thinking') return 'working';
    return 'online';
  };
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
      accessibilityLabel={['Baka', tr('Computer: {name}', { name: name() }), props.status]
        .filter(Boolean)
        .join(' · ')}
      accessibilityHint={unreadElsewhere().size ? tr('Has unread chats') : undefined}
      items={[
        {
          id: 'computers',
          label: '',
          inline: true,
          items: savedHosts().map((host) => {
            const waiting = pendingCountForHost(host.rootId);
            const status = [hostStatusText(host.rootId)];
            if (unreadElsewhere().has(host.rootId)) status.push(tr('Unread'));
            if (waiting) status.push(tr('{count} waiting', { count: waiting }));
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
        ...(platform.os === 'ios' && hasAgentEndpoint(activeHostInfo(props.rootId))
          ? [{ id: 'automations', label: tr('Automations'), icon: 'clock' }]
          : []),
        { id: 'add', label: tr('Add Computer'), icon: 'plus' },
        { id: 'settings', label: tr('Me'), icon: 'person.crop.circle' },
      ]}
      onSelect={({ id }) => {
        if (id.startsWith('read:')) void markRead(id);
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
              maxWidth: hasLiquidGlass ? titleWidth() : undefined,
              justifyContent: 'center',
              alignItems: 'center',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <BakaAvatar rootId={props.rootId} state={props.avatarState} size={21} />
              <If when={!hasLiquidGlass || titleWidth() >= 90}>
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
                  {hasLiquidGlass || savedHosts().length === 1 ? 'Baka' : name()}
                </Text>
              </If>
              <If when={unreadElsewhere().size}>
                <StatusDot kind="unread" size={7} />
              </If>
              <Icon name="chevronDown" size={14} color={token('glass-muted')} />
            </View>
            <If when={props.status}>
              <Text style={{ ...type.caption, color: token('glass-muted'), numberOfLines: 1 }}>
                {props.status}
              </Text>
            </If>
          </View>
        }
      >
        <View
          style={{
            alignItems: 'center',
            maxWidth: titleWidth(),
            height: 44,
            justifyContent: 'center',
          }}
        >
          <View style={{ height: 14, flexShrink: 0, overflow: 'hidden', pointerEvents: 'none' }}>
            <BakaAvatar rootId={props.rootId} state={props.avatarState} size={21} />
          </View>
          <View
            style={{
              ...(useLiquidGlass() ? glassSurfaceStyle(19, { interactive: true }) : {}),
              alignItems: 'center',
              justifyContent: 'center',
              paddingHorizontal: 6,
              flexShrink: 0,
              height: 38,
              maxWidth: titleWidth(),
              minWidth: 96,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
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
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 3, maxWidth: '100%' }}>
              <StatusDot kind={activity()} size={5} />
              <Text
                adjustsFontSizeToFit
                minimumFontScale={0.78}
                style={{
                  ...type.caption,
                  fontSize: 10.5,
                  lineHeight: 14,
                  letterSpacing: -0.25,
                  color: token('glass-muted'),
                  numberOfLines: 1,
                  textOverflow: 'ellipsis-middle',
                  flexShrink: 1,
                }}
              >
                {name()}
              </Text>
            </View>
          </View>
        </View>
      </If>
    </MenuButton>
  );
}

export function BakaHome(props: {
  rootId?: string;
  active: () => boolean;
  settings: () => void;
  choose: (rootId: string) => void;
  open: (item: ScopedSession) => void;
  onOpenAutomations: (rootId: string) => void;
  pending: () => void;
  chats: () => void;
}) {
  const root = computed(() => {
    if (props.rootId && hostById(props.rootId)) return props.rootId;
    const hosts = savedHosts();
    return (hosts.find((h) => hasAgentEndpoint(activeHostInfo(h.rootId))) ?? hosts[0])?.rootId;
  });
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
    else if (hostById(id)?.mirrored && !manualHostConnection(id)) retryDisconnectedHosts(id);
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
  const actionTitle = () => {
    if (!root()) return tr('Add Computer');
    if (progress() || unavailable() || opening()) return;
    return generation() !== undefined ? tr('Retry') : tr('Reconnect');
  };
  return (
    <NavPage
      title="Baka"
      animation="none"
      headerTitle={
        root() ? (
          <BakaTitle
            rightItems={1}
            avatarState="idle"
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
      <View style={{ flex: 1, justifyContent: 'center' }}>
        <EmptyState
          icon="baka"
          title={root() ? hostById(root()!)!.hostName : 'Baka'}
          subtitle={
            !root() || progress()
              ? undefined
              : unavailable()
                ? tr('This computer is connected, and Agent conversations are not enabled on it.')
                : opening()
                  ? tr('Loading…')
                  : failed() && generation() !== undefined
                    ? tr('Could not open the conversation.')
                    : hostStatusText(root()!)
          }
        >
          <If when={progress()}>
            {(kind) => (
              <View style={{ minHeight: type.subheadline.lineHeight, justifyContent: 'center' }}>
                <ConnectionProgress kind={kind()} surface="canvas" />
              </View>
            )}
          </If>
          <View
            style={{
              marginTop: 8,
              width: '100%',
              maxWidth: 260,
              gap: 12,
              minHeight: alternative() ? 2 * spacing.buttonMinHeight + 12 : spacing.buttonMinHeight,
            }}
          >
            <If when={actionTitle()}>
              {(title) => <ActionButton title={title()} onPress={retryOpening} />}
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
        </EmptyState>
      </View>
    </NavPage>
  );
}
