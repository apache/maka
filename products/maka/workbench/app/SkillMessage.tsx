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

import { cleanup, computed, Text, View } from 'nsh';
import type { JSX } from 'nsh';
import {
  searchMatchBackground,
  splitHighlightRuns,
  type BindSearchHighlight,
  type FindTextRange,
} from './conversationFindCore';
import { RichInput } from './RichInput';
import { MarkdownBody } from './MarkdownBody';
import { SourceText } from './SourceText';
import { messageBytes, type Row } from './history';
import type { MessageSelection } from './messageSelection';
import { userMessagePresentation } from './skillMessageCore';
import { skillTokenGroupVisibleText, splitSkillTokenSegments } from './skillTokenText';
import { appearance } from './appearance';
import {
  darkBackground,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';

export { userMessagePresentation };

export function SkillMessage(props: {
  row(): Row;
  presentation(): ReturnType<typeof userMessagePresentation>;
  sourceId: string;
  sessionId: string;
  galleryOwner?: string | (() => string | undefined);
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  userScroll(): void;
  openSession?(sessionId: string): void;
  virtualized?: boolean;
  menu?(body: JSX.Element): JSX.Element;
  selection?: MessageSelection;
  bindSearch?: BindSearchHighlight;
}) {
  const wrap = (body: JSX.Element) => (props.menu ? props.menu(body) : body);
  const plainSearch = computed(() => {
    const bound = props.bindSearch?.('plain');
    if (bound) cleanup(() => bound.dispose());
    return bound;
  });
  const plainHighlight = () => plainSearch()?.highlight() ?? null;
  const hasPlainHighlight = () => (plainSearch()?.ranges().length ?? 0) > 0;
  const openSessionRef = (sessionId?: string, rootId?: string) => {
    if (!sessionId || !props.openSession) return;
    if (rootId) {
      void props.openLink(`maka://root/${rootId}/session/${sessionId}`, () => false);
      return;
    }
    props.openSession(sessionId);
  };
  const localRangesForGroup = (
    groupIndex: number,
    groups: readonly { text: string; offset: number }[],
  ) => {
    const active = plainHighlight?.();
    if (!active || active.ranges.length === 0) return null;
    let groupStart = 0;
    for (let i = 0; i < groupIndex; i += 1) {
      groupStart += skillTokenGroupVisibleText(groups[i]!).length;
    }
    const groupEnd = groupStart + skillTokenGroupVisibleText(groups[groupIndex]!).length;
    const local: { range: FindTextRange; globalIndex: number }[] = [];
    for (let i = 0; i < active.ranges.length; i += 1) {
      const range = active.ranges[i]!;
      const start = Math.max(range.start, groupStart);
      const end = Math.min(range.end, groupEnd);
      if (end > start) {
        local.push({ range: { start: start - groupStart, end: end - groupStart }, globalIndex: i });
      }
    }
    return { local, current: active.current };
  };
  const theme = () => useResolvedTheme();
  const readingStyle = () =>
    resolveReadingTextStyle(theme(), { chatLineSpacing: appearance.chatLineSpacing() });
  const tokenPillStyle = (hitKind: 'none' | 'match' | 'current') => {
    const t = theme();
    const bg =
      hitKind === 'none'
        ? withAlpha(t.colors.accent, 0.14)
        : searchMatchBackground(t.dark, hitKind === 'current');
    const panelFill = resolveOpaqueLayer(bg, t.surfaces.panel.background);
    const groupFill = resolveOpaqueLayer(bg, t.surfaces.group.background);
    const fg = resolveReadableToneAcross(t.colors.accentText, [panelFill, groupFill], {
      dark: darkBackground(panelFill),
      highContrast: t.highContrast,
    });
    return {
      color: fg,
      backgroundColor: bg,
      borderRadius: t.terminal ? 0 : resolveThemeNominalRadius(t, 4),
      fontWeight: '500' as const,
    };
  };
  return (
    <If
      when={props.presentation().kind === 'markdown'}
      else={
        <If
          when={props.presentation().kind === 'tokens'}
          else={wrap(
            <View
              ref={(node) => props.selection?.bindArea('plain', node)}
              selectable
              onSelectionChange={(event) =>
                props.selection?.set(event.text, 'plain', {
                  pageBounds: event.pageBounds,
                  dragging: event.dragging,
                })
              }
            >
              <Text style={{ ...readingStyle(), color: theme().colors.text }}>
                <SourceText row={props.row} sourceId={props.sourceId} highlight={plainHighlight} />
              </Text>
            </View>,
          )}
        >
          <If
            when={!hasPlainHighlight()}
            else={wrap(
              <View
                ref={(node) => props.selection?.bindArea('plain', node)}
                selectable
                onSelectionChange={(event) =>
                  props.selection?.set(event.text, 'plain', {
                    pageBounds: event.pageBounds,
                    dragging: event.dragging,
                  })
                }
                style={{ width: '100%', minWidth: 0 }}
              >
                <Each
                  of={(() => {
                    const presentation = props.presentation();
                    if (presentation.kind !== 'tokens') return [];
                    return presentation.groups.map((group, index) => ({
                      group,
                      index,
                      groups: presentation.groups,
                    }));
                  })()}
                  key={(entry) => entry.group.offset}
                >
                  {(entry) => {
                    const group = () => entry().group;
                    const segments = () => {
                      const g = group();
                      let runningBytes = g.offset;
                      return splitSkillTokenSegments(g).map((seg) => {
                        const byteOffset = runningBytes;
                        runningBytes += messageBytes(seg.text);
                        return { ...seg, byteOffset };
                      });
                    };
                    const matchInfo = () => localRangesForGroup(entry().index, entry().groups);
                    return (
                      <Text style={{ ...readingStyle(), color: theme().colors.text }}>
                        <Each of={segments()} key={(seg) => `${seg.kind}:${seg.start}`}>
                          {(seg) => {
                            const byteOffset = () => seg().byteOffset;
                            const slices = (): readonly {
                              text: string;
                              kind: 'plain' | 'match' | 'current';
                              offset: number;
                              byteOffset: number;
                            }[] => {
                              const item = seg();
                              if (item.kind !== 'text') return [];
                              const info = matchInfo();
                              if (!info) {
                                return [
                                  {
                                    text: item.text,
                                    kind: 'plain',
                                    offset: 0,
                                    byteOffset: item.byteOffset,
                                  },
                                ];
                              }
                              const segRanges: FindTextRange[] = [];
                              let currentLocal: number | null = null;
                              for (const entryRange of info.local) {
                                const start = Math.max(entryRange.range.start, item.visibleStart);
                                const end = Math.min(entryRange.range.end, item.visibleEnd);
                                if (end <= start) continue;
                                if (entryRange.globalIndex === info.current) {
                                  currentLocal = segRanges.length;
                                }
                                segRanges.push({
                                  start: start - item.visibleStart,
                                  end: end - item.visibleStart,
                                });
                              }
                              let runningBytes = item.byteOffset;
                              return splitHighlightRuns(item.text, segRanges, currentLocal).map(
                                (run) => {
                                  const runByteOffset = runningBytes;
                                  runningBytes += messageBytes(run.text);
                                  return { ...run, byteOffset: runByteOffset };
                                },
                              );
                            };
                            const hitKind = (): 'none' | 'match' | 'current' => {
                              const item = seg();
                              if (item.kind === 'text') return 'none';
                              const info = matchInfo();
                              if (!info) return 'none';
                              let matched = false;
                              for (const entryRange of info.local) {
                                if (
                                  entryRange.range.end <= item.visibleStart ||
                                  entryRange.range.start >= item.visibleEnd
                                ) {
                                  continue;
                                }
                                if (entryRange.globalIndex === info.current) return 'current';
                                matched = true;
                              }
                              return matched ? 'match' : 'none';
                            };
                            return (
                              <If
                                when={seg().kind === 'text'}
                                else={
                                  <Text
                                    textSource={{ id: props.sourceId, offset: byteOffset() }}
                                    onPress={
                                      seg().kind === 'session' && props.openSession
                                        ? () => {
                                            const item = seg();
                                            if (item.kind === 'session') {
                                              openSessionRef(item.sessionId, item.rootId);
                                            }
                                          }
                                        : undefined
                                    }
                                    style={tokenPillStyle(hitKind())}
                                  >
                                    {(() => {
                                      const item = seg();
                                      return item.kind === 'session' ? item.label : item.text;
                                    })()}
                                  </Text>
                                }
                              >
                                <Each
                                  of={slices()}
                                  key={(slice) => `${slice.offset}:${slice.text.length}`}
                                >
                                  {(slice) => (
                                    <Text
                                      textSource={{
                                        id: props.sourceId,
                                        offset: slice().byteOffset,
                                      }}
                                      style={
                                        slice().kind === 'plain'
                                          ? undefined
                                          : {
                                              backgroundColor: searchMatchBackground(
                                                theme().dark,
                                                slice().kind === 'current',
                                              ),
                                            }
                                      }
                                    >
                                      {slice().text}
                                    </Text>
                                  )}
                                </Each>
                              </If>
                            );
                          }}
                        </Each>
                      </Text>
                    );
                  }}
                </Each>
              </View>,
            )}
          >
            {wrap(
              <View style={{ width: '100%', minWidth: 0 }}>
                <Each
                  of={(() => {
                    const presentation = props.presentation();
                    return presentation.kind === 'tokens' ? presentation.groups : [];
                  })()}
                  key={(group) => group.offset}
                >
                  {(group) => (
                    <RichInput
                      accessibilityLabel={group().text}
                      value={group().text}
                      readonly
                      onSelectionChange={({ start, end }) => {
                        const from = Math.min(start, end);
                        const to = Math.max(start, end);
                        props.selection?.set(
                          group().text.slice(from, to),
                          `token:${group().offset}`,
                        );
                      }}
                      onBlur={() => props.selection?.set('', `token:${group().offset}`)}
                      onOpenSessionReference={
                        props.openSession
                          ? ({ sessionId, rootId }) => {
                              if (rootId) {
                                void props.openLink(
                                  `maka://root/${rootId}/session/${sessionId}`,
                                  () => false,
                                );
                                return;
                              }
                              props.openSession?.(sessionId);
                            }
                          : undefined
                      }
                      autoFocus={false}
                      placeholder=""
                      sourceId={props.sourceId}
                      sourceOffset={group().offset}
                      style={{ width: '100%', minWidth: 0, flexShrink: 0 }}
                    />
                  )}
                </Each>
              </View>,
            )}
          </If>
        </If>
      }
    >
      <MarkdownBody
        row={props.row}
        sourceId={props.sourceId}
        sessionId={props.sessionId}
        galleryOwner={props.galleryOwner}
        interactiveBlocks={false}
        virtualized={props.virtualized}
        openLink={props.openLink}
        userScroll={props.userScroll}
        menu={props.menu}
        selection={props.selection}
        bindSearch={props.bindSearch}
      />
    </If>
  );
}
