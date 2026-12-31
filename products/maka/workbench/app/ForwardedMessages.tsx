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

import { cleanup, openUrl, Scroll, signal, Text, View } from 'nsh';
import type {
  ForwardedMessage,
  ForwardedTranscript,
  HistoryTranscriptRef,
  QuoteRef,
  ServiceMethods,
} from '../../../../packages/plugin-sdk/src/index.js';
import { appearance } from './appearance';
import { historyRowKey, messageBytes } from './history';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { MarkdownBody } from './MarkdownBody';
import { readOriginalPage, type OriginalPagePosition } from './MessageCopy';
import { DialogClose, DialogHeader, ModalDialog } from './ModalDialog';
import { errorMessage, errorText, message, renderText, UiError, type UiText } from './text';
import {
  Button,
  FONT_SIZES,
  layeredColor,
  resolveFocusRingStyle,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

export type TranscriptLocation = Omit<
  ServiceMethods['agent']['historyTranscript']['input'],
  'offset' | 'transcriptId'
>;
type SavedTranscript = HistoryTranscriptRef & {
  location: TranscriptLocation;
  name: string;
  summary: string;
};
type Card = ForwardedTranscript | SavedTranscript;
const nameOf = (card: Card) => ('items' in card ? card.source.sessionName : card.name);
const countLabel = (card: Card) =>
  tr('messageExport.cardMessageCount', { count: 'items' in card ? card.items.length : card.count });
const identity = (card: Card) =>
  'items' in card
    ? card.id
    : `${card.location.sessionId}/${historyRowKey(card.location.position)}/${card.id}`;
const speaker = (item: ForwardedMessage, index: number) =>
  `${index + 1}. ${item.role === 'user' ? tr('You') : tr('Assistant')}`;

function readError(reason: unknown): UiText {
  const unavailable = 'The original message is no longer available.';
  const code = errorMessage(reason);
  return code === 'agent_session_unavailable' || code === 'agent_history_source_missing'
    ? message(unavailable)
    : errorText(reason, unavailable) || message(unavailable);
}

export function ForwardedMessagesButton(props: {
  card: Card;
  note?: string | null;
  preview?: boolean;
  disabled?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const open = signal<string | null>(null);
  const action = () =>
    props.preview
      ? tr('Preview {name}', { name: countLabel(props.card) })
      : tr('Expand {name}', { name: countLabel(props.card) });
  const fill = () =>
    props.preview ? theme().surfaces.panel.background : theme().surfaces.group.background;
  const cardBgs = () => {
    const t = theme();
    const bg = fill();
    return [
      bg,
      layeredColor(bg, t.colors.text, 'hover', t.dark, t.highContrast),
      layeredColor(bg, t.colors.text, 'press', t.dark, t.highContrast),
    ];
  };
  const cardAccentFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.accentText, cardBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const cardSecondaryFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.secondary, cardBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const cardMutedFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.muted, cardBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <>
      <Button
        emphasis="bare"
        accessibilityLabel={action()}
        accessibilityDescription={nameOf(props.card)}
        tooltip={<Tooltip content={nameOf(props.card)} />}
        disabled={props.disabled}
        onPress={() => open.set(identity(props.card))}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          alignSelf: props.preview ? 'stretch' : 'flex-start',
          maxWidth: '100%',
          minWidth: 0,
          gap: 7,
          paddingHorizontal: props.preview ? 12 : 9,
          paddingVertical: props.preview ? 11 : 6,
          backgroundColor: fill(),
          borderRadius: theme().terminal
            ? 0
            : resolveThemeNominalRadius(theme(), props.preview ? 9 : 8),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
        }}
        hoverStyle={{
          backgroundColor: layeredColor(
            fill(),
            theme().colors.text,
            'hover',
            theme().dark,
            theme().highContrast,
          ),
        }}
        activeStyle={{
          backgroundColor: layeredColor(
            fill(),
            theme().colors.text,
            'press',
            theme().dark,
            theme().highContrast,
          ),
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name="copy" color={cardAccentFg()} size={15} />
        <Text
          style={{
            ...captionStyle(),
            color: theme().colors.text,
            flexShrink: 1,
            minWidth: 0,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {nameOf(props.card)}
        </Text>
        <Text
          style={{
            ...captionStyle(),
            color: cardMutedFg(),
            flexShrink: 0,
            fontVariant: ['tabular-nums'],
          }}
        >
          · {countLabel(props.card)}
        </Text>
        <If when={props.preview}>
          <View style={{ flex: 1 }} />
          <Text style={{ ...captionStyle(), color: cardSecondaryFg() }}>{tr('Preview')}</Text>
        </If>
        <Icon name="right" color={cardMutedFg()} size={14} />
      </Button>
      <If when={open() !== null && open() === identity(props.card)}>
        <ForwardedMessagesDialog card={props.card} note={props.note} close={() => open.set(null)} />
      </If>
    </>
  );
}

async function readSavedTranscript(
  host: ReturnType<typeof useHost>,
  card: SavedTranscript,
  current: () => boolean,
) {
  const parts: string[] = [];
  let offset = 0;
  let total: number | undefined;
  do {
    const page = await host.query('agent', 'historyTranscript', {
      ...card.location,
      transcriptId: card.id,
      offset,
    });
    if (!current()) return null;
    total ??= page.totalBytes;
    const end = offset + messageBytes(page.text);
    if (
      page.offset !== offset ||
      page.totalBytes !== total ||
      total > 1024 * 1024 ||
      end <= offset ||
      end > total
    )
      throw new UiError('The original message source could not be verified.');
    parts.push(page.text);
    offset = end;
  } while (offset < total);
  const quote: QuoteRef = JSON.parse(parts.join(''));
  if (quote.transcript?.id !== card.id || quote.transcript.items.length !== card.count)
    throw new UiError('The original message source could not be verified.');
  return { card: quote.transcript, note: quote.note };
}

type Page = { index: number; offset: number; end: number; text: string };
type ReadState =
  | { kind: 'idle' }
  | { kind: 'loading'; index: number; direction: OriginalPagePosition['kind'] }
  | { kind: 'failed'; index: number; reason: UiText };

function TranscriptBody(props: {
  card: ForwardedTranscript;
  index: number;
  text: string;
  offset: number;
}) {
  const item = props.card.items[props.index];
  const key = `${props.card.id}/${props.index}/${props.offset}`;
  if (item.role === 'user') {
    const theme = () => useResolvedTheme();
    return (
      <Text
        accessibilityDescription={speaker(item, props.index)}
        style={{
          ...resolveReadingTextStyle(theme(), {
            chatLineSpacing: appearance.chatLineSpacing(),
            includeLetterSpacing: false,
          }),
          color: theme().colors.text,
          userSelect: 'text',
        }}
      >
        {props.text}
      </Text>
    );
  }
  return (
    <MarkdownBody
      row={() => ({
        key,
        role: item.role,
        field: 'body',
        text: props.text,
        position: item.position,
        messageId: item.sourceMessageId ?? undefined,
        totalBytes: item.totalBytes,
      })}
      text={() => props.text}
      sourceId={key}
      sessionId={props.card.source.sessionId}
      interactiveBlocks={false}
      openLink={async (target) => {
        if (/^https?:\/\//i.test(target)) await openUrl(target);
      }}
      userScroll={() => {}}
    />
  );
}

function ForwardedMessagesDialog(props: { card: Card; note?: string | null; close(): void }) {
  const host = useHost();
  const initial = props.card;
  const detail = signal<{ card: ForwardedTranscript; note?: string | null } | null>(
    'items' in initial ? { card: initial, note: props.note } : null,
  );
  const unavailable = signal<UiText | null>(null);
  const page = signal<Page | null>(null);
  const state = signal<ReadState>({ kind: 'idle' });
  const pending = () => {
    const value = state();
    return value.kind === 'loading' ? value : null;
  };
  const loading = () => pending() !== null;
  const failure = () => {
    const value = state();
    return value.kind === 'failed' ? value : null;
  };
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const load = async () => {
    if ('items' in initial || !alive) return;
    unavailable.set(null);
    try {
      const result = await readSavedTranscript(host, initial, () => alive);
      if (alive && result) detail.set(result);
    } catch (reason) {
      if (alive) unavailable.set(readError(reason));
    }
  };
  if (!detail()) void load();

  const read = async (index: number, position: OriginalPagePosition) => {
    const card = detail()?.card;
    if (!card || !alive || loading()) return;
    const item = card.items[index];
    state.set({ kind: 'loading', index, direction: position.kind });
    try {
      const result = await readOriginalPage(
        host,
        {
          sessionId: card.source.sessionId,
          role: item.role,
          through: item.through,
          position: item.position,
          totalBytes: item.totalBytes,
        },
        position,
        () => alive,
      );
      if (!alive || !result) return;
      if (result.offset === 0 && !result.text.startsWith(item.text))
        throw new UiError('The original message source could not be verified.');
      page.set({ index, ...result });
      state.set({ kind: 'idle' });
    } catch (reason) {
      if (!alive) return;
      state.set({ kind: 'failed', index, reason: readError(reason) });
    }
  };

  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const chatBodyStyle = () =>
    resolveReadingTextStyle(theme(), {
      chatLineSpacing: appearance.chatLineSpacing(),
      includeLetterSpacing: false,
    });
  const dangerFg = () => resolveSurfaceStatusForeground(theme(), 'modal', 'danger');
  const back = () => {
    state.set({ kind: 'idle' });
    page.set(null);
  };
  return (
    <ModalDialog
      size="editor"
      dismissOnBackdrop
      onCancel={props.close}
      accessibilityLabel={nameOf(detail()?.card ?? initial)}
    >
      <DialogHeader
        title={nameOf(detail()?.card ?? initial)}
        detail={
          page() ? speaker(detail()!.card.items[page()!.index], page()!.index) : countLabel(initial)
        }
        trailing={<DialogClose onPress={props.close} />}
      />
      <View
        style={{
          height: theme().geometry.lineWidth,
          backgroundColor: theme().colors.lineSoft,
          flexShrink: 0,
        }}
      />
      <If when={!detail()}>
        <If when={!unavailable()}>
          <Text style={{ ...captionStyle(), color: theme().colors.muted }}>{tr('Loading…')}</Text>
        </If>
        <If when={unavailable()}>
          <Text
            style={{
              ...chatBodyStyle(),
              color: theme().colors.secondary,
              userSelect: 'text',
            }}
          >
            {'summary' in initial ? initial.summary : ''}
          </Text>
          <Text style={{ ...captionStyle(), color: dangerFg() }}>{renderText(unavailable()!)}</Text>
          <Button emphasis="default" label={tr('Retry')} onPress={() => void load()} />
        </If>
      </If>
      <If when={detail() && page() === null}>
        <Scroll style={{ maxHeight: 480, minHeight: 0, flexShrink: 1 }}>
          <View style={{ gap: 18, paddingVertical: 12, paddingRight: 14 }}>
            <Each of={detail()!.card.items}>
              {(entry, index) => {
                const item = entry();
                const preview = messageBytes(item.text) < item.totalBytes;
                const user = item.role === 'user';
                return (
                  <View
                    style={{
                      flexDirection: 'row',
                      justifyContent: user ? 'flex-end' : 'flex-start',
                      alignItems: 'flex-start',
                      gap: 8,
                    }}
                  >
                    <If when={!user}>
                      <View style={{ paddingTop: 3 }}>
                        <Icon name="bot" color={theme().colors.muted} size={16} />
                      </View>
                    </If>
                    <View
                      style={{
                        minWidth: 0,
                        gap: 6,
                        ...(user
                          ? {
                              maxWidth: '88%',
                              flexShrink: 1,
                              paddingHorizontal: 12,
                              paddingVertical: 8,
                              backgroundColor: theme().surfaces.group.background,
                              borderRadius: theme().terminal
                                ? 0
                                : resolveThemeNominalRadius(theme(), 12),
                              borderBottomRightRadius: theme().terminal
                                ? 0
                                : resolveThemeNominalRadius(theme(), 4),
                            }
                          : { flex: 1 }),
                      }}
                    >
                      <TranscriptBody
                        card={detail()!.card}
                        index={index()}
                        text={item.text}
                        offset={0}
                      />
                      <If when={preview}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            flexWrap: 'wrap',
                            gap: 8,
                          }}
                        >
                          <Text style={{ ...captionStyle(), color: theme().colors.muted }}>
                            {tr('Preview')}
                          </Text>
                          <Button
                            emphasis="quiet"
                            label={
                              failure()?.index === index() ? tr('Retry') : tr('Show message source')
                            }
                            loading={pending()?.index === index()}
                            disabled={loading()}
                            onPress={() => void read(index(), { kind: 'start' })}
                          />
                        </View>
                      </If>
                    </View>
                  </View>
                );
              }}
            </Each>
            <If when={detail()?.note}>
              <View
                style={{
                  flexDirection: 'row',
                  gap: 8,
                  borderTopWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.lineSoft,
                  paddingTop: 12,
                }}
              >
                <Icon name="note" size={15} color={theme().colors.muted} />
                <Text
                  style={{
                    ...captionStyle(),
                    color: theme().colors.secondary,
                    flex: 1,
                    userSelect: 'text',
                  }}
                >
                  {detail()?.note}
                </Text>
              </View>
            </If>
          </View>
        </Scroll>
      </If>
      <Each of={page() ? [page()!] : []} key={(part) => part.offset}>
        {(part) => (
          <>
            <Scroll style={{ maxHeight: 480, minHeight: 0, flexShrink: 1 }}>
              <View style={{ paddingVertical: 12, paddingRight: 14 }}>
                <TranscriptBody
                  card={detail()!.card}
                  index={part().index}
                  text={part().text}
                  offset={part().offset}
                />
              </View>
            </Scroll>
            <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}>
              <Button emphasis="quiet" label={tr('Go back')} onPress={back} disabled={loading()} />
              <View style={{ flex: 1 }} />
              <Button
                emphasis="default"
                label={tr('Previous page')}
                loading={pending()?.direction === 'before'}
                disabled={part().offset === 0 || loading()}
                onPress={() => void read(part().index, { kind: 'before', offset: part().offset })}
              />
              <Button
                emphasis="default"
                label={tr('Next page')}
                loading={pending()?.direction === 'after'}
                disabled={part().end === detail()!.card.items[part().index].totalBytes || loading()}
                onPress={() => void read(part().index, { kind: 'after', offset: part().end })}
              />
            </View>
          </>
        )}
      </Each>
      <If when={failure()}>
        <Text style={{ ...captionStyle(), color: dangerFg() }}>
          {renderText(failure()!.reason)}
        </Text>
      </If>
    </ModalDialog>
  );
}
