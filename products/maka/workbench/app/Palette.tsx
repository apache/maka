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
import {
  cleanup,
  computed,
  effect,
  keymap,
  List,
  platform,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import type { InputRef, ListRef, ViewStyle } from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  SearchClearButton,
  resolveDisabledStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { Icon } from './Icon';
import type { CommandEntry } from './composerCommands';
import { ModalDialog } from './ModalDialog';

export function Palette(props: {
  instance: number;
  commands: CommandEntry[];
  close(instance: number): boolean;
}) {
  const theme = () => useResolvedTheme();
  const query = signal('');
  const selected = signal(0);
  const terminal = () => theme().terminal;
  const touch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const compact = () => windowSize().height < 480;
  const rowStyle = (isSelected: boolean): ViewStyle => ({
    height: 46,
    minHeight: 46,
    paddingHorizontal: 10,
    paddingVertical: 4,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'flex-start',
    gap: 12,
    borderRadius: terminal() ? 0 : resolveThemeNominalRadius(theme(), 10),
    ...(isSelected ? resolveSelectedRowStyle(theme(), 'sheet') : {}),
  });
  const open = signal(true);
  const dismiss = () => {
    if (terminal()) {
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
  const sheetMuted = () => {
    const t = theme();
    const bg = t.surfaces.sheet.background;
    return resolveReadableToneAcross(
      t.colors.muted,
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(t.surfaces.sheet.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const hintSecondary = () =>
    resolveReadableToneForeground(
      theme().colors.secondary,
      theme().surfaces.group.background,
      theme(),
    );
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
        ...(terminal()
          ? {}
          : { borderRadius: resolveThemeNominalRadius(theme(), 16), overflow: 'hidden' }),
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          paddingHorizontal: terminal() ? 8 : 14,
          height: terminal() ? 24 : compact() ? 42 : 48,
        }}
      >
        <Icon
          name="search"
          size={15}
          color={searchFocused() ? theme().colors.text : sheetMuted()}
        />
        <Input
          ref={(node) => {
            input = node;
          }}
          onFocus={() => searchFocused.set(true)}
          onBlur={() => searchFocused.set(false)}
          testID="palette-search"
          accessibilityLabel={tr('Search commands')}
          autoFocus={!touch()}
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
            placeholderColor: theme().colors.muted,
            color: theme().colors.text,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            fontSize: touch() ? 16 : FONT_SIZES.body,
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
      <View
        style={{ height: theme().geometry.lineWidth, backgroundColor: theme().colors.lineSoft }}
      />
      <View style={{ padding: terminal() ? 0 : 6, flexShrink: 1, minHeight: 0 }}>
        <List
          each={ids()}
          ref={(node) => {
            list = node;
          }}
          estimatedItemSize={46}
          style={{ height: Math.max(1, ids().length) * 46, flexShrink: 1, minHeight: 0 }}
          empty={
            <View style={{ paddingVertical: 20, alignItems: 'center' }}>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: sheetMuted() }}>
                {tr('No matches.')}
              </Text>
            </View>
          }
        >
          {(id) => {
            const entry = () => byId().get(id());
            return (
              <If when={entry()} else={<View />}>
                {(current) => {
                  const isSelected = () => matches()[index()]?.id === current().id;
                  return (
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={current().title}
                      selected={isSelected()}
                      onPress={() => current().run()}
                      style={rowStyle(isSelected())}
                      disabledStyle={resolveDisabledStyle(theme())}
                    >
                      <View style={[{ flex: 1, minWidth: 0 }, { pointerEvents: 'none' }]}>
                        <Text
                          style={[
                            {
                              ...resolveSecondaryTextStyle(theme()),
                              color: theme().colors.text,
                              fontSize: FONT_SIZES.secondary,
                              lineHeight: 19,
                              fontWeight: FONT_WEIGHTS.medium,
                            },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {current().title}
                        </Text>
                        <If when={current().detail}>
                          <Text
                            style={[
                              { fontSize: FONT_SIZES.small, lineHeight: 16, color: sheetMuted() },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {current().detail}
                          </Text>
                        </If>
                      </View>
                      <If when={current().hint}>
                        <Text
                          style={[
                            {
                              ...resolveSecondaryTextStyle(theme()),
                              color: hintSecondary(),
                              fontSize: FONT_SIZES.caption,
                              fontWeight: FONT_WEIGHTS.medium,
                              paddingHorizontal: 6,
                              paddingVertical: 2,
                              borderWidth: theme().geometry.lineWidth,
                              borderColor: theme().colors.lineSoft,
                              borderRadius: resolveThemeNominalRadius(theme(), 4),
                              backgroundColor: theme().surfaces.group.background,
                              flexShrink: 0,
                            },
                            { pointerEvents: 'none' },
                          ]}
                        >
                          {current().hint}
                        </Text>
                      </If>
                    </Button>
                  );
                }}
              </If>
            );
          }}
        </List>
      </View>
    </ModalDialog>
  );
}
