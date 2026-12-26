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

import { computed, Text, View } from 'nsh';
import type { QuoteRef, HistoryQuote } from '../../../../packages/plugin-sdk/src/index.js';
import { ForwardedMessagesButton, type TranscriptLocation } from './ForwardedMessages';
import { Icon } from './Icon';
import {
  Button,
  C,
  chatBodyTextStyle,
  captionTextStyle,
  fontSizes,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  singleLineText,
  textTooltip,
} from './ui';

const noteOf = (quote: QuoteRef | HistoryQuote): { text: string; truncated: boolean } | null => {
  const note = quote.note;
  if (!note) return null;
  if (typeof note === 'string') return { text: note, truncated: false };
  return { text: note.text, truncated: Boolean(note.truncated) };
};

export function MessageQuotes(props: {
  quotes: () => readonly (QuoteRef | HistoryQuote)[];
  history?: () => TranscriptLocation | null;
  onJumpToQuote?(quote: QuoteRef | HistoryQuote): void;
}) {
  const label = (quote: QuoteRef | HistoryQuote) =>
    quote.label || ('source' in quote ? quote.source?.sessionName : undefined);
  return (
    <If when={props.quotes().length > 0}>
      <View style={{ gap: 8 }}>
        <Each of={props.quotes()} key={(_, index) => index}>
          {(quote) => {
            const note = () => noteOf(quote());
            const isReply = () => Boolean(quote().isReply);
            const excerpt = () =>
              `${quote().text}${'truncated' in quote() && (quote() as HistoryQuote).truncated ? '…' : ''}`;
            const replyText = () => {
              const who = label(quote());
              return who ? `${who} · ${excerpt()}` : excerpt();
            };
            const card = computed(() => {
              const value = quote();
              if ('transcript' in value) return value.transcript;
              if (!('forwarded' in value) || !value.forwarded || !value.label) return null;
              const location = props.history?.();
              return (
                location && {
                  ...value.forwarded,
                  location,
                  name: value.label,
                  summary: value.text + (value.truncated ? '…' : ''),
                }
              );
            });
            return (
              <If
                when={isReply() && !card()}
                else={
                  <View
                    style={
                      card()
                        ? { gap: 4 }
                        : { borderLeftWidth: 2, borderColor: C.line, paddingLeft: 12, gap: 4 }
                    }
                  >
                    <If when={card()}>
                      <ForwardedMessagesButton card={card()!} note={note()?.text} />
                    </If>
                    <If when={!card()}>
                      <If when={label(quote())}>
                        <Text style={{ ...captionTextStyle, color: C.muted }}>
                          {label(quote())}
                        </Text>
                      </If>
                      <Text
                        style={[
                          { ...chatBodyTextStyle(), color: C.secondary },
                          { userSelect: 'text' },
                          note() ? { numberOfLines: 3, textOverflow: 'ellipsis' } : undefined,
                        ]}
                      >
                        {excerpt()}
                      </Text>
                    </If>
                    <If when={!card() && note() !== null}>
                      <Text
                        style={[{ ...chatBodyTextStyle(), color: C.text }, { userSelect: 'text' }]}
                      >
                        {note()!.text}
                        {note()!.truncated ? '…' : ''}
                      </Text>
                    </If>
                  </View>
                }
              >
                <View
                  style={{
                    borderLeftWidth: 2,
                    borderLeftColor: C.line,
                    paddingLeft: 8,
                    minWidth: 0,
                    maxWidth: '100%',
                  }}
                >
                  <If
                    when={Boolean(props.onJumpToQuote && quote().sourceMessageId)}
                    else={
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 4,
                          minWidth: 0,
                        }}
                      >
                        <Icon name="reply" size={12} color={C.muted} />
                        <Text
                          tooltip={textTooltip(replyText)}
                          style={[
                            {
                              fontSize: fontSizes.small,
                              lineHeight: 16,
                              color: C.secondary,
                              flexShrink: 1,
                              minWidth: 0,
                            },
                            singleLineText,
                          ]}
                        >
                          {replyText()}
                        </Text>
                      </View>
                    }
                  >
                    <Button
                      accessibilityLabel={replyText()}
                      tooltip={textTooltip(replyText)}
                      onPress={() => props.onJumpToQuote?.(quote())}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        minWidth: 0,
                        maxWidth: '100%',
                        paddingHorizontal: 3,
                        marginHorizontal: -3,
                        paddingVertical: 1,
                        borderRadius: radius(4),
                      }}
                      hoverStyle={quietHoverStyle()}
                      activeStyle={quietActiveStyle()}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon name="reply" size={12} color={C.muted} />
                      <Text
                        style={[
                          {
                            fontSize: fontSizes.small,
                            lineHeight: 16,
                            color: C.secondary,
                            flexShrink: 1,
                            minWidth: 0,
                          },
                          singleLineText,
                        ]}
                      >
                        {replyText()}
                      </Text>
                    </Button>
                  </If>
                </View>
              </If>
            );
          }}
        </Each>
      </View>
    </If>
  );
}
