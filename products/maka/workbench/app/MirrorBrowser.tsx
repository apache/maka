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

import { openUrl, Text, View, type JSX } from 'nsh';
import {
  DisclosureChevron,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { MirrorBrowser as Browser } from '../../../../plugins/shared/MirrorBrowser';
import { formatCompactTime, type ServerUiTheme } from '../../../../plugins/shared/makaServer';
import { Icon } from './Icon';
import { tr } from './locale';
import { MarkdownBody } from './MarkdownBody';
import { InteractionAction } from './InteractionComposer';
import { readMirror } from './rootClient';
import type { RootInfo, ScopedSessionRef } from './scopedRoots';
import { errorText, renderText } from './text';

function desktopServerTheme(): ServerUiTheme<JSX.Element> {
  const t = useResolvedTheme();
  const c = t.colors;
  const fg = t.surfaces.panel.foregrounds;
  const terminal = t.terminal;
  return {
    colors: {
      action: c.action,
      onAction: c.onAction,
      actionHover: c.actionHover,
      accent: c.accent,
      accentText: fg.accentText,
      card: t.surfaces.inline.background,
      field: t.surfaces.panel.background,
      raised: c.raised,
      pressed: c.pressed,
      line: c.line,
      text: fg.text,
      secondary: fg.secondary,
      muted: fg.muted,
      danger: resolveSurfaceStatusForeground(t, 'panel', 'danger'),
      warning: resolveSurfaceStatusForeground(t, 'panel', 'warning'),
    },
    radius: (n) => (terminal ? 0 : lookRadius(t.look, n)),
    lineWidth: terminal ? 0 : t.geometry.lineWidth,
    type: {
      title: {
        fontSize: FONT_SIZES.title,
        lineHeight: terminal ? 16 : 24,
        fontWeight: FONT_WEIGHTS.medium,
      },
      body: {
        fontSize: FONT_SIZES.body,
        lineHeight: terminal ? 16 : 24,
      },
      secondary: {
        fontSize: FONT_SIZES.secondary,
        lineHeight: terminal ? 16 : 20,
      },
      caption: {
        fontSize: FONT_SIZES.small,
        lineHeight: terminal ? 16 : 16,
      },
      section: {
        fontSize: FONT_SIZES.secondary,
        lineHeight: 20,
        fontWeight: FONT_WEIGHTS.regular,
      },
    },
    chevron: (open) => (
      <DisclosureChevron
        open={open}
        color={useResolvedTheme().surfaces.panel.foregrounds.secondary}
      />
    ),
  };
}

function serverConnectionError(kind: string | null | undefined): string | undefined {
  switch (kind) {
    case 'localAccessBlocked':
      return tr('This computer has blocked this device.');
    case 'accessDenied':
      return tr('Access denied.');
    case 'serverRevoked':
      return tr('Server revoked access.');
    case 'serverNotAuthorized':
      return tr('This device is not authorized by Server.');
    case 'timedOut':
      return tr('Connection timed out.');
    case 'handshakeFailed':
      return tr('Host session handshake failed.');
    case 'noNativeRoute':
      return tr('Online on Maka Server, waiting for a relay route.');
    case 'unknown':
      return tr('Could not connect.');
  }
}

export function MirrorBrowser(props: {
  root?: RootInfo;
  selection(): ScopedSessionRef | null;
  open(ref: ScopedSessionRef): void;
  local?(): void;
  name?(id: string): string;
  search?: boolean;
  embedded?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const titleStyle = () => ({
    fontSize: FONT_SIZES.title,
    lineHeight: theme().terminal ? 16 : 24,
    fontWeight: FONT_WEIGHTS.medium,
  });
  const failure = () => serverConnectionError(props.root?.serverConnectFailure);
  return (
    <If
      when={props.search || props.root?.mirrored}
      else={
        <View
          style={{
            flex: 1,
            minHeight: 0,
            alignItems: 'center',
            justifyContent: 'center',
            padding: 24,
            gap: 16,
          }}
        >
          <Icon name="warning" size={18} color={theme().surfaces.panel.foregrounds.muted} />
          <View style={{ alignItems: 'center', gap: 4, maxWidth: 360 }}>
            <If when={props.root?.name}>
              <Text
                style={{
                  ...titleStyle(),
                  color: theme().surfaces.panel.foregrounds.text,
                  textAlign: 'center',
                }}
              >
                {props.root!.name}
              </Text>
            </If>
            <Text
              class={theme().terminal ? undefined : 'text-pretty'}
              style={{
                ...bodyStyle(),
                color: theme().surfaces.panel.foregrounds.secondary,
                textAlign: 'center',
              }}
            >
              {failure() ?? tr('The computer is unavailable.')}
            </Text>
          </View>
          <If when={props.local}>
            <InteractionAction label={tr('This computer')} onPress={props.local!} />
          </If>
        </View>
      }
    >
      <If when={!props.search && failure()}>
        <Text
          style={{
            ...bodyStyle(),
            color: resolveSurfaceStatusForeground(theme(), 'panel', 'warning'),
            padding: 8,
            textAlign: 'center',
          }}
        >
          {failure()}
        </Text>
      </If>
      <Browser
        read={readMirror}
        session={props.selection}
        rootId={props.root?.rootId}
        open={props.open}
        theme={desktopServerTheme}
        embedded={props.embedded}
        renderMarkdown={(body, message) => (
          <MarkdownBody
            row={() => ({
              key: message.messageId,
              messageId: message.messageId,
              field: 'text',
              role: message.role,
              text: body,
              prefix: true,
              totalBytes: body.length,
            })}
            text={() => body}
            sourceId={message.messageId}
            sessionId={props.selection()?.sessionId ?? message.messageId}
            interactiveBlocks={false}
            openLink={async (target) => {
              if (/^https?:\/\//i.test(target)) await openUrl(target);
            }}
            userScroll={() => {}}
          />
        )}
        formatError={(cause) =>
          renderText(errorText(cause, 'Could not load offline conversations.'))
        }
        hostName={(id) => props.name?.(id) ?? props.root?.name ?? id}
        labels={() => ({
          title: (searching: boolean) =>
            props.search || searching ? tr('Search across computers') : tr('Maka Server'),
          offline: tr('Offline mirror · Read only'),
          synced: (timestamp: number) =>
            tr('Synced {time}', { time: formatCompactTime(timestamp) }),
          readOnly: (computer: string) => tr('{computer} is offline', { computer }),
          pendingApprovals: tr('Pending approvals'),
          user: tr('You'),
          assistant: tr('Assistant'),
          projects: tr('Projects'),
          sessions: tr('Conversations'),
          search: tr('Search…'),
          clear: tr('Clear'),
          clearSearch: tr('Clear search'),
          next: tr('Load more'),
          empty: tr('No mirrored conversations found.'),
          tooLarge: tr(
            'A message exceeds the mirror page limit. Open the live conversation to read it.',
          ),
          loadFailed: tr('Could not load offline conversations.'),
        })}
      />
    </If>
  );
}
