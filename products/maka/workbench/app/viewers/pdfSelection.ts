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

import { MAX_QUOTE_UTF8_BYTES, validExcerpt } from '../stageFileQuote';
import type {
  PdfAnchor,
  PdfEndpoint,
  PdfSelectionCommand,
  PdfSelectionEvent,
  PdfTextRange,
} from './pdfTransport';

type Page = {
  pageNumber: number;
  container: HTMLElement;
  textLayerDiv: HTMLElement;
  textLayer: { textDivs: HTMLElement[] } | null;
  renderedScale: number;
};

type Passage = PdfTextRange & { page: number; seq: number; raw: string };

function endpoint(runs: HTMLElement[], range: Range, side: 'start' | 'end'): PdfEndpoint | null {
  const start = side === 'start';
  let node = start ? range.startContainer : range.endContainer;
  let offset = start ? range.startOffset : range.endOffset;
  // Chromium can put a whole-line boundary between a PDF.js span and its line break.
  if (node instanceof Element && node.classList.contains('textLayer')) {
    let adjacent: ChildNode | null = node.childNodes.item(start ? offset : offset - 1);
    if (adjacent instanceof HTMLBRElement)
      adjacent = start ? adjacent.nextSibling : adjacent.previousSibling;
    if (!(adjacent instanceof HTMLSpanElement)) return null;
    node = adjacent;
    offset = start ? 0 : adjacent.childNodes.length;
  }
  const span = (node instanceof Element ? node : node.parentElement)?.closest('span');
  if (!span) return null;
  const run = runs.indexOf(span);
  if (run < 0) return null;
  const prefix = document.createRange();
  prefix.selectNodeContents(span);
  prefix.setEnd(node, offset);
  return { run, offset: prefix.toString().length, left: span.style.left, top: span.style.top };
}

function locate(runs: HTMLElement[], { run, offset, left, top }: PdfEndpoint) {
  const span = runs[run];
  if (!span?.isConnected || span.style.left !== left || span.style.top !== top) return null;
  const walker = document.createTreeWalker(span, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const length = (node as Text).length;
    if (offset <= length) return { node, offset };
    offset -= length;
  }
  return null;
}

function sameText(raw: string, text: string) {
  return raw.replace(/[\r\n]/g, '') === text.replace(/[\r\n]/g, '');
}

function viewportAnchor(range: Range): PdfAnchor | null {
  const rect = range.getBoundingClientRect();
  const left = Math.max(0, rect.left / innerWidth);
  const right = Math.min(1, rect.right / innerWidth);
  const top = Math.max(0, rect.top / innerHeight);
  const bottom = Math.min(1, rect.bottom / innerHeight);
  return left < right && top < bottom ? { left, right, top, bottom } : null;
}

