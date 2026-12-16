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
  computed,
  effect,
  inputAction,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type InputRef,
} from 'nsh';
import { Input, type DataTableRef, type DataTableSelection } from 'nsh/base';
import type { QuoteRef } from '../../../../../packages/plugin-sdk/src/index.js';
import type { SelectionAskMode } from '../../../../../packages/plugin-sdk/src/workspace-view.js';
import { tr } from '../locale';
import { reportClipboardError, writeClipboardText } from '../MessageCopy';
import { hasOpenModalSurface } from '../ModalDialog';
import { SettingsConfirm } from '../SettingsPage';
import { buildTableQuote, workbookRange, type TableRange } from '../stageFileQuote';
import { errorText, renderText } from '../text';
import {
  ActionButton,
  bodyTextStyle,
  C,
  captionTextStyle,
  floatingStyle,
  lineWidth,
  radius,
  textTooltip,
} from '../ui';
import type { CsvPage } from './CsvTableView';
import type { SpreadsheetPreviewReady } from './SpreadsheetView';

export type TableDelivery = {
  mode(): SelectionAskMode;
  deliver(quote: QuoteRef, text: string, action: 'insert' | 'send'): boolean;
  viewChat?: () => void;
};

export function createTableQuestion() {
  const text = signal('');
  const pending = signal<{ discard(): void } | null>(null);
  const snapshot = signal<Snapshot | null>(null);
  const generation = signal(0);
  const accepted = signal(false);
  const verification = signal<symbol | null>(null);
  const hasText = () => text().trim().length > 0;
  const clearSelection = () => {
    verification.set(null);
    pending.set(null);
    snapshot.set(null);
    generation.set(generation() + 1);
  };
  return {
    text,
    hasText,
    pending,
    snapshot,
    generation,
    accepted,
    verification,
    cancelEditor: undefined as (() => void) | undefined,
    input: null as InputRef | null,
    editing: () => snapshot() !== null,
    clearSelection,
    detach() {
      accepted.set(false);
      clearSelection();
    },
    leave(discard: () => void) {
      verification.set(null);
      if (!hasText()) {
        text.set('');
        discard();
      } else pending.set({ discard });
    },
  };
}
type TableQuestion = ReturnType<typeof createTableQuestion>;

export function tableLeaveDialog(title: string, text: string, finish: (discard: boolean) => void) {
  return (
    <SettingsConfirm
      title={tr('Discard the unsent question?')}
      body={title}
      note={text}
      confirm={tr('Discard')}
      cancel={tr('Keep editing')}
      destructive
      onConfirm={() => finish(true)}
      onCancel={() => finish(false)}
    />
  );
}

export function TableQuestionGuard(props: { question: TableQuestion }) {
  const q = props.question;
  const discard = () => {
    const next = q.pending();
    q.pending.set(null);
    q.text.set('');
    next?.discard();
  };
  return (
    <If when={q.pending() !== null || (!q.editing() && q.hasText())}>
      <View style={{ gap: 4, padding: 6, backgroundColor: C.surface }}>
        <Text style={{ ...captionTextStyle, color: C.text }}>
          {q.pending()
            ? tr('Discard the unsent question?')
            : tr('Select cells again to use your unsent question.')}
        </Text>
        <If when={!q.editing()}>
          <Scroll style={{ maxHeight: 64 }}>
            <Text style={{ ...bodyTextStyle, color: C.text, userSelect: 'text' }}>{q.text()}</Text>
          </Scroll>
        </If>
        <View style={{ flexDirection: 'row', gap: 4 }}>
          <If when={!q.editing()}>
            <ActionButton
              label={tr('Copy')}
              onPress={() => void writeClipboardText(q.text()).catch(reportClipboardError)}
            />
          </If>
          <If when={q.pending() !== null}>
            <ActionButton
              label={tr('Keep editing')}
              onPress={() => {
                q.pending.set(null);
                q.input?.focus();
              }}
            />
          </If>
          <ActionButton tone="danger" label={tr('Discard')} onPress={discard} />
        </View>
      </View>
    </If>
  );
}

export type TableAsk = {
  delivery?: TableDelivery;
  source: string;
  verify(version: string): Promise<boolean>;
  question: TableQuestion;
  current(): boolean;
};

type Point = { x: number; y: number };
type TablePage = SpreadsheetPreviewReady | CsvPage;

type Snapshot = {
  range: TableRange;
  quote: QuoteRef;
  truncated: boolean;
  page: TablePage;
};

