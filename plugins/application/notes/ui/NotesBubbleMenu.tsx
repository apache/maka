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
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  lookRadius,
  resolveButtonRecipe,
  resolveOpaqueLayer,
  resolveReadableToneForeground,
  resolveSheetStyle,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { SlashItem } from './editorExtensions';
import type { ExternalLinkSpan, InlineNoteLinkSpan } from './noteLinks';
import type { CollectionDocSummary } from './store';

export interface WikiSuggestionItem {
  readonly key: string;
  readonly title: string;
  readonly subtitle: string;
  readonly scope?: 'personal' | 'workspace';
  readonly personalId?: string;
  readonly workspaceLabel?: string;
  readonly isNew?: boolean;
}

export type ActiveCaretLink =
  | {
      readonly kind: 'note-resolved';
      readonly span: InlineNoteLinkSpan;
      readonly item: CollectionDocSummary;
    }
  | {
      readonly kind: 'note-ambiguous';
      readonly span: InlineNoteLinkSpan;
      readonly candidates: readonly CollectionDocSummary[];
    }
  | {
      readonly kind: 'note-missing';
      readonly span: InlineNoteLinkSpan;
      readonly canCreate: boolean;
    }
  | {
      readonly kind: 'external';
      readonly span: ExternalLinkSpan;
    };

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
  readonly activeCaretLink?: () => ActiveCaretLink | null;
  readonly onOpenCaretLink?: () => void;
  readonly onCreateCaretLink?: () => void;
  readonly onSelectAmbiguousCandidate?: (item: CollectionDocSummary) => void;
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
  const theme = () => useResolvedTheme();
  const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
  const caption = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const fg = () => theme().surfaces.sheet.foregrounds;
  const primaryBtn = () =>
    resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'sheet' });
  const selectedQuietBtn = () =>
    resolveButtonRecipe(theme(), {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'sheet',
      selected: true,
    });
  const selectedRowBg = () =>
    resolveOpaqueLayer(selectedQuietBtn().backgroundColor, theme().surfaces.sheet.background);
  const selectedRowTitleFg = () =>
    resolveReadableToneForeground(fg().text, selectedRowBg(), theme());
  const selectedRowSubtitleFg = () =>
    resolveReadableToneForeground(fg().muted, selectedRowBg(), theme());

  if (props.slashQuery() !== null && props.slashItems().length > 0) {
    return (
      <View
        style={{
          ...resolveSheetStyle(theme(), { radius: 12 }),
          width: 280,
          maxHeight: 260,
          padding: 6,
        }}
      >
        <Scroll style={{ maxHeight: 248 }}>
          <Each of={props.slashItems()} key={(item) => item.id}>
            {(item, idx) => (
              <Button
                emphasis="quiet"
                surface="sheet"
                size="sm"
                selected={idx() === props.slashIndex()}
                accessibilityLabel={tr(item().label)}
                onPress={() => props.onRunSlashItem(item())}
                style={{
                  minHeight: 34,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: r(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 8,
                }}
              >
                <Icon
                  name={item().icon}
                  size={14}
                  color={
                    idx() === props.slashIndex() ? selectedQuietBtn().iconColor : fg().accentText
                  }
                />
                <View style={{ flex: 1, minWidth: 0 }}>
                  <Text
                    style={{
                      ...caption(),
                      color: idx() === props.slashIndex() ? selectedRowTitleFg() : fg().text,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {tr(item().label)}
                  </Text>
                  <Text
                    style={[
                      {
                        ...caption(),
                        color: idx() === props.slashIndex() ? selectedRowSubtitleFg() : fg().muted,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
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
          ...resolveSheetStyle(theme(), { radius: 12 }),
          width: 280,
          maxHeight: 240,
          padding: 6,
        }}
      >
        <Scroll style={{ maxHeight: 228 }}>
          <Each of={props.wikiItems()} key={(item) => item.key}>
            {(item, idx) => (
              <Button
                emphasis="quiet"
                surface="sheet"
                size="sm"
                selected={idx() === props.wikiIndex()}
                accessibilityLabel={tr('Link to {title}', { title: item().title })}
                onPress={() => props.onRunWikiItem(item())}
                style={{
                  minHeight: 34,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: r(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 8,
                }}
              >
                <Icon
                  name={item().isNew ? 'plus' : 'link'}
                  size={13}
                  color={
                    idx() === props.wikiIndex() ? selectedQuietBtn().iconColor : fg().accentText
                  }
                />
                <View style={{ flex: 1, minWidth: 0 }}>
                  <Text
                    style={[
                      {
                        ...caption(),
                        color: idx() === props.wikiIndex() ? selectedRowTitleFg() : fg().text,
                        fontWeight: FONT_WEIGHTS.medium,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {item().title}
                  </Text>
                  <Text
                    style={[
                      {
                        ...caption(),
                        color: idx() === props.wikiIndex() ? selectedRowSubtitleFg() : fg().muted,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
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

  const caretLink = props.activeCaretLink?.() ?? null;
  if (!props.selectionNonEmpty() && !props.askEditing()) {
    if (!caretLink) return undefined;
    if (caretLink.kind === 'external') {
      return (
        <View
          testID="notes-inline-link-bar"
          style={{
            ...resolveSheetStyle(theme(), { radius: 10 }),
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 8,
            paddingVertical: 5,
            gap: 8,
            maxWidth: 340,
          }}
        >
          <Icon name="globe" size={13} color={fg().accentText} />
          <Text
            style={[
              { ...caption(), color: fg().secondary, flexShrink: 1, minWidth: 0 },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {caretLink.span.href}
          </Text>
          <Button
            emphasis="primary"
            surface="sheet"
            size="sm"
            testID="notes-inline-link-open"
            accessibilityLabel={tr('Open link')}
            onPress={() => props.onOpenCaretLink?.()}
            style={{
              minHeight: 0,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            <Text
              style={{
                ...caption(),
                color: primaryBtn().foregroundColor,
                fontWeight: FONT_WEIGHTS.semibold,
              }}
            >
              {tr('Open')}
            </Text>
          </Button>
        </View>
      );
    }
    if (caretLink.kind === 'note-ambiguous') {
      return (
        <View
          testID="notes-inline-link-ambiguous"
          style={{
            ...resolveSheetStyle(theme(), { radius: 10 }),
            width: 300,
            maxHeight: 220,
            padding: 6,
            gap: 4,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              paddingHorizontal: 6,
              paddingVertical: 2,
            }}
          >
            <Icon
              name="info"
              size={13}
              color={resolveSurfaceStatusForeground(theme(), 'sheet', 'warning')}
            />
            <Text
              style={[
                { ...caption(), color: fg().text, fontWeight: FONT_WEIGHTS.medium, flex: 1 },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {tr('Multiple pages match {target}', { target: caretLink.span.target })}
            </Text>
          </View>
          <Scroll style={{ maxHeight: 168 }}>
            <Each of={caretLink.candidates} key={(candidate) => candidate.key}>
              {(candidate) => (
                <Button
                  emphasis="quiet"
                  surface="sheet"
                  size="sm"
                  accessibilityLabel={tr('Open linked page {title}', { title: candidate().title })}
                  onPress={() => props.onSelectAmbiguousCandidate?.(candidate())}
                  style={{
                    minHeight: 32,
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                    borderRadius: r(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 8,
                  }}
                >
                  <Icon name="note" size={12} color={fg().accentText} />
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text
                      style={[
                        { ...caption(), color: fg().text, fontWeight: FONT_WEIGHTS.medium },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {candidate().title}
                    </Text>
                    <Text
                      style={[
                        { ...caption(), color: fg().muted },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {candidate().personalId ?? candidate().subtitle}
                    </Text>
                  </View>
                </Button>
              )}
            </Each>
          </Scroll>
        </View>
      );
    }
    const exists = caretLink.kind === 'note-resolved';
    const canCreate = caretLink.kind === 'note-missing' ? caretLink.canCreate : false;
    return (
      <View
        testID="notes-inline-link-bar"
        style={{
          ...resolveSheetStyle(theme(), { radius: 10 }),
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 8,
          paddingVertical: 5,
          gap: 8,
          maxWidth: 340,
        }}
      >
        <Icon
          name={exists ? 'note' : canCreate ? 'plus' : 'info'}
          size={13}
          color={exists ? fg().accentText : fg().muted}
        />
        <View style={{ flexShrink: 1, minWidth: 0 }}>
          <Text
            style={[
              {
                ...caption(),
                color: exists ? fg().text : fg().secondary,
                fontWeight: FONT_WEIGHTS.medium,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {exists
              ? caretLink.item.title
              : tr('Page not found: {title}', { title: caretLink.span.target })}
          </Text>
          {exists ? (
            <Text
              style={[
                { ...caption(), color: fg().muted },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {caretLink.item.personalId ?? caretLink.item.subtitle}
            </Text>
          ) : null}
        </View>
        {exists || canCreate ? (
          <Button
            emphasis={exists ? 'primary' : 'quiet'}
            surface="sheet"
            size="sm"
            selected={!exists}
            testID={exists ? 'notes-inline-link-open' : 'notes-inline-link-create'}
            accessibilityLabel={
              exists
                ? tr('Open linked page {title}', { title: caretLink.item.title })
                : tr('Create note')
            }
            onPress={exists ? () => props.onOpenCaretLink?.() : () => props.onCreateCaretLink?.()}
            style={{
              minHeight: 0,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            <Text
              style={{
                ...caption(),
                color: exists ? primaryBtn().foregroundColor : selectedQuietBtn().foregroundColor,
                fontWeight: FONT_WEIGHTS.semibold,
              }}
            >
              {exists ? tr('Open') : tr('Create note')}
            </Text>
          </Button>
        ) : null}
      </View>
    );
  }

  const active = (name: string, attrs?: Record<string, unknown>) => {
    props.selectionTick();
    return isMarkOrHeadingActive(props.editor, name, attrs);
  };

  const formatBtnStyle = () => ({
    minHeight: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    width: 28,
    height: 28,
    borderRadius: r(6),
    alignItems: 'center' as const,
    justifyContent: 'center' as const,
  });

  if (props.askEditing()) {
    return (
      <View
        style={{
          ...resolveSheetStyle(theme(), { radius: 10 }),
          flexDirection: 'row',
          alignItems: 'center',
          padding: 6,
          gap: 6,
        }}
      >
        <Icon name="ask" size={14} color={fg().accentText} />
        <Input
          value={props.askDraft()}
          onChange={({ value }) => props.onAskDraftChange(value)}
          onSubmit={props.onSubmitAsk}
          placeholder={tr('Comment on selection…')}
          autoFocus
          style={{
            ...caption(),
            width: 240,
            height: 26,
            paddingHorizontal: 8,
            borderRadius: r(6),
            backgroundColor: theme().surfaces.panel.background,
            color: theme().surfaces.panel.foregrounds.text,
          }}
        />
        <Button
          emphasis="primary"
          surface="sheet"
          size="sm"
          accessibilityLabel={tr('Send')}
          onPress={props.onSubmitAsk}
          style={{
            minHeight: 0,
            height: 26,
            paddingHorizontal: 10,
            paddingVertical: 0,
            borderRadius: r(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text
            style={{
              ...caption(),
              color: primaryBtn().foregroundColor,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {tr('Send')}
          </Text>
        </Button>
        <Button
          emphasis="quiet"
          surface="sheet"
          size="sm"
          accessibilityLabel={tr('Close')}
          onPress={props.onCancelAsk}
          style={{
            minHeight: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            width: 24,
            height: 24,
            borderRadius: r(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={12} color={fg().muted} />
        </Button>
      </View>
    );
  }

  return (
    <View
      style={{
        ...resolveSheetStyle(theme(), { radius: 10 }),
        flexDirection: 'row',
        alignItems: 'center',
        padding: 4,
        gap: 2,
      }}
    >
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('bold')}
        accessibilityLabel={tr('Bold')}
        onPress={() => props.editor.run(toggleMark('bold'))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('bold') ? selectedQuietBtn().foregroundColor : fg().text,
            fontWeight: FONT_WEIGHTS.bold,
          }}
        >
          B
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('italic')}
        accessibilityLabel={tr('Italic')}
        onPress={() => props.editor.run(toggleMark('italic'))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('italic') ? selectedQuietBtn().foregroundColor : fg().text,
            fontStyle: 'italic',
          }}
        >
          I
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('strike')}
        accessibilityLabel={tr('Strikethrough')}
        onPress={() => props.editor.run(toggleMark('strike'))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('strike') ? selectedQuietBtn().foregroundColor : fg().text,
            textDecorationLine: 'line-through',
          }}
        >
          S
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('code')}
        accessibilityLabel={tr('Inline code')}
        onPress={() => props.editor.run(toggleMark('code'))}
        style={formatBtnStyle()}
      >
        <Icon
          name="code"
          size={14}
          color={active('code') ? selectedQuietBtn().iconColor : fg().text}
        />
      </Button>
      <If
        when={props.linkEditing()}
        else={
          <Button
            emphasis="quiet"
            surface="sheet"
            size="sm"
            selected={active('link')}
            accessibilityLabel={tr('Add or edit link')}
            onPress={props.onStartLinkEdit}
            style={formatBtnStyle()}
          >
            <Icon
              name="link"
              size={13}
              color={active('link') ? selectedQuietBtn().iconColor : fg().text}
            />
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
            ...caption(),
            width: 150,
            height: 24,
            paddingHorizontal: 6,
            borderRadius: r(5),
            backgroundColor: theme().surfaces.panel.background,
            color: theme().surfaces.panel.foregrounds.text,
          }}
        />
      </If>
      <View
        style={{
          width: 1,
          height: 16,
          backgroundColor: theme().colors.lineSoft,
          marginHorizontal: 2,
        }}
      />
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('heading', { level: 1 })}
        accessibilityLabel={tr('Heading 1')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 1 }))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('heading', { level: 1 }) ? selectedQuietBtn().foregroundColor : fg().text,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          H1
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('heading', { level: 2 })}
        accessibilityLabel={tr('Heading 2')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 2 }))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('heading', { level: 2 }) ? selectedQuietBtn().foregroundColor : fg().text,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          H2
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected={active('heading', { level: 3 })}
        accessibilityLabel={tr('Heading 3')}
        onPress={() => props.editor.run(command('toggleHeading', { level: 3 }))}
        style={formatBtnStyle()}
      >
        <Text
          style={{
            ...caption(),
            color: active('heading', { level: 3 }) ? selectedQuietBtn().foregroundColor : fg().text,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          H3
        </Text>
      </Button>
      <View
        style={{
          width: 1,
          height: 16,
          backgroundColor: theme().colors.lineSoft,
          marginHorizontal: 2,
        }}
      />
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        accessibilityLabel={tr('Quote to Session')}
        tooltip={<Tooltip content={tr('Quote to Session · ⌘L')} />}
        onPress={props.onQuoteSelection}
        style={{
          minHeight: 0,
          height: 28,
          paddingHorizontal: 8,
          paddingVertical: 0,
          borderRadius: r(6),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'center',
          gap: 4,
        }}
      >
        <Icon name="snippet" size={13} color={fg().secondary} />
        <Text style={{ ...caption(), color: fg().text, fontWeight: FONT_WEIGHTS.medium }}>
          {tr('Quote')}
        </Text>
      </Button>
      <Button
        emphasis="quiet"
        surface="sheet"
        size="sm"
        selected
        accessibilityLabel={tr('Ask Agent')}
        tooltip={<Tooltip content={`${tr('Ask Agent')} · ⌘K`} />}
        onPress={props.onStartAsk}
        style={{
          minHeight: 0,
          height: 28,
          paddingHorizontal: 8,
          paddingVertical: 0,
          borderRadius: r(6),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'center',
          gap: 4,
        }}
      >
        <Icon name="ask" size={14} color={selectedQuietBtn().iconColor} />
        <Text
          style={{
            ...caption(),
            color: selectedQuietBtn().foregroundColor,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {tr('Ask Agent')}
        </Text>
      </Button>
    </View>
  );
}
