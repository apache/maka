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

import { openUrl, safeAreaInsets, Scroll, token, View, type JSX } from 'nsh';
import { NavPage, TextView } from 'nsh/base';
import { MirrorBrowser } from '../../../../../plugins/shared/MirrorBrowser';
import { ServerEnrollmentForm } from '../../../../../plugins/shared/ServerEnrollmentForm';
import {
  formatCompactTime,
  type ServerInvite,
  type ServerUiTheme,
  type SessionRef,
} from '../../../../../plugins/shared/makaServer';
import { readMirror } from '../bridge';
import { tr } from '../locale';
import {
  configureServer,
  connectSavedHost,
  hostById,
  hostConnectionState,
} from '../state/hostPool';
import { spacing, type } from '../theme/tokens';
import { ActionButton, Icon } from '../ui';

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
      muted: token('tertiary-foreground'),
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

export function ServerEnrollmentScreen(props: {
  invitation?: ServerInvite;
  scan?(): void;
  close(): void;
}) {
  const insets = safeAreaInsets();
  return (
    <NavPage title={tr('Maka Server')} hidesBottomBarWhenPushed>
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{ padding: 16, paddingBottom: Math.max(insets().bottom, 16) + 16 }}
      >
        <ServerEnrollmentForm
          theme={iosServerTheme}
          deviceName="Maka iPhone"
          invitation={props.invitation}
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
            join: tr('Join Maka Server'),
            joining: tr('Connecting…'),
            joinFailed: tr('Could not join Maka Server.'),
          })}
          enroll={async (input) => {
            await configureServer(input);
            props.close();
          }}
          renderActions={(action) => (
            <ActionButton
              title={action.label}
              accessibilityLabel={action.accessibilityLabel}
              variant="primary"
              disabled={action.disabled}
              onPress={action.submit}
            />
          )}
        />
      </Scroll>
    </NavPage>
  );
}

export function ServerMirror(props: {
  rootId?: string;
  session(): SessionRef | null;
  open(ref: SessionRef): void;
}) {
  const insets = safeAreaInsets();
  const isManuallyDisconnected = () => {
    const id = props.session()?.rootId ?? props.rootId;
    if (!id) return false;
    const state = hostConnectionState(id);
    return (
      (state.status === 'offline' || state.status === 'error') && state.autoReconnect === false
    );
  };
  return (
    <View
      style={{
        flex: 1,
        backgroundColor: token('canvas'),
        paddingBottom: insets().bottom,
      }}
    >
      <MirrorBrowser
        read={readMirror}
        session={props.session}
        rootId={props.rootId}
        open={props.open}
        connect={isManuallyDisconnected() ? (id) => void connectSavedHost(id) : undefined}
        theme={() => iosServerTheme('canvas')}
        renderMarkdown={(body) => (
          <TextView
            markdown={body}
            classes={{ codeBlockHeader: 'px-3 text-foreground' }}
            selectable
            styles={{
              paragraph: {
                color: token('foreground'),
                fontSize: type.body.fontSize,
                lineHeight: 24,
              },
            }}
            onLinkPress={({ url }) => void openUrl(url)}
          />
        )}
        formatError={(cause) =>
          cause instanceof Error && cause.message.trim()
            ? cause.message
            : tr('Could not load offline conversations.')
        }
        hostName={(id) => hostById(id)?.hostName ?? id}
        labels={() => ({
          title: tr('Maka Server'),
          offline: tr('Offline mirror · Read only'),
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
          back: tr('Back'),
          empty: tr('No mirrored conversations found.'),
          tooLarge: tr(
            'A message exceeds the mirror page limit. Open the live conversation to read it.',
          ),
          loadFailed: tr('Could not load offline conversations.'),
        })}
      />
    </View>
  );
}
