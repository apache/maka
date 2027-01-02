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
  batch,
  computed,
  fontScale,
  type InputRef,
  Keyboard,
  type JSX,
  keyboardFrame,
  platform,
  Scroll,
  reduceMotion,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import { InputAccessoryView } from 'nsh/mobile';
import {
  AlertDialog,
  createNavStack,
  Dialog,
  Input,
  MenuButton,
  NavPage,
  NavStack,
} from 'nsh/base';
import type { DraftQuote } from '../../state/chat';
import type { QuoteRef } from '../../bridge';
import { trimHostWhitespace } from '../../hostText';
import { formatCount, tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Button, Icon } from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';

type EditorProps = {
  reference: QuoteRef;
  onSave: (note: string) => void;
  onCancel: () => void;
};

function createEditor(props: EditorProps) {
  const initial = () => props.reference.note ?? '';
  const note = signal(initial());
  const composing = signal(false);
  const dirty = computed(() => composing() || note() !== initial());
  const canSave = computed(
    () => !composing() && note() !== initial() && !!trimHostWhitespace(note()),
  );
  return {
    get reference() {
      return props.reference;
    },
    get initial() {
      return initial();
    },
    note,
    composing,
    dirty,
    canSave,
    save: props.onSave,
    submit() {
      if (canSave()) props.onSave(note());
    },
    async cancel() {
      if (!dirty() || (await confirmDiscard())) props.onCancel();
    },
  };
}

type Editor = ReturnType<typeof createEditor>;

const accessory = 'maka-quote-comment';
const compactEditor = (tray?: TrayEditor) =>
  !!tray && fontScale() >= 1.5 && keyboardFrame().height > 0;

