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
import { Canvas, cleanup, effect, platform, Text, untracked, View, List, type ListRef } from 'nsh';
import type { ComposerChecklistSource } from '../../../../packages/plugin-sdk/src/composer-view.js';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveReadableToneAcross,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { Icon } from './Icon';
import { ChoiceIndicator } from './ChoiceIndicator';
import { createChecklistState } from './checklistState';

const secondaryLineHeight = platform.idiom === 'terminal' ? 16 : 20;
const itemHeight = secondaryLineHeight + 14;
const headerHeight = platform.idiom === 'terminal' ? 28 : 33;

function checklistToneFg(
  theme: ResolvedTheme,
  tone: 'accentText' | 'success' | 'warning' | 'danger',
): string {
  return resolveReadableToneAcross(
    theme.colors[tone],
    [
      theme.surfaces.sheet.background,
      theme.surfaces.group.background,
      theme.surfaces.floating.background,
      theme.surfaces.panel.background,
    ],
    { dark: theme.dark, highContrast: theme.highContrast },
  );
}

// How far the list has come: a circular ring filling clockwise from twelve o'clock.
function ChecklistProgress(props: { share: () => number }) {
  const theme = () => useResolvedTheme();
  return (
    <Canvas
      accessibilityElementsHidden
      style={[{ width: 16, height: 16, flexShrink: 0 }, { pointerEvents: 'none' }]}
      draw={(cx) => {
        const t = theme();
        cx.lineWidth = 1.75;
        cx.globalAlpha = 0.32;
        cx.strokeStyle = t.colors.muted;
        cx.beginPath();
        cx.arc(8, 8, 5.75, 0, Math.PI * 2);
        cx.stroke();
        cx.globalAlpha = 1;
        const share = Math.max(0, Math.min(1, props.share()));
        if (share <= 0) {
          cx.fillStyle = t.colors.accent;
          cx.beginPath();
          cx.arc(8, 8, 2, 0, Math.PI * 2);
          cx.fill();
          return;
        }
        const start = -Math.PI / 2;
        cx.lineCap = 'round';
        cx.strokeStyle = t.colors.accent;
        cx.beginPath();
        cx.arc(8, 8, 5.75, start, start + share * Math.PI * 2);
        cx.stroke();
      }}
    />
  );
}

