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

import { cleanup, effect, keymap, Scroll, signal, Text, View, type InputRef } from 'nsh';
import { type TextViewRange } from 'nsh/base';
import { WorkbenchInput as Input } from '../WorkbenchInput';
import type { QuoteRef } from '../../../../../packages/plugin-sdk/src/index.js';
import type { SelectionAskMode } from '../../../../../packages/plugin-sdk/src/workspace-view.js';
import { tr } from '../locale';
import { reportClipboardError, writeClipboardText } from '../MessageCopy';
import { hasOpenModalSurface } from '../ModalDialog';
import { SettingsConfirm } from '../SettingsPage';
import type { TableRange } from '../stageFileQuote';
import { errorText, renderText } from '../text';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  lookRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { PdfFileView } from './PdfViewer';
import type { PdfTextRange } from './pdfTransport';
import type { DocxFileView } from './DocxDocumentView';
import type { CsvPage } from './CsvTableView';
import type { SpreadsheetPreviewReady } from './SpreadsheetView';

export type SelectionDelivery = {
  insideDialog?: boolean;
  mode(): SelectionAskMode;
  deliver(quote: QuoteRef, text: string, action: 'insert' | 'send'): boolean;
  viewChat?: () => void;
};

export function createSelectionQuestion() {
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
type SelectionQuestion = ReturnType<typeof createSelectionQuestion>;

export function selectionLeaveDialog(
  title: string,
  text: string,
  finish: (discard: boolean) => void,
) {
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

export function SelectionQuestionGuard(props: {
  question: SelectionQuestion;
  textSelection: boolean;
}) {
  const q = props.question;
  const discard = () => {
    const next = q.pending();
    q.pending.set(null);
    q.text.set('');
    next?.discard();
  };
  const theme = () => useResolvedTheme();
  return (
    <If when={q.pending() !== null || (!q.editing() && q.hasText())}>
      <View style={{ gap: 4, padding: 6, backgroundColor: theme().surfaces.group.background }}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            color: theme().surfaces.group.foregrounds.text,
          }}
        >
          {q.pending()
            ? tr('Discard the unsent question?')
            : props.textSelection
              ? tr('Select text again to use your unsent question.')
              : tr('Select cells again to use your unsent question.')}
        </Text>
        <If when={!q.editing()}>
          <Scroll style={{ maxHeight: 64 }}>
            <Text
              style={{
                fontSize: FONT_SIZES.body,
                lineHeight: theme().terminal ? 16 : 24,
                color: theme().surfaces.group.foregrounds.text,
                userSelect: 'text',
              }}
            >
              {q.text()}
            </Text>
          </Scroll>
        </If>
        <View style={{ flexDirection: 'row', gap: 4 }}>
          <If when={!q.editing()}>
            <Button
              emphasis="default"
              size="sm"
              label={tr('Copy')}
              onPress={() => void writeClipboardText(q.text()).catch(reportClipboardError)}
            />
          </If>
          <If when={q.pending() !== null}>
            <Button
              emphasis="default"
              size="sm"
              label={tr('Keep editing')}
              onPress={() => {
                q.pending.set(null);
                q.input?.focus();
              }}
            />
          </If>
          <Button
            emphasis="quiet"
            tone="danger"
            size="sm"
            label={tr('Discard')}
            onPress={discard}
          />
        </View>
      </View>
    </If>
  );
}

export type SelectionAsk = {
  delivery?: SelectionDelivery;
  source: string;
  verify(version: string): Promise<boolean>;
  question: SelectionQuestion;
  current(): boolean;
};

type Point = { x: number; y: number; top?: number };
type TablePage = SpreadsheetPreviewReady | CsvPage;

export type Snapshot =
  | {
      kind: 'pdf';
      page: PdfFileView;
      passage?: { page: number; range: PdfTextRange };
      quote: QuoteRef;
    }
  | {
      kind: 'docx';
      page: DocxFileView;
      quote: QuoteRef;
      title: TextViewRange[];
      body: TextViewRange[];
    }
  | {
      kind: 'table';
      range: TableRange;
      quote: QuoteRef;
      truncated: boolean;
      page: TablePage;
    };