function fields(editor: Editor, tray?: TrayEditor) {
  let input: InputRef | undefined;
  let focused = false;
  const expanded = signal(false);
  const excerptLines = signal(1);
  const compact = () => compactEditor(tray);
  const summary = () => (editor.reference.label || tr('Quote')) + ' · ' + editor.reference.text;
  const collapsed = () => compact() && !expanded();
  const excerptHeight = () => {
    if (!tray) return;
    if (collapsed()) return spacing.rowMinHeight;
    const label = compact() ? 0 : Math.ceil(type.caption.lineHeight * fontScale()) + 2;
    const lines = expanded() ? excerptLines() : 2;
    const height = label + Math.ceil(type.footnote.lineHeight * lines * fontScale());
    return expanded() ? Math.min(140, height) : height;
  };
  const step = (offset: number) => {
    if (tray?.move(offset)) {
      expanded.set(false);
      input?.setSelection(editor.initial.length);
    }
  };
  return (
    <>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          minHeight: spacing.rowMinHeight,
          height: excerptHeight(),
          maxHeight: compact() ? '25%' : platform.os === 'ios' ? '35%' : undefined,
        }}
      >
        <View
          style={{
            width: 3,
            alignSelf: 'stretch',
            backgroundColor: token('primary'),
            borderRadius: 2,
          }}
        />
        <Each of={[tray?.index() ?? 0]} key={(index) => index}>
          {() => (
            <Scroll
              style={{ flex: 1, minWidth: 0, alignSelf: 'stretch' }}
              contentStyle={{ gap: 2, paddingVertical: collapsed() ? 8 : 0 }}
              scrollsToTop={false}
              keyboardShouldPersistTaps="handled"
              keyboardDismissMode="interactive"
            >
              <If when={!compact()}>
                <Text
                  style={{
                    ...type.caption,
                    color: token('primary'),
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {editor.reference.label || tr('Quote')}
                </Text>
              </If>
              <Text
                accessibilityLabel={collapsed() ? summary() : undefined}
                maxFontSizeMultiplier={collapsed() ? 1.35 : undefined}
                onTextLayout={tray ? ({ lines }) => excerptLines.set(lines.length) : undefined}
                style={{
                  ...type.footnote,
                  color: token('muted-foreground'),
                  numberOfLines: collapsed() ? 1 : platform.os === 'ios' ? undefined : 2,
                  textOverflow: 'ellipsis',
                }}
              >
                {compact() ? summary() : editor.reference.text}
              </Text>
            </Scroll>
          )}
        </Each>
        <If when={tray && (compact() || excerptLines() > 2)}>
          <Button
            accessibilityLabel={expanded() ? tr('Collapse message') : tr('Expand message')}
            onPress={() => expanded.update((open) => !open)}
            style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
          >
            <View style={{ rotate: expanded() ? '180deg' : '0deg' }}>
              <Icon name="chevronDown" size={16} color={token('primary')} />
            </View>
          </Button>
        </If>
        <If when={platform.os !== 'ios' && !tray && editor.initial}>
          <MenuButton
            accessibilityLabel={tr('More')}
            disabled={editor.composing()}
            items={[
              { id: 'remove', label: tr('Remove comment'), icon: 'trash', destructive: true },
            ]}
            onSelect={() => editor.save('')}
            style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
          >
            <Icon name="more" size={20} color={token('primary')} />
          </MenuButton>
        </If>
      </View>
      <Input
        testID="quote-comment-input"
        accessibilityLabel={tr('Comment')}
        placeholder={tr('Add comment')}
        ref={(view) => (input = view)}
        ios={tray ? { inputAccessoryViewID: accessory } : undefined}
        onFocus={
          tray
            ? () => {
                if (!focused) {
                  focused = true;
                  input?.setSelection(editor.initial.length);
                }
              }
            : undefined
        }
        defaultValue={tray ? undefined : editor.initial}
        value={tray ? editor.note() : undefined}
        multiline
        autoFocus
        onChange={({ value }) => editor.note.set(value)}
        onCompositionChange={({ composing: active }) => editor.composing.set(active)}
        style={{
          ...type.body,
          flex: 1,
          minHeight: spacing.rowMinHeight,
          backgroundColor: token('surface'),
          color: token('foreground'),
          borderRadius: spacing.controlRadius,
          paddingHorizontal: 12,
          paddingVertical: compact() ? 8 : 10,
        }}
      />
      {tray ? (
        <InputAccessoryView
          nativeID={accessory}
          style={{
            height: spacing.rowMinHeight,
            backgroundColor: token('grouped-bg'),
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: spacing.pageX,
          }}
        >
          <Each of={[-1, 1]}>
            {(offset) => (
              <Button
                accessibilityLabel={
                  tray.adjacent(offset())
                    ? tr('Quote') + ' ' + formatCount(tray.index() + 1 + offset())
                    : tr('Quote')
                }
                disabled={editor.composing() || !tray.adjacent(offset())}
                onPress={() => step(offset())}
                style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
              >
                <View style={{ rotate: offset() < 0 ? '180deg' : '0deg' }}>
                  <Icon name="chevronDown" size={18} color={token('primary')} />
                </View>
              </Button>
            )}
          </Each>
          <View style={{ flex: 1 }} />
          <Button
            accessibilityLabel={tr('Dismiss keyboard')}
            onPress={() => Keyboard.dismiss()}
            style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
          >
            <Icon name="keyboardDown" size={18} color={token('primary')} />
          </Button>
        </InputAccessoryView>
      ) : null}
    </>
  );
}

type Overview = {
  quotes: readonly DraftQuote[];
  count: number;
  onClear?: () => void;
  onAskSide?: () => void;
  onLocate?: (quote: DraftQuote) => void;
  onRemove?: (id: number) => void;
  onSelect: (id: number) => void;
  renderList: (edit: (quote: DraftQuote) => void) => JSX.Element;
  onSave: (quote: DraftQuote, note: string) => boolean;
};

