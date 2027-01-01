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

import { cleanup, createAnimatedValue, effect, reduceMotion, Text, View } from 'nsh';
import { Presence } from 'nsh/base';
import {
  darkBackground,
  FONT_SIZES,
  resolveReadableToneAcross,
  useResolvedTheme,
} from '@maka-agent/ui';
import { tr } from './locale';
import { Icon } from './Icon';

// An image, files and a folder, fanned out as the kinds of things a drop takes.
const fan = [
  { name: 'image', rotate: '-14deg', lift: 0 },
  { name: 'copy', rotate: '0deg', lift: -6 },
  { name: 'folder', rotate: '14deg', lift: 0 },
] as const;

/** Covers the composer card while files dragged from another application are over the conversation. */
export function FileDropHint(props: { radius: number; visible?: boolean }) {
  const theme = () => useResolvedTheme();
  const shown = () => props.visible !== false;
  // The icons rise into place each time a drag arrives.
  const rise = createAnimatedValue(reduceMotion() ? 0 : 10);
  effect(() => {
    if (!shown()) return;
    rise.stop();
    if (reduceMotion() || theme().terminal) {
      rise.set(0);
      return;
    }
    rise.set(10);
    void rise.spring(0, { stiffness: 360, damping: 18 });
  });
  cleanup(() => rise.stop());
  const background = () => {
    const t = theme();
    return t.dark && !t.terminal ? t.colors.pressed : t.colors.raised;
  };
  const accentForeground = () => {
    const t = theme();
    const bg = background();
    return resolveReadableToneAcross(t.colors.accentText, [bg], {
      dark: darkBackground(bg),
      highContrast: t.highContrast,
    });
  };
  return (
    <Presence
      when={shown()}
      class={
        theme().terminal
          ? undefined
          : `transition-[opacity,transform] duration-${theme().motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
      }
      startingClass={theme().terminal ? undefined : 'opacity-0 scale-[0.985] translate-y-[4px]'}
      endingClass={
        theme().terminal
          ? undefined
          : `opacity-0 scale-[0.99] duration-${theme().motion.overlayExit}`
      }
      style={[
        {
          position: 'absolute',
          left: 0,
          right: 0,
          top: 0,
          bottom: 0,
          borderRadius: props.radius,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.accent,
          backgroundColor: background(),
          alignItems: 'center',
          justifyContent: 'center',
          gap: 8,
        },
        { pointerEvents: 'none' },
      ]}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 18,
          transform: [{ translateY: rise }],
        }}
      >
        {fan.map((icon) => (
          <View style={{ transform: [{ translateY: icon.lift }, { rotate: icon.rotate }] }}>
            <Icon name={icon.name} color={accentForeground()} size={28} />
          </View>
        ))}
      </View>
      <Text
        style={{
          fontSize: FONT_SIZES.secondary,
          lineHeight: theme().terminal ? 16 : 20,
          color: accentForeground(),
        }}
      >
        {tr('Drop files here')}
      </Text>
    </Presence>
  );
}