export type TableAskController = ReturnType<typeof createTableAsk>;

type Workbook = {
  active(): SpreadsheetPreviewReady;
  pages(): Iterable<SpreadsheetPreviewReady>;
  loading(): boolean;
  failed(): boolean;
};

export function createTableAsk(ask: TableAsk, source: Workbook | { csv(): CsvPage }) {
  const workbook = 'csv' in source ? null : source;
  const active = 'csv' in source ? source.csv : source.active;
  const q = ask.question;
  const tableSelection = signal<DataTableSelection | null>(null);
  const order = signal<number[] | null>(null);
  const snapshot = q.snapshot;
  const point = signal<Point | null>(null);
  const width = signal(0);
  const height = signal(0);
  const panelHeight = signal(170);
  const error = signal('');
  const accepted = q.accepted;
  const checking = () => q.verification() !== null;
  const mode = () => ask.delivery?.mode() ?? 'unavailable';
  const canOpen = () =>
    ask.current() &&
    !workbook?.failed() &&
    !workbook?.loading() &&
    !snapshot() &&
    mode() !== 'unavailable';
  let table: DataTableRef | undefined;
  let pointer: { selected: boolean; release?: Point } | undefined;
  let mounted = true;
  const normalize = (s: DataTableSelection | null) =>
    s ? workbookRange(s, active().headers, order()) : null;
  const range = computed(() => normalize(tableSelection()));
  const dock = () => {
    if (pointer?.release) pointer = undefined;
    point.set(null);
  };
  const resetSelection = () => {
    table?.select(null);
    tableSelection.set(null);
    dock();
    error.set('');
  };
  const close = () => {
    snapshot.set(null);
    error.set('');
    point.set(null);
  };
  cleanup(() => {
    mounted = false;
    q.pending.set(null);
    q.verification.set(null);
  });
  effect(() => {
    q.generation();
    resetSelection();
  });
  const matches = (s: Snapshot) => {
    const page = active();
    return 'parsed' in page
      ? page === s.page
      : 'activeSheet' in s.page &&
          s.page.activeSheet === page.activeSheet &&
          s.page.version === page.version;
  };
  effect(() => {
    const s = snapshot();
    if (!ask.current() || (s && !matches(s))) {
      q.verification.set(null);
      close();
      resetSelection();
    } else if (!s && workbook?.failed()) resetSelection();
  });
  const classes = computed(() => {
    const cells: { row: number; column: number; class: string }[] = [];
    const s = snapshot();
    if (s && matches(s)) {
      for (let row = s.range.firstRow; row <= s.range.lastRow; row++) {
        for (const column of s.range.columns)
          cells.push({ row, column, class: 'bg-amber-400/30 underline' });
      }
    }
    return cells;
  });
  const open = inputAction(async () => {
    if (!mounted || !canOpen() || !table || !range()) return;
    const grid = table;
    const selected = tableSelection();
    const page = active();
    const selection = await grid.selection();
    if (
      !mounted ||
      table !== grid ||
      selected !== tableSelection() ||
      !canOpen() ||
      page !== active()
    )
      return;
    const cells = normalize(selection);
    if (!cells || cells.address !== range()?.address) {
      resetSelection();
      return;
    }
    const warning = tr('Some cells may be shortened.');
    const preview =
      'parsed' in page && page.dirty ? tr('Unsaved preview values') : tr('Preview values');
    const data =
      'csv' in source ? source.csv().parsed : { active: source.active(), cached: source.pages() };
    const result = buildTableQuote(cells, data, ask.source, preview, warning);
    if (result.kind !== 'ready') {
      error.set(
        result.kind === 'tooLarge'
          ? tr('Selection exceeds 4,000 bytes. Select fewer cells.')
          : tr('Some selected rows are not loaded. Select a smaller range.'),
      );
      point.set(null);
      return;
    }
    accepted.set(false);
    snapshot.set({
      range: cells,
      quote: result.quote,
      truncated: result.truncated,
      page,
    });
    error.set('');
    table.select(null);
    tableSelection.set(null);
  }, null);
  const cancel = () =>
    q.leave(() => {
      close();
      table?.focus();
    });
  q.cancelEditor = cancel;
  cleanup(() => {
    if (q.cancelEditor === cancel) q.cancelEditor = undefined;
  });
  const submit = async (s: Snapshot, action: 'insert' | 'send') => {
    const current = () =>
      mounted && snapshot() === s && matches(s) && ask.current() && !q.pending();
    if (!current() || checking()) return;
    const text = q.text().trim();
    const allowed = () =>
      mode() !== 'unavailable' && (action === 'insert' || (!!text && mode() === 'send'));
    if (!allowed()) return;
    const verification = Symbol();
    q.verification.set(verification);
    let verified;
    try {
      verified = await ask.verify('parsed' in s.page ? s.page.input.version : s.page.version);
      if (q.verification() !== verification) return;
    } catch (reason) {
      if (current() && q.verification() === verification)
        error.set(renderText(errorText(reason, 'Could not read the file.')));
      return;
    } finally {
      if (q.verification() === verification) q.verification.set(null);
    }
    if (!current() || q.text().trim() !== text) return;
    if (!verified || !allowed() || !ask.delivery?.deliver(s.quote, text, action)) {
      error.set(tr('Could not submit this question. Check the conversation and try again.'));
      return;
    }
    q.text.set('');
    close();
    accepted.set(true);
  };
  const anchor = (w: number, h: number) => {
    const p = point();
    const x = p ? p.x + 8 : width() - w - 6;
    const y = p ? (p.y + h + 12 <= height() ? p.y + 10 : p.y - h - 10) : height() - h - 6;
    return {
      left: Math.max(0, Math.min(x, width() - w - 4)),
      top: Math.max(0, Math.min(y, height() - h - 4)),
    };
  };
  const label = () =>
    tr('Ask about {source}', {
      source: [ask.source, ...pageLabels(active()), range()?.address].join(' · '),
    });
  const shortAddress = () => {
    const a = range()?.address ?? '';
    return a.length > 14 ? a.slice(0, 13) + '…' : a;
  };
  const panelWidth = () => Math.min(370, width());
  return {
    bind(node: DataTableRef) {
      table = node;
      pointer = undefined;
      order.set(null);
      tableSelection.set(null);
      point.set(null);
      error.set('');
    },
    select(s: DataTableSelection | null) {
      if (pointer && s?.row != null && s.column != null) pointer.selected = true;
      tableSelection.set(s);
      if (!snapshot()) {
        point.set(null);
        accepted.set(false);
        error.set('');
      }
    },
    beginPointer() {
      pointer = { selected: false };
    },
    cellPress(event: { column?: number | null }) {
      if (pointer && event.column != null) pointer.selected = true;
    },
    cancelPointer() {
      pointer = undefined;
    },
    endPointer() {
      const ended = pointer;
      if (!ended) return;
      // On macOS MouseUp precedes touch end and the table's press callback.
      requestAnimationFrame(() => {
        if (ended !== pointer) return;
        pointer = undefined;
        if (ended.selected && ended.release && mounted && range() && canOpen())
          point.set(ended.release);
      });
    },
    release(p: Point) {
      if (pointer) pointer.release = p;
    },
    move(keys: readonly string[]) {
      order.set(keys.map((k) => Number(k.slice(1))));
      resetSelection();
    },
    resize(w: number, h: number) {
      if (w === width() && h === height()) return;
      width.set(w);
      height.set(h);
      dock();
    },
    dock,
    leave(next: () => void) {
      q.leave(() => {
        if (!mounted) return;
        close();
        resetSelection();
        next();
      });
    },
    classes,
    open,
    toolbar: () => (
      <If when={canOpen() && !!range()}>
        <ActionButton
          label={tr('Ask') + ' ' + shortAddress() + ' ↵'}
          accessibilityLabel={label()}
          tone="primary"
          onPress={open}
        />
      </If>
    ),
    status: () => (
      <If when={!snapshot() && !!ask.delivery}>
        <If when={!!error() || (!!tableSelection() && !range())}>
          <Text style={{ ...captionTextStyle, color: C.secondary }}>
            {error() || tr('Select cells to ask about their values.')}
          </Text>
        </If>
        <If when={accepted() && !!ask.delivery?.viewChat}>
          <ActionButton
            label={tr('View conversation')}
            onPress={() => ask.delivery?.viewChat?.()}
          />
        </If>
      </If>
    ),
    overlay: () => (
      <>
        <If when={platform.idiom !== 'terminal' && !!point() && !!range() && canOpen()}>
          <View tooltip={textTooltip(label)} style={{ position: 'absolute', ...anchor(82, 34) }}>
            <ActionButton
              label={tr('Ask')}
              accessibilityLabel={label()}
              icon="conversation"
              tone="primary"
              onPress={open}
            />
          </View>
        </If>
        <If when={snapshot() !== null}>
          <View
            onLayout={({ bounds }) => panelHeight.set(bounds.size.height)}
            style={{
              ...floatingStyle(),
              position: 'absolute',
              ...anchor(panelWidth(), panelHeight()),
              width: panelWidth(),
              maxHeight: height(),
              padding: 8,
            }}
          >
            <Scroll style={{ flexShrink: 1, minHeight: 0 }}>
              <TableEditor
                snapshot={snapshot()!}
                question={q}
                source={ask.source}
                mode={mode}
                checking={checking}
                error={error}
                submit={submit}
                cancel={cancel}
              />
            </Scroll>
          </View>
        </If>
      </>
    ),
  };
}

