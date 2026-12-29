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
  computed,
  cleanup,
  signal,
  List,
  safeAreaInsets,
  Scroll,
  Text,
  token,
  View,
  type JSX,
} from 'nsh';
import { NavPage } from 'nsh/base';
import { Markdown } from '../CodeBlockModal';
import {
  MirrorBrowser,
  type MirrorTranscriptContext,
} from '../../../../../plugins/shared/MirrorBrowser';
import { ServerEnrollmentForm } from '../../../../../plugins/shared/ServerEnrollmentForm';
import {
  formatCompactTime,
  type MirrorMessage,
  type ServerInvite,
  type ServerUiTheme,
  type SessionRef,
} from '../../../../../plugins/shared/makaServer';
import { readMirror } from '../bridge';
import { tr } from '../locale';
import {
  configureServer,
  isHostConnected,
  connectSavedHost,
  directoryStatus,
  joinedServer,
  savedHosts,
  hostById,
  hostStatusText,
  hostStatusKind,
  retryDisconnectedHosts,
  manualHostConnection,
  openChatLink,
  showToast,
} from '../state/hostPool';
import { spacing, type } from '../theme/tokens';
import { ActionButton, GroupRow, Icon, InsetGroup, ScreenHeader } from '../ui';
import { LinkPaste } from '../ui/LinkPaste';
import { duplicateHostNames } from './settings/hostDisplay';

function iosServerTheme(surface: 'grouped' | 'canvas' = 'grouped'): ServerUiTheme<JSX.Element> {
  return {
    colors: {
      action: token('primary'),
      onAction: token('primary-foreground'),
      actionHover: token('glass-primary-pressed-bg'),
      accent: token('primary'),
      accentText: token('primary'),
      card: surface === 'canvas' ? token('inline-card') : token('surface'),
      field: surface === 'canvas' ? token('inline-card') : token('surface'),
      raised: surface === 'canvas' ? token('surface-muted') : token('surface-elevated'),
      pressed: token('row-pressed'),
      line: token('separator'),
      text: token('foreground'),
      secondary: token('muted-foreground'),
      muted: token('muted-foreground'),
      danger: token('destructive'),
      warning: token('warning-ink'),
    },
    radius: (n) => n,
    lineWidth: spacing.hairline,
    type: {
      title: type.headline,
      body: type.body,
      secondary: type.subheadline,
      caption: type.caption,
      section: type.footnote,
    },
    chevron: (open) => (
      <Icon
        name={open ? 'chevronDown' : 'chevronRight'}
        size={16}
        color={token('muted-foreground')}
      />
    ),
  };
}

export function ServerSettingsScreen(props: { back(): void; replace(): void }) {
  const insets = safeAreaInsets();
  const computers = computed(() => savedHosts().filter((host) => host.mirrored));
  const duplicateNames = computed(() => duplicateHostNames(computers()));
  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Maka Server')}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={
        <ScreenHeader title={tr('Maka Server')} backLabel={tr('Settings')} onBack={props.back} />
      }
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{
          paddingTop: 16,
          paddingBottom: Math.max(insets().bottom, 16) + 16,
          paddingLeft: insets().left,
          paddingRight: insets().right,
        }}
      >
        <If when={joinedServer()}>
          <InsetGroup header={tr('Joined server')}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 12, gap: 4 }}>
              <Text style={{ ...type.body, color: token('foreground'), userSelect: 'text' }}>
                {joinedServer()?.origin}
              </Text>
              <If when={directoryStatus() || !computers().length}>
                <Text
                  style={{
                    ...type.footnote,
                    color: token(
                      joinedServer()?.sync === 'accessDenied' ? 'destructive' : 'muted-foreground',
                    ),
                  }}
                >
                  {directoryStatus() ?? tr('Computers up to date')}
                </Text>
              </If>
            </View>
          </InsetGroup>
        </If>
        <If when={computers().length}>
          <InsetGroup header={tr('Paired Computers')}>
            <Each of={computers()} key={(host) => host.rootId}>
              {(host, index) => {
                const rootId = host().rootId;
                const canRetry = () => ['offline', 'error'].includes(hostStatusKind(rootId));
                return (
                  <GroupRow
                    first={index() === 0}
                    divider={index() < computers().length - 1}
                    title={host().hostName}
                    subtitle={[
                      duplicateNames().has(host().hostName.trim().toLowerCase())
                        ? `${tr('Root ID')}: ${host().rootId}`
                        : undefined,
                      hostStatusText(rootId),
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                    multiline={duplicateNames().has(host().hostName.trim().toLowerCase())}
                    value={canRetry() ? tr('Retry') : undefined}
                    onPress={
                      canRetry()
                        ? () => {
                            if (manualHostConnection(rootId)) void connectSavedHost(rootId);
                            else retryDisconnectedHosts(rootId);
                          }
                        : undefined
                    }
                  />
                );
              }}
            </Each>
          </InsetGroup>
        </If>
        <InsetGroup>
          <GroupRow
            title={joinedServer() ? tr('Use a new invitation') : tr('Join Maka Server')}
            chevron
            onPress={props.replace}
          />
        </InsetGroup>
      </Scroll>
    </NavPage>
  );
}

