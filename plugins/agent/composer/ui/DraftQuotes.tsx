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

import { effect, Scroll, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import type { ComposerSession } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { summarizeTextExcerpt } from '../../../../products/maka/workbench/app/bakaTranscriptCore';
import { ForwardedMessagesButton } from '../../../../products/maka/workbench/app/ForwardedMessages';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  IconButton,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  singleLineText,
  fontSizes,
  fontWeights,
} from '../../../../products/maka/workbench/app/ui';
import { Icon } from '../../../../products/maka/workbench/app/Icon';

const quoteLabel = (quote: QuoteRef) => quote.label || quote.source?.sessionName || '';
const quoteKey = (quote: QuoteRef) =>
  quote.transcript?.id ??
  `${quote.sourceMessageId ?? ''}\0${quote.sourceTurnId ?? ''}\0${quote.label ?? ''}\0${quote.source?.sessionId ?? ''}\0${quote.text}`;

function DraftQuoteItem(props: {
  quote(): QuoteRef;
  index(): number;
  editable(): boolean;
  focused(): boolean;
  onRequestFocus(): void;
  onClearFocus(): void;
  onNoteChange(note: string | null): boolean;
  onRemove(): void;
  focusEditor(): void;
  send?(): void;
}) {
  let inputRef: { focus(): void } | null = null;
  const open = signal(Boolean(props.quote().note));
  const localNote = signal(props.quote().note ?? '');
  const inputFocused = signal(false);
  const syncRejected = (rejectedValue?: string) => {
    const accepted = props.quote().note ?? '';
    // Step through the rejected text so controlled <Input> prop diffing emits a write back to accepted.
    if (rejectedValue !== undefined && rejectedValue !== accepted) localNote.set(rejectedValue);
    localNote.set(accepted);
  };

  // Sync external draft updates (e.g. restoreSend / retract) when not actively typing.
  effect(() => {
    const external = props.quote().note ?? '';
    if (!inputFocused()) {
      localNote.set(external);
      if (external) open.set(true);
    }
  });

  // Expand and focus the inline comment input when requested externally (e.g. Comment action or mark click).
  effect(() => {
    if (props.focused()) {
      open.set(true);
      queueMicrotask(() => inputRef?.focus());
    }
  });

  const expanded = () => open() || props.focused() || Boolean(props.quote().note);
  const transcript = () => props.quote().transcript;

  const startComment = () => {
    if (!props.editable()) return;
    open.set(true);
    props.onRequestFocus();
    queueMicrotask(() => inputRef?.focus());
  };

  const clearIfBlank = () => {
    if (localNote().trim()) return;
    if (props.onNoteChange(null) === false) {
      syncRejected();
      return;
    }
    localNote.set('');
    open.set(false);
  };

  const leaveComment = () => {
    clearIfBlank();
    props.onClearFocus();
    props.focusEditor();
  };

  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'flex-start',
        gap: 8,
        ...(!transcript()
          ? {
              paddingLeft: 10,
              paddingVertical: 3,
              borderLeftWidth: 2,
              borderLeftColor: props.focused() ? C.accentHover : C.accent,
            }
          : {}),
      }}
    >
      <View
        style={{
          ...(transcript() ? { flexShrink: 1 } : { flex: 1 }),
          minWidth: 0,
          gap: 3,
        }}
      >
        <If when={transcript()}>
          <ForwardedMessagesButton card={transcript()!} note={props.quote().note} />
        </If>
        <If when={!transcript()}>
          <Button
            accessibilityLabel={
              expanded() ? tr('Edit comment on quote') : tr('Add comment to quote')
            }
            disabled={!props.editable()}
            onPress={startComment}
            style={{
              alignItems: 'flex-start',
              gap: 2,
              borderRadius: radius(4),
            }}
          >
            <If when={quoteLabel(props.quote()) !== ''}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {quoteLabel(props.quote())}
              </Text>
            </If>
            <Text
              style={[
                { ...captionTextStyle, color: C.secondary },
                { numberOfLines: expanded() ? 2 : 3, textOverflow: 'ellipsis' },
              ]}
            >
              {props.quote().text}
            </Text>
          </Button>
        </If>
        <If when={!transcript() && expanded()}>
          <Input
            ref={(node) => {
              inputRef = node;
            }}
            accessibilityLabel={tr('Comment on quote')}
            placeholder={tr('Add a comment…')}
            multiline
            submitBehavior="submit"
            readonly={!props.editable()}
            value={localNote()}
            onFocus={() => {
              inputFocused.set(true);
              props.onRequestFocus();
            }}
            onBlur={() => {
              inputFocused.set(false);
              clearIfBlank();
              if (props.focused()) props.onClearFocus();
            }}
            onChange={({ value }) => {
              const accepted = props.onNoteChange(value.trim() ? value : null);
              if (accepted === false) {
                syncRejected(value);
                return;
              }
              localNote.set(value);
            }}
            onSubmit={() => {
              leaveComment();
            }}
            onKeyDown={(event) => {
              if (event.key === 'Escape') {
                leaveComment();
                return;
              }
              if (event.key === 'Enter' && (event.modifiers.platform || event.modifiers.control)) {
                props.onClearFocus();
                if (props.send) props.send();
                else props.focusEditor();
              }
            }}
            style={{
              ...bodyTextStyle,
              fontSize: fontSizes.secondary,
              lineHeight: 18,
              padding: 0,
              color: C.text,
              placeholderColor: C.muted,
              backgroundColor: 'transparent',
              borderWidth: 0,
              maxHeight: 96,
            }}
          />
        </If>
      </View>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 2,
          paddingTop: transcript() ? 4 : 0,
        }}
      >
        <If when={!transcript() && !expanded()}>
          <IconButton
            compact
            label={tr('Comment')}
            icon="squarePen"
            disabled={!props.editable()}
            onPress={startComment}
          />
        </If>
        <IconButton
          compact
          label={tr('Remove quote')}
          icon="close"
          disabled={!props.editable()}
          onPress={() => {
            props.onRemove();
            props.focusEditor();
          }}
        />
      </View>
    </View>
  );
}

