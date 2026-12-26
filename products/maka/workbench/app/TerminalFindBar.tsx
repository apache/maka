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
import { terminalShortcut } from './terminalLayout';
import {
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  shortcut,
  textTooltip,
} from './ui';

export function TerminalFindBar(props: {
  active(): boolean;
  paneFocused(): boolean;
  focusSeq(): number;
  query(): string;
  count(): number;
  current(): number;
  onChange(value: string): void;
  onStep(backwards: boolean): void;
  onClose(refocusTerminal: boolean): void;
}) {
  let inputRef: InputRef | undefined;
  const barFocused = signal(false);
  const ownsFocus = () => barFocused() || props.paneFocused();
  const hasQuery = () => props.query().length > 0;
  const counter = () => {
    if (!hasQuery()) return '';
    const total = props.count();
    if (total === 0) return tr('No results');
    return `${props.current() + 1}/${total}`;
  };

  effect(() => {
    props.focusSeq();
    if (props.active()) inputRef?.focus();
  });

  // Scope find shortcuts strictly to this FindBar or its owning terminal pane so leaving the
  // find bar open never hijacks Escape / Shift+Enter / Cmd+F / Cmd+G in the Composer or sibling panes.
  effect(() => {
    if (!props.active() || !ownsFocus()) return;
    const findChord = terminalShortcut('find', platform.os === 'macos');
    return keymap.bind(
      {
        escape: () => props.onClose(true),
        [findChord]: () => {
          inputRef?.focus();
        },
        'shift+enter': () => {
          if (hasQuery()) props.onStep(true);
        },
        'mod+g': () => {
          if (hasQuery()) props.onStep(false);
        },
        'shift+mod+g': () => {
          if (hasQuery()) props.onStep(true);
        },
      },
      { when: 'always', overFocused: true },
    );
  });

  return (
    <View
      testID="terminal-find-bar"
      onFocusIn={() => barFocused.set(true)}
      onFocusOut={() => barFocused.set(false)}
      style={{
        ...floatingStyle(),
        position: 'absolute',
        top: 8,
        right: 10,
        width: 300,
        height: 36,
        borderRadius: PILL,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 12,
        paddingRight: 6,
        gap: 4,
      }}
    >
      <Icon name="search" size={14} color={C.muted} />
      <Input
        ref={(node) => {
          inputRef = node;
        }}
        testID="terminal-find-input"
        autoFocus
        autoCorrect={false}
        autoCapitalize="none"
        submitBehavior="submit"
        placeholder={tr('Find in terminal')}
        accessibilityLabel={tr('Find in terminal')}
        value={props.query()}
        onChange={({ value }) => props.onChange(value)}
        onSubmit={() => {
          if (hasQuery()) props.onStep(false);
        }}
        style={{
          flex: 1,
          minWidth: 0,
          backgroundColor: 'transparent',
          borderWidth: 0,
          padding: 0,
          color: C.text,
          fontSize: captionTextStyle.fontSize,
        }}
      />
      <If when={hasQuery()}>
        <Text
          style={{
            ...captionTextStyle,
            color: props.count() === 0 ? C.danger : C.muted,
            fontVariant: ['tabular-nums'],
            flexShrink: 0,
          }}
        >
          {counter()}
        </Text>
      </If>
      <View style={{ width: 1, height: 14, backgroundColor: C.lineSoft, marginHorizontal: 2 }} />
      <Button
        accessibilityLabel={tr('Previous match')}
        tooltip={textTooltip(() => shortcut(tr('Previous match'), 'shift+mod+g'), 'bottom')}
        disabled={!hasQuery() || props.count() === 0}
        onPress={() => props.onStep(true)}
        style={{
          width: 24,
          height: 24,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <Icon name="up" size={14} color={C.secondary} />
      </Button>
      <Button
        accessibilityLabel={tr('Next match')}
        tooltip={textTooltip(() => shortcut(tr('Next match'), 'mod+g'), 'bottom')}
        disabled={!hasQuery() || props.count() === 0}
        onPress={() => props.onStep(false)}
        style={{
          width: 24,
          height: 24,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <Icon name="down" size={14} color={C.secondary} />
      </Button>
      <Button
        testID="terminal-find-close"
        accessibilityLabel={tr('Close find')}
        tooltip={textTooltip(() => shortcut(tr('Close find'), 'escape'), 'bottom')}
        onPress={() => props.onClose(ownsFocus())}
        style={{
          width: 24,
          height: 24,
          borderRadius: PILL,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <Icon name="close" size={13} color={C.muted} />
      </Button>
    </View>
  );
}
