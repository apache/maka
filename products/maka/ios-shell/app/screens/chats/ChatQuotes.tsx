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

import { trimHostWhitespace } from '../../hostText';
import {
  Clipboard,
  computed,
  effect,
  Image,
  Scroll,
  signal,
  Text,
  token,
  View,
  type ViewRef,
} from 'nsh';
import {
  ContextMenu,
  TextView,
  type TextViewHeading,
  type TextViewRef,
  type TextViewImage,
  type TextViewImageContext,
} from 'nsh/base';
import type { AgentHistoryChunk } from '../../bridge';
import type { AttachmentPreview } from '../../state/attachmentPreview';
import { tr } from '../../locale';
import {
  isCompleteHistoryRow,
  quoteLimit,
  type DraftLink,
  type DraftQuote,
  type HistoryRow,
  type SideAnchor,
} from '../../state/chat';
import { openChatLink, showToast } from '../../state/hostPool';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, ActionButton, Icon } from '../../ui';
import { isFinalBody, shareSelection, type ReplyShare } from './replyShare';

function isQuotable(row: HistoryRow) {
  return !row.first.sourceCitation && Boolean(trimHostWhitespace(row.text));
}

type ReplyImages = {
  inlineImage: AttachmentPreview['inlineImage'];
  onPreviewImage: (request: Parameters<AttachmentPreview['open']>[0]) => void;
};

function ReplyImage(
  props: ReplyImages & { id: string; name: string; context: TextViewImageContext },
) {
  const loaded = props.inlineImage(() => props.id);
  const size = () => loaded()?.size;
  const linked = () => props.context.link != null;
  // Inline attachments are measured without a paragraph width constraint.
  const thumbnail = () =>
    props.context.flow === 'inline'
      ? Math.max(props.context.lineHeight, spacing.rowMinHeight)
      : undefined;
  const frame = () => ({
    width: thumbnail() ?? size()?.width,
    height: thumbnail(),
    maxWidth: '100%' as const,
  });
  const failed = signal<string | undefined>(undefined);
  const content = () => (
    <If
      when={loaded()?.url !== failed() ? loaded()?.url : undefined}
      else={
        <Text
          style={{
            ...type.body,
            color: token('primary'),
            numberOfLines: thumbnail() ? 1 : undefined,
          }}
        >
          {props.name}
        </Text>
      }
    >
      {(url) => (
        <Image
          src={url()}
          accessibilityLabel={props.name}
          onError={({ message }) => {
            console.warn('Could not display reply image', message);
            failed.set(url());
          }}
          style={{
            width: '100%',
            maxWidth: '100%',
            height: thumbnail(),
            aspectRatio: !thumbnail() && size() ? size()!.width / size()!.height : undefined,
            objectFit: 'contain',
            pointerEvents: 'none',
          }}
        />
      )}
    </If>
  );
  return (
    <View
      style={{
        maxWidth: '100%',
        alignItems: 'flex-start',
        pointerEvents: linked() ? 'none' : undefined,
      }}
    >
      <If when={!linked()} else={<View style={frame()}>{content()}</View>}>
        <Button
          accessibilityLabel={tr('Preview {name}', { name: props.name })}
          style={{
            ...frame(),
            minHeight: spacing.rowMinHeight,
            alignItems: 'flex-start',
          }}
          onPress={() =>
            props.onPreviewImage({
              location: { kind: 'remote', source: { kind: 'artifact', id: props.id } },
            })
          }
        >
          {content()}
        </Button>
      </If>
    </View>
  );
}

function replyImage(
  image: TextViewImage,
  context: TextViewImageContext,
  props: Partial<ReplyImages>,
) {
  const id = /^(?:maka:\/\/runtime\/attachments\/|attachment:)([A-Za-z0-9_-]+)$/.exec(
    image.src,
  )?.[1];
  if (!id || !props.inlineImage || !props.onPreviewImage) {
    return (
      <TextView
        style={{ pointerEvents: 'none' }}
        document={{ blocks: [{ type: 'paragraph', content: [{ type: 'image', ...image }] }] }}
      />
    );
  }
  return (
    <ReplyImage
      id={id}
      name={image.alt?.trim() || tr('Original image')}
      context={context}
      inlineImage={props.inlineImage}
      onPreviewImage={props.onPreviewImage}
    />
  );
}

