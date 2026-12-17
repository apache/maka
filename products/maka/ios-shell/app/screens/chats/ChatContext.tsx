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
  createAnimatedValue,
  effect,
  fontScale,
  reduceMotion,
  Scroll,
  type ScrollRef,
  Text,
  token,
  View,
} from 'nsh';
import { MenuButton } from 'nsh/base';
import { hostStatusKind, hostStatusText } from '../../state/hostPool';
import { hapticSelection } from '../../state/preferences';
import { tr } from '../../locale';
import { motion, spacing, type } from '../../theme/tokens';
import { Button, glassContentPressStyle, glassSurfaceStyle, Icon, StatusDot } from '../../ui';

export type ContextPin = {
  id: 'goal' | 'family' | 'sides';
  title: string;
  detail: string;
  zoomSource?: string;
};

export function contextPageHeight(folded: boolean) {
  const lines = type.caption.lineHeight + (folded ? 0 : type.subheadline.lineHeight);
  return Math.max(spacing.rowMinHeight, Math.ceil(lines * fontScale()) + 10);
}

export function ChatContext(props: {
  rootId: string;
  subtitle: string;
  pins: readonly ContextPin[];
  working: number;
  active: boolean;
  folded: boolean;
  status: string | null;
  selected?: ContextPin['id'];
  onSelect: (id: ContextPin['id']) => void;
  onOpen: (id: string) => void;
}) {
  const height = () => contextPageHeight(props.folded);
  const multiple = () => props.pins.length > 1;
  const page = () =>
    Math.max(
      0,
      props.pins.findIndex((pin) => pin.id === props.selected),
    );
  let pages: ScrollRef | undefined;
  const select = (index: number) => {
    const pin = props.pins[index];
    if (!pin || index === page()) return false;
    props.onSelect(pin.id);
    hapticSelection();
    return true;
  };
  const open = (id: string) => {
    const index = props.pins.findIndex((pin) => pin.id === id);
    if (index < 0) return;
    if (select(index)) pages?.scrollTo({ y: index * height(), animated: false });
    props.onOpen(id);
  };
  // Restore by identity when the catalog changes or Dynamic Type resizes the pages.
  const layout = () => [height(), ...props.pins.map((pin) => pin.id)].join(':');
  return (
    <View
      sharedElement={props.pins[page()]?.zoomSource}
      style={{
        ...glassSurfaceStyle(spacing.panelRadius),
        width: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 14,
        gap: 10,
        paddingRight: multiple() ? 0 : 14,
      }}
    >
      <View accessibilityElementsHidden style={{ height: height() - 16, width: 3, gap: 2 }}>
        <Each of={props.pins} key={(pin) => pin.id}>
          {(_, index) => (
            <View
              style={{
                flex: 1,
                borderRadius: 2,
                backgroundColor: token(page() === index() ? 'glass-accent' : 'glass-slider-track'),
              }}
            />
          )}
        </Each>
      </View>
      <Each of={[layout()]} key={(key) => key}>
        {() => {
          const initialOffset = { y: page() * height() };
          let userScroll = false;
          return (
            <Scroll
              ref={(ref) => (pages = ref)}
              testID="chat-context-pages"
              pagingEnabled
              scrollable={multiple()}
              bounces={false}
              scrollsToTop={false}
              scrollbar={false}
              style={{ flex: 1, minWidth: 0, height: height() }}
              contentOffset={initialOffset}
              onScrollDragStart={() => {
                userScroll = true;
              }}
              onScrollEnd={({ offset }) => {
                if (!userScroll) return;
                userScroll = false;
                select(Math.round(offset.y / height()));
              }}
            >
              <Each of={props.pins} key={(pin) => pin.id}>
                {(pin) => (
                  <Button
                    testID={'chat-context-' + pin().id}
                    accessibilityLabel={[
                      pin().title,
                      pin().detail,
                      ...(pin().id !== 'family' && props.working
                        ? [tr('Subagents'), tr('{count} running', { count: props.working })]
                        : []),
                      ...(props.status && props.status !== hostStatusText(props.rootId)
                        ? [props.status]
                        : []),
                      props.subtitle,
                      hostStatusText(props.rootId),
                    ].join(' · ')}
                    onPress={() => open(pin().id)}
                    style={{
                      height: height(),
                      justifyContent: 'center',
                      alignItems: 'stretch',
                      flexDirection: 'column',
                    }}
                    activeStyle={glassContentPressStyle()}
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <Text
                        style={{
                          ...type.caption,
                          color: token('glass-accent'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                          flexShrink: 1,
                        }}
                      >
                        {pin().title}
                      </Text>
                      <StatusDot kind={hostStatusKind(props.rootId)} size={6} />
                      <Text
                        style={{
                          ...type.caption,
                          color: token('glass-muted'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                          flex: 1,
                          minWidth: 0,
                        }}
                      >
                        {props.status ?? (props.folded ? pin().detail : props.subtitle)}
                      </Text>
                    </View>
                    <If when={!props.folded}>
                      <Text
                        testID={'chat-context-label-' + pin().id}
                        style={{
                          ...type.subheadline,
                          color: token('glass-foreground'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {pin().detail}
                      </Text>
                    </If>
                  </Button>
                )}
              </Each>
            </Scroll>
          );
        }}
      </Each>
      <If when={props.working > 0}>
        <RunningChildren count={props.working} active={props.active} />
      </If>
      <If when={multiple()}>
        <MenuButton
          accessibilityLabel={tr('Context')}
          items={props.pins.map((pin) => ({ id: pin.id, label: pin.title }))}
          onSelect={({ id }) => open(id)}
        >
          <View
            style={{
              width: spacing.rowMinHeight,
              height: height(),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="pin" size={20} color={token('glass-accent')} />
          </View>
        </MenuButton>
      </If>
    </View>
  );
}

function RunningChildren(props: { count: number; active: boolean }) {
  const phase = createAnimatedValue(0);
  const moving = () => props.active && !reduceMotion();
  effect(() => {
    if (!moving()) return;
    void phase.keyframes([0, 1], {
      duration: motion.skeletonPulse,
      easing: 'linear',
      iterations: 'infinite',
      frameRate: 30,
    });
    return () => phase.set(0);
  });
  return (
    <View
      accessibilityElementsHidden
      style={{ pointerEvents: 'none', flexDirection: 'row', alignItems: 'center', gap: 4 }}
    >
      <View
        style={{
          width: 24,
          height: 16,
          overflow: 'hidden',
          justifyContent: 'center',
          gap: 2,
          transform: [{ rotate: '-25deg' }],
        }}
      >
        <Each of={[0, 1, 2].slice(0, props.count)} key={(lane) => lane}>
          {(lane) => {
            const travel = phase.sub(lane() * 0.22).mod(1);
            const x = travel.interpolate({ inputRange: [0, 1], outputRange: [-14, 24] });
            return (
              <View
                style={{
                  width: 14,
                  height: 3,
                  justifyContent: 'center',
                  transform: [{ translateX: moving() ? x : 7 - lane() * 3 }],
                }}
              >
                <View
                  style={{
                    height: 1,
                    backgroundImage: `linear-gradient(90deg, transparent, ${token('glass-accent')})`,
                  }}
                />
                <View
                  style={{
                    position: 'absolute',
                    right: 0,
                    top: 0,
                    width: 3,
                    height: 3,
                    borderRadius: 1.5,
                    backgroundColor: token('glass-accent'),
                  }}
                />
              </View>
            );
          }}
        </Each>
      </View>
      <Text style={{ ...type.caption, color: token('glass-foreground') }}>{props.count}</Text>
    </View>
  );
}