export function ServerEnrollmentScreen(props: {
  invitation?: ServerInvite;
  scan?(): void;
  backLabel?: string;
  onBack?(): void;
  close(): void;
}) {
  const reviewing = signal(!!props.invitation);
  let dismissed = false;
  cleanup(() => {
    dismissed = true;
  });
  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Maka Server')}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={
        <ScreenHeader
          title={tr('Maka Server')}
          backLabel={props.backLabel}
          onBack={props.onBack ?? props.close}
        />
      }
    >
      <If when={reviewing()} else={<ServerEnrollmentContent />}>
        <ServerEnrollmentContent invitation={props.invitation} />
      </If>
    </NavPage>
  );

  function ServerEnrollmentContent(entry: { invitation?: ServerInvite }) {
    const insets = safeAreaInsets();
    return (
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
        contentStyle={{
          paddingTop: 16,
          paddingLeft: Math.max(16, insets().left),
          paddingRight: Math.max(16, insets().right),
          paddingBottom: Math.max(insets().bottom, 16) + 16,
        }}
      >
        <If when={joinedServer()}>
          <View style={{ gap: 4, marginBottom: 16 }}>
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('Joined server')}
            </Text>
            <Text style={{ ...type.body, color: token('foreground'), userSelect: 'text' }}>
              {joinedServer()?.origin}
            </Text>
          </View>
        </If>
        <ServerEnrollmentForm
          theme={iosServerTheme}
          deviceName="Maka iPhone"
          invitation={entry.invitation}
          scan={props.scan}
          labels={() => ({
            link: tr('Paste invitation link'),
            manual: tr('Manual setup'),
            scan: tr('Scan QR Code'),
            invalidLink: tr('Enter a valid Maka Server invitation link.'),
            url: tr('Maka Server URL'),
            invite: tr('Server invite token'),
            pin: tr('Certificate SHA-256 (optional)'),
            fingerprint: tr('Certificate fingerprint'),
            join: joinedServer() ? tr('Replace Maka Server') : tr('Join Maka Server'),
            joining: tr('Connecting…'),
            joinFailed: tr('Could not join Maka Server.'),
          })}
          enroll={async (input) => {
            try {
              await configureServer(input);
            } catch (cause) {
              if (dismissed)
                showToast(
                  cause instanceof Error ? cause.message : tr('Could not join Maka Server.'),
                );
              throw cause;
            }
            if (!dismissed) props.close();
          }}
          renderLinkPaste={(link, busy) => <LinkPaste link={link} disabled={busy()} />}
          renderActions={(action) => (
            <View style={{ gap: 8 }}>
              <ActionButton
                title={action.label}
                accessibilityLabel={action.accessibilityLabel}
                variant="primary"
                disabled={action.disabled}
                onPress={action.submit}
              />
              <If when={entry.invitation}>
                <ActionButton
                  title={tr('Use a new invitation')}
                  variant="quiet"
                  disabled={action.busy}
                  onPress={() => reviewing.set(false)}
                />
              </If>
            </View>
          )}
        />
      </Scroll>
    );
  }
}

type CompactMirrorRow =
  | { kind: 'message'; key: string; message: MirrorMessage }
  | { kind: 'activity'; key: string; count: number; createdAtMs: number | null };

function activityLabel(row: CompactMirrorRow) {
  if (row.kind !== 'activity') return;
  const label = tr('Used {count, plural, one {# tool} other {# tools}}', { count: row.count });
  return row.createdAtMs == null ? label : `${label} · ${formatCompactTime(row.createdAtMs)}`;
}