function pageLabels(page: TablePage) {
  if ('activeSheet' in page) return [page.activeSheet];
  return page.dirty ? [tr('Unsaved preview values')] : [];
}

function TableEditor(props: {
  snapshot: Snapshot;
  source: string;
  question: TableQuestion;
  mode: () => SelectionAskMode;
  checking(): boolean;
  error: () => string;
  submit(s: Snapshot, action: 'insert' | 'send'): void;
  cancel(): void;
}) {
  const s = props.snapshot;
  const q = props.question;
  const expanded = signal(false);
  const focused = signal(false);
  const disabled = () => props.checking() || props.mode() === 'unavailable' || !!q.pending();
  const notice = () => {
    if (props.error()) return props.error();
    switch (props.mode()) {
      case 'unavailable':
        return tr('Conversation unavailable.');
      case 'needsModel':
        return tr('Choose a model before sending.');
      case 'draft':
        return tr('Review the combined draft before sending.');
      default:
        return '';
    }
  };
  let focusedOnce = false;
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    cleanup(keymap.bind('escape', () => props.cancel(), { when: 'always' }));
  });
  return (
    <View
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{ gap: 6 }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        <Text
          style={{
            ...captionTextStyle,
            color: C.accentText,
            flex: 1,
            numberOfLines: 2,
            textOverflow: 'ellipsis',
          }}
        >
          {[tr('Quoted'), s.range.address, ...pageLabels(s.page), props.source].join(' · ')}
        </Text>
        <ActionButton
          tone="quiet"
          label={expanded() ? tr('Hide excerpt') : tr('Show excerpt')}
          onPress={() => expanded.set(!expanded())}
        />
      </View>
      <If when={expanded()}>
        <Scroll style={{ maxHeight: 110, backgroundColor: C.surface }}>
          <Text style={{ ...captionTextStyle, color: C.text }}>{s.quote.text}</Text>
        </Scroll>
      </If>
      <If when={s.truncated}>
        <Text style={{ ...captionTextStyle, color: C.secondary }}>
          {tr('Some cells may be shortened.')}
        </Text>
      </If>
      <Input
        ref={(node: InputRef | null) => {
          q.input = node;
          if (node && !focusedOnce) {
            focusedOnce = true;
            focused.set(true);
            node.focus();
          }
        }}
        multiline
        submitBehavior="newline"
        value={q.text()}
        onChange={({ value }) => q.text.set(value)}
        placeholder={tr('Ask about these cells…')}
        accessibilityLabel={tr('Ask about these cells…')}
        style={{
          ...bodyTextStyle,
          minHeight: 56,
          maxHeight: 116,
          padding: 6,
          borderRadius: radius(6),
          borderWidth: lineWidth(),
          borderColor: C.line,
          backgroundColor: C.card,
          color: C.text,
        }}
      />
      <If when={!!notice()}>
        <Text style={{ ...captionTextStyle, color: C.secondary }}>{notice()}</Text>
      </If>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4, justifyContent: 'flex-end' }}>
        <ActionButton tone="quiet" label={tr('Cancel')} onPress={props.cancel} />
        <ActionButton
          label={props.mode() === 'roomDraft' ? tr('Add to Room draft') : tr('Add to draft')}
          disabled={disabled()}
          onPress={() => props.submit(s, 'insert')}
        />
        <If when={props.mode() === 'send'}>
          <ActionButton
            tone="primary"
            label={tr('Send')}
            disabled={disabled() || !q.hasText()}
            onPress={() => props.submit(s, 'send')}
          />
        </If>
      </View>
    </View>
  );
}