export function createSelectionEditor(
  ask: SelectionAsk,
  matches: (s: Snapshot) => boolean,
  focus: () => void,
) {
  const q = ask.question;
  const snapshot = q.snapshot;
  const point = signal<Point | null>(null);
  const width = signal(0);
  const height = signal(0);
  const panelHeight = signal(170);
  const error = signal('');
  const accepted = q.accepted;
  const checking = () => q.verification() !== null;
  const mode = () => ask.delivery?.mode() ?? 'unavailable';
  let mounted = true;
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
  const cancel = () =>
    q.leave(() => {
      close();
      focus();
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
    const y = p
      ? p.y + h + 12 <= height()
        ? p.y + 10
        : (p.top ?? p.y) - h - 10
      : height() - h - 6;
    return {
      left: Math.max(0, Math.min(x, width() - w - 4)),
      top: Math.max(0, Math.min(y, height() - h - 4)),
    };
  };
  const panelWidth = () => Math.min(370, width());
  return {
    point,
    width,
    height,
    mode,
    error,
    close,
    anchor,
    resize(w: number, h: number) {
      if (w === width() && h === height()) return false;
      width.set(w);
      height.set(h);
      return true;
    },
    viewChat: () => (
      <If when={accepted() && !!ask.delivery?.viewChat}>
        <Button
          emphasis="default"
          size="sm"
          label={tr('View conversation')}
          onPress={() => ask.delivery?.viewChat?.()}
        />
      </If>
    ),
    panel: () => (
      <If when={snapshot() !== null}>
        <View
          onLayout={({ bounds }) => panelHeight.set(bounds.size.height)}
          style={{
            ...floatingSurfaceStyle(useResolvedTheme(), { padding: 8 }),
            position: 'absolute',
            ...anchor(panelWidth(), panelHeight()),
            width: panelWidth(),
            maxHeight: height(),
          }}
        >
          <Scroll style={{ flexShrink: 1, minHeight: 0 }}>
            <SelectionEditor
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
    ),
  };
}

export function pageLabels(page: TablePage) {
  if ('activeSheet' in page) return [page.activeSheet];
  return page.dirty ? [tr('Unsaved preview values')] : [];
}

function SelectionEditor(props: {
  snapshot: Snapshot;
  source: string;
  question: SelectionQuestion;
  mode: () => SelectionAskMode;
  checking(): boolean;
  error: () => string;
  submit(s: Snapshot, action: 'insert' | 'send'): void;
  cancel(): void;
}) {
  const s = props.snapshot;
  const q = props.question;
  const expanded = signal(false);
  const placeholder = () =>
    s.kind === 'table' ? tr('Ask about these cells…') : tr('Ask about this text…');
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
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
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
            ...captionStyle(),
            color: theme().surfaces.floating.foregrounds.accentText,
            flex: 1,
            numberOfLines: 2,
            textOverflow: 'ellipsis',
          }}
        >
          {[
            tr('Quoted'),
            ...(s.kind === 'table' ? [s.range.address, ...pageLabels(s.page)] : []),
            s.kind === 'pdf' ? s.quote.label : props.source,
          ].join(' · ')}
        </Text>
        <Button
          emphasis="quiet"
          size="sm"
          label={expanded() ? tr('Hide excerpt') : tr('Show excerpt')}
          onPress={() => expanded.set(!expanded())}
        />
      </View>
      <If when={expanded()}>
        <Scroll style={{ maxHeight: 110, backgroundColor: theme().surfaces.group.background }}>
          <Text style={{ ...captionStyle(), color: theme().surfaces.group.foregrounds.text }}>
            {s.quote.text}
          </Text>
        </Scroll>
      </If>
      <If when={s.kind === 'table' && s.truncated}>
        <Text style={{ ...captionStyle(), color: theme().surfaces.floating.foregrounds.secondary }}>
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
        placeholder={placeholder()}
        accessibilityLabel={placeholder()}
        style={{
          fontSize: FONT_SIZES.body,
          lineHeight: theme().terminal ? 16 : 24,
          minHeight: 56,
          maxHeight: 116,
          padding: 6,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 6),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().surfaces.inline.background,
          color: theme().surfaces.inline.foregrounds.text,
        }}
      />
      <If when={!!notice()}>
        <Text style={{ ...captionStyle(), color: theme().surfaces.floating.foregrounds.secondary }}>
          {notice()}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4, justifyContent: 'flex-end' }}>
        <Button emphasis="quiet" size="sm" label={tr('Cancel')} onPress={props.cancel} />
        <Button
          emphasis="default"
          size="sm"
          label={props.mode() === 'roomDraft' ? tr('Add to Room draft') : tr('Add to draft')}
          disabled={disabled()}
          onPress={() => props.submit(s, 'insert')}
        />
        <If when={props.mode() === 'send'}>
          <Button
            emphasis="primary"
            size="sm"
            label={tr('Send')}
            disabled={disabled() || !q.hasText()}
            onPress={() => props.submit(s, 'send')}
          />
        </If>
      </View>
    </View>
  );
}