function compactMirrorMessages(messages: readonly MirrorMessage[]): CompactMirrorRow[] {
  const out: CompactMirrorRow[] = [];
  let i = 0;
  while (i < messages.length) {
    const current = messages[i]!;
    if (current.role === 'tool_call' || current.role === 'tool_result') {
      let j = i;
      let calls = 0;
      let lastTime = current.createdAtMs;
      while (
        j < messages.length &&
        (messages[j]!.role === 'tool_call' || messages[j]!.role === 'tool_result')
      ) {
        if (messages[j]!.role === 'tool_call') calls++;
        if (messages[j]!.createdAtMs != null) lastTime = messages[j]!.createdAtMs;
        j++;
      }
      out.push({
        kind: 'activity',
        key: `activity:${current.messageId}`,
        count: calls > 0 ? calls : j - i,
        createdAtMs: lastTime,
      });
      i = j;
      continue;
    }
    out.push({ kind: 'message', key: current.messageId, message: current });
    i++;
  }
  return out;
}

function MirrorMessageView(props: { rootId: string; message(): MirrorMessage }) {
  const role = () => props.message().role;
  const time = () => props.message().createdAtMs;
  return (
    <If
      when={role() === 'user'}
      else={
        <If
          when={role() === 'failure'}
          else={
            <View style={{ width: '100%', gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {role() === 'assistant' ? tr('Assistant') : role()}
                {time() != null ? ` · ${formatCompactTime(time()!)}` : ''}
              </Text>
              <Markdown
                markdown={props.message().bodyText}
                selectable
                styles={{
                  root: { color: token('foreground') },
                  paragraph: {
                    color: token('foreground'),
                    fontSize: type.body.fontSize,
                    lineHeight: 24,
                  },
                }}
                onLinkPress={({ url }) =>
                  openChatLink(url, props.rootId, () => showToast(tr('Computer is offline')))
                }
              />
            </View>
          }
        >
          <View
            style={{
              width: '100%',
              padding: 12,
              borderRadius: 12,
              borderCurve: 'continuous',
              backgroundColor: token('destructive-tint'),
              gap: 4,
            }}
          >
            <Text style={{ ...type.caption, fontWeight: '600', color: token('destructive') }}>
              {tr('Failed')}
              {time() != null ? ` · ${formatCompactTime(time()!)}` : ''}
            </Text>
            <Text style={{ ...type.body, color: token('foreground'), userSelect: 'text' }}>
              {props.message().bodyText}
            </Text>
          </View>
        </If>
      }
    >
      <View style={{ alignItems: 'flex-end', gap: 4 }}>
        <View
          style={{
            maxWidth: '84%',
            paddingHorizontal: 14,
            paddingVertical: 10,
            borderRadius: 18,
            borderCurve: 'continuous',
            backgroundColor: token('user-bubble-tint'),
          }}
        >
          <Text style={{ ...type.body, color: token('foreground'), userSelect: 'text' }}>
            {props.message().bodyText}
          </Text>
        </View>
        <If when={time() != null}>
          <Text style={{ ...type.caption, color: token('muted-foreground') }}>
            {formatCompactTime(time()!)}
          </Text>
        </If>
      </View>
    </If>
  );
}

function MirrorTranscriptList(props: { rootId: string; ctx: MirrorTranscriptContext }) {
  const insets = safeAreaInsets();
  const rows = () => compactMirrorMessages(props.ctx.messages());
  const loadMoreIfReady = () => {
    if (props.ctx.hasMore() && !props.ctx.busy() && !props.ctx.failure()) {
      props.ctx.loadMore();
    }
  };
  return (
    <List
      each={rows()}
      keyExtractor={(item) => item.key}
      estimatedItemSize={72}
      style={{ flex: 1 }}
      keyboardDismissMode="interactive"
      keyboardShouldPersistTaps="handled"
      onLoadMore={loadMoreIfReady}
      loadMoreThreshold={0.5}
      contentStyle={{
        paddingLeft: Math.max(spacing.pageX, insets().left),
        paddingRight: Math.max(spacing.pageX, insets().right),
        paddingVertical: 16,
        gap: 12,
      }}
      header={
        <If when={props.ctx.approvals().length > 0}>
          <View
            style={{
              backgroundColor: token('inline-card'),
              borderRadius: 12,
              borderCurve: 'continuous',
              padding: 12,
              gap: 8,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: token('warning-ink'),
                }}
              />
              <Text style={{ ...type.subheadline, fontWeight: '600', color: token('foreground') }}>
                {tr('Pending approvals')}
              </Text>
            </View>
            <Each of={props.ctx.approvals()} key={(approval) => approval.requestId}>
              {(approval) => (
                <View style={{ gap: 2 }}>
                  <Text style={{ ...type.body, color: token('foreground') }}>
                    {approval().summary}
                  </Text>
                  <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                    {formatCompactTime(approval().createdAtMs)}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </If>
      }
      empty={
        <If when={props.ctx.busy()}>
          <Text
            style={{
              ...type.subheadline,
              color: token('muted-foreground'),
              textAlign: 'center',
              paddingVertical: 20,
            }}
          >
            {tr('Loading…')}
          </Text>
        </If>
      }
      footer={
        <View style={{ alignItems: 'center', paddingVertical: 8 }}>
          <If
            when={props.ctx.busy() && rows().length > 0}
            else={
              <If when={props.ctx.hasMore() && !props.ctx.failure()}>
                <ActionButton
                  title={tr('Load more')}
                  variant="quiet"
                  compact
                  onPress={loadMoreIfReady}
                />
              </If>
            }
          >
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('Loading…')}
            </Text>
          </If>
        </View>
      }
    >
      {(item) => {
        const message = () => {
          const current = item();
          return current.kind === 'message' ? current.message : null;
        };
        return (
          <If
            when={item().kind === 'activity'}
            else={
              <If when={message()}>
                {(current) => <MirrorMessageView rootId={props.rootId} message={current} />}
              </If>
            }
          >
            <View
              style={{
                alignSelf: 'flex-start',
                paddingHorizontal: 10,
                paddingVertical: 6,
                borderRadius: 10,
                borderCurve: 'continuous',
                backgroundColor: token('inline-card'),
              }}
            >
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {item().kind === 'activity' ? activityLabel(item()) : ''}
              </Text>
            </View>
          </If>
        );
      }}
    </List>
  );
}

export function ServerMirror(props: {
  rootId?: string;
  session(): SessionRef | null;
  open(ref: SessionRef): void;
  onTitle?(title: string): void;
}) {
  const generation = joinedServer()!.generation;
  const needsConnect = () => {
    const id = props.session()?.rootId ?? props.rootId;
    return id && manualHostConnection(id);
  };
  const mirrorTitle = () => {
    const id = props.session()?.rootId ?? props.rootId;
    return id ? (hostById(id)?.hostName ?? tr('Offline chats')) : tr('Search across computers');
  };
  return (
    <View
      style={{
        flex: 1,
        backgroundColor: token('canvas'),
      }}
    >
      <MirrorBrowser
        read={(request) => readMirror(generation, request)}
        session={props.session}
        rootId={props.rootId}
        isConnected={isHostConnected}
        open={props.open}
        onTitle={props.onTitle}
        hideHeaderTitle
        connect={needsConnect() ? (id) => void connectSavedHost(id) : undefined}
        theme={() => iosServerTheme('canvas')}
        renderTranscript={(ctx) => (
          <MirrorTranscriptList rootId={props.session()!.rootId} ctx={ctx} />
        )}
        formatError={(cause) =>
          cause instanceof Error && cause.message.trim()
            ? cause.message
            : tr('Could not load offline conversations.')
        }
        hostName={(id) => hostById(id)?.hostName ?? id}
        labels={() => ({
          title: mirrorTitle,
          offline: tr('Offline · Read-only'),
          synced: (timestamp: number) =>
            tr('Synced {time}', { time: formatCompactTime(timestamp) }),
          readOnly: (computer: string) => tr('{computer} is offline', { computer }),
          pendingApprovals: tr('Pending approvals'),
          user: tr('You'),
          assistant: tr('Assistant'),
          connect: tr('Connect'),
          projects: tr('Projects'),
          sessions: tr('Conversations'),
          search: tr('Search…'),
          clear: tr('Clear'),
          clearSearch: tr('Clear search'),
          next: tr('Load more'),
          empty: tr('No offline chats found.'),
          tooLarge: tr('This content is too large to view offline. Open the live chat.'),
          loadFailed: tr('Could not load offline conversations.'),
        })}
      />
    </View>
  );
}
