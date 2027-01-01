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

import { fontScale, Text, token, View } from 'nsh';
import { tr } from '../../locale';
import {
  connectSavedHost,
  hostById,
  hostConnectionProgress,
  hostConnectionState,
  hostConnectionErrorDetail,
  hostStatusText,
} from '../../state/hostPool';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice } from '../../ui';

export function ComputerTitle(props: { rootId: string; title: string }) {
  const name = () => hostById(props.rootId)?.hostName;
  const twoLines = () =>
    !!name() &&
    (type.headline.lineHeight + type.caption.lineHeight) * fontScale() <= spacing.rowMinHeight;
  const label = () => [props.title, name()].filter(Boolean).join(' · ');
  return (
    <View
      accessible
      role="header"
      accessibilityLabel={label()}
      style={{ flexShrink: 1, minWidth: 0 }}
    >
      <Text
        style={{
          ...type.headline,
          color: token('glass-foreground'),
          textAlign: 'center',
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {twoLines() ? props.title : label()}
      </Text>
      <If when={twoLines()}>
        <Text
          style={{
            ...type.caption,
            color: token('glass-muted'),
            textAlign: 'center',
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {name()}
        </Text>
      </If>
    </View>
  );
}

export function OfflineComputer(props: { compact?: boolean; rootId: string; source?: string }) {
  const host = () => hostById(props.rootId);
  const progress = () => {
    if (hostConnectionProgress(props.rootId)) return hostStatusText(props.rootId);
  };
  const retryable = () => {
    const computer = host();
    return computer && !computer.ephemeral && !progress() ? computer : undefined;
  };
  const detail = () => {
    const state = hostConnectionState(props.rootId);
    return state.status === 'error'
      ? hostConnectionErrorDetail(state.error, state.serverConnectFailure)
      : undefined;
  };
  const reconnect = async () => {
    const computer = retryable();
    if (!computer) return;
    await connectSavedHost(computer.rootId);
  };
  if (props.compact)
    return (
      <View>
        <If when={progress() ?? detail()}>
          {(message) => (
            <BannerNotice tone={progress() ? 'info' : 'destructive'} title={message()} />
          )}
        </If>
        <If when={retryable()}>
          <ActionButton
            title={tr('Reconnect')}
            variant="quiet"
            compact
            minHeight={spacing.rowMinHeight}
            onPress={() => void reconnect()}
          />
        </If>
      </View>
    );
  return (
    <BannerNotice
      source={props.source}
      title={tr('Connection is unavailable')}
      detail={progress() ?? detail()}
      actionLabel={retryable() ? tr('Reconnect') : progress() ? tr('Reconnecting…') : undefined}
      actionDisabled={!retryable()}
      onAction={() => void reconnect()}
    />
  );
}
