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
  fontScale,
  keyboardFrame,
  lifecycle,
  List,
  safeAreaInsets,
  signal,
  Text,
  token,
  View,
  windowSize,
  type InputRef,
  type ListRef,
} from 'nsh';
import { Input, MenuButton, NavPage } from 'nsh/base';
import {
  formatGuestAgentName,
  formatRoomLatency,
  isOwnRoomMessage,
  resolveGuestAgentOwner,
  roomAuthorMember,
  roomOwnerLabel,
  type RoomLink,
} from '../../../../workbench/app/roomMessage';
import {
  hasAgentEndpoint,
  watchHost,
  type AgentHistoryPage,
  type HistoryPosition,
} from '../../bridge';
import { tr } from '../../locale';
import { getDraft, setDraft } from '../../state/chat';
import {
  activeHostInfo,
  savedHosts,
  hostById,
  openChatLink,
  showToast,
} from '../../state/hostPool';
import { refreshRoomWindow, roomReply, type RoomReply } from '../../state/roomDraft';
import type { RoomComputer } from '../../state/roomInvite';
import type { JoinedRoom } from '../../state/sessions';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  Button,
  glassSurfaceStyle,
  Icon,
  ScreenHeader,
  useLiquidGlass,
} from '../../ui';
import { TranscriptSkeleton } from '../../ui/Skeleton';
import { OfflineComputer } from '../settings/ComputerContext';
import { ChatTitle } from './ChatTitle';
import { JoinedRoomInfoSheet } from './RoomInfoSheet';
import { SwipeReply } from './SwipeReply';
import { RoomReplyBar, RoomTranscriptItem } from './RoomMessage';
import {
  IosRoomSpaceStage,
  RoomSpaceReturnBanner,
  RoomSpacesSheet,
  useRoomSpaceLayout,
} from './RoomSpaceStage';

type RoomPage = Extract<AgentHistoryPage, { kind: 'room' }>['page'];

