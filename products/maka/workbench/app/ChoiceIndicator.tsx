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
import { C, isDark, motion } from './ui';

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
  const width = () => (props.kind === 'switch' ? 32 : 16);
  const filled = () => Boolean(props.checked || props.mixed);
  const color = () => (props.disabled ? C.muted : filled() ? C.accent : C.muted);
  let lastMixed = Boolean(props.mixed);

  if (platform.idiom === 'terminal')
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: width(),
            height: 16,
            lineHeight: 16,
            color: props.disabled ? C.muted : filled() ? C.accentText : C.muted,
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

  if (props.kind === 'switch') {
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
            backgroundColor: props.checked && !props.disabled ? C.accent : C.pressed,
            transition: `colors ${motion.hoverIn}ms ${motion.ease}`,
          }}
        >
          <View
            style={{
              width: 10,
              height: 10,
              borderRadius: 5,
              // A light switch's knob stays white when off, as the system's does; a dark
              // one keeps a light knob on its dark track.
              backgroundColor:
                props.checked && !props.disabled
                  ? C.onAccent
                  : isDark()
                    ? C.secondary
                    : C.background,
              translate: [props.checked ? 16 : 0, 0],
              transition: reduceMotion()
                ? 'none'
                : `transform ${SWITCH_THUMB_MS}ms ${motion.easePop}`,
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
            transition: `colors ${motion.press}ms ${motion.ease}`,
          }}
        >
          <View
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              backgroundColor: color(),
              opacity: props.checked ? 1 : 0,
              scale: props.checked || reduceMotion() ? 1 : 0,
              transition: reduceMotion()
                ? `opacity ${motion.press}ms ${motion.easeOut}`
                : props.checked
                  ? `transform ${RADIO_DOT_IN_MS}ms ${motion.easePop}, opacity ${motion.press}ms ${motion.easeOut}`
                  : `transform ${motion.press}ms ${motion.easeOut}, opacity ${motion.press}ms ${motion.easeOut}`,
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
          borderColor: color(),
          backgroundColor: filled() ? color() : 'transparent',
          alignItems: 'center',
          justifyContent: 'center',
          transition: `colors ${motion.overlayExit}ms ${motion.ease}`,
        }}
      >
        <View
          style={{
            width: 12,
            height: 12,
            opacity: filled() ? 1 : 0,
            clipPath: filled() || reduceMotion() ? 'inset(0 0% 0 0)' : 'inset(0 100% 0 0)',
            transition: reduceMotion()
              ? `opacity ${motion.overlayExit}ms ${motion.ease}`
              : filled()
                ? `clip-path ${CHECK_DRAW_MS}ms ${motion.ease}, opacity ${motion.overlayExit}ms ${motion.ease}`
                : `clip-path ${motion.overlayExit}ms ${motion.ease}, opacity ${motion.overlayExit}ms ${motion.ease}`,
          }}
        >
          <Canvas
            style={{ width: 12, height: 12 }}
            draw={(cx) => {
              cx.lineWidth = 1.5;
              cx.lineCap = 'round';
              cx.lineJoin = 'round';
              cx.strokeStyle = C.onAccent;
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
