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
  type JSX,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import { Collapsible } from 'nsh/base';
import { sidebarRowHeight } from './chrome';
import { Icon } from './Icon';
import { CONTROL_RADIUS } from './sideCardLayout';
import { SIDEBAR_MARK_GAP, SIDEBAR_MARK_SLOT } from './SidebarStatusMark';
import {
  Button,
  C,
  motion,
  quietFocusStyle,
  radius,
  sidebarLabelStyle,
  singleLineText,
  textTooltip,
} from './ui';

/** The one way a sidebar list folds: what is behind the row, then its chevron. The mark column says
 * what a row is, so it stays empty unless what is behind has a state to tell. */
export function SidebarFoldRow(props: {
  label: string;
  accessibilityLabel?: string;
  open: boolean;
  /** Omit when the row only loads more and nothing folds back. */
  foldable?: boolean;
  mark?: () => JSX.Element;
  toggle(): void;
}) {
  return (
    <Button
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      expanded={(props.foldable ?? true) ? props.open : undefined}
      onPress={props.toggle}
      style={{
        height: sidebarRowHeight(),
        flexDirection: 'row',
        alignItems: 'center',
        gap: SIDEBAR_MARK_GAP,
        paddingHorizontal: 8,
        borderRadius: radius(CONTROL_RADIUS),
      }}
      surface="subtle"
      focusStyle={quietFocusStyle()}
    >
      <View style={{ width: SIDEBAR_MARK_SLOT, alignItems: 'center' }}>{props.mark?.()}</View>
      <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        <Text
          style={{
            ...sidebarLabelStyle,
            ...singleLineText,
            flexShrink: 1,
            minWidth: 0,
            color: props.mark ? C.text : C.muted,
          }}
        >
          {props.label}
        </Text>
        <Icon name={props.open ? 'up' : 'down'} size={12} color={C.muted} />
      </View>
    </Button>
  );
}

/** Beside a section's name: shown on hover while the section is open, always once it is closed. */
export function SidebarSectionChevron(props: { open: boolean; shown: boolean }) {
  return (
    <View style={{ opacity: !props.open || props.shown ? 1 : 0, pointerEvents: 'none' }}>
      <Icon name={props.open ? 'down' : 'right'} size={12} color={C.muted} />
    </View>
  );
}

export const SIDEBAR_STACK_GAP = 14;
const STACK_REACH = 4;

/**
 * Folds a list without a row of its own: the folded rows lie under the row above, which shows their
 * lip. Open, the list has no gap, and the same strip folds it back under a pointer that never moved.
 */
export function SidebarStackEdge(props: {
  label: string;
  open: boolean;
  /** The lower edge of the row above, in the parent. */
  top: number;
  toggle(): void;
}) {
  const hovered = signal(false);
  return (
    <Button
      accessibilityLabel={props.label}
      expanded={props.open}
      tooltip={textTooltip(() => props.label, 'right')}
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      onPress={props.toggle}
      style={{
        position: 'absolute',
        top: props.top - STACK_REACH,
        left: 0,
        right: 0,
        height: 12,
        zIndex: 1,
        backgroundColor: 'transparent',
      }}
      hoverStyle={{ backgroundColor: 'transparent' }}
      activeStyle={{ backgroundColor: 'transparent' }}
      focusStyle={quietFocusStyle()}
    >
      <View
        style={{
          position: 'absolute',
          top: hovered() ? 0 : -STACK_REACH,
          left: 16,
          right: 16,
          height: SIDEBAR_STACK_GAP,
          borderBottomLeftRadius: 9,
          borderBottomRightRadius: 9,
          backgroundImage: `linear-gradient(180deg, ${C.muted}00 50%, ${C.muted} 100%)`,
          opacity: props.open ? 0 : 0.32,
          transition: `top ${motion.hoverIn}ms ${motion.ease}`,
          pointerEvents: 'none',
        }}
      />
      <View
        style={{
          position: 'absolute',
          top: STACK_REACH - 1.5,
          left: 0,
          right: 0,
          alignItems: 'center',
          opacity: props.open && hovered() ? 0.8 : 0,
          transition: `opacity ${motion.hoverIn}ms ${motion.ease}`,
          pointerEvents: 'none',
        }}
      >
        <View style={{ width: 28, height: 3, borderRadius: 1.5, backgroundColor: C.muted }} />
      </View>
    </Button>
  );
}

/** Rows that lie under the row above: they slide out whole from under it, and back. */
export function SidebarStackedRows(props: {
  open: boolean;
  height: number;
  children: JSX.Element;
}) {
  const out = createAnimatedValue(untracked(() => (props.open ? 1 : 0)));
  effect(() => {
    const to = props.open ? 1 : 0;
    if (reduceMotion()) out.set(to);
    else out.spring(to, motion.weight);
  });
  return (
    <Collapsible
      open={props.open}
      reveal={platform.idiom !== 'terminal'}
      revealSpring={motion.weight}
      content={
        <View
          style={{
            translate: [
              0,
              out.interpolate({ inputRange: [0, 1], outputRange: [-props.height, 0] }),
            ],
            opacity: out.interpolate({ inputRange: [0, 0.3, 1], outputRange: [0, 0, 1] }),
          }}
        >
          {props.children}
        </View>
      }
    />
  );
}
