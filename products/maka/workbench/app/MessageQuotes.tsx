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

import { computed, signal, Text, View } from 'nsh';
import type { QuoteRef, HistoryQuote } from '../../../../packages/plugin-sdk/src/index.js';
import { summarizeTextExcerpt } from './bakaTranscriptCore';
import { ForwardedMessagesButton, type TranscriptLocation } from './ForwardedMessages';
import { appearance } from './appearance';
import { Icon } from './Icon';
import {
  Button,
  FONT_SIZES,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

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
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const chatBodyStyle = () =>
    resolveReadingTextStyle(theme(), {
      chatLineSpacing: appearance.chatLineSpacing(),
      includeLetterSpacing: false,
    });
  const replyHoverFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.states.press, bg);
    return resolveReadableToneAcross(t.colors.secondary, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const replyIconFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.states.press, bg);
    return resolveReadableToneAcross(t.colors.muted, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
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
              const summary = summarizeTextExcerpt(excerpt()) || excerpt();
              return who ? `${who} · ${summary}` : summary;
            };
            const replyClipped = signal(false);
            const onReplyTextLayout = ({ lines }: { lines: readonly { text: string }[] }) => {
              const shown = lines
                .map((line) => line.text)
                .join('')
                .replace(/\s/g, '');
              const full = replyText().replace(/\s/g, '');
              const next = lines.length > 1 || shown.length < full.length;
              if (replyClipped() !== next) replyClipped.set(next);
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
                        : {
                            borderLeftWidth: 2,
                            borderColor: theme().colors.line,
                            paddingLeft: 12,
                            gap: 4,
                          }
                    }
                  >
                    <If when={card()}>
                      <ForwardedMessagesButton card={card()!} note={note()?.text} />
                    </If>
                    <If when={!card()}>
                      <If when={label(quote())}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.secondary,
                            lineHeight: theme().terminal ? 16 : 20,
                            color: theme().colors.muted,
                          }}
                        >
                          {label(quote())}
                        </Text>
                      </If>
                      <Text
                        style={[
                          { ...chatBodyStyle(), color: theme().colors.secondary },
                          { userSelect: 'text' },
                          note() ? { numberOfLines: 3, textOverflow: 'ellipsis' } : undefined,
                        ]}
                      >
                        {excerpt()}
                      </Text>
                    </If>
                    <If when={!card() && note() !== null}>
                      <Text
                        style={[
                          { ...chatBodyStyle(), color: theme().colors.text },
                          { userSelect: 'text' },
                        ]}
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
                    borderLeftColor: theme().colors.line,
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
                          minHeight: shared.isTouchIdiom() ? 32 : 24,
                        }}
                      >
                        <Icon name="reply" size={12} color={theme().colors.muted} />
                        <Text
                          onTextLayout={onReplyTextLayout}
                          tooltip={<Tooltip content={replyClipped() ? replyText() : undefined} />}
                          style={[
                            {
                              fontSize: FONT_SIZES.small,
                              lineHeight: 16,
                              color: theme().colors.secondary,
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
                      emphasis="bare"
                      accessibilityLabel={replyText()}
                      tooltip={<Tooltip content={replyClipped() ? replyText() : undefined} />}
                      onPress={() => props.onJumpToQuote?.(quote())}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 4,
                        minWidth: 0,
                        maxWidth: '100%',
                        minHeight: shared.isTouchIdiom() ? 32 : 24,
                        paddingHorizontal: 4,
                        marginHorizontal: -4,
                        paddingVertical: shared.isTouchIdiom() ? 6 : 3,
                        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 4),
                      }}
                      hoverStyle={{ backgroundColor: theme().states.hover }}
                      activeStyle={{ backgroundColor: theme().states.press }}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Icon name="reply" size={12} color={replyIconFg()} />
                      <Text
                        onTextLayout={onReplyTextLayout}
                        style={[
                          {
                            fontSize: FONT_SIZES.small,
                            lineHeight: 16,
                            color: replyHoverFg(),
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