function createTrayEditor(list: Overview, quote: DraftQuote, back: () => void, close: () => void) {
  const target = signal(quote);
  const index = computed(() => list.quotes.findIndex((item) => item.id === target().id));
  const adjacent = (offset: number) => list.quotes[index() + offset];
  const editor = createEditor({
    get reference() {
      return target().reference;
    },
    onSave: (note) => {
      if (list.onSave(target(), note)) back();
    },
    onCancel: close,
  });
  const commit = () =>
    !editor.composing() && (!editor.dirty() || list.onSave(target(), editor.note()));
  const select = (item: DraftQuote) => {
    batch(() => {
      target.set(item);
      editor.note.set(item.reference.note ?? '');
    });
  };
  const remove = async () => {
    const current = target();
    const { action } = await AlertDialog.show({
      title: tr('Remove quote: {text}', { text: current.reference.text.slice(0, 80) }),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'remove', label: tr('Remove'), role: 'destructive' },
      ],
    });
    if (action === 'remove') {
      back();
      list.onRemove?.(current.id);
    }
  };
  return {
    editor,
    index,
    adjacent,
    position: () => formatCount(index() + 1) + '/' + formatCount(list.quotes.length),
    commit,
    move(offset: number) {
      const next = adjacent(offset);
      if (!next || !commit()) return false;
      select(next);
      return true;
    },
    done() {
      if (commit()) {
        list.onSelect(target().id);
        close();
      }
    },
    menu() {
      const current = target();
      const ref = current.reference;
      return [
        {
          label: tr('Discard Edits'),
          symbol: 'arrow.uturn.backward',
          disabled: !editor.dirty(),
          onSelect: back,
        },
        ...(list.onLocate && (current.anchor || ref.sourceMessageId || ref.sourceTurnId)
          ? [
              {
                label: tr('Show original: {text}', { text: ref.text.slice(0, 80) }),
                symbol: 'arrow.up.forward',
                onSelect: () => {
                  if (!commit()) return;
                  const saved = list.quotes[index()];
                  if (!saved) return;
                  select(saved);
                  list.onLocate?.(saved);
                },
              },
            ]
          : []),
        ...(editor.initial
          ? [
              {
                label: tr('Remove comment'),
                symbol: 'text.badge.minus',
                onSelect: () => editor.save(''),
              },
            ]
          : []),
        ...(list.onRemove
          ? [
              {
                label: tr('Remove quote: {text}', { text: ref.text.slice(0, 80) }),
                symbol: 'trash',
                destructive: true,
                onSelect: () => void remove(),
              },
            ]
          : []),
      ];
    },
  };
}

type TrayEditor = ReturnType<typeof createTrayEditor>;

