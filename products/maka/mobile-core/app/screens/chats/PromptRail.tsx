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

import {
  computed,
  effect,
  screenReaderEnabled,
  signal,
  Text,
  token,
  View,
  windowSize,
  type GestureResponderEvent,
} from 'nsh';
import { formatMessageTime } from '../../../../workbench/app/messageTimeCore';
import { currentLocale, formatCount, tr } from '../../locale';
import { hapticImpact, hapticSelection } from '../../state/preferences';
import { largePhoneText, type } from '../../theme/tokens';
import { glassSurfaceStyle } from '../../ui';
import {
  type DisplayTurn,
  type PromptEntry,
  promptEntries,
  promptAt,
} from '../../state/historyTurns';

export const railTrackWidth = 14;

export function PromptRail(props: {
  shown: boolean;
  turns: readonly DisplayTurn[];
  generation?: number;
  currentRow: number;
  top: number;
  height: number;
  right: number;
  left: number;
  onOpen: () => void;
  onScrub: (active: boolean) => void;
  onJump: (key: string) => void;
}) {
  const entries = computed(() => promptEntries(props.turns, tr('Question')));
  const current = computed(() => promptAt(entries(), props.currentRow));
  const drag = signal<{ x: number; y: number; top: number; entries: PromptEntry[] }>();
  const items = () => drag()?.entries ?? entries();
  const maxHeight = () => props.height * 0.55;
  const ticks = computed(() =>
    Array.from({ length: Math.min(Math.floor(maxHeight() / 8), items().length) }, (_, i) => i),
  );
  const height = () => Math.min(maxHeight(), Math.max(44, ticks().length * 14));
  const y = signal(0);
  const previewHeight = signal(0);
  const previewTop = () =>
    Math.max(
      0,
      Math.min(
        props.height - previewHeight(),
        (props.height - height() - previewHeight()) / 2 + y(),
      ),
    );
  const cancelling = signal(false);
  let scrubbing = false;
  const selected = computed(() =>
    drag() && height() > 0
      ? Math.max(0, Math.min(items().length - 1, Math.floor((y() / height()) * items().length)))
      : current(),
  );
  const active = computed(() =>
    items().length ? Math.floor((selected() * ticks().length) / items().length) : -1,
  );
  const range = () => tr('Loaded questions: {count}', { count: formatCount(items().length) });
  const caption = computed(() => {
    const at = items()[selected()]?.at;
    const clock = at == null ? '' : ' · ' + formatMessageTime(at, at, { locale: currentLocale() });
    return range() + ' · #' + formatCount(selected() + 1) + clock;
  });
  const cancel = () => {
    drag.set(undefined);
    cancelling.set(false);
    scrubbing = false;
    props.onScrub(false);
  };
  effect(() => {
    props.generation;
    props.shown;
    cancel();
  });
  const move = (event: GestureResponderEvent) => {
    const down = drag();
    if (!down) return;
    const dx = Math.abs(event.pageX - down.x);
    const dy = Math.abs(event.pageY - down.y);
    if (event.touches.length > 1 || (!scrubbing && dx > 12 && dx > dy)) return cancel();
    if (dy >= 6) scrubbing = true;
    cancelling.set(dx > 72);
    const previous = selected();
    y.set(event.pageY - down.top);
    if (!cancelling() && selected() !== previous) hapticSelection();
  };
  const release = (event: GestureResponderEvent) => {
    move(event);
    const down = drag();
    if (!down || cancelling()) return cancel();
    const key = down.entries[selected()].key;
    const tap = !scrubbing;
    cancel();
    if (tap) return props.onOpen();
    hapticImpact('light');
    props.onJump(key);
  };
  return (
    <View
      style={{
        position: 'absolute',
        top: props.top,
        height: props.height,
        left: props.left,
        right: props.right,
        alignItems: 'flex-end',
        justifyContent: 'center',
        pointerEvents: 'box-none',
      }}
    >
      <If when={drag()}>
        <View
          accessibilityElementsHidden
          onLayout={({ bounds }) => previewHeight.set(bounds.size.height)}
          style={{
            ...glassSurfaceStyle(14),
            position: 'absolute',
            right: 48,
            top: previewTop(),
            width: Math.min(240, windowSize().width - props.left - props.right - 60),
            paddingHorizontal: 12,
            paddingVertical: 8,
            gap: 4,
            pointerEvents: 'none',
            opacity: cancelling() ? 0.65 : 1,
          }}
        >
          <Text
            maxFontSizeMultiplier={1.4}
            style={{ ...type.caption, fontVariant: ['tabular-nums'], color: token('glass-muted') }}
          >
            {cancelling() ? tr('Cancel') : caption()}
          </Text>
          <Text
            maxFontSizeMultiplier={1.4}
            style={{
              ...type.subheadlineMedium,
              numberOfLines: largePhoneText() ? 3 : 2,
              textOverflow: 'ellipsis',
              color: token('glass-foreground'),
            }}
          >
            {items()[selected()]?.label}
          </Text>
        </View>
      </If>
      <View
        testID="chat-prompt-rail"
        accessible
        role="adjustable"
        accessibilityLabel={tr('Turns')}
        accessibilityValue={{
          text: items()[selected()] ? caption() + ' · ' + items()[selected()].label : range(),
        }}
        accessibilityActions={[{ name: 'increment' }, { name: 'decrement' }, { name: 'activate' }]}
        onAccessibilityAction={({ actionName }) => {
          if (!props.shown) return;
          if (actionName === 'activate') return props.onOpen();
          const next = entries()[current() + (actionName === 'increment' ? 1 : -1)];
          if (next) props.onJump(next.key);
        }}
        onStartShouldSetResponder={(event) => !screenReaderEnabled() && event.touches.length === 1}
        onResponderGrant={(event) => {
          props.onScrub(true);
          y.set(event.locationY);
          drag.set({
            x: event.pageX,
            y: event.pageY,
            top: event.pageY - event.locationY,
            entries: entries(),
          });
          return true;
        }}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={cancel}
        style={{
          width: 44,
          height: height(),
          alignItems: 'flex-end',
        }}
      >
        <View
          accessibilityElementsHidden
          style={{
            pointerEvents: 'none',
            width: railTrackWidth,
            height: '100%',
            justifyContent: 'space-around',
            alignItems: 'flex-end',
            paddingRight: 2,
            opacity: screenReaderEnabled() ? 0 : 1,
            ...(drag() ? glassSurfaceStyle(railTrackWidth / 2) : {}),
          }}
        >
          <Each of={ticks()} key={(i) => i}>
            {(i) => (
              <View
                style={{
                  width: i() === active() ? 9 : 5,
                  height: i() === active() ? 2.5 : 2,
                  borderRadius: 2,
                  backgroundColor: token(i() === active() ? 'glass-accent' : 'muted-foreground'),
                }}
              />
            )}
          </Each>
        </View>
      </View>
    </View>
  );
}
