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
  computed,
  effect,
  untracked,
  lifecycle,
  openUrl,
  List,
  safeAreaInsets,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import { AlertDialog, NavPage } from 'nsh/base';
import { resolveDisplayText } from '../../../../../../packages/plugin-sdk/src/index.js';
import { currentLocale, formatCount, tr } from '../../locale';
import { ComputerTitle, OfflineComputer } from './ComputerContext';
import { activeHostInfo, hostById } from '../../state/hostPool';
import {
  type BotChat,
  botChatUrl,
  type ChannelRow,
  decidePairing,
  readChannels,
} from '../../state/settings/channels';
import { LocalizedSettingsError, settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, Button, GroupRow, Icon, ScreenHeader } from '../../ui';
import type { AccountTarget } from '../../state/settings/channelAccount';
import type { SettingsPageProps } from './SettingsForm';

// The Host accepts opaque provider IDs. A formatting control must not reorder the confirmation.
function identity(id: string) {
  return id.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, (c) => 'U+' + c.codePointAt(0)!.toString(16));
}

type Snapshot = Awaited<ReturnType<typeof readChannels>>;

export function ChannelsSettingsScreen(
  props: SettingsPageProps & { open: (target: AccountTarget) => void },
) {
  const { rootId } = props;
  const insets = safeAreaInsets();
  const work = settingsWork(rootId, props.active);
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const computer = () => hostById(rootId)?.hostName ?? rootId;
  const snapshot = signal<(Snapshot & { current: () => boolean }) | null>(null);
  const visible = computed(() => {
    const data = snapshot();
    return data?.current() ? data : null;
  });
  const load = async () => {
    const current = work.fence();
    const host = activeHostInfo(rootId);
    if (!host) throw new LocalizedSettingsError('Computer is offline');
    if (!host.endpoints.includes('management') || !host.endpoints.includes('settings'))
      throw new LocalizedSettingsError('Access denied.');
    const data = await readChannels(
      rpc,
      platform.os === 'ios' && host.endpoints.includes('channelAccess'),
    );
    if (current()) snapshot.set({ ...data, current });
  };
  const reload = () => void work.run(load, tr('Could not load channels.'));
  effect(() => {
    if (props.active?.() ?? true) untracked(reload);
  });

  // UIKit can report the handoff before or after the lifecycle transition.
  let handoff: 'opening' | 'away' | undefined;
  effect(() => {
    const foreground = lifecycle() === 'active';
    const busy = work.busy();
    if (props.active?.() === false || work.error()) handoff = undefined;
    else if (!foreground && handoff) handoff = 'away';
    else if (foreground && handoff === 'away' && !busy) {
      handoff = undefined;
      untracked(reload);
    }
  });

  const edit = (target: Omit<AccountTarget, 'source'>) => {
    const data = visible();
    if (data && !work.busy() && !work.error()) props.open({ ...target, source: data.source });
  };
  const cannotAdd = () => !visible()?.available.length || work.busy() || !!work.error();
  const addAccount = async () => {
    const data = visible();
    if (!data || work.busy() || work.error()) return;
    const { action } = await AlertDialog.show({
      presentation: 'actionSheet',
      title: tr('Add account'),
      actions: [
        ...data.available.map(({ providerPackage, title }) => ({
          id: providerPackage,
          label: resolveDisplayText(title, currentLocale()),
        })),
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      ],
    });
    const choice = data.available.find((target) => target.providerPackage === action);
    if (choice && data === visible()) edit(choice);
  };
  const openChat = (chat: BotChat) => {
    const data = visible();
    if (!data || work.error() || lifecycle() !== 'active') return;
    void work.run(async () => {
      const url = await botChatUrl(rpc, data.source, chat);
      if (!data.current() || lifecycle() !== 'active') return;
      handoff = 'opening';
      const { opened } = await openUrl(url);
      if (!opened) throw new LocalizedSettingsError('Could not open the conversation.');
    }, tr('Could not open the conversation.'));
  };

  const review = (row: ChannelRow) => {
    const data = visible();
    const request = row.request;
    if (!data || !request || work.error() || !data.rows.includes(row)) return;
    void work.run(async () => {
      const { action } = await AlertDialog.show({
        title: tr('Pairing request'),
        description: [
          tr('Computer: {name}', { name: identity(computer()) }),
          rootId,
          request.providerPackage + ' · ' + identity(request.bot),
          tr('Account ID: {id}', { id: request.id }),
          tr('Sender: {id}', { id: identity(request.senderId) }),
          tr('Conversation: {title}', { title: identity(request.conversationId) }),
          '',
          tr(
            'Allow or block future messages from this sender in this conversation. Allowing does not enable proactive messages.',
          ),
        ].join('\n'),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'denied', label: tr('Deny'), role: 'destructive' },
          { id: 'approved', label: tr('Allow'), role: 'default' },
        ],
      });
      if (!work.canWrite() || (action !== 'approved' && action !== 'denied')) return;
      snapshot.set(null);
      await decidePairing(rpc, data.source, request, action, work.canWrite);
      if (work.canWrite()) await load();
    }, tr('Refresh to check the pairing status.'));
  };

  return (
    <NavPage
      title={tr('Channels')}
      headerTitle={<ComputerTitle rootId={rootId} title={tr('Channels')} />}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      ios={{
        headerRightItems: [
          {
            key: 'add',
            systemItem: 'add',
            label: tr('Add account'),
            disabled: cannotAdd(),
            onPress: () => void addAccount(),
          },
          {
            key: 'refresh',
            label: tr('Refresh'),
            disabled: !activeHostInfo(rootId) || work.busy(),
            onPress: reload,
          },
        ],
      }}
      headerRight={
        platform.os === 'android' ? (
          <View style={{ flexDirection: 'row', alignItems: 'center' }}>
            <Button
              accessibilityLabel={tr('Add account')}
              disabled={cannotAdd()}
              onPress={() => void addAccount()}
              style={{
                minWidth: 48,
                minHeight: 48,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="plus" color={token('primary')} size={22} />
            </Button>
            <ActionButton
              title={tr('Refresh')}
              variant="quiet"
              compact
              minHeight={spacing.rowMinHeight}
              disabled={!activeHostInfo(rootId) || work.busy()}
              onPress={reload}
            />
          </View>
        ) : undefined
      }
      header={
        <ScreenHeader title={tr('Channels')} backLabel={props.backLabel} onBack={props.onBack} />
      }
      style={{ flex: 1 }}
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg'), paddingTop: 16 }}>
        <If when={!activeHostInfo(rootId)}>
          <OfflineComputer rootId={rootId} />
        </If>
        <If when={activeHostInfo(rootId) && !work.busy() && (work.error() || !visible())}>
          <BannerNotice
            title={work.error() || tr('Refresh and try again.')}
            tone="destructive"
            actionLabel={tr('Retry')}
            onAction={reload}
          />
        </If>
        <If when={work.busy() && !visible()}>
          <BannerNotice title={tr('Working…')} />
        </If>
        <If when={visible()?.rows.length === 0}>
          <BannerNotice title={tr('No channels')} />
        </If>
        <List
          each={visible()?.rows ?? []}
          keyExtractor={(row) => row.key}
          estimatedItemSize={84}
          style={{ flex: 1 }}
          contentStyle={{
            paddingHorizontal: spacing.pageX,
            paddingBottom: insets().bottom + 24,
            gap: 8,
          }}
        >
          {(row) => {
            const title = () => resolveDisplayText(row().title, currentLocale());
            const summary = () => {
              const item = row();
              return item.request ? null : item;
            };
            return (
              <View
                style={{
                  borderRadius: spacing.groupRadius,
                  borderCurve: 'continuous',
                  overflow: 'hidden',
                  backgroundColor: token('surface'),
                }}
              >
                <If when={summary()}>
                  {(item) => (
                    <View style={{ paddingHorizontal: 16, paddingVertical: 12, gap: 4 }}>
                      <Text style={{ ...type.bodyMedium, color: token('foreground') }}>
                        {title() + ' · ' + tr(item().status)}
                      </Text>
                      <If when={item().account}>
                        {(account) => (
                          <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                            {[
                              account().label,
                              account().bot,
                              tr('Account ID: {id}', { id: account().id }),
                              tr('Pending') + ': ' + formatCount(account().pending),
                            ]
                              .filter(Boolean)
                              .join('\n')}
                          </Text>
                        )}
                      </If>
                    </View>
                  )}
                </If>
                <If when={summary()?.target}>
                  {(target) => (
                    <GroupRow
                      title={tr('Edit account')}
                      divider={!!summary()?.account?.chat}
                      chevron
                      disabled={work.busy() || !!work.error()}
                      onPress={() => edit(target())}
                    />
                  )}
                </If>
                <If when={summary()?.account?.chat}>
                  {(chat) => (
                    <GroupRow
                      title={
                        chat().domain === 'feishu'
                          ? tr('Open Feishu bot chat')
                          : tr('Open Lark bot chat')
                      }
                      subtitle={tr(
                        'Send a message, then return here to check for a pairing request.',
                      )}
                      tone="primary"
                      disabled={work.busy() || !!work.error()}
                      onPress={() => openChat(chat())}
                    />
                  )}
                </If>
                <If when={row().request}>
                  {(request) => (
                    <GroupRow
                      title={tr('Pairing request') + ' · ' + title()}
                      subtitle={
                        tr('Sender: {id}', { id: identity(request().senderId) }) +
                        '\n' +
                        tr('Conversation: {title}', { title: identity(request().conversationId) })
                      }
                      tone="primary"
                      disabled={work.busy() || !!work.error()}
                      onPress={() => review(row())}
                    />
                  )}
                </If>
              </View>
            );
          }}
        </List>
      </View>
    </NavPage>
  );
}