async function removeComment(editor: Editor) {
  const { action } = await AlertDialog.show({
    title: tr('Remove comment'),
    actions: [
      { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      { id: 'remove', label: tr('Remove'), role: 'destructive' },
    ],
  });
  if (action === 'remove') editor.save('');
}

function listMenu(list: Overview) {
  const menu = [
    ...(list.onAskSide
      ? [
          {
            label: tr('Ask Side Question'),
            symbol: 'arrow.triangle.branch',
            onSelect: list.onAskSide,
          },
        ]
      : []),
    ...(list.onClear
      ? [
          {
            label: tr('Clear all quotes'),
            symbol: 'trash',
            destructive: true,
            onSelect: list.onClear,
          },
        ]
      : []),
  ];
  return menu.length ? [{ symbol: 'ellipsis', label: tr('More'), menu }] : [];
}

export function QuoteNavigation(props: ({ initial: Editor } | Overview) & { onClose: () => void }) {
  const nav = createNavStack<{ editor: Editor; tray?: TrayEditor } | Overview>([
    'initial' in props ? { editor: props.initial } : props,
  ]);
  const current = () => nav.routes().at(-1)!;
  const overview = () => 'renderList' in current();
  const dismissible = () => {
    const page = current();
    return !('editor' in page && page.editor.dirty());
  };
  const edit = (quote: DraftQuote) => {
    const list = current();
    if (!('renderList' in list)) return;
    const tray = createTrayEditor(list, quote, () => nav.pop(), props.onClose);
    nav.push({ editor: tray.editor, tray });
  };
  return (
    <Dialog
      open
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={overview() ? tr('Quote') : tr('Comment')}
      detents={['medium', 'large']}
      detent={!overview() && 'renderList' in props ? 'large' : undefined}
      grabber
      closeOnSwipe={dismissible()}
      closeOnEscape={dismissible()}
      closeOnBackdropPress={dismissible()}
      onCancel={() => {
        const page = current();
        if ('editor' in page && page.editor.dirty()) void page.editor.cancel();
      }}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => {
          if ('renderList' in route) {
            return (
              <NavPage
                title={tr('Quote') + ' (' + formatCount(route.count) + ')'}
                headerBackTitle={tr('Quote')}
                ios={{
                  headerLeftItems: listMenu(route),
                  headerRightItems: [
                    { systemItem: 'done', label: tr('Done'), onPress: props.onClose },
                  ],
                }}
                style={{ flex: 1, backgroundColor: token('grouped-bg') }}
              >
                <Scroll
                  testID="chat-quote-sheet-scroll"
                  style={{ flex: 1 }}
                  contentStyle={{
                    paddingTop: 12,
                    paddingBottom: 'calc(env(safe-area-inset-bottom) + 24px)',
                  }}
                >
                  {route.renderList(edit)}
                </Scroll>
              </NavPage>
            );
          }
          const { editor, tray } = route;
          const compact = () => compactEditor(tray);
          return (
            <NavPage
              title={
                tray
                  ? tr('Comment') + ' · ' + tray.position()
                  : editor.initial
                    ? tr('Edit comment')
                    : tr('Add comment')
              }
              animation={reduceMotion() ? 'none' : 'default'}
              popOnBack={!editor.composing()}
              onDismiss={() => tray?.commit()}
              ios={{
                headerLeftItems: !tray
                  ? [
                      {
                        systemItem: 'cancel',
                        label: tr('Cancel'),
                        onPress: () => void editor.cancel(),
                      },
                    ]
                  : undefined,
                headerRightItems: tray
                  ? [
                      {
                        systemItem: 'done',
                        label: tr('Done'),
                        disabled: editor.composing(),
                        onPress: tray.done,
                      },
                      {
                        symbol: 'ellipsis',
                        label: tr('More'),
                        disabled: editor.composing(),
                        menu: tray.menu(),
                      },
                    ]
                  : [
                      {
                        systemItem: 'save',
                        label: tr('Save'),
                        disabled: !editor.canSave(),
                        onPress: editor.submit,
                      },
                      ...(editor.initial
                        ? [
                            {
                              symbol: 'text.badge.minus',
                              label: tr('Remove comment'),
                              sharesBackground: false,
                              disabled: editor.composing(),
                              onPress: () => void removeComment(editor),
                            },
                          ]
                        : []),
                    ],
              }}
              style={{ flex: 1, backgroundColor: token('grouped-bg') }}
            >
              <View
                style={{
                  flex: 1,
                  minHeight: 0,
                  gap: compact() ? 8 : 12,
                  paddingHorizontal: spacing.pageX,
                  paddingTop: compact() ? 8 : 12,
                  paddingBottom: compact()
                    ? 'calc(env(keyboard-inset-height) + 4px)'
                    : keyboardFrame().height > 0
                      ? 'calc(env(keyboard-inset-height) + 12px)'
                      : 'calc(env(safe-area-inset-bottom) + 12px)',
                }}
              >
                {fields(editor, tray)}
              </View>
            </NavPage>
          );
        }}
      </NavStack>
    </Dialog>
  );
}

export function QuoteNoteEditor(props: EditorProps) {
  const editor = createEditor(props);
  if (platform.os === 'ios') return <QuoteNavigation initial={editor} onClose={props.onCancel} />;
  return (
    <Dialog
      open
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Comment')}
      detents={['medium', 'large']}
      grabber
      closeOnSwipe={!editor.dirty()}
      closeOnEscape={!editor.dirty()}
      closeOnBackdropPress={!editor.dirty()}
      onOpenChange={({ open }) => {
        if (!open) props.onCancel();
      }}
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: token('grouped-bg'),
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        paddingBottom:
          keyboardFrame().height > 0
            ? 'calc(env(keyboard-inset-height) + 12px)'
            : 'calc(env(safe-area-inset-bottom) + 12px)',
        paddingHorizontal: spacing.pageX,
        gap: 12,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <ActionButton
          title={tr('Cancel')}
          variant="quiet"
          compact
          minHeight={44}
          onPress={() => void editor.cancel()}
        />
        <Text
          role="header"
          style={{ ...type.headline, flex: 1, textAlign: 'center', color: token('foreground') }}
        >
          {tr('Comment')}
        </Text>
        <ActionButton
          title={tr('Save')}
          variant="glassPrimary"
          compact
          pill
          minHeight={44}
          disabled={!editor.canSave()}
          onPress={() => editor.submit()}
        />
      </View>
      {fields(editor)}
    </Dialog>
  );
}
