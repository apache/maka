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

import { cleanup, computed, effect, platform, signal, Text, untracked, View } from 'nsh';
import { tr } from '../locale';
import { hasOpenModalSurface } from '../ModalDialog';
import { buildPdfQuote } from '../stageFileQuote';
import { Button, FONT_SIZES, Tooltip, useResolvedTheme } from '@maka-agent/ui';
import { createSelectionEditor, type SelectionAsk, type Snapshot } from './SelectionAsk';
import type { PdfFileView } from './PdfViewer';
import type { PdfSelectionCommand, PdfSelection, PdfSelectionEvent } from './pdfTransport';

type OpenPdf = { docId: number; pdf: PdfFileView; pageCount: number };

export function createPdfAsk(
  ask: SelectionAsk,
  current: () => PdfFileView | null,
  post: (command: PdfSelectionCommand) => void,
  focus: () => void,
) {
  const q = ask.question;
  const document = signal<OpenPdf | null>(null);
  const selected = signal<PdfSelection | null>(null);
  const available = signal(0);
  let latest = 0;
  let dragSeq: number | null = null;
  let pin: { docId: number; seq: number } | null = null;
  let docked = false;
  let pressed: PdfSelection | null = null;
  let webReleaseTimer: ReturnType<typeof setTimeout> | undefined;
  const active = () => {
    const doc = document();
    return doc && ask.current() && doc.pdf === current() ? doc : null;
  };
  const matches = (s: Snapshot) => s.kind === 'pdf' && s.page === active()?.pdf;
  const editor = createSelectionEditor(ask, matches, focus);
  const { width, height } = editor;
  const canOpen = () => !!active() && !q.editing() && editor.mode() !== 'unavailable';
  const clear = () => {
    clearTimeout(webReleaseTimer);
    dragSeq = null;
    pressed = null;
    docked = false;
    selected.set(null);
  };
  const dock = () => {
    const passage = selected();
    if (!passage) return;
    if (pressed) docked = true;
    else selected.set({ ...passage, anchor: null });
  };
  const invalidate = () => {
    const passage = untracked(selected);
    if (passage) post({ type: 'clear_selection', docId: passage.docId, seq: passage.seq });
    clear();
  };
  cleanup(clear);
  effect(() => {
    q.generation();
    document();
    invalidate();
    editor.error.set('');
  });
  effect(() => {
    const s = q.snapshot();
    if (!ask.current() || !current() || (s && (s.kind !== 'pdf' || s.page !== current()))) {
      invalidate();
      q.verification.set(null);
      if (s) editor.close();
    }
  });
  effect(() => {
    const s = q.snapshot();
    if (s?.kind !== 'pdf') return;
    const doc = active();
    if (!doc || s.page !== doc.pdf) return;
    const { docId } = doc;
    const seq = pin?.docId === docId ? pin.seq : 0;
    if (seq) post({ type: 'pin', docId, seq });
    else if (s.passage && s.passage.page <= doc.pageCount)
      post({ type: 'restore', docId, seq: 0, ...s.passage, text: s.quote.text });
    else return;
    cleanup(() => {
      pin = null;
      post({ type: 'release', docId, seq });
    });
  });

  const pageLabel = (page: number) => tr('Page {page}', { page });
  const open = () => {
    const passage = selected();
    const doc = active();
    if (
      !doc ||
      !passage ||
      (pressed && pressed !== passage) ||
      doc.docId !== passage.docId ||
      !canOpen() ||
      hasOpenModalSurface(ask.delivery?.insideDialog)
    )
      return;
    const { docId, seq, page, text } = passage;
    const anchor = docked ? null : passage.anchor;
    clear();
    editor.error.set('');
    editor.point.set(
      anchor
        ? {
            x: anchor.left * width(),
            y: anchor.bottom * height(),
            top: anchor.top * height(),
          }
        : null,
    );
    q.accepted.set(false);
    pin = { docId, seq };
    q.snapshot.set({
      kind: 'pdf',
      page: doc.pdf,
      passage: passage.range && { page, range: passage.range },
      quote: buildPdfQuote(ask.source, pageLabel(page), text),
    });
  };
  const source = () => {
    const passage = selected();
    return passage ? ask.source + ' · ' + pageLabel(passage.page) : ask.source;
  };
  const label = () => tr('Ask about selected text in {source}', { source: source() });
  const button = (floating: boolean) => {
    const iconOnly = () => !floating && available() < 150;
    return (
      <View tooltip={<Tooltip content={label()} />}>
        <Button
          emphasis="primary"
          size="sm"
          accessibilityLabel={floating ? label() : tr('Ask about selection') + ' · ' + source()}
          label={iconOnly() ? undefined : floating ? tr('Ask') : tr('Ask about selection')}
          icon={floating || iconOnly() ? 'conversation' : undefined}
          onPressDown={() => {
            clearTimeout(webReleaseTimer);
            if (selected()?.seq !== latest) return clear();
            pressed = selected();
          }}
          onPressUp={() => {
            if (platform.os === 'web' && pressed) webReleaseTimer = setTimeout(invalidate, 0);
            else {
              pressed = null;
              if (docked) dock();
            }
          }}
          onPress={open}
        />
      </View>
    );
  };
  const floatingPosition = computed(() => {
    const a = selected()?.anchor;
    // Native Press can still target the released button in a later engine turn.
    if (docked && !a) return { display: 'none' as const };
    if (!a || width() < 96 || height() < 42) return null;
    const top = a.top * height() - 38;
    const below = a.bottom * height() + 8;
    if (top < 0 && below + 32 > height()) return null;
    return {
      top: top >= 0 ? top : below,
      left: Math.max(0, Math.min(width() - 96, ((a.left + a.right) * width()) / 2 - 48)),
    };
  });
  const showToolbar = () => {
    const position = floatingPosition();
    return canOpen() && !!selected() && (!position || position.display === 'none');
  };

  return {
    loaded(docId: number, pdf: PdfFileView, pageCount: number) {
      latest = 0;
      document.set({ docId, pdf, pageCount });
    },
    handle(event: PdfSelectionEvent) {
      const doc = active();
      if (!doc || event.docId !== doc.docId || !ask.delivery) return;
      if (event.type === 'dock') {
        if (selected()?.seq === event.seq) dock();
        if (pin?.seq === event.seq) editor.point.set(null);
        return;
      }
      if (event.type === 'open_ask') {
        if (event.seq === latest && selected()?.seq === event.seq && !pressed) open();
        return;
      }
      if (event.seq <= latest) return;
      latest = event.seq;
      if (pressed) {
        if (event.type === 'clear' && event.cancelPress === false) return;
        clear();
        return;
      }
      clear();
      const editing = q.editing();
      if (!editing) editor.error.set('');
      if (event.type === 'selection_start') {
        dragSeq = event.seq;
      } else if (event.type === 'selection' && event.page <= doc.pageCount) {
        selected.set(event);
        if (!editing) q.accepted.set(false);
      } else if (!editing && event.type === 'blocked') {
        editor.error.set(
          event.reason === 'size'
            ? tr('Selection exceeds 4,000 bytes. Select less text.')
            : tr('Select text on a single PDF page.'),
        );
      }
    },
    finishSelection() {
      const doc = active();
      if (doc && dragSeq) post({ type: 'finish_selection', docId: doc.docId, seq: dragSeq });
      dragSeq = null;
    },
    resize(w: number, h: number) {
      if (!editor.resize(w, h)) return;
      editor.point.set(null);
      dock();
    },
    toolbar: () => (
      <View
        style={{ flex: 1, minWidth: ask.delivery ? 32 : 8, minHeight: 28, alignItems: 'flex-end' }}
        onLayout={({ bounds }) => available.set(bounds.size.width)}
      >
        <If when={showToolbar()}>{button(false)}</If>
      </View>
    ),
    message: () => (
      <If when={!!editor.error() && !q.editing() && !!active()}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: useResolvedTheme().terminal ? 16 : 20,
            color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
          }}
        >
          {editor.error()}
        </Text>
      </If>
    ),
    floating: () => (
      <If when={canOpen() ? floatingPosition() : null}>
        {(position) => (
          <View style={{ position: 'absolute', ...position(), width: 96, alignItems: 'center' }}>
            {button(true)}
          </View>
        )}
      </If>
    ),
    editor,
  };
}
