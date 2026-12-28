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
  announce,
  computed,
  effect,
  keymap,
  reduceMotion,
  safeAreaInsets,
  screenReaderEnabled,
  signal,
  Text,
  View,
  token,
} from 'nsh';
import { DiffView, type DiffLineRange, type DiffViewRef, NavPage } from 'nsh/base';
import { createTextCopy } from '../../copyText';
import { diffLines, type Selection } from '../../diffSelection';
import { formatCount, tr } from '../../locale';
import {
  appendCommentedQuote,
  appendFileQuote,
  getDraft,
  quoteLimit,
  type ParsedDiffFile,
} from '../../state/chat';
import { showToast } from '../../state/hostPool';
import { hapticNotification, hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Button, Icon, ScreenHeader } from '../../ui';
import { glassSurfaceStyle } from '../../ui/Glass';
import { fileQuote } from '../../draftQuotes';
import { trimHostWhitespace } from '../../hostText';
import { QuoteNoteEditor } from './QuoteNoteEditor';
import { findDraftQuote } from '../../state/draftQuotes';

export function DiffScreen(props: {
  rootId: string;
  sessionId: string;
  active: () => boolean;
  canQuote: boolean;
  file: ParsedDiffFile;
  zoomSource?: string;
  onBack: () => void;
  onQuotedBackToChat: () => void;
}) {
  const selected = signal<Selection | null>(null);
  const commenting = signal<DiffLineRange | null>(null);
  const lines = computed(() => diffLines(props.file.patch));
  const limitReached = () => getDraft(props.rootId, props.sessionId).quotes.length >= quoteLimit;
  const fileName = () => props.file.path.split('/').pop() || props.file.path;
  const quoteForRange = (range: DiffLineRange) =>
    fileQuote(props.file.path, lines().label(range), {
      side: range.side,
      text: lines().snippet(range),
    });
  const canComment = (range: DiffLineRange) =>
    !limitReached() ||
    !!findDraftQuote(getDraft(props.rootId, props.sessionId).quotes, quoteForRange(range));
  const normalizedPatch = () =>
    props.file.patch.endsWith('\n') ? props.file.patch : props.file.patch + '\n';

  const quoteAndReturn = (picked: DiffLineRange) => {
    if (!props.canQuote || limitReached()) return;
    const line = lines().label(picked);
    if (
      !appendFileQuote(props.rootId, props.sessionId, props.file.path, line, {
        side: picked.side,
        text: lines().snippet(picked),
      })
    )
      return;
    hapticNotification('success');
    showToast(tr('Quoted {path}:{line}', { path: fileName(), line }));
    props.onQuotedBackToChat();
  };

  return (
    <NavPage
      ios={{ zoomTransition: reduceMotion() ? undefined : props.zoomSource }}
      style={{ flex: 1 }}
      title={fileName()}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={<ScreenHeader title={fileName()} backLabel={tr('Changes')} onBack={props.onBack} />}
    >
      <DiffContent />
    </NavPage>
  );

  function DiffContent() {
    const insets = safeAreaInsets();
    const diffScroll = signal<DiffViewRef | undefined>(undefined);
    const copy = createTextCopy();
    function rangeValue(range: Selection) {
      const line = lines().label(range);
      const text = lines().headText(range);
      return range.side === 'old'
        ? tr('Original, {line}: {text}', { line, text })
        : tr('Updated, {line}: {text}', { line, text });
    }
    function copySelection() {
      const range = selected();
      if (range) void copy(lines().snippet(range), tr('Copied'));
    }
    function move(delta: -1 | 1, extend: boolean) {
      const next = lines().move(selected(), delta, extend);
      if (!next) return;
      selected.set(next);
      const { side, start, end } = next;
      const view = diffScroll();
      view?.setSelectedLines({ side, start, end });
      view?.revealLine(side, lines().revealLine(next), { path: props.file.path, animated: false });
      if (screenReaderEnabled()) announce(rangeValue(next));
    }
    effect(() => {
      if (!props.canQuote || !props.active()) return;
      return keymap.bind(
        {
          up: () => move(-1, false),
          down: () => move(1, false),
          'shift+up': () => move(-1, true),
          'shift+down': () => move(1, true),
        },
        { repeat: true, when: 'notEditing' },
      );
    });
    const hasSelection = computed(() => selected() !== null);
    effect(() => {
      if (!props.canQuote || !props.active() || !hasSelection()) return;
      return keymap.bind(
        {
          'mod+c': copySelection,
          'mod+enter': () => {
            const range = selected();
            if (range) quoteAndReturn(range);
          },
        },
        { when: 'notEditing' },
      );
    });
    const extendLabel = (delta: -1 | 1) =>
      delta < 0 ? tr('Extend selection up') : tr('Extend selection down');
    function lineActions() {
      if (!props.canQuote || !props.active() || !lines().defaultQuote) return [];
      const range = selected();
      if (!range)
        return [{ name: 'first', label: tr('Select first line'), run: () => move(1, false) }];
      const actions = [];
      for (const delta of [-1, 1] as const) {
        if (lines().move(range, delta, false))
          actions.push({
            name: delta < 0 ? 'previous' : 'next',
            label: delta < 0 ? tr('Previous line') : tr('Next line'),
            run: () => move(delta, false),
          });
        if (lines().move(range, delta, true))
          actions.push({
            name: delta < 0 ? 'extendUp' : 'extendDown',
            label: extendLabel(delta),
            run: () => move(delta, true),
          });
      }
      actions.push({ name: 'copy', label: tr('Copy'), run: copySelection });
      if (canComment(range))
        actions.push({
          name: 'comment',
          label: tr('Add comment'),
          run: () => commenting.set(range),
        });
      if (!limitReached())
        actions.push({
          name: 'quote',
          label: tr('Quote line to chat'),
          run: () => quoteAndReturn(range),
        });
      return actions;
    }
    const extendButton = (delta: -1 | 1) => (
      <Button
        accessibilityLabel={extendLabel(delta)}
        disabled={!lines().move(selected(), delta, true)}
        style={{
          width: spacing.rowMinHeight,
          height: spacing.rowMinHeight,
          alignItems: 'center',
          justifyContent: 'center',
          borderRadius: spacing.pillRadius,
        }}
        onPress={() => {
          hapticSelection();
          move(delta, true);
        }}
      >
        <Text style={{ ...type.headline, color: token('primary') }}>{delta < 0 ? '↑' : '↓'}</Text>
      </Button>
    );
    const quoteBarHeight = signal(0);
    const bottom = () => insets().bottom + 8;
    return (
      <View style={{ flex: 1, backgroundColor: token('canvas') }}>
        <View
          style={{
            paddingVertical: 8,
            paddingLeft: insets().left + 12,
            paddingRight: insets().right + 12,
            backgroundColor: token('grouped-bg'),
            borderBottomWidth: spacing.hairline,
            borderBottomColor: token('separator'),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 10,
          }}
        >
          <Text
            role="header"
            accessibilityLabel={tr('Diff: {path}', { path: props.file.path })}
            accessibilityState={{ selected: hasSelection() }}
            accessibilityValue={selected() ? { text: rangeValue(selected()!) } : undefined}
            accessibilityActions={lineActions().map(({ name, label }) => ({ name, label }))}
            onAccessibilityAction={({ actionName }) =>
              lineActions()
                .find((action) => action.name === actionName)
                ?.run()
            }
            style={{
              ...type.mono,
              fontSize: 12,
              color: token('muted-foreground'),
              flex: 1,
              numberOfLines: 1,
              textOverflow: 'ellipsis-middle',
            }}
          >
            {props.file.path}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={props.file.added > 0}>
              <Text
                style={{
                  ...type.caption,
                  fontWeight: '600',
                  fontVariant: ['tabular-nums'],
                  color: token('diff-add-fg'),
                }}
              >
                {'+' + formatCount(props.file.added)}
              </Text>
            </If>
            <If when={props.file.deleted > 0}>
              <Text
                style={{
                  ...type.caption,
                  fontWeight: '600',
                  fontVariant: ['tabular-nums'],
                  color: token('diff-del-fg'),
                }}
              >
                {'-' + formatCount(props.file.deleted)}
              </Text>
            </If>
          </View>
        </View>
        <DiffView
          testID="diff-code"
          ref={(ref) => diffScroll.set(ref)}
          patch={normalizedPatch()}
          layout="unified"
          softWrap
          inline="wordAlt"
          indicators="classic"
          fontSize={12.5}
          lineHeight={20}
          contextLines={3}
          styles={{
            gutter: { backgroundColor: token('grouped-bg') },
            lineAdded: { backgroundColor: token('diff-add-bg') },
            lineDeleted: { backgroundColor: token('diff-del-bg') },
            indicatorAdded: { color: token('diff-add-fg') },
            indicatorDeleted: { color: token('diff-del-fg') },
            separator: { backgroundColor: token('grouped-bg') },
          }}
          selectLineOnPress={props.canQuote}
          onLineSelectionChange={
            props.canQuote
              ? ({ range }) => {
                  if (!range) return selected.set(null);
                  const previous = selected();
                  const anchor =
                    previous?.side === range.side && previous.anchor === range.end
                      ? range.end
                      : range.start;
                  selected.set({ ...range, anchor });
                  if (range.start === range.end) hapticSelection();
                }
              : undefined
          }
          renderAddAnnotation={
            props.canQuote
              ? (range) => (
                  <Button
                    accessibilityLabel={tr('Quote line {line} to chat', {
                      line: lines().label(range, true),
                    })}
                    disabled={limitReached()}
                    onPress={() => quoteAndReturn(range)}
                    style={{
                      width: 20,
                      height: 20,
                      borderRadius: 5,
                      backgroundColor: token('primary'),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="plus" size={16} color={token('primary-foreground')} />
                  </Button>
                )
              : undefined
          }
          contentInset={{
            top: 0,
            bottom: props.canQuote ? quoteBarHeight() + bottom() + 8 : insets().bottom,
          }}
          style={{ flex: 1, marginLeft: insets().left, marginRight: insets().right }}
        />

        <If when={props.canQuote}>
          <View
            style={{
              position: 'absolute',
              left: Math.max(spacing.pageX, insets().left),
              right: Math.max(spacing.pageX, insets().right),
              bottom: bottom(),
              alignItems: 'center',
              pointerEvents: 'box-none',
            }}
          >
            <View
              testID="diff-quote-bar"
              ios={{
                scrollEdgeElement: diffScroll()
                  ? { scrollView: diffScroll()!.node, edge: 'bottom' }
                  : undefined,
              }}
              onLayout={({ bounds }) => quoteBarHeight.set(Math.ceil(bounds.size.height))}
              style={{
                ...glassSurfaceStyle(spacing.pillRadius),
                padding: 4,
                maxWidth: '100%',
                flexDirection: 'row',
                alignItems: 'center',
              }}
            >
              <If when={!!selected() && !limitReached()}>
                {extendButton(-1)}
                {extendButton(1)}
              </If>
              <Button
                accessibilityLabel={tr('Comment')}
                class="active:opacity-60 disabled:opacity-45"
                style={{
                  width: spacing.rowMinHeight,
                  height: spacing.rowMinHeight,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                disabled={
                  !(selected() ?? lines().defaultQuote) ||
                  !canComment((selected() ?? lines().defaultQuote)!)
                }
                onPress={() => commenting.set(selected() ?? lines().defaultQuote)}
              >
                <Icon name="chat" size={18} color={token('glass-accent')} />
              </Button>
              <View style={{ flexShrink: 1 }}>
                <ActionButton
                  title={
                    limitReached()
                      ? tr('Quote limit reached ({count})', { count: quoteLimit })
                      : selected()
                        ? tr('Quote line {line} to chat', {
                            line: lines().label(selected()!, true),
                          })
                        : tr('Quote line to chat')
                  }
                  variant="glassPrimary"
                  icon="quote"
                  compact
                  pill
                  minHeight={spacing.rowMinHeight}
                  disabled={limitReached() || !lines().defaultQuote}
                  onPress={() => quoteAndReturn(selected() ?? lines().defaultQuote)}
                />
              </View>
            </View>
          </View>
        </If>
        <If when={commenting()}>
          {(range) => {
            const picked = range();
            const quote = quoteForRange(picked);
            const existing = findDraftQuote(getDraft(props.rootId, props.sessionId).quotes, quote);
            return (
              <QuoteNoteEditor
                reference={existing?.reference ?? quote.reference}
                required={!existing}
                onCancel={() => commenting.set(null)}
                onSave={(note) => {
                  if (!appendCommentedQuote(props.rootId, props.sessionId, quote, note)) return;
                  commenting.set(null);
                  hapticNotification('success');
                  if (!existing?.reference.note && trimHostWhitespace(note))
                    showToast(tr('Comment added'));
                }}
              />
            );
          }}
        </If>
      </View>
    );
  }
}