export function createChecklist(
  source: ComposerChecklistSource,
  height: () => number,
  sessionId: string,
) {
  const state = createChecklistState(source, sessionId);
  const { snapshot, items, error, complete } = state;
  return {
    shown: state.shown,
    hide: state.hide,
    mark: () => {
      const theme = () => useResolvedTheme();
      return (
        <If
          when={!error() && !complete()}
          else={
            <Icon
              name={error() ? 'statusError' : 'statusSuccess'}
              color={checklistToneFg(theme(), error() ? 'warning' : 'success')}
            />
          }
        >
          {platform.idiom === 'terminal' ? (
            <Icon name="activity" color={checklistToneFg(theme(), 'accentText')} />
          ) : (
            <ChecklistProgress
              share={() => (snapshot()?.total ? snapshot()!.completed / snapshot()!.total : 0)}
            />
          )}
        </If>
      );
    },
    summary: () => (snapshot()?.total ? `${snapshot()!.completed}/${snapshot()!.total}` : ''),
    preview: () =>
      error() ||
      snapshot()?.current?.content ||
      (snapshot()?.completed === snapshot()?.total
        ? tr('All items complete')
        : tr('No active item')),
    problem: () => !!error(),
    content: () => {
      // Open at the active item without remounting the list when more pages arrive.
      const initialActive = untracked(() => snapshot()?.activeIndex ?? -1);
      const initialLoaded = untracked(() => items().length);
      const initialScrollIndex =
        initialActive >= 0 && initialActive < initialLoaded ? initialActive : 0;
      let list: ListRef | undefined;
      let open = true;
      let currentDigest = untracked(() => snapshot()?.digest ?? null);
      const close = state.open();
      cleanup(() => {
        open = false;
        close();
      });
      if (initialActive >= initialLoaded) {
        void untracked(() => state.reveal(() => open)).then((index) => {
          if (open && index > 0) list?.scrollToIndex({ index, animated: false });
        });
      }
      // If a brand-new checklist replaces the open one, jump to its active item.
      effect(() => {
        const digest = snapshot()?.digest ?? null;
        if (digest === currentDigest) return;
        currentDigest = digest;
        if (digest === null) return;
        const nextIndex = snapshot()?.activeIndex ?? -1;
        if (nextIndex >= 0 && nextIndex < items().length) {
          list?.scrollToIndex({ index: nextIndex, animated: false });
        }
      });
      const theme = () => useResolvedTheme();
      const secondaryStyle = () => ({
        fontSize: FONT_SIZES.secondary,
        lineHeight: theme().terminal ? 16 : 20,
      });
      return (
        <View style={{ minHeight: 0, flexShrink: 1 }}>
          <View
            style={{
              minHeight: headerHeight,
              paddingHorizontal: 12,
              paddingVertical: theme().terminal ? 6 : 8,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                fontWeight: FONT_WEIGHTS.medium,
                color: theme().colors.secondary,
              }}
            >
              {tr('Task Checklist')}
            </Text>
            <If when={!!snapshot()?.total}>
              <Text
                style={{
                  fontSize: FONT_SIZES.small,
                  lineHeight: 16,
                  fontWeight: FONT_WEIGHTS.medium,
                  color: complete() ? checklistToneFg(theme(), 'success') : theme().colors.muted,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {complete()
                  ? tr('All items complete')
                  : tr('{completed}/{total} completed', {
                      completed: snapshot()!.completed,
                      total: snapshot()!.total,
                    })}
              </Text>
            </If>
          </View>
          <If when={items().length > 0}>
            <List
              ref={(node) => {
                list = node;
              }}
              each={items()}
              onLoadMore={() => void state.loadMore()}
              estimatedItemSize={itemHeight}
              initialScrollIndex={initialScrollIndex}
              keyExtractor={(_, index) => String(index)}
              style={{
                minHeight: 0,
                flexShrink: 1,
                height: Math.min(
                  items().length * itemHeight,
                  Math.max(itemHeight, height() - headerHeight - (error() ? itemHeight : 0)),
                ),
              }}
            >
              {(item) => (
                <View
                  style={{
                    minHeight: itemHeight,
                    paddingHorizontal: 12,
                    paddingVertical: 7,
                    flexDirection: 'row',
                    alignItems: 'flex-start',
                    gap: 10,
                  }}
                >
                  {/* As tall as the first line, so the mark centres on it. */}
                  <View style={{ height: secondaryStyle().lineHeight, justifyContent: 'center' }}>
                    <If
                      when={item().status === 'in_progress'}
                      else={
                        <ChoiceIndicator kind="checkbox" checked={item().status === 'completed'} />
                      }
                    >
                      <Icon name="activity" color={checklistToneFg(theme(), 'accentText')} />
                    </If>
                  </View>
                  <Text
                    style={[
                      {
                        ...secondaryStyle(),
                        flex: 1,
                        minWidth: 0,
                        fontWeight:
                          item().status === 'in_progress'
                            ? FONT_WEIGHTS.medium
                            : FONT_WEIGHTS.regular,
                        color:
                          item().status === 'in_progress'
                            ? theme().colors.text
                            : item().status === 'completed'
                              ? theme().colors.muted
                              : theme().colors.secondary,
                        textDecorationLine: item().status === 'completed' ? 'line-through' : 'none',
                      },
                      { userSelect: 'text' },
                    ]}
                  >
                    {item().content}
                  </Text>
                  <If when={item().status === 'in_progress'}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.small,
                        lineHeight: secondaryStyle().lineHeight,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: checklistToneFg(theme(), 'accentText'),
                        flexShrink: 0,
                      }}
                    >
                      {tr('Checklist items in progress')}
                    </Text>
                  </If>
                </View>
              )}
            </List>
          </If>
          <If when={error()}>
            <Text
              style={[
                {
                  ...secondaryStyle(),
                  paddingHorizontal: 12,
                  paddingVertical: 8,
                  color: checklistToneFg(theme(), 'danger'),
                },
                { userSelect: 'text' },
              ]}
            >
              {error()}
            </Text>
          </If>
        </View>
      );
    },
  };
}
