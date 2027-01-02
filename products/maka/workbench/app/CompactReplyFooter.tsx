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

import { cleanup, signal, computed, Text, View, type JSX } from 'nsh';
import { formatDuration } from './duration';
import { messageDateTime, messageTime } from './localDayClock';
import { tr } from './locale';
import { isValidMessageTimestamp } from './messageTimeCore';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import type { replyMetrics } from './replyDetails';
import { FONT_SIZES, IconButton, Tooltip, useResolvedTheme } from '@maka-agent/ui';

// The 16 pt copy glyph is centered in a 24 pt target and inset within its icon.
export const compactCopyInset = -3;

export function CompactReplyFooter(props: {
  copy: JSX.Element;
  extra?: JSX.Element;
  at?: number;
  metrics(): ReturnType<typeof replyMetrics>;
}) {
  const theme = () => useResolvedTheme();
  const details = computed(() => {
    const { elapsed, name } = props.metrics();
    const at = props.at;
    return [
      isValidMessageTimestamp(at) ? messageTime(at) : '',
      elapsed == null ? '' : formatDuration(elapsed, 'tenths'),
      name,
    ]
      .filter(Boolean)
      .join(' · ');
  });
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 5,
        minHeight: 24,
        maxWidth: '100%',
        minWidth: 0,
      }}
    >
      {props.copy}
      {props.extra}
      <If when={details()}>
        <Text
          tooltip={
            <Tooltip
              content={isValidMessageTimestamp(props.at) ? messageDateTime(props.at) : undefined}
            />
          }
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            color: theme().colors.muted,
            flexShrink: 1,
            fontVariant: ['tabular-nums'],
          }}
        >
          {details()}
        </Text>
      </If>
    </View>
  );
}

export function LocalMessageCopy(props: { text(): string; user?: boolean }) {
  const copied = signal(false);
  let alive = true;
  let resetTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    alive = false;
    if (resetTimer !== null) clearTimeout(resetTimer);
  });
  const copy = async () => {
    try {
      await writeClipboardText(props.text());
      if (alive) {
        copied.set(true);
        if (resetTimer !== null) clearTimeout(resetTimer);
        resetTimer = setTimeout(() => {
          resetTimer = null;
          if (alive) copied.set(false);
        }, 1500);
      }
    } catch (reason) {
      if (alive) {
        copied.set(false);
        reportClipboardError(reason);
      }
    }
  };
  return (
    <IconButton
      size="sm"
      label={props.user ? tr('Copy user message') : tr('Copy message')}
      tooltip={copied() ? tr('Copied') : undefined}
      icon={copied() ? 'check' : 'copy'}
      onPress={() => void copy()}
    />
  );
}
