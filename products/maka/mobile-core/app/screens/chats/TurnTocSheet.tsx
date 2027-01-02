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

import { computed, List, safeArea, Text, token, View } from 'nsh';
import { type DisplayTurn, promptEntries, promptAt } from '../../state/historyTurns';
import { ConversationSheet } from './ChatSheet';
import { tr, formatCount } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Button } from '../../ui';

export function TurnTocSheet(props: {
  turns: readonly DisplayTurn[];
  currentRow: number;
  hasEarlier: boolean;
  busy: boolean;
  offline: boolean;
  failed: boolean;
  onEarlier: () => void;
  onClose: () => void;
  onJump: (key: string) => void;
}) {
  const entries = computed(() => promptEntries(props.turns, tr('Question')));
  const current = computed(() => promptAt(entries(), props.currentRow));
  return (
    <ConversationSheet title={tr('Turns')} onClose={props.onClose}>
      <Text
        style={{
          ...type.footnote,
          color: token('muted-foreground'),
          paddingHorizontal: spacing.pageX,
          paddingBottom: 8,
        }}
      >
        {tr('Loaded questions: {count}', { count: formatCount(entries().length) })}
      </Text>
      <List
        each={entries()}
        keyExtractor={(entry) => entry.key}
        estimatedItemSize={68}
        style={{ flex: 1 }}
        contentStyle={{
          paddingBottom: safeArea().bottom,
          paddingHorizontal: spacing.pageX,
          gap: 4,
        }}
        maintainVisibleContentPosition={{}}
        header={
          <If when={props.hasEarlier}>
            <ActionButton
              title={
                props.offline
                  ? tr('Computer is offline')
                  : props.busy
                    ? tr('Loading…')
                    : props.failed
                      ? tr('Retry')
                      : tr('Earlier messages')
              }
              variant="glassQuiet"
              onPress={props.onEarlier}
              disabled={props.offline || props.busy}
            />
          </If>
        }
        empty={
          <If when={!props.hasEarlier}>
            <Text style={{ ...type.body, color: token('glass-muted') }}>
              {tr('No questions yet')}
            </Text>
          </If>
        }
      >
        {(entry, index) => (
          <Button
            accessibilityState={{ selected: current() === index() }}
            accessibilityLabel={formatCount(index() + 1) + ' · ' + entry().label}
            style={{
              flexDirection: 'row',
              gap: 12,
              alignItems: 'center',
              minHeight: spacing.rowMinHeight,
              padding: 12,
              backgroundColor: token('surface'),
              borderRadius: spacing.groupRadius,
              borderWidth: 1,
              borderColor: token(current() === index() ? 'glass-accent' : 'surface'),
            }}
            onPress={() => props.onJump(entry().key)}
          >
            <View>
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token(current() === index() ? 'glass-accent' : 'glass-muted'),
                }}
              >
                {formatCount(index() + 1)}
              </Text>
            </View>
            <Text
              style={{
                ...type.body,
                flex: 1,
                minWidth: 0,
                numberOfLines: 2,
                textOverflow: 'ellipsis',
                color: token('foreground'),
              }}
            >
              {entry().label}
            </Text>
          </Button>
        )}
      </List>
    </ConversationSheet>
  );
}
