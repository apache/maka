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
import {
  activeHostInfo,
  connectSavedHost,
  dismissDisconnectNotice,
  hostConnectionProgress,
  hostConnectionState,
  hostConnectionErrorDetail,
  hostDisconnectNotice,
} from '../state/hostPool';
import { spacing, type } from '../theme/tokens';
import { BannerNotice } from './BannerNotice';
import { ConnectionProgress } from './ConnectionProgress';
import { ShimmerText } from './ThinkingMark';

type SyncStatus = { kind: 'idle' | 'syncing' } | { kind: 'failed'; error?: string };

export function HostListNotices(props: {
  hosts: SavedHostItem[];
  sync: (rootId: string) => SyncStatus;
  syncErrorTitle: string;
  onRetry: (rootId: string) => void;
  showSyncProgress: boolean;
  showDisconnects?: boolean;
}) {
  return (
    <Each of={props.hosts} key={(host) => host.rootId}>
      {(host) => {
        const rootId = host().rootId;
        const name = () => (props.hosts.length > 1 ? host().hostName : undefined);
        const progress = () => hostConnectionProgress(rootId);
        const state = () => hostConnectionState(rootId);
        const disconnect = () => (props.showDisconnects ? hostDisconnectNotice(rootId) : undefined);
        const sync = () => props.sync(rootId);
        const error = () => {
          const connection = state();
          return connection.status === 'error' && connection.error !== disconnect()
            ? hostConnectionErrorDetail(connection.error, host().mirrored === true)
            : undefined;
        };
        const showOfflineNotice = () => {
          if (progress()) return false;
          const connection = state();
          return (
            connection.status !== 'connected' &&
            !(
              host().mirrored &&
              connection.status === 'offline' &&
              connection.autoReconnect !== false
            )
          );
        };
        const syncError = () => {
          const status = sync();
          return status.kind === 'failed' ? status.error : undefined;
        };
        const reconnect = () => void connectSavedHost(rootId);
        return (
          <>
            <If when={progress()}>
              {(phase) => (
                <SourceProgress hostName={name()}>
                  <ConnectionProgress kind={phase()} />
                </SourceProgress>
              )}
            </If>
            <If when={disconnect()}>
              {(reason) => (
                <BannerNotice
                  tone="warning"
                  title={tr('Computer disconnected')}
                  source={name()}
                  detail={hostConnectionErrorDetail(reason(), host().mirrored === true)}
                  onDismiss={() => dismissDisconnectNotice(rootId)}
                />
              )}
            </If>
            <If when={showOfflineNotice()}>
              <BannerNotice
                tone="warning"
                title={tr('{name} is offline', { name: host().hostName })}
                detail={error()}
                actionLabel={tr('Reconnect')}
                onAction={reconnect}
              />
            </If>
            <If when={state().status === 'connected' && !hasAgentEndpoint(activeHostInfo(rootId))}>
              <BannerNotice
                title={tr('{name} · Online', { name: host().hostName })}
                detail={tr(
                  'This computer is connected, and Agent conversations are not enabled on it.',
                )}
              />
            </If>
            <If when={props.showSyncProgress && sync().kind === 'syncing'}>
              <SourceProgress hostName={name()}>
                <ShimmerText text={tr('Syncing…')} style={type.footnote} />
              </SourceProgress>
            </If>
            <If when={sync().kind === 'failed'}>
              <BannerNotice
                tone="warning"
                title={props.syncErrorTitle}
                source={name()}
                detail={syncError()}
                actionLabel={tr('Retry')}
                onAction={() => props.onRetry(rootId)}
              />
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
