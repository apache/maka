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
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type CanvasProps,
  type ViewRef,
} from 'nsh';
import { FadingText } from './Loading';
import { currentDaySnapshot } from './localDayClock';
import { currentLocale, tr } from './locale';
import { formatDayDividerLabel, type DayDividerLabel } from './messageTimeCore.ts';
import {
  FONT_SIZES,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

const DAY_DIVIDER_EASE = [0.16, 1, 0.3, 1] as const;

/** Today: the time, with the full form on hover. Other days: date, weekday and time. */
export function dayLabel(at: number): DayLabel {
  const { now, timeZone, hourCycle } = currentDaySnapshot();
  return formatDayDividerLabel(at, now, {
    locale: currentLocale(),
    timeZone,
    hourCycle,
  });
}

/** `short` is set only for today; hovering it shows `long`. */
export type DayLabel = DayDividerLabel;

export function DayDivider(props: { label(): DayLabel; tight?: boolean }) {
  const theme = () => useResolvedTheme();
  const hovered = signal(false);
  const layer = createAnimatedValue(0);
  let row: ViewRef | undefined;
  const setHover = (on: boolean) => {
    if (untracked(hovered) === on) return;
    const t = theme();
    const still = t.terminal || t.reducedMotion || reduceMotion();
    // The chip widens to the full date around its center instead of jumping.
    if (!still)
      row?.animateLayout({
        type: 'bezier',
        bezier: [...DAY_DIVIDER_EASE],
        duration: t.motion.hoverOut,
      });
    hovered.set(on);
    if (still) layer.set(on ? 1 : 0);
    else
      void layer.timing(on ? 1 : 0, {
        duration: t.motion.release,
        easing: Easing.bezier(...DAY_DIVIDER_EASE),
      });
  };
  const hover = (on: boolean) => {
    if (on && props.label().short === null) return;
    setHover(on);
  };
  effect(() => {
    if (props.label().short === null && untracked(hovered)) {
      setHover(false);
    }
  });
  cleanup(() => layer.stop());
  const chipFg = () => {
    const t = theme();
    const panelBg = t.surfaces.panel.background;
    const restBg = resolveOpaqueLayer(t.states.quiet, panelBg);
    const hoverBg = resolveOpaqueLayer(t.states.hover, restBg);
    return resolveReadableToneAcross(t.colors.muted, [restBg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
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
          borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
          backgroundColor: theme().states.quiet,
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
              backgroundColor: theme().states.hover,
              opacity: layer,
            },
            { pointerEvents: 'none' },
          ]}
        />
        <FadingText
          text={(hovered() ? null : props.label().short) ?? props.label().long}
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            fontVariant: ['tabular-nums'],
          }}
          color={chipFg()}
        />
      </View>
    </View>
  );
}

/** Marks where the messages that were unread when this visit began start. */
export function NewDivider() {
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  if (platform.idiom === 'terminal') {
    const accentFg = () => {
      const t = theme();
      return resolveReadableToneAcross(t.colors.accentText, [t.surfaces.panel.background], {
        dark: t.dark,
        highContrast: t.highContrast,
      });
    };
    const lineStyle = () => ({
      flex: 1,
      borderTopWidth: 1,
      borderTopColor: theme().colors.accent,
    });
    return (
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 1, paddingVertical: 1 }}>
        <View style={lineStyle()} />
        <Text style={{ ...captionStyle(), color: accentFg() }}>{tr('New messages divider')}</Text>
        <View style={lineStyle()} />
      </View>
    );
  }
  const wave: CanvasProps['draw'] = (cx, { width, height }) => {
    const mid = height / 2;
    cx.lineWidth = 1;
    cx.strokeStyle = theme().colors.accent;
    cx.beginPath();
    cx.moveTo(0, mid);
    for (let x = 0; x <= width; x += 1) cx.lineTo(x, mid + Math.sin((x / 8) * Math.PI) * 1.5);
    cx.stroke();
  };
  const shown = createAnimatedValue(reduceMotion() ? 1 : 0);
  if (!reduceMotion())
    void shown.timing(1, {
      duration: theme().motion.panelEnter,
      easing: Easing.bezier(...DAY_DIVIDER_EASE),
    });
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
      <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
        {tr('New messages divider')}
      </Text>
      <Canvas accessibilityElementsHidden style={{ flex: 1, height: 6 }} draw={wave} />
    </View>
  );
}
