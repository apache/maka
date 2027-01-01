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

import { Canvas, platform, reduceMotion, Text, View } from 'nsh';
import {
  resolveOnSolidColor,
  resolveReadableToneAcross,
  resolveSwitchRecipe,
  useResolvedTheme,
} from '@maka-agent/ui';

const RADIO_DOT_IN_MS = 180;
const SWITCH_THUMB_MS = 200;
const CHECK_DRAW_MS = 300;

// Decoration only: the enclosing control keeps its original native action.
// All three variants render directly in their current state on first paint (Rule 6)
// and transition smoothly on subsequent toggles.
export function ChoiceIndicator(props: {
  kind: 'checkbox' | 'radio' | 'switch';
  checked: boolean;
  mixed?: boolean;
  disabled?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const width = () => (props.kind === 'switch' ? 32 : 16);
  const filled = () => Boolean(props.checked || props.mixed);
  const color = () => {
    const t = theme();
    return props.disabled ? t.colors.muted : filled() ? t.colors.accent : t.colors.muted;
  };
  let lastMixed = Boolean(props.mixed);

  if (platform.idiom === 'terminal') {
    const terminalColor = () => {
      const t = theme();
      if (props.disabled || !filled()) return t.colors.muted;
      return resolveReadableToneAcross(t.colors.accentText, [t.surfaces.panel.background], {
        dark: t.dark,
        highContrast: t.highContrast,
      });
    };
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: width(),
            height: 16,
            lineHeight: 16,
            color: terminalColor(),
            textAlign: 'center',
            flexShrink: 0,
          },
          { pointerEvents: 'none' },
        ]}
      >
        {props.kind === 'checkbox'
          ? props.mixed
            ? '⊟'
            : props.checked
              ? '☑'
              : '☐'
          : props.kind === 'radio'
            ? props.checked
              ? '●'
              : '○'
            : props.checked
              ? '━●'
              : '●━'}
      </Text>
    );
  }

  if (props.kind === 'switch') {
    const sw = () =>
      resolveSwitchRecipe(theme(), {
        checked: Boolean(props.checked && !props.disabled),
        disabled: props.disabled,
      });
    return (
      <View
        accessibilityElementsHidden
        style={[
          {
            width: 32,
            height: 16,
            padding: 1,
            justifyContent: 'center',
            flexShrink: 0,
          },
          { pointerEvents: 'none' },
        ]}
      >
        <View
          style={{
            width: 30,
            height: 14,
            borderRadius: 7,
            padding: 2,
            flexDirection: 'row',
            alignItems: 'center',
            backgroundColor: sw().trackBackgroundColor,
            transition: `colors ${theme().motion.hoverIn}ms ${theme().motion.ease}`,
          }}
        >
          <View
            style={{
              width: 10,
              height: 10,
              borderRadius: 5,
              backgroundColor: sw().thumbBackgroundColor,
              translate: [props.checked ? 16 : 0, 0],
              transition:
                reduceMotion() || theme().reducedMotion
                  ? 'none'
                  : `transform ${SWITCH_THUMB_MS}ms ${theme().motion.easePop}`,
            }}
          />
        </View>
      </View>
    );
  }

  if (props.kind === 'radio') {
    return (
      <View
        accessibilityElementsHidden
        style={[
          {
            width: 16,
            height: 16,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          },
          { pointerEvents: 'none' },
        ]}
      >
        <View
          style={{
            width: 14,
            height: 14,
            borderRadius: 7,
            borderWidth: 1.5,
            borderColor: color(),
            alignItems: 'center',
            justifyContent: 'center',
            transition: `colors ${theme().motion.press}ms ${theme().motion.ease}`,
          }}
        >
          <View
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              backgroundColor: color(),
              opacity: props.checked ? 1 : 0,
              scale: props.checked || reduceMotion() || theme().reducedMotion ? 1 : 0,
              transition:
                reduceMotion() || theme().reducedMotion
                  ? `opacity ${theme().motion.press}ms ${theme().motion.easeOut}`
                  : props.checked
                    ? `transform ${RADIO_DOT_IN_MS}ms ${theme().motion.easePop}, opacity ${theme().motion.press}ms ${theme().motion.easeOut}`
                    : `transform ${theme().motion.press}ms ${theme().motion.easeOut}, opacity ${theme().motion.press}ms ${theme().motion.easeOut}`,
            }}
          />
        </View>
      </View>
    );
  }

  const drawMixed = () => {
    if (props.mixed) lastMixed = true;
    else if (props.checked) lastMixed = false;
    return lastMixed;
  };

  const checkSolid = () => resolveOnSolidColor(color(), theme());

  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: 16,
          height: 16,
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        },
        { pointerEvents: 'none' },
      ]}
    >
      <View
        style={{
          width: 14,
          height: 14,
          borderRadius: 3.5,
          borderWidth: 1.5,
          borderColor: filled() ? checkSolid().fill : color(),
          backgroundColor: filled() ? checkSolid().fill : 'transparent',
          alignItems: 'center',
          justifyContent: 'center',
          transition: `colors ${theme().motion.overlayExit}ms ${theme().motion.ease}`,
        }}
      >
        <View
          style={{
            width: 12,
            height: 12,
            opacity: filled() ? 1 : 0,
            clipPath:
              filled() || reduceMotion() || theme().reducedMotion
                ? 'inset(0 0% 0 0)'
                : 'inset(0 100% 0 0)',
            transition:
              reduceMotion() || theme().reducedMotion
                ? `opacity ${theme().motion.overlayExit}ms ${theme().motion.ease}`
                : filled()
                  ? `clip-path ${CHECK_DRAW_MS}ms ${theme().motion.ease}, opacity ${theme().motion.overlayExit}ms ${theme().motion.ease}`
                  : `clip-path ${theme().motion.overlayExit}ms ${theme().motion.ease}, opacity ${theme().motion.overlayExit}ms ${theme().motion.ease}`,
          }}
        >
          <Canvas
            style={{ width: 12, height: 12 }}
            draw={(cx) => {
              cx.lineWidth = 1.5;
              cx.lineCap = 'round';
              cx.lineJoin = 'round';
              cx.strokeStyle = checkSolid().foreground;
              cx.beginPath();
              cx.moveTo(2.5, 6);
              if (drawMixed()) cx.lineTo(9.5, 6);
              else {
                cx.lineTo(5, 8.5);
                cx.lineTo(9.5, 3.5);
              }
              cx.stroke();
            }}
          />
        </View>
      </View>
    </View>
  );
}
