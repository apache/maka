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
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import type { OutlineHeading } from './markdownCodec';
import type { CollectionDocSummary, PersonalNote, WorkspaceMarkdownFile } from './store';

export interface NotesDocListProps {
  notes: () => readonly PersonalNote[];
  workspaceDocs: () => readonly WorkspaceMarkdownFile[];
  isPersonalSelected: (id: string) => boolean;
  isWorkspaceSelected: (label: string) => boolean;
  onCreateNew: () => void;
  onOpenPersonal: (id: string) => void;
  onOpenWorkspace: (file: WorkspaceMarkdownFile) => void;
}

export function NotesDocList(props: NotesDocListProps) {
  return (
    <View style={{ gap: 12 }}>
      <View style={{ gap: 2 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingHorizontal: 8,
            paddingVertical: 4,
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.muted, fontWeight: fontWeights.medium }}>
            {tr('Notes')}
          </Text>
          <Button
            accessibilityLabel={tr('New note')}
            onPress={props.onCreateNew}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="plus" size={13} color={C.secondary} />
          </Button>
        </View>
        <Each of={props.notes()} key={(n) => n.id}>
          {(note) => {
            const selected = () => props.isPersonalSelected(note().id);
            return (
              <Button
                accessibilityLabel={note().title}
                onPress={() => props.onOpenPersonal(note().id)}
                style={{
                  minHeight: 30,
                  paddingHorizontal: 8,
                  borderRadius: radius(8),
                  backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <Icon name="note" size={13} color={selected() ? C.accentText : C.muted} />
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      color: selected() ? C.text : C.secondary,
                      flex: 1,
                      minWidth: 0,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {note().title}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>

      <If when={props.workspaceDocs().length > 0}>
        <View style={{ gap: 2 }}>
          <Text
            style={{
              ...captionTextStyle,
              color: C.muted,
              fontWeight: fontWeights.medium,
              paddingHorizontal: 8,
              paddingVertical: 4,
            }}
          >
            {tr('Workspace Markdown')}
          </Text>
          <Each of={props.workspaceDocs()} key={(f) => f.label}>
            {(file) => {
              const selected = () => props.isWorkspaceSelected(file().label);
              return (
                <Button
                  accessibilityLabel={file().label}
                  onPress={() => props.onOpenWorkspace(file())}
                  style={{
                    minHeight: 30,
                    paddingHorizontal: 8,
                    borderRadius: radius(8),
                    backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="markdown" size={13} color={selected() ? C.accentText : C.muted} />
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        color: selected() ? C.text : C.secondary,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {file().title}
                  </Text>
                </Button>
              );
            }}
          </Each>
        </View>
      </If>
    </View>
  );
}

export interface NotesFullscreenSidebarProps extends NotesDocListProps {
  outline: () => readonly OutlineHeading[];
  outgoingLinks: () => readonly string[];
  backlinks: () => readonly CollectionDocSummary[];
  onJumpToHeading: (heading: OutlineHeading) => void;
  onOpenWikiLink: (target: string) => void;
  onOpenBacklink: (item: CollectionDocSummary) => void;
}

export function NotesFullscreenSidebar(props: NotesFullscreenSidebarProps) {
  return (
    <View
      style={{
        width: 240,
        borderRightWidth: lineWidth(),
        borderRightColor: C.lineSoft,
        backgroundColor: C.chrome,
      }}
    >
      <Scroll style={{ flex: 1 }} contentStyle={{ padding: 10, gap: 16 }}>
        <NotesDocList
          notes={props.notes}
          workspaceDocs={props.workspaceDocs}
          isPersonalSelected={props.isPersonalSelected}
          isWorkspaceSelected={props.isWorkspaceSelected}
          onCreateNew={props.onCreateNew}
          onOpenPersonal={props.onOpenPersonal}
          onOpenWorkspace={props.onOpenWorkspace}
        />

        <If when={props.outline().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Outline')}
            </Text>
            <Each of={props.outline()} key={(h) => `${h.index}:${h.text}`}>
              {(heading) => (
                <Button
                  accessibilityLabel={tr('Jump to {heading}', { heading: heading().text })}
                  onPress={() => props.onJumpToHeading(heading())}
                  style={{
                    minHeight: 26,
                    paddingLeft: 8 + Math.max(0, heading().level - 1) * 10,
                    paddingRight: 8,
                    borderRadius: radius(6),
                    justifyContent: 'center',
                    alignItems: 'flex-start',
                  }}
                >
                  <Text style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 1 }]}>
                    {heading().text}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>

        <If when={props.outgoingLinks().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Linked Pages')}
            </Text>
            <Each of={props.outgoingLinks()} key={(target) => target}>
              {(target) => (
                <Button
                  accessibilityLabel={tr('Open linked page {title}', { title: target() })}
                  onPress={() => props.onOpenWikiLink(target())}
                  style={{
                    minHeight: 28,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="right" size={11} color={C.accentText} />
                  <Text
                    style={[
                      { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {target()}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>

        <If when={props.backlinks().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Backlinks')}
            </Text>
            <Each of={props.backlinks()} key={(item) => item.key}>
              {(item) => (
                <Button
                  accessibilityLabel={tr('Open backlink {title}', { title: item().title })}
                  onPress={() => props.onOpenBacklink(item())}
                  style={{
                    minHeight: 28,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="back" size={11} color={C.muted} />
                  <Text
                    style={[
                      { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {item().title}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>
      </Scroll>
    </View>
  );
}
