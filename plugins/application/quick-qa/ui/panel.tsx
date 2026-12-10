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

import {
  cleanup,
  keymap,
  List,
  openUrl,
  signal,
  Text,
  View,
  type InputRef,
  type ListRef,
} from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import { BotWorking } from '../../../../products/maka/workbench/app/BotWorking';
import { InlineCallout } from '../../../../products/maka/workbench/app/Feedback';
import type { Row } from '../../../../products/maka/workbench/app/history';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { MessageRow } from '../../../../products/maka/workbench/app/MessageRow';
import {
  previewQuickQaQuote,
  type QuickQaQuote,
} from '../../../../products/maka/workbench/app/quickQaSelection';
import {
  CompactInputBar,
  compactTranscriptSize,
} from '../../../../products/maka/workbench/app/QuickBar';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  controlStyle,
  floatingStyle,
  IconButton,
  lineWidth,
  menuRowHoverStyle,
  menuRowStyle,
  quietFocusStyle,
  radius,
  selectedRowStyle,
} from '../../../../products/maka/workbench/app/ui';
import type { createQuickQuestion } from './store';

export function QuickQuestionPanel(props: {
  question: ReturnType<typeof createQuickQuestion>;
  initialQuote?: QuickQaQuote | null;
  closeOnBack?: boolean;
  promoting(): boolean;
  promote(): void;
  back(): void;
}) {
  const { question } = props;
  const draft = signal('');
  const menu = signal(false);
  const pendingQuote = signal<QuickQaQuote | null>(props.initialQuote ?? null);
  let inputRef: InputRef | undefined;
  const activeQuote = () => pendingQuote();
  const busy = () => question.running() || props.promoting();
  const back = () => {
    if (menu()) menu.set(false);
    else if (question.running()) question.stop();
    else if (!props.promoting()) props.back();
  };
  cleanup(keymap.bind('escape', back, { when: 'always' }));
  cleanup(keymap.bind('mod+k', () => menu.set(!menu()), { when: 'always' }));
  const submit = () => {
    if (busy()) return;
    const quote = activeQuote();
    const text = draft().trim() || (quote ? tr('Explain the selected text') : '');
    if (!text) return;
    draft.set('');
    if (quote) pendingQuote.set(null);
    list?.scrollToEnd({ animated: false });
    void question.ask(text, question.thread(), quote);
  };
  let list: ListRef | undefined;
  const transcriptSize = compactTranscriptSize();
  const rows = (): Row[] => {
    const thread = question.thread();
    if (!thread) return [];
    const streaming = question.running();
    const lastTurn = thread.turns.length - 1;
    return thread.turns.flatMap((turn, i) =>
      (
        [
          ['user', turn.question],
          ['assistant', turn.answer],
        ] as const
      )
        .filter(([, text]) => text.length > 0)
        .map(([role, text]) => ({
          key: thread.id + '/' + i + '-' + role,
          timestamp: role === 'assistant' ? turn.answeredAt : turn.askedAt,
          role,
          text,
          quotes:
            role === 'user' && turn.quote
              ? (() => {
                  const preview = previewQuickQaQuote(turn.quote.text);
                  return [
                    {
                      text: preview,
                      ...(turn.quote.truncated && !preview.endsWith('…')
                        ? { truncated: true }
                        : {}),
                    },
                  ];
                })()
              : undefined,
          field: 'body',
          prefix: true,
          replyInfo: role === 'assistant' ? turn.replyInfo : undefined,
          closedAt:
            role === 'assistant'
              ? streaming && i === lastTurn && turn.answeredAt === undefined
                ? null
                : turn.answeredAt
              : undefined,
        })),
    );
  };
  const listHeight = () => {
    const current = rows();
    return transcriptSize.height(current.length, (index) => current[index]!.key);
  };
  const placeholder = () => {
    if (activeQuote()) return tr('Ask about the selected text…');
    return question.thread()?.turns.length ? tr('Ask a follow-up') : tr('Quick question');
  };
  const quotePreview = () => {
    const quote = activeQuote();
    if (!quote) return '';
    const text = previewQuickQaQuote(quote.text, 240);
    return quote.truncated && !text.endsWith('…') ? text + '…' : text;
  };
  const hasTranscript = () => rows().length > 0 || question.running() || !!question.error();
  return (
    <View style={{ flexShrink: 1, minHeight: 0 }}>
      <CompactInputBar
        attach={(node) => {
          inputRef = node;
        }}
        label={tr('Quick question')}
        placeholder={placeholder()}
        value={draft()}
        change={(value) => draft.set(value)}
        submit={submit}
        actions={
          <>
            <If when={question.running()}>
              <IconButton label={tr('Stop')} icon="stop" onPress={question.stop} />
            </If>
            <Menu
              open={menu()}
              onOpenChange={({ open }) => menu.set(open)}
              placement="bottom"
              align="end"
              popupStyle={{ ...floatingStyle(), width: 224 }}
              trigger={
                <Button
                  accessibilityLabel={tr('Launcher actions')}
                  selected={menu()}
                  style={{
                    ...controlStyle(),
                    width: 32,
                    paddingHorizontal: 8,
                    alignItems: 'center',
                  }}
                  selectedStyle={selectedRowStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="more" size={16} color={menu() ? C.text : C.muted} />
                </Button>
              }
            >
              <MenuItem
                disabled={busy() || !question.thread()?.turns.length}
                style={menuRowStyle()}
                hoverStyle={menuRowHoverStyle()}
                focusStyle={menuRowHoverStyle()}
                disabledStyle={controlDisabledStyle}
                onSelect={() => {
                  menu.set(false);
                  props.promote();
                }}
              >
                <Icon name="expand" size={16} color={C.secondary} />
                <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>
                  {tr('Continue as a conversation')}
                </Text>
              </MenuItem>
              <MenuItem
                disabled={busy()}
                style={menuRowStyle()}
                hoverStyle={menuRowHoverStyle()}
                focusStyle={menuRowHoverStyle()}
                disabledStyle={controlDisabledStyle}
                onSelect={() => {
                  menu.set(false);
                  props.back();
                }}
              >
                <Icon name={props.closeOnBack ? 'close' : 'back'} size={16} color={C.secondary} />
                <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>
                  {props.closeOnBack ? tr('Close') : tr('Back')}
                </Text>
              </MenuItem>
            </Menu>
          </>
        }
      />
      <If when={activeQuote() !== null}>
        <View style={{ paddingHorizontal: 16, paddingBottom: 10 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingVertical: 6,
              paddingLeft: 10,
              paddingRight: 6,
              borderRadius: radius(8),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          >
            <View
              style={{
                width: 2,
                alignSelf: 'stretch',
                borderRadius: 1,
                backgroundColor: C.accent,
                flexShrink: 0,
              }}
            />
            <Text
              style={[
                { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                { numberOfLines: 2, textOverflow: 'ellipsis' },
              ]}
            >
              {quotePreview()}
            </Text>
            <IconButton
              compact
              label={tr('Remove quote')}
              icon="close"
              onPress={() => {
                pendingQuote.set(null);
                inputRef?.focus();
              }}
            />
          </View>
        </View>
      </If>
      <If when={hasTranscript()}>
        <View
          style={{
            flexShrink: 1,
            minHeight: 0,
            borderTopWidth: lineWidth(),
            borderTopColor: C.lineSoft,
          }}
        >
          <List
            ref={list}
            each={rows()}
            keyExtractor={(row) => row.key}
            alignment="bottom"
            estimatedItemSize={96}
            maintainVisibleContentPosition={{ autoscrollToBottomThreshold: 32 }}
            style={{ height: listHeight(), flexShrink: 1, minHeight: 0 }}
            contentStyle={{ paddingVertical: 16, paddingHorizontal: 16 }}
          >
            {(row) => (
              <View
                onLayout={({ bounds }) => transcriptSize.measure(row().key, bounds.size.height)}
              >
                <MessageRow
                  item={row}
                  compactChat
                  localQuickReply
                  sessionId={question.thread()!.id}
                  through={() => 0}
                  previewImage={() => {}}
                  toolMaxHeight={() => 400}
                  userScroll={() => {}}
                  openLink={async (target) => {
                    if (/^https?:\/\//i.test(target)) await openUrl(target);
                  }}
                />
              </View>
            )}
          </List>
          <If when={question.running() && !question.thread()?.turns.at(-1)?.answer}>
            <View style={{ paddingHorizontal: 16 }}>
              <BotWorking detail={() => ''} />
            </View>
          </If>
          <If when={!!question.error()}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 8 }}>
              <InlineCallout
                tone={
                  question.error() === tr('Continue in the main window to keep chatting.')
                    ? 'warning'
                    : 'danger'
                }
                message={question.error()}
              />
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}
