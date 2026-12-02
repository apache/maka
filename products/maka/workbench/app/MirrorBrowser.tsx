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

import { openUrl, platform, Text, View, type JSX } from 'nsh';
import { MirrorBrowser as Browser } from '../../../../plugins/shared/MirrorBrowser';
import { ServerEnrollmentForm } from '../../../../plugins/shared/ServerEnrollmentForm';
import { formatCompactTime, type ServerUiTheme } from '../../../../plugins/shared/makaServer';
import {
  C,
  bodyTextStyle,
  DisclosureChevron,
  fontSizes,
  fontWeights,
  lineWidth,
  menuDetailTextStyle,
  radius,
  secondaryTextStyle,
  titleTextStyle,
} from './ui';
import { Icon } from './Icon';
import { tr } from './locale';
import { MarkdownBody } from './MarkdownBody';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { InteractionAction } from './InteractionComposer';
import { enrollServer, readMirror } from './rootClient';
import type { RootInfo, ScopedSessionRef } from './scopedRoots';
import { errorText, renderText } from './text';

function desktopServerTheme(): ServerUiTheme<JSX.Element> {
  const terminal = platform.idiom === 'terminal';
  return {
    colors: {
      action: C.action,
      onAction: C.onAction,
      actionHover: C.actionHover,
      accent: C.accent,
      accentText: C.accentText,
      card: C.card,
      field: C.background,
      raised: C.raised,
      pressed: C.pressed,
      line: C.line,
      text: C.text,
      secondary: C.secondary,
      muted: C.muted,
      danger: C.danger,
      warning: C.warning,
    },
    radius: (n) => (terminal ? 0 : radius(n)),
    lineWidth: terminal ? 0 : lineWidth(),
    type: {
      title: titleTextStyle,
      body: bodyTextStyle,
      secondary: secondaryTextStyle,
      caption: menuDetailTextStyle,
      section: {
        fontSize: fontSizes.secondary,
        lineHeight: 20,
        fontWeight: fontWeights.regular,
      },
    },
    chevron: (open) => <DisclosureChevron open={open} color={C.secondary} />,
  };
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
          <Icon name="warning" size={18} color={C.muted} />
          <View style={{ alignItems: 'center', gap: 4, maxWidth: 360 }}>
            <If when={props.root?.name}>
              <Text style={{ ...titleTextStyle, color: C.text, textAlign: 'center' }}>
                {props.root!.name}
              </Text>
            </If>
            <Text style={{ ...bodyTextStyle, color: C.secondary, textAlign: 'center' }}>
              {tr('The computer is unavailable.')}
            </Text>
          </View>
          <If when={props.local}>
            <InteractionAction label={tr('This computer')} onPress={props.local!} />
          </If>
        </View>
      }
    >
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
          title: props.search ? tr('Search across computers') : tr('Maka Server'),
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
          back: tr('Back'),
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

export function MakaServerDialog(props: { close(): void; joined(): Promise<void> }) {
  return (
    <ModalDialog size="form" onCancel={props.close}>
      <DialogHeader title={tr('Maka Server')} />
      <ServerEnrollmentForm
        theme={desktopServerTheme}
        deviceName="Maka Workbench"
        formatError={(cause) => renderText(errorText(cause, 'Could not join Maka Server.'))}
        labels={() => ({
          link: tr('Paste invitation link'),
          manual: tr('Manual setup'),
          invalidLink: tr('Enter a valid Maka Server invitation link.'),
          url: tr('Maka Server URL'),
          invite: tr('Server invite token'),
          pin: tr('Certificate SHA-256 (optional)'),
          fingerprint: tr('Certificate fingerprint'),
          join: tr('Join Maka Server'),
          joining: tr('Connecting…'),
          joinFailed: tr('Could not join Maka Server.'),
        })}
        enroll={async (input) => {
          await enrollServer(input);
          await props.joined();
          props.close();
        }}
        renderActions={(action) => (
          <DialogFooter>
            <InteractionAction label={tr('Cancel')} disabled={action.busy} onPress={props.close} />
            <InteractionAction
              label={action.label}
              accessibilityLabel={action.accessibilityLabel}
              primary
              disabled={action.disabled}
              onPress={action.submit}
            />
          </DialogFooter>
        )}
      />
    </ModalDialog>
  );
}