export function DraftQuotes(props: {
  owner: Pick<
    ComposerSession,
    | 'quotes'
    | 'editable'
    | 'removeQuote'
    | 'setQuoteNote'
    | 'focusedQuote'
    | 'focusQuote'
    | 'jumpToQuote'
  >;
  focusEditor(): void;
  send?(): void;
}) {
  const replyEntry = () => {
    const list = props.owner.quotes();
    const index = list.findIndex((quote) => Boolean(quote.isReply));
    return index >= 0 ? { index, quote: list[index]! } : null;
  };
  const regularEntries = () => {
    const counts = new Map<string, number>();
    const items: { key: string; quote: QuoteRef; index: number }[] = [];
    props.owner.quotes().forEach((quote, index) => {
      if (quote.isReply) return;
      const base = quoteKey(quote);
      const ord = counts.get(base) ?? 0;
      counts.set(base, ord + 1);
      items.push({ key: `${base}#${ord}`, quote, index });
    });
    return items;
  };
  return (
    <If when={props.owner.quotes().length > 0}>
      <View style={{ gap: 6 }}>
        <If when={replyEntry() !== null}>
          {() => {
            const current = () => replyEntry()!;
            const label = () => quoteLabel(current().quote);
            const excerpt = () =>
              summarizeTextExcerpt(current().quote.text) || current().quote.text;
            return (
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingLeft: 10,
                  paddingRight: 2,
                  paddingVertical: 3,
                  borderLeftWidth: 2,
                  borderLeftColor: C.accent,
                }}
              >
                <Button
                  accessibilityLabel={
                    label()
                      ? `${tr('Reply')} ${label()}: ${excerpt()}`
                      : `${tr('Reply')}: ${excerpt()}`
                  }
                  onPress={() => props.owner.jumpToQuote?.(current().quote)}
                  style={{
                    flex: 1,
                    minWidth: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    minHeight: 24,
                    paddingVertical: 2,
                    paddingHorizontal: 3,
                    marginHorizontal: -3,
                    borderRadius: radius(4),
                  }}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="reply" size={13} color={C.secondary} />
                  <Text
                    style={[
                      {
                        fontSize: fontSizes.small,
                        lineHeight: 16,
                        fontWeight: fontWeights.medium,
                        color: C.secondary,
                        maxWidth: '45%',
                        flexShrink: 1,
                      },
                      singleLineText,
                    ]}
                  >
                    {label() ? `${tr('Reply')} ${label()}` : tr('Reply')}
                  </Text>
                  <Text
                    style={[
                      {
                        fontSize: fontSizes.small,
                        lineHeight: 16,
                        color: C.muted,
                        flex: 1,
                        minWidth: 0,
                      },
                      singleLineText,
                    ]}
                  >
                    {excerpt()}
                  </Text>
                </Button>
                <IconButton
                  compact
                  label={tr('Cancel reply')}
                  icon="close"
                  disabled={!props.owner.editable()}
                  onPress={() => {
                    const entry = replyEntry();
                    if (entry) props.owner.removeQuote(entry.index);
                    props.focusEditor();
                  }}
                />
              </View>
            );
          }}
        </If>
        <If when={regularEntries().length > 0}>
          <Scroll style={{ maxHeight: 220, flexGrow: 0 }}>
            <View style={{ gap: 6 }}>
              <Each of={regularEntries()} key={(entry) => entry.key}>
                {(entry) => (
                  <DraftQuoteItem
                    quote={() => entry().quote}
                    index={() => entry().index}
                    editable={props.owner.editable}
                    focused={() => props.owner.focusedQuote?.() === entry().index}
                    onRequestFocus={() => props.owner.focusQuote?.(entry().index)}
                    onClearFocus={() => {
                      if (props.owner.focusedQuote?.() === entry().index)
                        props.owner.focusQuote?.(null);
                    }}
                    onNoteChange={(note) => props.owner.setQuoteNote(entry().index, note)}
                    onRemove={() => props.owner.removeQuote(entry().index)}
                    focusEditor={props.focusEditor}
                    send={props.send}
                  />
                )}
              </Each>
            </View>
          </Scroll>
        </If>
      </View>
    </If>
  );
}
