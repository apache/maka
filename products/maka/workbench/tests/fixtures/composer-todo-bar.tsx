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

import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import type {
  AgentChecklist,
  AgentTodoItem,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { ComposerDetails } from '../../app/ComposerDetails';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import {
  FONT_SIZES,
  proportionalLineHeight,
  resolveComposerFieldStyle,
  resolveComposerTrayStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
const bodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: proportionalLineHeight(FONT_SIZES.body, useResolvedTheme().terminal),
});
const composerTrayStyle = (corner: number, hasShelf = true) =>
  resolveComposerTrayStyle(useResolvedTheme(), corner, hasShelf);
const composerFieldStyle = (focused = false, standalone = false) =>
  resolveComposerFieldStyle(useResolvedTheme(), { focused, standalone });
const radius = (n: number) => resolveThemeNominalRadius(useResolvedTheme(), n);

installWorkbenchLocaleCatalog();

const ITEMS: AgentTodoItem[] = [
  { content: 'Audit composer docked checklist layout hierarchy', status: 'completed' },
  {
    content: 'Verify long active task title truncation keeps breathing room before progress count',
    status: 'in_progress',
  },
  { content: 'Confirm desktop and terminal idioms remain compatible', status: 'pending' },
];

const SNAPSHOT: AgentChecklist = {
  enabled: true,
  revision: 1,
  offset: 0,
  digest: 'composer-todo-fixture-v1',
  total: ITEMS.length,
  completed: 1,
  activeIndex: 1,
  current: ITEMS[1],
  items: ITEMS,
  nextOffset: null,
};

mount(() => {
  const narrow = signal(false);
  const unused = async () => {
    throw new Error('Unexpected action');
  };
  const session = {
    sessionId: 'todo-fixture-session',
    connected: () => true,
    sends: () => [],
    retrySend: unused,
    editSend: unused,
    checkSend: unused,
    dismissSend: unused,
    queue: {
      sessionId: 'todo-fixture-session',
      snapshot: () => ({ revision: 1, entries: [] }),
      running: () => false,
      read: unused,
      change: unused,
    },
    checklist: {
      read: async () => SNAPSHOT,
      watch: async () => {
        let delivered = false;
        return {
          next: () => {
            if (!delivered) {
              delivered = true;
              return Promise.resolve(SNAPSHOT);
            }
            return new Promise<null>(() => {});
          },
          close: async () => {},
        };
      },
    },
  };

  return (
    <View
      style={{
        flex: 1,
        backgroundColor: useResolvedTheme().colors.background,
        padding: 16,
        gap: 12,
        justifyContent: 'flex-end',
      }}
    >
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <Button accessibilityLabel="Switch to zh-CN" onPress={() => currentLocale.set('zh-CN')}>
          <Text>zh-CN</Text>
        </Button>
        <Button accessibilityLabel="Switch to en" onPress={() => currentLocale.set('en')}>
          <Text>en</Text>
        </Button>
        <Button accessibilityLabel="Toggle narrow width" onPress={() => narrow.set(!narrow())}>
          <Text>narrow</Text>
        </Button>
      </View>
      <View
        testID="composer-tray-container"
        style={{
          width: narrow() ? 380 : 620,
          ...composerTrayStyle(18, true),
        }}
      >
        <ComposerDetails session={session} />
        <View
          style={{
            ...composerFieldStyle(false, false),
            borderRadius: radius(18),
            paddingHorizontal: 12,
            paddingVertical: 10,
          }}
        >
          <Text style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.muted }}>
            Message Maka
          </Text>
        </View>
      </View>
    </View>
  );
});
