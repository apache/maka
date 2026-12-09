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
  Canvas,
  cleanup,
  createAnimatedValue,
  Easing,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
  type CanvasProps,
  type ViewRef,
} from 'nsh';
import { FadingText } from './Loading';
import { currentLocale, tr } from './locale';
import { dayKey } from './timelineMarksCore';
import { C, captionTextStyle, durations, easeOut, radius, stateLayer } from './ui';

/** Today: the time, with the full form on hover. Other days: date, weekday and time. */
export function dayLabel(at: number, todayKey: string): DayLabel {
  const day = new Date(at);
  const time = day.toLocaleTimeString(currentLocale(), { hour: '2-digit', minute: '2-digit' });
  const date = day.toLocaleDateString(currentLocale(), {
    month: 'short',
    day: 'numeric',
    ...(day.getFullYear() === new Date().getFullYear() ? {} : { year: 'numeric' }),
  });
  const weekday = day.toLocaleDateString(currentLocale(), { weekday: 'long' });
  return {
    short: dayKey(at) === todayKey ? time : null,
    long: `${date} ${weekday} ${time}`,
  };
}

/** `short` is set only for today; hovering it shows `long`. */
export type DayLabel = { short: string | null; long: string };

export function DayDivider(props: { label(): DayLabel; tight?: boolean }) {
  const hovered = signal(false);
  const layer = createAnimatedValue(0);
  let row: ViewRef | undefined;
  const hover = (on: boolean) => {
    if (props.label().short === null || hovered() === on) return;
    const still = platform.idiom === 'terminal' || reduceMotion();
    // The chip widens to the full date around its center instead of jumping.
    if (!still)
      row?.animateLayout({ type: 'bezier', bezier: [...easeOut], duration: durations.base });
    hovered.set(on);
    if (still) layer.set(on ? 1 : 0);
    else
      void layer.timing(on ? 1 : 0, {
        duration: durations.fast,
        easing: Easing.bezier(...easeOut),
      });
  };
  cleanup(() => layer.stop());
  return (
    <View
      ref={(view) => {
        row = view;
      }}
      style={{ alignItems: 'center', paddingTop: 8, paddingBottom: props.tight ? 2 : 8 }}
    >
      <View
        onMouseEnter={() => hover(true)}
        onMouseLeave={() => hover(false)}
        style={{
          paddingHorizontal: 10,
          paddingVertical: 3,
          borderRadius: radius(8),
          backgroundColor: stateLayer('quiet'),
          overflow: 'hidden',
        }}
      >
        <View
          style={[
            {
              position: 'absolute',
              left: 0,
              right: 0,
              top: 0,
              bottom: 0,
              backgroundColor: stateLayer('hover'),
              opacity: layer,
            },
            { pointerEvents: 'none' },
          ]}
        />
        <FadingText
          text={(hovered() ? null : props.label().short) ?? props.label().long}
          style={captionTextStyle}
          color={C.muted}
        />
      </View>
    </View>
  );
}

const wave: CanvasProps['draw'] = (cx, { width, height }) => {
  const mid = height / 2;
  cx.lineWidth = 1;
  cx.strokeStyle = C.accent;
  cx.beginPath();
  cx.moveTo(0, mid);
  for (let x = 0; x <= width; x += 1) cx.lineTo(x, mid + Math.sin((x / 8) * Math.PI) * 1.5);
  cx.stroke();
};

/** Marks where the messages that were unread when this visit began start. */
export function NewDivider() {
  if (platform.idiom === 'terminal') {
    const line = { flex: 1, borderTopWidth: 1, borderTopColor: C.accent };
    return (
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 1, paddingVertical: 1 }}>
        <View style={line} />
        <Text style={{ ...captionTextStyle, color: C.accent }}>{tr('New messages divider')}</Text>
        <View style={line} />
      </View>
    );
  }
  const shown = createAnimatedValue(reduceMotion() ? 1 : 0);
  if (!reduceMotion())
    void shown.timing(1, { duration: durations.slow, easing: Easing.bezier(...easeOut) });
  cleanup(() => shown.stop());
  return (
    <View
      accessibilityLabel={tr('New messages divider')}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        paddingVertical: 8,
        opacity: shown,
      }}
    >
      <Canvas accessibilityElementsHidden style={{ flex: 1, height: 6 }} draw={wave} />
      <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('New messages divider')}</Text>
      <Canvas accessibilityElementsHidden style={{ flex: 1, height: 6 }} draw={wave} />
    </View>
  );
}
