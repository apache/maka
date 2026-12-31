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

import { Text, View } from 'nsh';
import { Icon } from './Icon';
import { tr } from './locale';
import { openRoomJoin } from './roomInviteNavigation';
import type { SpecMarkdownSegment } from './spec/session';
import {
  Button,
  FONT_SIZES,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

const uri = /maka:\/\/room-invite\/v1\?payload=[\w-]+/.source;
export const roomInvitation = new RegExp(String.raw`\[[^\[\]\n]*\]\((${uri})\)|(${uri})`, 'g');
const only = new RegExp(String.raw`^\s*(?:${roomInvitation.source})\s*$`);
export const isInvitationOnly = (text: string) => only.test(text);

type Invitation = { kind: 'invitation'; key: string; uri: string; end: number };

export function withRoomInvitations(
  segments: readonly SpecMarkdownSegment[],
): readonly (SpecMarkdownSegment | Invitation)[] {
  return segments.flatMap<SpecMarkdownSegment | Invitation>((seg) => {
    if (seg.kind !== 'markdown' || !seg.text.includes('maka://room-invite/v1?')) return [seg];
    const parts: (SpecMarkdownSegment | Invitation)[] = [];
    let start = 0;
    const textUntil = (end: number) => {
      const text = seg.text.slice(start, end);
      if (text.trim())
        parts.push({
          kind: 'markdown',
          key: seg.key + ':' + start,
          start: seg.start + start,
          text,
        });
    };
    for (const match of seg.text.matchAll(roomInvitation)) {
      textUntil(match.index);
      start = match.index + match[0].length;
      parts.push({
        kind: 'invitation',
        key: seg.key + ':invite:' + match.index,
        uri: match[1] ?? match[2]!,
        end: seg.start + start,
      });
    }
    textUntil(seg.text.length);
    return parts;
  });
}

export function RoomInviteCard(props: { uri: string }) {
  const theme = () => useResolvedTheme();
  const cardTone = (role: 'accentText' | 'secondary') => {
    const t = theme();
    const restBg = t.colors.raised;
    const panelBg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors[role],
      [
        restBg,
        resolveOpaqueLayer(t.states.hover, panelBg),
        resolveOpaqueLayer(t.states.press, panelBg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <Button
      emphasis="bare"
      accessibilityLabel={tr('Join room')}
      onPress={() => openRoomJoin(props.uri)}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-start',
        gap: 12,
        padding: 12,
        borderRadius: resolveThemeNominalRadius(theme(), 12),
        borderColor: theme().colors.line,
        borderWidth: theme().geometry.lineWidth,
        backgroundColor: theme().colors.raised,
        maxWidth: 320,
      }}
      hoverStyle={{ backgroundColor: theme().states.hover }}
      activeStyle={{ backgroundColor: theme().states.press }}
    >
      <Icon name="rooms" size={22} color={cardTone('accentText')} />
      <View style={{ flex: 1, gap: 3 }}>
        <Text
          style={{
            fontSize: FONT_SIZES.body,
            lineHeight: theme().terminal ? 16 : 20,
            color: theme().colors.text,
          }}
        >
          {tr('Room invitation')}
        </Text>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: cardTone('accentText') }}>
          {tr('Join room')}
        </Text>
      </View>
      <Icon name="right" size={16} color={cardTone('secondary')} />
    </Button>
  );
}
