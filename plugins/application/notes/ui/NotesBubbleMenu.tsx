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

import { Scroll, Text, View, type JSX } from 'nsh';
import { command, Input, toggleMark, type RichEditorSession } from 'nsh/base';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  fontWeights,
  radius,
  sheetStyle,
  stateLayer,
  textTooltip,
} from '../../../../products/maka/workbench/app/ui';
import type { SlashItem } from './editorExtensions';

export interface WikiSuggestionItem {
  readonly title: string;
  readonly subtitle: string;
  readonly isNew?: boolean;
}

export interface NotesBubbleMenuProps {
  readonly editor: RichEditorSession;
  readonly slashItems: () => readonly SlashItem[];
  readonly slashQuery: () => string | null;
  readonly slashIndex: () => number;
  readonly onRunSlashItem: (item: SlashItem) => void;
  readonly wikiItems: () => readonly WikiSuggestionItem[];
  readonly wikiQuery: () => string | null;
  readonly wikiIndex: () => number;
  readonly onRunWikiItem: (item: WikiSuggestionItem) => void;
  readonly selectionNonEmpty: () => boolean;
  readonly selectionTick: () => number;
  readonly linkEditing: () => boolean;
  readonly linkDraft: () => string;
  readonly onStartLinkEdit: () => void;
  readonly onLinkDraftChange: (value: string) => void;
  readonly onSubmitLink: () => void;
  readonly askEditing: () => boolean;
  readonly askDraft: () => string;
  readonly onStartAsk: () => void;
  readonly onAskDraftChange: (value: string) => void;
  readonly onCancelAsk: () => void;
  readonly onSubmitAsk: () => void;
  readonly onQuoteSelection: () => void;
}

function isMarkOrHeadingActive(
  editor: RichEditorSession,
  name: string,
  attrs?: Record<string, unknown>,
): boolean {
  try {
    return attrs ? editor.isActive(name, attrs) : editor.isActive(name);
  } catch {
    return false;
  }
}