export type ReplyOutline = {
  key: string;
  view: TextViewRef;
  headings: readonly TextViewHeading[];
};

export function MessageBody(props: {
  publishOutline?: (outline: ReplyOutline) => () => void;
  rootId: string;
  row: HistoryRow;
  inlineImage?: ReplyImages['inlineImage'];
  onPreviewImage?: ReplyImages['onPreviewImage'];
  share?: ReplyShare;
  selecting?: boolean;
  onSelectMessages?: () => void;
  limitReached: boolean;
  onQuote: (row: HistoryRow, text: string) => boolean;
  onAskSide?: (row: HistoryRow, text?: string) => boolean;
}) {
  const selection = signal<{ key: string; body: string; text: string } | null>(null);
  const selectedExcerpt = () => {
    const selected = selection();
    return selected?.key === props.row.key &&
      selected.body === props.row.text &&
      isQuotable(props.row)
      ? selected.text
      : '';
  };
  let area: ViewRef | undefined;
  const sourceId = () =>
    props.row.first.offset > 0 || props.row.last.offset > 0 ? props.row.key : undefined;
  const document = signal<TextViewRef>();
  const outline = signal<TextViewHeading[]>();
  effect(() => {
    const parsed = outline();
    const view = document();
    if (!parsed || !view || sourceId()) return;
    return props.publishOutline?.({ key: props.row.key, view, headings: parsed });
  });
  const quoteSelection = () => {
    const text = trimHostWhitespace(selectedExcerpt());
    if (text && !props.limitReached && props.onQuote(props.row, text)) {
      selection.set(null);
      area?.clearSelection();
    }
  };

  const askSide = () => {
    if (props.onAskSide?.(props.row, trimHostWhitespace(selectedExcerpt()) || undefined)) {
      selection.set(null);
      area?.clearSelection();
    }
  };

  return (
    <View>
      <View
        ref={(ref) => (area = ref)}
        selectable={!props.selecting}
        onSelectionChange={({ text }) => {
          const excerpt = trimHostWhitespace(text);
          selection.set(excerpt ? { key: props.row.key, body: props.row.text, text } : null);
        }}
        selectionMenu={
          !props.selecting && isQuotable(props.row)
            ? [
                {
                  label: tr('Add to quotes'),
                  symbol: 'quote.bubble',
                  disabled: props.limitReached,
                  onSelect: quoteSelection,
                },
                ...(props.onSelectMessages
                  ? [
                      {
                        label: tr('Select messages'),
                        symbol: 'checkmark.circle',
                        onSelect: props.onSelectMessages,
                      },
                    ]
                  : []),
                ...(props.share && isFinalBody(props.row)
                  ? [
                      {
                        label: tr('Share or export selection…'),
                        symbol: 'square.and.arrow.up',
                        onSelect: () => {
                          const text = selectedExcerpt();
                          selection.set(null);
                          area?.clearSelection();
                          void shareSelection(text);
                        },
                      },
                    ]
                  : []),
                ...(props.onAskSide
                  ? [
                      {
                        label: tr('Ask Side Question'),
                        symbol: 'arrow.turn.down.right',
                        onSelect: askSide,
                      },
                    ]
                  : []),
              ]
            : []
        }
      >
        <If
          when={props.row.first.role === 'user'}
          else={
            <TextView
              ref={(view) => document.set(view)}
              onHeadingsChange={({ headings }) =>
                outline.set(headings.length >= 2 ? headings : undefined)
              }
              markdown={props.row.text}
              renderImage={
                props.inlineImage &&
                (props.row.text.includes('attachment:') ||
                  props.row.text.includes('maka://runtime/attachments/'))
                  ? (image, context) => replyImage(image, context, props)
                  : undefined
              }
              sourceId={sourceId()}
              sourceOffset={props.row.first.offset}
              classes={{ codeBlockHeader: 'px-3 text-foreground' }}
              codeBlockActions={[{ id: 'copy', label: tr('Copy') }]}
              styles={{
                paragraph: { color: token('foreground'), fontSize: 16, lineHeight: 24 },
              }}
              onLinkPress={({ url }) => openChatLink(url, props.rootId)}
            />
          }
        >
          <Text
            textSource={
              sourceId() ? { id: props.row.key, offset: props.row.first.offset } : undefined
            }
            style={{ ...type.body, color: token('foreground') }}
          >
            {props.row.text}
          </Text>
        </If>
      </View>
      <If when={!props.selecting && selectedExcerpt()}>
        <Button
          accessibilityLabel={tr('Add to quotes')}
          disabled={props.limitReached}
          onPress={quoteSelection}
          class="active:opacity-60 disabled:opacity-45"
          style={{
            alignSelf: 'flex-start',
            minHeight: 44,
            minWidth: 44,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <Icon name="quote" color={token('muted-foreground')} size={16} />
          <Text style={{ ...type.footnote, color: token('foreground') }}>
            {tr('Add to quotes')}
          </Text>
        </Button>
      </If>
    </View>
  );
}

const replyActionStyle = {
  width: 44,
  height: 44,
  justifyContent: 'center',
  alignItems: 'center',
} as const;

export function ReplyActions(props: {
  bodies: readonly HistoryRow[];
  share: ReplyShare;
  onSelectMessages?: () => void;
  loadBodies?: () => Promise<HistoryRow[] | undefined>;
  limitReached: boolean;
  onQuote: (row: HistoryRow, text: string, combined?: readonly HistoryRow[]) => boolean;
  onAskSide?: () => void;
  fork?: { disabled: boolean; onPress: () => void };
}) {
  const sources = computed(() => props.bodies.filter(isQuotable));
  const canQuote = () =>
    sources().length > 0 &&
    !props.limitReached &&
    (props.loadBodies !== undefined || sources().every(isCompleteHistoryRow));
  const withReply = async (action: (bodies: readonly HistoryRow[]) => void | Promise<void>) => {
    try {
      const bodies = props.loadBodies ? await props.loadBodies() : props.bodies;
      if (bodies?.length && bodies.every(isCompleteHistoryRow)) await action(bodies);
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    }
  };
  const copyReply = () =>
    void withReply(async (bodies) => {
      hapticSelection();
      await Clipboard.writeText(bodies.map((row) => row.text).join('\n\n'));
      showToast(tr('Copied'));
    });
  const quoteReply = () => {
    if (!canQuote()) return;
    const onQuote = props.onQuote;
    void withReply((bodies) => {
      const rows = bodies.filter(isQuotable);
      if (rows.length)
        onQuote(
          rows[0],
          rows.map((row) => row.text).join('\n\n'),
          rows.length > 1 ? rows : undefined,
        );
    });
  };
  const actions = (
    <View style={{ flexDirection: 'row' }}>
      <Button
        accessibilityLabel={tr('Copy reply')}
        class="active:opacity-60"
        style={replyActionStyle}
        onPress={copyReply}
      >
        <Icon name="copy" color={token('muted-foreground')} size={16} />
      </Button>
      <If when={props.fork}>
        {(action) => (
          <Button
            accessibilityLabel={tr('Fork from this turn')}
            disabled={action().disabled}
            style={replyActionStyle}
            onPress={() => action().onPress()}
          >
            <Icon name="fork" color={token('muted-foreground')} size={16} />
          </Button>
        )}
      </If>
      <If when={sources().length}>
        <Button
          accessibilityLabel={tr('Quote')}
          disabled={!canQuote()}
          class="active:opacity-60 disabled:opacity-45"
          style={replyActionStyle}
          onPress={quoteReply}
        >
          <Icon name="quote" color={token('muted-foreground')} size={16} />
        </Button>
      </If>
      <If when={props.share}>
        {(share) => (
          <Button
            accessibilityLabel={tr('Share or export full reply…')}
            class="active:opacity-60"
            style={replyActionStyle}
            onPress={() => void share().onSelect()}
          >
            <Icon name="share" color={token('muted-foreground')} size={16} />
          </Button>
        )}
      </If>
    </View>
  );
  return (
    <If when={props.onAskSide || props.share} else={actions}>
      {/* Keep UIKit's context recognizer off the selectable text. */}
      <ContextMenu
        trigger={actions}
        items={[
          { id: 'copy', label: tr('Copy reply'), icon: 'doc.on.doc' },
          ...(sources().length
            ? [
                {
                  id: 'quote',
                  label: tr('Add to quotes'),
                  icon: 'quote.bubble',
                  disabled: !canQuote(),
                },
              ]
            : []),
          ...(props.share
            ? [
                {
                  id: props.share.id,
                  label: tr('Share or export full reply…'),
                  icon: 'square.and.arrow.up',
                },
              ]
            : []),
          ...(props.onSelectMessages
            ? [{ id: 'select-messages', label: tr('Select messages'), icon: 'checkmark.circle' }]
            : []),
          ...(props.onAskSide
            ? [{ id: 'ask-side', label: tr('Ask Side Question'), icon: 'arrow.turn.down.right' }]
            : []),
        ]}
        onSelect={({ id }) => {
          if (id === props.share?.id) void props.share.onSelect();
          else if (id === 'select-messages') props.onSelectMessages?.();
          else if (id === 'ask-side') props.onAskSide?.();
          else if (id === 'quote') quoteReply();
          else if (id === 'copy') copyReply();
        }}
      />
    </If>
  );
}

export function HistoryQuotes(props: { quotes: NonNullable<AgentHistoryChunk['quotes']> }) {
  return (
    <Each of={props.quotes}>
      {(entry) => (
        <View
          style={{
            paddingLeft: 8,
            paddingVertical: 2,
            gap: 2,
            borderLeftWidth: 3,
            borderLeftColor: token('muted-foreground'),
          }}
        >
          <Text
            style={{
              ...type.caption,
              fontWeight: '600',
              color: token('foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {entry().label || tr('Quote')}
          </Text>
          <Text
            style={{
              ...type.footnote,
              color: entry().note ? token('muted-foreground') : token('foreground'),
              numberOfLines: 3,
              textOverflow: 'ellipsis',
            }}
          >
            {entry().text + (entry().truncated ? '…' : '')}
          </Text>
          <If when={entry().note}>
            {(note) => (
              <Text
                style={{
                  ...type.body,
                  color: token('foreground'),
                }}
              >
                {note().text + (note().truncated ? '…' : '')}
              </Text>
            )}
          </If>
        </View>
      )}
    </Each>
  );
}

export function QuoteReturnButton(props: { seeking: boolean; onPress: () => void }) {
  return (
    <Button
      accessibilityLabel={props.seeking ? tr('Cancel') : tr('Back to reading position')}
      onPress={props.onPress}
      activeStyle={{ backgroundColor: token('glass-action-pressed-bg') }}
      style={{
        ...glassSurfaceStyle(22, { interactive: true }),
        width: 44,
        height: 44,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={props.seeking ? 'close' : 'returnToReading'}
        color={token('glass-foreground')}
        size={18}
      />
    </Button>
  );
}

export function DraftQuoteStrip(props: {
  onLocate?: (anchor: SideAnchor) => void;
  quotes: readonly DraftQuote[];
  links: readonly DraftLink[];
  disabled?: boolean;
  onClearQuotes: () => void;
  onRemoveQuote: (id: number) => void;
  onRemoveLink: (id: string) => void;
  onAskSide?: () => void;
}) {
  const chips = computed(() => [...props.quotes, ...props.links]);
  return (
    <View
      testID="chat-draft-quotes"
      style={{ ...glassSurfaceStyle(20), marginBottom: 8, paddingHorizontal: 10, paddingBottom: 6 }}
    >
      <If when={props.quotes.length}>
        <View style={{ minHeight: 44, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <Text style={{ ...type.footnote, color: token('glass-muted'), flex: 1 }}>
            {props.quotes.length >= quoteLimit
              ? tr('Quote limit reached ({count})', { count: quoteLimit })
              : tr('{count, plural, one {# quote} other {# quotes}}', {
                  count: props.quotes.length,
                })}
          </Text>
          <Button
            accessibilityLabel={tr('Clear all quotes')}
            disabled={props.disabled}
            onPress={props.onClearQuotes}
            hitSlop={{ top: 5, bottom: 5 }}
            class="disabled:opacity-45"
            activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
            style={{
              borderRadius: 17,
              minHeight: 34,
              minWidth: 44,
              paddingHorizontal: 8,
              justifyContent: 'center',
              alignItems: 'center',
            }}
          >
            <Text style={{ ...type.footnote, color: token('glass-foreground') }}>
              {tr('Clear')}
            </Text>
          </Button>
        </View>
      </If>
      <Scroll
        testID="chat-draft-quote-scroll"
        contentStyle={{ flexGrow: 1 }}
        scrollsToTop={false}
        horizontal
        scrollbar={false}
        keyboardShouldPersistTaps="handled"
        style={{ minHeight: 44, flexGrow: 0 }}
      >
        <View
          style={{ flexGrow: 1, minHeight: 44, flexDirection: 'row', alignItems: 'center', gap: 8 }}
        >
          <Each of={chips()} key={(entry) => entry.id}>
            {(entry) => {
              const quote = () => {
                const item = entry();
                return 'reference' in item ? item.reference : undefined;
              };
              const target = () => {
                const item = entry();
                return props.onLocate && 'reference' in item ? item.anchor : undefined;
              };
              const link = () => {
                const item = entry();
                return 'title' in item ? item.title : undefined;
              };
              return (
                <View
                  style={{
                    width: 168,
                    flexGrow: target() && chips().length === 1 ? 1 : 0,
                    minHeight: 40,
                    paddingLeft: 8,
                    paddingRight: 5,
                    borderRadius: spacing.controlRadius,
                    borderWidth: spacing.hairline,
                    borderColor: token('glass-border'),
                    borderLeftWidth: 2,
                    borderLeftColor: token('glass-accent'),
                    flexShrink: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                  }}
                >
                  <If
                    when={quote()}
                    else={
                      <View style={{ flex: 1, flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Icon name="link" color={token('glass-muted')} size={14} />
                        <Text
                          style={{
                            ...type.footnote,
                            color: token('glass-foreground'),
                            flex: 1,
                            numberOfLines: 1,
                            textOverflow: 'ellipsis',
                          }}
                        >
                          {link()}
                        </Text>
                      </View>
                    }
                  >
                    {(reference) => {
                      const preview = () => (
                        <View style={{ flex: 1, minWidth: 0 }}>
                          <Text
                            style={{
                              ...type.caption,
                              fontWeight: '600',
                              color: token('glass-muted'),
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                            }}
                          >
                            {reference().label || tr('Quote')}
                          </Text>
                          <Text
                            style={{
                              ...type.footnote,
                              color: reference().note
                                ? token('glass-muted')
                                : token('glass-foreground'),
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                            }}
                          >
                            {reference().text}
                          </Text>
                          <If when={reference().note}>
                            {(note) => (
                              <Text
                                style={{
                                  ...type.footnote,
                                  color: token('glass-foreground'),
                                  numberOfLines: 1,
                                  textOverflow: 'ellipsis',
                                }}
                              >
                                {note()}
                              </Text>
                            )}
                          </If>
                        </View>
                      );
                      return (
                        <If when={target()} else={preview()}>
                          {(anchor) => (
                            <Button
                              accessibilityLabel={tr('Show original: {text}', {
                                text: reference().text.slice(0, 80),
                              })}
                              disabled={props.disabled}
                              onPress={() => props.onLocate?.(anchor())}
                              activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
                              style={{
                                flex: 1,
                                minWidth: 0,
                                minHeight: 44,
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 4,
                                borderRadius: spacing.controlRadius,
                              }}
                            >
                              {preview()}
                              <Icon name="chevronRight" size={14} color={token('glass-muted')} />
                            </Button>
                          )}
                        </If>
                      );
                    }}
                  </If>
                  <Button
                    accessibilityLabel={
                      quote()
                        ? tr('Remove quote: {text}', { text: quote()!.text.slice(0, 80) })
                        : tr('Remove conversation link: {title}', { title: link()! })
                    }
                    disabled={props.disabled}
                    onPress={() => {
                      const item = entry();
                      if ('reference' in item) props.onRemoveQuote(item.id);
                      else props.onRemoveLink(item.id);
                    }}
                    hitSlop={5}
                    class="disabled:opacity-45"
                    activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
                    style={{
                      borderRadius: 17,
                      width: 34,
                      height: 34,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="close" size={14} color={token('glass-muted')} />
                  </Button>
                </View>
              );
            }}
          </Each>
        </View>
      </Scroll>
      <If when={props.onAskSide}>
        <View style={{ alignItems: 'flex-start' }}>
          <ActionButton
            title={tr('Ask Side Question')}
            variant="glassQuiet"
            compact
            minHeight={44}
            onPress={() => props.onAskSide?.()}
          />
        </View>
      </If>
    </View>
  );
}
