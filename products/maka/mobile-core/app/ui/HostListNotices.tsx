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

import { Text, View, token, type JSX } from 'nsh';
import { hasAgentEndpoint, type SavedHostItem } from '../bridge';
import { tr } from '../locale';
import type { HostSyncStatus } from '../state/hostNotices';
import {
  activeHostInfo,
  connectSavedHost,
  hostConnectionProgress,
  hostStatusText,
  isHostConnected,
  manualHostConnection,
} from '../state/hostPool';
import { spacing, type } from '../theme/tokens';
import { BannerNotice, type NoticeTone } from './BannerNotice';
import { ShimmerText } from './ThinkingMark';

type Notice = {
  title: string;
  source?: string;
  detail: string;
  tone: NoticeTone;
  actionLabel?: string;
  actionDisabled?: boolean;
  onAction?: () => void;
};

export function HostListNotices(props: {
  hosts: SavedHostItem[];
  sync: (rootId: string) => HostSyncStatus;
  syncErrorTitle: string;
  onRetry: (rootId: string) => void;
  showSyncProgress: boolean;
}) {
  return (
    <Each of={props.hosts} key={(host) => host.rootId}>
      {(host) => {
        const rootId = host().rootId;
        const name = () => (props.hosts.length > 1 ? host().hostName : undefined);
        const reconnect = () => void connectSavedHost(rootId);
        const notice = (): Notice | undefined => {
          const progress = hostConnectionProgress(rootId);
          if (progress || manualHostConnection(rootId)) {
            return {
              title: progress
                ? hostStatusText(rootId)
                : tr('{name} is offline', { name: host().hostName }),
              source: name(),
              detail: progress
                ? tr('Previously loaded chats remain visible.')
                : tr('Check the connection and try again.'),
              tone: 'warning',
              actionLabel: progress ? tr('Reconnecting…') : tr('Connect'),
              actionDisabled: !!progress,
              onAction: reconnect,
            };
          }
          const sync = props.sync(rootId);
          if (sync.kind === 'failed') {
            return {
              title: props.syncErrorTitle,
              source: name(),
              detail: tr('Previously loaded chats remain visible.'),
              tone: 'warning',
              actionLabel: tr('Retry'),
              onAction: () => props.onRetry(rootId),
            };
          }
          if (isHostConnected(rootId) && !hasAgentEndpoint(activeHostInfo(rootId))) {
            return {
              title: tr('{name} · Online', { name: host().hostName }),
              detail: tr(
                'This computer is connected, and Agent conversations are not enabled on it.',
              ),
              tone: 'info',
            };
          }
        };
        return (
          <>
            <If when={notice()}>
              {(current) => (
                <BannerNotice
                  tone={current().tone}
                  title={current().title}
                  source={current().source}
                  detail={current().detail}
                  actionLabel={current().actionLabel}
                  actionDisabled={current().actionDisabled}
                  onAction={current().onAction}
                />
              )}
            </If>
            <If when={!notice() && props.showSyncProgress && props.sync(rootId).kind === 'syncing'}>
              <SourceProgress hostName={name()}>
                <ShimmerText text={tr('Syncing…')} style={type.footnote} />
              </SourceProgress>
            </If>
          </>
        );
      }}
    </Each>
  );
}

function SourceProgress(props: { hostName?: string; children: JSX.Element }) {
  return (
    <View
      style={{
        flexDirection: 'row',
        gap: 8,
        paddingHorizontal: spacing.pageX,
        marginBottom: 12,
      }}
    >
      <If when={props.hostName}>
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>{props.hostName}</Text>
      </If>
      {props.children}
    </View>
  );
}
