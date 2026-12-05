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

import { Scroll, Text, View } from 'nsh';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import {
  Button,
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  sectionHeaderTextStyle,
} from '../../../../products/maka/workbench/app/ui';
import type { NoteStatus } from './markdownCodec';
import type { CollectionDocSummary } from './store';

const STATUS_COLUMNS: readonly { status: NoteStatus; label: string; color: string }[] = [
  { status: 'todo', label: 'To Do', color: C.secondary },
  { status: 'in-progress', label: 'In Progress', color: C.accentText },
  { status: 'done', label: 'Done', color: C.success },
];

const nextStatus = (current: NoteStatus): NoteStatus => {
  if (current === 'todo') return 'in-progress';
  if (current === 'in-progress') return 'done';
  return 'todo';
};

const statusLabel = (status: NoteStatus): string =>
  STATUS_COLUMNS.find((c) => c.status === status)?.label ?? 'To Do';

const statusColor = (status: NoteStatus): string =>
  STATUS_COLUMNS.find((c) => c.status === status)?.color ?? C.secondary;

export function NotesTableView(props: {
  items: () => readonly CollectionDocSummary[];
  onOpen: (item: CollectionDocSummary) => void;
  onChangeStatus: (item: CollectionDocSummary, status: NoteStatus) => void;
  onCreateNew: () => void;
}) {
  return (
    <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ padding: 16, gap: 8 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 10,
          paddingVertical: 6,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
          gap: 10,
        }}
      >
        <Text style={{ ...sectionHeaderTextStyle(), flex: 2 }}>Title</Text>
        <Text style={{ ...sectionHeaderTextStyle(), width: 90 }}>Status</Text>
        <Text style={{ ...sectionHeaderTextStyle(), width: 108 }}>Tags</Text>
        <Text style={{ ...sectionHeaderTextStyle(), width: 60 }}>Priority</Text>
      </View>

      <Each of={props.items()} key={(item) => item.key}>
        {(item) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 10,
              paddingVertical: 8,
              borderRadius: radius(8),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              gap: 10,
            }}
          >
            <Button
              accessibilityLabel={`Open ${item().title}`}
              onPress={() => props.onOpen(item())}
              style={{ flex: 2, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6 }}
            >
              <Icon
                name={item().scope === 'workspace' ? 'markdown' : 'note'}
                size={13}
                color={C.accentText}
              />
              <View style={{ flex: 1, minWidth: 0 }}>
                <Text
                  style={[
                    { ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium },
                    { numberOfLines: 1 },
                  ]}
                >
                  {item().title}
                </Text>
                <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                  {item().subtitle}
                </Text>
              </View>
            </Button>

            <Button
              accessibilityLabel={`Cycle status for ${item().title}`}
              onPress={() => props.onChangeStatus(item(), nextStatus(item().meta.status))}
              style={{
                width: 90,
                height: 24,
                paddingHorizontal: 8,
                borderRadius: radius(999),
                backgroundColor: C.raised,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    color: statusColor(item().meta.status),
                    fontWeight: fontWeights.medium,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {statusLabel(item().meta.status)}
              </Text>
            </Button>

            <View style={{ width: 108, flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
              <Each of={item().meta.tags.slice(0, 2)} key={(tag) => tag}>
                {(tag) => (
                  <View
                    style={{
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                      borderRadius: radius(6),
                      backgroundColor: C.raised,
                    }}
                  >
                    <Text
                      style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 1 }]}
                    >
                      {tag()}
                    </Text>
                  </View>
                )}
              </Each>
            </View>

            <Text
              style={[{ ...captionTextStyle, width: 60, color: C.muted }, { numberOfLines: 1 }]}
            >
              {item().meta.priority ?? '—'}
            </Text>
          </View>
        )}
      </Each>

      <Button
        accessibilityLabel="Add document row"
        onPress={props.onCreateNew}
        style={{
          height: 32,
          paddingHorizontal: 10,
          borderRadius: radius(8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          alignSelf: 'flex-start',
        }}
      >
        <Icon name="plus" size={13} color={C.muted} />
        <Text style={{ ...captionTextStyle, color: C.muted }}>New note</Text>
      </Button>
    </Scroll>
  );
}

export function NotesBoardView(props: {
  items: () => readonly CollectionDocSummary[];
  onOpen: (item: CollectionDocSummary) => void;
  onChangeStatus: (item: CollectionDocSummary, status: NoteStatus) => void;
}) {
  return (
    <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ padding: 14 }}>
      <Scroll horizontal contentStyle={{ flexDirection: 'row', alignItems: 'flex-start', gap: 12 }}>
        <Each of={[...STATUS_COLUMNS]} key={(col) => col.status}>
          {(col) => {
            const cards = () => props.items().filter((item) => item.meta.status === col().status);
            return (
              <View
                style={{
                  width: 256,
                  borderRadius: radius(12),
                  backgroundColor: C.chrome,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  padding: 10,
                  gap: 8,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    paddingHorizontal: 4,
                  }}
                >
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: col().color,
                      fontWeight: fontWeights.semibold,
                      flex: 1,
                    }}
                  >
                    {col().label}
                  </Text>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{cards().length}</Text>
                </View>

                <View style={{ gap: 8 }}>
                  <Each of={cards()} key={(card) => card.key}>
                    {(card) => (
                      <View
                        style={{
                          borderRadius: radius(10),
                          backgroundColor: C.card,
                          borderWidth: lineWidth(),
                          borderColor: C.lineSoft,
                          padding: 10,
                          gap: 6,
                        }}
                      >
                        <Button
                          accessibilityLabel={`Open ${card().title}`}
                          onPress={() => props.onOpen(card())}
                          style={{ alignItems: 'flex-start', gap: 2 }}
                        >
                          <Text
                            style={[
                              {
                                ...captionTextStyle,
                                color: C.text,
                                fontWeight: fontWeights.medium,
                              },
                              { numberOfLines: 2 },
                            ]}
                          >
                            {card().title}
                          </Text>
                          <Text
                            style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}
                          >
                            {card().subtitle}
                          </Text>
                        </Button>

                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 4,
                            flexWrap: 'wrap',
                          }}
                        >
                          <If when={Boolean(card().meta.priority)}>
                            <View
                              style={{
                                paddingHorizontal: 6,
                                paddingVertical: 1,
                                borderRadius: radius(6),
                                backgroundColor: C.raised,
                              }}
                            >
                              <Text style={{ ...captionTextStyle, color: C.warning }}>
                                {card().meta.priority!}
                              </Text>
                            </View>
                          </If>
                          <Each of={card().meta.tags.slice(0, 2)} key={(tag) => tag}>
                            {(tag) => (
                              <View
                                style={{
                                  paddingHorizontal: 6,
                                  paddingVertical: 1,
                                  borderRadius: radius(6),
                                  backgroundColor: C.raised,
                                }}
                              >
                                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                                  {tag()}
                                </Text>
                              </View>
                            )}
                          </Each>
                          <View style={{ flex: 1 }} />
                          <Button
                            accessibilityLabel={`Move ${card().title} to next status`}
                            onPress={() =>
                              props.onChangeStatus(card(), nextStatus(card().meta.status))
                            }
                            style={{
                              width: 22,
                              height: 22,
                              borderRadius: radius(6),
                              alignItems: 'center',
                              justifyContent: 'center',
                            }}
                          >
                            <Icon name="right" size={12} color={C.muted} />
                          </Button>
                        </View>
                      </View>
                    )}
                  </Each>
                </View>
              </View>
            );
          }}
        </Each>
      </Scroll>
    </Scroll>
  );
}
