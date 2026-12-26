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

import { tr } from './locale';
import { cleanup, computed, effect, platform, signal, Text, untracked, View, List } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { InputRef, ListRef, ViewStyle } from 'nsh';
import { keymap } from 'nsh';
import { Icon } from './Icon';
import type { CommandEntry } from './composerCommands';
import {
  Button,
  C,
  captionTextStyle,
  compact,
  controlDisabledStyle,
  lineWidth,
  radius,
  SearchClearButton,
  secondaryTextStyle,
  selectedRowStyle,
  fontSizes,
  fontWeights,
} from './ui';
import { ModalDialog } from './ModalDialog';

export function Palette(props: {
  instance: number;
  commands: CommandEntry[];
  close(instance: number): boolean;
}) {
  const query = signal('');
  const selected = signal(0);
  const terminal = platform.idiom === 'terminal';
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  const rowStyle = () =>
    ({
      height: 46,
      paddingHorizontal: 10,
      paddingVertical: 4,
      flexDirection: 'row',
      alignItems: 'center',
      gap: 12,
      borderRadius: terminal ? 0 : radius(10),
    }) satisfies ViewStyle;
  const open = signal(true);
  const dismiss = () => {
    if (platform.idiom === 'terminal') {
      props.close(props.instance);
      return;
    }
    if (untracked(open)) open.set(false);
  };
  const searchFocused = signal(false);
  effect(() => {
    if (!searchFocused()) return;
    cleanup(keymap.bind('up', () => move(-1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('enter', activate, { when: 'always' }));
    // One Escape closes the palette, as its close button says; a
    // text field alone would only lose the focus.
    cleanup(keymap.bind('escape', dismiss, { when: 'always' }));
  });
  const matches = computed(() => {
    const needle = query().toLowerCase().trim();
    return props.commands.filter((entry) =>
      `${entry.title} ${entry.detail ?? ''} /${entry.trigger ?? ''}`.toLowerCase().includes(needle),
    );
  });
  const index = () => Math.min(selected(), Math.max(0, matches().length - 1));
  const byId = computed(() => new Map(matches().map((entry) => [entry.id, entry])));
  const ids = computed(() => matches().map((entry) => entry.id));
  let list: ListRef | undefined;
  let input: InputRef | undefined;
  const move = (delta: number) => {
    const next = Math.max(0, Math.min(matches().length - 1, index() + delta));
    selected.set(next);
    list?.scrollToIndex({ index: next, animated: false, viewPosition: delta > 0 ? 1 : 0 });
  };
  const activate = () => {
    if (!untracked(open)) return;
    const entry = matches()[index()];
    if (!entry) return;
    entry.run();
  };
  return (
    <ModalDialog
      open={open()}
      size="form"
      launcher
      onCancel={dismiss}
      onClose={() => props.close(props.instance)}
      style={{
        maxWidth: 580,
        flexShrink: 1,
        padding: 0,
        gap: 0,
        ...(terminal ? {} : { borderRadius: radius(16), overflow: 'hidden' }),
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          paddingHorizontal: terminal ? 8 : 14,
          height: terminal ? 24 : compact() ? 42 : 48,
        }}
      >
        <Icon name="search" size={15} color={searchFocused() ? C.text : C.muted} />
        <Input
          ref={(node) => {
            input = node;
          }}
          onFocus={() => searchFocused.set(true)}
          onBlur={() => searchFocused.set(false)}
          testID="palette-search"
          accessibilityLabel={tr('Search commands')}
          autoFocus={!touch}
          value={query()}
          onChange={({ value: text }) => {
            selected.set(0);
            query.set(text);
            list?.scrollToIndex({ index: 0, animated: false });
          }}
          placeholder={tr('Search commands…')}
          style={{
            flex: 1,
            minWidth: 0,
            height: '100%',
            placeholderColor: C.muted,
            color: C.text,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            fontSize: touch ? 16 : fontSizes.body,
          }}
        />
        <SearchClearButton
          compact
          visible={query().length > 0}
          onPress={() => {
            selected.set(0);
            query.set('');
            list?.scrollToIndex({ index: 0, animated: false });
            input?.focus();
          }}
        />
      </View>
      <View style={{ height: lineWidth(), backgroundColor: C.lineSoft }} />
      <View style={{ padding: terminal ? 0 : 6, flexShrink: 1, minHeight: 0 }}>
        <List
          each={ids()}
          ref={(node) => {
            list = node;
          }}
          estimatedItemSize={46}
          style={{ height: Math.max(1, ids().length) * 46, flexShrink: 1, minHeight: 0 }}
          empty={
            <View style={{ paddingVertical: 20, alignItems: 'center' }}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No matches.')}</Text>
            </View>
          }
        >
          {(id) => (
            <Each of={[id()]} key={(key: string) => key}>
              {(key) => {
                const initial = byId().get(key());
                if (!initial) return <View />;
                const entry = () => byId().get(key()) ?? initial;
                return (
                  <Button
                    accessibilityLabel={entry().title}
                    selected={matches()[index()]?.id === entry().id}
                    onPress={entry().run}
                    style={rowStyle()}
                    selectedStyle={selectedRowStyle()}
                    disabledStyle={controlDisabledStyle}
                  >
                    <View style={[{ flex: 1, minWidth: 0 }, { pointerEvents: 'none' }]}>
                      <Text
                        style={[
                          {
                            ...secondaryTextStyle,
                            color: C.text,
                            fontSize: fontSizes.secondary,
                            lineHeight: 19,
                            fontWeight: fontWeights.medium,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {entry().title}
                      </Text>
                      <If when={entry().detail}>
                        <Text
                          style={[
                            { fontSize: fontSizes.small, lineHeight: 16, color: C.muted },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {entry().detail}
                        </Text>
                      </If>
                    </View>
                    <If when={entry().hint}>
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            color: C.secondary,
                            fontSize: fontSizes.caption,
                            fontWeight: fontWeights.medium,
                            paddingHorizontal: 6,
                            paddingVertical: 2,
                            borderWidth: lineWidth(),
                            borderColor: C.lineSoft,
                            borderRadius: radius(4),
                            backgroundColor: C.card,
                            flexShrink: 0,
                          },
                          { pointerEvents: 'none' },
                        ]}
                      >
                        {entry().hint}
                      </Text>
                    </If>
                  </Button>
                );
              }}
            </Each>
          )}
        </List>
      </View>
    </ModalDialog>
  );
}