export function renderNotesBubbleMenu(props: NotesBubbleMenuProps): JSX.Element | undefined {
  if (props.slashQuery() !== null && props.slashItems().length > 0) {
    return (
      <View
        style={{
          ...sheetStyle(12),
          width: 280,
          maxHeight: 260,
          padding: 6,
        }}
      >
        <Scroll style={{ maxHeight: 248 }}>
          <Each of={props.slashItems()} key={(item) => item.id}>
            {(item, idx) => (
              <Button
                accessibilityLabel={tr(item().label)}
                onPress={() => props.onRunSlashItem(item())}
                style={{
                  minHeight: 34,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    idx() === props.slashIndex() ? stateLayer('selected') : 'transparent',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
              >
                <Icon name={item().icon} size={14} color={C.accentText} />
                <View style={{ flex: 1, minWidth: 0 }}>
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: C.text,
                      fontWeight: fontWeights.medium,
                    }}
                  >
                    {tr(item().label)}
                  </Text>
                  <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                    {tr(item().detail)}
                  </Text>
                </View>
              </Button>
            )}
          </Each>
        </Scroll>
      </View>
    );
  }

  if (props.wikiQuery() !== null && props.wikiItems().length > 0) {
    return (
      <View
        style={{
          ...sheetStyle(12),
          width: 280,
          maxHeight: 240,
          padding: 6,
        }}
      >
        <Scroll style={{ maxHeight: 228 }}>
          <Each of={props.wikiItems()} key={(item) => `${item.title}:${item.isNew ? '1' : '0'}`}>
            {(item, idx) => (
              <Button
                accessibilityLabel={tr('Link to {title}', { title: item().title })}
                onPress={() => props.onRunWikiItem(item())}
                style={{
                  minHeight: 34,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(8),
                  backgroundColor:
                    idx() === props.wikiIndex() ? stateLayer('selected') : 'transparent',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
              >
                <Icon name={item().isNew ? 'plus' : 'link'} size={13} color={C.accentText} />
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
            )}
          </Each>
        </Scroll>
      </View>
    );
  }

  if (!props.selectionNonEmpty() && !props.askEditing()) return undefined;

  const active = (name: string, attrs?: Record<string, unknown>) => {
    props.selectionTick();
    return isMarkOrHeadingActive(props.editor, name, attrs);
  };

  const formatBtnStyle = (on: boolean) => ({
    width: 28,
    height: 28,
    borderRadius: radius(6),
    backgroundColor: on ? stateLayer('selected') : 'transparent',
    alignItems: 'center' as const,
    justifyContent: 'center' as const,
  });

  if (props.askEditing()) {
    return (
      <View
        style={{
          ...sheetStyle(10),
          flexDirection: 'row',
          alignItems: 'center',
          padding: 6,
          gap: 6,
        }}
      >
        <Icon name="ask" size={14} color={C.accentText} />
        <Input
          value={props.askDraft()}
          onChange={({ value }) => props.onAskDraftChange(value)}
          onSubmit={props.onSubmitAsk}
          placeholder={tr('Comment on selection…')}
          autoFocus
          style={{
            ...captionTextStyle,
            width: 240,
            height: 26,
            paddingHorizontal: 8,
            borderRadius: radius(6),
            backgroundColor: C.panel,
            color: C.text,
          }}
        />
        <Button
          accessibilityLabel={tr('Send')}
          onPress={props.onSubmitAsk}
          style={{
            height: 26,
            paddingHorizontal: 10,
            borderRadius: radius(6),
            backgroundColor: C.accent,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ ...captionTextStyle, color: C.onAccent, fontWeight: fontWeights.medium }}>
            {tr('Send')}
          </Text>
        </Button>
        <Button
          accessibilityLabel={tr('Close')}
          onPress={props.onCancelAsk}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={12} color={C.muted} />
        </Button>
      </View>
    );
  }

  return (
    <View
      style={{
        ...sheetStyle(10),
        flexDirection: 'row',
        alignItems: 'center',
        padding: 4,
        gap: 2,
      }}
    >
      <Button
        accessibilityLabel={tr('Bold')}
        onPress={() => props.editor.run(toggleMark('bold'))}
        style={formatBtnStyle(active('bold'))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('bold') ? C.accentText : C.text,
            fontWeight: fontWeights.bold,
          }}
        >
          B
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Italic')}
        onPress={() => props.editor.run(toggleMark('italic'))}
        style={formatBtnStyle(active('italic'))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('italic') ? C.accentText : C.text,
            fontStyle: 'italic',
          }}
        >
          I
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Strikethrough')}
        onPress={() => props.editor.run(toggleMark('strike'))}
        style={formatBtnStyle(active('strike'))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('strike') ? C.accentText : C.text,
            textDecorationLine: 'line-through',
          }}
        >
          S
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Inline code')}
        onPress={() => props.editor.run(toggleMark('code'))}
        style={formatBtnStyle(active('code'))}
      >
        <Icon name="code" size={14} color={active('code') ? C.accentText : C.text} />
      </Button>
      <If
        when={props.linkEditing()}
        else={
          <Button
            accessibilityLabel={tr('Add or edit link')}
            onPress={props.onStartLinkEdit}
            style={formatBtnStyle(active('link'))}
          >
            <Icon name="link" size={13} color={active('link') ? C.accentText : C.text} />
          </Button>
        }
      >
        <Input
          value={props.linkDraft()}
          onChange={({ value }) => props.onLinkDraftChange(value)}
          onSubmit={props.onSubmitLink}
          placeholder="https://…"
          autoFocus
          style={{
            ...captionTextStyle,
            width: 150,
            height: 24,
            paddingHorizontal: 6,
            borderRadius: radius(5),
            backgroundColor: C.panel,
            color: C.text,
          }}
        />
      </If>
      <View style={{ width: 1, height: 16, backgroundColor: C.lineSoft, marginHorizontal: 2 }} />
      <Button
        accessibilityLabel={tr('Heading 1')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 1 }))}
        style={formatBtnStyle(active('heading', { level: 1 }))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('heading', { level: 1 }) ? C.accentText : C.text,
            fontWeight: fontWeights.semibold,
          }}
        >
          H1
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Heading 2')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 2 }))}
        style={formatBtnStyle(active('heading', { level: 2 }))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('heading', { level: 2 }) ? C.accentText : C.text,
            fontWeight: fontWeights.semibold,
          }}
        >
          H2
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Heading 3')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 3 }))}
        style={formatBtnStyle(active('heading', { level: 3 }))}
      >
        <Text
          style={{
            ...captionTextStyle,
            color: active('heading', { level: 3 }) ? C.accentText : C.text,
            fontWeight: fontWeights.semibold,
          }}
        >
          H3
        </Text>
      </Button>
      <View style={{ width: 1, height: 16, backgroundColor: C.lineSoft, marginHorizontal: 2 }} />
      <Button
        accessibilityLabel={tr('Quote to Session')}
        tooltip={textTooltip(() => tr('Quote to Session · ⌘L'))}
        onPress={props.onQuoteSelection}
        style={{
          height: 28,
          paddingHorizontal: 8,
          borderRadius: radius(6),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
        }}
      >
        <Icon name="snippet" size={13} color={C.secondary} />
        <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
          {tr('Quote')}
        </Text>
      </Button>
      <Button
        accessibilityLabel={tr('Ask Agent')}
        tooltip={textTooltip(() => `${tr('Ask Agent')} · ⌘K`)}
        onPress={props.onStartAsk}
        style={{
          height: 28,
          paddingHorizontal: 8,
          borderRadius: radius(6),
          backgroundColor: stateLayer('selected'),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
        }}
      >
        <Icon name="ask" size={14} color={C.accentText} />
        <Text style={{ ...captionTextStyle, color: C.accentText, fontWeight: fontWeights.medium }}>
          {tr('Ask Agent')}
        </Text>
      </Button>
    </View>
  );
}
