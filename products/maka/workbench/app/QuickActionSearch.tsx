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
  computed,
  effect,
  keymap,
  Scroll,
  signal,
  Text,
  View,
  type InputRef,
  type ViewRef,
  type Signal,
} from 'nsh';
import { Button } from 'nsh/base';
import { SettingsSearch } from './SettingsPage';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import { filterSettings } from './settingsSearch';
import { C, menuRowStyle, menuRowHoverStyle } from './ui';

export type PickerAction = {
  id: string;
  title: string;
  group?: string;
  keywords: readonly string[];
  run(): void;
};

export function QuickActionSearch(props: {
  label: string;
  actions(): readonly PickerAction[];
  search?(): readonly PickerAction[];
  compact?: boolean;
  palette?: { query: Signal<string>; active: Signal<string | null>; listHeight(): number };
  suspended?(): boolean;
  exit(): void;
}) {
  const query = props.palette?.query ?? signal('');
  const composing = signal(false);
  const blocked = () => composing() || props.suspended?.() || hasOpenModalSurface();
  const browsing = signal(false);
  const active = props.palette?.active ?? signal<string | null>(null);
  const input = signal<InputRef | null>(null);
  const nodes = new Map<string, ViewRef>();
  const showing = () => !props.compact || browsing() || Boolean(query().trim());
  const hits = computed(() => {
    if (!showing()) return [];
    const actions = props.actions();
    return query().trim()
      ? filterSettings([...actions, ...(props.search?.() ?? [])], query())
      : actions;
  });
  const index = () =>
    Math.max(
      0,
      hits().findIndex((row) => row.id === active()),
    );
  const move = (delta: number) => {
    if (!showing()) {
      browsing.set(true);
      return;
    }
    const row = hits()[Math.max(0, Math.min(hits().length - 1, index() + delta))];
    if (row) {
      active.set(row.id);
      nodes.get(row.id)?.reveal({ vertical: 'nearest' });
    }
  };
  const clear = () => {
    query.set('');
    active.set(null);
    browsing.set(false);
  };
  const pick = (row: PickerAction | undefined) => {
    if (!row || blocked()) return;
    if (!props.palette) clear();
    row.run();
  };
  const escape = () => {
    if (!props.palette && (query() || browsing())) {
      clear();
      input()?.focus();
    } else props.exit();
  };
  effect(() => {
    const field = input();
    if (!field || blocked()) return;
    const options = { within: field, when: 'always' } as const;
    cleanup(keymap.bind('up', () => move(-1), { ...options, repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { ...options, repeat: true }));
    cleanup(keymap.bind('escape', escape, options));
    if (!props.compact) {
      for (let i = 0; i < 9; i++)
        cleanup(keymap.bind(`mod+${i + 1}`, () => pick(hits()[i]), options));
    } else cleanup(keymap.bind('mod+f', () => field.focus(), { when: 'always' }));
  });
  let focused = false;
  return (
    <View
      style={{ paddingHorizontal: props.palette ? 2 : 12, paddingVertical: 6, gap: 4 }}
      onLayout={() => {
        if (!focused) {
          focused = true;
          input()?.focus();
        }
      }}
    >
      <SettingsSearch
        label={props.label}
        autoFocus
        composing={composing.set}
        ref={input.set}
        value={query()}
        change={(v) => {
          active.set(null);
          query.set(v);
        }}
        onSubmit={() => pick(hits()[index()])}
      />
      <If when={showing()}>
        <Scroll
          style={{
            height: Math.min(
              props.palette?.listHeight() ?? 220,
              220,
              Math.max(32, hits().length * 32),
            ),
          }}
        >
          <Each of={hits()} key={(row) => row.id}>
            {(row, i) => (
              <Button
                accessibilityLabel={[row().group, row().title].filter(Boolean).join(' › ')}
                ref={(node) => {
                  const id = row().id;
                  nodes.set(id, node);
                  cleanup(() => nodes.delete(id));
                }}
                focusable={false}
                selected={i() === index()}
                style={{ ...menuRowStyle(), minHeight: 32 }}
                selectedStyle={{ backgroundColor: C.raised }}
                hoverStyle={menuRowHoverStyle()}
                onPress={() => pick(row())}
              >
                <Text
                  style={{ color: C.text, flex: 1, numberOfLines: 1, textOverflow: 'ellipsis' }}
                >
                  {[row().group, row().title].filter(Boolean).join(' › ')}
                </Text>
              </Button>
            )}
          </Each>
          <If when={!hits().length}>
            <Text style={{ color: C.muted }}>{tr('No matches.')}</Text>
          </If>
        </Scroll>
      </If>
    </View>
  );
}
