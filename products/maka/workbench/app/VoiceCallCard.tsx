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
import { computed, effect, signal, Text, View, untracked } from 'nsh';
import type { VoiceLine, VoiceCall } from './bakaTranscriptCore';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  Button,
  C,
  radius,
  bodyTextStyle,
  captionTextStyle,
  quietHoverStyle,
  quietActiveStyle,
  singleLineText,
} from './ui';

function duration(call: VoiceCall) {
  if (call.endedAt == null) return '';
  const seconds = Math.max(0, Math.floor((call.endedAt - call.startedAt) / 1000));
  return '  ·  ' + Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
}

export function VoiceCallCard(props: {
  call: () => VoiceCall;
  load: (id: string, after: number) => Promise<VoiceLine[]>;
}) {
  const expanded = signal(false);
  const lines = signal<VoiceLine[]>([]);
  const loading = signal(false);
  const error = signal('');
  const more = computed(() => lines().length < props.call().count);
  async function load() {
    if (loading() || !more()) return;
    loading.set(true);
    error.set('');
    try {
      const page = await props.load(props.call().callId, lines().at(-1)?.sequence ?? 0);
      lines.set([...lines(), ...page]);
    } catch (reason) {
      error.set(String(reason));
    } finally {
      loading.set(false);
    }
  }
  effect(() => {
    const count = props.call().count;
    if (expanded() && count > 0) untracked(() => void load());
  });
  return (
    <View
      style={{ backgroundColor: C.card, borderRadius: radius(12), padding: 4, marginVertical: 4 }}
    >
      <Button
        accessibilityLabel={tr('Voice call')}
        onPress={() => expanded.set(!expanded())}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          minHeight: 36,
          paddingHorizontal: 12,
          gap: 8,
          borderRadius: radius(8),
        }}
      >
        <Icon name="mic" size={16} color={C.secondary} />
        <Text style={{ ...bodyTextStyle, ...singleLineText, color: C.text }}>
          {tr('Voice call')}
        </Text>
        <Text
          style={{
            ...captionTextStyle,
            ...singleLineText,
            minWidth: 0,
            flex: 1,
            fontFamily: 'monospace',
            color: C.secondary,
          }}
        >
          {tr('messageExport.cardMessageCount', { count: props.call().count }) +
            duration(props.call())}
        </Text>
        <Icon name={expanded() ? 'up' : 'down'} size={14} color={C.secondary} />
      </Button>
      <If when={expanded()}>
        <View style={{ paddingHorizontal: 12, paddingTop: 8, paddingBottom: 12, gap: 12 }}>
          <Each of={lines()} key={(line) => String(line.sequence)}>
            {(line) => (
              <View style={{ gap: 4 }}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {line().speaker === 'user' ? tr('You') : 'Baka'}
                </Text>
                <Text style={{ ...bodyTextStyle, color: C.text }}>
                  {line().text}
                  {line().interrupted ? '…' : ''}
                </Text>
              </View>
            )}
          </Each>
          <If when={error()}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>{error()}</Text>
          </If>
          <If when={more()}>
            <Button
              onPress={() => void load()}
              disabled={loading()}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              style={{ padding: 8, borderRadius: radius(8) }}
            >
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {loading() ? tr('Loading…') : tr('Load more messages')}
              </Text>
            </Button>
          </If>
        </View>
      </If>
    </View>
  );
}
