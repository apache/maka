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
  cleanup,
  effect,
  Text,
  createAnimatedValue,
  reduceMotion,
  screenReaderEnabled,
  signal,
  token,
  View,
  type JSX,
  type ViewRef,
} from 'nsh';
import { hapticImpact } from '../../state/preferences';
import { formatMessageTime } from '../../../../workbench/app/messageTimeCore';
import { currentLocale } from '../../locale';
import { motion, type } from '../../theme/tokens';
import { Icon } from '../../ui';
import { createReplySwipe, replyDistance } from './replySwipe';

export function SwipeReply(
  props: {
    disabled?: boolean;
    at?: number | null;
    children: JSX.Element;
  } & ({ canReply: boolean; onReply(): void } | { canReply?: false; onReply?: never }),
) {
  const x = createAnimatedValue(0);
  const enabled = () => !props.disabled && (props.at != null || !!props.canReply);
  const swipe = createReplySwipe(
    () => enabled() && !!props.canReply,
    () => hapticImpact('light'),
    () => x.getValue(),
  );
  const replyOffset = x.interpolate({
    inputRange: [-replyDistance * 3, -replyDistance, 0],
    outputRange: [-104, -replyDistance, 0],
  });
  const timeOffset = x.interpolate({ inputRange: [-72, 0], outputRange: [-72, 0] });
  const opacity = x.interpolate({ inputRange: [-64, -18], outputRange: [1, 0] });
  const arrow = x.interpolate({
    inputRange: [-replyDistance, -replyDistance + 16],
    outputRange: [1, 0.45],
  });
  const arrowScale = x.interpolate({
    inputRange: [-replyDistance - 12, -replyDistance, -replyDistance + 16],
    outputRange: [1, 1.08, 0.82],
  });
  const reveal = x.interpolate({
    inputRange: [-replyDistance, 0],
    outputRange: [0, replyDistance],
  });
  const top = signal<number>();
  const compact = signal(false);
  const height = () => (props.canReply && !compact() ? 48 : 20);
  const compactTime = x.interpolate({ inputRange: [-replyDistance, -64], outputRange: [0, 1] });
  const compactArrow = x.interpolate({ inputRange: [-replyDistance, -64], outputRange: [1, 0] });
  const time = () => {
    const at = props.at;
    return at == null ? '' : formatMessageTime(at, at, { locale: currentLocale() });
  };
  effect(() => {
    if (!enabled()) {
      swipe.end(0, true);
      x.set(0);
    }
  });
  let area: ViewRef;
  cleanup(() => {
    swipe.end(0, true);
    void x.stop();
  });
  return (
    <View
      ref={(view) => (area = view)}
      pan={enabled() ? { x } : undefined}
      panActivation={
        enabled() ? { direction: 'left', activeOffsetX: 12, failOffsetY: 9 } : undefined
      }
      onPanStart={
        enabled()
          ? ({ origin }) => {
              swipe.start();
              void area.measure().then((frame) => {
                if (!frame) return;
                compact.set(frame.bounds.size.height < 48);
                top.set(
                  Math.max(
                    0,
                    Math.min(
                      frame.bounds.size.height - height(),
                      origin.y - frame.pagePosition.y - height() / 2,
                    ),
                  ),
                );
              });
            }
          : undefined
      }
      onResponderMove={enabled() ? swipe.move : undefined}
      onPanEnd={
        enabled()
          ? ({ value, velocity, cancelled }) => {
              const reply = swipe.end(value!.x!, cancelled);
              if (reduceMotion()) x.set(0);
              else void x.spring(0, { ...motion.spring, velocity: Math.max(0, velocity.x) });
              if (reply && props.canReply) props.onReply();
            }
          : undefined
      }
    >
      <If when={top() !== undefined}>
        <View
          accessibilityElementsHidden
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            right: 0,
            width: replyDistance,
            overflow: 'hidden',
            pointerEvents: 'none',
          }}
        >
          <View
            style={{
              position: 'absolute',
              right: 8,
              top: top(),
              width: props.canReply ? 72 : 64,
              height: height(),
              maxHeight: '100%',
              alignItems: 'center',
              justifyContent: 'center',
              opacity,
              translate: [reveal, 0],
              pointerEvents: 'none',
            }}
          >
            <If when={time()}>
              {(label) => (
                <Text
                  adjustsFontSizeToFit
                  maxFontSizeMultiplier={1.25}
                  style={{
                    ...type.caption,
                    fontVariant: ['tabular-nums'],
                    opacity: props.canReply && compact() ? compactTime : 1,
                    width: '100%',
                    numberOfLines: 1,
                    textAlign: 'center',
                    color: token('muted-foreground'),
                  }}
                >
                  {label()}
                </Text>
              )}
            </If>
            <If when={props.canReply}>
              <View
                style={{
                  position: compact() ? 'absolute' : 'relative',
                  width: compact() ? 20 : 28,
                  height: compact() ? 20 : 28,
                  borderRadius: 14,
                  backgroundColor: token('primary-tint'),
                  alignItems: 'center',
                  justifyContent: 'center',
                  opacity: compact() && time() ? compactArrow : arrow,
                  scale: reduceMotion() ? 1 : arrowScale,
                }}
              >
                <Icon name="reply" size={compact() ? 16 : 20} color={token('glass-accent')} />
              </View>
            </If>
          </View>
        </View>
      </If>
      <View style={{ translate: [props.canReply ? replyOffset : timeOffset, 0] }}>
        {props.children}
      </View>
      <If when={screenReaderEnabled() && time()}>
        {(label) => (
          <Text style={{ ...type.caption, color: token('muted-foreground'), textAlign: 'right' }}>
            {label()}
          </Text>
        )}
      </If>
    </View>
  );
}