export function createPdfSelection(
  docId: number,
  pages: Page[],
  send: (event: PdfSelectionEvent) => void,
  scrollToPage: (page: number) => void,
) {
  let seq = 0;
  let last: Passage | null = null;
  let pinned: (Passage & { restoreAnchor?: HTMLElement; revealAtTop?: number }) | null = null;
  let layer: HTMLElement | null = null;
  let dragging: number | null = null;
  let active = false;
  let anchored = false;
  const events = new AbortController();
  const options = { signal: events.signal };

  function clear(cancelPress = false) {
    if (!active && !(cancelPress && last)) return;
    active = false;
    if (cancelPress) last = null;
    send({ type: 'clear', docId, seq: ++seq, cancelPress });
  }

  function block(reason: 'page' | 'size') {
    last = null;
    active = true;
    send({ type: 'blocked', docId, seq: ++seq, reason });
  }

  function capture() {
    if (dragging) return;
    const selection = document.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return clear();
    const range = selection.getRangeAt(0);
    const root = range.startContainer.parentElement?.closest('.pdf-page');
    const page = pages[Number(root?.getAttribute('data-page')) - 1];
    if (
      !page?.renderedScale ||
      !page.textLayer ||
      !page.textLayerDiv.isConnected ||
      !page.textLayerDiv.contains(range.startContainer) ||
      !page.textLayerDiv.contains(range.endContainer)
    ) {
      return block('page');
    }
    const runs = page.textLayer.textDivs;
    const start = endpoint(runs, range, 'start');
    const end = endpoint(runs, range, 'end');
    if (!start || !end) return block('page');
    let length = start.run === end.run ? end.offset - start.offset : end.offset;
    for (let i = start.run; i < end.run; i++) {
      length += (runs[i].textContent?.length ?? 0) - (i === start.run ? start.offset : 0);
      if (length > MAX_QUOTE_UTF8_BYTES) return block('size');
    }
    if (length > MAX_QUOTE_UTF8_BYTES) return block('size');
    const text = selection.toString();
    if (!text.trim()) return clear();
    if (!validExcerpt(text)) return block('size');
    const raw = range.toString();
    if (!sameText(raw, text)) return block('page');
    if (
      active &&
      last &&
      last.page === page.pageNumber &&
      last.start.run === start.run &&
      last.start.offset === start.offset &&
      last.end.run === end.run &&
      last.end.offset === end.offset &&
      last.raw === raw
    )
      return;
    last = { page: page.pageNumber, start, end, raw, seq: ++seq };
    active = true;
    const anchor = viewportAnchor(range);
    anchored ||= !!anchor;
    send({
      type: 'selection',
      docId,
      seq,
      page: page.pageNumber,
      text,
      anchor,
      range: { start, end },
    });
  }

  function dock() {
    if (!anchored) return;
    anchored = false;
    if (last) send({ type: 'dock', docId, seq: last.seq });
    if (pinned && pinned !== last) send({ type: 'dock', docId, seq: pinned.seq });
  }

  function hide() {
    layer?.remove();
    layer = null;
  }

  function redraw(page: Page) {
    if (!pinned || pinned.page !== page.pageNumber) return;
    hide();
    if (!page.renderedScale || !page.textLayer) return;
    const revealAtTop = pinned.revealAtTop;
    pinned.revealAtTop = undefined;
    const runs = page.textLayer.textDivs;
    const start = locate(runs, pinned.start);
    const end = locate(runs, pinned.end);
    if (!start || !end) return;
    // DOMRect encloses the whole diagonal of a rotated PDF.js run.
    for (let i = pinned.start.run; i <= pinned.end.run; i++) {
      const angle = runs[i].style.getPropertyValue('--rotate');
      if (angle && Number.parseFloat(angle) % 90 !== 0) return;
    }
    const range = document.createRange();
    range.setStart(start.node, start.offset);
    range.setEnd(end.node, end.offset);
    const raw = range.toString();
    if (revealAtTop !== undefined) {
      if (!sameText(raw, pinned.raw)) return;
      pinned.raw = raw;
    } else if (raw !== pinned.raw) return;
    const bounds = page.container.getBoundingClientRect();
    layer = document.createElement('div');
    layer.className = 'pdf-quote';
    layer.setAttribute('aria-hidden', 'true');
    // Find inserts <mark> elements. A range spanning them returns both element and text boxes.
    const walker = document.createTreeWalker(page.textLayerDiv, NodeFilter.SHOW_TEXT);
    walker.currentNode = start.node;
    do {
      const node = walker.currentNode as Text;
      range.setStart(node, node === start.node ? start.offset : 0);
      range.setEnd(node, node === end.node ? end.offset : node.length);
      for (const rect of range.getClientRects()) {
        if (!rect.width || !rect.height) continue;
        const mark = document.createElement('div');
        mark.style.left = rect.left - bounds.left + 'px';
        mark.style.top = rect.top - bounds.top + 'px';
        mark.style.width = rect.width + 'px';
        mark.style.height = rect.height + 'px';
        layer.append(mark);
      }
      if (node === end.node) break;
    } while (walker.nextNode());
    page.container.append(layer);
    if (pinned.restoreAnchor && revealAtTop === bounds.top) {
      layer.firstElementChild?.scrollIntoView({ block: 'center', inline: 'center' });
    }
  }

  function finishDrag() {
    dragging = null;
    capture();
  }

  document.addEventListener(
    'pointerdown',
    (event) => {
      if (event.button !== 0) return;
      last = null;
      active = false;
      dragging = ++seq;
      send({ type: 'selection_start', docId, seq: dragging });
    },
    options,
  );
  document.addEventListener(
    'pointerup',
    (event) => {
      if (event.button !== 0) return;
      // A press starting on the host button can end inside the iframe, bypassing host pointerup.
      if (!dragging) {
        clear(true);
        document.getSelection()?.removeAllRanges();
        return;
      }
      finishDrag();
    },
    options,
  );
  document.addEventListener(
    'pointermove',
    (event) => {
      // A mouse released outside the entire preview can re-enter without a pointerup.
      if (dragging && event.pointerType === 'mouse' && !(event.buttons & 1)) finishDrag();
    },
    options,
  );
  document.addEventListener(
    'pointercancel',
    () => {
      dragging = null;
      clear(true);
    },
    options,
  );
  // Native text dragging can end with dragend instead of pointerup, leaving the range intact.
  document.addEventListener('dragend', capture, options);
  document.addEventListener('selectionchange', capture, options);
  window.addEventListener('resize', dock, options);
  window.addEventListener(
    'keydown',
    (event) => {
      if (
        !active ||
        event.isComposing ||
        event.repeat ||
        event.altKey ||
        event.metaKey ||
        event.ctrlKey
      )
        return;
      if (event.key === 'Escape') {
        document.getSelection()?.removeAllRanges();
        clear(true);
      } else if (event.key === 'Enter' && last && !pinned) {
        event.preventDefault();
        send({ type: 'open_ask', docId, seq: last.seq });
      }
    },
    options,
  );

  return {
    dock,
    redraw,
    get restoreAnchor() {
      return pinned?.restoreAnchor;
    },
    cancelReveal() {
      if (pinned) pinned.restoreAnchor = undefined;
    },
    beforeTextChange(span: HTMLElement) {
      if (!active && !dragging) return;
      const selection = document.getSelection();
      // Replacing a selected text node can move a native endpoint without a selectionchange.
      if (
        !selection ||
        selection.isCollapsed ||
        !(span.contains(selection.anchorNode) || span.contains(selection.focusNode))
      )
        return;
      clear(true);
      selection.removeAllRanges();
    },
    unmount(page: Page) {
      if (pinned?.page === page.pageNumber) {
        hide();
        dock();
      }
      if (last?.page === page.pageNumber) clear(true);
    },
    command(message: PdfSelectionCommand) {
      if (message.docId !== docId) return;
      if (message.type === 'restore') {
        const page = pages[message.page - 1];
        if (!page || pinned) return;
        scrollToPage(message.page);
        pinned = {
          ...message.range,
          page: message.page,
          seq: message.seq,
          raw: message.text,
          restoreAnchor: page.container,
          revealAtTop: page.container.getBoundingClientRect().top,
        };
        redraw(page);
      } else if (message.type === 'finish_selection') {
        if (dragging === message.seq) finishDrag();
      } else if (message.type === 'clear_selection') {
        if (last?.seq !== message.seq) return;
        clear(true);
        document.getSelection()?.removeAllRanges();
      } else if (message.type === 'release') {
        if (pinned?.seq !== message.seq) return;
        hide();
        pinned = null;
      } else if (last && last.seq === message.seq) {
        if (pinned) hide();
        pinned = last;
        last = null;
        document.getSelection()?.removeAllRanges();
        clear();
        redraw(pages[pinned.page - 1]);
      }
    },
    dispose() {
      events.abort();
      hide();
    },
  };
}
