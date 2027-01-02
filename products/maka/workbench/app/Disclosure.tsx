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
  platform,
  reduceMotion,
  signal,
  untracked,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import {
  Button,
  DISCLOSURE_GAP,
  DISCLOSURE_LEADING_SLOT,
  DisclosureChevron,
  Tooltip,
  resolveControlStyle,
  resolveDisclosureInset,
  resolveInteractiveSurfaceTextColors,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Icon } from './Icon';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';

type IconName = Parameters<typeof Icon>[0]['name'];

/** Dual-slot icon cross-fade + scale swap (motion.swapIcon), plain icon on terminal. */
export function IconSwap(props: {
  name: IconName;
  size?: number;
  color: string;
  filled?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const size = () => props.size ?? 16;
  const slotA = signal<IconName>(untracked(() => props.name));
  const slotB = signal<IconName | null>(null);
  const activeSlot = signal<'a' | 'b'>('a');

  effect(() => {
    const next = props.name;
    const current = untracked(activeSlot);
    const shown = untracked(current === 'a' ? slotA : slotB);
    if (next === shown) return;
    if (theme().terminal) {
      slotA.set(next);
      slotB.set(null);
      activeSlot.set('a');
      return;
    }
    if (current === 'a') {
      slotB.set(next);
      activeSlot.set('b');
    } else {
      slotA.set(next);
      activeSlot.set('a');
    }
  });

  const slotStyle = (shown: boolean): ViewStyle => {
    const t = theme();
    return {
      position: 'absolute',
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      alignItems: 'center',
      justifyContent: 'center',
      opacity: shown ? 1 : 0,
      scale: shown || reduceMotion() ? 1 : 0.25,
      transition: `opacity ${t.motion.swapIcon}ms ${t.motion.easeSwap}, transform ${t.motion.swapIcon}ms ${t.motion.easeSwap}`,
    };
  };

  return (
    <If
      when={!theme().terminal}
      else={<Icon name={props.name} size={size()} color={props.color} filled={props.filled} />}
    >
      <View
        accessibilityElementsHidden
        style={[
          {
            width: size(),
            height: size(),
            position: 'relative',
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          },
        ]}
      >
        <View style={slotStyle(activeSlot() === 'a')}>
          <Icon name={slotA()} size={size()} color={props.color} filled={props.filled} />
        </View>
        <If when={slotB() !== null}>
          <View style={slotStyle(activeSlot() === 'b')}>
            <Icon name={slotB()!} size={size()} color={props.color} filled={props.filled} />
          </View>
        </If>
      </View>
    </If>
  );
}

/** Expandable/collapsible stream row header backed by @maka-agent/ui Button and DisclosureChevron. */
export function Disclosure(props: {
  label: string;
  tooltip?: string;
  open: boolean;
  foldable?: boolean;
  reserveChevron?: boolean;
  /** On the desktop, what the row is, in place of the chevron. */
  icon?: IconName;
  /** Optional desktop-only vertical optical nudge inside the 16x16 leading icon slot. */
  iconOffsetY?: number;
  /**
   * On the desktop, when there is no mark or icon: 'blank' keeps the icon's
   * 16 pt place empty instead of a chevron; 'none' omits the leading slot.
   */
  leading?: 'blank' | 'none';
  /** On the desktop, draws a moving mark in the leading slot. */
  mark?: () => JSX.Element;
  terminalInset?: number;
  onPress: () => void;
  children: JSX.Element;
  trailing?: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const panelText = () => resolveInteractiveSurfaceTextColors(theme(), 'panel');
  const leading = computed(() => {
    if (theme().terminal) return props.foldable !== false ? 'chevron' : 'none';
    if (props.mark !== undefined) return 'mark';
    if (props.icon !== undefined) return 'icon';
    if (props.leading === 'none') return 'none';
    if (props.leading === 'blank') return 'blank';
    if (props.foldable !== false) return 'chevron';
    // Nested rows can align their labels with foldable siblings.
    return props.reserveChevron !== false ? 'blank' : 'none';
  });

  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        minWidth: 0,
        marginHorizontal: theme().terminal ? 0 : -8,
      }}
    >
      <Button
        emphasis="subtle"
        surface="panel"
        accessibilityLabel={props.label}
        tooltip={props.tooltip === undefined ? undefined : <Tooltip content={props.tooltip} />}
        disabled={props.foldable === false}
        selected={props.open}
        onPress={props.onPress}
        style={{
          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
          backgroundColor: 'transparent',
          paddingHorizontal: resolveDisclosureInset(theme(), props.terminalInset ?? 0),
          flex: 1,
          minWidth: 0,
          flexDirection: 'row',
          // The row spans its container; the chevron and label start at its edge.
          justifyContent: 'flex-start',
          alignItems: 'center',
          gap: DISCLOSURE_GAP,
        }}
      >
        <If when={leading() !== 'none'}>
          <View
            style={
              theme().terminal
                ? { flexShrink: 0 }
                : {
                    width: DISCLOSURE_LEADING_SLOT,
                    height: DISCLOSURE_LEADING_SLOT,
                    flexShrink: 0,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }
            }
          >
            <If when={leading() === 'mark'}>{props.mark?.()}</If>
            <If when={leading() === 'icon'}>
              <View
                style={
                  !theme().terminal && !isTouchIdiom() && props.iconOffsetY
                    ? { transform: [{ translateY: props.iconOffsetY }] }
                    : undefined
                }
              >
                <Icon name={props.icon!} color={panelText().secondary} />
              </View>
            </If>
            <If when={leading() === 'chevron'}>
              <DisclosureChevron open={props.open} />
            </If>
          </View>
        </If>
        {props.children}
      </Button>
      {props.trailing}
    </View>
  );
}