export function JoinedRoomScreen(props: {
  room: JoinedRoom;
  onOpenMember(id: string): void;
  computer: RoomComputer;
  active(): boolean;
  back(): void;
}) {
  const { rootId, sessionId, membershipId, hostName, title } = props.room;
  const info = signal(false);
  const host = computed(() => hostById(rootId));
  const connection = () => activeHostInfo(rootId);
  const sameComputer = computed(() => props.computer.matches(host(), connection()?.generation));
  const draftSessionId = JSON.stringify([sessionId, props.computer.scope]);
  const available = () => sameComputer() && (!connection() || hasAgentEndpoint(connection()));
  const generation = computed(() => (available() ? connection()?.generation : undefined));
  const active = () => props.active() && generation() !== undefined;
  const work = settingsWork(rootId, active);
  const rpc = settingsRpc(rootId, work.writeGeneration, generation);
  const roomSpace = useRoomSpaceLayout({
    rootId,
    sessionId,
    generation,
    active: props.active,
    guest: true,
  });
  const showSpace = () => generation() !== undefined && roomSpace.pluginSpaceActive();
  const page = signal<RoomPage | null>(null);
  const earlier = signal(false);
  const issue = signal('');
  const fixedNotice = () =>
    generation() === undefined || !!issue() || roomSpace.escapedFromPlugin();
  const link = signal<RoomLink | null>(null);
  const messages = () => page()?.items ?? [];
  const members = computed(() => new Map(page()?.participants?.map((m) => [m.sessionId, m])));
  const byId = computed(() => new Map(messages().map((message, index) => [message.id, index])));
  const reply = signal<RoomReply | undefined>(undefined);
  const draft = () => getDraft(rootId, draftSessionId).input;
  let list: ListRef | undefined;
  let opened = false;
  effect(() => {
    if (!showSpace()) {
      opened = false;
    }
  });
  const read = async (position: HistoryPosition, through?: number) => {
    const history = await rpc.query('agent', 'history', { sessionId, position, through });
    if (history.kind !== 'room') throw new Error(tr('Unavailable'), { cause: history.kind });
    return history.page;
  };
  const retry = signal(0);
  effect(() => {
    const connection = generation();
    retry();
    if (!props.active() || lifecycle() !== 'active' || connection === undefined) return;
    let disposed = false;
    let reading = false;
    let changed = false;
    let lastWatermark: { through: number; revision: number } | null = null;
    const report = (cause: unknown) => {
      if (!disposed) {
        link.set(null);
        issue.set(String(cause));
      }
    };
    const refresh = async () => {
      changed = true;
      if (reading) return;
      reading = true;
      try {
        do {
          changed = false;
          const tail = await read({ kind: 'tail' });
          if (disposed) return;
          page.update((loaded) =>
            loaded && tail.items.some((m) => m.id === loaded.items.at(-1)?.id)
              ? refreshRoomWindow(loaded, tail)
              : tail,
          );
        } while (changed);
      } catch (cause) {
        report(cause);
      } finally {
        reading = false;
      }
    };
    const onWatch = (event: unknown) => {
      if (disposed) return;
      const watermark = event as {
        through?: number;
        revision?: number;
        link?: { kind: 'direct' | 'relay'; rttMs: number } | null;
      };
      link.set(watermark?.link ?? null);
      if (
        lastWatermark &&
        watermark?.through === lastWatermark.through &&
        watermark?.revision === lastWatermark.revision
      ) {
        return;
      }
      if (typeof watermark?.through === 'number' && typeof watermark?.revision === 'number') {
        lastWatermark = { through: watermark.through, revision: watermark.revision };
      }
      void refresh();
      void roomSpace.loadLayout();
    };
    issue.set('');
    const stop = watchHost(
      rootId,
      connection,
      crypto.randomUUID(),
      'watchRoom',
      { sessionId },
      onWatch,
      report,
    );
    cleanup(() => {
      disposed = true;
      link.set(null);
      stop();
    });
  });
  const loadEarlier = async () => {
    const loaded = page();
    if (!loaded?.before || earlier()) return;
    earlier.set(true);
    const current = work.fence();
    try {
      const older = await read(
        { kind: 'before_message', messageId: loaded.before },
        loaded.through,
      );
      if (current() && page()?.before === loaded.before)
        page.update((value) => refreshRoomWindow(older, value!));
    } catch (cause) {
      if (current()) showToast(String(cause));
    } finally {
      earlier.set(false);
    }
  };
  const jump = (id: string) => {
    const index = byId().get(id);
    if (index === undefined) showToast(tr('Unavailable'));
    else list?.scrollToIndex({ index, animated: false });
  };
  const original = (id?: string | null) => {
    const index = id ? byId().get(id) : undefined;
    return index === undefined ? undefined : messages()[index];
  };
  const replyName = (ref: RoomReply) => {
    const message = original(ref.id);
    if (!message) return tr('Reply');
    if (isOwnRoomMessage(message, membershipId)) return tr('You');
    const author = message.author;
    if (author.kind === 'scheduled') return tr('Scheduled');
    if (author.kind === 'guest_human') return author.displayName;
    if (author.kind === 'guest_agent') {
      const owner = resolveGuestAgentOwner(
        author.membershipId,
        { ownerName: author.ownerName },
        members(),
      );
      return formatGuestAgentName(author.displayName, owner, tr('Guest agent'));
    }
    const id = roomAuthorMember(message, true) ?? 'human';
    if (id === 'human')
      return roomOwnerLabel(members().get('human')?.title, hostName || tr('Room owner'));
    return members().get(id)?.title ?? tr('Unknown');
  };
  const post = () =>
    work.run(async () => {
      const submitted = draft();
      const result = await rpc.mutate('agent', 'roomPost', {
        sessionId,
        text: submitted.text,
        replyTo: reply()?.id,
      });
      if (result.kind !== 'posted')
        throw new Error(tr('Could not send the message.'), { cause: result });
      if (draft() === submitted) setDraft(rootId, draftSessionId, '');
      if (!work.canWrite()) return;
      reply.set(undefined);
      list?.scrollToEnd({ animated: false });
    });
  const composer = () => {
    const ios = platform.os === 'ios';
    const composing = signal(false);
    let field: InputRef | undefined;
    const sendDisabled = () =>
      generation() === undefined || work.busy() || composing() || !draft().text.trim();
    return (
      <View
        accessible={ios ? false : undefined}
        onPress={ios && !work.busy() ? () => field?.focus() : undefined}
        style={{
          flexDirection: 'row',
          gap: 8,
          ...(ios
            ? {
                ...glassSurfaceStyle(22),
                alignItems: 'flex-end',
                paddingLeft: 16,
                paddingRight: 4,
                paddingVertical: 4,
              }
            : { alignItems: 'center' }),
        }}
      >
        <Input
          multiline
          ref={(ref) => (field = ref)}
          onCompositionChange={ios ? ({ composing: active }) => composing.set(active) : undefined}
          value={draft().text}
          placeholder={tr('Message…')}
          accessibilityLabel={tr('Message composer')}
          disabled={work.busy()}
          onChange={({ value }) => {
            if (sameComputer()) setDraft(rootId, draftSessionId, value);
          }}
          style={{
            ...type.body,
            flex: 1,
            minHeight: ios ? undefined : 44,
            ...(ios
              ? {
                  minWidth: 0,
                  color: token('glass-foreground'),
                  placeholderColor: token('glass-muted'),
                  backgroundColor: 'transparent',
                  alignSelf: 'center',
                  maxHeight: Math.max(
                    windowSize().height - keyboardFrame().height < 320 ? 72 : 116,
                    type.body.lineHeight * fontScale() + 8,
                  ),
                }
              : {
                  color: token('foreground'),
                  backgroundColor: token('inline-card'),
                  borderRadius: spacing.groupRadius,
                  maxHeight: 140,
                  padding: 12,
                }),
          }}
        />
        <If
          when={ios}
          else={
            <ActionButton
              pill
              compact
              minHeight={44}
              title={tr('Send')}
              disabled={sendDisabled()}
              onPress={() => void post()}
            />
          }
        >
          <Button
            accessibilityLabel={tr('Send')}
            disabled={sendDisabled()}
            ios={{ largeContentSymbol: 'arrow.up' }}
            activeStyle={{ backgroundColor: token('glass-primary-pressed-bg') }}
            onPress={() => void post()}
            hitSlop={4}
            style={{
              width: 36,
              height: 36,
              borderRadius: 18,
              backgroundColor: token(sendDisabled() ? 'surface-muted' : 'glass-accent'),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon
              name="send"
              color={token(sendDisabled() ? 'glass-muted' : 'glass-primary-fg')}
              size={18}
              strokeWidth={2.3}
            />
          </Button>
        </If>
      </View>
    );
  };
  const openInfo = () => info.set(true);
  const fitsTitleStatus = () =>
    windowSize().height >= windowSize().width &&
    (type.headline.lineHeight + type.caption.lineHeight) * fontScale() <= spacing.rowMinHeight;
  const titleDetail = () => {
    if (!fitsTitleStatus()) return null;
    if (platform.os === 'ios') return savedHosts().length > 1 ? hostName : null;
    const current = link();
    if (!current) return null;
    const path = current.kind === 'direct' ? tr('Direct') : tr('Relay');
    return `${path} · ${formatRoomLatency(current.rttMs)}`;
  };
  const spacesAction = () => ({
    key: 'spaces',
    symbol: 'square.grid.2x2',
    label: tr('Room spaces'),
    disabled: !sameComputer(),
    onPress: roomSpace.openSpaces,
  });
  const infoAction = () => ({
    key: 'info',
    symbol: 'info.circle',
    label: tr('Room info'),
    disabled: !available(),
    onPress: openInfo,
  });
  const actions = () => [spacesAction(), infoAction()];
  const nativeHeader = computed(() => {
    const { label, symbol, disabled, onPress } = spacesAction();
    return {
      headerRightItems: [
        {
          key: 'more',
          symbol: 'ellipsis.circle',
          label: tr('More'),
          menu: [{ label, symbol, disabled, onSelect: onPress }],
        },
        infoAction(),
      ],
    };
  });
  return (
    <NavPage
      title={sameComputer() ? title : tr('Unavailable')}
      headerBackTitle={tr('Back')}
      headerTransparent={useLiquidGlass()}
      headerBackgroundOnScroll={useLiquidGlass()}
      headerShadowVisible={platform.os === 'ios' ? false : undefined}
      headerTitle={
        sameComputer() && (titleDetail() || (platform.os === 'ios' && !connection())) ? (
          <ChatTitle title={title} detail={titleDetail()} rootId={rootId} rightItems={2} />
        ) : undefined
      }
      headerVisible={!showSpace()}
      statusBar={showSpace() && roomSpace.fullscreen() ? { hidden: true } : undefined}
      hidesBottomBarWhenPushed
      style={{ flex: 1 }}
      ios={nativeHeader()}
      headerRight={
        platform.os === 'android' ? (
          <MenuButton
            accessibilityLabel={tr('More')}
            items={actions().map(({ key, label, disabled }) => ({ id: key, label, disabled }))}
            onSelect={({ id }) =>
              actions()
                .find((item) => item.key === id)
                ?.onPress()
            }
            style={{
              width: spacing.rowMinHeight,
              height: spacing.rowMinHeight,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="more" color={token('primary')} size={22} />
          </MenuButton>
        ) : undefined
      }
      header={
        <ScreenHeader
          title={sameComputer() ? title : tr('Unavailable')}
          onBack={props.back}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <ActionButton
                title={tr('Room spaces')}
                variant="quiet"
                compact
                disabled={!sameComputer()}
                onPress={roomSpace.openSpaces}
              />
              <ActionButton
                title={tr('Room info')}
                variant="quiet"
                compact
                disabled={!available()}
                onPress={openInfo}
              />
            </View>
          }
        />
      }
    >
      <RoomContent />
    </NavPage>
  );

  function RoomContent() {
    const insets = safeAreaInsets();
    const headerInset = () => (useLiquidGlass() && !showSpace() ? insets().top : 0);
    return (
      <View
        style={{
          flex: 1,
          backgroundColor: token('canvas'),
          paddingTop: fixedNotice() ? headerInset() : 0,
        }}
      >
        <If
          when={sameComputer()}
          else={
            <BannerNotice
              title={tr('Go back and choose the Room again.')}
              actionLabel={tr('Back')}
              onAction={props.back}
            />
          }
        >
          <If
            when={showSpace()}
            else={
              <View
                style={{
                  flex: 1,
                  paddingBottom: keyboardFrame().height || insets().bottom,
                }}
              >
                <If when={generation() === undefined}>
                  <If
                    when={available()}
                    else={
                      <BannerNotice
                        title={tr(
                          'This computer is connected, and Agent conversations are not enabled on it.',
                        )}
                      />
                    }
                  >
                    <OfflineComputer
                      compact={platform.os === 'ios'}
                      rootId={rootId}
                      source={host()?.hostName}
                    />
                  </If>
                </If>
                <If when={generation() !== undefined && issue()}>
                  <BannerNotice
                    tone="destructive"
                    title={issue()}
                    actionLabel={tr('Retry')}
                    onAction={() => retry.update((n) => n + 1)}
                  />
                </If>
                <If when={generation() !== undefined && roomSpace.escapedFromPlugin()}>
                  <RoomSpaceReturnBanner
                    spaceTitle={roomSpace.primaryTitle()}
                    onReturn={roomSpace.returnToSpace}
                    onOpenSpaces={roomSpace.openSpaces}
                  />
                </If>
                <List
                  ref={(value) => (list = value)}
                  each={messages()}
                  keyExtractor={(message) => message.id}
                  estimatedItemSize={96}
                  style={{ flex: 1 }}
                  contentStyle={{
                    paddingHorizontal: spacing.pageX,
                    paddingTop: spacing.pageX + (fixedNotice() ? 0 : headerInset()),
                    paddingBottom: spacing.pageX,
                    gap: 12,
                  }}
                  keyboardShouldPersistTaps="handled"
                  keyboardDismissMode={platform.os === 'ios' ? 'interactive' : 'on-drag'}
                  maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 64 }}
                  onContentSizeChange={() => {
                    if (opened || !messages().length) return;
                    opened = true;
                    list?.scrollToEnd({ animated: false });
                  }}
                  empty={
                    <If when={!page() && !issue() && generation() !== undefined}>
                      <TranscriptSkeleton />
                    </If>
                  }
                  header={
                    <If when={page()?.before}>
                      <ActionButton
                        variant="quiet"
                        title={tr('Earlier messages')}
                        disabled={earlier() || generation() === undefined}
                        onPress={() => void loadEarlier()}
                      />
                    </If>
                  }
                >
                  {(message) => {
                    const expanded = signal(false);
                    const target = () => original(message().replyTo);
                    return (
                      <SwipeReply
                        at={message().at}
                        canReply={!work.busy() && message().deletedAt == null}
                        onReply={() => reply.set(roomReply(message()))}
                      >
                        <RoomTranscriptItem
                          rootId={rootId}
                          sessionId={sessionId}
                          avatarScope={props.computer.scope}
                          avatarGeneration={generation}
                          onLink={(url) => openChatLink(url)}
                          membershipId={membershipId}
                          hostName={hostName}
                          message={message()}
                          members={members()}
                          pinned={!!message().pinned}
                          disabled={work.busy()}
                          reply={target() ? roomReply(target()!) : undefined}
                          replyName={replyName}
                          onJump={jump}
                          onReply={(message) => reply.set(roomReply(message))}
                          expanded={expanded()}
                          onToggle={() => expanded.update((value) => !value)}
                        />
                      </SwipeReply>
                    );
                  }}
                </List>
                <If when={work.error()}>
                  <BannerNotice tone="destructive" title={work.error()} />
                </If>
                <View style={{ paddingHorizontal: spacing.pageX, paddingVertical: 8 }}>
                  <If when={reply()}>
                    {(ref) => (
                      <RoomReplyBar
                        reply={ref()}
                        name={replyName(ref())}
                        onJump={jump}
                        onCancel={() => reply.set(undefined)}
                      />
                    )}
                  </If>
                  {composer()}
                </View>
              </View>
            }
          >
            <IosRoomSpaceStage
              rootId={rootId}
              roomId={sessionId}
              space={roomSpace}
              active={active}
              roomTitle={title}
              onBack={props.back}
              onInfo={openInfo}
            />
          </If>
          <If when={roomSpace.spacesOpen()}>
            <RoomSpacesSheet
              guest
              layout={roomSpace.layout}
              activeSpaceId={() => roomSpace.activeBinding()?.id ?? ''}
              installedSpaces={roomSpace.installedSpaces}
              layoutError={roomSpace.layoutError}
              catalogError={roomSpace.catalogError}
              onRetry={roomSpace.openSpaces}
              escapedToChat={roomSpace.escapedFromPlugin}
              busy={roomSpace.busy}
              onSelectLocalSpace={(spaceId) => roomSpace.selectLocalSpace(spaceId)}
              onEscapeToChat={roomSpace.escapeToChat}
              onUpdateLayout={roomSpace.updateLayout}
              onClose={() => roomSpace.spacesOpen.set(false)}
            />
          </If>
          <If when={info() && available()}>
            <JoinedRoomInfoSheet
              room={props.room}
              generation={generation}
              avatarScope={props.computer.scope}
              link={link}
              onClose={() => info.set(false)}
              onOpenMember={(id) => {
                info.set(false);
                props.onOpenMember(id);
              }}
              onLeave={() => {
                setDraft(rootId, draftSessionId, '');
                props.back();
              }}
            />
          </If>
        </If>
      </View>
    );
  }
}
