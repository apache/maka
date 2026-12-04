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
import { Button, Input } from 'nsh/base';
import type { ComposerSession } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  bodyTextStyle,
  C,
  captionTextStyle,
  IconButton,
  PILL,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  fontSizes,
  fontWeights,
} from '../../../../products/maka/workbench/app/ui';

const quoteLabel = (quote: QuoteRef) => quote.label || quote.source?.sessionName || '';
const quoteKey = (quote: QuoteRef) =>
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
        paddingLeft: 10,
        paddingVertical: 3,
        borderLeftWidth: 2,
        borderLeftColor: props.focused() ? C.accentHover : C.accent,
      }}
    >
      <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
        <Button
          accessibilityLabel={expanded() ? tr('Edit comment on quote') : tr('Add comment to quote')}
          disabled={!props.editable()}
          onPress={startComment}
          style={{
            alignItems: 'flex-start',
            gap: 2,
            borderRadius: radius(4),
          }}
        >
          <If when={quoteLabel(props.quote()) !== ''}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>{quoteLabel(props.quote())}</Text>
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
        <If when={expanded()}>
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
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
        <If when={!expanded()}>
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
    | 'askSideWithQuotes'
    | 'canAskSideWithQuotes'
  >;
  focusEditor(): void;
  send?(): void;
}) {
  return (
    <If when={props.owner.quotes().length > 0}>
      <View style={{ gap: 6 }}>
        <Scroll style={{ maxHeight: 220, flexGrow: 0 }}>
          <View style={{ gap: 6 }}>
            <Each
              of={(() => {
                const counts = new Map<string, number>();
                return props.owner.quotes().map((quote) => {
                  const base = quoteKey(quote);
                  const ord = counts.get(base) ?? 0;
                  counts.set(base, ord + 1);
                  return { key: `${base}#${ord}`, quote };
                });
              })()}
              key={(entry) => entry.key}
            >
              {(entry, index) => (
                <DraftQuoteItem
                  quote={() => entry().quote}
                  index={index}
                  editable={props.owner.editable}
                  focused={() => props.owner.focusedQuote?.() === index()}
                  onRequestFocus={() => props.owner.focusQuote?.(index())}
                  onClearFocus={() => {
                    if (props.owner.focusedQuote?.() === index()) props.owner.focusQuote?.(null);
                  }}
                  onNoteChange={(note) => props.owner.setQuoteNote(index(), note)}
                  onRemove={() => props.owner.removeQuote(index())}
                  focusEditor={props.focusEditor}
                  send={props.send}
                />
              )}
            </Each>
          </View>
        </Scroll>
        <If
          when={
            props.owner.askSideWithQuotes !== undefined &&
            (props.owner.canAskSideWithQuotes?.() ?? true)
          }
        >
          <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
            <Button
              accessibilityLabel={tr('Ask beside')}
              disabled={!props.owner.editable()}
              onPress={() => props.owner.askSideWithQuotes?.()}
              style={{
                height: 24,
                paddingHorizontal: 8,
                borderRadius: radius(PILL),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
              }}
              hoverStyle={quietHoverStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="ask" size={12} color={C.accentText} />
              <Text
                style={{ ...captionTextStyle, color: C.accentText, fontWeight: fontWeights.medium }}
              >
                {tr('Ask beside')}
              </Text>
            </Button>
          </View>
        </If>
      </View>
    </If>
  );
}
