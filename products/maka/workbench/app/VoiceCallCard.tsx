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
  FONT_SIZES,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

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
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 22,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const secondaryOnGroupHover = () => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.group.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.group.states.press, bg);
    return resolveReadableToneAcross(t.colors.secondary, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  effect(() => {
    const count = props.call().count;
    if (expanded() && count > 0) untracked(() => void load());
  });
  return (
    <View
      style={{
        backgroundColor: theme().surfaces.group.background,
        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 12),
        padding: 4,
        marginVertical: 4,
      }}
    >
      <Button
        emphasis="bare"
        accessibilityLabel={tr('Voice call')}
        onPress={() => expanded.set(!expanded())}
        hoverStyle={{ backgroundColor: theme().surfaces.group.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.group.states.press }}
        focusStyle={resolveFocusRingStyle(theme())}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          minHeight: 36,
          paddingHorizontal: 12,
          gap: 8,
          borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
        }}
      >
        <Icon name="mic" size={16} color={secondaryOnGroupHover()} />
        <Text style={{ ...bodyStyle(), ...singleLineText, color: theme().colors.text }}>
          {tr('Voice call')}
        </Text>
        <Text
          style={{
            ...captionStyle(),
            ...singleLineText,
            minWidth: 0,
            flex: 1,
            fontFamily: 'monospace',
            fontVariant: ['tabular-nums'],
            color: secondaryOnGroupHover(),
          }}
        >
          {tr('messageExport.cardMessageCount', { count: props.call().count }) +
            duration(props.call())}
        </Text>
        <Icon name={expanded() ? 'up' : 'down'} size={14} color={secondaryOnGroupHover()} />
      </Button>
      <If when={expanded()}>
        <View style={{ paddingHorizontal: 12, paddingTop: 8, paddingBottom: 12, gap: 12 }}>
          <Each of={lines()} key={(line) => String(line.sequence)}>
            {(line) => (
              <View style={{ gap: 4 }}>
                <Text style={{ ...captionStyle(), color: theme().colors.muted }}>
                  {line().speaker === 'user' ? tr('You') : 'Baka'}
                </Text>
                <Text style={{ ...bodyStyle(), color: theme().colors.text }}>
                  {line().text}
                  {line().interrupted ? '…' : ''}
                </Text>
              </View>
            )}
          </Each>
          <If when={error()}>
            <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>{error()}</Text>
          </If>
          <If when={more()}>
            <Button
              emphasis="bare"
              onPress={() => void load()}
              disabled={loading()}
              hoverStyle={{ backgroundColor: theme().surfaces.group.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.group.states.press }}
              focusStyle={resolveFocusRingStyle(theme())}
              style={{
                padding: 8,
                borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
              }}
            >
              <Text style={{ ...captionStyle(), color: secondaryOnGroupHover() }}>
                {loading() ? tr('Loading…') : tr('Load more messages')}
              </Text>
            </Button>
          </If>
        </View>
      </If>
    </View>
  );
}
