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

import { effect, keymap, platform, signal, Text, View, type InputRef } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { Icon } from './Icon';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  PILL,
  resolveButtonRecipe,
  resolveFocusRingStyle,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

const shortcutLabel = (label: string, keystroke: string) => `${label} · ${keymap.label(keystroke)}`;

export function ConversationFindBar(props: {
  active(): boolean;
  focusSeq(): number;
  query(): string;
  count(): number;
  current(): number;
  searching?(): boolean;
  hasMore?(): boolean;
  failed?(): boolean;
  topOffset?(): number;
  rightOffset?(): number;
  onChange(value: string): void;
  onStep(delta: -1 | 1): void;
  onClose(restoreFocus: boolean): void;
  onSearchHistory?(): void;
}) {
  let inputRef: InputRef | undefined;
  let handledFocusSeq = props.focusSeq();
  const barFocused = signal(false);
  const hasQuery = () => props.query().trim().length > 0;
  const canStep = () => hasQuery() && (props.count() > 0 || Boolean(props.hasMore?.()));
  const counter = () => {
    if (!hasQuery()) return '';
    const total = props.count();
    if (total === 0) {
      if (props.searching?.()) return '…';
      if (props.failed?.()) return tr('Search failed');
      if (props.hasMore?.()) return '0+';
      return tr('No matches');
    }
    const current = props.current();
    const suffix = props.failed?.() ? '!' : props.hasMore?.() ? '+' : '';
    return `${current >= 0 ? current + 1 : 0}/${total}${suffix}`;
  };

  effect(() => {
    const seq = props.focusSeq();
    if (!props.active()) return;
    if (seq > handledFocusSeq) {
      handledFocusSeq = seq;
      inputRef?.focus();
    }
  });

  // Scope Shift+Enter and Mod+G strictly to FindBar focus so an open find bar
  // never steals Mod+G (Models) or Enter from the composer.
  effect(() => {
    if (!props.active() || !barFocused() || hasOpenModalSurface()) return;
    return keymap.bind(
      {
        escape: () => props.onClose(true),
        'mod+f': () => {
          inputRef?.focus();
        },
        'shift+enter': () => {
          if (hasQuery()) props.onStep(-1);
        },
        'mod+g': () => {
          if (hasQuery()) props.onStep(1);
        },
        'shift+mod+g': () => {
          if (hasQuery()) props.onStep(-1);
        },
      },
      { when: 'always', overFocused: true },
    );
  });

  const theme = () => useResolvedTheme();
  const isTerminal = () => theme().terminal;
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const hostSurface = () => (isTerminal() ? ('inline' as const) : ('floating' as const));
  const fg = () => theme().surfaces[hostSurface()].foregrounds;

  return (
    <View
      testID="conversation-find-bar"
      onFocusIn={() => barFocused.set(true)}
      onFocusOut={() => barFocused.set(false)}
      style={
        isTerminal()
          ? {
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 10,
              height: 32,
              backgroundColor: theme().surfaces.inline.background,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
              gap: 6,
            }
          : {
              ...floatingSurfaceStyle(theme()),
              position: 'absolute',
              top: props.topOffset ? props.topOffset() : 8,
              right: props.rightOffset ? props.rightOffset() : 12,
              width: props.onSearchHistory ? 344 : 316,
              maxWidth: '92%',
              height: 36,
              borderRadius: PILL,
              flexDirection: 'row',
              alignItems: 'center',
              paddingLeft: 12,
              paddingRight: 6,
              gap: 4,
            }
      }
    >
      <Icon name="search" size={14} color={fg().muted} />
      <Input
        ref={(node) => {
          inputRef = node;
        }}
        testID="conversation-find-input"
        autoFocus={!isTouch() && props.focusSeq() > 0}
        autoCorrect={false}
        autoCapitalize="none"
        submitBehavior="submit"
        placeholder={tr('Find in conversation')}
        accessibilityLabel={tr('Find in conversation')}
        value={props.query()}
        onChange={({ value }) => props.onChange(value)}
        onSubmit={() => {
          if (hasQuery()) props.onStep(1);
        }}
        style={{
          flex: 1,
          minWidth: 0,
          backgroundColor: 'transparent',
          borderWidth: 0,
          padding: 0,
          color: fg().text,
          placeholderColor: fg().muted,
          fontSize: FONT_SIZES.secondary,
        }}
      />
      <If when={hasQuery()}>
        <Text
          testID="conversation-find-count"
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: isTerminal() ? 16 : 20,
            color:
              props.failed?.() ||
              (props.count() === 0 && !props.searching?.() && !props.hasMore?.())
                ? resolveSurfaceStatusForeground(theme(), hostSurface(), 'danger')
                : fg().muted,
            fontVariant: ['tabular-nums'],
            flexShrink: 0,
          }}
        >
          {counter()}
        </Text>
      </If>
      <View
        style={{
          width: 1,
          height: 14,
          backgroundColor: theme().colors.lineSoft,
          marginHorizontal: 2,
        }}
      />
      <Button
        emphasis="quiet"
        testID="conversation-find-prev"
        accessibilityLabel={tr('Previous match')}
        tooltip={
          <Tooltip
            content={shortcutLabel(tr('Previous match'), 'shift+mod+g')}
            placement="bottom"
          />
        }
        disabled={!canStep()}
        onPress={() => props.onStep(-1)}
        style={{
          width: 24,
          height: 24,
          minHeight: 24,
          paddingHorizontal: 0,
          paddingVertical: 0,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon
          name="up"
          size={14}
          color={
            !canStep() ? fg().muted : resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor
          }
        />
      </Button>
      <Button
        emphasis="quiet"
        testID="conversation-find-next"
        accessibilityLabel={tr('Next match')}
        tooltip={<Tooltip content={shortcutLabel(tr('Next match'), 'mod+g')} placement="bottom" />}
        disabled={!canStep()}
        onPress={() => props.onStep(1)}
        style={{
          width: 24,
          height: 24,
          minHeight: 24,
          paddingHorizontal: 0,
          paddingVertical: 0,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon
          name="down"
          size={14}
          color={
            !canStep() ? fg().muted : resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor
          }
        />
      </Button>
      <If when={Boolean(props.onSearchHistory)}>
        <Button
          emphasis="quiet"
          testID="conversation-find-history"
          accessibilityLabel={tr('Search conversation history')}
          tooltip={<Tooltip content={tr('Search conversation history')} placement="bottom" />}
          onPress={() => props.onSearchHistory?.()}
          style={{
            width: 24,
            height: 24,
            minHeight: 24,
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: PILL,
            alignItems: 'center',
            justifyContent: 'center',
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon
            name="archive"
            size={14}
            color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor}
          />
        </Button>
      </If>
      <Button
        emphasis="quiet"
        testID="conversation-find-close"
        accessibilityLabel={tr('Close find')}
        tooltip={<Tooltip content={shortcutLabel(tr('Close find'), 'escape')} placement="bottom" />}
        onPress={() => props.onClose(true)}
        style={{
          width: 24,
          height: 24,
          minHeight: 24,
          paddingHorizontal: 0,
          paddingVertical: 0,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon
          name="close"
          size={14}
          color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor}
        />
      </Button>
    </View>
  );
}
